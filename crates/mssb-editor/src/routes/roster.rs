//! The 32 characters: models, variants, equipment, animations, sounds, files
//! (Python server/routes/roster.py).

use mssb_core::config::extract_dir;
use mssb_core::roster::{self, NoCharacter};
use serde_json::json;

use super::{arg, open};
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Params, Req, Resp};

/// The `what` list when the request gives none.
const DEFAULT_WHAT: &str = "models,textures,sounds";

/// Python's KeyError message: `str(KeyError(...))` is the message in quotes.
fn key_error(e: anyhow::Error) -> ApiError {
    match e.downcast_ref::<NoCharacter>() {
        Some(n) => ApiError::not_found(format!("'{n}'")),
        None => ApiError::from(e),
    }
}

/// Python `int(cid)` for a `\d+` path part. A number too big for `usize` is
/// still a KeyError in Python, so it gets the same 404 with the digits.
fn character_id(cid: &str) -> Result<usize, ApiError> {
    cid.parse::<usize>().map_err(|_| {
        let digits = cid.trim_start_matches('0');
        let digits = if digits.is_empty() { "0" } else { digits };
        ApiError::not_found(format!("'no character {digits}'"))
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
    let d = roster::detail(st, cid).map_err(key_error)?;
    Resp::json(&d)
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
