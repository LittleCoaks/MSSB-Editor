//! The 32 characters: models, variants, equipment, animations, sounds, files
//! (Python server/routes/roster.py).

use mssb_core::config::extract_dir;
use mssb_core::presets::{self, Change};
use mssb_core::roster::{self, NoCharacter};
use serde::Deserialize;
use serde_json::json;

use super::edit::{id_of, no_game, replace_all};
use super::sounds::{is_demo, name_effects};
use super::{arg, entry, open};
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Params, Req, Resp};

/// The body of a stat edit: a list of changes to the stat table.
#[derive(Deserialize)]
struct StatsBody {
    changes: Vec<Change>,
}

/// The `what` list when the request gives none.
const DEFAULT_WHAT: &str = "models,textures,sounds";

/// A character that doesn't exist is a 404.
fn key_error(e: anyhow::Error) -> ApiError {
    match e.downcast_ref::<NoCharacter>() {
        Some(n) => ApiError::not_found(n.to_string()),
        None => ApiError::from(e),
    }
}

/// Python `int(cid)` for a `\d+` path part. A number too big for `usize` is
/// still a KeyError in Python, so it gets the same 404 with the digits.
fn character_id(cid: &str) -> Result<usize, ApiError> {
    cid.parse::<usize>().map_err(|_| {
        let digits = cid.trim_start_matches('0');
        let digits = if digits.is_empty() { "0" } else { digits };
        ApiError::not_found(format!("no character {digits}"))
    })
}

pub fn get_roster(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    Resp::json(&json!({ "characters": roster::summary(st)? }))
}

pub fn get_character(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let cid = character_id(p.str("cid"))?;
    let mut d = json!(roster::detail(st, cid).map_err(key_error)?);
    if let Some(sfx) = d.pointer_mut("/sounds/sfx") {
        name_effects(sfx, is_demo(st));
    }
    Resp::json(&d)
}

/// Edits stat rows of the character stat table in an entry, then writes it back.
pub fn post_stats(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let body: StatsBody = serde_json::from_slice(&req.body)
        .map_err(|e| ApiError::bad(format!("bad JSON body: {e}")))?;
    {
        let r = ctx.read();
        entry(open(ctx, &r)?, p.str("id"))?;
    }
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    let id = id_of(st, p.str("id"))?;
    let current = st.data(st.get(&id.to_string())?)?;
    // a file that is not the stat table fails here, before anything is written
    let data = presets::apply(&current, &body.changes)?;
    replace_all(ctx, st, id, &data, "Change stats in")?;
    Resp::json(&json!({ "ok": true }))
}

pub fn get_export(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let cid = character_id(p.str("cid"))?;
    let what: Vec<&str> = arg(req, "what")
        .unwrap_or(DEFAULT_WHAT)
        .split(',')
        .filter(|w| !w.is_empty())
        .collect();
    let dest = extract_dir().join("characters");
    let paths = roster::export(st, cid, &dest, &what).map_err(key_error)?;
    Resp::json(&json!({
        "written": paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "dest": dest.display().to_string(),
    }))
}
