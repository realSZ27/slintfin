//! Draws mpv's video into a texture that Slint shows as an image.

use std::ffi::{CStr, CString, c_void};

use libmpv2::{
    Mpv,
    render::{OpenGLInitParams, RenderContext, RenderParam, RenderParamApiType, mpv_render_update},
};
use slint::ComponentHandle;

use super::gl;
use crate::{App, AppState, Page, PlayerState};

/// Hooks mpv's OpenGL rendering into Slint's rendering notifier.
pub fn install_renderer(
    app: &App,
    mpv: &'static Mpv,
) -> Result<(), slint::SetRenderingNotifierError> {
    let app_weak = app.as_weak();
    let mut renderer: Option<Renderer> = None;

    app.window()
        .set_rendering_notifier(move |state, graphics_api| match state {
            slint::RenderingState::RenderingSetup => {
                let get_proc_address = match graphics_api {
                    slint::GraphicsAPI::NativeOpenGL { get_proc_address } => *get_proc_address,
                    _ => panic!("Non-opengl graphics api"),
                };

                let context =
                    unsafe { glow::Context::from_loader_function_cstr(|s| get_proc_address(s)) };

                let mut new_renderer = match Renderer::new(mpv, context, get_proc_address) {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("failed to create mpv render context: {e}");
                        return;
                    }
                };

                let weak = app_weak.clone();
                new_renderer.mpv_gl.set_update_callback(move || {
                    let _ = weak.upgrade_in_event_loop(|app| app.window().request_redraw());
                });

                renderer = Some(new_renderer);
            }
            slint::RenderingState::BeforeRendering => {
                if let (Some(renderer), Some(app)) = (renderer.as_mut(), app_weak.upgrade()) {
                    if app.global::<AppState>().get_page() != Page::Player {
                        return;
                    }
                    // The player page fills the window.
                    let size = app.window().size();
                    let mb_texture = renderer.render(size.width, size.height);
                    if let Some(texture) = mb_texture {
                        app.global::<PlayerState>().set_texture(texture);
                    }
                }
            }
            slint::RenderingState::AfterRendering => {}
            slint::RenderingState::RenderingTeardown => {
                // GL context is still current here: the mpv render
                // context, FBO and texture are freed correctly.
                drop(renderer.take());
            }
            _ => {}
        })
}

// ---------------------------------------------------------------------------
// OpenGL function loading
// ---------------------------------------------------------------------------

/// libmpv2 requires the `ctx` of `OpenGLInitParams` to be `'static`, but
/// Slint's `get_proc_address` is only borrowed for the duration of the
/// `RenderingSetup` callback.
///
/// libmpv2 only invokes the resolver while `Mpv::create_render_context` runs
/// (it frees the boxed init params right after `mpv_render_context_create`
/// returns, and mpv resolves all GL symbols during context creation). So we
/// pass a type-erased pointer to the borrowed resolver and only dereference it
/// inside that window.
struct GlLoader(*const ());

type SlintResolver<'a> = &'a dyn Fn(&CStr) -> *const c_void;

impl GlLoader {
    /// The returned value must only be used while `resolver` is alive.
    fn new(resolver: &SlintResolver<'_>) -> Self {
        GlLoader(resolver as *const SlintResolver<'_> as *const ())
    }
}

fn gl_get_proc_address(loader: &GlLoader, name: &str) -> *mut c_void {
    let Ok(name) = CString::new(name) else {
        return std::ptr::null_mut();
    };
    // SAFETY: `loader.0` points at a `SlintResolver` that outlives the
    // `create_render_context` call, which is the only time this runs.
    let resolver = unsafe { &*(loader.0 as *const SlintResolver<'_>) };
    resolver(&name) as *mut c_void
}

// ---------------------------------------------------------------------------
// Renderer
// ---------------------------------------------------------------------------

struct Renderer {
    // Field order matters: fields drop in declaration order, so the mpv render
    // context goes first, then the GL texture/FBO, then the glow context.
    mpv_gl: RenderContext<'static>,
    texture: gl::Texture,
    gl: std::rc::Rc<glow::Context>,
}

impl Renderer {
    fn new(
        mpv: &'static Mpv,
        gl: glow::Context,
        get_proc_address: SlintResolver<'_>,
    ) -> libmpv2::Result<Self> {
        let gl = std::rc::Rc::new(gl);
        // random size, will be set for real in render
        let texture = unsafe { gl::Texture::new(&gl, 320, 200) };

        let mpv_gl = mpv.create_render_context(vec![
            RenderParam::ApiType(RenderParamApiType::OpenGl),
            RenderParam::InitParams(OpenGLInitParams {
                get_proc_address: gl_get_proc_address,
                ctx: GlLoader::new(&get_proc_address),
            }),
        ])?;

        // The update callback is installed by the caller (it needs the
        // `Weak<App>`); setting it fires once immediately, which triggers the
        // first redraw.
        Ok(Self {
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
            let flags = self.mpv_gl.update().unwrap_or(mpv_render_update::Frame);
            if !recreated && flags & mpv_render_update::Frame == 0 {
                return None;
            }

            self.texture.with_texture_as_active_fbo(|| {
                // `false` = no Y flip (Slint samples the texture bottom-up,
                // which already matches what mpv writes into the FBO).
                if let Err(e) = self.mpv_gl.render::<GlLoader>(
                    self.texture.fbo.0.get() as i32,
                    self.texture.width as i32,
                    self.texture.height as i32,
                    false,
                ) {
                    eprintln!("mpv render error: {e}");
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
