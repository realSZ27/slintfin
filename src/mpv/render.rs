//! Draws mpv's video into a texture that Slint shows as an image.

use std::sync::atomic::{AtomicBool, Ordering};

use libmpv2::Mpv;
use slint::ComponentHandle;

use super::{
    context::{GetProcAddress, RenderContext},
    gl,
};
use crate::settings::Renderer;
use crate::{App, AppState, Page, PlayerState};

/// Whether to use `Renderer::GpuNext`.
static GPU_NEXT: AtomicBool = AtomicBool::new(false);

/// Applies the next time that the window is drawn. Don't change it while something
/// is playing, that would end the video.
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

    app.window()
        .set_rendering_notifier(move |state, graphics_api| match state {
            slint::RenderingState::RenderingSetup => {
                drawing = create(mpv, graphics_api, &app_weak);
            }
            slint::RenderingState::BeforeRendering => {
                if let Some(old) = &drawing
                    && old.renderer != wanted_renderer()
                {
                    // mpv only allows one at a time.
                    drop(drawing.take());
                    drawing = create(mpv, graphics_api, &app_weak);
                }
                if let (Some(drawing), Some(app)) = (drawing.as_mut(), app_weak.upgrade()) {
                    if app.global::<AppState>().get_page() != Page::Player {
                        return;
                    }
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
            }
            _ => {}
        })
}

fn create(
    mpv: &'static Mpv,
    graphics_api: &slint::GraphicsAPI,
    app: &slint::Weak<App>,
) -> Option<Drawing> {
    let get_proc_address = match graphics_api {
        slint::GraphicsAPI::NativeOpenGL { get_proc_address } => *get_proc_address,
        _ => panic!("Non-opengl graphics api"),
    };
    let context = unsafe { glow::Context::from_loader_function_cstr(|s| get_proc_address(s)) };
    let app = app.clone();
    // Called once right away, which triggers the first redraw.
    let on_update = move || {
        let _ = app.upgrade_in_event_loop(|app| app.window().request_redraw());
    };
    Drawing::new(mpv, wanted_renderer(), context, get_proc_address, on_update)
        .inspect_err(|e| log!("failed to create mpv render context: {e}"))
        .ok()
}

struct Drawing {
    renderer: Renderer,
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
            if !recreated && !has_frame {
                return None;
            }

            self.texture.with_texture_as_active_fbo(|| {
                if let Err(e) = self.mpv_gl.render(
                    self.texture.fbo.0.get(),
                    self.texture.width,
                    self.texture.height,
                ) {
                    log!("mpv render error: {e}");
                }
            });

            recreated
        };

        if recreated {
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
