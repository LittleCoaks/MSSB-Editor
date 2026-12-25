//! Every MusyX sound group in one list, for the Audio page's sound-effect
//! browser (Python routes/sounds.py).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use mssb_core::added::SoundEdit;
use mssb_core::index::Entry;
use mssb_core::soundedit::{self, RawSample};
use mssb_core::soundgroup::{self, channel, scaled, Sound};
use mssb_core::store::sounds::FileChange;
use mssb_core::store::Store;
use mssb_core::together::Change;
use mssb_core::{anim, catalog, chars, music, roster, soundnames, stadiums};
use serde_json::{json, Value};

use super::edit::{change_all, no_game};
use super::music::temp_name;
use super::{digits_param, entry, open};
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Field, Params, Req, Resp};
use crate::undo::{self, What};

/// The seven parks' sound groups, in stadium order (identified by ear by the user, 2026-09-17).
const STADIUM_GROUPS: [u16; 7] = [42, 43, 44, 52, 2, 1, 6];

/// The 32 characters' names by id (Python `{c["id"]: c["name"] for c in roster.character_ids()}`).
fn character_names() -> BTreeMap<usize, String> {
    roster::character_ids()
        .into_iter()
        .map(|c| (c.id, c.name.to_string()))
        .collect()
}

/// Python `round(x, 1)`: the nearest value with one decimal, on the float's exact value.
fn round1(x: f64) -> f64 {
    format!("{x:.1}").parse().unwrap_or(x)
}

/// Whether the open game is a kiosk demo, which numbers its sounds differently.
pub fn is_demo(st: &Store) -> bool {
    st.version.as_ref().is_some_and(|v| v.demo)
}

/// What a file of sound effects holds, in the words of the Sounds page.
fn file_name(id: u16, practice: bool, demo: bool) -> Option<String> {
    let park = STADIUM_GROUPS.iter().position(|&g| g == id);
    if let Some(name) = park.and_then(|i| stadiums::NAMES.get(i)) {
        return Some(format!("{name} - sounds"));
    }
    soundnames::group(id, practice).filter(|_| !demo)
}

/// The catalog's names for the files that only the Sounds and Music pages have words for.
pub fn page_names(st: &Store) -> Vec<(u64, String)> {
    let demo = is_demo(st);
    let name = |e: &Entry| {
        if e.archive == "disc" {
            let file = e.name.rsplit('/').next().unwrap_or(&e.name);
            let known = music::tracks::STOCK_TRACKS.iter().find(|t| t.0 == file);
            return known.map(|t| format!("{} - music", t.1));
        }
        if e.kind != "musyx" {
            return None;
        }
        let id = u16::try_from(catalog::musyx_group_id(e)?).ok()?;
        if chars::VOICE_SLOTS.contains_key(&(id as u8)) {
            return None; // named after the character
        }
        let practice = st.paths.get(&e.id).is_some_and(|p| p.contains("practice"));
        file_name(id, practice, demo)
    };
    let named = st.entries.iter().filter(|e| e.archive != "aaaa.dat");
    named.filter_map(|e| Some((e.id, name(e)?))).collect()
}

/// Adds what the decomp calls each sound effect of a list.
pub fn name_effects(sfx: &mut Value, demo: bool) {
    for f in sfx.as_array_mut().into_iter().flatten() {
        let id = f["id"].as_u64().and_then(|id| u16::try_from(id).ok());
        let e = id.filter(|_| !demo).and_then(soundnames::effect);
        f["name"] = json!(e.map(|e| e.label()));
        f["symbol"] = json!(e.map(|e| &e.symbol));
        f["note"] = json!(e.map_or("", |e| &e.note));
        f["probable"] = json!(e.is_some_and(|e| e.probable));
    }
}

pub fn get_sounds(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let names = character_names();
    let demo = is_demo(st);
    // Python: {gid: names[cid] for cid, gid in enumerate(ID_VOICE_GROUP) if cid in names}
    let mut voice: BTreeMap<u16, String> = BTreeMap::new();
    for (cid, &gid) in chars::ID_VOICE_GROUP.iter().enumerate() {
        if let Some(name) = names.get(&cid) {
            voice.insert(gid as u16, name.clone());
        }
    }
    let mut out: Vec<(String, Value)> = Vec::new();
    for e in st.zzzz_entries() {
        if e.kind != "musyx" {
            continue;
        }
        let fi = st.info(e)?;
        let group = fi.group.as_ref();
        let gtype = group.map(|g| g.typ);
        let gid = group.map(|g| g.id);
        let who = if gtype == Some(1) {
            gid.and_then(|id| voice.get(&id).cloned())
        } else {
            None
        };
        let park = match (gtype, gid) {
            (Some(1), Some(id)) => STADIUM_GROUPS
                .iter()
                .position(|&g| g == id)
                .and_then(|i| stadiums::NAMES.get(i))
                .map(|n| n.to_string()),
            _ => None,
        };
        let kind = group.map_or("sound group", |g| g.kind);
        let name = if let Some(w) = &who {
            format!("{w}'s voice")
        } else if let Some(p) = &park {
            p.clone()
        } else if gtype == Some(0) {
            "Instrument bank".to_string()
        } else if let Some(n) = gid.and_then(|id| {
            let practice = st.paths.get(&e.id).is_some_and(|p| p.contains("practice"));
            soundnames::group(id, practice).filter(|_| !demo)
        }) {
            n
        } else {
            format!(
                "Group {}",
                gid.map_or("None".to_string(), |id| id.to_string())
            )
        };
        let seconds = round1(anim::py_sum(fi.audio.iter().map(|a| a.seconds)));
        let row = json!({
            "stadium": park,
            "entry": e.id,
            "group": gid,
            "kind": kind,
            "character": who,
            "name": name,
            "samples": fi.audio.len(),
            "sfx": fi.sfx.len(),
            "seconds": seconds,
        });
        out.push((name, row));
    }
    // two files can hold the same group id (the US disc has two makes of group 28): tell them apart
    let names_seen: Vec<String> = out.iter().map(|(n, _)| n.clone()).collect();
    let mut groups = Vec::with_capacity(out.len());
    for (name, mut row) in out {
        let mut name = name;
        if names_seen.iter().filter(|n| **n == name).count() > 1 {
            let id = row.get("entry").cloned().unwrap_or(Value::Null);
            name = format!("{name} (file {id})");
        }
        if let Value::Object(m) = &mut row {
            m.insert("name".into(), json!(name));
        }
        groups.push(row);
    }
    Resp::json(&json!({ "groups": groups }))
}

/// Which of an entry's samples were replaced.
pub fn get_changed(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    Resp::json(&json!({ "changed": st.changed_samples(e)? }))
}

/// The sound file in a request, uploaded or by its path.
pub(super) fn sound_of(form: &HashMap<String, Field>) -> Result<Sound, ApiError> {
    let path = form.get("path").and_then(Field::text).unwrap_or("").trim();
    let bad = |e: anyhow::Error| ApiError::bad(format!("{e:#}"));
    match form.get("file") {
        Some(Field::File { name, data }) => {
            let tmp = temp_name(name);
            std::fs::write(&tmp, data).map_err(anyhow::Error::from)?;
            let s = soundgroup::load(&tmp);
            let _ = std::fs::remove_file(&tmp);
            // the user knows the file by its own name
            let made = tmp.file_name().unwrap_or_default().to_string_lossy();
            s.map_err(|e| ApiError::bad(format!("{e:#}").replace(&*made, name)))
        }
        _ if !path.is_empty() => soundgroup::load(&PathBuf::from(path)).map_err(bad),
        _ => Err(ApiError::bad("choose a sound file")),
    }
}

fn write_changes(
    ctx: &Ctx,
    st: &mut Store,
    made: &[(u64, FileChange)],
    what: What,
) -> anyhow::Result<()> {
    let changes = made
        .iter()
        .map(|(id, c)| {
            let c = match c {
                FileChange::Write(d) => Change::Write(std::sync::Arc::new(d.clone())),
                FileChange::Restore => Change::Restore,
            };
            (*id, c)
        })
        .collect();
    change_all(ctx, st, changes, what)?;
    Ok(())
}

/// Replaces a sample, or with `stereo=1` it and the next one as left and right.
/// `loop` is `auto` (what the file says, else as the original), `on` or `off`.
/// `rate` is the rate to store it at: the original's, unless given.
pub fn post_replace(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let n = digits_param(p, "n")?;
    let form = req.form()?;
    let text = |k: &str| form.get(k).and_then(Field::text).unwrap_or("").trim();
    let sound = sound_of(&form)?;
    let stereo = matches!(text("stereo"), "1" | "true");
    let rate: Option<u32> = match text("rate") {
        "" => None,
        s => match s.parse() {
            Ok(r) if (4000..=48000).contains(&r) => Some(r),
            _ => return Err(ApiError::bad("the rate has to be 4000 to 48000 Hz")),
        },
    };

    // encoding takes a while for long sounds, and the page keeps reading the game
    let mut made: Option<soundgroup::Mono> = None;
    let new: BTreeMap<u16, RawSample> = {
        let r = ctx.read();
        let st = open(ctx, &r)?;
        let e = entry(st, p.str("id"))?;
        let mono: Vec<i32>;
        let parts: Vec<(usize, &[i32])> = if stereo {
            vec![(n, &sound.left), (n + 1, &sound.right)]
        } else {
            mono = sound.mixed();
            vec![(n, &mono)]
        };
        let mut new = BTreeMap::new();
        let own = st.added_has_wavs(e.id);
        for (n, samples) in parts {
            let id = st.sample_id(e, n)?;
            let old = st.raw_sample(e, id)?;
            let to = rate.unwrap_or(old.rate());
            let pcm = channel(samples, sound.rate, to)?;
            let whole = Some((0, pcm.len()));
            let repeat = match text("loop") {
                "off" => None,
                "on" => sound
                    .repeat
                    .map_or(whole, |l| scaled(l, sound.rate, to, pcm.len())),
                _ => match sound.repeat {
                    Some(l) => scaled(l, sound.rate, to, pcm.len()),
                    None if old.loops() => whole,
                    None => None,
                },
            };
            if own {
                made = Some(soundgroup::Mono {
                    pcm,
                    rate: to,
                    repeat,
                });
                break;
            }
            new.insert(id, soundedit::new_sample(&pcm, to, repeat, &old)?);
        }
        new
    };
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    if let Some(mono) = made {
        // a sound of the mod's own, which is a WAV file in added/
        let id = entry(st, p.str("id"))?.id;
        let wav = mono.wav()?;
        let name = st.added.get(&id).map(|a| a.name.clone());
        let r = undo::added(ctx, st, name.as_deref(), "Replace a sound in", |st| {
            st.edit_added_sounds(id, SoundEdit::Replace(n, &wav))?;
            Ok(((), name.clone()))
        });
        ctx.invalidate();
        r.map_err(|e| ApiError::bad(format!("{e:#}")))?;
        return Resp::json(&json!({ "ok": true, "files": 1 }));
    }
    let made = st.sound_changes(&new)?;
    let what = What::file("Replace a sound in", st, entry(st, p.str("id"))?.id);
    write_changes(ctx, st, &made, what)?;
    Resp::json(&json!({ "ok": true, "files": made.len() }))
}

pub fn post_restore(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let n = digits_param(p, "n")?;
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    let made = {
        let e = entry(st, p.str("id"))?;
        let mut ids = vec![st.sample_id(e, n)?];
        if req.flag("stereo") {
            ids.push(st.sample_id(e, n + 1)?);
        }
        st.sound_restores(e, &ids)?
    };
    let what = What::file("Restore a sound in", st, entry(st, p.str("id"))?.id);
    write_changes(ctx, st, &made, what)?;
    Resp::json(&json!({ "ok": true, "files": made.len() }))
}
