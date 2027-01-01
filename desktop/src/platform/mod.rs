use std::ffi::{c_char, c_int, c_void};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(target_os = "macos"))]
mod stub;

#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(not(target_os = "macos"))]
use stub as imp;

pub type GetProcAddrFn = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;
pub type OnInitFn = unsafe extern "C" fn(*mut c_void, GetProcAddrFn) -> c_int;
pub type OnRenderFn = unsafe extern "C" fn(*mut c_void, c_int, c_int, c_int);
pub type OnDestroyFn = unsafe extern "C" fn(*mut c_void);

#[derive(Clone, Copy)]
pub struct WindowHandles {
    pub window: *mut c_void,
    pub webview: *mut c_void,
}

// Handles are extracted inside Tauri's main-thread `with_webview` closure and consumed immediately there.
unsafe impl Send for WindowHandles {}

pub struct NativeSurface {
    raw: *mut c_void,
}

unsafe impl Send for NativeSurface {}
unsafe impl Sync for NativeSurface {}

pub fn is_supported() -> bool {
    imp::is_supported()
}

impl NativeSurface {
    pub unsafe fn attach(
        handles: WindowHandles,
        on_init: OnInitFn,
        on_render: OnRenderFn,
        on_destroy: OnDestroyFn,
        ctx: *mut c_void,
    ) -> Result<Self, String> {
        let raw = imp::attach(handles, on_init, on_render, on_destroy, ctx)?;
        Ok(Self { raw })
    }

    pub fn raw(&self) -> *mut c_void {
        self.raw
    }

    pub fn set_visible(&self, visible: bool) {
        if !self.raw.is_null() {
            unsafe { imp::set_visible(self.raw, visible) };
        }
    }

    pub fn destroy(&mut self) {
        if !self.raw.is_null() {
            let raw = std::mem::replace(&mut self.raw, std::ptr::null_mut());
            unsafe { imp::destroy(raw) };
        }
    }
}

pub unsafe fn request_redraw_raw(raw: *mut c_void) {
    if !raw.is_null() {
        imp::request_redraw(raw);
    }
}

impl Drop for NativeSurface {
    fn drop(&mut self) {
        self.destroy();
    }
}
