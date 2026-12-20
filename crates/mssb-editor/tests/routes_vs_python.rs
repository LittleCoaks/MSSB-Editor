//! The routes against the Python server (crates/PORTING.md, "Checking a port").
//!
//! Start the Python server on the retail disc, then run this test:
//!
//!   MSSB_GAME=<GYQE01.iso> MSSB_EDITOR_HOME=<scratch folder> \
//!     python -m zzzzdat serve --port 8455 --no-browser
//!   MSSB_COMPARE_URL=http://127.0.0.1:8455 MSSB_GAME=<GYQE01.iso> \
//!     MSSB_EDITOR_HOME=<scratch folder> cargo test -p mssb-editor --test routes_vs_python -- --nocapture
//!
//! Skips (passes) unless both variables are set. Every URL is requested from
//! the Python server over HTTP and through `routes::dispatch`, then compared:
//! status, Content-Type, Content-Disposition and Cache-Control; JSON as parsed
//! values; PNGs by their pixels; zips and GLB files entry by entry, with the
//! PNGs inside compared by pixels; everything else byte for byte.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use mssb_editor::app_ctx;
use mssb_editor::http::{Req, Resp};
use mssb_editor::routes;
use serde_json::Value;

/// One response, from either server.
struct Got {
    status: u16,
    /// Header names in lower case.
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl Got {
    fn header(&self, key: &str) -> Option<&str> {
        self.headers.get(key).map(String::as_str)
    }

    fn ctype(&self) -> String {
        self.header("content-type").unwrap_or("").to_string()
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// GET from the Python server.
fn py_get(base: &str, pq: &str) -> Got {
    py_send(base, "GET", pq)
}

/// A request to the Python server over plain HTTP/1.1 (it always sends Content-Length).
fn py_send(base: &str, method: &str, pq: &str) -> Got {
    let hostport = base.trim_start_matches("http://").trim_end_matches('/');
    let mut s = TcpStream::connect(hostport).expect("connecting to the Python server");
    s.set_read_timeout(Some(Duration::from_secs(900))).ok();
    write!(
        s,
        "{method} {pq} HTTP/1.1\r\nHost: {hostport}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    )
    .expect("sending the request");
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).expect("reading the response");
    let split = find(&raw, b"\r\n\r\n").expect("the end of the headers");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .expect("the status line");
    let mut headers = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let mut body = raw[split + 4..].to_vec();
    if let Some(n) = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    {
        body.truncate(n);
    }
    Got {
        status,
        headers,
        body,
    }
}

/// GET through the routes, as the app's scheme handler does.
fn rust_get(pq: &str) -> Got {
    rust_send("GET", pq)
}

fn rust_send(method: &str, pq: &str) -> Got {
    let request = tauri::http::Request::builder()
        .method(method)
        .uri(pq)
        .body(Vec::new())
        .expect("a request");
    let req = Req::from_http(&request);
    let resp = match routes::dispatch(app_ctx(), &req) {
        Ok(r) => r,
        Err(e) => Resp::error(&e),
    };
    Got {
        status: resp.status,
        headers: resp
            .headers
            .iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
            .collect(),
        body: resp.body,
    }
}

/// RGBA8 pixels of a PNG, whatever its colour type.
fn png_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().map_err(|e| e.to_string())?;
    let size = reader.output_buffer_size().ok_or("no image size")?;
    let mut buf = vec![0u8; size];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    buf.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        other => return Err(format!("unexpected colour type {other:?}")),
    };
    Ok((info.width, info.height, rgba))
}

/// Compares two PNGs by their pixels.
fn same_png(a: &[u8], b: &[u8]) -> Result<(), String> {
    let (wa, ha, pa) = png_rgba(a)?;
    let (wb, hb, pb) = png_rgba(b)?;
    if (wa, ha) != (wb, hb) {
        return Err(format!("PNG size {wa}x{ha} vs {wb}x{hb}"));
    }
    match pa.iter().zip(&pb).position(|(x, y)| x != y) {
        None if pa.len() == pb.len() => Ok(()),
        None => Err("PNG pixel count differs".into()),
        Some(i) => Err(format!("PNG pixels differ at byte {i}")),
    }
}

/// The first place two JSON values differ, as a path.
fn first_diff(a: &Value, b: &Value, path: &str) -> Option<String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let mut keys: Vec<&String> = x.keys().chain(y.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                match (x.get(k), y.get(k)) {
                    (Some(p), Some(q)) => {
                        if let Some(d) = first_diff(p, q, &format!("{path}.{k}")) {
                            return Some(d);
                        }
                    }
                    _ => return Some(format!("{path}.{k} present in one only")),
                }
            }
            None
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                return Some(format!("{path} length {} vs {}", x.len(), y.len()));
            }
            x.iter()
                .zip(y)
                .enumerate()
                .find_map(|(i, (p, q))| first_diff(p, q, &format!("{path}[{i}]")))
        }
        _ if a == b => None,
        _ => Some(format!("{path}: {a} vs {b}")),
    }
}

/// The zip's entries in order: (name, bytes).
fn zip_entries(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|e| e.to_string())?;
        let name = f.name().to_string();
        let mut b = Vec::new();
        f.read_to_end(&mut b).map_err(|e| e.to_string())?;
        out.push((name, b));
    }
    Ok(out)
}

/// Compares two files of the same zip entry: PNG by pixels, else byte for byte.
fn same_member(name: &str, a: &[u8], b: &[u8]) -> Result<(), String> {
    if name.ends_with(".png") {
        same_png(a, b).map_err(|e| format!("{name}: {e}"))
    } else if a == b {
        Ok(())
    } else {
        Err(format!("{name}: bytes differ ({} vs {})", a.len(), b.len()))
    }
}

fn same_zip(a: &[u8], b: &[u8]) -> Result<(), String> {
    let (za, zb) = (zip_entries(a)?, zip_entries(b)?);
    let na: Vec<&String> = za.iter().map(|(n, _)| n).collect();
    let nb: Vec<&String> = zb.iter().map(|(n, _)| n).collect();
    if na != nb {
        return Err(format!("zip entries {na:?} vs {nb:?}"));
    }
    for ((name, x), (_, y)) in za.iter().zip(&zb) {
        same_member(name, x, y)?;
    }
    Ok(())
}

/// The JSON and BIN chunks of a GLB.
fn glb_parts(bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
    if bytes.len() < 12 || &bytes[0..4] != b"glTF" {
        return Err("not a GLB".into());
    }
    let mut pos = 12;
    let mut json = None;
    let mut bin = Vec::new();
    while pos + 8 <= bytes.len() {
        let len = u32::from_le_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let data = bytes
            .get(pos + 8..pos + 8 + len)
            .ok_or("a GLB chunk runs past the end")?;
        if kind == b"JSON" {
            let text = String::from_utf8_lossy(data)
                .trim_end_matches(' ')
                .to_string();
            json = Some(serde_json::from_str(&text).map_err(|e| e.to_string())?);
        } else if kind == b"BIN\0" {
            bin = data.to_vec();
        }
        pos += 8 + len;
    }
    Ok((json.ok_or("no JSON chunk")?, bin))
}

/// Compares two GLBs: the PNG images by pixels, the other buffer views byte
/// for byte, and the JSON with the image and buffer offsets left out.
fn same_glb(a: &[u8], b: &[u8]) -> Result<(), String> {
    let (mut ja, ba) = glb_parts(a)?;
    let (mut jb, bb) = glb_parts(b)?;
    let images = |j: &Value| -> Vec<u64> {
        j.get("images")
            .and_then(Value::as_array)
            .map(|v| {
                v.iter()
                    .filter_map(|i| i.get("bufferView").and_then(Value::as_u64))
                    .collect()
            })
            .unwrap_or_default()
    };
    let image_views = images(&ja);
    if image_views != images(&jb) {
        return Err("images list differs".into());
    }
    let views_a = ja
        .get("bufferViews")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let views_b = jb
        .get("bufferViews")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if views_a.len() != views_b.len() {
        return Err(format!(
            "{} buffer views vs {}",
            views_a.len(),
            views_b.len()
        ));
    }
    let slice = |bin: &[u8], v: &Value| -> Result<Vec<u8>, String> {
        let off = v.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let len = v.get("byteLength").and_then(Value::as_u64).unwrap_or(0) as usize;
        bin.get(off..off + len)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "a buffer view runs past the BIN chunk".to_string())
    };
    for (i, (va, vb)) in views_a.iter().zip(&views_b).enumerate() {
        let (xa, xb) = (slice(&ba, va)?, slice(&bb, vb)?);
        if image_views.contains(&(i as u64)) {
            same_png(&xa, &xb).map_err(|e| format!("image view {i}: {e}"))?;
        } else if xa != xb {
            return Err(format!("buffer view {i} bytes differ"));
        }
    }
    for j in [&mut ja, &mut jb] {
        if let Some(views) = j.get_mut("bufferViews").and_then(Value::as_array_mut) {
            for v in views.iter_mut() {
                if let Value::Object(m) = v {
                    m.remove("byteOffset");
                    m.remove("byteLength");
                }
            }
        }
        if let Some(bufs) = j.get_mut("buffers").and_then(Value::as_array_mut) {
            for b in bufs.iter_mut() {
                if let Value::Object(m) = b {
                    m.remove("byteLength");
                }
            }
        }
    }
    match first_diff(&ja, &jb, "$") {
        None => Ok(()),
        Some(d) => Err(format!("GLB JSON differs at {d}")),
    }
}

/// Compares a response from each side. `notes` collects differences that are
/// only in error wording.
fn compare(pq: &str, py: &Got, rs: &Got, notes: &mut Vec<String>) -> Result<(), String> {
    if py.status != rs.status {
        return Err(format!(
            "status {} (Python) vs {} (Rust)",
            py.status, rs.status
        ));
    }
    for h in ["content-type", "content-disposition", "cache-control"] {
        if py.header(h) != rs.header(h) {
            return Err(format!(
                "{h}: {:?} (Python) vs {:?} (Rust)",
                py.header(h),
                rs.header(h)
            ));
        }
    }
    let ctype = py.ctype();
    if py.status != 200 {
        let a: Value =
            serde_json::from_slice(&py.body).map_err(|e| format!("Python error body: {e}"))?;
        let b: Value =
            serde_json::from_slice(&rs.body).map_err(|e| format!("Rust error body: {e}"))?;
        if a.get("error") != b.get("error") {
            notes.push(format!("{pq}: error text {} vs {}", a["error"], b["error"]));
        }
        return Ok(());
    }
    if ctype.starts_with("application/json") {
        let a: Value = serde_json::from_slice(&py.body).map_err(|e| format!("Python JSON: {e}"))?;
        let b: Value = serde_json::from_slice(&rs.body).map_err(|e| format!("Rust JSON: {e}"))?;
        return match first_diff(&a, &b, "$") {
            None => Ok(()),
            Some(d) => Err(format!("JSON differs at {d}")),
        };
    }
    if ctype == "image/png" {
        return same_png(&py.body, &rs.body);
    }
    if ctype == "application/zip" {
        return same_zip(&py.body, &rs.body);
    }
    if ctype == "model/gltf-binary" {
        return same_glb(&py.body, &rs.body);
    }
    if py.body == rs.body {
        return Ok(());
    }
    let at = py
        .body
        .iter()
        .zip(&rs.body)
        .position(|(x, y)| x != y)
        .unwrap_or(py.body.len().min(rs.body.len()));
    Err(format!(
        "bytes differ: lengths {} vs {}, first difference at {at}",
        py.body.len(),
        rs.body.len()
    ))
}

/// Entries of the index: (id, kind, ntex, naud).
fn index_entries(index: &Value) -> Vec<(u64, String, u64, u64)> {
    index["entries"]
        .as_array()
        .map(|v| {
            v.iter()
                .map(|e| {
                    (
                        e["id"].as_u64().unwrap_or(0),
                        e["kind"].as_str().unwrap_or("").to_string(),
                        e["ntex"].as_u64().unwrap_or(0),
                        e["naud"].as_u64().unwrap_or(0),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The URLs to compare: the whole-app routes, then every route that applies to a
/// spread of entries (one per kind, and some with textures and audio).
fn plan(index: &Value) -> Vec<String> {
    let mut urls: Vec<String> = [
        "/api/index",
        "/api/catalog",
        "/api/modified",
        "/api/game",
        "/api/update",
        "/api/emulator",
        "/api/characters",
        "/api/stadiums",
        "/api/sounds",
        "/api/roster",
        "/api/roster/0",
        "/api/roster/0/export?what=models",
        "/api/text/search?q=ball",
        "/api/text/search?q=a",
        "/api/job/nope",
        "/api/nothing",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for i in 0..=7 {
        urls.push(format!("/api/stadiums/{i}"));
    }
    let entries = index_entries(index);
    // one entry of each kind, then the first with textures, audio and a movie
    let mut sample: Vec<u64> = Vec::new();
    let mut kinds: BTreeMap<&str, u64> = BTreeMap::new();
    for (id, kind, _, _) in &entries {
        if !kinds.contains_key(kind.as_str()) {
            kinds.insert(kind.as_str(), *id);
            sample.push(*id);
        }
    }
    type Pred = dyn Fn(&str, u64, u64) -> bool;
    let firsts: [Box<Pred>; 3] = [
        Box::new(|_, ntex, _| ntex > 0),
        Box::new(|_, _, naud| naud > 0),
        Box::new(|kind, _, _| kind == "hvqm4"),
    ];
    for pred in &firsts {
        if let Some((id, ..)) = entries
            .iter()
            .find(|(id, k, n, a)| !sample.contains(id) && pred(k, *n, *a))
        {
            sample.push(*id);
        }
    }
    let seen_sample = sample;
    for id in seen_sample {
        let e = |tail: &str| format!("/api/entry/{id}{tail}");
        for tail in [
            "",
            "/hex?offset=8&length=48",
            "/hex?raw=1&offset=-4&length=16",
            "/struct",
            "/struct?stride=16",
            "/raw",
            "/data",
            "/section/0",
            "/section/9",
            "/text",
            "/text.txt",
            "/text/0.png",
            "/text/1.png?style=1&colour=ff0000ff",
            "/roster",
            "/collision.json",
            "/tex/0.png",
            "/tex/1.png",
            "/textures.zip",
            "/textures.zip?plain=1",
            "/audio/0.wav",
            "/audio/0.wav?download=1",
            "/audio/0.wav?seconds=0.5",
            "/audio/0/stereo.wav",
            "/song/0.wav",
            "/song/0.mid",
            "/song/mix.wav?songs=1,2&loops=2",
            "/soundfont.sf2",
            "/model/0.glb",
            "/model/0.glb?anim=&parts=&rig=1",
            "/model/0.obj",
            "/model/0.dae",
            "/model/0.dae.zip",
            "/model/all.glb",
            "/model/all.dae",
            "/model/all.dae.zip",
            "/movie",
            "/movie/frame/0.jpg",
            "/movie/audio.wav",
            "/movie.mp4",
            "/movie/export",
            "/extract?png=1",
            "/extract?wav=1&raw=1",
            "/text.json",
            "/struct.json",
            "/roster.json",
            "/tex/0",
            "/song/0",
            "/audio/0",
            "/model/0",
        ] {
            urls.push(e(tail));
        }
        urls.push(format!("/api/thumb/{id}.png"));
    }
    // last: the music page's GET refreshes the Python store's disc entries, which
    // drops their categories until the server restarts
    urls.push("/api/music".into());
    urls.push("/api/music/job/0000".into());
    urls
}

#[test]
fn routes_match_python() {
    let (Ok(base), Ok(_game)) = (
        std::env::var("MSSB_COMPARE_URL"),
        std::env::var("MSSB_GAME"),
    ) else {
        eprintln!("skipped: set MSSB_COMPARE_URL and MSSB_GAME to compare with the Python server");
        return;
    };
    let index = serde_json::from_slice::<Value>(&py_get(&base, "/api/index").body)
        .expect("the Python index");
    let urls = plan(&index);
    // Routes the port has not built yet (see routes/roster.rs): expected to differ.
    const NOT_PORTED: &[&str] = &["/api/roster"];
    // Differences that come from mssb-core or the build, not the routes. Each
    // names the URL prefix and text the difference must contain.
    const KNOWN: &[(&str, &str)] = &[
        // the index file lives beside the exe in the port (mssb-core index_path_for)
        ("/api/game", "index_path"),
        // the crate version is 0.5.0; the Python package is 0.4
        ("/api/update", "\"0.4\" vs \"0.5.0\""),
        // the decoder names: symphonia here, miniaudio in Python
        ("/api/music", "miniaudio"),
        // the HVQM4 decoder is built in, so there is no helper binary to report missing
        ("/api/entry/", "$.helper: false vs true"),
        // the Python decodes two extra silent samples at the end of this stream
        ("/api/entry/89/audio/0", "lengths 18453420 vs 18453416"),
    ];
    let mut same = 0usize;
    // successful answers by Content-Type, so the report shows what was really compared
    let mut by_type: BTreeMap<String, usize> = BTreeMap::new();
    let mut notes = Vec::new();
    let mut expected = Vec::new();
    let mut known = Vec::new();
    let mut failed = Vec::new();
    for pq in &urls {
        let py = py_get(&base, pq);
        let rs = rust_get(pq);
        match compare(pq, &py, &rs, &mut notes) {
            Ok(()) => {
                same += 1;
                if py.status == 200 {
                    let ctype = py.ctype();
                    let kind = ctype.split(';').next().unwrap_or("").to_string();
                    *by_type.entry(kind).or_insert(0) += 1;
                }
            }
            Err(why) if NOT_PORTED.iter().any(|p| pq.starts_with(p)) => {
                expected.push(format!("{pq}: {why}"))
            }
            Err(why)
                if KNOWN
                    .iter()
                    .any(|(p, text)| pq.starts_with(p) && why.contains(text)) =>
            {
                known.push(format!("{pq}: {why}"))
            }
            Err(why) => failed.push(format!("{pq}: {why}")),
        }
    }
    eprintln!(
        "compared {} URLs: {same} the same, {} known, {} not ported, {} other",
        urls.len(),
        known.len(),
        expected.len(),
        failed.len()
    );
    for n in &notes {
        eprintln!("  note: {n}");
    }
    for x in &expected {
        eprintln!("  expected (not ported): {x}");
    }
    for (kind, n) in &by_type {
        eprintln!("  {n} x {kind} (200, identical)");
    }
    for x in &known {
        eprintln!("  known (core or build): {x}");
    }
    for f in &failed {
        eprintln!("  DIFFERENT: {f}");
    }
    assert!(
        failed.is_empty(),
        "{} routes differ from the Python server",
        failed.len()
    );
}

/// POST routes that fail before they change anything, so they can run against the
/// disc: the bad ids, slot numbers and the read-only ISO's music folder. (The POSTs
/// that would change the game are only checked by unit tests.)
#[test]
fn post_error_paths_match_python() {
    let Ok(base) = std::env::var("MSSB_COMPARE_URL") else {
        return;
    };
    let posts = [
        "/api/entry/9999999/replace",
        "/api/entry/9999999/restore",
        "/api/entry/9999999/tex/0/replace",
        "/api/characters/clone?source=a&target=2",
        "/api/characters/clone?source=1",
        "/api/characters/restore",
        "/api/music/restore?track=x",
        "/api/music/install",
    ];
    let mut failed = Vec::new();
    let mut notes = Vec::new();
    for pq in posts {
        let py = py_send(&base, "POST", pq);
        let rs = rust_send("POST", pq);
        if let Err(why) = compare(pq, &py, &rs, &mut notes) {
            failed.push(format!("{pq}: {why}"));
        }
    }
    eprintln!("compared {} POST error paths", posts.len());
    assert!(failed.is_empty(), "POST error paths differ: {failed:?}");
}
