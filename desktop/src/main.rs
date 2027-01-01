#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(feature = "self-test")]
mod self_test;
mod mpv;
mod platform;
mod player;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::Duration,
};
use tauri::{
    ipc::CapabilityBuilder,
    menu::{Menu, SubmenuBuilder},
    webview::{DownloadEvent, NewWindowResponse},
    Manager, State, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

const PLAYER_PERMISSIONS: &[&str] = &[
    "allow-player-open",
    "allow-player-close",
    "allow-player-set-paused",
    "allow-player-seek",
    "allow-player-set-volume",
    "allow-player-set-speed",
    "allow-player-set-audio",
    "allow-player-set-subtitle",
    "allow-player-toggle-fullscreen",
];

const ALERT: &str = "window.alert=message=>{const d=document.createElement('dialog');d.innerHTML='<form method=dialog><p></p><button>OK</button></form>';d.querySelector('p').textContent=String(message);d.onclose=()=>d.remove();document.body.append(d);d.showModal()}";
const SPLASH: &str = if cfg!(windows) {
    "http://tauri.localhost/"
} else {
    "tauri://localhost/"
};

struct Client {
    config: PathBuf,
    origin: Mutex<Option<Url>>,
    capability_seq: AtomicU64,
}

pub(crate) fn web_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && !matches!(url.host_str(), Some("tauri.localhost" | "ipc.localhost"))
}

fn address(input: &str) -> Result<Url, String> {
    let input = input.trim();
    let invalid =
        "Enter a server address like host:8787 or https://media.example.com (without credentials).";
    if input.starts_with('/') || input.contains('\\') || input.chars().any(char::is_control) {
        return Err(invalid.into());
    }
    let value = if input.contains("://") {
        input.to_owned()
    } else {
        if input.contains(['/', '?', '#', '@'])
            || !input
                .rsplit_once(':')
                .is_some_and(|(_, port)| port.parse::<u16>().is_ok())
        {
            return Err(invalid.into());
        }
        format!("http://{input}")
    };
    let url = Url::parse(&value).map_err(|_| invalid)?;
    if !web_url(&url) {
        return Err(invalid.into());
    }
    url.join("/").map_err(|_| invalid.into())
}

fn splash(url: &Url) -> bool {
    matches!(
        url.as_str().strip_prefix(SPLASH),
        Some("" | "index.html" | "index.html#change")
    )
}

fn same_server(url: &Url, origin: Option<&Url>) -> bool {
    (web_url(url) || url.scheme() == "blob")
        && origin.is_some_and(|server| server.origin() == url.origin())
}

fn valid_status(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(body)
        .is_ok_and(|status| status["configured"].is_boolean())
}

async fn verify(server: &Url) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let mut response = client
        .get(server.join("/api/auth/setup-status").unwrap())
        .send()
        .await
        .map_err(|_| {
            format!("Could not reach {server}. Check the address, network and HTTPS certificate.")
        })?;
    let mut body = Vec::new();
    if response.status() == 200 {
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Could not read the server response.")?
        {
            if body.len() + chunk.len() > 4096 {
                return Err("Unexpected Platno setup response.".into());
            }
            body.extend_from_slice(&chunk);
        }
        if valid_status(&body) {
            return Ok(());
        }
    }
    Err(format!(
        "{server} did not return Platno’s setup status (HTTP {}).",
        response.status()
    ))
}

fn grant_player_capability(
    window: &WebviewWindow,
    client: &Client,
    server: &Url,
) -> Result<(), String> {
    if !player::is_available() {
        return Ok(());
    }
    let pattern = player::origin_capability_pattern(server)?;
    let seq = client.capability_seq.fetch_add(1, Ordering::Relaxed);
    let mut cap = CapabilityBuilder::new(format!("platno-player-{seq}"))
        .local(false)
        .remote(pattern)
        .window(window.label());
    for permission in PLAYER_PERMISSIONS {
        cap = cap.permission(*permission);
    }
    window
        .app_handle()
        .add_capability(cap)
        .map_err(|e| format!("Cannot grant player capability: {e}"))
}

fn require_verified_origin(window: &WebviewWindow, client: &Client) -> Result<Url, String> {
    let origin = client
        .origin
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "No verified server is connected.".to_string())?;
    let current = window
        .url()
        .map_err(|_| "Cannot verify window origin.".to_string())?;
    if !web_url(&current) || current.origin() != origin.origin() {
        return Err("Player commands are only permitted for the verified server origin.".into());
    }
    Ok(origin)
}

fn session_cookie(window: &WebviewWindow, origin: &Url) -> Result<Option<String>, String> {
    let cookies = window
        .cookies_for_url(origin.clone())
        .map_err(|e| format!("Could not read session cookie: {e}"))?;
    for cookie in cookies {
        if cookie.name() == "smart_media_session" {
            if let Some(header) = player::validate_session_cookie(cookie.value()) {
                return Ok(Some(header));
            }
        }
    }
    Ok(None)
}

#[tauri::command]
async fn connect(
    window: WebviewWindow,
    state: State<'_, Client>,
    input: Option<String>,
) -> Result<bool, String> {
    if !window.url().is_ok_and(|url| splash(&url)) {
        return Err("Open Change Server first.".into());
    }
    let save = input.is_some();
    let value = match input {
        Some(value) => value,
        None => match fs::read_to_string(&state.config) {
            Ok(value) => value,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(format!("Cannot read the saved server: {error}")),
        },
    };
    let server = address(&value)?;
    verify(&server).await?;
    if save {
        fs::create_dir_all(state.config.parent().unwrap())
            .and_then(|_| fs::write(&state.config, server.as_str()))
            .map_err(|error| format!("Cannot save the server address: {error}"))?;
    }
    grant_player_capability(&window, &state, &server)?;
    *state.origin.lock().unwrap() = Some(server.clone());
    window.navigate(server).map(|()| true).map_err(|error| {
        *state.origin.lock().unwrap() = None;
        format!("Cannot open the web UI: {error}")
    })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn player_open(
    window: WebviewWindow,
    client: State<'_, Client>,
    native: State<'_, player::NativePlayer>,
    path: String,
    start: Option<f64>,
    volume: Option<f64>,
    muted: Option<bool>,
    speed: Option<f64>,
    audio: Option<u32>,
    subtitle: Option<String>,
    secondary_subtitle: Option<String>,
) -> Result<(), String> {
    let origin = require_verified_origin(&window, &client)?;
    let cookie_header = session_cookie(&window, &origin)?;
    native
        .open(
            &window,
            player::OpenParams {
                origin,
                path,
                cookie_header,
                start,
                volume,
                muted,
                speed,
                audio,
                subtitle,
                secondary_subtitle,
            },
        )
        .await
}

#[tauri::command]
fn player_close(
    window: WebviewWindow,
    client: State<'_, Client>,
    native: State<'_, player::NativePlayer>,
) -> Result<(), String> {
    require_verified_origin(&window, &client)?;
    native.close();
    Ok(())
}

#[tauri::command]
fn player_set_paused(
    window: WebviewWindow,
    client: State<'_, Client>,
    native: State<'_, player::NativePlayer>,
    paused: bool,
) -> Result<(), String> {
    require_verified_origin(&window, &client)?;
    native.set_paused(paused)
}

#[tauri::command]
fn player_seek(
    window: WebviewWindow,
    client: State<'_, Client>,
    native: State<'_, player::NativePlayer>,
    position: f64,
) -> Result<(), String> {
    require_verified_origin(&window, &client)?;
    native.seek(position)
}

#[tauri::command]
fn player_set_volume(
    window: WebviewWindow,
    client: State<'_, Client>,
    native: State<'_, player::NativePlayer>,
    volume: f64,
    muted: bool,
) -> Result<(), String> {
    require_verified_origin(&window, &client)?;
    native.set_volume(volume, muted)
}

#[tauri::command]
fn player_set_speed(
    window: WebviewWindow,
    client: State<'_, Client>,
    native: State<'_, player::NativePlayer>,
    speed: f64,
) -> Result<(), String> {
    require_verified_origin(&window, &client)?;
    native.set_speed(speed)
}

#[tauri::command]
fn player_set_audio(
    window: WebviewWindow,
    client: State<'_, Client>,
    native: State<'_, player::NativePlayer>,
    track: Option<u32>,
) -> Result<(), String> {
    require_verified_origin(&window, &client)?;
    native.set_audio(track)
}

#[tauri::command]
fn player_set_subtitle(
    window: WebviewWindow,
    client: State<'_, Client>,
    native: State<'_, player::NativePlayer>,
    path: String,
    subtitle: Option<String>,
    secondary_subtitle: Option<String>,
) -> Result<(), String> {
    let origin = require_verified_origin(&window, &client)?;
    native.set_subtitle(
        &origin,
        &path,
        subtitle.as_deref(),
        secondary_subtitle.as_deref(),
    )
}

#[tauri::command]
fn player_toggle_fullscreen(
    window: WebviewWindow,
    client: State<'_, Client>,
) -> Result<bool, String> {
    require_verified_origin(&window, &client)?;
    let next = !window.is_fullscreen().unwrap_or(false);
    window
        .set_fullscreen(next)
        .map_err(|e| format!("Could not change fullscreen state: {e}"))?;
    Ok(next)
}

fn free_path(path: &Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    std::iter::once(path.to_path_buf())
        .chain((1..1000).map(|n| path.with_file_name(format!("{stem} ({n}){ext}"))))
        .find(|candidate| !candidate.exists())
        .unwrap_or_else(|| path.to_path_buf())
}

fn main() {
    let context = tauri::generate_context!();
    #[cfg(feature = "self-test")]
    let (context, test) = self_test::configure(context).expect("isolated self-test setup");
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") { let _ = window.unminimize(); let _ = window.show(); let _ = window.set_focus(); }
        }))
        .plugin(tauri_plugin_window_state::Builder::default().with_state_flags(tauri_plugin_window_state::StateFlags::SIZE | tauri_plugin_window_state::StateFlags::POSITION | tauri_plugin_window_state::StateFlags::MAXIMIZED).build())
        .menu(|app| {
            let menu = Menu::default(app)?;
            menu.append(&SubmenuBuilder::new(app, "Server").text("change", "Change Server…").build()?)?;
            Ok(menu)
        })
        .on_menu_event(|app,event| {
            if event.id() == "change" {
                if let Some(window) = app.get_webview_window("main") {
                    app.state::<player::NativePlayer>().close();
                    *app.state::<Client>().origin.lock().unwrap() = None;
                    let _ = window.navigate(Url::parse(SPLASH).unwrap().join("index.html#change").unwrap());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            connect,
            player_open,
            player_close,
            player_set_paused,
            player_seek,
            player_set_volume,
            player_set_speed,
            player_set_audio,
            player_set_subtitle,
            player_toggle_fullscreen
        ])
        .setup(move |app| {
            let config = app.path().app_config_dir()?;
            #[cfg(feature = "self-test")]
            let config = test.as_ref().map(|test| test.root.clone()).unwrap_or(config);
            app.manage(Client {
                config: config.join("server-url"),
                origin: Mutex::default(),
                capability_seq: AtomicU64::new(0),
            });
            app.manage(player::NativePlayer::default());
            let nav = app.handle().clone();
            let popup = nav.clone();
            let downloads = nav.clone();
            let builder = WebviewWindowBuilder::new(app,"main",WebviewUrl::App("index.html".into()));
            #[cfg(feature = "self-test")]
            let builder = if let Some(test) = test {test.window(builder)} else {builder};
            builder.title("Platno").inner_size(1150.,780.).min_inner_size(560.,400.).disable_drag_drop_handler()
                .initialization_script("document.addEventListener('click',event=>{const a=event.target.closest?.('a[href]');if(event.isTrusted&&a&&/^https?:$/.test(a.protocol)&&a.origin!==location.origin)a.target='_blank'},true)")
                .initialization_script(if cfg!(target_os="macos") {ALERT} else {""})
                .initialization_script(if player::is_available() {"window.__PLATNO_NATIVE_PLAYER__=true;"} else {""})
                .on_navigation(move |url| {
                    let client = nav.state::<Client>();
                    let origin = client.origin.lock().unwrap();
                    if origin.is_none() {splash(url)} else {same_server(url, origin.as_ref())}
                })
                .on_new_window(move |url,_| {
                    if same_server(&url,popup.state::<Client>().origin.lock().unwrap().as_ref()) {
                        if let Some(window) = popup.get_webview_window("main") {let _ = window.navigate(url);}
                    } else if web_url(&url) {let _ = open::that_detached(url.as_str());}
                    NewWindowResponse::Deny
                })
                .on_download(move |_,event| match event { DownloadEvent::Requested{url,destination} => {*destination=free_path(destination); same_server(&url,downloads.state::<Client>().origin.lock().unwrap().as_ref())}, _=>true })
                .build()?;
            Ok(())
        })
        .on_window_event(|window,event| {
            if matches!(event,tauri::WindowEvent::Destroyed) {
                window.app_handle().state::<player::NativePlayer>().shutdown();
                window.app_handle().exit(0);
            }
        })
        .run(context).expect("initialize Platno desktop");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_http_origins() {
        assert_eq!(
            address(" [::1]:8787 ").unwrap().as_str(),
            "http://[::1]:8787/"
        );
        assert_eq!(
            address("https://EXAMPLE.com:443/library?q=a#top")
                .unwrap()
                .as_str(),
            "https://example.com/"
        );
        for bad in [
            "",
            "file:///a",
            "file:/tmp/movie",
            "http:/example.com",
            "ftp://host",
            "javascript:alert(1)",
            "http://user:pass@host",
            "//host",
            "http://tauri.localhost:8787",
            "ipc.localhost",
        ] {
            assert!(address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn navigation_requires_the_verified_origin() {
        let server = address("media.test:8787").unwrap();
        for good in [
            "http://media.test:8787/help",
            "blob:http://media.test:8787/id",
        ] {
            assert!(same_server(&Url::parse(good).unwrap(), Some(&server)));
        }
        for bad in [
            "http://media.test",
            "https://media.test:8787",
            "http://media.test.evil:8787",
            "http://media.test:8787@evil",
            "blob:http://evil/id",
            SPLASH,
        ] {
            assert!(!same_server(&Url::parse(bad).unwrap(), Some(&server)));
        }
        assert!(!same_server(&server, None));
        assert!(!splash(
            &Url::parse("http://tauri.localhost.evil/index.html").unwrap()
        ));
    }

    #[test]
    fn setup_status_requires_a_boolean() {
        assert!(valid_status(br#"{"configured":false}"#));
        assert!(valid_status(br#"{"configured":true}"#));
        assert!(!valid_status(br#"{"configured":"true"}"#));
        assert!(!valid_status(b"<html>login</html>"));
    }

    #[test]
    fn probe_checks_the_public_endpoint_and_refuses_other_services() {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
            thread,
        };
        for (status, body, valid) in [
            ("200 OK", r#"{"configured":false}"#, true),
            ("200 OK", "not Platno", false),
            ("401 Unauthorized", r#"{"configured":true}"#, false),
            ("302 Found\r\nLocation: /login", "", false),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let server = address(&listener.local_addr().unwrap().to_string()).unwrap();
            let service = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
                assert_eq!(lines.next().unwrap(), "GET /api/auth/setup-status HTTP/1.1");
                for line in lines {
                    if line.is_empty() {
                        break;
                    }
                }
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
            let result = tauri::async_runtime::block_on(verify(&server));
            service.join().unwrap();
            assert_eq!(result.is_ok(), valid, "{result:?}");
        }
    }

    #[test]
    fn existing_downloads_are_not_overwritten() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(
            free_path(&here.join("Cargo.toml")),
            here.join("Cargo (1).toml")
        );
    }
}
