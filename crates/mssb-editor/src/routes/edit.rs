//! Replacing and restoring entries (Python routes/edit.py).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use mssb_core::copies::{copies_of, in_aram};
use mssb_core::gx::to_png;
use mssb_core::image::{read_png, resize as resize_image};
use mssb_core::index::Entry;
use mssb_core::model_import;
use mssb_core::park_collision;
use mssb_core::park_size;
use mssb_core::project::{editor_for, Replaced};
use mssb_core::resident;
use mssb_core::store::Store;
use mssb_core::texedit::replace_texture;
use mssb_core::text;
use mssb_core::together::{plan, Change};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{digits_param, entry, open};
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Field, Params, Req, Resp};
use crate::undo::{self, Part, What};

/// The payload of an upload: the `file` part, else the bytes of the `path` file.
pub(super) fn payload(
    form: &std::collections::HashMap<String, Field>,
) -> Result<Vec<u8>, ApiError> {
    match form.get("file") {
        Some(Field::File { data, .. }) => Ok(data.clone()),
        _ => {
            let path = form
                .get("path")
                .and_then(Field::text)
                .ok_or_else(|| ApiError::bad("no file was sent"))?;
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
    if st.added.contains_key(&id) {
        return st.replace_added(id, data).map(Replaced::Project);
    }
    let mut changed = st.get(&id.to_string())?.clone();
    let r = editor_for(&st.game, st.paths.clone())?.replace(&mut changed, data);
    // even a refused change can have moved the files after the ARAM chunk
    st.follow_chunk()?;
    let r = r?;
    store_entry(st, id, changed);
    st.forget(id);
    Ok(r)
}

fn restore_one(st: &mut Store, id: u64) -> anyhow::Result<()> {
    let mut changed = st.get(&id.to_string())?.clone();
    let r = editor_for(&st.game, st.paths.clone())?.restore(&mut changed);
    st.follow_chunk()?;
    r?;
    store_entry(st, id, changed);
    st.forget(id);
    Ok(())
}

/// Draws the changed files' pictures again. A file whose picture can't be drawn is still
/// changed, so that is no failure of the change.
fn new_thumbs(st: &Store, ids: &[u64]) {
    for i in ids {
        if let Ok(e) = st.get(&i.to_string()) {
            let _ = st.thumb_png(e, true);
        }
    }
}

/// Replaces an entry together with its identical copies: all of them change, or none.
/// `what` names the edit for Undo.
pub(super) fn replace_all(
    ctx: &Ctx,
    st: &mut Store,
    id: u64,
    data: &[u8],
    what: &str,
) -> anyhow::Result<Replaced> {
    let what = What::file(what, st, id);
    if let Some(name) = st.added.get(&id).map(|a| a.name.clone()) {
        let before = undo::look(st, undo::added_parts(st, &name));
        let r = replace_one(st, id, data)?;
        undo::done(ctx, st, what, before);
        new_thumbs(st, &[id]);
        ctx.invalidate();
        return Ok(r);
    }
    let mut ids = vec![id];
    ids.extend(copies_of(st, st.get(&id.to_string())?)?);
    let data = Arc::new(data.to_vec());
    let changes = ids.into_iter().map(|i| (i, Change::Write(data.clone())));
    let mut result = None;
    for (i, r) in change_all(ctx, st, changes.collect(), what)? {
        if i == id {
            result = r;
        }
    }
    result.ok_or_else(|| anyhow::anyhow!("entry {id} was not replaced"))
}

/// Changes every file and the ones that go with them (`together.rs`), or none when one of
/// them can't be.
pub(super) fn change_all(
    ctx: &Ctx,
    st: &mut Store,
    changes: BTreeMap<u64, Change>,
    what: What,
) -> anyhow::Result<Vec<(u64, Option<Replaced>)>> {
    let changes: Vec<(u64, Change)> = plan(st, &changes)?.into_iter().collect();
    let parts = changes.iter().map(|(i, _)| Part::Entry(*i)).collect();
    let before = undo::look(st, parts);
    let made = apply_changes(ctx, st, changes)?;
    undo::done(ctx, st, what, before);
    Ok(made)
}

/// Changes exactly these files, or none when one of them can't be.
pub(crate) fn apply_changes(
    ctx: &Ctx,
    st: &mut Store,
    mut changes: Vec<(u64, Change)>,
) -> anyhow::Result<Vec<(u64, Option<Replaced>)>> {
    // a file in ARAM can only grow so far, so those go first and refuse before the others
    // are written; the ones that get smaller make room for the ones that grow
    let growth = |id: u64, c: &Change| match c {
        Change::Write(d) => d.len() as i64 - st.by_id(id).map_or(0, |e| e.size as i64),
        Change::Restore => i64::MIN,
    };
    changes.sort_by_cached_key(|(i, c)| (!in_aram(st, *i), growth(*i, c)));
    let written = changes.iter().filter_map(|(i, c)| match c {
        Change::Write(data) => Some((*i, data.clone())),
        Change::Restore => None,
    });
    park_size::check(st, &written.collect())?;
    let modified = st.modified_ids()?;
    let mut done: Vec<(u64, Arc<Vec<u8>>)> = Vec::new();
    let mut results = Vec::new();
    for (i, change) in &changes {
        let i = *i;
        let before = st.bytes(i)?;
        let made = match change {
            Change::Write(data) => replace_one(st, i, data.as_slice()).map(Some),
            Change::Restore => restore_one(st, i).map(|()| None),
        };
        match made {
            Ok(r) => results.push((i, r)),
            Err(e) => {
                // every one is put back, whatever happens to the others
                let mut back = Ok(());
                for (k, old) in done {
                    let r = if modified.contains(&k) {
                        replace_one(st, k, &old).map(|_| ())
                    } else {
                        restore_one(st, k)
                    };
                    back = back.and(r);
                }
                return Err(match back {
                    Ok(()) => e,
                    Err(b) => e.context(format!("a copy could not be put back: {b:#}")),
                });
            }
        }
        done.push((i, before));
    }
    let ids: Vec<u64> = changes.iter().map(|(i, _)| *i).collect();
    new_thumbs(st, &ids);
    ctx.invalidate();
    Ok(results)
}

pub fn post_replace(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    // Python looks the entry up before it reads the form
    let stream = {
        let r = ctx.read();
        let st = open(ctx, &r)?;
        st.added_is_stream(entry(st, p.str("id"))?.id)
    };
    let form = req.form()?;
    let mut data = payload(&form)?;
    if stream {
        data = super::added::stream_data(&form, data)?;
    }
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    let id = id_of(st, p.str("id"))?;
    let r = replace_all(ctx, st, id, &data, "Replace")?;
    Resp::json(&serde_json::to_value(r)?)
}

pub fn post_restore(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    let id = id_of(st, p.str("id"))?;
    let e = st.get(&id.to_string())?;
    if e.archive == "disc" {
        let track = e.name.rsplit('/').next().unwrap_or("").to_string();
        super::music::restore_track(ctx, st, &track)?;
        return Resp::json(&json!({ "ok": true }));
    }
    // the copies that were changed along with it go back along with it
    let modified = st.modified_ids()?;
    let mut ids = copies_of(st, st.get(&id.to_string())?)?;
    ids.retain(|i| modified.contains(i));
    ids.insert(0, id);
    let what = What::file("Restore", st, id);
    change_all(
        ctx,
        st,
        ids.into_iter().map(|i| (i, Change::Restore)).collect(),
        what,
    )?;
    Resp::json(&json!({ "ok": true }))
}

#[derive(Deserialize)]
struct TextChanges {
    /// The edited strings by number, as `text::editable` writes them.
    changes: BTreeMap<usize, String>,
}

pub fn post_text(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let body: TextChanges = serde_json::from_slice(&req.body)
        .map_err(|e| ApiError::bad(format!("the changes could not be read: {e}")))?;
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    let id = id_of(st, p.str("id"))?;
    if let Some(why) = st.text_locked()? {
        return Err(ApiError::bad(why));
    }
    let now = st.data(st.get(&id.to_string())?)?;
    let new = text::with_strings(&now, &body.changes, st.script())?;
    let new = resident::keep_place(st, id, new)?;
    if new != *now {
        replace_all(ctx, st, id, &new, "Change text in")?;
    }
    Resp::json(&json!({ "ok": true }))
}

/// How far the edits move the game's code in memory, or null.
pub fn get_moved(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    Resp::json(&resident::moved(open(ctx, &r)?)?)
}

/// Whether the form's `resize` field is on.
fn resize_field(form: &std::collections::HashMap<String, Field>) -> bool {
    match form.get("resize") {
        None => false,
        Some(Field::File { data, .. }) => data == b"1" || data == b"true",
        Some(Field::Text(s)) => s == "1" || s == "true",
    }
}

/// Whether a model can be replaced: `why` holds the reason when it can't.
pub fn get_model_replace(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let section = digits_param(p, "sec")?;
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let path = st.paths.get(&e.id).map(String::as_str);
    Resp::json(&json!({
        "why": model_import::refusal(st, e, section),
        "stadium": path.is_some_and(park_size::is_stadium),
    }))
}

/// Puts a glTF file in place of one of the entry's models.
pub fn post_model_replace(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let section = digits_param(p, "sec")?;
    let form = req.form()?;
    let file = payload(&form)?;
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    let id = id_of(st, p.str("id"))?;
    let made = model_import::import(st, st.get(&id.to_string())?, section, &file)
        .map_err(|e| ApiError::bad(format!("{e:#}")))?;
    let r = replace_all(ctx, st, id, &made.data, "Replace the model in")?;
    let mut out = match serde_json::to_value(r)? {
        Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    out.insert(
        "model".into(),
        json!({ "triangles": made.triangles, "textures": made.textures, "notes": made.notes }),
    );
    Resp::json(&Value::Object(out))
}

/// Puts the surfaces of a glTF file in place of a stadium's collision.
pub fn post_collision_replace(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let form = req.form()?;
    let file = payload(&form)?;
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    let id = id_of(st, p.str("id"))?;
    let made = park_collision::import(st, st.get(&id.to_string())?, &file)
        .map_err(|e| ApiError::bad(format!("{e:#}")))?;
    let r = replace_all(ctx, st, id, &made.data, "Replace the walls and ground of")?;
    let mut out = match serde_json::to_value(r)? {
        Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    out.insert(
        "collision".into(),
        json!({ "surfaces": made.surfaces, "notes": made.notes }),
    );
    Resp::json(&Value::Object(out))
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
    let resize = req.flag("resize") || resize_field(&form);
    let (data, info) = {
        let e = st.get(&id.to_string())?;
        let original = st.data(e)?;
        let fi = st.info(e)?;
        replace_texture(&original, &fi, n as i64, &image, resize)
            .map_err(|e| ApiError::bad(format!("{e:#}")))?
    };
    let label = format!("Replace texture {n} in");
    let r = if st.added_has_pngs(id) {
        // the folder keeps the PNG, at the size the texture gets
        let png = if resize {
            image
        } else {
            let (w, h, rgba) = read_png(&image)?;
            let rgba = resize_image(&rgba, w, h, info.width, info.height)?;
            to_png(info.width, info.height, &rgba)?
        };
        let name = st.added.get(&id).map(|a| a.name.clone());
        let r = undo::added(ctx, st, name.as_deref(), &label, |st| {
            Ok((st.set_added_picture(id, n, Some(&png))?, name.clone()))
        });
        new_thumbs(st, &[id]);
        ctx.invalidate();
        Replaced::Project(r?)
    } else {
        replace_all(ctx, st, id, &data, &label)?
    };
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
    fn resize_flag() {
        let mut form = HashMap::new();
        assert!(!resize_field(&form));
        form.insert(
            "resize".to_string(),
            Field::File {
                name: "r".into(),
                data: b"1".to_vec(),
            },
        );
        assert!(resize_field(&form));
        for (text, on) in [("1", true), ("true", true), ("0", false), ("", false)] {
            form.insert("resize".to_string(), Field::Text(text.into()));
            assert_eq!(resize_field(&form), on, "{text:?}");
        }
    }
}
