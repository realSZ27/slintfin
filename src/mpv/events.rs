//! The thread that turns mpv property changes into `PlayerState` updates.

use libmpv2::{
    Error, Format, Mpv,
    events::{Event, PropertyData},
    mpv_end_file_reason,
};
use slint::ComponentHandle;

use super::describe;
use crate::{App, PlayerState, TimeRange};

/// Starts the thread that turns mpv property changes into Slint property
/// updates. It uses its own client handle (own event queue).
pub fn spawn_event_thread(mpv: &'static Mpv, app_weak: slint::Weak<App>) {
    let client = mpv
        .create_client(None)
        .expect("failed to create mpv event client");
    std::thread::spawn(move || run_event_loop(client, app_weak));
}

fn push_ended(app_weak: &slint::Weak<App>, error: String) {
    let _ = app_weak.upgrade_in_event_loop(move |app| {
        app.global::<PlayerState>().invoke_ended(error.into());
    });
}

fn push_volume(client: &Mpv, app_weak: &slint::Weak<App>) {
    // If not available, set to zero
    let value = client.get_property::<f64>("volume").unwrap_or(0.0);
    let _ = app_weak.upgrade_in_event_loop(move |app| {
        app.global::<PlayerState>().set_video_volume(value as f32);
    });
}

/// The parts of the video that are in memory or on disk, from the JSON that mpv
/// gives for `demuxer-cache-state`.
fn cached_ranges(state: &str) -> Vec<TimeRange> {
    let state: serde_json::Value = serde_json::from_str(state).unwrap_or_default();
    let ranges = state["seekable-ranges"].as_array();
    let ranges = ranges.into_iter().flatten().filter_map(|range| {
        Some(TimeRange {
            start: range["start"].as_f64()? as f32,
            end: range["end"].as_f64()? as f32,
            label: Default::default(),
        })
    });
    ranges.collect()
}

fn run_event_loop(client: Mpv, app_weak: slint::Weak<App>) {
    if let Err(e) = client.disable_deprecated_events() {
        log::error!("mpv: disable_deprecated_events failed: {}", describe(&e));
    }
    for (id, (name, format)) in [
        ("duration", Format::Double),
        ("time-pos", Format::Double),
        ("volume", Format::Double),
        ("mute", Format::String),
        ("pause", Format::String),
        ("media-title", Format::String),
        ("speed", Format::Double),
        // A node, but as a string it is JSON.
        ("demuxer-cache-state", Format::String),
    ]
    .into_iter()
    .enumerate()
    {
        if let Err(e) = client.observe_property(name, format, id as u64 + 1) {
            log::error!("mpv: failed to observe {name}: {}", describe(&e));
        }
    }

    loop {
        match client.wait_event(1.0) {
            Some(Ok(Event::Shutdown)) => break,

            Some(Ok(Event::PropertyChange { name, change, .. })) => match (name, change) {
                ("duration", PropertyData::Double(t)) => {
                    let _ = app_weak.upgrade_in_event_loop(move |app| {
                        app.global::<PlayerState>().set_video_duration(t as f32);
                    });
                }
                ("duration", PropertyData::None) => {
                    let _ = app_weak.upgrade_in_event_loop(|app| {
                        app.global::<PlayerState>().set_video_duration(0.0)
                    });
                }
                ("time-pos", PropertyData::Double(t)) => {
                    let _ = app_weak.upgrade_in_event_loop(move |app| {
                        app.global::<PlayerState>().set_video_position(t as f32);
                    });
                }
                ("time-pos", PropertyData::None) => {
                    let _ = app_weak.upgrade_in_event_loop(|app| {
                        app.global::<PlayerState>().set_video_position(0.0)
                    });
                }
                ("volume", PropertyData::Double(v)) => {
                    let _ = app_weak.upgrade_in_event_loop(move |app| {
                        app.global::<PlayerState>().set_video_volume(v as f32);
                    });
                }
                ("pause", PropertyData::Str(s)) => {
                    let paused = s == "yes";
                    let _ = app_weak.upgrade_in_event_loop(move |app| {
                        app.global::<PlayerState>().set_paused(paused);
                    });
                }
                ("mute", change) => {
                    let muted = matches!(change, PropertyData::Str("yes"));
                    let _ = app_weak.upgrade_in_event_loop(move |app| {
                        app.global::<PlayerState>().set_muted(muted);
                    });
                    // update volume value just in case (see below)
                    push_volume(&client, &app_weak);
                }
                ("media-title", PropertyData::Str(s)) => {
                    let title = s.to_string();
                    let _ = app_weak.upgrade_in_event_loop(move |app| {
                        app.global::<PlayerState>().set_video_title(title.into());
                    });
                }
                ("media-title", PropertyData::None) => {
                    let _ = app_weak.upgrade_in_event_loop(|app| {
                        app.global::<PlayerState>()
                            .set_video_title(Default::default())
                    });
                }
                ("speed", PropertyData::Double(v)) => {
                    let _ = app_weak.upgrade_in_event_loop(move |app| {
                        app.global::<PlayerState>().set_playback_speed(v as f32);
                    });
                }
                ("demuxer-cache-state", change) => {
                    let ranges = match change {
                        PropertyData::Str(state) => cached_ranges(state),
                        _ => vec![],
                    };
                    let _ = app_weak.upgrade_in_event_loop(move |app| {
                        let ranges = slint::ModelRc::new(slint::VecModel::from(ranges));
                        app.global::<PlayerState>().set_buffered(ranges);
                    });
                }
                _ => {}
            },

            Some(Ok(Event::QueueOverflow)) => log::warn!("lost events of mpv"),

            Some(Ok(Event::FileLoaded)) => super::tracks::file_loaded(&client),

            // Volume event is not emitted when changing from undefined
            // to some number, so we workaround.
            Some(Ok(Event::AudioReconfig | Event::VideoReconfig)) => {
                push_volume(&client, &app_weak);
            }
            Some(Ok(Event::PlaybackRestart)) => {
                push_volume(&client, &app_weak);
                let _ = app_weak.upgrade_in_event_loop(|app| {
                    app.global::<PlayerState>().set_loading(false);
                });
            }

            Some(Ok(Event::EndFile(mpv_end_file_reason::Eof))) => {
                push_ended(&app_weak, String::new());
            }
            // A file failed to load; no other event we use carries an mpv error.
            Some(Err(e @ Error::Raw(_))) => push_ended(&app_weak, describe(&e)),
            Some(Err(e)) => log::error!("mpv event error: {}", describe(&e)),

            Some(Ok(_)) | None => {}
        }

        // check if event loop is still alive
        if app_weak.upgrade_in_event_loop(|_| {}).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_state() {
        let state = r#"{"cache-end":9.5,"seekable-ranges":[{"start":1.0,"end":9.5}]}"#;
        let ranges = cached_ranges(state);
        assert_eq!(ranges.len(), 1);
        assert_eq!((ranges[0].start, ranges[0].end), (1.0, 9.5));
        assert!(cached_ranges("").is_empty());
    }
}
