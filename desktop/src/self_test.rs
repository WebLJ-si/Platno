use std::{env, io, path::PathBuf};
use tauri::{webview::PageLoadEvent, Context, Manager, WebviewWindowBuilder, Wry};

pub struct Test {
    pub root: PathBuf,
    server: tauri::Url,
}

pub fn configure(mut context: Context<Wry>) -> io::Result<(Context<Wry>, Option<Test>)> {
    let Ok(address) = env::var("PLATNO_DESKTOP_SELF_TEST") else {
        return Ok((context, None));
    };
    let server = super::address(&address).map_err(io::Error::other)?;
    context.config_mut().identifier.push_str(".selftest");
    Ok((
        context,
        Some(Test {
            root: env::current_dir()?,
            server,
        }),
    ))
}

impl Test {
    pub fn window<'a>(
        self,
        builder: WebviewWindowBuilder<'a, Wry, tauri::App<Wry>>,
    ) -> WebviewWindowBuilder<'a, Wry, tauri::App<Wry>> {
        builder.incognito(true).data_directory(self.root.join("webview"))
            .on_document_title_changed(|window, title| {
                if let Some(status) = title.strip_prefix("PLATNO_E2E ") {
                    println!("PLATNO_E2E {status}");
                    if status == "PASS" || status.starts_with("FAIL ") {
                        window.app_handle().exit(i32::from(status != "PASS"));
                    }
                }
            }).on_page_load(move |window, load| {
                if load.event() != PageLoadEvent::Finished {return;}
                if super::splash(load.url()) {
                    let server = serde_json::json!(self.server.as_str());
                    window.eval(format!("const poll=setInterval(()=>{{const form=document.querySelector('form');if(form&&!form.hidden){{clearInterval(poll);document.title='PLATNO_E2E SETUP '+document.querySelector('#status').textContent;document.querySelector('#address').value={server};form.requestSubmit()}}}},50)")).unwrap();
                } else if load.url() == &self.server {
                    let media = serde_json::json!(self.root.join("media"));
                    window.eval(format!("({})({media})", include_str!("../tests/webview.js"))).unwrap();
                }
            })
    }
}
