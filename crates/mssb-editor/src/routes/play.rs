//! Build and Play (Python routes/play.py).

use std::sync::{Arc, Mutex};

use mssb_core::game::current_game;
use mssb_core::playtest::{build_project, emulator_state, play, set_emulator, LOG_LINES};
use serde_json::{json, Map, Value};

use crate::ctx::{Ctx, Job};
use crate::http::{ApiError, ApiResult, Params, Req, Resp};

/// One build at a time.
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
        return Resp::json(&json!({ "job": j.id }));
    }
    let game = current_game();
    if !game.project() {
        return Err(ApiError::bad(
            "only an mssb-mods checkout can be built for now",
        ));
    }
    let mut fields = Map::new();
    fields.insert("log".into(), json!([]));
    let job = ctx.jobs.start("build", fields, move |job| {
        let line = |s: &str| {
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
        };
        let built = build_project(&game, line)?;
        Ok(serde_json::to_value(built)?)
    });
    *running = Some(job.clone());
    Resp::json(&json!({ "job": job.id }))
}
