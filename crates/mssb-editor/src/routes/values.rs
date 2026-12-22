//! The game's tables of values, and what in its code uses each file.

use std::collections::BTreeMap;

use mssb_core::srcindex;
use mssb_core::store::Store;
use mssb_core::values::{uses, Change, Values};
use serde::Deserialize;
use serde_json::json;

use super::edit::no_game;
use super::{arg, entry, open};
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Params, Req, Resp};

fn key(req: &Req) -> String {
    arg(req, "key").unwrap_or_default().to_string()
}

/// One table as it is now, read afresh.
fn show(st: &Store, key: &str) -> ApiResult {
    let v = Values::open(&st.game, &st.layout)?;
    Resp::json(&serde_json::to_value(v.table(key)?)?)
}

pub fn get_tables(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let v = Values::open(&st.game, &st.layout)?;
    Resp::json(&serde_json::to_value(v.list())?)
}

pub fn get_table(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    show(st, &key(req))
}

#[derive(Deserialize)]
struct Save {
    changes: BTreeMap<usize, Change>,
}

pub fn post_table(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let body: Save = serde_json::from_slice(&req.body)
        .map_err(|e| ApiError::bad(format!("the changes could not be read: {e}")))?;
    // the write side: a change patches files other routes read
    let w = ctx.write();
    let st = w.as_ref().ok_or_else(|| no_game(ctx))?;
    Values::open(&st.game, &st.layout)?.save(&key(req), &body.changes)?;
    show(st, &key(req))
}

pub fn post_restore(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let w = ctx.write();
    let st = w.as_ref().ok_or_else(|| no_game(ctx))?;
    Values::open(&st.game, &st.layout)?.restore(&key(req))?;
    show(st, &key(req))
}

pub fn get_uses(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    // the index describes the American release's code, so only its addresses mean anything
    let us = st.version.as_ref().is_some_and(|v| v.key == "GYQE01");
    let ix = srcindex::load("GYQE01")?;
    let found = if us { uses(&ix, &e.refs) } else { Vec::new() };
    Resp::json(&json!({ "commit": ix.commit, "uses": found }))
}
