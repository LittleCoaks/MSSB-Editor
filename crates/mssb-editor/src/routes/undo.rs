//! Undo and Redo (see [`crate::undo`]).

use serde_json::json;

use super::edit::no_game;
use super::{arg, open};
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Params, Req, Resp};
use crate::undo::{self, Way, What};

pub fn get_state(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    Resp::json(&undo::state(ctx, open(ctx, &r)?))
}

fn go(ctx: &Ctx, way: Way) -> ApiResult {
    let mut w = ctx.write();
    if w.is_none() {
        return Err(no_game(ctx));
    }
    let done = undo::go(ctx, &mut w, way).map_err(|e| ApiError::bad(format!("{e:#}")))?;
    Resp::json(&json!({ "done": done }))
}

pub fn post_undo(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    go(ctx, Way::Undo)
}

pub fn post_redo(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    go(ctx, Way::Redo)
}

/// The edits from here to `end` are undone together.
pub fn post_join(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    let what = What::new(arg(req, "what").unwrap_or("Change"), "");
    undo::join(ctx, open(ctx, &r)?, what);
    Resp::json(&json!({ "ok": true }))
}

pub fn post_end(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    undo::end_join(ctx, open(ctx, &r)?);
    Resp::json(&json!({ "ok": true }))
}
