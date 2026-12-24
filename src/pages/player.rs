//! Starts playback and keeps the server informed about it. The controls on the
//! player page itself are handled in `src/mpv/`.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use libmpv2::Mpv;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, platform::WindowEvent};
use tokio::task::{AbortHandle, JoinHandle};
use uuid::Uuid;

use super::{Ctx, Load, details, preview, settings, tracks};
use crate::jellyfin::{Client, Error, PlayMethod, Playback, Result, Stream, StreamKind, Tracks};
use crate::settings::QUALITIES;
use crate::{App, AppState, Fact, MediaInfo, Page, PlayerState, TrackInfo, mpv};

const REPORT_INTERVAL: Duration = Duration::from_secs(10);
/// The id of "Off" in the list of subtitles; the others have their stream index.
const NO_SUBTITLE: i32 = -1;

/// The Jellyfin item in the player.
pub struct Playing {
    playback: Playback,
    /// Last known position, for when mpv has none (while loading, or after the
    /// end). Starts at the resume point, so that leaving early keeps it.
    position: Arc<Mutex<Duration>>,
    /// Watched to the end, or up to the credits.
    finished: bool,
    reporter: AbortHandle,
    /// Asking the server for another stream of the same video.
    switching: Option<AbortHandle>,
}

impl Playing {
    fn new(ctx: &Ctx, playback: Playback, position: Duration) -> Self {
        let position = Arc::new(Mutex::new(position));
        let report = report(ctx.0.mpv, playback.clone(), position.clone());
        Playing {
            playback,
            position,
            finished: false,
            reporter: ctx.rt().spawn(report).abort_handle(),
            switching: None,
        }
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        self.reporter.abort();
        if let Some(switching) = &self.switching {
            switching.abort();
        }
    }
}

pub fn bind(app: &App, ctx: &Ctx) {
    app.global::<PlayerState>().on_toggle_fullscreen({
        let ctx = ctx.clone();
        move || {
            if let Some(app) = ctx.app() {
                set_fullscreen(&app, !app.window().is_fullscreen());
            }
        }
    });
    app.global::<PlayerState>().on_refresh_cursor({
        let app = app.as_weak();
        move |x, y| {
            // After the current event, because this one may not nest in it.
            let _ = app.upgrade_in_event_loop(move |app| {
                let position = slint::LogicalPosition::new(x, y);
                app.window()
                    .dispatch_event(WindowEvent::PointerMoved { position });
            });
        }
    });
    app.global::<PlayerState>().on_ended({
        let ctx = ctx.clone();
        move |error| {
            let page = ctx.app().map(|app| app.global::<AppState>().get_page());
            if page != Some(Page::Player) {
                return;
            }
            if !error.is_empty() {
                ctx.stop_playback();
                ctx.show_error(&format!("Playback failed: {error}"));
                return;
            }
            set_finished(&ctx);
            let Some(app) = ctx.app() else { return };
            let state = app.global::<PlayerState>();
            let autoplay = ctx.0.settings.lock().unwrap().autoplay;
            if autoplay && !state.get_next_episode().id.is_empty() {
                state.invoke_play_next_episode();
            } else {
                ctx.back();
            }
        }
    });
    app.global::<PlayerState>().on_play_next_episode({
        let ctx = ctx.clone();
        move || {
            let Some(app) = ctx.app() else { return };
            let next = app.global::<PlayerState>().get_next_episode().id;
            if let Ok(id) = Uuid::parse_str(&next) {
                set_finished(&ctx);
                ctx.play_instead(id);
            }
        }
    });
    app.global::<PlayerState>().on_select_audio({
        let ctx = ctx.clone();
        move |index| {
            pick_tracks(&ctx, |tracks| tracks.audio = Some(index));
        }
    });
    app.global::<PlayerState>().on_select_subtitle({
        let ctx = ctx.clone();
        move |index| {
            let index = (index != NO_SUBTITLE).then_some(index);
            pick_tracks(&ctx, |tracks| tracks.subtitle = index);
        }
    });
    app.global::<PlayerState>().on_select_quality({
        let ctx = ctx.clone();
        move |index| {
            let Some((max_bitrate, _)) = QUALITIES.get(index as usize) else {
                return;
            };
            let playing = ctx.0.playing.lock().unwrap();
            let Some(tracks) = playing.as_ref().map(|p| p.playback.tracks.clone()) else {
                return;
            };
            drop(playing);
            // Also for the next video, as on the settings page.
            settings::change(&ctx, |settings| settings.max_bitrate = *max_bitrate);
            switch_stream(&ctx, tracks, *max_bitrate);
        }
    });
    app.global::<PlayerState>().on_refresh_stats({
        let ctx = ctx.clone();
        move || show_stats(&ctx)
    });
}

/// The user picked other tracks.
fn pick_tracks(ctx: &Ctx, change: impl FnOnce(&mut Tracks)) {
    let mut playing = ctx.0.playing.lock().unwrap();
    let Some(playback) = playing.as_mut().map(|playing| &mut playing.playback) else {
        return;
    };
    let mut tracks = playback.tracks.clone();
    change(&mut tracks);
    let (item, source) = (&playback.item, &playback.source);
    tracks::pick(ctx, item, source, &playback.tracks, &tracks);
    match playback.switch(&tracks) {
        Some((audio, subtitle)) => {
            mpv::select_tracks(ctx.0.mpv, audio, &subtitle);
            playback.tracks = tracks;
            if let Some(app) = ctx.app() {
                show_tracks(&app, playback);
            }
        }
        None => {
            let max_bitrate = playback.max_bitrate;
            drop(playing);
            switch_stream(ctx, tracks, max_bitrate);
        }
    }
}

/// Continues with another stream of the same video. The current one keeps
/// playing until the server has answered.
fn switch_stream(ctx: &Ctx, tracks: Tracks, max_bitrate: Option<i32>) {
    let Some(client) = ctx.client() else { return };
    let mut playing = ctx.0.playing.lock().unwrap();
    let Some(playing) = &mut *playing else { return };
    let id = playing.playback.item.id;
    let load = ctx.current_load();
    let task = ctx.rt().spawn({
        let ctx = ctx.clone();
        async move {
            let result = client.playback(id, Some(&tracks), max_bitrate).await;
            load.ui(move |app| match result {
                Ok(playback) => replace_stream(&ctx, app, playback),
                Err(e) => app
                    .global::<PlayerState>()
                    .set_message(format!("Could not switch: {e}").into()),
            });
        }
    });
    if let Some(old) = playing.switching.replace(task.abort_handle()) {
        old.abort();
    }
}

fn replace_stream(ctx: &Ctx, app: &App, playback: Playback) {
    let Some(old) = ctx.0.playing.lock().unwrap().take() else {
        return;
    };
    let position = mpv_position(ctx.0.mpv).unwrap_or(*old.position.lock().unwrap());
    let old_playback = old.playback.clone();
    ctx.rt().spawn(async move {
        if let Err(e) = old_playback.stop_transcode().await {
            eprintln!("could not stop the transcode: {e}");
        }
    });
    if start(ctx, &playback.play_request(position)) {
        show_tracks(app, &playback);
        *ctx.0.playing.lock().unwrap() = Some(Playing::new(ctx, playback, position));
    }
}

/// Fills the menus of the player.
fn show_tracks(app: &App, playback: &Playback) {
    let entry = |id, label: SharedString| TrackInfo { id, label };
    let tracks = |kind| -> Vec<&Stream> { playback.source.streams(kind).collect() };
    let entries = |streams: &[&Stream]| -> Vec<TrackInfo> {
        let entries = streams.iter();
        entries
            .map(|stream| entry(stream.index, stream.title.as_str().into()))
            .collect()
    };
    let model = |entries: Vec<TrackInfo>| ModelRc::new(VecModel::from(entries));
    let state = app.global::<PlayerState>();

    // mpv only knows the audio inside the file.
    let mut audio = tracks(StreamKind::Audio);
    audio.retain(|stream| !stream.external);
    state.set_audio_tracks(model(entries(&audio)));
    let first = audio.first().map(|stream| stream.index);
    let current = playback.tracks.audio.or(first);
    state.set_current_audio_id(current.unwrap_or(NO_SUBTITLE));

    let mut subtitles = entries(&tracks(StreamKind::Subtitle));
    subtitles.insert(0, entry(NO_SUBTITLE, "Off".into()));
    state.set_subtitle_tracks(model(subtitles));
    state.set_current_subtitle_id(playback.tracks.subtitle.unwrap_or(NO_SUBTITLE));

    // A limit above the bitrate of the file would change nothing.
    let bitrate = playback.source.bitrate.unwrap_or(i32::MAX);
    let qualities = QUALITIES.iter().enumerate().filter(|(_, (limit, _))| {
        limit.is_none_or(|limit| playback.can_transcode && limit < bitrate)
    });
    let qualities = qualities.map(|(i, (_, name))| entry(i as i32, (*name).into()));
    state.set_qualities(model(qualities.collect()));
    let limit = playback.max_bitrate.filter(|limit| *limit < bitrate);
    let quality = QUALITIES.iter().position(|(other, _)| *other == limit);
    let quality = quality.unwrap_or(0);
    state.set_current_quality(quality as i32);
    state.set_quality_name(QUALITIES[quality].1.into());
    state.set_can_transcode(playback.can_transcode);
}

fn show_stats(ctx: &Ctx) {
    let Some(app) = ctx.app() else { return };
    let playing = ctx.0.playing.lock().unwrap();
    let Some(playback) = playing.as_ref().map(|playing| &playing.playback) else {
        return;
    };
    let method = match playback.method {
        PlayMethod::Transcode => "Converted by the server",
        _ => "Original file",
    };
    let mut blocks = mpv::stats(ctx.0.mpv);
    blocks.insert(0, ("Stream", vec![("Playing", method.to_string())]));
    let blocks = blocks.into_iter().map(|(title, facts)| MediaInfo {
        title: title.into(),
        facts: ModelRc::new(VecModel::from_iter(facts.into_iter().map(
            |(label, value)| Fact {
                label: label.into(),
                value: value.into(),
            },
        ))),
    });
    app.global::<PlayerState>()
        .set_stats(ModelRc::new(VecModel::from_iter(blocks)));
}

/// Makes the server count the video as watched, wherever it stops.
fn set_finished(ctx: &Ctx) {
    if let Some(playing) = &mut *ctx.0.playing.lock().unwrap() {
        playing.finished = true;
    }
}

/// Shows the window, not only the player page, on the whole screen.
pub fn set_fullscreen(app: &App, fullscreen: bool) {
    app.window().set_fullscreen(fullscreen);
    app.global::<PlayerState>().set_fullscreen(fullscreen);
}

pub async fn load_next(load_: Load, client: Client, id: Uuid) -> Result<()> {
    let page = client.media_page(id).await?;
    let episode = details::play_target(&client, &page.item, &page.children).await?;
    let episode = episode.ok_or(Error::NotPlayable)?;
    load(load_, client, episode.id, false).await
}

pub async fn load(load: Load, client: Client, id: Uuid, from_start: bool) -> Result<()> {
    let tracks = tracks::for_playback(&load.ctx, &client, id).await?;
    let max_bitrate = load.ctx.0.settings.lock().unwrap().max_bitrate;
    let playback = client.playback(id, tracks.as_ref(), max_bitrate).await?;
    let position = if from_start {
        Duration::ZERO
    } else {
        playback.resume_position()
    };
    let ctx = load.ctx.clone();
    let next = load.clone();
    load.ui(move |app| {
        if !start(&ctx, &playback.play_request(position)) {
            return;
        }
        // Only fits the video it was set for.
        app.global::<PlayerState>().invoke_set_subtitle_delay(0.0);
        show_tracks(app, &playback);
        preview::load(app, &next, client, &playback);
        *ctx.0.playing.lock().unwrap() = Some(Playing::new(&ctx, playback, position));
    });
    Ok(())
}

fn start(ctx: &Ctx, request: &mpv::PlayRequest) -> bool {
    // The page first: mpv only gets to draw while it is showing.
    ctx.set_page(Page::Player);
    if let Some(app) = ctx.app() {
        app.global::<PlayerState>().set_loading(true);
    }
    match mpv::play(ctx.0.mpv, request) {
        Ok(()) => true,
        Err(e) => {
            ctx.show_error(&format!("Playback failed: {e}"));
            false
        }
    }
}

async fn report(mpv: &'static Mpv, playback: Playback, position: Arc<Mutex<Duration>>) {
    let started = *position.lock().unwrap();
    if let Err(e) = playback.report_started(started).await {
        eprintln!("could not report playback start: {e}");
    }
    loop {
        tokio::time::sleep(REPORT_INTERVAL).await;
        let Some(now) = mpv_position(mpv) else {
            continue;
        };
        *position.lock().unwrap() = now;
        // As a string, see `bind_controls` about `bool` properties.
        let paused = mpv
            .get_property::<String>("pause")
            .is_ok_and(|p| p == "yes");
        if let Err(e) = playback.report_progress(now, paused).await {
            eprintln!("could not report playback progress: {e}");
        }
    }
}

fn mpv_position(mpv: &Mpv) -> Option<Duration> {
    let seconds = mpv.get_property::<f64>("time-pos").ok()?;
    Duration::try_from_secs_f64(seconds).ok()
}

impl Ctx {
    /// Stops the player. The returned task ends once the server knows.
    pub(super) fn stop_playback(&self) -> JoinHandle<()> {
        let playing = self.0.playing.lock().unwrap().take();
        if let Some(app) = self.app() {
            preview::clear(&app, self);
        }
        let position = mpv_position(self.0.mpv);
        if let Err(e) = self.0.mpv.command("stop", &[]) {
            eprintln!("stop failed: {e}");
        }
        self.0.rt.spawn(async move {
            let Some(playing) = playing else { return };
            playing.reporter.abort();
            let position = position.unwrap_or(*playing.position.lock().unwrap());
            let position = match playing.playback.item.runtime {
                Some(runtime) if playing.finished => runtime,
                _ => position,
            };
            if let Err(e) = playing.playback.report_stopped(position).await {
                eprintln!("could not report playback stop: {e}");
            }
        })
    }
}
