//! Every MusyX sound group in one list, for the Audio page's sound-effect
//! browser (Python routes/sounds.py).

use std::collections::BTreeMap;

use mssb_core::{anim, chars, stadiums};
use serde_json::{json, Value};

use super::open;
use crate::ctx::Ctx;
use crate::http::{ApiResult, Params, Req, Resp};

/// The seven parks' sound groups, in stadium order (identified by ear by the user, 2026-09-17).
const STADIUM_GROUPS: [u16; 7] = [42, 43, 44, 52, 2, 1, 6];

/// The 32 characters' names by id (Python roster.character_ids, names only).
fn character_names() -> BTreeMap<usize, String> {
    chars::ID_BASE_SLOT
        .iter()
        .enumerate()
        .map(|(cid, &base)| {
            let slot = chars::SLOT_NAMES.get(base as usize).copied().unwrap_or("");
            let name = chars::base_name(slot).to_string();
            (cid, name)
        })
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
