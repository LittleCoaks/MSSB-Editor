//! Port of zzzzdat/chars.py.
//!
//! The character tables in main.dol.
//!
//! The addresses below are the US build's (GYQE01). Every other version has the
//! same tables holding the same values, at different addresses; `layout.py` finds
//! them in whatever DOL is open and rewrites the constants here, so treat them as
//! the defaults rather than as fixed facts.
//!
//! Two 16-byte descriptor tables describe every playable character:
//!
//! * **Sub-files table** at 0x800F1D78 (DOL file offset 0xEED78): 54 slots x 19
//!   tracks, index = slot * 19 + track. Track 0 is the character's model pack
//!   (`<name>00.gpc`), track 1 a low-detail copy of the same model (about half
//!   the triangles, for distant cameras), tracks 2..18 the animation banks. Every slot has its own copies. Offsets are absolute in
//!   ZZZZ.dat.
//! * **Master descriptors** at 0x800EFD38 (DOL file offset 0xECD38): 516 entries
//!   whose offsets are relative to the ARAM chunk at 0x1A15E800. Entry ranges:
//!
//!   - 0..32: the 33 distinct body models (colour variants share one)
//!   - 33..53: 21 texture sets, one per colour-variant slot
//!   - 54..431: 7 sub-items per slot: right hand, left hand, bat, alt bat,
//!     batting grip, pitching grip, catching grip
//!   - 432..485: per-slot rig / animation set
//!   - 486..515: shared items
//! * **Slot table** at 0x800F73B8: one u16 per slot, `model << 8 | textureSet`,
//!   where model indexes the 33 body models (master entries 0..32) and
//!   textureSet the 21 recolour sets (master entries 33..53, 0xFF = none). This
//!   is what makes a colour variant: the same model with another texture set.
//! * **Hand table** at 0x800F5D98: 320 descriptors, six per slot, indexed
//!   through the u16 table at 0x800EEAAC (`glove_va()`, value = slot * 6):
//!   left hand, right hand, left glove, right glove, then the same two hands
//!   again. The two hand copies differ only in their last section, the
//!   hand-pose event track (21 entries = batting for the first pair, 28 =
//!   pitching for the second), so `animateModelArmsGlovesBats` picks the pair
//!   for the situation. Goomba, Paragoomba and Petey have bat models in the
//!   hand slots. The per-slot sub-items 4..6 in the master table are the same
//!   event-track sections on their own (batting, pitching, catching).
//! * **Event-track sets** at 0x800EEB18: one s16 per slot, an id 0..28 into
//!   the 29 shared master items 486+ (also mirrored outside ARAM in the table
//!   at 0x800F71D8), colour variants sharing one; -1 for Boo, King Boo, Shy Guy
//!   and Petey. `fn_80021ADC` loads the set for a player from either copy, in
//!   the model setup path that also calls `animateModelArmsGlovesBats`.
//!   Every record (sub-items and shared) has the same layout: u32 count, 0x28,
//!   end of the offset table, 6, 30, 16, then `count` u32 offsets to entries
//!   of u16 (total frames, key count, flags, then (code, frame) pairs). A code's
//!   high byte is a channel in tens (0x64 = 100 selects a hand pose; 0x3c, 0x32,
//!   0x28, 0x1e also occur) and its low byte the value. The frame word carries a
//!   marker in its high byte: measured over every character, 0x80 falls at the
//!   middle of nearly every swing (bat contact), 0x50 a third into pitches (the
//!   release), 0x40 two thirds into catches (the catch) and after pitch release,
//!   0x60 late in pitches (follow-through), 0x20 on the last frame, 0x01..0x06 in
//!   the first frames, 0xff at frame 0 (unset).
//! * **Sub-file names**: debug.rel keeps the development paths: each base
//!   character was `char/ninNN/` (NN = base slot) holding `model0.dat`,
//!   `model1.dat` and the 17 banks `motb, motr, motf, motp, motc, mote, moto,
//!   motbs, motbt, motrt, motrm, motfm, motrtoy, motes, motem, motec, motpm`
//!   in track order (the debug menu labels the categories Batter, Runner,
//!   Fielder, Pitcher, Catcher, Dir, Other); colour-variant slots only had the
//!   two model files.
//! * **Character ids**: the game numbers the 32 base characters separately from
//!   the roster; `findCharacterID` (0x800698F8) maps a slot to its id through
//!   the table at 0x80108DB8 (id -> base slot) and folds colour variants onto
//!   their base. game.rel then loads the voice group `gid_by_id[id]` from its
//!   own byte table (.data + 0x8148) when a character enters play. The u16
//!   tables at 0x800EEAAC and 0x800EEB18 are something else (not sound).
//!
//! The slot order below is the game's roster order, confirmed from the model
//! names embedded in each slot's track-0 pack and from the community's
//! "First Found" names (which list the slots in order). The body-model and
//! texture-set mappings come from the slot table (they also match the texture
//! layouts). Note the table's own quirk: the Hammer Bro slot uses texture set
//! 47 while the Fire Bro slot uses the HB model's built-in textures. DrSeil's toolkit (github.com/DrSeil/mssb-dtk,
//! feat/character-cloning-texture-decoupling) first documented the tables but
//! lists the slots in a different order and assumes one body model per slot.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::LazyLock;

use anyhow::{anyhow, Result};
use serde::Serialize;

static SUBFILES_VA: AtomicU64 = AtomicU64::new(0x800F1D78);
/// The address of the table in this build (the US value until `layout::use_layout`).
pub fn subfiles_va() -> u64 {
    SUBFILES_VA.load(Relaxed)
}
static MASTER_VA: AtomicU64 = AtomicU64::new(0x800EFD38);
/// The address of the table in this build (the US value until `layout::use_layout`).
pub fn master_va() -> u64 {
    MASTER_VA.load(Relaxed)
}
static GLOVE_VA: AtomicU64 = AtomicU64::new(0x800EEAAC);
/// The address of the table in this build (the US value until `layout::use_layout`).
pub fn glove_va() -> u64 {
    GLOVE_VA.load(Relaxed)
}
pub const CHARACTER_ID_VA: u64 = 0x80108DB8;
/// character id -> base slot (the DOL table findCharacterID walks)
pub const ID_BASE_SLOT: [u8; 32] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 24, 27, 28, 33,
    37, 38, 39, 40, 41, 48,
];
/// character id -> MusyX voice group (game.rel .data + 0x8148)
pub const ID_VOICE_GROUP: [u8; 32] = [
    27, 26, 25, 24, 23, 22, 21, 20, 19, 18, 17, 16, 15, 14, 13, 12, 11, 10, 35, 7, 9, 33, 34, 8,
    48, 46, 39, 47, 50, 37, 36, 38,
];

/// Slot -> character id. Built as in Python: each base slot's id, then the colour variants
/// that share a base slot's id (`setdefault`, so a slot already mapped keeps its id).
pub static CHARACTER_ID: LazyLock<[usize; SLOTS]> = LazyLock::new(|| {
    let mut slot_id: BTreeMap<usize, usize> = BTreeMap::new();
    for (cid, &slot) in ID_BASE_SLOT.iter().enumerate() {
        slot_id.insert(slot as usize, cid);
    }
    let groups: [(usize, &[usize]); 9] = [
        (12, &[12, 42]),
        (13, &[13, 29, 30, 31, 32]),
        (16, &[16, 44, 45, 46, 47]),
        (20, &[20, 43]),
        (21, &[21, 22, 23]),
        (22, &[24, 25, 26]),
        (24, &[33, 34, 35, 36]),
        (30, &[48, 49, 50, 51]),
        (32, &[27, 52, 53]),
    ];
    for (_, slots) in groups {
        let Some(&first) = slots.first() else {
            continue;
        };
        let Some(&cid) = slot_id.get(&first) else {
            continue;
        };
        for &s in &slots[1..] {
            slot_id.entry(s).or_insert(cid);
        }
    }
    // Every slot 0..54 is in the map (checked by the tests); a missing one is a table bug.
    std::array::from_fn(|s| {
        *slot_id
            .get(&s)
            .expect("chars: every slot has a character id")
    })
});

/// Slot -> MusyX voice group.
pub static VOICE_GROUP: LazyLock<[u8; SLOTS]> =
    LazyLock::new(|| std::array::from_fn(|s| ID_VOICE_GROUP[CHARACTER_ID[s]]));

/// Voice group -> the slots that use it, in slot order.
pub static VOICE_SLOTS: LazyLock<BTreeMap<u8, Vec<usize>>> = LazyLock::new(|| {
    let mut out: BTreeMap<u8, Vec<usize>> = BTreeMap::new();
    for (s, &g) in VOICE_GROUP.iter().enumerate() {
        out.entry(g).or_default().push(s);
    }
    out
});

static ARAM_CHUNK: AtomicU64 = AtomicU64::new(0x1A15E800);
/// The address of the table in this build (the US value until `layout::use_layout`).
pub fn aram_chunk() -> u64 {
    ARAM_CHUNK.load(Relaxed)
}
pub const SLOTS: usize = 54;
pub const TRACKS: usize = 19;
static MASTER_ENTRIES: AtomicUsize = AtomicUsize::new(516);
/// The address of the table in this build (the US value until `layout::use_layout`).
pub fn master_entries() -> usize {
    MASTER_ENTRIES.load(Relaxed)
}
pub const MODELS: usize = 33;
pub const ITEMS_BASE: usize = 54;
pub const RIGS_BASE: usize = 432;
pub const SHARED_BASE: usize = 486;

pub const SLOT_NAMES: [&str; SLOTS] = [
    "Mario",
    "Luigi",
    "Donkey Kong",
    "Diddy Kong",
    "Peach",
    "Daisy",
    "Yoshi",
    "Baby Mario",
    "Baby Luigi",
    "Bowser",
    "Wario",
    "Waluigi",
    "Koopa Troopa (red)",
    "Toad (red)",
    "Boo",
    "Toadette",
    "Shy Guy (red)",
    "Birdo",
    "Monty Mole",
    "Bowser Jr.",
    "Paratroopa (red)",
    "Pianta (blue)",
    "Pianta (red)",
    "Pianta (yellow)",
    "Noki (blue)",
    "Noki (red)",
    "Noki (green)",
    "Hammer Bro",
    "Toadsworth",
    "Toad (blue)",
    "Toad (yellow)",
    "Toad (green)",
    "Toad (purple)",
    "Magikoopa (blue)",
    "Magikoopa (red)",
    "Magikoopa (green)",
    "Magikoopa (yellow)",
    "King Boo",
    "Petey Piranha",
    "Dixie Kong",
    "Goomba",
    "Paragoomba",
    "Koopa Troopa (green)",
    "Paratroopa (green)",
    "Shy Guy (blue)",
    "Shy Guy (yellow)",
    "Shy Guy (green)",
    "Shy Guy (black)",
    "Dry Bones (gray)",
    "Dry Bones (green)",
    "Dry Bones (red)",
    "Dry Bones (blue)",
    "Fire Bro",
    "Boomerang Bro",
];

static SLOT_TABLE_VA: AtomicU64 = AtomicU64::new(0x800F73B8);
/// The address of the table in this build (the US value until `layout::use_layout`).
pub fn slot_table_va() -> u64 {
    SLOT_TABLE_VA.load(Relaxed)
}
/// the slot table as shipped: model << 8 | texture set (0xFF = the model's own textures)
pub const SLOT_TABLE: [u16; SLOTS] = [
    0x00FF, 0x01FF, 0x02FF, 0x03FF, 0x04FF, 0x05FF, 0x06FF, 0x07FF, 0x08FF, 0x09FF, 0x0AFF, 0x0BFF,
    0x0CFF, 0x0DFF, 0x0EFF, 0x0FFF, 0x10FF, 0x11FF, 0x12FF, 0x13FF, 0x14FF, 0x15FF, 0x152B, 0x152C,
    0x16FF, 0x162D, 0x162E, 0x202F, 0x17FF, 0x0D22, 0x0D23, 0x0D24, 0x0D25, 0x18FF, 0x1831, 0x1832,
    0x1833, 0x19FF, 0x1AFF, 0x1BFF, 0x1CFF, 0x1DFF, 0x0C21, 0x142A, 0x1026, 0x1027, 0x1028, 0x1029,
    0x1EFF, 0x1E34, 0x1FFF, 0x1E35, 0x20FF, 0x2030,
];

/// slot -> body model (master entries 0..32), from SLOT_TABLE.
pub const SLOT_MODEL: [u8; SLOTS] = {
    let mut out = [0u8; SLOTS];
    let mut i = 0;
    while i < SLOTS {
        out[i] = (SLOT_TABLE[i] >> 8) as u8;
        i += 1;
    }
    out
};

/// slot -> texture set (master entries 33..53); None = the model's own textures (0xFF).
pub const SLOT_TEXTURE_SET: [Option<u8>; SLOTS] = {
    let mut out: [Option<u8>; SLOTS] = [None; SLOTS];
    let mut i = 0;
    while i < SLOTS {
        let v = (SLOT_TABLE[i] & 0xFF) as u8;
        if v != 0xFF {
            out[i] = Some(v);
        }
        i += 1;
    }
    out
};

/// texture set -> slot that uses it (later slots win, as in Python)
pub static TEXTURE_SET_SLOT: LazyLock<BTreeMap<u8, usize>> = LazyLock::new(|| {
    let mut out = BTreeMap::new();
    for (s, t) in SLOT_TEXTURE_SET.iter().enumerate() {
        if let Some(t) = t {
            out.insert(*t, s);
        }
    }
    out
});

/// body model index -> the slots that use it. The first has the model's own textures when any does.
pub static MODEL_SLOTS: LazyLock<BTreeMap<u8, Vec<usize>>> = LazyLock::new(|| {
    let mut out: BTreeMap<u8, Vec<usize>> = BTreeMap::new();
    for (s, &m) in SLOT_MODEL.iter().enumerate() {
        out.entry(m).or_default().push(s);
    }
    for slots in out.values_mut() {
        slots.sort_by_key(|&s| (SLOT_TEXTURE_SET[s].is_some(), s));
    }
    out
});

/// Slots that share this slot's body model (itself first). None for a slot out of range.
pub fn variants_of(slot: usize) -> Option<Vec<usize>> {
    if slot >= SLOTS {
        return None;
    }
    let slots = MODEL_SLOTS.get(&SLOT_MODEL[slot])?;
    let mut out = vec![slot];
    out.extend(slots.iter().copied().filter(|&s| s != slot));
    Some(out)
}

/// The role name of a sub-file track (`TRACK_NAMES` in Python).
pub fn track_name(track: usize) -> Option<String> {
    match track {
        0 => Some("model".to_string()),
        1 => Some("low-detail model".to_string()),
        t if t < TRACKS => Some(format!("animations {}", t - 1)),
        _ => None,
    }
}

/// The development file name of each sub-file track (from debug.rel's path list, char/ninNN/<name>.dat)
pub const TRACK_FILES: [&str; TRACKS] = [
    "model0", "model1", "motb", "motr", "motf", "motp", "motc", "mote", "moto", "motbs", "motbt",
    "motrt", "motrm", "motfm", "motrtoy", "motes", "motem", "motec", "motpm",
];
pub const SUB_ITEM_NAMES: [&str; 7] = [
    "left hand",
    "right hand",
    "left glove",
    "right glove",
    "batting hand-pose track",
    "pitching hand-pose track",
    "catching hand-pose track",
];
/// Slots with animations that the European release's code points at the file for the frame rate
/// each time it starts (applyVideoRate in the decomp).
pub const REPOINTED_BY_RATE: [usize; 10] = [6, 10, 12, 20, 24, 25, 26, 38, 42, 43];
static HAND_TABLE_VA: AtomicU64 = AtomicU64::new(0x800F5D98);
/// The address of the table in this build (the US value until `layout::use_layout`).
pub fn hand_table_va() -> u64 {
    HAND_TABLE_VA.load(Relaxed)
}
pub const HAND_TABLE_ROLES: [&str; 6] = [
    "left hand (batting)",
    "right hand (batting)",
    "left glove",
    "right glove",
    "left hand (pitching)",
    "right hand (pitching)",
];
static EVENT_SET_VA: AtomicU64 = AtomicU64::new(0x800EEB18);
/// The address of the table in this build (the US value until `layout::use_layout`).
pub fn event_set_va() -> u64 {
    EVENT_SET_VA.load(Relaxed)
}
/// the event-track set each slot uses, as shipped (-1 = none); the same in every build
pub const EVENT_SETS: [i8; SLOTS] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, -1, 14, -1, 15, 16, 17, 18, 19, 19, 19, 20, 20,
    20, 21, 22, 13, 13, 13, 13, 23, 23, 23, 23, -1, -1, 25, 26, 27, 12, 18, -1, -1, -1, -1, 28, 28,
    28, 28, 21, 21,
];
/// the copy of the shared hand-pose event sets that lives outside the ARAM chunk
static EVENT_COPY_VA: AtomicU64 = AtomicU64::new(0x800F71D8);
/// The address of the table in this build (the US value until `layout::use_layout`).
pub fn event_copy_va() -> u64 {
    EVENT_COPY_VA.load(Relaxed)
}

/// 'Toad (red)' -> 'Toad'.
pub fn base_name(slot_name: &str) -> &str {
    slot_name.split(" (").next().unwrap_or(slot_name)
}

/// A descriptor's classification. Python returns a dict; `track` appears only for
/// sub-file descriptors and `slots` only for body models, so those keys are omitted otherwise.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Classification {
    pub table: &'static str,
    pub slot: Option<usize>,
    pub character: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<usize>,
    pub role: String,
    pub index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slots: Option<Vec<usize>>,
}

fn plain(table: &'static str, slot: usize, role: String, index: usize) -> Classification {
    Classification {
        table,
        slot: Some(slot),
        character: Some(SLOT_NAMES[slot]),
        track: None,
        role,
        index,
        slots: None,
    }
}

/// What a descriptor at DOL address `va` describes, or None.
///
/// Returns None where Python would raise a KeyError (a body model no slot uses).
pub fn classify(va: u64) -> Option<Classification> {
    if va >= subfiles_va()
        && va < subfiles_va() + (SLOTS * TRACKS * 16) as u64
        && (va - subfiles_va()).is_multiple_of(16)
    {
        let i = ((va - subfiles_va()) / 16) as usize;
        let (slot, track) = (i / TRACKS, i % TRACKS);
        return Some(Classification {
            table: "subfiles",
            slot: Some(slot),
            character: Some(SLOT_NAMES[slot]),
            track: Some(track),
            role: track_name(track)?,
            index: i,
            slots: None,
        });
    }
    if va >= master_va()
        && va < master_va() + (master_entries() * 16) as u64
        && (va - master_va()).is_multiple_of(16)
    {
        let i = ((va - master_va()) / 16) as usize;
        if i < MODELS {
            let slots = MODEL_SLOTS.get(&(i as u8))?;
            let slot = *slots.first()?;
            let shared = if slots.len() > 1 {
                let names: Vec<&str> = slots[1..].iter().map(|&s| SLOT_NAMES[s]).collect();
                format!(" (also {})", names.join(", "))
            } else {
                String::new()
            };
            return Some(Classification {
                table: "master",
                slot: Some(slot),
                character: Some(SLOT_NAMES[slot]),
                track: None,
                role: format!("body model (ARAM){shared}"),
                index: i,
                slots: Some(slots.clone()),
            });
        }
        if i < ITEMS_BASE {
            let slot = *TEXTURE_SET_SLOT.get(&(i as u8))?;
            return Some(plain("master", slot, "textures (ARAM)".to_string(), i));
        }
        if i < RIGS_BASE {
            let (slot, k) = ((i - ITEMS_BASE) / 7, (i - ITEMS_BASE) % 7);
            return Some(plain("master", slot, SUB_ITEM_NAMES[k].to_string(), i));
        }
        if i < SHARED_BASE {
            let slot = i - RIGS_BASE;
            return Some(plain("master", slot, "skeleton rig".to_string(), i));
        }
        return Some(Classification {
            table: "master",
            slot: None,
            character: None,
            track: None,
            role: format!("hand-pose event set {}", i - SHARED_BASE),
            index: i,
            slots: None,
        });
    }
    if va >= hand_table_va()
        && va < hand_table_va() + (SLOTS * 6 * 16) as u64
        && (va - hand_table_va()).is_multiple_of(16)
    {
        let i = ((va - hand_table_va()) / 16) as usize;
        let (slot, k) = (i / 6, i % 6);
        if slot < SLOTS {
            return Some(plain("hands", slot, HAND_TABLE_ROLES[k].to_string(), i));
        }
    }
    None
}

/// Parses a hex number the way Python's `int(s, 16)` does for the values used here.
///
/// `Err` where Python raises ValueError. `Ok(None)` for a valid number that is
/// negative or too big for u64; `classify` returns None for those anyway.
/// Python also accepts underscores between digits; this does not.
fn parse_hex_addr(s: &str) -> Result<Option<u64>> {
    let t = s.trim();
    let (neg, rest) = if let Some(r) = t.strip_prefix('-') {
        (true, r)
    } else {
        (false, t.strip_prefix('+').unwrap_or(t))
    };
    let digits = rest
        .strip_prefix("0x")
        .or_else(|| rest.strip_prefix("0X"))
        .unwrap_or(rest);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(anyhow!("invalid literal for int() with base 16: {s:?}"));
    }
    if neg {
        return Ok(None);
    }
    Ok(u64::from_str_radix(digits, 16).ok())
}

/// First character-table classification among an entry's references.
///
/// A reference is `dol:.data:<hex address> <label>`. Errors where Python raises (a
/// reference whose address is not hex).
pub fn classify_entry(refs: &[String]) -> Result<Option<Classification>> {
    for r in refs {
        if let Some(rest) = r.strip_prefix("dol:.data:") {
            let addr = rest.split(':').next().unwrap_or("");
            let addr = addr.split(' ').next().unwrap_or("");
            if let Some(va) = parse_hex_addr(addr)? {
                if let Some(c) = classify(va) {
                    return Ok(Some(c));
                }
            }
        }
    }
    Ok(None)
}

/// Community ("First Found ...") names -> slot, so files named that way land in the right character group.
pub const COMMUNITY_SLOTS: [(&str, usize); 54] = [
    ("Mario", 0),
    ("Luigi", 1),
    ("DK", 2),
    ("Diddy", 3),
    ("Peach", 4),
    ("Daisy", 5),
    ("Yoshi", 6),
    ("Baby Mario", 7),
    ("Baby Luigi", 8),
    ("Bowser", 9),
    ("Wario", 10),
    ("Waluigi", 11),
    ("Koopa(R)", 12),
    ("toad_r", 13),
    ("boo", 14),
    ("toadette", 15),
    ("shy_guy_r", 16),
    ("birdo", 17),
    ("monty", 18),
    ("bowser_jr", 19),
    ("paratroopa", 20),
    ("pianta_b", 21),
    ("pianta_r", 22),
    ("pianta_y", 23),
    ("Noki(B)", 24),
    ("Noki(R)", 25),
    ("Noki(G)", 26),
    ("Bro(H)", 27),
    ("Toadsworth", 28),
    ("Toad(B)", 29),
    ("Toad(Y)", 30),
    ("Toad(G)", 31),
    ("Toad(P)", 32),
    ("Magikoopa(B)", 33),
    ("Magikoopa(R)", 34),
    ("Magikoopa(G)", 35),
    ("Magikoopa(Y)", 36),
    ("King Boo", 37),
    ("Petey", 38),
    ("Dixie", 39),
    ("Goomba", 40),
    ("Paragoomba", 41),
    ("Koopa(G)", 42),
    ("Paratroopa(G)", 43),
    ("Shy Guy(B)", 44),
    ("Shy Guy(Y)", 45),
    ("Shy Guy(G)", 46),
    ("Shy Guy(Bk)", 47),
    ("Dry Bones(Gy)", 48),
    ("Dry Bones(G)", 49),
    ("Dry Bones(R)", 50),
    ("Dry Bones(B)", 51),
    ("Bro(F)", 52),
    ("Bro(B)", 53),
];

pub fn slot_from_community(name: &str) -> Option<usize> {
    let n = name.replace("First Found ", "");
    let n = n.trim();
    COMMUNITY_SLOTS
        .iter()
        .find(|(k, _)| *k == n)
        .map(|(_, s)| *s)
}

/// Points the tables at one build's addresses. Only `layout::use_layout` calls this.
#[allow(clippy::too_many_arguments)]
pub fn set_addresses(
    aram_chunk: u64,
    subfiles_va: u64,
    hand_table_va: u64,
    event_copy_va: u64,
    slot_table_va: u64,
    glove_va: u64,
    event_set_va: u64,
    master_va: u64,
    master_entries: usize,
) {
    ARAM_CHUNK.store(aram_chunk, Relaxed);
    SUBFILES_VA.store(subfiles_va, Relaxed);
    HAND_TABLE_VA.store(hand_table_va, Relaxed);
    EVENT_COPY_VA.store(event_copy_va, Relaxed);
    SLOT_TABLE_VA.store(slot_table_va, Relaxed);
    GLOVE_VA.store(glove_va, Relaxed);
    EVENT_SET_VA.store(event_set_va, Relaxed);
    MASTER_VA.store(master_va, Relaxed);
    MASTER_ENTRIES.store(master_entries, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_subfiles_master_and_hands() {
        let _g = crate::layout::test_lock();
        let c = classify(subfiles_va() + (27 * 19) as u64 * 16).unwrap();
        assert_eq!((c.table, c.slot, c.track), ("subfiles", Some(27), Some(0)));
        let c = classify(master_va() + (54 + 9 * 7 + 5) as u64 * 16).unwrap();
        assert_eq!(c.role, "pitching hand-pose track");
        assert_eq!(c.slot, Some(9));
        let c = classify(master_va() + (432 + 53) as u64 * 16).unwrap();
        assert_eq!((c.slot, c.role.as_str()), (Some(53), "skeleton rig"));
        assert!(classify(master_va() - 16).is_none());
    }

    #[test]
    fn classify_body_model_lists_sharers() {
        let _g = crate::layout::test_lock();
        // master entry 13 is Toad's model, shared by its colour variants
        let c = classify(master_va() + 13 * 16).unwrap();
        assert_eq!(c.slots.as_deref(), Some(&[13, 29, 30, 31, 32][..]));
        assert!(c.role.starts_with("body model (ARAM) (also "));
    }

    #[test]
    fn classify_entry_reads_dol_refs() {
        let _g = crate::layout::test_lock();
        let refs = vec![format!(
            "dol:.data:{:#x} CharacterFiles+0x10",
            subfiles_va() + 16
        )];
        let c = classify_entry(&refs).unwrap().unwrap();
        assert_eq!((c.slot, c.track), (Some(0), Some(1)));
        assert!(classify_entry(&["zzzz:1:2 x".to_string()])
            .unwrap()
            .is_none());
        assert!(classify_entry(&["dol:.data:zz x".to_string()]).is_err());
    }

    #[test]
    fn tables_are_consistent() {
        let _g = crate::layout::test_lock();
        assert!(SLOT_TABLE
            .iter()
            .all(|v| (v >> 8) < 33 && ((v & 0xFF) == 0xFF || (33..54).contains(&(v & 0xFF)))));
        assert_eq!(SLOT_TEXTURE_SET.iter().flatten().count(), 21);
        assert_eq!(TEXTURE_SET_SLOT.len(), 21);
        assert_eq!(variants_of(13).unwrap(), vec![13, 29, 30, 31, 32]);
        assert_eq!(variants_of(27).unwrap(), vec![27, 52, 53]);
        assert_eq!(SLOT_TEXTURE_SET[27], Some(47));
        assert_eq!(SLOT_TEXTURE_SET[52], None);
        assert!(variants_of(54).is_none());
        // model index within the 33 body models; recolour sets are the 21 after them
        assert!(SLOT_TABLE.iter().all(|&v| (v >> 8) < 33));
        assert!(SLOT_TABLE
            .iter()
            .filter(|&&v| v & 0xFF != 0xFF)
            .all(|&v| (33..54).contains(&(v & 0xFF))));
        let sets: std::collections::BTreeSet<u8> =
            SLOT_TEXTURE_SET.iter().flatten().copied().collect();
        assert_eq!(sets.len(), 21);
    }

    #[test]
    fn names_and_community() {
        let _g = crate::layout::test_lock();
        assert_eq!(base_name("Toad (red)"), "Toad");
        assert_eq!(base_name("Mario"), "Mario");
        assert_eq!(slot_from_community("First Found Toad(B)"), Some(29));
        assert_eq!(slot_from_community("  DK "), Some(2));
        assert_eq!(slot_from_community("nope"), None);
        assert_eq!(CHARACTER_ID[0], 0);
        // slot 27 is base slot ID_BASE_SLOT[23]; its colour variants 52 and 53 share that id
        assert_eq!(CHARACTER_ID[27], 23);
        assert_eq!(CHARACTER_ID[52], 23);
    }
}
