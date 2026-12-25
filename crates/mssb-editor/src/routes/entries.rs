//! The index, the catalog and per-entry information (Python routes/entries.py).

use std::collections::BTreeSet;

use mssb_core::clone::slot_table;
use mssb_core::config::extract_dir;
use mssb_core::copies::copies_of;
use mssb_core::edit::Editor;
use mssb_core::index::Entry;
use mssb_core::presets;
use mssb_core::store::media::ExtractOpts;
use mssb_core::store::Store;
use mssb_core::values::Values;
use mssb_core::{structview, text};
use serde_json::{json, Map, Value};

use super::sounds::{is_demo, name_effects};
use super::{arg, entry, hex, int_arg, open, py_range, stem};
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Params, Req, Resp};

/// What the Python `entry_summary` reports for one entry.
pub fn entry_summary(e: &Entry, st: Option<&Store>) -> Map<String, Value> {
    let path = st
        .and_then(|s| s.paths.get(&e.id))
        .cloned()
        .unwrap_or_default();
    let mut m = Map::new();
    m.insert("path".into(), json!(path));
    m.insert("id".into(), json!(e.id));
    m.insert("offset".into(), json!(e.offset));
    m.insert("disc_size".into(), json!(e.disc_size));
    let size = st.and_then(|s| s.size_now(e).ok());
    m.insert("size".into(), json!(size.unwrap_or(e.size as usize)));
    m.insert("compressed".into(), json!(e.compressed()));
    m.insert("lookback_bits".into(), json!(e.lookback_bits));
    m.insert("repeat_bits".into(), json!(e.repeat_bits));
    m.insert("kind".into(), json!(e.kind));
    m.insert("ntex".into(), json!(e.ntex));
    m.insert("nsec".into(), json!(e.nsec));
    m.insert("naud".into(), json!(e.naud));
    m.insert("thumb".into(), json!(e.thumb));
    m.insert("module".into(), json!(e.module()));
    m.insert("symbol".into(), json!(e.symbol()));
    m.insert("archive".into(), json!(e.archive));
    m.insert("name".into(), json!(e.name));
    m.insert("refs".into(), json!(e.refs));
    m.insert("label".into(), json!(e.label));
    m.insert("names".into(), json!(e.names));
    m.insert("known".into(), json!(e.known));
    m.insert("twin".into(), json!(e.twin));
    m.insert("tag".into(), json!(e.tag));
    m.insert("category".into(), json!(e.category));
    m
}

/// What the Python `entry_detail` reports: the summary plus what the file holds.
pub fn entry_detail(st: &Store, e: &Entry) -> anyhow::Result<Value> {
    let mut d = entry_summary(e, Some(st));
    let fi = st.info(e)?;
    d.insert("file_kind".into(), json!(fi.kind));
    d.insert("hvqm4".into(), json!(fi.hvqm4));
    let sections: Vec<Value> = fi
        .sections
        .iter()
        .map(|s| {
            json!({
                "index": s.index,
                "offset": s.offset,
                "size": s.size,
                "kind": s.kind,
                "magic": s.magic,
                "ntex": s.textures.len(),
            })
        })
        .collect();
    d.insert("sections".into(), json!(sections));
    let mut textures = Vec::new();
    for (n, (sec, t)) in fi.all_textures().into_iter().enumerate() {
        textures.push(json!({
            "n": n,
            "section": sec.map(|s| s.index),
            "index": t.index,
            "width": t.width,
            "height": t.height,
            "fmt": t.fmt_name(),
            "mips": t.mips,
            "offset": t.abs_data_offset(),
            "size": t.data_size()?,
            "tlut": t.tlut_count,
            "flags": hex(&t.flags),
        }));
    }
    let has_textures = !textures.is_empty();
    d.insert("textures".into(), json!(textures));
    d.insert("audio".into(), json!(fi.audio));
    let mut sfx = json!(fi.sfx);
    name_effects(&mut sfx, is_demo(st));
    d.insert("sfx".into(), sfx);
    let mut songs = json!(fi.songs);
    let names = st.song_names(e).iter();
    for (song, name) in songs.as_array_mut().into_iter().flatten().zip(names) {
        song["name"] = json!(name);
    }
    d.insert("songs".into(), songs);
    d.insert("group".into(), json!(fi.group));
    d.insert("text".into(), json!(fi.text));
    d.insert("roster".into(), json!(fi.roster));
    let models = if fi.kind == "container" {
        st.models(e)?
    } else {
        Vec::new()
    };
    let has_models = !models.is_empty();
    d.insert("models".into(), json!(models));
    d.insert(
        "banks".into(),
        if has_models {
            json!(st.banks(e)?)
        } else {
            json!([])
        },
    );
    let parts: BTreeSet<String> = if has_models {
        st.parts(e)?.into_iter().map(|p| p.name).collect()
    } else {
        BTreeSet::new()
    };
    d.insert("parts".into(), json!(parts));
    d.insert(
        "variants".into(),
        if has_models {
            json!(st.variants(e)?)
        } else {
            json!([])
        },
    );
    d.insert("file_name".into(), json!(st.file_name(e, None)));
    d.insert(
        "dolphin_names".into(),
        if has_textures {
            json!(st.dolphin_names(e)?)
        } else {
            json!([])
        },
    );
    Ok(Value::Object(d))
}

pub fn get_index(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    let Some(st) = r.as_ref() else {
        let err = ctx.store_error();
        return Resp::json(&json!({
            "meta": {},
            "archive": null,
            "archive_size": 0,
            "entries": [],
            "error": if err.is_empty() { "no game selected".to_string() } else { err },
        }));
    };
    // Store.meta is the index file's "meta" object already
    let meta = Value::Object(st.meta.clone());
    let (arc_name, arc_size) = match st.archive.as_ref() {
        Some(a) => (a.path.display().to_string(), a.size),
        None => (
            st.game
                .files_dir
                .as_ref()
                .map_or("None".to_string(), |d| d.display().to_string()),
            meta.get("archive_size")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        ),
    };
    let entries: Vec<Value> = st
        .entries
        .iter()
        .map(|e| Value::Object(entry_summary(e, Some(st))))
        .collect();
    Resp::json(&json!({
        "meta": meta,
        "archive": arc_name,
        "archive_size": arc_size,
        "extract_dir": extract_dir().display().to_string(),
        "entries": entries,
    }))
}

pub fn get_catalog(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    Resp::json(&*ctx.catalog(st))
}

pub fn get_modified(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let tables = Values::open(&st.game, &st.layout)?.modified();
    let ed = Editor::new(&st.game).ok();
    let clones: Vec<_> = slot_table(ed.as_ref())
        .into_iter()
        .filter(|s| s.clone_of.is_some())
        .collect();
    Resp::json(&json!({
        "ids": st.modified_ids()?,
        "edited": st.edited_ids()?,
        "tables": tables,
        "clones": clones,
    }))
}

pub fn get_entry(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let mut d = entry_detail(st, e)?;
    d["copies"] = json!(copies_of(st, e)?);
    Resp::json(&d)
}

pub fn get_hex(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let data = if req.flag("raw") {
        st.raw(e)?
    } else {
        st.data(e)?.to_vec()
    };
    let off = int_arg(req, "offset", "0", 0)?;
    let ln = int_arg(req, "length", "4096", 0)?.min(65536);
    let range = py_range(data.len(), off, off.saturating_add(ln));
    Resp::json(&json!({
        "offset": off,
        "total": data.len(),
        "hex": hex(&data[range]),
    }))
}

pub fn get_data(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let body = st.data(e)?.to_vec();
    Ok(Resp::bytes(
        body,
        "application/octet-stream",
        Some(&st.file_name(e, None)),
        false,
    ))
}

pub fn get_raw(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let body = st.raw(e)?;
    let ext = if e.compressed() { "lz" } else { "bin" };
    Ok(Resp::bytes(
        body,
        "application/octet-stream",
        Some(&st.file_name(e, Some(ext))),
        false,
    ))
}

pub fn get_section(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let n = super::digits_param(p, "n")?;
    let fi = st.info(e)?;
    let s = fi
        .sections
        .get(n)
        .ok_or_else(|| ApiError::not_found(format!("this file has no section {n}")))?;
    let data = st.data(e)?;
    let range = py_range(
        data.len(),
        s.offset as i64,
        (s.offset as i64).saturating_add(s.size as i64),
    );
    let name = format!("{}_sec{}.bin", stem(&st.file_name(e, None)), s.index);
    Ok(Resp::bytes(
        data[range].to_vec(),
        "application/octet-stream",
        Some(&name),
        false,
    ))
}

pub fn get_extract(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let opts = ExtractOpts {
        raw: req.flag("raw"),
        png: req.flag("png"),
        wav: req.flag("wav"),
        model: arg(req, "model").map(str::to_string),
        dolphin_pack: req.flag("dolphin"),
        sf2: req.flag("sf2"),
    };
    let dest = extract_dir();
    let written = st.extract(e, &dest, &opts)?;
    Resp::json(&json!({
        "written": written.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "dolphin_pack": dest.join("dolphin").join(st.dolphin_id()).display().to_string(),
    }))
}

pub fn get_textures_zip(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let dolphin = !req.flag("plain");
    let body = st.textures_zip(e, dolphin)?;
    let name = format!(
        "{}_{}.zip",
        stem(&st.file_name(e, None)),
        if dolphin { "dolphin" } else { "textures" }
    );
    Ok(Resp::bytes(body, "application/zip", Some(&name), false))
}

pub fn get_text(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let data = st.data(e)?;
    if !text::is_table(&data) {
        return Err(ApiError::bad("not a text string table"));
    }
    let font = st.font()?;
    let codes = text::codes_of(&data)?;
    let script = st.script();
    Resp::json(&json!({
        "edit": codes.iter().map(|c| text::editable(c, script)).collect::<Vec<_>>(),
        "locked": text::engine_strings(&codes),
        "why_not": st.text_locked()?,
        "japanese": script == text::Script::Japanese,
        "count": codes.len(),
        "strings": text::strings(&data, script)?,
        "font": font.is_some(),
        "colours": font.as_ref().map_or(Vec::new(), |f| f.metrics.colour_css()),
    }))
}

pub fn get_text_png(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let n = super::digits_param(p, "n")?;
    let style = int_arg(req, "style", "0", 10)?;
    let colour = int_arg(req, "colour", "ffffffff", 16)?;
    let style = if (0..=3).contains(&style) { style } else { 0 };
    let colour =
        u32::try_from(colour).map_err(|_| ApiError::bad("the colour does not fit in 32 bits"))?;
    if e.kind != "text" {
        return Err(ApiError::not_found("this file isn't text"));
    }
    let png = st.text_png(e, n, style as usize, colour)?;
    Ok(Resp::bytes(png, "image/png", None, false))
}

/// The style a text picture is asked for in: one of the game's four fonts.
fn style_arg(req: &Req) -> Result<usize, ApiError> {
    let style = int_arg(req, "style", "0", 10)?;
    Ok(usize::try_from(style).ok().filter(|s| *s <= 3).unwrap_or(0))
}

/// How an edited string would be drawn, beside the string it replaces.
pub fn get_text_preview(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let n = super::digits_param(p, "n")?;
    let style = style_arg(req)?;
    let new = st.text_preview(arg(req, "text").unwrap_or(""), style)?;
    Resp::json(&json!({
        "size": new.map(|(_, x)| x),
        "was": st.text_extent(e, n, style)?,
    }))
}

pub fn get_text_preview_png(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    match st.text_preview(arg(req, "text").unwrap_or(""), style_arg(req)?)? {
        Some((png, _)) => Ok(Resp::bytes(png, "image/png", None, false)),
        None => Err(ApiError::not_found("this version's font was not found")),
    }
}

pub fn get_text_search(ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let q = arg(req, "q").unwrap_or("").trim().to_string();
    if q.chars().count() < 2 {
        return Err(ApiError::bad("q must be at least 2 characters"));
    }
    let matches: Vec<Value> = st
        .text_search(&q, 200)?
        .into_iter()
        .map(|h| json!({ "entry": h.entry, "n": h.n, "text": h.text }))
        .collect();
    Resp::json(&json!({ "q": q, "matches": matches }))
}

pub fn get_text_txt(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let data = st.data(e)?;
    if !text::is_table(&data) {
        return Err(ApiError::bad("not a text string table"));
    }
    let body = text::as_text(&data, st.script())?.into_bytes();
    let name = format!("{}_strings.txt", stem(&st.file_name(e, None)));
    Ok(Resp::bytes(
        body,
        "text/plain; charset=utf-8",
        Some(&name),
        !req.flag("download"),
    ))
}

pub fn get_roster(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let data = st.data(e)?;
    if !presets::is_roster(&data) {
        return Err(ApiError::bad("not a preset roster file"));
    }
    Resp::json(&presets::parse(&data)?)
}

pub fn get_struct(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let data = st.data(e)?;
    let mut d = match serde_json::to_value(structview::describe(&data)) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    };
    let stride = int_arg(req, "stride", "0", 0)?;
    if stride != 0 && stride % 4 == 0 {
        let stride = usize::try_from(stride)
            .map_err(|_| ApiError::new(500, "negative stride is not supported"))?;
        d.insert("stride".into(), json!(stride));
        d.insert(
            "columns".into(),
            json!(structview::column_kinds(&data, stride, 256)),
        );
    }
    Resp::json(&Value::Object(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_has_the_python_keys() {
        let e = Entry::new(7, 16, 32, 64, 0, 3, 4);
        let m = entry_summary(&e, None);
        let mut keys: Vec<&str> = m.keys().map(String::as_str).collect();
        keys.sort_unstable();
        let mut want = vec![
            "path",
            "id",
            "offset",
            "disc_size",
            "size",
            "compressed",
            "lookback_bits",
            "repeat_bits",
            "kind",
            "ntex",
            "nsec",
            "naud",
            "thumb",
            "module",
            "symbol",
            "archive",
            "name",
            "refs",
            "label",
            "names",
            "known",
            "twin",
            "tag",
            "category",
        ];
        want.sort_unstable();
        assert_eq!(keys, want);
        assert_eq!(m["id"], json!(7));
        assert_eq!(m["path"], json!(""));
        assert_eq!(m["lookback_bits"], json!(3));
    }
}
