//! The files a decomp folder adds to the game.

use std::collections::HashMap;
use std::path::PathBuf;

use mssb_core::added::{self, SoundEdit, Source};
use mssb_core::decomp;
use mssb_core::music::installer;
use mssb_core::soundedit;
use mssb_core::store::Store;
use serde::Deserialize;
use serde_json::json;

use super::edit::{id_of, no_game, payload};
use super::{entry, open};
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Field, Params, Req, Resp};
use crate::undo;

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

/// Reads added/ again: a build can have made files its descriptions name.
pub fn post_refresh(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let mut w = ctx.write();
    w.as_mut().ok_or_else(|| no_game(ctx))?.refresh_added();
    ctx.invalidate();
    Resp::json(&json!({ "ok": true, "id": null }))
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
    let (copy, own): (_, Vec<_>) = match &a.source {
        Source::Copy { path, pictures } => {
            let leaf = |p: &std::path::Path| p.file_name().map(|f| f.to_string_lossy().into());
            let named = pictures.iter().map(|(n, p)| (*n, leaf(p)));
            let named: Vec<(usize, Option<String>)> = named.collect();
            (Some(path), named)
        }
        _ => (None, Vec::new()),
    };
    let sounds = match &a.source {
        Source::Sounds { files, .. } => {
            let mut names = a.sounds().into_iter().map(|(c, _)| c);
            let group = names.next();
            let data = st.data(entry(st, p.str("id"))?)?;
            let (free, scene) = st.audio_memory_left()?;
            let leaf = |f: &PathBuf| f.file_name().map(|f| f.to_string_lossy().into_owned());
            json!({
                "group": group,
                "names": names.collect::<Vec<_>>(),
                "files": files.iter().map(leaf).collect::<Vec<_>>(),
                "memory": soundedit::memory_use(&data)?.audio(),
                "free": free,
                "scene": scene,
            })
        }
        _ => serde_json::Value::Null,
    };
    let made_by_build = a.built().map(|p| {
        let shown = p.strip_prefix(root).unwrap_or(p).to_string_lossy();
        json!({ "path": shown.replace('\\', "/"), "there": p.is_file() })
    });
    let c_name = a.macro_name();
    Resp::json(&json!({
        "name": a.name,
        "c_name": c_name,
        "stream": a.stream().is_some(),
        "sounds": sounds,
        // the file the folder's own build makes for it, and whether it has
        "made_by_build": made_by_build,
        "header": added::HEADER,
        "copy": copy,
        "copy_id": copy.and_then(|c| st.game_file(c)).map(|e| e.id),
        // the copy's pictures that aren't the game's: number and file
        "pictures": own,
        "files": added::files_of(root, &a.name).map_err(bad)?,
        "used_in": added::used_in(root, &c_name),
        // how many places the last build put it in; null when it isn't in one
        "built": decomp::added_uses(root, st.game.release).get(&a.name),
    }))
}

/// Runs a change to added/ and answers with the id of the file it leaves. `of` is the added file
/// it changes, and `what` names the change for Undo.
pub(super) fn change(
    ctx: &Ctx,
    of: Option<u64>,
    what: &str,
    f: impl FnOnce(&mut Store) -> anyhow::Result<Option<u64>>,
) -> ApiResult {
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    let name_of = |st: &Store, id: u64| st.added.get(&id).map(|a| a.name.clone());
    let name = of.and_then(|id| name_of(st, id));
    let id = undo::added(ctx, st, name.as_deref(), what, |st| {
        let id = f(st)?;
        Ok((id, id.and_then(|id| name_of(st, id))))
    });
    ctx.invalidate();
    Resp::json(&json!({ "ok": true, "id": id.map_err(bad)? }))
}

pub fn post_added(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let form = req.form()?;
    let data = payload(&form)?;
    let text = |key: &str| form.get(key).and_then(Field::text).unwrap_or("").trim();
    let name = text("name");
    if text("as") == "stream" {
        let adp = stream_data(&form, data)?;
        return change(ctx, None, "Add", |st| st.add_stream(name, &adp).map(Some));
    }
    if text("as") == "sound" {
        let wav = wav_of(&form)?;
        return change(ctx, None, "Add", |st| st.add_sounds(name, &wav).map(Some));
    }
    if !data.starts_with(b"\x89PNG") {
        return change(ctx, None, "Add", |st| st.add_file(name, &data).map(Some));
    }
    let format = match text("format") {
        "" => added::FORMATS[0],
        f => added::format_by_name(f).map_err(bad)?,
    };
    change(ctx, None, "Add", |st| {
        st.add_picture(name, &data, format).map(Some)
    })
}

/// An uploaded sound as the WAV file an added sound group keeps.
fn wav_of(form: &HashMap<String, Field>) -> Result<Vec<u8>, ApiError> {
    let mono = super::sounds::sound_of(form)?.mono();
    mono.and_then(|m| m.wav()).map_err(bad)
}

/// Adds a sound to an added sound group.
pub fn post_sound(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let id = number(p)?;
    let form = req.form()?;
    let wav = wav_of(&form)?;
    let name = match form.get("file") {
        Some(Field::File { name, .. }) => name.clone(),
        _ => form.get("path").and_then(Field::text).unwrap_or("").into(),
    };
    let stem = PathBuf::from(name).with_extension("");
    let stem = stem.file_name().unwrap_or_default().to_string_lossy();
    change(ctx, Some(id), "Add a sound to", |st| {
        st.edit_added_sounds(id, SoundEdit::Add(&stem, &wav))
            .map(Some)
    })
}

/// Takes a sound out of an added sound group.
pub fn post_remove_sound(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let (id, n) = (number(p)?, super::digits_param(p, "n")?);
    change(ctx, Some(id), "Remove a sound from", |st| {
        st.edit_added_sounds(id, SoundEdit::Remove(n)).map(Some)
    })
}

/// An uploaded song as streamed music. It takes a few seconds, so nothing is locked here.
pub(super) fn stream_data(
    form: &HashMap<String, Field>,
    data: Vec<u8>,
) -> Result<Vec<u8>, ApiError> {
    if added::check_stream(&data).is_ok() {
        return Ok(data);
    }
    let (path, temporary) = match form.get("file") {
        Some(Field::File { name, .. }) => (super::music::temp_name(name), true),
        _ => {
            let path = form.get("path").and_then(Field::text).unwrap_or("");
            (PathBuf::from(path), false)
        }
    };
    if temporary {
        std::fs::write(&path, &data).map_err(anyhow::Error::from)?;
    }
    let song = installer::encode(&path, None);
    if temporary {
        let _ = std::fs::remove_file(&path);
    }
    // an error names the file it read
    let shown = |p: &std::path::Path| p.file_name().map(|f| f.to_string_lossy().into_owned());
    let named = |e: anyhow::Error| match (form.get("file"), shown(&path)) {
        (Some(Field::File { name, .. }), Some(temp)) => {
            ApiError::bad(format!("{e:#}").replace(&temp, name))
        }
        _ => bad(e),
    };
    Ok(song.map_err(named)?.data)
}

/// Gives a copy the game's own picture again.
pub fn post_restore_picture(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let (id, n) = (number(p)?, super::digits_param(p, "n")?);
    change(ctx, Some(id), &format!("Restore texture {n} in"), |st| {
        st.set_added_picture(id, n, None).map(|_| Some(id))
    })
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
    change(ctx, None, "Add", |st| st.add_copy(&n.name, n.of).map(Some))
}

/// The number in the address. An added file's id is always one.
fn number(p: &Params) -> Result<u64, ApiError> {
    p.str("id")
        .parse()
        .map_err(|_| ApiError::not_found("this is not an added file"))
}

pub fn post_rename(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let (n, id) = (named(req)?, number(p)?);
    change(ctx, Some(id), "Rename to", |st| {
        st.rename_added(id, &n.name).map(Some)
    })
}

pub fn post_remove(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let id = number(p)?;
    change(ctx, Some(id), "Remove", |st| {
        st.remove_added(id).map(|()| None)
    })
}
