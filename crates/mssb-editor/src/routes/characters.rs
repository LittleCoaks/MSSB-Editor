//! Character slots: cloning one character onto another slot and undoing it
//! (Python routes/characters.py).

use mssb_core::chars::SLOT_NAMES;
use mssb_core::clone::{slot_table, Cloner};
use mssb_core::edit::Editor;
use serde_json::{json, Value};

use super::{arg, open};
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Params, Req, Resp};
use crate::undo::{self, What};

pub fn get_characters(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    // Python: Editor(st.game), and an EditError means the game is not editable
    let ed = Editor::new(&st.game).ok();
    let slots = slot_table(ed.as_ref());
    Resp::json(&json!({ "slots": slots, "editable": ed.is_some() }))
}

/// A slot number from a query value, or the 400 the Python gives.
fn slot(req: &Req, key: &str, message: &str) -> Result<usize, ApiError> {
    let raw = arg(req, key).unwrap_or("");
    let n = super::py_int(raw, 10).ok_or_else(|| ApiError::bad(message))?;
    usize::try_from(n).map_err(|_| ApiError::bad(message))
}

pub fn post_clone(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let message = "source and target slot numbers are required";
    let source = slot(req, "source", message)?;
    let target = slot(req, "target", message)?;
    let copy = !matches!(arg(req, "copy").unwrap_or("1"), "0" | "false");
    let mut w = ctx.write();
    let st = w
        .as_mut()
        .ok_or_else(|| ApiError::from(anyhow::Error::new(ctx.no_game())))?;
    let before = undo::look(st, undo::slot_parts(st, target));
    let mut stale = st.clone_ids();
    let result = {
        let mut ed = Editor::new(&st.game)?;
        let mut cloner = Cloner::new(&mut ed)?;
        cloner.clone_slot(source, target, copy)?
    };
    ctx.load_into(&mut w);
    if let Some(st) = w.as_ref() {
        // these files are now other files under the same number
        stale.extend(st.clone_ids());
        stale.iter().for_each(|&id| st.forget(id));
        let name = |n: usize| SLOT_NAMES.get(n).copied().unwrap_or_default();
        let what = What::new(format!("Clone {} over", name(source)), name(target));
        undo::done(ctx, st, what, before);
    }
    let mut out: Value = serde_json::to_value(&result)?;
    let source_name = SLOT_NAMES
        .get(source)
        .ok_or_else(|| ApiError::not_found("no such character slot"))?;
    let target_name = SLOT_NAMES
        .get(target)
        .ok_or_else(|| ApiError::not_found("no such character slot"))?;
    if let Value::Object(m) = &mut out {
        m.insert("source_name".into(), json!(source_name));
        m.insert("target_name".into(), json!(target_name));
    }
    Resp::json(&out)
}

pub fn post_restore(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let target = slot(req, "target", "target slot number is required")?;
    let mut w = ctx.write();
    let st = w
        .as_mut()
        .ok_or_else(|| ApiError::from(anyhow::Error::new(ctx.no_game())))?;
    let before = undo::look(st, undo::slot_parts(st, target));
    let stale = st.clone_ids();
    {
        let mut ed = Editor::new(&st.game)?;
        Cloner::new(&mut ed)?.restore(target)?;
    }
    ctx.load_into(&mut w);
    if let Some(st) = w.as_ref() {
        stale.iter().for_each(|&id| st.forget(id));
        let name = SLOT_NAMES.get(target).copied().unwrap_or_default();
        undo::done(ctx, st, What::new("Restore", name), before);
    }
    Resp::json(&json!({ "ok": true }))
}
