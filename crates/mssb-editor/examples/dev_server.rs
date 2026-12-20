//! A development server: the editor's routes and built UI over plain HTTP on
//! 127.0.0.1, so the UI can be tried in a browser without the window.
//!
//!     cargo run -p mssb-editor --example dev_server -- [port] [dist folder]
//!
//! The app itself never opens a port; this is only for working on the UI.
//! Native dialogs answer an error here (there is no window).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};

use mssb_editor::{app_ctx, http, routes};

fn mime(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "application/javascript",
        Some("css") => "text/css",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("json") | Some("map") => "application/json",
        _ => "application/octet-stream",
    }
}

fn answer(mut s: TcpStream, dist: &Path) -> std::io::Result<()> {
    let mut r = BufReader::new(s.try_clone()?);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or("GET"), parts.next().unwrap_or("/"));
    let mut b = tauri::http::Request::builder()
        .method(method)
        .uri(format!("http://localhost{target}"));
    let mut length = 0usize;
    loop {
        let mut h = String::new();
        if r.read_line(&mut h)? == 0 || h.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                length = v.trim().parse().unwrap_or(0);
            }
            b = b.header(k.trim(), v.trim());
        }
    }
    let mut body = vec![0u8; length];
    r.read_exact(&mut body)?;
    let request = b.body(body).map_err(std::io::Error::other)?;
    let req = http::Req::from_http(&request);
    let range = req.headers.get("range").cloned();
    let resp = if req.path.starts_with("/api/") {
        routes::dispatch(app_ctx(), &req)
            .unwrap_or_else(|e| http::Resp::error(&e))
            .into_http(range.as_deref())
    } else {
        let rel = if req.path == "/" {
            "index.html"
        } else {
            req.path.trim_start_matches('/')
        };
        let p: PathBuf = dist.join(rel);
        let p = if p.is_file() {
            p
        } else {
            dist.join("index.html")
        };
        let bytes = std::fs::read(&p).unwrap_or_default();
        http::Resp::bytes(bytes, mime(&p), None, true).into_http(None)
    };
    let (head, body) = resp.into_parts();
    write!(
        s,
        "HTTP/1.1 {} {}\r\n",
        head.status.as_u16(),
        head.status.canonical_reason().unwrap_or("")
    )?;
    for (k, v) in &head.headers {
        write!(s, "{}: {}\r\n", k, v.to_str().unwrap_or(""))?;
    }
    write!(
        s,
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    s.write_all(&body)?;
    s.flush()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let port: u16 = args.next().and_then(|p| p.parse().ok()).unwrap_or(8460);
    let dist = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zzzzdat/ui/dist"));
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind");
    std::thread::spawn(app_ctx);
    println!(
        "MSSB Editor dev server: http://127.0.0.1:{port}/  (UI from {})",
        dist.display()
    );
    for s in listener.incoming().flatten() {
        let dist = dist.clone();
        std::thread::spawn(move || {
            let _ = answer(s, &dist);
        });
    }
}
