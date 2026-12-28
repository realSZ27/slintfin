//! Draws mpv's video into a texture that Slint shows as an image.
//!
//! What mpv needs for that takes over 100 MB, so it only exists while the player
//! page is showing. mpv can't start a video without it, so [`play`] waits for it.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use libmpv2::Mpv;
use slint::ComponentHandle;

use super::{
    PlayRequest,
    context::{GetProcAddress, RenderContext},
    describe, gl,
};
use crate::settings::Renderer;
use crate::{App, AppState, Page, PlayerState, memory};

/// How long the drawing stays after leaving the player. mpv is still busy stopping
/// the video then; without the drawing, it would leave a lot of memory behind.
const LINGER: Duration = Duration::from_secs(1);

/// Whether to use `Renderer::GpuNext`.
static GPU_NEXT: AtomicBool = AtomicBool::new(false);

/// The connection between [`play`] and the drawing.
static PLAYER: Mutex<Player> = Mutex::new(Player {
    can_draw: false,
    request: None,
});

struct Player {
    can_draw: bool,
    /// What to play once it can.
    request: Option<PlayRequest>,
}

/// Starts playing `request`, replacing whatever is playing. The player page has to
/// be showing.
pub fn play(mpv: &Mpv, request: PlayRequest) -> libmpv2::Result<()> {
    let mut player = PLAYER.lock().unwrap();
    if player.can_draw {
        return super::load(mpv, &request);
    }
    player.request = Some(request);
    Ok(())
}

pub(super) fn forget_request() {
    PLAYER.lock().unwrap().request = None;
}

/// Applies the next time that the player page opens.
pub fn set_renderer(renderer: Renderer) {
    GPU_NEXT.store(renderer == Renderer::GpuNext, Ordering::Relaxed);
}

fn wanted_renderer() -> Renderer {
    match GPU_NEXT.load(Ordering::Relaxed) {
        true => Renderer::GpuNext,
        false => Renderer::Gpu,
    }
}

/// Hooks mpv's OpenGL rendering into Slint's rendering notifier.
pub fn install_renderer(
    app: &App,
    mpv: &'static Mpv,
) -> Result<(), slint::SetRenderingNotifierError> {
    let app_weak = app.as_weak();
    let mut drawing: Option<Drawing> = None;
    // When the player page closed, until the drawing is freed.
    let mut left: Option<Instant> = None;

    app.window()
        .set_rendering_notifier(move |state, graphics_api| match state {
            slint::RenderingState::RenderingSetup => log_graphics(graphics_api),
            slint::RenderingState::BeforeRendering => {
                let Some(app) = app_weak.upgrade() else {
                    return;
                };
                if app.global::<AppState>().get_page() != Page::Player {
                    if !PLAYER.lock().unwrap().can_draw {
                        return;
                    }
                    match left {
                        None => {
                            left = Some(Instant::now());
                            let app = app_weak.clone();
                            slint::Timer::single_shot(LINGER, move || {
                                if let Some(app) = app.upgrade() {
                                    app.window().request_redraw();
                                }
                            });
                        }
                        Some(time) if time.elapsed() >= LINGER => {
                            left = None;
                            PLAYER.lock().unwrap().can_draw = false;
                            drop(drawing.take());
                            memory::free_soon(&app);
                        }
                        Some(_) => {}
                    }
                    return;
                }
                if left.take().is_some()
                    && let Some(old) = &mut drawing
                {
                    // Opened again already.
                    old.is_shown = false;
                    if old.renderer != wanted_renderer() {
                        // mpv only allows one at a time.
                        PLAYER.lock().unwrap().can_draw = false;
                        drop(drawing.take());
                    }
                }
                if !PLAYER.lock().unwrap().can_draw {
                    drawing = create(mpv, graphics_api, &app_weak);
                    // Without a drawing there is at least sound.
                    let mut player = PLAYER.lock().unwrap();
                    player.can_draw = true;
                    if let Some(request) = player.request.take()
                        && let Err(e) = super::load(mpv, &request)
                    {
                        let _ = app_weak.upgrade_in_event_loop(move |app| {
                            app.global::<PlayerState>()
                                .invoke_ended(describe(&e).into());
                        });
                    }
                }
                if let Some(drawing) = &mut drawing {
                    // The player page fills the window.
                    let size = app.window().size();
                    let mb_texture = drawing.render(size.width, size.height);
                    if let Some(texture) = mb_texture {
                        app.global::<PlayerState>().set_texture(texture);
                    }
                }
            }
            slint::RenderingState::AfterRendering => {}
            slint::RenderingState::RenderingTeardown => {
                // GL context is still current here: the mpv render
                // context, FBO and texture are freed correctly.
                drop(drawing.take());
                PLAYER.lock().unwrap().can_draw = false;
            }
            _ => {}
        })
}

fn log_graphics(graphics_api: &slint::GraphicsAPI) {
    use glow::HasContext;
    let slint::GraphicsAPI::NativeOpenGL { get_proc_address } = graphics_api else {
        return log::error!("not using OpenGL, but {graphics_api:?}");
    };
    let names = [glow::RENDERER, glow::VENDOR, glow::VERSION];
    // SAFETY: Slint calls the notifier while its context is current.
    let [renderer, vendor, version] = unsafe {
        let gl = glow::Context::from_loader_function_cstr(|name| get_proc_address(name));
        names.map(|name| gl.get_parameter_string(name))
    };
    log::info!("drawing with {renderer} by {vendor}, OpenGL {version}");
}

fn redraw_soon(app: &slint::Weak<App>) {
    let _ = app.upgrade_in_event_loop(|app| app.window().request_redraw());
}

fn create(
    mpv: &'static Mpv,
    graphics_api: &slint::GraphicsAPI,
    app: &slint::Weak<App>,
) -> Option<Drawing> {
    log::debug!("creating mpv's {:?} renderer", wanted_renderer());
    let get_proc_address = match graphics_api {
        slint::GraphicsAPI::NativeOpenGL { get_proc_address } => *get_proc_address,
        _ => panic!("Non-opengl graphics api"),
    };
    let context = unsafe { glow::Context::from_loader_function_cstr(|s| get_proc_address(s)) };
    let app = app.clone();
    // Called once right away, which triggers the first redraw.
    let on_update = move || redraw_soon(&app);
    Drawing::new(mpv, wanted_renderer(), context, get_proc_address, on_update)
        .inspect_err(|e| log::error!("failed to create mpv render context: {}", describe(e)))
        .ok()
}

struct Drawing {
    renderer: Renderer,
    /// Whether Slint has the texture.
    is_shown: bool,
    // Field order matters: fields drop in declaration order, so the mpv render
    // context goes first, then the GL texture/FBO, then the glow context.
    mpv_gl: RenderContext,
    texture: gl::Texture,
    gl: std::rc::Rc<glow::Context>,
}

impl Drawing {
    fn new(
        mpv: &'static Mpv,
        renderer: Renderer,
        gl: glow::Context,
        get_proc_address: GetProcAddress<'_>,
        on_update: impl Fn() + Send + Sync + 'static,
    ) -> libmpv2::Result<Self> {
        let gl = std::rc::Rc::new(gl);
        // random size, will be set for real in render
        let texture = unsafe { gl::Texture::new(&gl, 320, 200) };

        let mpv_gl = RenderContext::new(mpv, renderer, get_proc_address, on_update)?;
        Ok(Self {
            renderer,
            is_shown: false,
            mpv_gl,
            texture,
            gl,
        })
    }

    /// Returns `Some` when a texture has changed, and None if previous one has
    /// been rendered to
    fn render(&mut self, width: u32, height: u32) -> Option<slint::Image> {
        if width == 0 || height == 0 {
            return None;
        }

        let recreated = unsafe {
            let gl = &self.gl;

            let recreated = if self.texture.width != width || self.texture.height != height {
                self.texture = gl::Texture::new(gl, width, height);
                true
            } else {
                false
            };

            // Often only the controls have changed.
            let has_frame = self.mpv_gl.has_frame();
            if !recreated && !has_frame && self.is_shown {
                return None;
            }

            self.texture.with_texture_as_active_fbo(|| {
                if let Err(e) = self.mpv_gl.render(
                    self.texture.fbo.0.get(),
                    self.texture.width,
                    self.texture.height,
                ) {
                    log::error!("mpv render error: {}", describe(&e));
                }
            });

            recreated
        };

        if recreated || !self.is_shown {
            self.is_shown = true;
            let texture = unsafe {
                slint::BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(
                    self.texture.texture.0,
                    (self.texture.width, self.texture.height).into(),
                )
                .build()
            };
            Some(texture)
        } else {
            None
        }
    }
}
