//! Game selection, extraction, the file browser and jobs (Python routes/game.py).

use std::path::Path;

use mssb_core::decomp;
use mssb_core::game::{current_game, default_dump_dir, dump_iso, list_dir, set_game, set_release};
use serde_json::{json, Map, Value};

use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Params, Req, Resp};

/// What the UI shows about the selected game.
pub fn game_state(ctx: &Ctx) -> Value {
    let g = current_game();
    let r = ctx.read();
    let st = r.as_ref();
    let files_ok = g
        .files_dir
        .as_ref()
        .is_some_and(|d| d.join("ZZZZ.dat").exists() && d.join("aaaa.dat").exists())
        && g.dol_path().is_some();
    let edit_ready = (g.project() && g.ok()) || files_ok;
    let err = ctx.store_error();
    let mut out = match g.describe() {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    out.insert("entries".into(), json!(st.map_or(0, |s| s.entries.len())));
    out.insert("edit_ready".into(), json!(edit_ready));
    out.insert("takes_disc".into(), json!(g.takes_disc()));
    if let Some(root) = g.project_root() {
        let one = |r: &&decomp::Release| json!({ "key": r.key, "word": r.word, "extracted": decomp::extracted(root, r) });
        let all: Vec<Value> = decomp::releases(root).iter().map(one).collect();
        out.insert("release".into(), json!(g.release.key));
        out.insert("releases".into(), json!(all));
    }
    out.insert(
        "error".into(),
        if err.is_empty() {
            Value::Null
        } else {
            json!(err)
        },
    );
    out.insert(
        "default_dump".into(),
        match (&g.iso, default_dump_dir(&g)) {
            (Some(_), Some(d)) => json!(d.display().to_string()),
            _ => Value::Null,
        },
    );
    out.insert("indexed".into(), json!(st.is_some_and(|s| s.indexed())));
    out.insert(
        "index_stale".into(),
        json!(st.is_some_and(|s| s.index_stale())),
    );
    out.insert(
        "index_built".into(),
        st.and_then(|s| s.meta.get("built").cloned())
            .unwrap_or(Value::Null),
    );
    out.insert(
        "index_path".into(),
        st.map_or(Value::Null, |s| json!(s.index_path.display().to_string())),
    );
    Value::Object(out)
}

pub fn get_game(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    Resp::json(&game_state(ctx))
}

pub fn post_game(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let path = match req.q("path") {
        Some(p) if !p.is_empty() => p.to_string(),
        _ => req.body_text(),
    };
    set_game(Path::new(&path), None).map_err(|e| ApiError::bad(format!("{e:#}")))?;
    ctx.load_store();
    Resp::json(&game_state(ctx))
}

/// Opens the decomp folder as another of its releases.
pub fn post_release(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    set_release(req.q("key").unwrap_or_default()).map_err(|e| ApiError::bad(format!("{e:#}")))?;
    ctx.load_store();
    Resp::json(&game_state(ctx))
}

/// Scans this build's executables and works out what is in its ZZZZ.dat.
pub fn post_index(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    if ctx.read().is_none() {
        return Err(anyhow::Error::new(ctx.no_game()).into());
    }
    let ctx_ptr = crate::app_ctx();
    let job = ctx.jobs.start("index", Map::new(), move |job| {
        let mut w = ctx_ptr.write();
        let st = w
            .as_mut()
            .ok_or_else(|| anyhow::Error::new(ctx_ptr.no_game()))?;
        st.rebuild_index(true, true, true, &mut |line: &str| job.set_note(line))?;
        let path = w
            .as_ref()
            .map(|s| s.index_path.display().to_string())
            .unwrap_or_default();
        ctx_ptr.load_into(&mut w);
        let entries = w.as_ref().map_or(0, |s| s.entries.len());
        Ok(json!({ "entries": entries, "path": path }))
    });
    Resp::json(&json!({ "job": job.id }))
}

pub fn post_dump(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let g = current_game();
    if g.iso.is_none() {
        return Err(ApiError::bad("the current game is not an ISO"));
    }
    let dest = match req.q("dest") {
        Some(d) if !d.is_empty() => d.to_string(),
        _ => default_dump_dir(&g)
            .map(|d| d.display().to_string())
            .ok_or_else(|| ApiError::bad("no folder to extract to"))?,
    };
    let only = req.q("only").filter(|s| !s.is_empty()).map(str::to_string);
    let ctx_ptr = crate::app_ctx();
    let mut fields = Map::new();
    fields.insert("dest".into(), json!(dest));
    let d = dest.clone();
    let job = ctx.jobs.start("dump", fields, move |job| {
        let mut progress = |done: u64, total: u64| job.set_progress(done, total);
        dump_iso(
            Some(Path::new(&d)),
            only.as_deref(),
            &mut |_line: &str| {},
            Some(&mut progress),
            Some(&g),
        )?;
        ctx_ptr.load_store();
        Ok(json!({ "dest": d }))
    });
    Resp::json(&json!({ "job": job.id }))
}

pub fn get_fs(_ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let l = list_dir(req.q("path")).map_err(|e| ApiError::bad(format!("{e:#}")))?;
    let files: Vec<Value> = l
        .files
        .iter()
        .map(|(name, size)| json!({ "name": name, "size": size }))
        .collect();
    Resp::json(&json!({
        "path": l.path,
        "parent": if l.parent.is_empty() { Value::Null } else { json!(l.parent) },
        "dirs": l.dirs,
        "files": files,
        "layout": l.layout,
    }))
}

pub fn get_job(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let job = ctx
        .jobs
        .get(p.str("id"))
        .ok_or_else(|| ApiError::not_found("no such job"))?;
    Resp::json(&job.to_json())
}

/// Asks a job to stop. The job's state says when it has.
pub fn post_cancel_job(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let job = ctx
        .jobs
        .get(p.str("id"))
        .ok_or_else(|| ApiError::not_found("no such job"))?;
    job.stop();
    Resp::json(&json!({ "ok": true }))
}
