//! Starting a code mod: a new copy of the decomp to change.

use std::path::Path;
use std::sync::Mutex;

use mssb_core::newmod;
use serde::Deserialize;
use serde_json::{json, Map};

use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Params, Req, Resp};

pub fn get_tools(_ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    Resp::json(&serde_json::to_value(newmod::tools())?)
}

#[derive(Deserialize)]
struct Start {
    folder: String,
    /// The address of the person's fork, or empty.
    #[serde(default)]
    fork: String,
    /// The disc image it will be extracted from, or empty. Only checked here.
    #[serde(default)]
    disc: String,
}

static ONE: Mutex<()> = Mutex::new(());

/// Copies mssb-dtk into a new folder on a job. The page then opens it like any other.
pub fn post_start(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let bad = |e: anyhow::Error| ApiError::bad(format!("{e:#}"));
    let s: Start = serde_json::from_slice(&req.body)
        .map_err(|e| ApiError::bad(format!("the request could not be read: {e}")))?;
    let folder = newmod::place(&s.folder).map_err(bad)?;
    let disc = s.disc.trim().trim_matches('"');
    // a wrong disc is better known before the download
    let release = match disc {
        "" => None,
        d => Some(newmod::release_of(Path::new(d)).map_err(bad)?.key),
    };
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if ctx.jobs.find("newmod").is_some_and(|j| j.running()) {
        return Err(ApiError::bad("another mod is still being started"));
    }
    let job = ctx.jobs.start("newmod", Map::new(), move |job| {
        let mut note = |s: &str| {
            if !s.trim().is_empty() {
                job.set_note(s.trim());
            }
        };
        let mut progress = |done, total| job.set_progress(done, total);
        newmod::create(&folder, &s.fork, &mut note, &mut progress)?;
        Ok(json!({ "folder": folder.display().to_string(), "release": release }))
    });
    Resp::json(&json!({ "job": job.id }))
}
