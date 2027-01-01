use std::{
    ffi::{c_char, c_double, c_int, c_void, CStr, CString},
    ptr,
    sync::OnceLock,
};

use tauri::Url;

use crate::platform::GetProcAddrFn;

#[repr(C)]
struct MpvHandle {
    _private: [u8; 0],
}

#[repr(C)]
struct MpvRenderContextRaw {
    _private: [u8; 0],
}

const MPV_FORMAT_FLAG: c_int = 3;
const MPV_FORMAT_INT64: c_int = 4;
const MPV_FORMAT_DOUBLE: c_int = 5;

const MPV_EVENT_NONE: c_int = 0;
const MPV_EVENT_SHUTDOWN: c_int = 1;
const MPV_EVENT_END_FILE: c_int = 7;
const MPV_EVENT_FILE_LOADED: c_int = 8;
const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;

const MPV_END_FILE_REASON_EOF: c_int = 0;
const MPV_END_FILE_REASON_ERROR: c_int = 4;

const MPV_RENDER_PARAM_INVALID: c_int = 0;
const MPV_RENDER_PARAM_API_TYPE: c_int = 1;
const MPV_RENDER_PARAM_OPENGL_INIT_PARAMS: c_int = 2;
const MPV_RENDER_PARAM_OPENGL_FBO: c_int = 3;
const MPV_RENDER_PARAM_FLIP_Y: c_int = 4;
const MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;

const MPV_RENDER_API_TYPE_OPENGL: &[u8] = b"opengl\0";

const PROP_TIME_POS: u64 = 1;
const PROP_DURATION: u64 = 2;
const PROP_PAUSE: u64 = 3;
const PROP_PAUSED_FOR_CACHE: u64 = 4;

#[repr(C)]
struct MpvEventRaw {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventProperty {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventEndFile {
    reason: c_int,
    error: c_int,
    playlist_entry_id: i64,
    playlist_insert_id: i64,
    playlist_insert_num_entries: c_int,
}

#[repr(C)]
struct MpvRenderParam {
    param_type: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct MpvOpenGLInitParams {
    get_proc_address: GetProcAddrFn,
    get_proc_address_ctx: *mut c_void,
    extra_exts: *const c_char,
}

#[repr(C)]
struct MpvOpenGLFbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    internal_format: c_int,
}

pub type UpdateCallbackFn = unsafe extern "C" fn(*mut c_void);

struct LibMpv {
    create: unsafe extern "C" fn() -> *mut MpvHandle,
    initialize: unsafe extern "C" fn(*mut MpvHandle) -> c_int,
    terminate_destroy: unsafe extern "C" fn(*mut MpvHandle),
    set_option_string: unsafe extern "C" fn(*mut MpvHandle, *const c_char, *const c_char) -> c_int,
    set_property_string: unsafe extern "C" fn(*mut MpvHandle, *const c_char, *const c_char) -> c_int,
    set_property: unsafe extern "C" fn(*mut MpvHandle, *const c_char, c_int, *mut c_void) -> c_int,
    get_property: unsafe extern "C" fn(*mut MpvHandle, *const c_char, c_int, *mut c_void) -> c_int,
    get_property_string: unsafe extern "C" fn(*mut MpvHandle, *const c_char) -> *mut c_char,
    free: unsafe extern "C" fn(*mut c_void),
    command: unsafe extern "C" fn(*mut MpvHandle, *const *const c_char) -> c_int,
    observe_property: unsafe extern "C" fn(*mut MpvHandle, u64, *const c_char, c_int) -> c_int,
    wait_event: unsafe extern "C" fn(*mut MpvHandle, c_double) -> *const MpvEventRaw,
    wakeup: unsafe extern "C" fn(*mut MpvHandle),
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    render_context_create:
        unsafe extern "C" fn(*mut *mut MpvRenderContextRaw, *mut MpvHandle, *mut MpvRenderParam) -> c_int,
    render_context_set_update_callback:
        unsafe extern "C" fn(*mut MpvRenderContextRaw, Option<UpdateCallbackFn>, *mut c_void),
    render_context_update: unsafe extern "C" fn(*mut MpvRenderContextRaw) -> u64,
    render_context_render: unsafe extern "C" fn(*mut MpvRenderContextRaw, *mut MpvRenderParam) -> c_int,
    render_context_free: unsafe extern "C" fn(*mut MpvRenderContextRaw),
}

// Function pointers loaded from libmpv are immutable for the process lifetime.
unsafe impl Send for LibMpv {}
unsafe impl Sync for LibMpv {}

#[cfg(unix)]
fn load_libmpv() -> Option<&'static LibMpv> {
    static LIB: OnceLock<Option<&'static LibMpv>> = OnceLock::new();
    *LIB.get_or_init(|| {
        let mut candidates: Vec<String> = Vec::new();
        #[cfg(target_os = "macos")]
        {
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    candidates.push(
                        dir.join("../Frameworks/libmpv.2.dylib")
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
            candidates.extend(
                [
                    "libmpv.2.dylib",
                    "/opt/homebrew/lib/libmpv.2.dylib",
                    "/usr/local/lib/libmpv.2.dylib",
                    "libmpv.dylib",
                ]
                .into_iter()
                .map(str::to_owned),
            );
        }
        #[cfg(not(target_os = "macos"))]
        {
            candidates.extend(["libmpv.so.2", "libmpv.so"].into_iter().map(str::to_owned));
        }

        for path in candidates {
            let Ok(c_path) = CString::new(path) else {
                continue;
            };
            let handle = unsafe { libc::dlopen(c_path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if handle.is_null() {
                continue;
            }
            unsafe fn sym<T>(handle: *mut c_void, name: &[u8]) -> Option<T> {
                let ptr = libc::dlsym(handle, name.as_ptr().cast());
                if ptr.is_null() {
                    None
                } else {
                    Some(std::mem::transmute_copy(&ptr))
                }
            }
            let loaded = unsafe {
                (|| -> Option<LibMpv> {
                    Some(LibMpv {
                        create: sym(handle, b"mpv_create\0")?,
                        initialize: sym(handle, b"mpv_initialize\0")?,
                        terminate_destroy: sym(handle, b"mpv_terminate_destroy\0")?,
                        set_option_string: sym(handle, b"mpv_set_option_string\0")?,
                        set_property_string: sym(handle, b"mpv_set_property_string\0")?,
                        set_property: sym(handle, b"mpv_set_property\0")?,
                        get_property: sym(handle, b"mpv_get_property\0")?,
                        get_property_string: sym(handle, b"mpv_get_property_string\0")?,
                        free: sym(handle, b"mpv_free\0")?,
                        command: sym(handle, b"mpv_command\0")?,
                        observe_property: sym(handle, b"mpv_observe_property\0")?,
                        wait_event: sym(handle, b"mpv_wait_event\0")?,
                        wakeup: sym(handle, b"mpv_wakeup\0")?,
                        error_string: sym(handle, b"mpv_error_string\0")?,
                        render_context_create: sym(handle, b"mpv_render_context_create\0")?,
                        render_context_set_update_callback: sym(
                            handle,
                            b"mpv_render_context_set_update_callback\0",
                        )?,
                        render_context_update: sym(handle, b"mpv_render_context_update\0")?,
                        render_context_render: sym(handle, b"mpv_render_context_render\0")?,
                        render_context_free: sym(handle, b"mpv_render_context_free\0")?,
                    })
                })()
            };
            if let Some(lib) = loaded {
                return Some(Box::leak(Box::new(lib)));
            }
            unsafe { libc::dlclose(handle) };
        }
        None
    })
}

#[cfg(not(unix))]
fn load_libmpv() -> Option<&'static LibMpv> {
    let _ = OnceLock::<()>::new();
    None
}

pub fn is_available() -> bool {
    load_libmpv().is_some()
}

#[derive(Debug, Clone)]
pub enum SubtitleTarget {
    Off,
    Embedded(u32),
    External(Url),
}

#[derive(Debug, Clone)]
pub enum MpvEvent {
    Loaded,
    Playing,
    Time(f64),
    Duration(f64),
    Pause(bool),
    Buffering(bool),
    Ended,
    Error(String),
    Shutdown,
}

pub struct Mpv {
    lib: &'static LibMpv,
    handle: *mut MpvHandle,
}

// libmpv documents mpv_handle as thread-safe for concurrent commands, property calls, and wait_event;
// terminate_destroy runs exclusively in Drop once all Arc<Mpv> clones (including the event thread) exit.
unsafe impl Send for Mpv {}
unsafe impl Sync for Mpv {}

pub struct MpvRenderContext {
    lib: &'static LibMpv,
    ctx: *mut MpvRenderContextRaw,
}

unsafe impl Send for MpvRenderContext {}

impl Mpv {
    pub fn new() -> Result<Self, String> {
        let lib = load_libmpv().ok_or_else(|| {
            "libmpv was not found. Install mpv (e.g. `brew install mpv`) to enable native playback."
                .to_string()
        })?;
        let handle = unsafe { (lib.create)() };
        if handle.is_null() {
            return Err("mpv_create failed.".into());
        }
        let mpv = Self { lib, handle };

        // Security-critical isolation options must succeed before mpv_initialize.
        for (name, value) in [
            ("config", "no"),
            ("load-scripts", "no"),
            ("ytdl", "no"),
            ("osc", "no"),
            ("vo", "libmpv"),
            ("sub-auto", "no"),
            ("audio-file-auto", "no"),
        ] {
            mpv.set_option_string(name, value)?;
        }

        // Additional hardening and playback defaults (best-effort across libmpv versions).
        for (name, value) in [
            ("load-auto-profiles", "no"),
            ("load-osd-console", "no"),
            ("load-stats-overlay", "no"),
            ("load-unsafe-playlists", "no"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("terminal", "no"),
            ("hwdec", "auto-safe"),
            ("keep-open", "no"),
            ("idle", "yes"),
            ("sid", "no"),
        ] {
            let _ = mpv.set_option_string(name, value);
        }

        let rc = unsafe { (mpv.lib.initialize)(mpv.handle) };
        if rc < 0 {
            return Err(format!("mpv_initialize failed: {}", mpv.error_text(rc)));
        }

        mpv.observe("time-pos", PROP_TIME_POS, MPV_FORMAT_DOUBLE)?;
        mpv.observe("duration", PROP_DURATION, MPV_FORMAT_DOUBLE)?;
        mpv.observe("pause", PROP_PAUSE, MPV_FORMAT_FLAG)?;
        mpv.observe("paused-for-cache", PROP_PAUSED_FOR_CACHE, MPV_FORMAT_FLAG)?;

        Ok(mpv)
    }

    fn error_text(&self, code: c_int) -> String {
        unsafe {
            let ptr = (self.lib.error_string)(code);
            if ptr.is_null() {
                format!("mpv error {code}")
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        }
    }

    fn set_option_string(&self, name: &str, value: &str) -> Result<(), String> {
        let c_name = CString::new(name).map_err(|_| "Invalid option name.".to_string())?;
        let c_val = CString::new(value).map_err(|_| "Invalid option value.".to_string())?;
        let rc = unsafe { (self.lib.set_option_string)(self.handle, c_name.as_ptr(), c_val.as_ptr()) };
        if rc < 0 {
            Err(format!("mpv option {name} failed: {}", self.error_text(rc)))
        } else {
            Ok(())
        }
    }

    fn set_property_string(&self, name: &str, value: &str) -> Result<(), String> {
        let c_name = CString::new(name).map_err(|_| "Invalid property name.".to_string())?;
        let c_val = CString::new(value).map_err(|_| "Invalid property value.".to_string())?;
        let rc =
            unsafe { (self.lib.set_property_string)(self.handle, c_name.as_ptr(), c_val.as_ptr()) };
        if rc < 0 {
            Err(format!(
                "mpv property {name} failed: {}",
                self.error_text(rc)
            ))
        } else {
            Ok(())
        }
    }

    fn set_property_flag(&self, name: &str, value: bool) -> Result<(), String> {
        let c_name = CString::new(name).map_err(|_| "Invalid property name.".to_string())?;
        let mut flag: c_int = if value { 1 } else { 0 };
        let rc = unsafe {
            (self.lib.set_property)(
                self.handle,
                c_name.as_ptr(),
                MPV_FORMAT_FLAG,
                (&mut flag as *mut c_int).cast(),
            )
        };
        if rc < 0 {
            Err(format!(
                "mpv property {name} failed: {}",
                self.error_text(rc)
            ))
        } else {
            Ok(())
        }
    }

    fn set_property_double(&self, name: &str, mut value: f64) -> Result<(), String> {
        let c_name = CString::new(name).map_err(|_| "Invalid property name.".to_string())?;
        let rc = unsafe {
            (self.lib.set_property)(
                self.handle,
                c_name.as_ptr(),
                MPV_FORMAT_DOUBLE,
                (&mut value as *mut f64).cast(),
            )
        };
        if rc < 0 {
            Err(format!(
                "mpv property {name} failed: {}",
                self.error_text(rc)
            ))
        } else {
            Ok(())
        }
    }

    fn get_property_i64(&self, name: &str) -> Option<i64> {
        let c_name = CString::new(name).ok()?;
        let mut value: i64 = 0;
        let rc = unsafe {
            (self.lib.get_property)(
                self.handle,
                c_name.as_ptr(),
                MPV_FORMAT_INT64,
                (&mut value as *mut i64).cast(),
            )
        };
        (rc >= 0).then_some(value)
    }

    fn get_property_flag(&self, name: &str) -> Option<bool> {
        let c_name = CString::new(name).ok()?;
        let mut value: c_int = 0;
        let rc = unsafe {
            (self.lib.get_property)(
                self.handle,
                c_name.as_ptr(),
                MPV_FORMAT_FLAG,
                (&mut value as *mut c_int).cast(),
            )
        };
        (rc >= 0).then_some(value != 0)
    }

    fn get_property_string(&self, name: &str) -> Option<String> {
        let c_name = CString::new(name).ok()?;
        unsafe {
            let ptr = (self.lib.get_property_string)(self.handle, c_name.as_ptr());
            if ptr.is_null() {
                return None;
            }
            let text = CStr::from_ptr(ptr).to_string_lossy().into_owned();
            (self.lib.free)(ptr.cast());
            Some(text)
        }
    }

    fn command(&self, args: &[&str]) -> Result<(), String> {
        let c_args: Vec<CString> = args
            .iter()
            .map(|s| CString::new(*s).map_err(|_| "Invalid command argument.".to_string()))
            .collect::<Result<_, _>>()?;
        let mut ptrs: Vec<*const c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
        ptrs.push(ptr::null());
        let rc = unsafe { (self.lib.command)(self.handle, ptrs.as_ptr()) };
        if rc < 0 {
            Err(format!(
                "mpv command {} failed: {}",
                args.first().copied().unwrap_or(""),
                self.error_text(rc)
            ))
        } else {
            Ok(())
        }
    }

    fn observe(&self, name: &str, userdata: u64, format: c_int) -> Result<(), String> {
        let c_name = CString::new(name).map_err(|_| "Invalid property name.".to_string())?;
        let rc = unsafe { (self.lib.observe_property)(self.handle, userdata, c_name.as_ptr(), format) };
        if rc < 0 {
            Err(format!(
                "mpv observe {name} failed: {}",
                self.error_text(rc)
            ))
        } else {
            Ok(())
        }
    }

    pub unsafe fn create_render_context(
        &self,
        get_proc_address: GetProcAddrFn,
        update_cb: UpdateCallbackFn,
        update_ctx: *mut c_void,
    ) -> Result<MpvRenderContext, String> {
        let mut gl_init = MpvOpenGLInitParams {
            get_proc_address,
            get_proc_address_ctx: ptr::null_mut(),
            extra_exts: ptr::null(),
        };
        let mut params = [
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_API_TYPE,
                data: MPV_RENDER_API_TYPE_OPENGL.as_ptr() as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                data: (&mut gl_init as *mut MpvOpenGLInitParams).cast(),
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        let mut ctx: *mut MpvRenderContextRaw = ptr::null_mut();
        let rc = (self.lib.render_context_create)(&mut ctx, self.handle, params.as_mut_ptr());
        if rc < 0 || ctx.is_null() {
            return Err(format!(
                "mpv_render_context_create failed: {}",
                self.error_text(rc)
            ));
        }
        (self.lib.render_context_set_update_callback)(ctx, Some(update_cb), update_ctx);
        Ok(MpvRenderContext { lib: self.lib, ctx })
    }

    pub fn set_cookie_header(&self, header: Option<&str>) -> Result<(), String> {
        self.set_property_string("http-header-fields", header.unwrap_or(""))
    }

    pub fn load_url(&self, url: &Url, start: Option<f64>) -> Result<(), String> {
        let start_val = match start {
            Some(secs) if secs.is_finite() && secs > 0.0 => format!("{secs:.3}"),
            _ => "none".to_string(),
        };
        self.set_property_string("start", &start_val)?;
        self.set_property_flag("pause", false)?;
        self.set_property_string("sid", "no")?;
        let _ = self.set_property_string("secondary-sid", "no");
        self.command(&["loadfile", url.as_str(), "replace"])
    }

    pub fn stop(&self) {
        let _ = self.command(&["stop"]);
        let _ = self.set_cookie_header(None);
    }

    pub fn quit(&self) {
        let _ = self.command(&["quit"]);
        unsafe { (self.lib.wakeup)(self.handle) };
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), String> {
        self.set_property_flag("pause", paused)
    }

    pub fn seek_absolute(&self, position: f64) -> Result<(), String> {
        if !position.is_finite() || !(0.0..=864_000.0).contains(&position) {
            return Err("Invalid seek position.".into());
        }
        let secs = format!("{position:.3}");
        self.command(&["seek", &secs, "absolute"])
    }

    pub fn set_volume(&self, volume: f64, muted: bool) -> Result<(), String> {
        if !volume.is_finite() {
            return Err("Invalid volume.".into());
        }
        let clamped = (volume.clamp(0.0, 1.0) * 100.0).round();
        self.set_property_double("volume", clamped)?;
        self.set_property_flag("mute", muted || clamped == 0.0)
    }

    pub fn set_speed(&self, speed: f64) -> Result<(), String> {
        if !speed.is_finite() || !(0.25..=4.0).contains(&speed) {
            return Err("Invalid playback speed.".into());
        }
        self.set_property_double("speed", speed)
    }

    pub fn set_audio_ordinal(&self, ordinal: Option<u32>) -> Result<(), String> {
        match ordinal {
            None => self.set_property_string("aid", "auto"),
            Some(idx) if idx < 64 => self.set_property_string("aid", &(idx + 1).to_string()),
            Some(_) => Err("Audio track out of range.".into()),
        }
    }

    pub fn set_subtitles(
        &self,
        primary: &SubtitleTarget,
        secondary: &SubtitleTarget,
    ) -> Result<(), String> {
        self.remove_external_subtitles();
        self.apply_subtitle("sid", primary, true)?;
        // Secondary subtitles are best-effort; older builds or identical tracks may decline.
        let _ = self.apply_subtitle("secondary-sid", secondary, false);
        Ok(())
    }

    fn remove_external_subtitles(&self) {
        let count = self.get_property_i64("track-list/count").unwrap_or(0);
        let mut external_ids = Vec::new();
        for i in 0..count {
            let is_sub = self
                .get_property_string(&format!("track-list/{i}/type"))
                .as_deref()
                == Some("sub");
            let is_ext = self
                .get_property_flag(&format!("track-list/{i}/external"))
                .unwrap_or(false);
            if is_sub && is_ext {
                if let Some(id) = self.get_property_i64(&format!("track-list/{i}/id")) {
                    external_ids.push(id);
                }
            }
        }
        for id in external_ids {
            let _ = self.command(&["sub-remove", &id.to_string()]);
        }
    }

    fn find_embedded_sub_id(&self, ff_index: u32) -> Option<i64> {
        let count = self.get_property_i64("track-list/count").unwrap_or(0);
        for i in 0..count {
            let is_sub = self
                .get_property_string(&format!("track-list/{i}/type"))
                .as_deref()
                == Some("sub");
            let is_ext = self
                .get_property_flag(&format!("track-list/{i}/external"))
                .unwrap_or(false);
            if is_sub && !is_ext {
                let idx = self.get_property_i64(&format!("track-list/{i}/ff-index"));
                if idx == Some(ff_index as i64) {
                    return self.get_property_i64(&format!("track-list/{i}/id"));
                }
            }
        }
        None
    }

    fn last_external_sub_id(&self) -> Option<i64> {
        let count = self.get_property_i64("track-list/count").unwrap_or(0);
        let mut found = None;
        for i in 0..count {
            let is_sub = self
                .get_property_string(&format!("track-list/{i}/type"))
                .as_deref()
                == Some("sub");
            let is_ext = self
                .get_property_flag(&format!("track-list/{i}/external"))
                .unwrap_or(false);
            if is_sub && is_ext {
                found = self.get_property_i64(&format!("track-list/{i}/id"));
            }
        }
        found
    }

    fn apply_subtitle(
        &self,
        prop: &str,
        target: &SubtitleTarget,
        select_external: bool,
    ) -> Result<(), String> {
        match target {
            SubtitleTarget::Off => self.set_property_string(prop, "no"),
            SubtitleTarget::Embedded(ff_index) => {
                let id = self
                    .find_embedded_sub_id(*ff_index)
                    .ok_or_else(|| "Embedded subtitle track unavailable.".to_string())?;
                self.set_property_string(prop, &id.to_string())
            }
            SubtitleTarget::External(url) => {
                let flags = if select_external { "select" } else { "auto" };
                self.command(&["sub-add", url.as_str(), flags])?;
                if !select_external {
                    if let Some(id) = self.last_external_sub_id() {
                        self.set_property_string(prop, &id.to_string())?;
                    }
                }
                Ok(())
            }
        }
    }

    pub fn wait_event(&self, timeout_secs: f64) -> Option<MpvEvent> {
        unsafe {
            let raw = (self.lib.wait_event)(self.handle, timeout_secs);
            if raw.is_null() {
                return None;
            }
            let ev = &*raw;
            match ev.event_id {
                MPV_EVENT_NONE => None,
                MPV_EVENT_SHUTDOWN => Some(MpvEvent::Shutdown),
                MPV_EVENT_FILE_LOADED => Some(MpvEvent::Loaded),
                MPV_EVENT_PLAYBACK_RESTART => Some(MpvEvent::Playing),
                MPV_EVENT_END_FILE => {
                    if ev.data.is_null() {
                        return None;
                    }
                    let end = &*(ev.data as *const MpvEventEndFile);
                    match end.reason {
                        MPV_END_FILE_REASON_EOF => Some(MpvEvent::Ended),
                        MPV_END_FILE_REASON_ERROR => {
                            Some(MpvEvent::Error(self.error_text(end.error)))
                        }
                        _ => None,
                    }
                }
                MPV_EVENT_PROPERTY_CHANGE => {
                    if ev.data.is_null() {
                        return None;
                    }
                    let prop = &*(ev.data as *const MpvEventProperty);
                    if prop.data.is_null() {
                        return None;
                    }
                    match (ev.reply_userdata, prop.format) {
                        (PROP_TIME_POS, MPV_FORMAT_DOUBLE) => {
                            let val = *(prop.data as *const f64);
                            val.is_finite().then_some(MpvEvent::Time(val))
                        }
                        (PROP_DURATION, MPV_FORMAT_DOUBLE) => {
                            let val = *(prop.data as *const f64);
                            (val.is_finite() && val > 0.0).then_some(MpvEvent::Duration(val))
                        }
                        (PROP_PAUSE, MPV_FORMAT_FLAG) => {
                            let val = *(prop.data as *const c_int);
                            Some(MpvEvent::Pause(val != 0))
                        }
                        (PROP_PAUSED_FOR_CACHE, MPV_FORMAT_FLAG) => {
                            let val = *(prop.data as *const c_int);
                            Some(MpvEvent::Buffering(val != 0))
                        }
                        _ => None,
                    }
                }
                _ => None,
            }
        }
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { (self.lib.terminate_destroy)(self.handle) };
            self.handle = ptr::null_mut();
        }
    }
}

impl MpvRenderContext {
    pub unsafe fn render(&self, fbo: c_int, width: c_int, height: c_int) {
        let _ = (self.lib.render_context_update)(self.ctx);
        let mut gl_fbo = MpvOpenGLFbo {
            fbo,
            w: width,
            h: height,
            internal_format: 0,
        };
        let mut flip_y: c_int = 1;
        let mut block: c_int = 0;
        let mut params = [
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_OPENGL_FBO,
                data: (&mut gl_fbo as *mut MpvOpenGLFbo).cast(),
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_FLIP_Y,
                data: (&mut flip_y as *mut c_int).cast(),
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: (&mut block as *mut c_int).cast(),
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        let _ = (self.lib.render_context_render)(self.ctx, params.as_mut_ptr());
    }

    pub unsafe fn free_current(mut self) {
        if !self.ctx.is_null() {
            (self.lib.render_context_set_update_callback)(self.ctx, None, ptr::null_mut());
            (self.lib.render_context_free)(self.ctx);
            self.ctx = ptr::null_mut();
        }
    }
}

impl Drop for MpvRenderContext {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            unsafe {
                (self.lib.render_context_set_update_callback)(self.ctx, None, ptr::null_mut());
                (self.lib.render_context_free)(self.ctx);
            }
            self.ctx = ptr::null_mut();
        }
    }
}
