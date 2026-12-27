//! mpv's OpenGL render API. `libmpv2` has a wrapper for it, too, but that can't
//! select the renderer, and gives mpv a framebuffer struct that is too short.

use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr,
};

use libmpv2::{Error, Mpv, Result};
use libmpv2_sys as sys;

use crate::settings::Renderer;

/// `MPV_RENDER_PARAM_RENDERER`, which is newer than the bindings. Versions of mpv
/// that don't know it ignore it, and only have `Renderer::Gpu`.
const PARAM_RENDERER: sys::mpv_render_param_type = 23;

/// Whether this version of mpv has more than one renderer.
pub fn can_choose_renderer() -> bool {
    // Came with mpv 0.43.
    api_version() >= (2, 7)
}

/// Major and minor version of the API of the mpv that is running, which can be older
/// or newer than the bindings.
pub fn api_version() -> (u32, u32) {
    // SAFETY: has no requirements.
    let version = unsafe { sys::mpv_client_api_version() } as u32;
    (version >> 16, version & 0xffff)
}

pub type GetProcAddress<'a> = &'a dyn Fn(&CStr) -> *const c_void;

/// Everything has to be called on the render thread, while the OpenGL context is
/// current. That includes dropping it.
pub struct RenderContext {
    context: *mut sys::mpv_render_context,
    /// What the update callback gets. Freed after the context.
    on_update: *mut Box<dyn Fn() + Send + Sync>,
}

impl RenderContext {
    /// `on_update` is called on any thread when there is something new to draw, and
    /// must not call mpv.
    pub fn new(
        mpv: &'static Mpv,
        renderer: Renderer,
        get_proc_address: GetProcAddress<'_>,
        on_update: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let mut init = sys::mpv_opengl_init_params {
            get_proc_address: Some(resolve),
            // mpv only looks up functions while it creates the context, so it is
            // fine that this doesn't live longer.
            get_proc_address_ctx: (&raw const get_proc_address).cast_mut().cast(),
        };
        let mut params = [
            param(
                sys::mpv_render_param_type_MPV_RENDER_PARAM_API_TYPE,
                sys::MPV_RENDER_API_TYPE_OPENGL.as_ptr().cast_mut(),
            ),
            param(
                sys::mpv_render_param_type_MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                &raw mut init,
            ),
            param(PARAM_RENDERER, renderer.name().as_ptr().cast_mut()),
            END,
        ];
        let mut context = ptr::null_mut();
        // SAFETY: the parameters have the types that mpv expects, end with `END`,
        // and outlive the call.
        check(unsafe {
            sys::mpv_render_context_create(&mut context, mpv.ctx.as_ptr(), params.as_mut_ptr())
        })?;
        let on_update: Box<dyn Fn() + Send + Sync> = Box::new(on_update);
        let on_update = Box::into_raw(Box::new(on_update));
        // SAFETY: `on_update` lives until after the context is freed.
        unsafe {
            sys::mpv_render_context_set_update_callback(context, Some(update), on_update.cast());
        }
        Ok(RenderContext { context, on_update })
    }

    /// Whether there is a new frame to draw. Call it after each update.
    pub fn has_frame(&self) -> bool {
        // SAFETY: the context is valid until `self` is dropped.
        let flags = unsafe { sys::mpv_render_context_update(self.context) };
        flags & u64::from(sys::mpv_render_update_flag_MPV_RENDER_UPDATE_FRAME as u32) != 0
    }

    /// Draws the current frame into a framebuffer.
    pub fn render(&self, fbo: u32, width: u32, height: u32) -> Result<()> {
        let mut fbo = sys::mpv_opengl_fbo {
            fbo: fbo as c_int,
            w: width as c_int,
            h: height as c_int,
            internal_format: 0, // unknown
        };
        // Slint samples the texture bottom-up, which already matches what mpv
        // writes into it.
        let mut flip: c_int = 0;
        let mut params = [
            param(
                sys::mpv_render_param_type_MPV_RENDER_PARAM_OPENGL_FBO,
                &raw mut fbo,
            ),
            param(
                sys::mpv_render_param_type_MPV_RENDER_PARAM_FLIP_Y,
                &raw mut flip,
            ),
            END,
        ];
        // SAFETY: as in `new`.
        check(unsafe { sys::mpv_render_context_render(self.context, params.as_mut_ptr()) })
    }
}

impl Drop for RenderContext {
    fn drop(&mut self) {
        // SAFETY: neither is used anywhere else, and mpv doesn't call the update
        // callback any more once the context is freed.
        unsafe {
            sys::mpv_render_context_free(self.context);
            drop(Box::from_raw(self.on_update));
        }
    }
}

const END: sys::mpv_render_param = sys::mpv_render_param {
    type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_INVALID,
    data: ptr::null_mut(),
};

fn param<T>(type_: sys::mpv_render_param_type, data: *mut T) -> sys::mpv_render_param {
    let data = data.cast();
    sys::mpv_render_param { type_, data }
}

fn check(status: c_int) -> Result<()> {
    match status {
        0.. => Ok(()),
        error => Err(Error::Raw(error)),
    }
}

unsafe extern "C" fn resolve(context: *mut c_void, name: *const c_char) -> *mut c_void {
    // SAFETY: set in `RenderContext::new`, and mpv gives a valid name.
    let (get_proc_address, name) =
        unsafe { (&*context.cast::<GetProcAddress>(), CStr::from_ptr(name)) };
    get_proc_address(name).cast_mut()
}

unsafe extern "C" fn update(on_update: *mut c_void) {
    // SAFETY: set in `RenderContext::new`.
    unsafe { (*on_update.cast::<Box<dyn Fn() + Send + Sync>>())() }
}
