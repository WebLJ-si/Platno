use std::ffi::c_void;

use super::{OnDestroyFn, OnInitFn, OnRenderFn, WindowHandles};

extern "C" {
    fn platno_gl_attach(
        ns_window: *mut c_void,
        wk_webview: *mut c_void,
        on_init: OnInitFn,
        on_render: OnRenderFn,
        on_destroy: OnDestroyFn,
        ctx: *mut c_void,
    ) -> *mut c_void;
    fn platno_gl_set_visible(handle: *mut c_void, visible: bool);
    fn platno_gl_request_redraw(handle: *mut c_void);
    fn platno_gl_destroy(handle: *mut c_void);
}

pub fn is_supported() -> bool {
    true
}

pub unsafe fn attach(
    handles: WindowHandles,
    on_init: OnInitFn,
    on_render: OnRenderFn,
    on_destroy: OnDestroyFn,
    ctx: *mut c_void,
) -> Result<*mut c_void, String> {
    let raw = platno_gl_attach(
        handles.window,
        handles.webview,
        on_init,
        on_render,
        on_destroy,
        ctx,
    );
    if raw.is_null() {
        Err("Failed to create the macOS OpenGL video layer.".into())
    } else {
        Ok(raw)
    }
}

pub unsafe fn set_visible(handle: *mut c_void, visible: bool) {
    platno_gl_set_visible(handle, visible);
}

pub unsafe fn request_redraw(handle: *mut c_void) {
    platno_gl_request_redraw(handle);
}

pub unsafe fn destroy(handle: *mut c_void) {
    platno_gl_destroy(handle);
}
