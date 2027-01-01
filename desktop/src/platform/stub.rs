use std::ffi::c_void;

use super::{OnDestroyFn, OnInitFn, OnRenderFn, WindowHandles};

pub fn is_supported() -> bool {
    false
}

pub unsafe fn attach(
    _handles: WindowHandles,
    _on_init: OnInitFn,
    _on_render: OnRenderFn,
    _on_destroy: OnDestroyFn,
    _ctx: *mut c_void,
) -> Result<*mut c_void, String> {
    Err("Native OpenGL video surface is not yet implemented on this platform.".into())
}

pub unsafe fn set_visible(_handle: *mut c_void, _visible: bool) {}

pub unsafe fn request_redraw(_handle: *mut c_void) {}

pub unsafe fn destroy(_handle: *mut c_void) {}
