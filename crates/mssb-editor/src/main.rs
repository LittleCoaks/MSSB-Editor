//! The MSSB Editor desktop app: a Tauri window around the Svelte UI.
//!
//! The page and everything it asks for are served in-process through the
//! `mssb` URI scheme: no HTTP server, no port. Paths under `/api/` go to the
//! routes (`routes/`); everything else is the built UI. Native dialogs are
//! routes too (`/api/native/...`), so the page needs no Tauri messaging, and
//! long jobs are polled as before. Dropped files reach the page as a
//! `mssb-drop` window event carrying their paths.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ctx;
mod http;
mod routes;

use std::path::PathBuf;
use std::sync::OnceLock;

use tauri::http::{Request, Response};
use tauri::{AppHandle, DragDropEvent, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

static CTX: OnceLock<ctx::Ctx> = OnceLock::new();
static APP: OnceLock<AppHandle> = OnceLock::new();

/// The app state, opened on first use.
pub fn app_ctx() -> &'static ctx::Ctx {
    CTX.get_or_init(ctx::Ctx::new)
}

/// The running app, once the window exists (dialogs need it).
pub fn app_handle() -> Option<&'static AppHandle> {
    APP.get()
}

/// The page's address: Windows and Android serve custom schemes as http://<scheme>.localhost.
fn start_url() -> WebviewUrl {
    let u = if cfg!(any(windows, target_os = "android")) {
        "http://mssb.localhost/"
    } else {
        "mssb://localhost/"
    };
    WebviewUrl::CustomProtocol(u.parse().expect("start url"))
}

/// Answers one request from the page.
fn serve(app: &AppHandle, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let req = http::Req::from_http(request);
    let range = req.headers.get("range").cloned();
    if req.path.starts_with("/api/") {
        let resp = routes::dispatch(app_ctx(), &req).unwrap_or_else(|e| http::Resp::error(&e));
        return resp.into_http(range.as_deref());
    }
    // the built UI, with index.html for the page itself
    let path = if req.path == "/" {
        "/index.html".to_string()
    } else {
        req.path.clone()
    };
    let asset = app
        .asset_resolver()
        .get(path.clone())
        .or_else(|| app.asset_resolver().get("/index.html".into()));
    match asset {
        Some(a) => {
            let cache = if path.starts_with("/assets/") {
                "max-age=86400"
            } else {
                "no-cache"
            };
            let mut r =
                http::Resp::bytes(a.bytes().to_vec(), a.mime_type(), None, true).cache(cache);
            if let Some(csp) = a.csp_header() {
                r.headers
                    .push(("Content-Security-Policy".into(), csp.to_string()));
            }
            r.into_http(None)
        }
        None => http::Resp::error(&http::ApiError::not_found("not found")).into_http(None),
    }
}

/// Where a download from the page is saved: the user's Downloads folder,
/// without overwriting a file already there.
fn download_path(app: &AppHandle, suggested: &std::path::Path) -> Option<PathBuf> {
    let dir = app.path().download_dir().ok()?;
    let name = suggested.file_name()?.to_string_lossy().into_owned();
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s.to_string(), format!(".{e}")),
        None => (name.clone(), String::new()),
    };
    let mut p = dir.join(&name);
    let mut n = 1;
    while p.exists() {
        p = dir.join(format!("{stem} ({n}){ext}"));
        n += 1;
    }
    Some(p)
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .register_asynchronous_uri_scheme_protocol("mssb", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            std::thread::spawn(move || responder.respond(serve(&app, &request)));
        })
        .setup(|app| {
            let _ = APP.set(app.handle().clone());
            // open the game while the window comes up
            std::thread::spawn(|| {
                app_ctx();
            });
            let handle = app.handle().clone();
            let win = WebviewWindowBuilder::new(app, "main", start_url())
                .title("MSSB Editor")
                .inner_size(1400.0, 900.0)
                .min_inner_size(900.0, 600.0)
                .on_download(move |_webview, event| {
                    if let tauri::webview::DownloadEvent::Requested { destination, .. } = event {
                        if let Some(p) = download_path(&handle, destination) {
                            *destination = p;
                        }
                    }
                    true
                })
                .build()?;
            let w = win.clone();
            win.on_window_event(move |e| {
                let WindowEvent::DragDrop(d) = e else { return };
                let (name, detail) = match d {
                    DragDropEvent::Enter { .. } => ("mssb-dragover", "null".to_string()),
                    DragDropEvent::Leave => ("mssb-dragleave", "null".to_string()),
                    DragDropEvent::Drop { paths, .. } => {
                        let list: Vec<String> =
                            paths.iter().map(|p| p.display().to_string()).collect();
                        (
                            "mssb-drop",
                            serde_json::to_string(&list).unwrap_or_else(|_| "[]".into()),
                        )
                    }
                    _ => return,
                };
                let _ = w.eval(format!(
                    "window.dispatchEvent(new CustomEvent('{name}', {{ detail: {detail} }}))"
                ));
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running MSSB Editor");
}
