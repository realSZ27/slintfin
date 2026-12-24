//! The thread that turns mpv property changes into `PlayerState` updates.

use libmpv2::{
    Error, Format, Mpv,
    events::{Event, PropertyData},
    mpv_end_file_reason,
};
use slint::ComponentHandle;

use crate::{App, PlayerState, TrackInfo};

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

fn tracks_model(tracks: Vec<(i32, String)>) -> slint::ModelRc<TrackInfo> {
    let items: Vec<TrackInfo> = tracks
        .into_iter()
        .map(|(id, label)| TrackInfo {
            id,
            label: label.into(),
        })
        .collect();
    slint::ModelRc::new(slint::VecModel::from(items))
}

/// Reads the track list through mpv's indexed sub-properties
/// (`track-list/N/...`). libmpv2 7.0.1 cannot read node-typed properties
/// (`PropertyData` has no node variant and `from_raw` hits `unimplemented!()`
/// for them), so observing/reading `track-list` itself as a node must be
/// avoided.
fn push_tracks(client: &Mpv, app_weak: &slint::Weak<App>) {
    let count = client.get_property::<i64>("track-list/count").unwrap_or(0);
    let mut audio: Vec<(i32, String)> = Vec::new();
    // id 0 means "off" (mapped to `sid=no` by the select callback)
    let mut subs: Vec<(i32, String)> = vec![(0, "Off".to_string())];

    for i in 0..count {
        let get = |key: &str| {
            client
                .get_property::<String>(&format!("track-list/{i}/{key}"))
                .ok()
        };
        let Some(kind) = get("type") else { continue };
        let Ok(id) = client.get_property::<i64>(&format!("track-list/{i}/id")) else {
            continue;
        };

        let parts: Vec<String> = [
            get("lang"),
            get("title"),
            get("codec").map(|c| format!("({c})")),
        ]
        .into_iter()
        .flatten()
        .collect();
        let label = if parts.is_empty() {
            format!("Track {id}")
        } else {
            parts.join(" - ")
        };

        match kind.as_str() {
            "audio" => audio.push((id as i32, label)),
            "sub" => subs.push((id as i32, label)),
            _ => {}
        }
    }

    let _ = app_weak.upgrade_in_event_loop(move |app| {
        app.global::<PlayerState>()
            .set_audio_tracks(tracks_model(audio));
        app.global::<PlayerState>()
            .set_subtitle_tracks(tracks_model(subs));
    });
}

/// Loads the external subtitles of the file that was just opened. mpv downloads
/// them before `sub-add` returns, so this has its own thread and client.
fn add_subtitles(client: &Mpv) {
    let subtitles = std::mem::take(&mut *super::SUBTITLES.lock().unwrap());
    if subtitles.is_empty() {
        return;
    }
    let path = client.get_property::<String>("path").ok();
    let client = match client.create_client(None) {
        Ok(client) => client,
        Err(e) => return eprintln!("mpv: no client for subtitles: {e}"),
    };
    std::thread::spawn(move || {
        for subtitle in subtitles {
            // Something else may be playing by now.
            if client.get_property::<String>("path").ok() != path {
                return;
            }
            let flag = if subtitle.select { "select" } else { "auto" };
            let args = [&subtitle.url, flag, &subtitle.title, &subtitle.language];
            if let Err(e) = client.command("sub-add", &args) {
                eprintln!("could not load subtitle {}: {e}", subtitle.title);
            }
        }
    });
}

/// `aid`/`sid` are "no", "auto" or a number; map anything non-numeric to 0.
fn parse_track_id(s: &str) -> i32 {
    s.parse().unwrap_or(0)
}

fn run_event_loop(client: Mpv, app_weak: slint::Weak<App>) {
    if let Err(e) = client.disable_deprecated_events() {
        eprintln!("mpv: disable_deprecated_events failed: {e}");
    }
    for (id, (name, format)) in [
        ("duration", Format::Double),
        ("time-pos", Format::Double),
        ("volume", Format::Double),
        ("mute", Format::String),
        ("pause", Format::String),
        ("media-title", Format::String),
        ("speed", Format::Double),
        // Currently selected tracks ("no", or a track id)
        ("aid", Format::String),
        ("sid", Format::String),
        // Observed only as a change signal; the string payload is ignored
        // and the list is re-read through `track-list/N/...`.
        ("track-list", Format::String),
    ]
    .into_iter()
    .enumerate()
    {
        if let Err(e) = client.observe_property(name, format, id as u64 + 1) {
            eprintln!("mpv: failed to observe {name}: {e}");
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
                ("aid", PropertyData::Str(s)) => {
                    let id = parse_track_id(s);
                    let _ = app_weak.upgrade_in_event_loop(move |app| {
                        app.global::<PlayerState>().set_current_audio_id(id)
                    });
                }
                ("aid", _) => {
                    let _ = app_weak.upgrade_in_event_loop(|app| {
                        app.global::<PlayerState>().set_current_audio_id(0)
                    });
                }
                ("sid", PropertyData::Str(s)) => {
                    let id = parse_track_id(s);
                    let _ = app_weak.upgrade_in_event_loop(move |app| {
                        app.global::<PlayerState>().set_current_subtitle_id(id)
                    });
                }
                ("sid", _) => {
                    let _ = app_weak.upgrade_in_event_loop(|app| {
                        app.global::<PlayerState>().set_current_subtitle_id(0)
                    });
                }
                ("track-list", _) => push_tracks(&client, &app_weak),
                _ => {}
            },

            Some(Ok(Event::FileLoaded)) => {
                push_tracks(&client, &app_weak);
                add_subtitles(&client);
            }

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
            Some(Err(e @ Error::Raw(_))) => push_ended(&app_weak, e.to_string()),
            Some(Err(e)) => eprintln!("mpv event error: {e}"),

            Some(Ok(_)) | None => {}
        }

        // check if event loop is still alive
        if app_weak.upgrade_in_event_loop(|_| {}).is_err() {
            break;
        }
    }
}
