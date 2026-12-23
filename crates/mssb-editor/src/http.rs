//! Requests and responses for the `mssb` URI scheme: the parts of Python's
//! server/__init__.py the routes use (query strings, multipart forms, JSON and
//! byte responses, byte ranges for `<audio>`).

use std::collections::HashMap;

use serde::Serialize;
use tauri::http::{Request, Response, StatusCode};

/// What a route gets: the method, path, query, headers and body.
pub struct Req {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl Req {
    pub fn from_http(r: &Request<Vec<u8>>) -> Req {
        let uri = r.uri();
        let query = uri.query().map(parse_query).unwrap_or_default();
        let headers = r
            .headers()
            .iter()
            .filter_map(|(k, v)| {
                Some((
                    k.as_str().to_ascii_lowercase(),
                    v.to_str().ok()?.to_string(),
                ))
            })
            .collect();
        Req {
            method: r.method().as_str().to_string(),
            path: percent_decode(uri.path()),
            query,
            headers,
            body: r.body().clone(),
        }
    }

    /// A query value.
    pub fn q(&self, key: &str) -> Option<&str> {
        self.query.get(key).map(String::as_str)
    }

    /// A query value that must be present and parse.
    pub fn q_parse<T: std::str::FromStr>(&self, key: &str) -> Result<Option<T>, ApiError> {
        match self.q(key) {
            None | Some("") => Ok(None),
            Some(v) => v
                .parse()
                .map(Some)
                .map_err(|_| ApiError::bad(format!("{key}={v:?} is not valid"))),
        }
    }

    /// Python `flag`: present and not "", "0" or "false".
    pub fn flag(&self, key: &str) -> bool {
        !matches!(self.q(key).unwrap_or(""), "" | "0" | "false")
    }

    /// The body as text (some POSTs send a path in the body).
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).trim().to_string()
    }

    /// Multipart form fields: files as `Field::File`, others as `Field::Text`.
    pub fn form(&self) -> Result<HashMap<String, Field>, ApiError> {
        let ctype = self
            .headers
            .get("content-type")
            .cloned()
            .unwrap_or_default();
        let boundary = ctype
            .split(';')
            .map(str::trim)
            .find_map(|p| p.strip_prefix("boundary="))
            .map(|b| b.trim_matches('"').to_string())
            .ok_or_else(|| ApiError::bad("expected a multipart form"))?;
        parse_multipart(&self.body, &boundary).ok_or_else(|| ApiError::bad("malformed form"))
    }
}

/// One multipart field.
pub enum Field {
    Text(String),
    File { name: String, data: Vec<u8> },
}

impl Field {
    pub fn text(&self) -> Option<&str> {
        match self {
            Field::Text(s) => Some(s),
            Field::File { .. } => None,
        }
    }
}

/// An error answered as `{"error": message}` with a status.
#[derive(Debug)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
}

impl ApiError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        ApiError {
            status,
            message: message.into(),
        }
    }
    pub fn bad(message: impl Into<String>) -> Self {
        Self::new(400, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, message)
    }
}

/// Messages of the errors Python raises as KeyError (the server answers those
/// 404). mssb-core's errors are untyped, so they are matched by the text the
/// port gives them (store.py's KeyError sites).
const MISSING: &[&str] = &[
    "is not in the game",
    "isn't readable here",
    "has no audio stream",
    "to pair with",
    "is not a GeoPalette",
    "has no song",
    "is not a MusyX group",
    "no entry \"",
    "no stadium ",
    "no songs to render",
    "has no sample ",
    "has no texture ",
    "has no string ",
];

/// Whether a core error's text is one of the missing-part errors above.
pub fn is_missing(msg: &str) -> bool {
    MISSING.iter().any(|m| msg.contains(m))
}

impl From<anyhow::Error> for ApiError {
    /// User errors (editing refusals, missing files, no game) are 400 as in
    /// Python; a missing part is 404; anything else is 500.
    fn from(e: anyhow::Error) -> Self {
        let msg = format!("{e:#}");
        if mssb_core::edit::is_edit_error(&e) || e.downcast_ref::<crate::ctx::NoGame>().is_some() {
            return ApiError::bad(msg);
        }
        if let Some(io) = e.downcast_ref::<std::io::Error>() {
            if io.kind() == std::io::ErrorKind::NotFound {
                return ApiError::bad(msg);
            }
        }
        if is_missing(&msg) {
            return ApiError::not_found(msg);
        }
        ApiError::new(500, msg)
    }
}

impl From<std::io::Error> for ApiError {
    /// A file the route reads or writes: a missing one is a 400, as in Python.
    fn from(e: std::io::Error) -> Self {
        ApiError::from(anyhow::Error::from(e))
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(e: serde_json::Error) -> Self {
        ApiError::new(500, e.to_string())
    }
}

pub type ApiResult = Result<Resp, ApiError>;

/// A response before it becomes an HTTP one.
pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Bytes that honour a Range header (audio and video).
    pub ranged: bool,
}

impl Resp {
    pub fn json<T: Serialize + ?Sized>(v: &T) -> ApiResult {
        let body = serde_json::to_vec(v).map_err(|e| ApiError::new(500, e.to_string()))?;
        Ok(Resp {
            status: 200,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body,
            ranged: false,
        })
    }

    /// Python `req.bytes`: `filename` names it, as an attachment unless `inline`.
    pub fn bytes(body: Vec<u8>, ctype: &str, filename: Option<&str>, inline: bool) -> Resp {
        let mut headers = vec![
            ("Content-Type".into(), ctype.to_string()),
            ("Cache-Control".into(), "no-cache".into()),
        ];
        if let Some(f) = filename {
            let how = if inline { "inline" } else { "attachment" };
            headers.push((
                "Content-Disposition".into(),
                format!("{how}; filename=\"{f}\""),
            ));
        }
        Resp {
            status: 200,
            headers,
            body,
            ranged: false,
        }
    }

    /// Python `req.stream`: like `bytes`, but answers byte ranges.
    pub fn stream(body: Vec<u8>, ctype: &str, filename: Option<&str>, inline: bool) -> Resp {
        let mut r = Resp::bytes(body, ctype, filename, inline);
        r.ranged = true;
        r
    }

    pub fn cache(mut self, value: &str) -> Resp {
        for h in self.headers.iter_mut() {
            if h.0 == "Cache-Control" {
                h.1 = value.to_string();
            }
        }
        self
    }

    pub fn error(e: &ApiError) -> Resp {
        let body =
            serde_json::to_vec(&serde_json::json!({ "error": e.message })).unwrap_or_default();
        Resp {
            status: e.status,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body,
            ranged: false,
        }
    }

    /// The HTTP response, cut to the request's byte range when there is one.
    pub fn into_http(self, range: Option<&str>) -> Response<Vec<u8>> {
        let mut b = Response::builder();
        let total = self.body.len();
        let mut status = self.status;
        let mut body = self.body;
        for (k, v) in &self.headers {
            b = b.header(k.as_str(), v.as_str());
        }
        if self.ranged {
            b = b.header("Accept-Ranges", "bytes");
            if let Some((start, end)) = range.and_then(|r| parse_range(r, total)) {
                status = 206;
                b = b.header("Content-Range", format!("bytes {start}-{end}/{total}"));
                body = body[start..=end].to_vec();
            } else if range.is_some() && total == 0 {
                status = 206;
            }
        }
        b.status(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
            .header("Access-Control-Allow-Origin", "*")
            .body(body)
            .unwrap_or_default()
    }
}

/// A single `bytes=a-b` range (Python send_stream's rules), clamped to the body.
fn parse_range(r: &str, total: usize) -> Option<(usize, usize)> {
    let spec = r.strip_prefix("bytes=")?;
    if total == 0 {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    let start = if a.is_empty() {
        total.saturating_sub(b.parse::<usize>().ok()?)
    } else {
        a.parse().ok()?
    };
    let end = if !a.is_empty() && !b.is_empty() {
        b.parse::<usize>().ok()?.min(total - 1)
    } else {
        total - 1
    };
    (start <= end).then_some((start, end))
}

fn parse_query(q: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for pair in q.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let k = percent_decode(&k.replace('+', " "));
        // parse_qs keeps the first value of a repeated key
        out.entry(k)
            .or_insert_with(|| percent_decode(&v.replace('+', " ")));
    }
    out
}

/// %XX decoding; invalid escapes are kept as written.
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from > hay.len() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

fn parse_multipart(body: &[u8], boundary: &str) -> Option<HashMap<String, Field>> {
    let delim = format!("--{boundary}").into_bytes();
    let mut out = HashMap::new();
    let mut pos = find(body, &delim, 0)? + delim.len();
    loop {
        if body.get(pos..pos + 2) == Some(b"--") {
            break;
        }
        // skip the CRLF after the boundary
        if body.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        }
        let head_end = find(body, b"\r\n\r\n", pos)?;
        let head = String::from_utf8_lossy(&body[pos..head_end]).into_owned();
        let data_start = head_end + 4;
        let next = find(body, &delim, data_start)?;
        let mut data_end = next;
        if data_end >= data_start + 2 && &body[data_end - 2..data_end] == b"\r\n" {
            data_end -= 2;
        }
        let data = body[data_start..data_end].to_vec();
        let mut name = None;
        let mut filename = None;
        for line in head.lines() {
            if line
                .to_ascii_lowercase()
                .starts_with("content-disposition:")
            {
                for part in line.split(';').map(str::trim) {
                    if let Some(v) = part.strip_prefix("name=") {
                        name = Some(v.trim_matches('"').to_string());
                    } else if let Some(v) = part.strip_prefix("filename=") {
                        filename = Some(v.trim_matches('"').to_string());
                    }
                }
            }
        }
        if let Some(n) = name {
            let f = match filename {
                Some(f) if !f.is_empty() => Field::File { name: f, data },
                _ => Field::Text(String::from_utf8_lossy(&data).into_owned()),
            };
            out.insert(n, f);
        }
        pos = next + delim.len();
    }
    Some(out)
}

/// Captured `{name}` values of a matched route.
pub struct Params(pub HashMap<String, String>);

impl Params {
    pub fn str(&self, k: &str) -> &str {
        self.0.get(k).map(String::as_str).unwrap_or("")
    }
    pub fn num<T: std::str::FromStr>(&self, k: &str) -> Result<T, ApiError> {
        self.str(k)
            .parse()
            .map_err(|_| ApiError::not_found(format!("bad {k} {:?}", self.str(k))))
    }
}

/// Matches `path` against a pattern like `/api/entry/{id}/tex/{n}.png`. Each
/// `{name}` takes the rest of its segment between the literal text around it.
pub fn matches(pattern: &str, path: &str) -> Option<Params> {
    let ps: Vec<&str> = pattern.split('/').collect();
    let xs: Vec<&str> = path.split('/').collect();
    if ps.len() != xs.len() {
        return None;
    }
    let mut out = HashMap::new();
    for (p, x) in ps.iter().zip(xs.iter()) {
        match (p.find('{'), p.find('}')) {
            (Some(a), Some(b)) if a < b => {
                let (prefix, name, suffix) = (&p[..a], &p[a + 1..b], &p[b + 1..]);
                let v = x.strip_prefix(prefix)?.strip_suffix(suffix)?;
                if v.is_empty() {
                    return None;
                }
                out.insert(name.to_string(), v.to_string());
            }
            _ if p == x => {}
            _ => return None,
        }
    }
    Some(Params(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_capture_parts_of_segments() {
        let p = matches("/api/entry/{id}/tex/{n}.png", "/api/entry/12/tex/3.png").unwrap();
        assert_eq!(p.str("id"), "12");
        assert_eq!(p.str("n"), "3");
        assert!(matches("/api/entry/{id}/tex/{n}.png", "/api/entry/12/tex/3.jpg").is_none());
        assert!(matches("/api/game", "/api/game/index").is_none());
    }

    #[test]
    fn ranges_follow_python() {
        assert_eq!(parse_range("bytes=0-", 10), Some((0, 9)));
        assert_eq!(parse_range("bytes=2-4", 10), Some((2, 4)));
        assert_eq!(parse_range("bytes=-3", 10), Some((7, 9)));
        assert_eq!(parse_range("bytes=5-99", 10), Some((5, 9)));
    }

    #[test]
    fn queries_and_escapes() {
        let q = parse_query("path=C%3A%5Cgames%5Cmssb.iso&a=1&a=2&x=a+b");
        assert_eq!(q["path"], "C:\\games\\mssb.iso");
        assert_eq!(q["a"], "1");
        assert_eq!(q["x"], "a b");
    }

    #[test]
    fn multipart_fields() {
        let body = b"--XX\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n\x89PNG\r\n--XX\r\nContent-Disposition: form-data; name=\"track\"\r\n\r\nslot1\r\n--XX--\r\n";
        let f = parse_multipart(body, "XX").unwrap();
        match &f["file"] {
            Field::File { name, data } => {
                assert_eq!(name, "a.png");
                assert_eq!(data, b"\x89PNG");
            }
            _ => panic!("file"),
        }
        assert_eq!(f["track"].text(), Some("slot1"));
    }
}
