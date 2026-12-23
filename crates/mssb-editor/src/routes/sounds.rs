//! Every MusyX sound group in one list, for the Audio page's sound-effect
//! browser (Python routes/sounds.py).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mssb_core::music::audioin;
use mssb_core::music::dtkadpcm::resample;
use mssb_core::soundedit::{self, Loop, RawSample};
use mssb_core::store::sounds::FileChange;
use mssb_core::store::Store;
use mssb_core::together::Change;
use mssb_core::{anim, chars, roster, soundnames, stadiums};
use serde_json::{json, Value};

use super::edit::{change_all, no_game};
use super::music::temp_name;
use super::{digits_param, entry, open};
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Field, Params, Req, Resp};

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

pub fn get_sounds(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let names = character_names();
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
            soundnames::group(id, practice)
        }) {
            n.to_string()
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

/// A sound file as the user gave it: left, right, rate, and the loop it names.
struct Sound {
    left: Vec<i32>,
    right: Vec<i32>,
    rate: u32,
    repeat: Loop,
}

fn load(path: &Path) -> Result<Sound, ApiError> {
    let (left, right, rate) = audioin::load(path).map_err(|e| ApiError::bad(e.0))?;
    if rate == 0 {
        return Err(ApiError::bad("the file has no sample rate"));
    }
    let repeat = if audioin::is_wav(path) {
        soundedit::wav_loop(&std::fs::read(path).map_err(anyhow::Error::from)?)
    } else {
        None
    };
    Ok(Sound {
        left,
        right,
        rate,
        repeat,
    })
}

/// One channel at the rate asked for.
fn channel(samples: &[i32], from: u32, to: u32) -> anyhow::Result<Vec<i16>> {
    Ok(resample(samples, from, to)?
        .into_iter()
        .map(|v| v.clamp(-32768, 32767) as i16)
        .collect())
}

fn write_changes(ctx: &Ctx, st: &mut Store, made: &[(u64, FileChange)]) -> anyhow::Result<()> {
    let changes = made
        .iter()
        .map(|(id, c)| {
            let c = match c {
                FileChange::Write(d) => Change::Write(Arc::new(d.clone())),
                FileChange::Restore => Change::Restore,
            };
            (*id, c)
        })
        .collect();
    change_all(ctx, st, changes)?;
    Ok(())
}

/// Replaces a sample, or with `stereo=1` it and the next one as left and right.
/// `loop` is `auto` (what the file says, else as the original), `on` or `off`.
/// `rate` is the rate to store it at: the original's, unless given.
pub fn post_replace(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let n = digits_param(p, "n")?;
    let form = req.form()?;
    let text = |k: &str| form.get(k).and_then(Field::text).unwrap_or("").trim();
    let sound = match form.get("file") {
        Some(Field::File { name, data }) => {
            let tmp = temp_name(name);
            std::fs::write(&tmp, data).map_err(anyhow::Error::from)?;
            let s = load(&tmp);
            let _ = std::fs::remove_file(&tmp);
            // the user knows the file by its own name
            let made = tmp.file_name().unwrap_or_default().to_string_lossy();
            s.map_err(|e| ApiError::bad(e.message.replace(&*made, name)))?
        }
        _ if !text("path").is_empty() => load(&PathBuf::from(text("path")))?,
        _ => return Err(ApiError::bad("choose a sound file")),
    };
    let stereo = matches!(text("stereo"), "1" | "true");
    let rate: Option<u32> = match text("rate") {
        "" => None,
        s => match s.parse() {
            Ok(r) if (4000..=48000).contains(&r) => Some(r),
            _ => return Err(ApiError::bad("the rate has to be 4000 to 48000 Hz")),
        },
    };

    // encoding takes a while for long sounds, and the page keeps reading the game
    let new: BTreeMap<u16, RawSample> = {
        let r = ctx.read();
        let st = open(ctx, &r)?;
        let e = entry(st, p.str("id"))?;
        let mono: Vec<i32>;
        let parts: Vec<(usize, &[i32])> = if stereo {
            vec![(n, &sound.left), (n + 1, &sound.right)]
        } else {
            mono = sound
                .left
                .iter()
                .zip(&sound.right)
                .map(|(l, r)| (l + r).div_euclid(2))
                .collect();
            vec![(n, &mono)]
        };
        let mut new = BTreeMap::new();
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
            new.insert(id, soundedit::new_sample(&pcm, to, repeat, &old)?);
        }
        new
    };
    let mut w = ctx.write();
    let st = w.as_mut().ok_or_else(|| no_game(ctx))?;
    let made = st.sound_changes(&new)?;
    write_changes(ctx, st, &made)?;
    Resp::json(&json!({ "ok": true, "files": made.len() }))
}

/// A loop moved to another rate, kept inside the sound.
fn scaled((start, len): (usize, usize), from: u32, to: u32, n: usize) -> Loop {
    let at = |v: usize| (v as f64 * f64::from(to) / f64::from(from)).round() as usize;
    let end = at(start + len).min(n);
    let start = at(start);
    (start < end).then(|| (start, end - start))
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
    write_changes(ctx, st, &made)?;
    Resp::json(&json!({ "ok": true, "files": made.len() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loop_follows_the_rate() {
        assert_eq!(scaled((441, 4410), 44100, 32000, 9999), Some((320, 3200)));
        // never past the end, and gone when nothing is left of it
        assert_eq!(scaled((100, 900), 8000, 8000, 950), Some((100, 850)));
        assert_eq!(scaled((100, 900), 8000, 8000, 80), None);
    }
}
