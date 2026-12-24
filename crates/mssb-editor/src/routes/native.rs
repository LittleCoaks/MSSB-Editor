//! Native file dialogs (Python app.py's pywebview Api), asked for by the UI as
//! `POST /api/native/pick_iso`, `pick_folder`, `pick_audio`, `pick_emulator` and `save_iso`. They answer
//! `{"path": "..."}` or `{"path": null}` when the dialog was cancelled.
//!
//! Closing the window: the page says whether it has unsaved edits with
//! `POST /api/native/unsaved?on=1|0`. While it does, the window asks the page
//! first, and the page closes the window with `POST /api/native/close`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use mssb_core::config::extract_dir;
use serde_json::json;
use tauri::Manager;
use tauri_plugin_dialog::DialogExt;

use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Params, Req, Resp};

/// Whether the page has edits it has not saved.
static UNSAVED: AtomicBool = AtomicBool::new(false);
/// Set when the page is asked to close, and cleared when it answers.
static ASKED: AtomicBool = AtomicBool::new(false);

/// Whether closing the window has to wait for the page. A page that didn't answer the last
/// time is stuck, and must not keep the window open.
pub fn hold_close() -> bool {
    UNSAVED.load(Ordering::SeqCst) && !ASKED.swap(true, Ordering::SeqCst)
}

/// Where a file called `name` is saved: the user's Downloads folder, or the folder for
/// extracted files when there is no window (the dev server and the tests).
pub fn save_path(name: &str) -> anyhow::Result<PathBuf> {
    let dir = match crate::app_handle() {
        Some(app) => app.path().download_dir()?,
        None => extract_dir(),
    };
    std::fs::create_dir_all(&dir)?;
    Ok(free_path(&dir, name))
}

/// `name` in `dir`, with a number after it when that file is already there.
fn free_path(dir: &Path, name: &str) -> PathBuf {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s, format!(".{e}")),
        None => (name, String::new()),
    };
    let mut p = dir.join(name);
    let mut n = 1;
    while p.exists() {
        p = dir.join(format!("{stem} ({n}){ext}"));
        n += 1;
    }
    p
}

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
        // the dialog asks before it gives the path of a file that is there
        "save_iso" => d
            .add_filter("GameCube ISO", &["iso"])
            .set_file_name("Mario Superstar Baseball (edited).iso")
            .blocking_save_file(),
        "pick_audio" => d
            .add_filter(
                "Audio",
                &["wav", "mp3", "flac", "ogg", "m4a", "aac", "opus", "wma"],
            )
            .add_filter("All files", &["*"])
            .blocking_pick_file(),
        "pick_emulator" => {
            // elsewhere than on Windows and macOS a program has no ending to look for
            let d = match std::env::consts::OS {
                "windows" => d.add_filter("Dolphin or Rio", &["exe"]),
                "macos" => d.add_filter("Dolphin or Rio", &["app"]),
                _ => d,
            };
            d.add_filter("All files", &["*"]).blocking_pick_file()
        }
        other => return Err(ApiError::not_found(format!("no dialog {other:?}"))),
    };
    let path = picked
        .and_then(|f| f.into_path().ok())
        .map(|p| p.display().to_string());
    Resp::json(&json!({ "path": path }))
}

/// `POST /api/native/unsaved?on=1|0`: the page has (or has no) unsaved edits.
pub fn post_unsaved(_ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    UNSAVED.store(req.q("on") == Some("1"), Ordering::SeqCst);
    ASKED.store(false, Ordering::SeqCst);
    Resp::json(&json!({ "ok": true }))
}

/// `POST /api/native/close`: the page is done with its edits, so the window closes.
pub fn post_close(_ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    UNSAVED.store(false, Ordering::SeqCst);
    let app = crate::app_handle().ok_or_else(|| ApiError::new(500, "the window is not ready"))?;
    if let Some(win) = app.get_webview_window("main") {
        win.close()
            .map_err(|e| ApiError::new(500, format!("could not close the window: {e}")))?;
    }
    Resp::json(&json!({ "ok": true }))
}
