//! Connects the player's Slint callbacks to mpv.

use libmpv2::Mpv;
use slint::ComponentHandle;

use crate::{App, PlayerState};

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
    // id <= 0 means "off" (`no`); otherwise the mpv track id.
    player.on_select_audio(move |id| set_track(mpv, "aid", id));
    player.on_select_subtitle(move |id| set_track(mpv, "sid", id));
    player.on_set_speed(move |val| {
        if let Err(e) = mpv.set_property("speed", val as f64) {
            eprintln!("set speed failed: {e}");
        }
    });
}

fn set_track(mpv: &Mpv, prop: &str, id: i32) {
    let value = if id <= 0 {
        "no".to_string()
    } else {
        id.to_string()
    };
    if let Err(e) = mpv.set_property(prop, value) {
        eprintln!("setting {prop} failed: {e}");
    }
}
