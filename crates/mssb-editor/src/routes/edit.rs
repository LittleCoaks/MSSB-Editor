//! Replacing and restoring entries (Python routes/edit.py).

use std::path::PathBuf;
use std::sync::Arc;

use mssb_core::copies::{copies_of, in_aram};
use mssb_core::index::Entry;
use mssb_core::project::{editor_for, Replaced};
use mssb_core::store::Store;
use mssb_core::texedit::replace_texture;
use serde_json::{json, Value};

use super::{digits_param, entry, open};
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Field, Params, Req, Resp};

/// The payload of an upload: the `file` part, else the bytes of the `path` file.
fn payload(form: &std::collections::HashMap<String, Field>) -> Result<Vec<u8>, ApiError> {
    match form.get("file") {
        Some(Field::File { data, .. }) => Ok(data.clone()),
        _ => {
            let path = form
                .get("path")
                .and_then(Field::text)
                .ok_or_else(|| ApiError::not_found("'path'"))?;
            std::fs::read(PathBuf::from(path)).map_err(|e| ApiError::from(anyhow::Error::from(e)))
        }
    }
}

pub(super) fn no_game(ctx: &Ctx) -> ApiError {
    ApiError::from(anyhow::Error::new(ctx.no_game()))
}

/// Puts the changed entry back in the store, as Python's `e` was changed in place.
fn store_entry(st: &mut Store, id: u64, changed: Entry) {
    if let Some(&pos) = st.by_id.get(&id) {
        st.entries[pos] = changed;
    }
}

/// The numeric id of the entry the route names.
pub(super) fn id_of(st: &Store, id: &str) -> Result<u64, ApiError> {
    Ok(entry(st, id)?.id)
}

/// Writes `data` as one entry's file and refreshes what is cached of it.
fn replace_one(st: &mut Store, id: u64, data: &[u8]) -> anyhow::Result<Replaced> {
    let mut changed = st.get(&id.to_string())?.clone();
    let r = editor_for(&st.game, st.paths.clone())?.replace(&mut changed, data)?;
    store_entry(st, id, changed);
    st.forget(id);
    Ok(r)
}

fn restore_one(st: &mut Store, id: u64) -> anyhow::Result<()> {
    let mut changed = st.get(&id.to_string())?.clone();
    editor_for(&st.game, st.paths.clone())?.restore(&mut changed)?;
    store_entry(st, id, changed);
    st.forget(id);
    Ok(())
}

/// Replaces an entry together with its identical copies: all of them change, or none.
pub(super) fn replace_all(
    ctx: &Ctx,
    st: &mut Store,
    id: u64,
    data: &[u8],
) -> anyhow::Result<Replaced> {
    let mut ids = vec![id];
    ids.extend(copies_of(st, st.get(&id.to_string())?)?);
    // the copy in ARAM can't grow, so it goes first and refuses before anything is written
    ids.sort_by_key(|&i| !in_aram(st, i));
    let modified = st.modified_ids()?;
    let mut done: Vec<(u64, Arc<Vec<u8>>)> = Vec::new();
    let mut result = None;
    for &i in &ids {
        let before = st.data(st.get(&i.to_string())?)?;
        match replace_one(st, i, data) {
            Ok(r) if i == id => result = Some(r),
            Ok(_) => {}
            Err(e) => {
                for (k, old) in done {
                    if modified.contains(&k) {
                        replace_one(st, k, &old)?;
                    } else {
                        restore_one(st, k)?;
                    }
                }
                return Err(e);
            }
        }
        done.push((i, before));
    }
    for i in ids {
        st.thumb_png(st.get(&i.to_string())?, true)?;
    }
    ctx.invalidate();
    result.ok_or_else(|| anyhow::anyhow!("entry {id} was not replaced"))
}

pub fn post_replace(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    // Python looks the entry up before it reads the form
    {
        let r = ctx.read();
        entry(open(ctx, &r)?, p.str("id"))?;
    }
    let form = req.form()?;
    let data = payload(&form)?;
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    let id = id_of(st, p.str("id"))?;
    let r = replace_all(ctx, st, id, &data)?;
    Resp::json(&serde_json::to_value(r)?)
}

pub fn post_restore(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    let id = id_of(st, p.str("id"))?;
    // the copies that were changed along with it go back along with it
    let modified = st.modified_ids()?;
    let mut ids = copies_of(st, st.get(&id.to_string())?)?;
    ids.retain(|i| modified.contains(i));
    ids.insert(0, id);
    for &i in &ids {
        restore_one(st, i)?;
    }
    for i in ids {
        st.thumb_png(st.get(&i.to_string())?, true)?;
    }
    ctx.invalidate();
    Resp::json(&json!({ "ok": true }))
}

/// Python's `form.get("resize", (None, b""))[1] in (b"1", b"true", "1", "true")`.
/// For a file part that is its bytes; for a text part Python indexes the text
/// at 1, which raises IndexError on a single character.
fn resize_field(form: &std::collections::HashMap<String, Field>) -> Result<bool, ApiError> {
    match form.get("resize") {
        None => Ok(false),
        Some(Field::File { data, .. }) => Ok(data == b"1" || data == b"true"),
        Some(Field::Text(s)) => match s.chars().nth(1) {
            None => Err(ApiError::new(500, "IndexError: string index out of range")),
            // a single character never equals "1" or "true" except the "1"
            Some(c) => Ok(c == '1'),
        },
    }
}

pub fn post_replace_texture(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let n = digits_param(p, "n")?;
    {
        let r = ctx.read();
        entry(open(ctx, &r)?, p.str("id"))?;
    }
    let form = req.form()?;
    let image = payload(&form)?;
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    let id = id_of(st, p.str("id"))?;
    let resize = req.flag("resize") || resize_field(&form)?;
    let (data, info) = {
        let e = st.get(&id.to_string())?;
        let original = st.data(e)?;
        let fi = st.info(e)?;
        replace_texture(&original, &fi, n as i64, &image, resize)?
    };
    let r = replace_all(ctx, st, id, &data)?;
    // Python: {**r, "texture": info.as_dict()}
    let mut out = match serde_json::to_value(r)? {
        Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    out.insert("texture".into(), info.as_dict());
    Resp::json(&Value::Object(out))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn resize_flag_reads_like_the_python() {
        let mut form = HashMap::new();
        assert_eq!(resize_field(&form).ok(), Some(false));
        form.insert(
            "resize".to_string(),
            Field::File {
                name: "r".into(),
                data: b"1".to_vec(),
            },
        );
        assert_eq!(resize_field(&form).ok(), Some(true));
        form.insert("resize".to_string(), Field::Text("1".into()));
        // a one-character text value has no second character: Python raises IndexError
        assert_eq!(resize_field(&form).map_err(|e| e.status).err(), Some(500));
        form.insert("resize".to_string(), Field::Text("a1".into()));
        assert_eq!(resize_field(&form).ok(), Some(true));
        form.insert("resize".to_string(), Field::Text("true".into()));
        assert_eq!(resize_field(&form).ok(), Some(false));
    }
}
