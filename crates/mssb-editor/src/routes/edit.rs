//! Replacing and restoring entries (Python routes/edit.py).

use std::collections::BTreeMap;
use std::path::PathBuf;

use mssb_core::anim_import::{self, Ask};
use mssb_core::change;
use mssb_core::gx::to_png;
use mssb_core::image::{read_png, resize as resize_image};
use mssb_core::model_import;
use mssb_core::park_collision;
use mssb_core::park_size;
use mssb_core::project::Replaced;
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

/// The numeric id of the entry the route names.
pub(super) fn id_of(st: &Store, id: &str) -> Result<u64, ApiError> {
    Ok(entry(st, id)?.id)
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
    if let Some(name) = st.added.get(&id).map(|a| a.name.clone()) {
        let what = What::file(what, st, id);
        let before = undo::look(st, undo::added_parts(st, &name));
        let (own, done) = change::replace(st, id, data)?;
        undo::done(ctx, st, what, before);
        changed(ctx, st, &done);
        return Ok(own);
    }
    let done = replace_files(ctx, st, id, &[(id, data.to_vec())], what)?;
    change::own_of(&done, id)
}

/// Replaces files that belong to one edit of `id`, each with its identical copies.
fn replace_files(
    ctx: &Ctx,
    st: &mut Store,
    id: u64,
    new: &[(u64, Vec<u8>)],
    what: &str,
) -> anyhow::Result<change::Done> {
    let what = What::file(what, st, id);
    let changes = change::replacing(st, new)?;
    change_all(ctx, st, changes, what)
}

/// Changes every file and the ones that go with them (`together.rs`), or none when one of
/// them can't be.
pub(super) fn change_all(
    ctx: &Ctx,
    st: &mut Store,
    changes: BTreeMap<u64, Change>,
    what: What,
) -> anyhow::Result<change::Done> {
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
    changes: Vec<(u64, Change)>,
) -> anyhow::Result<change::Done> {
    let done = change::change_these(st, changes)?;
    changed(ctx, st, &done);
    Ok(done)
}

/// Forgets what was known of changed files.
fn changed(ctx: &Ctx, st: &Store, done: &change::Done) {
    let ids: Vec<u64> = done.iter().map(|(i, _)| *i).collect();
    new_thumbs(st, &ids);
    ctx.invalidate();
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
    let what = What::file("Restore", st, id);
    let changes = change::restoring(st, id)?;
    change_all(ctx, st, changes, what)?;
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
    let skeleton = st.skin_section(e, section).ok().flatten();
    let shapes = st.morph(e, section).ok().flatten();
    Resp::json(&json!({
        "why": model_import::refusal(st, e, section),
        "skeleton": skeleton.is_some(),
        "shapes": shapes.is_some_and(|m| m.moves_points()),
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
    let done = replace_files(ctx, st, id, &made.files, "Replace the model in")?;
    let mut out = match serde_json::to_value(change::own_of(&done, id)?)? {
        Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    out.insert(
        "model".into(),
        json!({ "triangles": made.triangles, "textures": made.textures, "notes": made.notes }),
    );
    Resp::json(&Value::Object(out))
}

/// What an animation file is for, who moves with it, and whether it can be changed.
pub fn get_animation(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let section = digits_param(p, "sec")?;
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let id = id_of(st, p.str("id"))?;
    let about = anim_import::about(st, &format!("{id}:{section}"));
    Resp::json(&about.map_err(|e| ApiError::bad(format!("{e:#}")))?)
}

/// Puts a glTF file's animation in place of one that moves the entry's model.
pub fn post_animation(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let model = digits_param(p, "sec")?;
    let form = req.form()?;
    let file = payload(&form)?;
    let text = |name: &str| {
        let field = form.get(name).and_then(Field::text);
        field.ok_or_else(|| ApiError::bad(format!("{name} is missing")))
    };
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    let id = id_of(st, p.str("id"))?;
    let ask = Ask {
        model,
        bank: text("bank")?,
        name: text("name")?,
        other_length: text("other_length").is_ok_and(|v| v == "1"),
    };
    let made = anim_import::import(st, st.get(&id.to_string())?, &ask, &file)
        .map_err(|e| ApiError::bad(format!("{e:#}")))?;
    let files = [(made.id, made.data)];
    let what = format!("Replace the animation {} in", made.name);
    let done = replace_files(ctx, st, made.id, &files, &what)?;
    let mut out = match serde_json::to_value(change::own_of(&done, made.id)?)? {
        Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    out.insert(
        "animation".into(),
        json!({
            "entry": made.id, "name": made.name, "bones": made.bones, "length": made.length,
            "notes": made.notes,
        }),
    );
    Resp::json(&Value::Object(out))
}

/// The animations in a glTF file.
pub fn post_animations_in(_ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let file = payload(&req.form()?)?;
    let all = anim_import::animations_in(&file).map_err(|e| ApiError::bad(format!("{e:#}")))?;
    let all = all.into_iter();
    let shown = all.map(|(name, frames)| json!({ "name": name, "frames": frames }));
    Resp::json(&json!({ "animations": shown.collect::<Vec<_>>() }))
}

/// Adds a glTF file's animation of the entry's model as a file of its own, for a mod's C code.
pub fn post_add_animation(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let model = digits_param(p, "sec")?;
    let form = req.form()?;
    let file = payload(&form)?;
    let text = |key: &str| form.get(key).and_then(Field::text).unwrap_or("");
    let ask = Ask {
        model,
        bank: text("bank"),
        name: text("animation"),
        other_length: true,
    };
    super::added::change(ctx, None, "Add", |st| {
        let made = anim_import::new_bank(st, st.get(p.str("id"))?, &ask, &file)?;
        st.add_file(text("name").trim(), &made.data).map(Some)
    })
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
