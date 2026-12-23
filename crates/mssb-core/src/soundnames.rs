//! Names for the sound groups and sound effects, from the decomp's `sound_ids.h`.
//!
//! `mssbtool editor update-source-index` reads the header into `index/sound_names.json`. The
//! ids are the same in every release. The kiosk demos number their sounds differently, so
//! these names are not for them.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use crate::config::index_dir;

/// The header, in a mssb-dtk checkout.
pub const HEADER: &str = "include/main/sound/sound_ids.h";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SoundNames {
    /// By group id, the name in the source, such as `SOUND_GROUP_MATCH`.
    pub groups: BTreeMap<u16, String>,
    pub effects: BTreeMap<u16, Effect>,
}

/// What the decomp calls one sound effect.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    /// The name in the source, such as `SFX_CROWD_CHEER`.
    pub symbol: String,
    /// When the game plays it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// The code suggests the name, but does not prove it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub probable: bool,
}

/// `NAME = value, // comment` as its three parts.
fn entry(line: &str) -> Option<(&str, &str, &str)> {
    let (name, rest) = line.trim().split_once('=')?;
    let (value, comment) = rest.split_once("//").unwrap_or((rest, ""));
    let name = name.trim();
    let plain = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
    (!name.is_empty() && name.chars().all(plain)).then(|| {
        let value = value.trim().trim_end_matches(',').trim();
        (name, value, comment.trim())
    })
}

/// The number in `MACRO(n)`.
fn in_macro(value: &str, name: &str) -> Option<u16> {
    let inner = value.strip_prefix(name)?.trim().strip_prefix('(')?;
    inner.strip_suffix(')')?.trim().parse().ok()
}

/// The first and last id of a group, from its comment: "sounds 1 to 15", "sound 0".
fn range(comment: &str) -> Option<(u16, u16)> {
    let rest = comment
        .strip_prefix("sounds ")
        .or_else(|| comment.strip_prefix("sound "))?;
    let ids: Vec<u16> = rest
        .split(',')
        .next()?
        .split_whitespace()
        .filter_map(|w| w.parse().ok())
        .collect();
    Some((*ids.first()?, *ids.last()?))
}

/// A comment as the note and whether it says "probable".
fn note(comment: &str) -> (String, bool) {
    if comment == "probable" {
        return (String::new(), true);
    }
    match comment.strip_suffix("; probable") {
        Some(rest) => (rest.to_string(), true),
        None => (comment.to_string(), false),
    }
}

impl SoundNames {
    /// Reads the header. The stadiums, Challenge Mode and the voices number their sounds from
    /// 0 in each group, and the group's comment gives the first id.
    pub fn parse(header: &str) -> Result<SoundNames> {
        let mut out = SoundNames::default();
        let mut ranges: BTreeMap<String, (u16, u16)> = BTreeMap::new();
        let mut of = String::new(); // the enum being read
        for line in header.lines() {
            if let Some(rest) = line.trim().strip_prefix("typedef enum _") {
                of = rest.trim_end_matches('{').trim().to_string();
                continue;
            }
            let Some((name, value, comment)) = entry(line) else {
                continue;
            };
            if let Some(id) = in_macro(value, "SOUND_GROUP_ID") {
                out.groups.insert(id, name.to_string());
                if let Some(r) = range(comment) {
                    ranges.insert(name.to_string(), r);
                }
                continue;
            }
            let (note, probable) = note(comment);
            let effect = Effect {
                symbol: name.to_string(),
                note,
                probable,
            };
            if let Some(id) = in_macro(value, "SOUND_ID") {
                out.effects.insert(id, effect);
                continue;
            }
            let Ok(at) = value.parse::<u16>() else {
                continue;
            };
            // a place in a group, or in the group of every character
            let in_groups: Vec<(u16, u16)> = if of == "VOICE" {
                ranges
                    .iter()
                    .filter(|(g, _)| g.starts_with("SOUND_GROUP_VOICE_"))
                    .map(|(_, r)| *r)
                    .collect()
            } else if let Some(place) = of.strip_suffix("_SOUND") {
                let r = ranges
                    .get(&format!("SOUND_GROUP_STADIUM_{place}"))
                    .or_else(|| ranges.get(&format!("SOUND_GROUP_{place}")));
                let Some(r) = r else {
                    bail!("sound_ids.h: no sound group for {name}");
                };
                vec![*r]
            } else {
                continue;
            };
            for (first, last) in in_groups {
                // VOICE_COUNT is no sound
                if first + at <= last {
                    out.effects.insert(first + at, effect.clone());
                }
            }
        }
        if out.groups.is_empty() || out.effects.is_empty() {
            bail!("sound_ids.h: no names found");
        }
        Ok(out)
    }
}

/// The file with the names, in the index folder.
pub fn path() -> PathBuf {
    index_dir().join("sound_names.json")
}

/// The shipped names, read once. A missing or broken file gives none.
fn names() -> &'static SoundNames {
    static NAMES: OnceLock<SoundNames> = OnceLock::new();
    NAMES.get_or_init(|| {
        std::fs::read_to_string(path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    })
}

/// What a sound effect is, by its id.
pub fn effect(id: u16) -> Option<&'static Effect> {
    names().effects.get(&id)
}

/// The prefixes that say where a sound belongs, longest first where one starts another. The
/// page the sound is on says that already.
const PREFIXES: [&str; 14] = [
    "SFX_HUD_",
    "SFX_MINI_",
    "MENU_SFX_",
    "SFX_",
    "CHALLENGE_SOUND_",
    "TOY_FIELD_SOUND_",
    "MARIO_SOUND_",
    "CASTLE_SOUND_",
    "PALACE_SOUND_",
    "YOSHI_SOUND_",
    "PEACH_SOUND_",
    "DK_SOUND_",
    "VOICE_",
    "SOUND_GROUP_",
];

impl Effect {
    /// The name in plain words: `SFX_CROWD_BUILD_UP` is "Crowd build up".
    pub fn label(&self) -> String {
        // the developers' short labels for the voices say little on their own
        match self.symbol.as_str() {
            "VOICE_POWER_UP_PITCHER" => "Power up, pitching".into(),
            "VOICE_POWER_UP_BATTER" => "Power up, batting".into(),
            "VOICE_SWING_WIDE" => "Swings wide".into(),
            "VOICE_RELEASE_FAST" => "Strong throw".into(),
            "VOICE_RELEASE_G_FAST" => "Perfect pitch".into(),
            "VOICE_NO_1" => "Wins".into(),
            "VOICE_MAX_SWING_OUT" => "Max swing, out".into(),
            "VOICE_LOSE" => "Loses".into(),
            "VOICE_DEAD_BALL" => "Hurt".into(),
            "VOICE_FIRE_BALL" => "On fire".into(),
            s => plain(s),
        }
    }
}

/// A name of the source in plain words.
fn plain(symbol: &str) -> String {
    let rest = PREFIXES
        .iter()
        .find_map(|p| symbol.strip_prefix(p))
        .unwrap_or(symbol);
    let words: Vec<String> = rest
        .split('_')
        .enumerate()
        .map(|(i, w)| match w {
            "DK" => "DK".into(),
            "BOWSERJR" => "Bowser Jr.".into(),
            "BABYMARIO" => "Baby Mario".into(),
            "BABYLUIGI" => "Baby Luigi".into(),
            "KINGBOO" => "King Boo".into(),
            "DRYBONES" => "Dry Bones".into(),
            "SHYGUY" => "Shy Guy".into(),
            "MONTY" => "Monty Mole".into(),
            "BRO" => "Hammer Bro".into(),
            "MARIO" | "LUIGI" | "PEACH" | "DAISY" | "WARIO" | "WALUIGI" | "DIDDY" | "DIXIE"
            | "YOSHI" | "BIRDO" | "BOWSER" | "PIANTA" | "NOKI" | "TOADSWORTH" | "TOAD"
            | "TOADETTE" | "BOO" | "PETEY" | "GOOMBA" | "PARAGOOMBA" | "KOOPA" | "PARATROOPA"
            | "MAGIKOOPA" => w[..1].to_string() + &w[1..].to_lowercase(),
            _ if i == 0 => w[..w.len().min(1)].to_string() + &w[w.len().min(1)..].to_lowercase(),
            _ => w.to_lowercase(),
        })
        .collect();
    words.join(" ")
}

/// What a sound group is for, by its id. `practice` is true for the file that Practice loads,
/// which has a group 28 of its own. The characters and stadiums go by their own names.
pub fn group(id: u16, practice: bool) -> Option<String> {
    Some(match id {
        28 if practice => "Practice".into(),
        28 => "Matches and minigames".into(),
        30 => "Common sounds".into(),
        49 => "Challenge Mode".into(),
        51 => "Minigames".into(),
        53 => "Title screen".into(),
        _ => plain(names().groups.get(&id)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "
typedef enum _SOUND_GROUP {
    SOUND_GROUP_STADIUM_DK = SOUND_GROUP_ID(1), // sounds 1 to 15
    SOUND_GROUP_VOICE_LUIGI = SOUND_GROUP_ID(26), // sounds 311 to 323
    SOUND_GROUP_VOICE_MARIO = SOUND_GROUP_ID(27), // sounds 324 to 336
    SOUND_GROUP_MENU = SOUND_GROUP_ID(30), // sounds 439 to 451, always loaded
    SOUND_GROUP_CHALLENGE = SOUND_GROUP_ID(49), // sounds 644 to 712
    SOUND_GROUP_TITLE = SOUND_GROUP_ID(53), // sounds 791 and 792
} SOUND_GROUP;
typedef enum _SOUND_FILE {
    SOUND_FILE_MENU = 0,             // SOUND_GROUP_MENU
} SOUND_FILE;
typedef enum _SFX_MATCH {
    SFX_BUNT = SOUND_ID(339),
    SFX_BOBBLE = SOUND_ID(367), // a fielder bobbles the ball; probable
    SFX_BALL_CAUGHT = SOUND_ID(364), // probable
} SFX_MATCH;
typedef enum _VOICE {
    VOICE_HAPPY = 0, // good contact
    VOICE_COUNT = 13
} VOICE;
typedef enum _DK_SOUND {
    DK_SOUND_BARREL_BREAK = 3,
} DK_SOUND;
typedef enum _CHALLENGE_SOUND {
    CHALLENGE_SOUND_LOSS_BOWSERJR = 51,
} CHALLENGE_SOUND;
";

    #[test]
    fn reads_the_header() {
        let n = SoundNames::parse(HEADER).unwrap();
        assert_eq!(n.groups.len(), 6);
        let ids: Vec<u16> = n.effects.keys().copied().collect();
        assert_eq!(ids, [4, 311, 324, 339, 364, 367, 695]);
        assert_eq!(n.effects[&324].symbol, "VOICE_HAPPY");
        assert_eq!(n.effects[&367].note, "a fielder bobbles the ball");
        assert!(n.effects[&367].probable && n.effects[&364].probable);
        assert!(!n.effects[&339].probable);
        assert!(n.effects[&364].note.is_empty());
    }

    #[test]
    fn names_in_plain_words() {
        assert_eq!(plain("SFX_CROWD_BUILD_UP"), "Crowd build up");
        assert_eq!(plain("CHALLENGE_SOUND_LOSS_BOWSERJR"), "Loss Bowser Jr.");
        assert_eq!(plain("SFX_MINI_COIN_BAG_OPEN"), "Coin bag open");
        assert_eq!(plain("DK_SOUND_BARREL_BREAK"), "Barrel break");
        assert_eq!(plain("VOICE_STRUCK_OUT"), "Struck out");
    }
}
