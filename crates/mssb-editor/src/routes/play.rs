//! Build and Play (Python routes/play.py).

use std::path::Path;
use std::sync::{Arc, Mutex};

use mssb_core::decomp;
use mssb_core::game::current_game;
use mssb_core::playtest::{build_project, emulator_state, play, set_emulator, LOG_LINES};
use serde_json::{json, Map, Value};

use crate::ctx::{Ctx, Job};
use crate::http::{ApiError, ApiResult, Params, Req, Resp};

/// One build or extraction at a time.
static BUILD: Mutex<Option<Arc<Job>>> = Mutex::new(None);

pub fn get_emulator(_ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    Resp::json(&emulator_state())
}

pub fn post_emulator(_ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let path = match req.q("path") {
        Some(p) if !p.is_empty() => p.to_string(),
        _ => req.body_text(),
    };
    let st = set_emulator(if path.is_empty() { None } else { Some(&path) })
        .map_err(|e| ApiError::bad(format!("{e:#}")))?;
    Resp::json(&st)
}

pub fn post_play(_ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let started = play(&current_game()).map_err(|e| ApiError::bad(format!("{e:#}")))?;
    Resp::json(&started)
}

pub fn post_build(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let mut running = BUILD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(j) = running.as_ref().filter(|j| j.running()) {
        if j.kind != "build" {
            return Err(ApiError::bad("the disc is still being extracted"));
        }
        return Resp::json(&json!({ "job": j.id }));
    }
    let game = current_game();
    if !game.project() {
        return Err(ApiError::bad("only a decomp folder can be built for now"));
    }
    let mut fields = Map::new();
    fields.insert("log".into(), json!([]));
    let job = ctx.jobs.start("build", fields, move |job| {
        let built = build_project(&game, |s| log_line(job, s))?;
        Ok(serde_json::to_value(built)?)
    });
    *running = Some(job.clone());
    Resp::json(&json!({ "job": job.id }))
}

/// Adds a line to a job's log and shows it as the job's note.
fn log_line(job: &Job, s: &str) {
    job.with_field("log", |v| {
        if let Value::Array(a) = v {
            a.push(json!(s));
            if a.len() > LOG_LINES {
                let drop = a.len() - LOG_LINES;
                a.drain(..drop);
            }
        }
    });
    if !s.trim().is_empty() {
        job.set_note(s.trim());
    }
}

/// Extracts a disc image into the open decomp folder.
pub fn post_extract(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let mut running = BUILD.lock().unwrap_or_else(|e| e.into_inner());
    if running.as_ref().is_some_and(|j| j.running()) {
        return Err(ApiError::bad("a build or an extraction is still running"));
    }
    let game = current_game();
    let root = match game.project_root() {
        Some(r) if game.takes_disc() => r.to_path_buf(),
        _ => return Err(ApiError::bad("open a copy of mssb-dtk first")),
    };
    let release = game.release;
    let disc = req.body_text().trim().trim_matches('"').to_string();
    if disc.is_empty() {
        return Err(ApiError::bad("choose your disc image"));
    }
    let ctx_ptr = crate::app_ctx();
    let mut fields = Map::new();
    fields.insert("log".into(), json!([]));
    let job = ctx.jobs.start("extract", fields, move |job| {
        decomp::extract(&root, release, Path::new(&disc), &mut |s| log_line(job, s))?;
        ctx_ptr.load_store();
        Ok(json!({}))
    });
    *running = Some(job.clone());
    Resp::json(&json!({ "job": job.id }))
}
