/*
Copyright (c) 2024 maurges <contact@morj.men>

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons whom the Software is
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

// Without this, Windows opens a console next to the app. Debug builds keep it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// Not everything in there has a page yet (Quick Connect, for example).
#[allow(dead_code, unused_imports)]
mod jellyfin;
mod locale;
mod logging;
mod memory;
mod mpv;
mod pages;
mod seerr;
mod session;
mod settings;
mod storage;
mod units;
#[cfg(feature = "auto-update")]
mod updates;

// Generates `App`, `TrackInfo`, ... from the .slint files that build.rs compiles.
slint::include_modules!();

use settings::Settings;

fn main() {
    logging::init();
    let settings: Settings = storage::load(storage::SETTINGS).unwrap_or_default();
    logging::set_initial_level(settings.log_level);
    log::info!("{settings:?}");

    let mpv = mpv::create();
    mpv::forward_messages(mpv);
    // By default there would be a thread for every core, but they only wait for the
    // server. Images are decoded on other threads.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("failed to start tokio");

    // By default, Slint asks for OpenGL ES. mpv can do more with the desktop version,
    // and `Renderer::GpuNext` only draws pink with the ES driver of AMD.
    let backend = slint::BackendSelector::new().require_opengl();
    if let Err(e) = backend.select() {
        log::warn!("could not ask for desktop OpenGL: {e}");
    }
    let app = App::new().unwrap();
    #[cfg(feature = "auto-update")]
    let update_mode = settings.update_mode;

    mpv::spawn_event_thread(mpv, app.as_weak());
    mpv::bind_controls(&app, mpv);

    if let Err(error) = mpv::install_renderer(&app, mpv) {
        match error {
            slint::SetRenderingNotifierError::Unsupported => {
                log::error!("Slintfin needs OpenGL, which isn't available.")
            }
            other => log::error!("could not set rendering notifier: {other:?}"),
        }
        std::process::exit(1);
    }

    let ctx = pages::Ctx::new(&app, rt.handle(), mpv, settings);
    #[cfg(feature = "auto-update")]
    updates::check(&app, rt.handle(), update_mode);
    session::bind(&app, &ctx);
    session::restore(&ctx);

    app.run().unwrap();
    ctx.shutdown();

    mpv::shutdown(mpv);
    // Without this line, the app has crashed.
    log::info!("closed");
}
