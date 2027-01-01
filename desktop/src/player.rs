use std::{
    ffi::{c_int, c_void},
    ptr,
    sync::{
        atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use serde::Serialize;
use tauri::{Url, WebviewWindow};

use crate::{
    mpv::{self, Mpv, MpvEvent, MpvRenderContext, SubtitleTarget},
    platform::{self, GetProcAddrFn, NativeSurface, WindowHandles},
};

const MAX_MEDIA_PATH_LEN: usize = 4096;

pub fn is_available() -> bool {
    platform::is_supported() && mpv::is_available()
}

pub fn origin_capability_pattern(origin: &Url) -> Result<String, String> {
    if !crate::web_url(origin) {
        return Err("Invalid server origin.".into());
    }
    Ok(format!("{}/*", origin.origin().ascii_serialization()))
}

fn valid_media_path(media_path: &str) -> Result<(), String> {
    if media_path.is_empty()
        || media_path.len() > MAX_MEDIA_PATH_LEN
        || media_path.chars().any(char::is_control)
    {
        return Err("Invalid media path.".into());
    }
    Ok(())
}

pub fn build_media_url(origin: &Url, media_path: &str) -> Result<Url, String> {
    if !crate::web_url(origin) {
        return Err("Invalid server origin.".into());
    }
    valid_media_path(media_path)?;
    let mut url = origin
        .join("/api/playback/file")
        .map_err(|_| "Could not build media URL.".to_string())?;
    url.set_query(None);
    url.set_fragment(None);
    url.query_pairs_mut().append_pair("path", media_path);
    validate_media_url(&url, origin)?;
    Ok(url)
}

pub fn validate_media_url(url: &Url, origin: &Url) -> Result<(), String> {
    if !crate::web_url(origin) || !crate::web_url(url) {
        return Err("Only http(s) URLs on the verified server are allowed.".into());
    }
    if url.origin() != origin.origin() {
        return Err("Media URL does not match the verified server origin.".into());
    }
    if url.path() != "/api/playback/file" {
        return Err("Media URL must target /api/playback/file.".into());
    }
    if url.fragment().is_some()
        || url
            .as_str()
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("Media URL contains disallowed characters or fragment.".into());
    }
    let pairs: Vec<_> = url.query_pairs().collect();
    if pairs.len() != 1 || pairs[0].0 != "path" {
        return Err("Media URL must contain only the path query parameter.".into());
    }
    valid_media_path(&pairs[0].1)?;
    Ok(())
}

fn valid_external_subtitle_id(id: &str) -> Result<usize, String> {
    let digits = id
        .strip_prefix("file:")
        .ok_or_else(|| "Invalid external subtitle identifier.".to_string())?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Invalid external subtitle identifier.".into());
    }
    digits
        .parse::<usize>()
        .map_err(|_| "Invalid external subtitle identifier.".to_string())
}

pub fn build_subtitle_url(
    origin: &Url,
    media_path: &str,
    subtitle_id: &str,
) -> Result<Url, String> {
    if !crate::web_url(origin) {
        return Err("Invalid server origin.".into());
    }
    valid_media_path(media_path)?;
    let index = valid_external_subtitle_id(subtitle_id)?;
    let canonical_id = format!("file:{index}");
    let mut url = origin
        .join("/api/playback/subtitle")
        .map_err(|_| "Could not build subtitle URL.".to_string())?;
    url.set_query(None);
    url.set_fragment(None);
    url.query_pairs_mut()
        .append_pair("path", media_path)
        .append_pair("subtitle", &canonical_id);
    validate_subtitle_url(&url, origin)?;
    Ok(url)
}

pub fn validate_subtitle_url(url: &Url, origin: &Url) -> Result<(), String> {
    if !crate::web_url(origin) || !crate::web_url(url) {
        return Err("Only http(s) URLs on the verified server are allowed.".into());
    }
    if url.origin() != origin.origin() {
        return Err("Subtitle URL does not match the verified server origin.".into());
    }
    if url.path() != "/api/playback/subtitle" {
        return Err("Subtitle URL must target /api/playback/subtitle.".into());
    }
    if url.fragment().is_some()
        || url
            .as_str()
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("Subtitle URL contains disallowed characters or fragment.".into());
    }
    let pairs: Vec<_> = url.query_pairs().collect();
    if pairs.len() != 2 || pairs[0].0 != "path" || pairs[1].0 != "subtitle" {
        return Err("Subtitle URL must contain only path and subtitle parameters.".into());
    }
    valid_media_path(&pairs[0].1)?;
    valid_external_subtitle_id(&pairs[1].1)?;
    Ok(())
}

pub fn parse_subtitle_selection(
    origin: &Url,
    media_path: &str,
    raw: Option<&str>,
) -> Result<SubtitleTarget, String> {
    match raw.map(str::trim) {
        None | Some("") => Ok(SubtitleTarget::Off),
        Some(value) if value.starts_with("embedded:") => {
            let digits = &value["embedded:".len()..];
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err("Invalid embedded subtitle index.".into());
            }
            let index = digits
                .parse::<u32>()
                .map_err(|_| "Invalid embedded subtitle index.".to_string())?;
            Ok(SubtitleTarget::Embedded(index))
        }
        Some(value) if value.starts_with("file:") => {
            let url = build_subtitle_url(origin, media_path, value)?;
            Ok(SubtitleTarget::External(url))
        }
        Some(_) => Err("Unsupported subtitle identifier.".into()),
    }
}

pub fn validate_session_cookie(value: &str) -> Option<String> {
    (value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("Cookie: smart_media_session={value}"))
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum WebEvent {
    Loaded,
    Playing,
    Time { position: f64 },
    Duration { duration: f64 },
    Pause { paused: bool },
    Buffering { buffering: bool },
    Ended,
    Error { message: String },
}

struct RenderBridge {
    mpv: Arc<Mpv>,
    render_ctx: Mutex<Option<MpvRenderContext>>,
    surface_ptr: AtomicPtr<c_void>,
}

unsafe extern "C" fn on_gl_init(ctx: *mut c_void, get_proc: GetProcAddrFn) -> c_int {
    let bridge = &*(ctx as *const RenderBridge);
    match bridge
        .mpv
        .create_render_context(get_proc, on_mpv_update, ctx)
    {
        Ok(rc) => {
            *bridge.render_ctx.lock().unwrap() = Some(rc);
            0
        }
        Err(_) => -1,
    }
}

unsafe extern "C" fn on_gl_render(ctx: *mut c_void, fbo: c_int, width: c_int, height: c_int) {
    let bridge = &*(ctx as *const RenderBridge);
    if let Ok(guard) = bridge.render_ctx.lock() {
        if let Some(rc) = guard.as_ref() {
            rc.render(fbo, width, height);
        }
    }
}

unsafe extern "C" fn on_gl_destroy(ctx: *mut c_void) {
    let bridge = &*(ctx as *const RenderBridge);
    bridge
        .surface_ptr
        .store(ptr::null_mut(), Ordering::Release);
    if let Ok(mut guard) = bridge.render_ctx.lock() {
        if let Some(rc) = guard.take() {
            rc.free_current();
        }
    }
}

unsafe extern "C" fn on_mpv_update(ctx: *mut c_void) {
    let bridge = &*(ctx as *const RenderBridge);
    let surface = bridge.surface_ptr.load(Ordering::Acquire);
    if !surface.is_null() {
        platform::request_redraw_raw(surface);
    }
}

struct PlaybackShared {
    active: AtomicBool,
    loaded: AtomicBool,
    generation: AtomicU64,
    pending_subs: Mutex<(SubtitleTarget, SubtitleTarget)>,
}

struct ActivePlayer {
    mpv: Arc<Mpv>,
    surface: NativeSurface,
    shared: Arc<PlaybackShared>,
    event_thread: Option<JoinHandle<()>>,
    bridge_raw: *const RenderBridge,
}

unsafe impl Send for ActivePlayer {}

impl Drop for ActivePlayer {
    fn drop(&mut self) {
        self.shared.active.store(false, Ordering::Release);
        self.shared.loaded.store(false, Ordering::Release);
        self.surface.destroy();
        self.mpv.quit();
        if let Some(handle) = self.event_thread.take() {
            let _ = handle.join();
        }
        if !self.bridge_raw.is_null() {
            unsafe {
                drop(Arc::from_raw(self.bridge_raw));
            }
            self.bridge_raw = ptr::null();
        }
    }
}

pub struct OpenParams {
    pub origin: Url,
    pub path: String,
    pub cookie_header: Option<String>,
    pub start: Option<f64>,
    pub volume: Option<f64>,
    pub muted: Option<bool>,
    pub speed: Option<f64>,
    pub audio: Option<u32>,
    pub subtitle: Option<String>,
    pub secondary_subtitle: Option<String>,
}

#[derive(Default)]
pub struct NativePlayer {
    inner: Mutex<Option<ActivePlayer>>,
}

impl NativePlayer {
    async fn ensure_attached(&self, window: &WebviewWindow) -> Result<(), String> {
        if self.inner.lock().unwrap().is_some() {
            return Ok(());
        }
        if !platform::is_supported() {
            return Err("Native playback is not supported on this platform yet.".into());
        }

        let mpv = Arc::new(Mpv::new()?);
        let bridge = Arc::new(RenderBridge {
            mpv: Arc::clone(&mpv),
            render_ctx: Mutex::new(None),
            surface_ptr: AtomicPtr::new(ptr::null_mut()),
        });
        // An address, not a pointer: the future must stay Send across the await below.
        let bridge_ptr_addr = Arc::into_raw(Arc::clone(&bridge)) as usize;

        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<NativeSurface, String>>(1);
        window
            .with_webview(move |webview| {
                #[cfg(target_os = "macos")]
                let handles = WindowHandles {
                    window: webview.ns_window(),
                    webview: webview.inner(),
                };
                #[cfg(not(target_os = "macos"))]
                let handles = {
                    let _ = webview;
                    WindowHandles {
                        window: ptr::null_mut(),
                        webview: ptr::null_mut(),
                    }
                };
                let result = unsafe {
                    NativeSurface::attach(
                        handles,
                        on_gl_init,
                        on_gl_render,
                        on_gl_destroy,
                        bridge_ptr_addr as *mut c_void,
                    )
                };
                let _ = tx.send(result);
            })
            .map_err(|e| {
                unsafe { drop(Arc::from_raw(bridge_ptr_addr as *const RenderBridge)) };
                format!("Could not access native webview: {e}")
            })?;

        let surface = tauri::async_runtime::spawn_blocking(move || {
            rx.recv()
                .map_err(|_| "Native video view initialization was cancelled.".to_string())?
        })
        .await
        .map_err(|_| "Native video view initialization failed.".to_string())
        .and_then(|res| res);

        let surface = match surface {
            Ok(surface) => surface,
            Err(err) => {
                unsafe { drop(Arc::from_raw(bridge_ptr_addr as *const RenderBridge)) };
                return Err(err);
            }
        };

        bridge
            .surface_ptr
            .store(surface.raw(), Ordering::Release);

        let shared = Arc::new(PlaybackShared {
            active: AtomicBool::new(false),
            loaded: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            pending_subs: Mutex::new((SubtitleTarget::Off, SubtitleTarget::Off)),
        });

        let event_mpv = Arc::clone(&mpv);
        let event_shared = Arc::clone(&shared);
        let event_window = window.clone();
        let event_thread = match thread::Builder::new()
            .name("platno-mpv-events".into())
            .spawn(move || run_event_loop(event_mpv, event_shared, event_window))
        {
            Ok(handle) => handle,
            Err(e) => {
                drop(surface);
                unsafe { drop(Arc::from_raw(bridge_ptr_addr as *const RenderBridge)) };
                return Err(format!("Could not start playback event thread: {e}"));
            }
        };

        let candidate = ActivePlayer {
            mpv,
            surface,
            shared,
            event_thread: Some(event_thread),
            bridge_raw: bridge_ptr_addr as *const RenderBridge,
        };

        let mut stale = None;
        {
            let mut guard = self.inner.lock().unwrap();
            if guard.is_none() {
                *guard = Some(candidate);
            } else {
                stale = Some(candidate);
            }
        }
        drop(stale);
        Ok(())
    }

    pub async fn open(&self, window: &WebviewWindow, params: OpenParams) -> Result<(), String> {
        let media_url = build_media_url(&params.origin, &params.path)?;
        let primary_sub =
            parse_subtitle_selection(&params.origin, &params.path, params.subtitle.as_deref())?;
        let secondary_sub = parse_subtitle_selection(
            &params.origin,
            &params.path,
            params.secondary_subtitle.as_deref(),
        )?;

        self.ensure_attached(window).await?;

        let guard = self.inner.lock().unwrap();
        let active = guard
            .as_ref()
            .ok_or_else(|| "Native player is unavailable.".to_string())?;

        active.shared.loaded.store(false, Ordering::Release);
        active.shared.generation.fetch_add(1, Ordering::AcqRel);
        active.shared.active.store(true, Ordering::Release);
        *active.shared.pending_subs.lock().unwrap() = (primary_sub, secondary_sub);

        active
            .mpv
            .set_cookie_header(params.cookie_header.as_deref())?;
        if let Some(volume) = params.volume {
            active
                .mpv
                .set_volume(volume, params.muted.unwrap_or(false))?;
        }
        if let Some(speed) = params.speed {
            active.mpv.set_speed(speed)?;
        }
        active.mpv.set_audio_ordinal(params.audio)?;

        active.surface.set_visible(true);
        if let Err(err) = active.mpv.load_url(&media_url, params.start) {
            active.shared.active.store(false, Ordering::Release);
            active.surface.set_visible(false);
            return Err(err);
        }
        Ok(())
    }

    pub fn close(&self) {
        if let Some(active) = self.inner.lock().unwrap().as_ref() {
            active.shared.active.store(false, Ordering::Release);
            active.shared.loaded.store(false, Ordering::Release);
            active.shared.generation.fetch_add(1, Ordering::AcqRel);
            *active.shared.pending_subs.lock().unwrap() = (SubtitleTarget::Off, SubtitleTarget::Off);
            active.mpv.stop();
            active.surface.set_visible(false);
        }
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), String> {
        let guard = self.inner.lock().unwrap();
        let active = guard
            .as_ref()
            .ok_or_else(|| "Player is not active.".to_string())?;
        active.mpv.set_paused(paused)
    }

    pub fn seek(&self, position: f64) -> Result<(), String> {
        let guard = self.inner.lock().unwrap();
        let active = guard
            .as_ref()
            .ok_or_else(|| "Player is not active.".to_string())?;
        active.mpv.seek_absolute(position)
    }

    pub fn set_volume(&self, volume: f64, muted: bool) -> Result<(), String> {
        let guard = self.inner.lock().unwrap();
        let active = guard
            .as_ref()
            .ok_or_else(|| "Player is not active.".to_string())?;
        active.mpv.set_volume(volume, muted)
    }

    pub fn set_speed(&self, speed: f64) -> Result<(), String> {
        let guard = self.inner.lock().unwrap();
        let active = guard
            .as_ref()
            .ok_or_else(|| "Player is not active.".to_string())?;
        active.mpv.set_speed(speed)
    }

    pub fn set_audio(&self, track: Option<u32>) -> Result<(), String> {
        let guard = self.inner.lock().unwrap();
        let active = guard
            .as_ref()
            .ok_or_else(|| "Player is not active.".to_string())?;
        active.mpv.set_audio_ordinal(track)
    }

    pub fn set_subtitle(
        &self,
        origin: &Url,
        media_path: &str,
        primary: Option<&str>,
        secondary: Option<&str>,
    ) -> Result<(), String> {
        let primary_target = parse_subtitle_selection(origin, media_path, primary)?;
        let secondary_target = parse_subtitle_selection(origin, media_path, secondary)?;
        let guard = self.inner.lock().unwrap();
        let active = guard
            .as_ref()
            .ok_or_else(|| "Player is not active.".to_string())?;
        *active.shared.pending_subs.lock().unwrap() =
            (primary_target.clone(), secondary_target.clone());
        if active.shared.loaded.load(Ordering::Acquire) {
            active.mpv.set_subtitles(&primary_target, &secondary_target)?;
        }
        Ok(())
    }

    pub fn shutdown(&self) {
        let _ = self.inner.lock().unwrap().take();
    }
}

fn emit_to_webview(window: &WebviewWindow, event: &WebEvent) {
    if let Ok(payload) = serde_json::to_string(event) {
        let _ = window.eval(format!("window.__platnoNativeEvent?.({payload});"));
    }
}

fn run_event_loop(mpv: Arc<Mpv>, shared: Arc<PlaybackShared>, window: WebviewWindow) {
    let mut last_time_emit = Instant::now() - Duration::from_secs(1);
    loop {
        let Some(event) = mpv.wait_event(0.5) else {
            continue;
        };
        if matches!(event, MpvEvent::Shutdown) {
            break;
        }
        if !shared.active.load(Ordering::Acquire) {
            continue;
        }
        match event {
            MpvEvent::Loaded => {
                shared.loaded.store(true, Ordering::Release);
                let (primary, secondary) = shared.pending_subs.lock().unwrap().clone();
                if !matches!(primary, SubtitleTarget::Off)
                    || !matches!(secondary, SubtitleTarget::Off)
                {
                    let _ = mpv.set_subtitles(&primary, &secondary);
                }
                emit_to_webview(&window, &WebEvent::Loaded);
            }
            MpvEvent::Playing => {
                if shared.loaded.load(Ordering::Acquire) {
                    emit_to_webview(&window, &WebEvent::Playing);
                }
            }
            MpvEvent::Time(position) => {
                if shared.loaded.load(Ordering::Acquire)
                    && last_time_emit.elapsed() >= Duration::from_millis(250)
                {
                    last_time_emit = Instant::now();
                    emit_to_webview(&window, &WebEvent::Time { position });
                }
            }
            MpvEvent::Duration(duration) => {
                emit_to_webview(&window, &WebEvent::Duration { duration });
            }
            MpvEvent::Pause(paused) => {
                if shared.loaded.load(Ordering::Acquire) {
                    emit_to_webview(&window, &WebEvent::Pause { paused });
                }
            }
            MpvEvent::Buffering(buffering) => {
                if shared.loaded.load(Ordering::Acquire) {
                    emit_to_webview(&window, &WebEvent::Buffering { buffering });
                }
            }
            MpvEvent::Ended => {
                if shared.loaded.swap(false, Ordering::AcqRel) {
                    emit_to_webview(&window, &WebEvent::Ended);
                }
            }
            MpvEvent::Error(message) => {
                shared.loaded.store(false, Ordering::Release);
                emit_to_webview(&window, &WebEvent::Error { message });
            }
            MpvEvent::Shutdown => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_url_is_built_and_validated_strictly_on_verified_origin() {
        let origin = Url::parse("http://media.test:8787/").unwrap();
        let url = build_media_url(&origin, "/Volumes/Media/Movie (2024) & More?.mkv").unwrap();
        assert_eq!(url.origin(), origin.origin());
        assert_eq!(url.path(), "/api/playback/file");
        assert!(validate_media_url(&url, &origin).is_ok());
        // Query parameters must round-trip without leaking unescaped separators.
        let pairs: Vec<_> = url.query_pairs().collect();
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].0, "path");
        assert_eq!(pairs[0].1, "/Volumes/Media/Movie (2024) & More?.mkv");

        // Control characters or empty paths are rejected when building.
        for bad_path in ["", "movie\0.mkv", "movie\r\n.mkv", "movie\n.mkv"] {
            assert!(build_media_url(&origin, bad_path).is_err(), "{bad_path:?}");
        }

        // Arbitrary URLs, local paths, wrong origins, wrong endpoints, and extra params are rejected.
        for bad_url in [
            "file:///etc/passwd",
            "https://media.test:8787/api/playback/file?path=/a.mkv",
            "http://media.test:9999/api/playback/file?path=/a.mkv",
            "http://evil.test:8787/api/playback/file?path=/a.mkv",
            "http://media.test:8787@evil.test/api/playback/file?path=/a.mkv",
            "http://media.test:8787/api/admin/health?path=/a.mkv",
            "http://media.test:8787/api/playback/transcode?path=/a.mkv",
            "http://media.test:8787/api/playback/file",
            "http://media.test:8787/api/playback/file?path=",
            "http://media.test:8787/api/playback/file?path=/a.mkv&extra=1",
            "http://media.test:8787/api/playback/file?path=/a.mkv#frag",
            "tauri://localhost/api/playback/file?path=/a.mkv",
            "edl://media.test/movie.mkv",
            "ytdl://example.com/watch?v=1",
        ] {
            let parsed = Url::parse(bad_url).unwrap();
            assert!(
                validate_media_url(&parsed, &origin).is_err(),
                "expected rejection for {bad_url}"
            );
        }
    }

    #[test]
    fn subtitle_selection_and_urls_reject_arbitrary_targets() {
        let origin = Url::parse("https://platno.example/").unwrap();
        assert!(matches!(
            parse_subtitle_selection(&origin, "/media/a.mkv", None).unwrap(),
            SubtitleTarget::Off
        ));
        assert!(matches!(
            parse_subtitle_selection(&origin, "/media/a.mkv", Some("")).unwrap(),
            SubtitleTarget::Off
        ));
        assert!(matches!(
            parse_subtitle_selection(&origin, "/media/a.mkv", Some("embedded:3")).unwrap(),
            SubtitleTarget::Embedded(3)
        ));
        match parse_subtitle_selection(&origin, "/media/a.mkv", Some("file:2")).unwrap() {
            SubtitleTarget::External(url) => {
                assert_eq!(url.origin(), origin.origin());
                assert_eq!(url.path(), "/api/playback/subtitle");
                assert!(validate_subtitle_url(&url, &origin).is_ok());
            }
            other => panic!("unexpected target: {other:?}"),
        }

        for bad in [
            "file:///etc/passwd",
            "https://evil.example/sub.srt",
            "file:../secret",
            "file:-1",
            "file:",
            "embedded:-1",
            "embedded:abc",
            "--sub-file=/etc/passwd",
        ] {
            assert!(
                parse_subtitle_selection(&origin, "/media/a.mkv", Some(bad)).is_err(),
                "expected rejection for {bad}"
            );
        }
    }

    #[test]
    fn session_cookie_and_capability_origin_are_strictly_bounded() {
        let token = "a".repeat(64);
        assert_eq!(
            validate_session_cookie(&token),
            Some(format!("Cookie: smart_media_session={token}"))
        );
        for bad in [
            "",
            "short",
            &format!("{}\r\nX-Inject: 1", "a".repeat(64)),
            &format!("{},X-Inject: 1", "a".repeat(63)),
            &"g".repeat(64),
        ] {
            assert!(validate_session_cookie(bad).is_none(), "{bad:?}");
        }

        assert_eq!(
            origin_capability_pattern(&Url::parse("http://[::1]:8787/").unwrap()).unwrap(),
            "http://[::1]:8787/*"
        );
        assert_eq!(
            origin_capability_pattern(&Url::parse("https://media.example.com/").unwrap()).unwrap(),
            "https://media.example.com/*"
        );
        assert!(origin_capability_pattern(&Url::parse("tauri://localhost/").unwrap()).is_err());
    }
}
