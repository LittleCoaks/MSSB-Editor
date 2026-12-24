//! The sequenced songs: the kit for a music program, and songs made from MIDI files.

use std::collections::HashMap;

use mssb_core::instruments::Instrument;
use mssb_core::songimport::{self, File, Settings};
use serde_json::{json, Value};

use super::edit::{id_of, no_game, replace_all};
use super::{digits_param, entry, open, stem};
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Field, Params, Req, Resp};

type Form = HashMap<String, Field>;

fn bad(e: anyhow::Error) -> ApiError {
    ApiError::bad(format!("{e:#}"))
}

/// The MIDI files of a form: the part `file`, or `file0`, `file1` and so on.
fn files(form: &Form) -> Result<Vec<File>, ApiError> {
    let mut sent = Vec::new();
    if let Some(Field::File { name, data }) = form.get("file") {
        sent.push((name.clone(), data.clone()));
        return songimport::read(&sent).map_err(bad);
    }
    while let Some(Field::File { name, data }) = form.get(&format!("file{}", sent.len())) {
        sent.push((name.clone(), data.clone()));
    }
    songimport::read(&sent).map_err(bad)
}

fn settings(form: &Form) -> Result<Option<Settings>, ApiError> {
    let text = form.get("settings").and_then(Field::text);
    text.map(serde_json::from_str)
        .transpose()
        .map_err(|e| ApiError::bad(format!("the settings can't be read: {e}")))
}

fn needed(form: &Form) -> Result<Settings, ApiError> {
    settings(form)?.ok_or_else(|| ApiError::bad("no settings were sent"))
}

pub fn get_kit(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let (title, body) = st.song_kit(e, digits_param(p, "n")?)?;
    let name = format!("{} - {title}.zip", stem(&st.file_name(e, None)));
    Ok(Resp::bytes(body, "application/zip", Some(&name), false))
}

/// `/instrument/{number}.wav`, or `?drums=1` for a drum kit.
pub fn get_instrument(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let number = u8::try_from(digits_param(p, "number")?);
    let number = number.map_err(|_| ApiError::not_found("not found"))?;
    let drums = req.flag("drums");
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let body = st.instrument_wav(e, Instrument { number, drums });
    Ok(Resp::bytes(body.map_err(bad)?, "audio/wav", None, true))
}

/// What the files hold, and what they become.
pub fn post_plan(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let n = digits_param(p, "n")?;
    let form = req.form()?;
    let (files, settings) = (files(&form)?, settings(&form)?);
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let plan = st.song_plan(e, n, &files, settings).map_err(bad)?;
    Resp::json(&serde_json::to_value(plan)?)
}

/// The song as the game would play it, or with `only` one of its parts.
pub fn post_preview(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let n = digits_param(p, "n")?;
    let form = req.form()?;
    let (files, settings) = (files(&form)?, needed(&form)?);
    let only = form.get("only").and_then(Field::text);
    let only = only.and_then(|s| s.parse().ok());
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let wav = st.song_preview(e, n, &files, &settings, only);
    Ok(Resp::bytes(wav.map_err(bad)?, "audio/wav", None, true))
}

/// The song as a file of its own, for a mod's C code.
pub fn post_add(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let n = digits_param(p, "n")?;
    let form = req.form()?;
    let (files, settings) = (files(&form)?, needed(&form)?);
    let name = form.get("name").and_then(Field::text).unwrap_or("").trim();
    super::added::change(ctx, None, "Add", |st| {
        let e = st.get(p.str("id"))?;
        let (data, _) = st.new_song(e, n, &files, &settings)?;
        st.add_file(name, &data).map(Some)
    })
}

pub fn post_import(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let n = digits_param(p, "n")?;
    let form = req.form()?;
    let (files, settings) = (files(&form)?, needed(&form)?);
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    let id = id_of(st, p.str("id"))?;
    let made = st.with_imported_song(st.get(&id.to_string())?, n, &files, &settings);
    let (data, notes) = made.map_err(bad)?;
    let done = replace_all(ctx, st, id, &data, &format!("Replace song {} in", n + 1))?;
    let mut out = match serde_json::to_value(done)? {
        Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    out.insert("song".into(), json!({ "notes": notes }));
    Resp::json(&Value::Object(out))
}
