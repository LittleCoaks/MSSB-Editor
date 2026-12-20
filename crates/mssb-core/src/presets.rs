//! Port of zzzzdat/presets.py.
//!
//! The character stat table and preset line-ups: the first file game.rel
//! loads (`rosterFileDescriptorGame`, 18,144 bytes).
//!
//! Two tables, worked out from the data with the decomp's struct for the rows:
//!
//! * **54 `CharacterStats` rows** of 0xA0 bytes, one per character in roster
//!   order (include/game/character_stats.h): a 0x3B-byte stat block, a 54-byte
//!   chemistry table (one byte per other character, roster order), three spare
//!   bytes and 22 spare shorts. game.rel copies nine of them into `inMemRoster`
//!   for each team in play, so this is where a character's pitching, batting,
//!   running and fielding numbers, star abilities and chemistry live.
//! * **528 line-up records** of 18 bytes at 0x21C0: nine character ids
//!   (0xFF = empty) then nine bytes that are always 0x0A. The first 481 are
//!   blank; the 48 that follow come in groups of four per captain, in the
//!   challenge-mode captain order (Mario, Peach, Wario, DK, Yoshi, Bowser, then
//!   Luigi, Daisy, Waluigi, Diddy, Birdo, Bowser Jr.): the captain's full nine,
//!   a shorter squad or two, the captain alone, and an empty one (all 0xFF). Which menu reads them is
//!   not known from code; the contents are the game's starting teams.

use anyhow::{anyhow, Result};
use serde::Serialize;

use crate::chars;

pub const ROW: usize = 0xA0;
pub const ROWS: usize = chars::SLOTS;
pub const STATS_SIZE: usize = ROW * ROWS; // 0x21C0
pub const LINEUP: usize = 18;
pub const LINEUPS: usize = 528;
pub const SIZE: usize = STATS_SIZE + LINEUP * LINEUPS; // 18144

pub const FIELDING_ABILITIES: [&str; 16] = [
    "wall splat",
    "wall jump",
    "clamber",
    "sliding catch",
    "laser",
    "quick throw",
    "super jump",
    "magical catch",
    "tongue catch",
    "suction",
    "super catch",
    "ball dash",
    "body check",
    "super curve",
    "unassigned",
    "unassigned 2",
];

/// CHARACTER_CLASS in the decomp.
pub fn class_name(class: u8) -> String {
    match class {
        0 => "balance".to_string(),
        1 => "power".to_string(),
        2 => "speed".to_string(),
        3 => "technique".to_string(),
        n => n.to_string(),
    }
}

/// The u8 fields of the stat block (name, offset), in Python's order.
pub const FIELDS: [(&str, usize); 26] = [
    ("curve_ball_speed", 0x00),
    ("fast_ball_speed", 0x01),
    ("cursed_ball", 0x02),
    ("curve", 0x03),
    ("curve_control", 0x04),
    ("fielding_arm", 0x26),
    ("batting_stance", 0x27),
    ("slap_contact", 0x28),
    ("charge_contact", 0x29),
    ("slap_power", 0x2A),
    ("charge_power", 0x2B),
    ("bunting_contact", 0x2C),
    ("trajectory_push_pull", 0x2D),
    ("trajectory_high_low", 0x2E),
    ("speed", 0x2F),
    ("throwing_arm", 0x30),
    ("character_class", 0x31),
    ("weight", 0x32),
    ("captain", 0x33),
    ("captain_star_hit_pitch", 0x34),
    ("star_swing", 0x35),
    ("star_pitch", 0x36),
    ("batting_bar", 0x37),
    ("pitching_bar", 0x38),
    ("running_bar", 0x39),
    ("fielding_bar", 0x3A),
];

/// One stat row, with the same keys the Python dict had.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Player {
    pub char_id: i16,
    pub name: String,
    pub curve_ball_speed: u8,
    pub fast_ball_speed: u8,
    pub cursed_ball: u8,
    pub curve: u8,
    pub curve_control: u8,
    pub fielding_arm: u8,
    pub batting_stance: u8,
    pub slap_contact: u8,
    pub charge_contact: u8,
    pub slap_power: u8,
    pub charge_power: u8,
    pub bunting_contact: u8,
    pub trajectory_push_pull: u8,
    pub trajectory_high_low: u8,
    pub speed: u8,
    pub throwing_arm: u8,
    pub character_class: u8,
    pub weight: u8,
    pub captain: u8,
    pub captain_star_hit_pitch: u8,
    pub star_swing: u8,
    pub star_pitch: u8,
    pub batting_bar: u8,
    pub pitching_bar: u8,
    pub running_bar: u8,
    pub fielding_bar: u8,
    pub fielding_flags: u32,
    pub fielding_abilities: Vec<&'static str>,
    pub class_name: String,
    pub chemistry: Vec<u8>,
    pub spare: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Lineup {
    pub n: usize,
    pub members: Vec<u8>,
    pub tail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Parsed {
    pub stats: Vec<Player>,
    pub lineups: Vec<Lineup>,
    pub names: Vec<&'static str>,
    pub abilities: Vec<&'static str>,
    pub fields: Vec<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub rows: usize,
    pub lineups: usize,
}

/// Python slice semantics: out-of-range bounds clamp.
fn sl(b: &[u8], a: usize, e: usize) -> &[u8] {
    let a = a.min(b.len());
    let e = e.min(b.len()).max(a);
    &b[a..e]
}

/// Python `data[i]`: an error when out of range.
fn at(b: &[u8], i: usize) -> Result<u8> {
    b.get(i)
        .copied()
        .ok_or_else(|| anyhow!("index {i} out of range"))
}

/// Python `struct.unpack_from(">h", b, off)`.
fn be_i16(b: &[u8], off: usize) -> Result<i16> {
    match (b.get(off), b.get(off + 1)) {
        (Some(&x), Some(&y)) => Ok(i16::from_be_bytes([x, y])),
        _ => Err(anyhow!("struct.unpack_from: short buffer at {off:#x}")),
    }
}

/// Python `struct.unpack_from(">I", b, off)`.
fn be_u32(b: &[u8], off: usize) -> Result<u32> {
    match b.get(off..off + 4) {
        Some(s) => Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]])),
        None => Err(anyhow!("struct.unpack_from: short buffer at {off:#x}")),
    }
}

/// True when the bytes are the roster file: exact size, and each row's id is its own index.
pub fn is_roster(data: &[u8]) -> bool {
    if data.len() != SIZE {
        return false;
    }
    (0..ROWS).all(|p| be_i16(data, p * ROW + 0x24).ok() == Some(p as i16))
}

/// Decodes one 0xA0-byte stat row. Errors where Python raises (a short row).
pub fn player(row: &[u8]) -> Result<Player> {
    let cid = be_i16(row, 0x24)?;
    let name = if (0..chars::SLOTS as i16).contains(&cid) {
        chars::SLOT_NAMES[cid as usize].to_string()
    } else {
        "(none)".to_string()
    };
    let f = |off: usize| at(row, off);
    let flags = be_u32(row, 0x20)?;
    let abilities = FIELDING_ABILITIES
        .iter()
        .enumerate()
        .filter(|(i, _)| (flags >> *i) & 1 == 1)
        .map(|(_, n)| *n)
        .collect();
    let class = f(0x31)?;
    Ok(Player {
        char_id: cid,
        name,
        curve_ball_speed: f(0x00)?,
        fast_ball_speed: f(0x01)?,
        cursed_ball: f(0x02)?,
        curve: f(0x03)?,
        curve_control: f(0x04)?,
        fielding_arm: f(0x26)?,
        batting_stance: f(0x27)?,
        slap_contact: f(0x28)?,
        charge_contact: f(0x29)?,
        slap_power: f(0x2A)?,
        charge_power: f(0x2B)?,
        bunting_contact: f(0x2C)?,
        trajectory_push_pull: f(0x2D)?,
        trajectory_high_low: f(0x2E)?,
        speed: f(0x2F)?,
        throwing_arm: f(0x30)?,
        character_class: class,
        weight: f(0x32)?,
        captain: f(0x33)?,
        captain_star_hit_pitch: f(0x34)?,
        star_swing: f(0x35)?,
        star_pitch: f(0x36)?,
        batting_bar: f(0x37)?,
        pitching_bar: f(0x38)?,
        running_bar: f(0x39)?,
        fielding_bar: f(0x3A)?,
        fielding_flags: flags,
        fielding_abilities: abilities,
        class_name: class_name(class),
        chemistry: sl(row, 0x3B, 0x3B + chars::SLOTS).to_vec(),
        spare: [sl(row, 0x05, 0x20), sl(row, 0x71, ROW)]
            .concat()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    })
}

/// The 54 stat rows. Errors where Python raises (a short file).
pub fn stats(data: &[u8]) -> Result<Vec<Player>> {
    (0..ROWS)
        .map(|p| player(sl(data, p * ROW, (p + 1) * ROW)))
        .collect()
}

/// The filled line-up records. Blank records (all zero bytes, or past the end of the data) are skipped.
pub fn lineups(data: &[u8]) -> Vec<Lineup> {
    let mut out = Vec::new();
    for n in 0..LINEUPS {
        let o = STATS_SIZE + n * LINEUP;
        let r = sl(data, o, o + LINEUP);
        if !r.iter().any(|&b| b != 0) {
            continue;
        }
        out.push(Lineup {
            n,
            members: r.iter().take(9).copied().filter(|&x| x != 0xFF).collect(),
            tail: sl(r, 9, r.len())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
        });
    }
    out
}

pub fn parse(data: &[u8]) -> Result<Parsed> {
    Ok(Parsed {
        stats: stats(data)?,
        lineups: lineups(data),
        names: chars::SLOT_NAMES.to_vec(),
        abilities: FIELDING_ABILITIES.to_vec(),
        fields: FIELDS.iter().map(|(f, _)| *f).collect(),
    })
}

pub fn summary(data: &[u8]) -> Summary {
    Summary {
        rows: ROWS,
        lineups: lineups(data).len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> Vec<u8> {
        let mut out = vec![0u8; SIZE];
        for cid in 0..chars::SLOTS {
            let o = cid * ROW;
            out[o] = (100 + cid) as u8; // curve ball speed
            out[o + 0x20..o + 0x24].copy_from_slice(&(0x0Au32).to_be_bytes());
            out[o + 0x24..o + 0x26].copy_from_slice(&(cid as i16).to_be_bytes());
            out[o + 0x31] = (cid % 4) as u8;
            for (k, b) in out[o + 0x3B..o + 0x3B + chars::SLOTS]
                .iter_mut()
                .enumerate()
            {
                *b = k as u8;
            }
        }
        let o = STATS_SIZE + 481 * LINEUP;
        out[o..o + LINEUP].copy_from_slice(&[
            0, 1, 0x12, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 10, 10, 10, 10, 10, 10, 10, 10, 10,
        ]);
        out
    }

    #[test]
    fn parse_synthetic_roster() {
        let data = file();
        assert!(is_roster(&data));
        // test_presets.py also checks that identify names it a roster with {rows: 54, lineups: 1}.
        let fi = crate::formats::identify(&data).expect("identify");
        assert_eq!(fi.kind, "roster");
        let r = fi.roster.expect("roster");
        assert_eq!((r.rows, r.lineups), (54, 1));
        assert_eq!(
            summary(&data),
            Summary {
                rows: 54,
                lineups: 1
            }
        );
        let d = parse(&data).unwrap();
        let m = &d.stats[0];
        assert_eq!(m.name, "Mario");
        assert_eq!(m.curve_ball_speed, 100);
        assert_eq!(m.fielding_abilities, vec!["wall jump", "sliding catch"]);
        assert_eq!(d.stats[2].class_name, "speed");
        assert_eq!(d.stats[3].class_name, "technique");
        assert_eq!(d.stats[53].chemistry[53], 53);
        assert_eq!(
            d.lineups,
            vec![Lineup {
                n: 481,
                members: vec![0, 1, 0x12],
                tail: "0a".repeat(9)
            }]
        );
    }

    #[test]
    fn wrong_size_or_ids() {
        let data = file();
        assert!(!is_roster(&data[..SIZE - 1]));
        let mut bad = data.clone();
        bad[0x24..0x26].copy_from_slice(&7i16.to_be_bytes());
        assert!(!is_roster(&bad));
    }

    #[test]
    fn short_row_is_an_error_not_a_panic() {
        assert!(player(&[0u8; 0x10]).is_err());
        assert!(parse(&[0u8; 0x30]).is_err());
    }
}
