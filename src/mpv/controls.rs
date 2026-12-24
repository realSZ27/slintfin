//! Connects the player's Slint callbacks to mpv.

use libmpv2::Mpv;
use slint::ComponentHandle;

use crate::{App, AspectRatio, PlayerState};

/// Connects the Slint callbacks (pause, seek, tracks, ...) to mpv.
pub fn bind_controls(app: &App, mpv: &'static Mpv) {
    let player = app.global::<PlayerState>();
    // Cycling the property avoids reading it back as `bool`:
    // libmpv2 7.0.1's `get_property::<bool>` reserves one byte while mpv
    // writes a C `int`.
    player.on_toggle_pause(move || {
        if let Err(e) = mpv.command("cycle", &["pause"]) {
            eprintln!("toggle pause failed: {e}");
        }
    });
    player.on_toggle_mute(move || {
        if let Err(e) = mpv.command("cycle", &["mute"]) {
            eprintln!("toggle mute failed: {e}");
        }
    });
    player.on_skip(move |seconds| {
        if let Err(e) = mpv.command("seek", &[&seconds.to_string()]) {
            eprintln!("skip failed: {e}");
        }
    });
    player.on_seek(move |val| {
        if let Err(e) = mpv.set_property("time-pos", val as f64) {
            eprintln!("seek failed: {e}");
        }
    });
    player.on_set_volume(move |val| {
        if let Err(e) = mpv.set_property("volume", val as f64) {
            eprintln!("set volume failed: {e}");
        }
    });
    player.on_set_speed(move |val| {
        if let Err(e) = mpv.set_property("speed", val as f64) {
            eprintln!("set speed failed: {e}");
        }
    });
    player.on_set_subtitle_delay({
        let app = app.as_weak();
        move |seconds| {
            // Without this, steps of 0.1 add up to 0.30000001.
            let seconds = (seconds as f64 * 10.0).round() / 10.0;
            if let Err(e) = mpv.set_property("sub-delay", seconds) {
                return eprintln!("set subtitle delay failed: {e}");
            }
            if let Some(app) = app.upgrade() {
                app.global::<PlayerState>()
                    .set_subtitle_delay(seconds as f32);
            }
        }
    });
    player.on_set_aspect({
        let app = app.as_weak();
        move |aspect| {
            let (keep, crop) = match aspect {
                AspectRatio::Auto => ("yes", 0.0),
                AspectRatio::Cover => ("yes", 1.0),
                AspectRatio::Stretch => ("no", 0.0),
            };
            let result = mpv
                .set_property("keepaspect", keep)
                .and_then(|()| mpv.set_property("panscan", crop));
            if let Err(e) = result {
                return eprintln!("set aspect ratio failed: {e}");
            }
            if let Some(app) = app.upgrade() {
                app.global::<PlayerState>().set_aspect(aspect);
            }
        }
    });
}
