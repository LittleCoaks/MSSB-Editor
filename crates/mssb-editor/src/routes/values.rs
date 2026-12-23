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
use crate::undo::{self, Part, What};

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

/// Runs a change of one table and remembers it for Undo.
fn change(
    ctx: &Ctx,
    st: &Store,
    key: &str,
    what: &str,
    f: impl FnOnce(&Values) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let v = Values::open(&st.game, &st.layout)?;
    // in a decomp folder the table is in a source file
    let part = match v.source_of(key)? {
        Some(file) => Part::File(file),
        None => Part::Table(key.to_string()),
    };
    let what = What::new(what, v.title(key)?);
    let before = undo::look(st, vec![part]);
    f(&v)?;
    undo::done(ctx, st, what, before);
    Ok(())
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
    let k = key(req);
    change(ctx, st, &k, "Change values in", |v| {
        v.save(&k, &body.changes)
    })?;
    show(st, &key(req))
}

pub fn post_restore(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let w = ctx.write();
    let st = w.as_ref().ok_or_else(|| no_game(ctx))?;
    let k = key(req);
    change(ctx, st, &k, "Restore", |v| v.restore(&k))?;
    show(st, &key(req))
}

pub fn get_uses(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    // each release has an index of its own; one without gets an empty one
    let key = st.version.as_ref().map_or("", |v| v.key.as_str());
    let ix = srcindex::load(key)?;
    let found = uses(&ix, &e.refs);
    Resp::json(&json!({ "commit": ix.commit, "uses": found }))
}
