//! The `/api/...` routes the UI calls, served through the `mssb` URI scheme.

use tauri::http::{Request, Response, StatusCode};

/// Answer one request from the UI.
pub fn handle(request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let path = request.uri().path();
    Response::builder()
        .status(StatusCode::NOT_IMPLEMENTED)
        .header("Content-Type", "application/json")
        .header("Access-Control-Allow-Origin", "*")
        .body(format!("{{\"error\": \"not ported yet: {path}\"}}").into_bytes())
        .unwrap_or_default()
}
