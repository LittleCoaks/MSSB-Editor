//! The files a decomp folder adds to the game.

use mssb_core::added::{self, Source};
use mssb_core::decomp;
use mssb_core::store::Store;
use serde::Deserialize;
use serde_json::json;

use super::edit::{id_of, no_game, payload};
use super::open;
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Field, Params, Req, Resp};

fn bad(e: anyhow::Error) -> ApiError {
    ApiError::bad(format!("{e:#}"))
}

/// Whether files can be added to the open game, and what is wrong in added/.
pub fn get_added(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    Resp::json(&json!({
        "can": st.takes_added(),
        "problems": st.added_problems,
    }))
}

/// How C code uses an added file, and where it already does.
pub fn get_one(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let id = id_of(st, p.str("id"))?;
    let a = st
        .added
        .get(&id)
        .ok_or_else(|| ApiError::not_found("this is not an added file"))?;
    let root = st.game.project_root().ok_or_else(|| no_game(ctx))?;
    let copy = match &a.source {
        Source::Copy(path) => Some(path),
        Source::File { .. } => None,
    };
    let c_name = a.macro_name();
    Resp::json(&json!({
        "name": a.name,
        "c_name": c_name,
        "header": added::HEADER,
        "copy": copy,
        "copy_id": copy.and_then(|c| st.game_file(c)).map(|e| e.id),
        "files": added::files_of(root, &a.name).map_err(bad)?,
        "used_in": added::used_in(root, &c_name),
        // how many places the last build put it in; null when it isn't in one
        "built": decomp::added_uses(root, st.game.release).get(&a.name),
    }))
}

/// Runs a change to added/ and answers with the id of the file it leaves.
fn change(ctx: &Ctx, f: impl FnOnce(&mut Store) -> anyhow::Result<Option<u64>>) -> ApiResult {
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    let id = f(st);
    ctx.invalidate();
    Resp::json(&json!({ "ok": true, "id": id.map_err(bad)? }))
}

pub fn post_added(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let form = req.form()?;
    let data = payload(&form)?;
    let name = form.get("name").and_then(Field::text).unwrap_or("").trim();
    change(ctx, |st| st.add_file(name, &data).map(Some))
}

#[derive(Deserialize)]
struct Named {
    name: String,
    #[serde(default)]
    of: u64,
}

fn named(req: &Req) -> Result<Named, ApiError> {
    let mut n: Named = serde_json::from_slice(&req.body)
        .map_err(|e| ApiError::bad(format!("the name could not be read: {e}")))?;
    n.name = n.name.trim().to_string();
    Ok(n)
}

pub fn post_copy(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let n = named(req)?;
    change(ctx, |st| st.add_copy(&n.name, n.of).map(Some))
}

/// The number in the address. An added file's id is always one.
fn number(p: &Params) -> Result<u64, ApiError> {
    p.str("id")
        .parse()
        .map_err(|_| ApiError::not_found("this is not an added file"))
}

pub fn post_rename(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let (n, id) = (named(req)?, number(p)?);
    change(ctx, |st| st.rename_added(id, &n.name).map(Some))
}

pub fn post_remove(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let id = number(p)?;
    change(ctx, |st| st.remove_added(id).map(|()| None))
}
