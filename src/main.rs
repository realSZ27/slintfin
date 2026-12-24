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

// Not everything in there has a page yet (Quick Connect, for example).
#[allow(dead_code, unused_imports)]
mod jellyfin;
mod locale;
mod mpv;
mod pages;
mod session;
mod settings;
mod storage;

// Generates `App`, `TrackInfo`, ... from the .slint files that build.rs compiles.
slint::include_modules!();

fn main() {
    let mpv = mpv::create();
    let rt = tokio::runtime::Runtime::new().expect("failed to start tokio");

    let app = App::new().unwrap();

    mpv::spawn_event_thread(mpv, app.as_weak());
    mpv::bind_controls(&app, mpv);

    if let Err(error) = mpv::install_renderer(&app, mpv) {
        match error {
            slint::SetRenderingNotifierError::Unsupported => eprintln!(
                "This example requires the use of the GL backend. Please run with the environment variable SLINT_BACKEND=GL set."
            ),
            other => eprintln!("could not set rendering notifier: {other:?}"),
        }
        std::process::exit(1);
    }

    let ctx = pages::Ctx::new(&app, rt.handle(), mpv);
    session::bind(&app, &ctx);
    session::restore(&ctx);

    app.run().unwrap();
    ctx.shutdown();

    mpv::shutdown(mpv);
}
