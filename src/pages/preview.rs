//! What the player shows besides the video: thumbnails on the seek bar, segments
//! that can be skipped, and the next episode.
//!
//! The server puts 100 thumbnails on one sheet, which takes over 10 MB of memory
//! when decoded. So there is only ever one decoded sheet, while the mouse is on
//! the seek bar, and the UI gets a copy of just the thumbnail it shows.

use std::{collections::HashMap, sync::Arc, time::Duration};

use image::{GenericImageView, RgbImage};
use slint::{ComponentHandle, ModelRc, SharedPixelBuffer, VecModel};
use tokio::task::AbortHandle;

use super::{Ctx, Load, cards, images};
use crate::jellyfin::{
    Client, Item, ItemKind, Playback, Result, Segment, SegmentKind, Thumbnail, Trickplay,
};
use crate::settings::Credits;
use crate::{App, NextEpisode, NextEpisodeTime, PlayerState, TimeRange};

/// A segment that ends this close to the end of the video lasts until the end.
const END_MARGIN: Duration = Duration::from_secs(5);
/// When to offer the next episode if nobody knows where the credits are.
const DEFAULT_CREDITS: Duration = Duration::from_secs(30);

/// The data for the video in the player.
#[derive(Default)]
pub struct Preview {
    trickplay: Option<Trickplay>,
    segments: Vec<Segment>,
    /// What the mouse points at, and what the UI already shows.
    wanted: Option<Thumbnail>,
    shown: Option<Thumbnail>,
    /// Downloaded sheets, still compressed (up to 1 MB each).
    files: HashMap<u32, Arc<Vec<u8>>>,
    decoded: Option<(u32, RgbImage)>,
    loading: Option<(u32, AbortHandle)>,
}

impl Preview {
    fn stop_loading(&mut self) {
        if let Some((_, task)) = self.loading.take() {
            task.abort();
        }
    }
}

pub fn bind(app: &App, ctx: &Ctx) {
    let state = app.global::<PlayerState>();
    state.on_preview({
        let ctx = ctx.clone();
        move |seconds| {
            let time = Duration::try_from_secs_f32(seconds).unwrap_or_default();
            point_at(&ctx, time);
        }
    });
    state.on_skip_segment({
        let ctx = ctx.clone();
        move || {
            let Some(app) = ctx.app() else { return };
            let state = app.global::<PlayerState>();
            let position = Duration::try_from_secs_f32(state.get_video_position());
            let position = position.unwrap_or_default();
            let end = segment_at(&ctx.0.preview.lock().unwrap(), position).map(|s| s.end);
            let Some(end) = end.map(|end| end.as_secs_f32()) else {
                return;
            };
            let at_end = end >= state.get_video_duration() - END_MARGIN.as_secs_f32();
            if at_end && !state.get_next_episode().id.is_empty() {
                state.invoke_play_next_episode();
            } else {
                state.invoke_seek(end);
            }
        }
    });
    state.on_preview_ended({
        let ctx = ctx.clone();
        move || {
            let mut preview = ctx.0.preview.lock().unwrap();
            preview.stop_loading();
            preview.wanted = None;
            preview.decoded = None;
        }
    });
}

/// Forgets the previous video.
pub fn clear(app: &App, ctx: &Ctx) {
    let mut preview = ctx.0.preview.lock().unwrap();
    preview.stop_loading();
    *preview = Preview::default();
    let state = app.global::<PlayerState>();
    state.set_thumbnail(Default::default());
    state.set_thumbnail_ratio(0.0);
    state.set_preview_label(Default::default());
    state.set_segments(ModelRc::default());
    state.set_next_episode(Default::default());
    state.set_next_episode_image(Default::default());
    state.set_next_episode_time(Default::default());
}

/// Call once the video is starting; playback doesn't wait for any of this.
pub fn load(app: &App, load: &Load, client: Client, playback: &Playback) {
    if let Some(trickplay) = &playback.trickplay {
        let ratio = trickplay.width as f32 / trickplay.height as f32;
        app.global::<PlayerState>().set_thumbnail_ratio(ratio);
    }
    load.ctx.0.preview.lock().unwrap().trickplay = playback.trickplay.clone();

    let (load, playback) = (load.clone(), playback.clone());
    load.ctx.rt().clone().spawn(async move {
        let (segments, next) = tokio::join!(
            client.segments(&playback),
            next_episode(&client, &playback.item),
        );
        let segments = segments.unwrap_or_else(|e| {
            eprintln!("could not load media segments: {e}");
            vec![]
        });
        let job = next.as_ref().and_then(|next| {
            Some(images::Job {
                image: next.poster.clone()?,
                width: 320,
                show: Box::new(|app: &App, image| {
                    app.global::<PlayerState>().set_next_episode_image(image);
                }),
            })
        });
        let runtime = playback.item.runtime;
        let ctx = load.ctx.clone();
        load.ui(move |app| {
            let ranges = segments.iter().map(|segment| TimeRange {
                start: segment.start.as_secs_f32(),
                end: segment.end.as_secs_f32(),
                label: name(segment.kind).into(),
            });
            let ranges = ModelRc::new(VecModel::from_iter(ranges));
            let state = app.global::<PlayerState>();
            state.set_segments(ranges);
            if let (Some(next), Some(runtime)) = (next, runtime) {
                let credits = ctx.0.settings.lock().unwrap().credits;
                state.set_next_episode_time(next_episode_time(&segments, runtime, credits));
                state.set_next_episode(NextEpisode {
                    id: next.id.to_string().into(),
                    title: next.name.as_str().into(),
                    info: cards::join([
                        cards::episode_number(&next),
                        next.runtime.map(cards::duration),
                    ])
                    .into(),
                });
            }
            ctx.0.preview.lock().unwrap().segments = segments;
        });
        if let Some(job) = job {
            images::load_one(&load, &client, job).await;
        }
    });
}

async fn next_episode(client: &Client, item: &Item) -> Option<Item> {
    if item.kind != ItemKind::Episode {
        return None;
    }
    client.next_episode(item).await.unwrap_or_else(|e| {
        eprintln!("could not load the next episode: {e}");
        None
    })
}

/// Offers the next episode during the credits, and during a preview after them.
fn next_episode_time(segments: &[Segment], runtime: Duration, setting: Credits) -> NextEpisodeTime {
    let last = |kind| segments.iter().rfind(|segment| segment.kind == kind);
    let is_end = |segment: &Segment| segment.end + END_MARGIN >= runtime;
    let preview = last(SegmentKind::Preview).filter(|preview| is_end(preview));

    let (start, end, credits_end) = match (last(SegmentKind::Outro), preview) {
        (Some(credits), _) if is_end(credits) => (credits.start, runtime, Duration::ZERO),
        (Some(credits), Some(_)) => (credits.start, runtime, credits.end),
        (Some(credits), None) => (credits.start, credits.end, credits.end),
        (None, Some(preview)) => (preview.start, runtime, Duration::ZERO),
        (None, None) => (
            runtime.saturating_sub(DEFAULT_CREDITS),
            runtime,
            Duration::ZERO,
        ),
    };
    let (start, credits_end) = match setting {
        Credits::Both => (start, credits_end),
        Credits::NextEpisode => (start, Duration::ZERO),
        // Until then, there is a button for the credits alone.
        Credits::Skip => (start.max(credits_end), Duration::ZERO),
    };
    NextEpisodeTime {
        start: start.as_secs_f32(),
        end: end.as_secs_f32(),
        credits_end: credits_end.as_secs_f32(),
    }
}

fn name(kind: SegmentKind) -> &'static str {
    match kind {
        SegmentKind::Intro => "intro",
        SegmentKind::Outro => "credits",
        SegmentKind::Recap => "recap",
        SegmentKind::Preview => "preview",
        SegmentKind::Commercial => "commercial",
        SegmentKind::Unknown => "",
    }
}

fn segment_at(preview: &Preview, time: Duration) -> Option<&Segment> {
    let mut segments = preview.segments.iter();
    segments.find(|segment| (segment.start..segment.end).contains(&time))
}

fn point_at(ctx: &Ctx, time: Duration) {
    let Some(app) = ctx.app() else { return };
    let mut preview = ctx.0.preview.lock().unwrap();
    let label = segment_at(&preview, time).map_or("", |segment| name(segment.kind));
    app.global::<PlayerState>().set_preview_label(label.into());

    let Some(trickplay) = preview.trickplay.clone() else {
        return;
    };
    let wanted = trickplay.thumbnail(time);
    preview.wanted = Some(wanted);
    if show(&app, &mut preview) {
        return;
    }
    // Better nothing than a picture of some other part.
    app.global::<PlayerState>()
        .set_thumbnail(Default::default());
    preview.shown = None;

    let sheet = wanted.sheet;
    if matches!(&preview.loading, Some((loading, _)) if *loading == sheet) {
        return;
    }
    preview.stop_loading();
    let Some(client) = ctx.client() else { return };
    let file = preview.files.get(&sheet).cloned();
    let load = ctx.current_load();
    let task = ctx.rt().spawn(async move {
        // A missing sheet only leaves the preview empty.
        if let Err(e) = load_sheet(load, client, trickplay, sheet, file).await {
            eprintln!("could not load thumbnails: {e}");
        }
    });
    preview.loading = Some((sheet, task.abort_handle()));
}

async fn load_sheet(
    load: Load,
    client: Client,
    trickplay: Trickplay,
    sheet: u32,
    file: Option<Arc<Vec<u8>>>,
) -> Result<()> {
    let file = match file {
        Some(file) => file,
        None => Arc::new(client.trickplay_sheet(&trickplay, sheet).await?),
    };
    let data = file.clone();
    let decoded = tokio::task::spawn_blocking(move || {
        image::load_from_memory(&data).map(|image| image.into_rgb8())
    });
    let Ok(Ok(decoded)) = decoded.await else {
        return Ok(());
    };
    let ctx = load.ctx.clone();
    load.ui(move |app| {
        let mut preview = ctx.0.preview.lock().unwrap();
        preview.files.insert(sheet, file);
        // The mouse may be somewhere else by now.
        if preview.wanted.is_some_and(|wanted| wanted.sheet == sheet) {
            preview.decoded = Some((sheet, decoded));
            preview.loading = None;
            show(app, &mut preview);
        }
    });
    Ok(())
}

/// Shows the wanted thumbnail. Returns false if its sheet isn't there yet.
fn show(app: &App, preview: &mut Preview) -> bool {
    if preview.wanted == preview.shown {
        return true;
    }
    let (Some(wanted), Some(trickplay), Some((sheet, image))) =
        (preview.wanted, &preview.trickplay, &preview.decoded)
    else {
        return false;
    };
    if *sheet != wanted.sheet {
        return false;
    }
    // The last sheet can be smaller than the others.
    let width = trickplay.width.min(image.width().saturating_sub(wanted.x));
    let height = trickplay
        .height
        .min(image.height().saturating_sub(wanted.y));
    if width == 0 || height == 0 {
        return false;
    }
    let part = image.view(wanted.x, wanted.y, width, height).to_image();
    let pixels = SharedPixelBuffer::clone_from_slice(part.as_raw(), width, height);
    app.global::<PlayerState>()
        .set_thumbnail(slint::Image::from_rgb8(pixels));
    preview.shown = Some(wanted);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_to_offer_the_next_episode() {
        let time_with = |setting, segments: &[(SegmentKind, u64, u64)]| {
            let segments: Vec<_> = segments
                .iter()
                .map(|(kind, start, end)| Segment {
                    kind: *kind,
                    start: Duration::from_secs(*start),
                    end: Duration::from_secs(*end),
                })
                .collect();
            let time = next_episode_time(&segments, Duration::from_secs(1000), setting);
            (time.start, time.end, time.credits_end)
        };
        let time = |segments: &[_]| time_with(Credits::Both, segments);
        use SegmentKind::{Intro, Outro, Preview};
        // Credits until (nearly) the end: nothing to skip to.
        assert_eq!(time(&[(Outro, 900, 997)]), (900.0, 1000.0, 0.0));
        // Something comes after the credits.
        assert_eq!(time(&[(Outro, 850, 940)]), (850.0, 940.0, 940.0));
        // That something is a preview.
        let segments = [(Outro, 850, 940), (Preview, 940, 1000)];
        assert_eq!(time(&segments), (850.0, 1000.0, 940.0));
        assert_eq!(
            time_with(Credits::NextEpisode, &segments),
            (850.0, 1000.0, 0.0)
        );
        assert_eq!(time_with(Credits::Skip, &segments), (940.0, 1000.0, 0.0));
        // Never.
        let segments = [(Outro, 850, 940)];
        assert_eq!(time_with(Credits::Skip, &segments), (940.0, 940.0, 0.0));
        assert_eq!(time(&[(Preview, 980, 1000)]), (980.0, 1000.0, 0.0));
        assert_eq!(time(&[(Intro, 0, 90)]), (970.0, 1000.0, 0.0));
    }
}
