use std::{env, fs, io, path::Path};
use tauri::{Context, Manager, WebviewWindow, WebviewWindowBuilder, Wry};
use tempfile::TempDir;

pub struct Test(TempDir);

pub fn configure(mut context: Context<Wry>) -> io::Result<(Context<Wry>, Option<Test>)> {
    if env::var("PLATNO_DESKTOP_SELF_TEST").as_deref() != Ok("1") {
        return Ok((context, None));
    }
    let root = tempfile::Builder::new().prefix("platno-e2e-").tempdir()?;
    let media = root.path().join("media");
    fs::create_dir(&media)?;
    for file in ["Direct.Fixture.2019.mp4", "Converted.Fixture.2020.mkv"] {
        fs::copy(file, media.join(file))?;
    }
    context.config_mut().identifier.push_str(".selftest");
    for key in ["TMDB_TOKEN", "OPENSUBTITLES_API_KEY", "SMART_MEDIA_TLS_KEY", "SMART_MEDIA_TLS_CERT"] {
        env::remove_var(key);
    }
    env::set_var("SMART_MEDIA_TRANSCODE_DIR", root.path().join("conversion"));
    env::set_var("SMART_MEDIA_WIKIDATA", "off");
    env::set_var("SMART_MEDIA_TELEMETRY", "off");
    Ok((context, Some(Test(root))))
}

impl Test {
    pub fn path(&self) -> &Path { self.0.path() }

    pub fn window<'a>(&self, builder: WebviewWindowBuilder<'a, Wry, tauri::App<Wry>>) -> WebviewWindowBuilder<'a, Wry, tauri::App<Wry>> {
        builder.incognito(true).data_directory(self.path().join("webview"))
            .on_document_title_changed(|window, title| {
                if let Some(status) = title.strip_prefix("PLATNO_E2E ") {
                    println!("PLATNO_E2E {status}");
                    if status == "PASS" || status.starts_with("FAIL ") {
                        window.app_handle().exit(i32::from(status != "PASS"));
                    }
                }
            })
    }

    pub fn drive(&self, window: &WebviewWindow) {
        let media = serde_json::json!(self.path().join("media"));
        if let Err(error) = window.eval(format!("({})({media})", include_str!("../tests/webview.js"))) {
            eprintln!("Injecting webview test failed: {error}");
            window.app_handle().exit(1);
        }
    }
}
