//! Connects the player's Slint callbacks to mpv.

use libmpv2::Mpv;
use slint::ComponentHandle;

use super::describe;
use crate::{App, AspectRatio, PlayerState};

/// Connects the Slint callbacks (pause, seek, tracks, ...) to mpv.
pub fn bind_controls(app: &App, mpv: &'static Mpv) {
    let player = app.global::<PlayerState>();
    // Cycling the property avoids reading it back as `bool`:
    // libmpv2 7.0.1's `get_property::<bool>` reserves one byte while mpv
    // writes a C `int`.
    player.on_toggle_pause(move || {
        if let Err(e) = mpv.command("cycle", &["pause"]) {
            log::error!("toggle pause failed: {}", describe(&e));
        }
    });
    player.on_toggle_mute(move || {
        if let Err(e) = mpv.command("cycle", &["mute"]) {
            log::error!("toggle mute failed: {}", describe(&e));
        }
    });
    player.on_skip(move |seconds| {
        if let Err(e) = mpv.command("seek", &[&seconds.to_string()]) {
            log::error!("skip failed: {}", describe(&e));
        }
    });
    player.on_seek(move |val| {
        if let Err(e) = mpv.set_property("time-pos", val as f64) {
            log::error!("seek failed: {}", describe(&e));
        }
    });
    player.on_set_volume(move |val| {
        if let Err(e) = mpv.set_property("volume", val as f64) {
            log::error!("set volume failed: {}", describe(&e));
        }
    });
    player.on_set_speed(move |val| {
        if let Err(e) = mpv.set_property("speed", val as f64) {
            log::error!("set speed failed: {}", describe(&e));
        }
    });
    player.on_set_subtitle_delay({
        let app = app.as_weak();
        move |seconds| {
            if let Some(app) = app.upgrade() {
                set_subtitle_delay(&app, mpv, seconds as f64);
            }
        }
    });
    player.on_type_subtitle_delay({
        let app = app.as_weak();
        move |text| {
            if let (Some(app), Some(seconds)) = (app.upgrade(), parse_seconds(&text)) {
                set_subtitle_delay(&app, mpv, seconds);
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
                return log::error!("set aspect ratio failed: {}", describe(&e));
            }
            if let Some(app) = app.upgrade() {
                app.global::<PlayerState>().set_aspect(aspect);
            }
        }
    });
}

fn set_subtitle_delay(app: &App, mpv: &Mpv, seconds: f64) {
    // To milliseconds. Without this, steps of 0.1 add up to 0.30000001.
    let seconds = (seconds * 1000.0).round() / 1000.0;
    if let Err(e) = mpv.set_property("sub-delay", seconds) {
        return log::error!("set subtitle delay failed: {}", describe(&e));
    }
    app.global::<PlayerState>()
        .set_subtitle_delay(seconds as f32);
}

/// Reads "-1.5", and also "1,5 s". Nothing is 0. `None` if it isn't a number (yet).
fn parse_seconds(text: &str) -> Option<f64> {
    let text = text.replace(',', ".").replace('−', "-");
    let text = text.trim().trim_end_matches('s').trim_end();
    if text.is_empty() {
        return Some(0.0);
    }
    text.parse()
        .ok()
        .filter(|seconds: &f64| seconds.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_seconds() {
        assert_eq!(parse_seconds("-1.25"), Some(-1.25));
        assert_eq!(parse_seconds("−0,5 s"), Some(-0.5));
        assert_eq!(parse_seconds("+2"), Some(2.0));
        assert_eq!(parse_seconds(" "), Some(0.0));
        for text in ["-", "abc", "nan", "inf"] {
            assert_eq!(parse_seconds(text), None);
        }
    }
}
