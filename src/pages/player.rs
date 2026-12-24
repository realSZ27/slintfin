//! Starts playback and keeps the server informed about it. The controls on the
//! player page itself are handled in `src/mpv/`.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use libmpv2::Mpv;
use slint::{ComponentHandle, platform::WindowEvent};
use tokio::task::{AbortHandle, JoinHandle};
use uuid::Uuid;

use super::{Ctx, Load, details};
use crate::jellyfin::{Client, Error, Playback, Result};
use crate::{App, AppState, Page, PlayerState, mpv};

const REPORT_INTERVAL: Duration = Duration::from_secs(10);

/// The Jellyfin item in the player.
pub struct Playing {
    playback: Playback,
    /// Last known position, for when mpv has none (while loading, or after the
    /// end). Starts at the resume point, so that leaving early keeps it.
    position: Arc<Mutex<Duration>>,
    reporter: AbortHandle,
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
            if let Some(playing) = &*ctx.0.playing.lock().unwrap()
                && let Some(runtime) = playing.playback.item.runtime
            {
                *playing.position.lock().unwrap() = runtime;
            }
            ctx.back();
        }
    });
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
    let tracks = load.ctx.0.tracks.lock().unwrap().get(&id).cloned();
    let playback = client.playback(id, tracks.as_ref()).await?;
    let position = if from_start {
        Duration::ZERO
    } else {
        playback.resume_position()
    };
    let ctx = load.ctx.clone();
    load.ui(move |_| {
        if !start(&ctx, &playback.play_request(position)) {
            return;
        }
        let position = Arc::new(Mutex::new(position));
        let reporter = ctx
            .rt()
            .spawn(report(ctx.0.mpv, playback.clone(), position.clone()));
        *ctx.0.playing.lock().unwrap() = Some(Playing {
            playback,
            position,
            reporter: reporter.abort_handle(),
        });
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
        let position = mpv_position(self.0.mpv);
        if let Err(e) = self.0.mpv.command("stop", &[]) {
            eprintln!("stop failed: {e}");
        }
        self.0.rt.spawn(async move {
            let Some(playing) = playing else { return };
            playing.reporter.abort();
            let position = position.unwrap_or(*playing.position.lock().unwrap());
            if let Err(e) = playing.playback.report_stopped(position).await {
                eprintln!("could not report playback stop: {e}");
            }
        })
    }
}
