/*
Copyright (c) 2024 maurges <contact@morj.men>

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
*/

//! Everything that touches libmpv2: instance creation, the OpenGL render
//! context, the event thread, and the UI callbacks that control playback.
//!
//! Ownership / threading model
//! ---------------------------
//! * `Mpv` is `Send + Sync` and `Mpv::with_initializer()` already calls
//!   `mpv_initialize()`. There is no separate `initialize()` any more.
//! * `RenderContext` needs the `Mpv` to outlive it, and Slint's rendering notifier must
//!   be `'static`. Instead of transmuting the lifetime, the `Mpv` is leaked with
//!   `Box::leak`, which gives a genuine `&'static Mpv`. The render context is
//!   still dropped explicitly in `RenderingTeardown`, on the GL thread, with the
//!   GL context current. The leaked core is shut down with the `quit` command
//!   when the window closes and the OS reclaims the memory at process exit.
//! * `RenderContext` is `!Send`. It is created, used and dropped only inside
//!   the Slint rendering notifier (the render thread).
//! * The mpv event queue is polled from a worker thread that owns its *own*
//!   client handle (`Mpv::create_client`), so `wait_event` is never called from
//!   two threads on the same handle.
//! * The update callback only captures a `slint::Weak<App>` (which is `Send`)
//!   and hops to the Slint event loop to call `request_redraw()`.
//!
//! * [`context`]: mpv's API for drawing with OpenGL
//! * [`controls`]: UI callbacks -> mpv
//! * [`events`]: mpv property changes -> UI
//! * [`render`]: mpv video -> Slint image
//! * [`tracks`]: which audio and subtitles are playing
//! * [`stats`]: numbers about the playback

mod context;
mod controls;
mod events;
mod gl;
mod render;
mod stats;
mod tracks;

pub use context::can_choose_renderer;
pub use controls::bind_controls;
pub use events::spawn_event_thread;
pub use render::{install_renderer, play, set_renderer};
pub use stats::stats;
pub use tracks::{ExternalSubtitle, Subtitle, select_tracks};

use libmpv2::Mpv;

/// Creates the mpv instance. It is leaked on purpose, see the module docs.
pub fn create() -> &'static Mpv {
    // `Mpv::with_initializer` creates the handle, runs the closure (options
    // can only be set here, before init) and then calls `mpv_initialize`.
    let mpv = Mpv::with_initializer(|init| {
        init.set_option("terminal", "no")?;
        // Render through the render API (no mpv-owned window).
        init.set_option("vo", "libmpv")?;
        // By default mpv hands over frames early, and then blocks while drawing
        // until it's time to show them. That is Slint's thread, so everything
        // else would only move at the frame rate of the video.
        init.set_option("video-timing-offset", 0)?;
        // Decode on the GPU where that is reliable, and on the CPU otherwise.
        init.set_option("hwdec", "auto-safe")?;
        // In percent. Same as `maximum` in ui/components/volume-bar.slint.
        init.set_option("volume-max", 150)?;
        Ok(())
    })
    .expect("failed to create mpv instance");

    Box::leak(Box::new(mpv))
}

/// What the Jellyfin layer hands to mpv to start playback.
pub struct PlayRequest {
    /// Direct-play stream URL (already includes whatever auth the server needs).
    pub url: String,
    /// Shown in the UI instead of the raw URL.
    pub title: String,
    /// Resume position in seconds.
    pub start_seconds: Option<f64>,
    /// The number mpv gives to the audio track. `None` lets mpv pick one.
    pub audio: Option<usize>,
    pub subtitle: Subtitle,
}

/// Sets how much of a video is downloaded ahead, in MiB. All of it is in RAM.
/// A quarter more is kept for seeking back.
pub fn set_buffer(mpv: &Mpv, size: i32) {
    for (option, size) in [
        ("demuxer-max-bytes", size),
        ("demuxer-max-back-bytes", size / 4),
    ] {
        if let Err(e) = mpv.set_property(option, format!("{size}MiB")) {
            log!("setting {option} failed: {e}");
        }
    }
}

/// Starts playing `req`, replacing whatever is playing. Only [`play`] calls this.
fn load(mpv: &Mpv, req: &PlayRequest) -> libmpv2::Result<()> {
    // Global option, so set it every time.
    mpv.set_property("force-media-title", req.title.as_str())?;
    // `pause` outlives the file it was set on.
    mpv.set_property("pause", "no")?;
    let (audio, subtitle) = tracks::prepare(req.audio, &req.subtitle);
    let options = format!(
        "start={:.3},aid={audio},sid={subtitle}",
        req.start_seconds.unwrap_or(0.0),
    );
    // loadfile <url> <flags> [<index>] <per-file options>  (index -1 = default)
    if context::api_version() >= (2, 3) {
        mpv.command("loadfile", &[&req.url, "replace", "-1", &options])
    } else {
        // The index came with mpv 0.38. Ubuntu 24.04, and so the AppImage, has 0.37.
        mpv.command("loadfile", &[&req.url, "replace", &options])
    }
}

/// Stops playing, and frees the downloaded part of the video.
pub fn stop(mpv: &Mpv) {
    render::forget_request();
    if let Err(e) = mpv.command("stop", &[]) {
        log!("stop failed: {e}");
    }
}

/// Call after the window closed. The render context was already dropped in
/// `RenderingTeardown`; this asks the (leaked) core to shut down so the event
/// thread sees `Shutdown`.
pub fn shutdown(mpv: &'static Mpv) {
    let _ = mpv.command("quit", &[]);
}
