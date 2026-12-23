//! Build and Play (Python routes/play.py).

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use mssb_core::decomp;
use mssb_core::game::current_game;
use mssb_core::playtest::{
    build_project, emulator_state, play, play_target, set_emulator, LOG_LINES,
};
use serde_json::{json, Map, Value};

use crate::ctx::{Ctx, Job};
use crate::http::{ApiError, ApiResult, Params, Req, Resp};
use crate::routes::open;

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

pub fn post_play(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let game = current_game();
    let mut stale = false;
    if game.project() {
        // a decomp folder plays the ISO it built: none means build first
        let iso = play_target(&game).map_err(|_| ApiError::bad("Build the game first."))?;
        stale = iso_is_stale(ctx, &iso);
    }
    let started = play(&game).map_err(|e| ApiError::bad(format!("{e:#}")))?;
    Resp::json(&json!({
        "pid": started.pid,
        "emulator": started.emulator.display().to_string(),
        "target": started.target.display().to_string(),
        "stale": stale,
    }))
}

/// True when the built ISO is older than the newest change to the decomp folder: an asset
/// that differs from the original, or a file in src/, include/ or mod.toml.
fn iso_is_stale(ctx: &Ctx, iso: &Path) -> bool {
    let Some(built) = mtime(iso) else {
        return false;
    };
    let r = ctx.read();
    let Ok(st) = open(ctx, &r) else {
        return false;
    };
    let Some(project) = st.project.as_ref() else {
        return false;
    };
    let mut newest: Option<SystemTime> = None;
    let mut keep = |t: Option<SystemTime>| {
        if let Some(t) = t {
            newest = Some(newest.map_or(t, |n| n.max(t)));
        }
    };
    for id in st.modified_ids().unwrap_or_default() {
        if let Some(path) = project.paths.get(&id) {
            keep(mtime(&project.assets.join(path)));
        }
    }
    for dir in ["src", "include"] {
        newest_in(&project.root.join(dir), &mut keep);
    }
    keep(mtime(&project.root.join("mod.toml")));
    newest.is_some_and(|t| t > built)
}

fn mtime(p: &Path) -> Option<SystemTime> {
    fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// The newest file under `dir`, looking inside its folders too.
fn newest_in(dir: &Path, keep: &mut impl FnMut(Option<SystemTime>)) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            newest_in(&p, keep);
        } else {
            keep(mtime(&p));
        }
    }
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
