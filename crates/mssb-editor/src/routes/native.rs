//! Native file dialogs (Python app.py's pywebview Api), asked for by the UI as
//! `POST /api/native/pick_iso`, `pick_folder` and `pick_audio`. They answer
//! `{"path": "..."}` or `{"path": null}` when the dialog was cancelled.

use serde_json::json;
use tauri_plugin_dialog::DialogExt;

use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Params, Req, Resp};

pub fn post_pick(_ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let app = crate::app_handle().ok_or_else(|| ApiError::new(500, "the window is not ready"))?;
    let d = app.dialog().file();
    let picked = match p.str("what") {
        "pick_iso" => d
            .add_filter(
                "GameCube images",
                &["iso", "gcm", "ciso", "rvz", "wbfs", "nfs", "tgc"],
            )
            .add_filter("All files", &["*"])
            .blocking_pick_file(),
        "pick_folder" => d.blocking_pick_folder(),
        "pick_audio" => d
            .add_filter(
                "Audio",
                &["wav", "mp3", "flac", "ogg", "m4a", "aac", "opus", "wma"],
            )
            .add_filter("All files", &["*"])
            .blocking_pick_file(),
        other => return Err(ApiError::not_found(format!("no dialog {other:?}"))),
    };
    let path = picked
        .and_then(|f| f.into_path().ok())
        .map(|p| p.display().to_string());
    Resp::json(&json!({ "path": path }))
}
