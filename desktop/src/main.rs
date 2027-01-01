#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod supervisor;
#[cfg(feature = "self-test")]
mod self_test;

use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::Path,
    process::Child,
    sync::{
        atomic::{AtomicBool, AtomicU16, Ordering::SeqCst},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{
    webview::{DownloadEvent, NewWindowResponse, PageLoadEvent},
    Manager, RunEvent, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

// WKWebView silently drops alert(), so error messages are shown in an in-page dialog instead.
const ALERT: &str = "window.alert=message=>{const d=document.createElement('dialog');d.innerHTML='<form method=dialog><p></p><button>OK</button></form>';d.querySelector('p').textContent=String(message);d.onclose=()=>d.remove();document.body.append(d);d.showModal()}";

#[derive(Default)]
struct Session {
    guardian: Mutex<Option<Child>>,
    port: AtomicU16,
    started: AtomicBool,
    error: Mutex<Option<String>>,
}

impl Session {
    fn stop(&self) {
        self.port.store(0, SeqCst);
        if let Some(mut child) = self.guardian.lock().unwrap().take() {
            drop(child.stdin.take());
            let _ = child.wait();
        }
    }
    fn alive(&self) -> bool {
        self.guardian
            .lock()
            .unwrap()
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }
}

fn server_url(url: &Url, port: u16) -> bool {
    port != 0
        && url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port_or_known_default() == Some(port)
        && url.username().is_empty()
        && url.password().is_none()
}

fn local_url(url: &Url, port: u16) -> bool {
    server_url(url, port)
        || (url.scheme() == "blob" && Url::parse(url.path()).is_ok_and(|inner| server_url(&inner, port)))
}

// WKWebView and WebKitGTK fail a download silently when the file already exists.
fn free_path(path: &Path) -> std::path::PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    std::iter::once(path.to_path_buf())
        .chain((1..1000).map(|n| path.with_file_name(format!("{stem} ({n}){ext}"))))
        .find(|candidate| !candidate.exists())
        .unwrap_or_else(|| path.to_path_buf())
}

fn splash_url(url: &Url) -> bool {
    let origin = if cfg!(windows) {
        "http://tauri.localhost"
    } else {
        "tauri://localhost"
    };
    matches!(url.as_str().strip_prefix(origin), Some("/" | "/index.html"))
}

fn probe(port: u16) -> io::Result<bool> {
    let timeout = Duration::from_millis(500);
    let mut stream =
        TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let request = format!("GET /api/auth/setup-status HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes())?;
    let mut response = String::new();
    stream.take(16384).read_to_string(&mut response)?;
    Ok(response
        .split_once("\r\n\r\n")
        .is_some_and(|(header, body)| {
            header
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                == Some("200")
                && serde_json::from_str::<serde_json::Value>(body)
                    .ok()
                    .is_some_and(|json| json["configured"].is_boolean())
        }))
}

fn message(window: &WebviewWindow, text: &str, next: Option<&Url>) {
    let text = serde_json::json!(text);
    let next = serde_json::json!(next.map(Url::as_str));
    let _ = window.eval(format!("if(document.getElementById('status')){{document.getElementById('status').textContent={text}; const button=document.getElementById('continue');button.hidden=!{next};button.onclick=()=>location.assign({next})}}"));
}

fn run_server(
    window: &WebviewWindow,
    state: &Session,
    data: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut child, missing) = supervisor::start(data)?;
    let stdout = child.stdout.take().unwrap();
    *state.guardian.lock().unwrap() = Some(child);
    let (bound, address) = mpsc::sync_channel(1);
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(port) = line
                .strip_prefix("Smart Media Scanner: http://127.0.0.1:")
                .and_then(|value| value.parse::<u16>().ok())
            {
                let _ = bound.try_send(port);
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(45);
    let port = address
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| "The server exited or did not report a listening port within 45 seconds.")?;
    #[cfg(feature = "self-test")]
    println!("PLATNO_STARTUP server listening");
    while !probe(port).unwrap_or(false) {
        if !state.alive() || Instant::now() >= deadline {
            return Err("The server did not become ready.".into());
        }
        thread::sleep(Duration::from_millis(70));
    }
    state.port.store(port, SeqCst);
    fs::write(data.join("desktop.port"), port.to_string())?;
    let url = Url::parse(&format!("http://127.0.0.1:{port}/"))?;
    if missing.is_empty() {
        window.navigate(url)?;
    } else {
        let install = if cfg!(target_os = "macos") {
            "Install FFmpeg with Homebrew: brew install ffmpeg."
        } else if cfg!(windows) {
            "Install FFmpeg (for example: winget install Gyan.FFmpeg) and put its bin directory on PATH."
        } else {
            "Install FFmpeg with your distribution’s package manager (on Debian/Ubuntu: sudo apt install ffmpeg)."
        };
        message(window, &format!("Missing: {}. Scanning and playback that need these tools may not work.\n\n{install} Then restart Platno.",missing.join(", ")), Some(&url));
    }
    while state.alive() {
        thread::sleep(Duration::from_millis(400));
    }
    Err("The local media server stopped. Quit and reopen Platno.".into())
}

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--supervise")) {
        if let Err(error) = supervisor::supervise() {
            eprintln!("Media server supervisor: {error}");
            std::process::exit(1);
        }
        return;
    }
    #[cfg(feature = "self-test")]
    println!("PLATNO_STARTUP process start");
    let session = Arc::new(Session::default());
    let shutdown = session.clone();
    let context = tauri::generate_context!();
    #[cfg(feature = "self-test")]
    let (context, test) = self_test::configure(context).expect("isolated self-test setup");
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") { let _ = window.unminimize(); let _ = window.show(); let _ = window.set_focus(); }
        }))
        .plugin(tauri_plugin_window_state::Builder::default().with_state_flags(tauri_plugin_window_state::StateFlags::SIZE | tauri_plugin_window_state::StateFlags::POSITION | tauri_plugin_window_state::StateFlags::MAXIMIZED).build())
        .setup(move |app| {
            let nav = session.clone(); let downloads = session.clone(); let popups = session.clone();
            let handle = app.handle().clone();
            let data = app.path().app_local_data_dir()?.join("server");
            let builder = WebviewWindowBuilder::new(app,"main",WebviewUrl::App("index.html".into()));
            #[cfg(feature = "self-test")]
            let (builder, data) = if let Some(test) = &test {
                (test.window(builder), test.path().join("server"))
            } else { (builder, data) };
            builder
                .title("Platno").inner_size(1150.,780.).min_inner_size(560.,400.).disable_drag_drop_handler()
                .initialization_script("document.addEventListener('click',event=>{const a=event.target.closest?.('a[href]');if(event.isTrusted&&a&&/^https?:$/.test(a.protocol)&&a.origin!==location.origin)a.target='_blank'},true)")
                .initialization_script(if cfg!(target_os="macos") {ALERT} else {""})
                .on_navigation(move |url| splash_url(url) || local_url(url,nav.port.load(SeqCst)))
                .on_new_window(move |url,_| {
                    if server_url(&url,popups.port.load(SeqCst)) {if let Some(window)=handle.get_webview_window("main") {let _=window.navigate(url);}}
                    else if matches!(url.scheme(),"http"|"https") && url.username().is_empty() && url.password().is_none() && url.host_str().is_some() {let _=open::that_detached(url.as_str());}
                    NewWindowResponse::Deny
                })
                .on_download(move |_,event| match event { DownloadEvent::Requested{url,destination} => {*destination=free_path(destination); local_url(&url,downloads.port.load(SeqCst))}, _=>true })
                .on_page_load(move |window,load| {
                    #[cfg(feature = "self-test")]
                    if let Some(test) = &test {
                        if load.event() == PageLoadEvent::Finished && server_url(load.url(),session.port.load(SeqCst)) && load.url().path() == "/" {
                            println!("PLATNO_STARTUP UI loaded");
                            test.drive(&window);
                        }
                    }
                    if load.event()!=PageLoadEvent::Finished || !splash_url(load.url()) {return;}
                    if let Some(error)=session.error.lock().unwrap().as_deref() {message(&window,error,None);return;}
                    if session.started.swap(true,SeqCst) {return;}
                    #[cfg(feature = "self-test")]
                    println!("PLATNO_STARTUP splash loaded");
                    let state=session.clone(); let data=data.clone(); let splash=load.url().clone();
                    thread::spawn(move || {
                        if let Err(error)=run_server(&window,&state,&data) {
                            state.stop();
                            let text=format!("{error}\n\nStartup log: {}", data.join("startup.log").display());
                            *state.error.lock().unwrap()=Some(text.clone());
                            if window.url().is_ok_and(|url|splash_url(&url)) {message(&window,&text,None);} else {let _=window.navigate(splash);}
                        }
                    });
                }).build()?;
            Ok(())
        })
        .on_window_event(|window,event| { if matches!(event,tauri::WindowEvent::Destroyed) {window.app_handle().exit(0);} })
        .build(context).expect("initialize Platno desktop")
        .run(move |_,event| {if matches!(event,RunEvent::Exit) {shutdown.stop();}});
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn existing_downloads_are_not_overwritten() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(free_path(&here.join("Cargo.toml")), here.join("Cargo (1).toml"));
        assert_eq!(free_path(&here.join("new.txt")), here.join("new.txt"));
        assert!(local_url(&Url::parse("blob:http://127.0.0.1:42/a").unwrap(), 42));
        assert!(!local_url(&Url::parse("blob:http://example.com/a").unwrap(), 42));
    }

    #[test]
    fn local_navigation_is_exact() {
        for value in [
            "http://127.0.0.1:42/",
            "http://127.0.0.1:42/api/file?name=a",
        ] {
            assert!(server_url(&Url::parse(value).unwrap(), 42));
        }
        for value in [
            "https://127.0.0.1:42",
            "http://127.0.0.1:43",
            "http://127.0.0.1.example.org:42",
            "http://127.0.0.1:42@example.com",
            "http://name@127.0.0.1:42",
            "file:///etc/passwd",
        ] {
            assert!(!server_url(&Url::parse(value).unwrap(), 42));
        }
        assert!(!server_url(&Url::parse("http://127.0.0.1:0").unwrap(), 0));
        assert!(!splash_url(
            &Url::parse("http://tauri.localhost.evil/index.html").unwrap()
        ));
    }
}
