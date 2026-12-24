//! How large a stadium's and the characters' files can be.
//!
//! The game checks neither of the two places a stadium's file goes, and writes over whatever
//! follows:
//!
//! - When the stadium is picked, the menus copy the packed file to the end of audio memory,
//!   into a block of a fixed size (`loadStadiumFileAsync`).
//! - A match unpacks it into main memory, which also holds both teams.
//!
//! The characters' share of main memory goes by the largest file of each kind. A match sets
//! aside five times the largest model, for instance, so one larger character costs five times
//! what it grew by, and one that stays under the largest costs nothing ([`Mode::counts`]).
//!
//! The second limit was measured on the American disc in Dolphin. With the original characters a
//! match had room for a stadium of 2.90 to 3.14 MB, depending on the stadium and the teams, and
//! Toy Field's own mode for 2.45 MB. The limits here leave about 400 KB of that, since not
//! every team and scene was tried. Minigames and practice have more room than a match.
//! The counts were checked there too: a larger model in each mode, and a larger fielding
//! animation in a match. The menus and the challenge map have character files of their own,
//! which are not checked.
//!
//! Code that a decomp folder adds takes main memory too. It is counted once the folder has been
//! built.

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;

use anyhow::Result;

use crate::buffers::Files;
use crate::chars::{SLOTS, TRACKS};
use crate::edit::{edit_error, packed};
use crate::project::Project;
use crate::store::Store;

pub const PACKED: usize = 0xF_0000 - 0x2BC0;
const UNPACKED: usize = 2_500_000;
const TOY_FIELD: usize = 2_000_000;

/// The largest original file of each of a character's 19 kinds, which are the same in the
/// American, Japanese and European versions.
const LARGEST: [usize; TRACKS] = [
    153_396, 81_536, 491_952, 229_318, 456_356, 305_002, 20_982, 343_196, 641_464, 283_252,
    382_530, 183_478, 67_940, 260_650, 15_742, 83_074, 192_402, 128_226, 236_504,
];

/// What is played, by how it shares main memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Match,
    ToyField,
    Minigame,
    Practice,
}

const MODES: [Mode; 4] = [Mode::Match, Mode::ToyField, Mode::Minigame, Mode::Practice];

impl Mode {
    /// The mode a stadium's file is for.
    fn of(path: &str) -> Mode {
        if path.contains("toy_field") {
            Mode::ToyField
        } else if path.ends_with("_minigame.dat") {
            Mode::Minigame
        } else if path.ends_with("_practice.dat") {
            Mode::Practice
        } else {
            Mode::Match
        }
    }

    fn name(self) -> &'static str {
        match self {
            Mode::Match => "a match",
            Mode::ToyField => "Toy Field",
            Mode::Minigame => "a minigame",
            Mode::Practice => "practice",
        }
    }

    fn room(self) -> usize {
        match self {
            Mode::ToyField => TOY_FIELD,
            _ => UNPACKED,
        }
    }

    /// The kinds of character files the mode sets memory aside for, and how many times the
    /// largest one's size it takes (`allocMatchModelMemory`, `setupAnimationModelMemory`,
    /// `allocMatchAnimBanks`, `allocMinigameAnimBanks`, `allocToyFieldAnimBanks`).
    fn counts(self) -> &'static [(usize, usize)] {
        match self {
            Mode::Match => &[(0, 5), (1, 10), (2, 2), (3, 4), (4, 9), (5, 1), (6, 1)],
            Mode::ToyField => &[
                (0, 4),
                (1, 4),
                (2, 1),
                (4, 4),
                (14, 4),
                (15, 4),
                (16, 4),
                (18, 4),
            ],
            Mode::Minigame => &[(0, 4), (9, 1), (12, 4), (13, 4), (16, 4), (18, 4)],
            // its low-detail models have memory of a fixed size (`buffers.rs`)
            Mode::Practice => &[(0, 4), (4, 9), (6, 1), (10, 2), (11, 4), (18, 1)],
        }
    }
}

/// The largest file of one kind.
#[derive(Debug, Clone, Default, PartialEq)]
struct Largest {
    path: String,
    size: usize,
}

/// What the characters and added code take of main memory beyond the original game.
#[derive(Debug, Clone, Default)]
struct Taken {
    /// by kind
    largest: Vec<Largest>,
    /// `None` when it isn't known.
    code: Option<usize>,
}

fn up(n: usize) -> usize {
    n.div_ceil(32) * 32
}

impl Taken {
    /// By how much the files of a kind are larger than the originals.
    fn grown(&self, track: usize) -> usize {
        let size = self.largest.get(track).map_or(0, |l| l.size);
        up(size).saturating_sub(up(LARGEST[track]))
    }

    fn characters(&self, mode: Mode) -> usize {
        let all = mode.counts().iter();
        all.map(|&(track, n)| n * self.grown(track)).sum()
    }

    fn all(&self, mode: Mode) -> usize {
        self.characters(mode) + self.code.unwrap_or(0)
    }
}

/// Whether the file at `path` is a stadium, and not its props or the menu's pictures of them.
pub fn is_stadium(path: &str) -> bool {
    let name = path.strip_prefix("stadium/");
    name.is_some_and(|n| !n.contains('/') && n != "previews.dat")
}

fn number(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What is wrong with a stadium of these sizes in a game with these characters and code.
fn too_large(path: &str, packed: usize, unpacked: usize, taken: &Taken) -> Option<String> {
    if packed > PACKED {
        return Some(format!(
            "{path} would be too large packed: {} bytes, and the game has room for {}. Textures \
             usually take the most, so use fewer or smaller ones",
            number(packed),
            number(PACKED)
        ));
    }
    let mode = Mode::of(path);
    let more = taken.all(mode);
    let limit = mode.room().saturating_sub(more);
    if unpacked <= limit {
        return None;
    }
    let mut out = format!(
        "{path} would be too large unpacked: {} bytes, and the limit is {}",
        number(unpacked),
        number(limit)
    );
    if more > 0 {
        let by = match (taken.characters(mode), taken.code.unwrap_or(0)) {
            (_, 0) => "larger characters use",
            (0, _) => "added code uses",
            _ => "larger characters and added code use",
        };
        out += &format!(
            " ({} less than usual, because this game's {by} the same memory)",
            number(more)
        );
    }
    out += ". Use fewer triangles, or fewer or smaller textures";
    Some(out)
}

/// What is wrong with the characters beside a stadium that takes `park` bytes.
fn characters_too_large(mode: Mode, park: (&str, usize), taken: &Taken) -> Option<String> {
    let over = (park.1 + taken.all(mode)).saturating_sub(mode.room());
    let costs = mode.counts().iter();
    let costs = costs.map(|&(track, n)| (n * taken.grown(track), track, n));
    let (cost, track, n) = costs.max()?;
    if over == 0 || cost == 0 {
        return None;
    }
    let l = &taken.largest[track];
    let cut = up(over.div_ceil(n));
    let mut out = format!(
        "{} is too large for {}: {} bytes. The game sets aside {n} times the size of the largest \
         such file there",
        l.path,
        mode.name(),
        number(l.size),
    );
    let grown = taken.grown(track);
    if cut <= grown {
        out += &format!(
            ", and {} is {} bytes. Make it {} bytes smaller",
            park.0,
            number(park.1),
            number(cut)
        );
    } else {
        out += &format!(
            ". Even at its original size, {} bytes would be missing beside {}, which is {} bytes. \
             Make other files smaller too",
            number(over - cost),
            park.0,
            number(park.1)
        );
    }
    if (2..TRACKS).contains(&track) {
        out += ". An animation file gets smaller with fewer keys: move fewer bones, or let them \
                move more evenly";
    }
    match taken.code {
        None => {
            out += ". If this game has added code, that takes memory too and is not counted here";
        }
        Some(0) => {}
        Some(code) => out += &format!(". Added code takes {} bytes of the memory", number(code)),
    }
    Some(out)
}

/// The end of main.dol in memory.
fn dol_end(dol: &[u8]) -> Option<usize> {
    let word = |at: usize| {
        let b = dol.get(at..at + 4)?;
        Some(u32::from_be_bytes(b.try_into().ok()?) as usize)
    };
    let sections = (0..18).map(|i| Some(word(0x48 + 4 * i)? + word(0x90 + 4 * i)?));
    let bss = word(0xD8)? + word(0xDC)?;
    sections
        .chain([Some(bss)])
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .max()
}

/// What a REL takes in memory: the file, and its .bss.
fn rel_size(rel: &[u8]) -> Option<usize> {
    let bss = u32::from_be_bytes(rel.get(0x20..0x24)?.try_into().ok()?);
    Some(rel.len() + bss as usize)
}

/// How much larger the code that a match runs is than the original's, when the folder is built.
fn added_code(p: &Project) -> Option<usize> {
    let read = |at: std::path::PathBuf| fs::read(at).ok();
    let out = p.root.join("build").join(p.orig.file_name()?);
    let dol = [p.orig.join("sys/main.dol"), out.join("main.dol")];
    let rel = [p.orig.join("files/game.rel"), out.join("game/game.rel")];
    let [was, is] = dol.map(|f| read(f).and_then(|d| dol_end(&d)));
    let main = is?.saturating_sub(was?);
    let [was, is] = rel.map(|f| read(f).and_then(|d| rel_size(&d)));
    Some(main + is?.saturating_sub(was?))
}

/// Refuses changes that leave too little memory: a larger stadium, or larger characters.
pub fn check(st: &Store, new: &BTreeMap<u64, Arc<Vec<u8>>>) -> Result<()> {
    let path = |id: &u64| st.paths.get(id).map(String::as_str).unwrap_or_default();
    let of_character = new.keys().any(|i| path(i).starts_with("char/"));
    if !of_character && !new.keys().any(|i| is_stadium(path(i))) {
        return Ok(());
    }
    let modified = st.modified_ids()?;
    let size = |id: u64, new: &BTreeMap<u64, Arc<Vec<u8>>>| -> Result<usize> {
        Ok(match (new.get(&id), st.by_id(id)) {
            (Some(d), _) => d.len(),
            (None, Some(e)) if !modified.contains(&id) => e.size as usize,
            (None, _) => st.bytes(id)?.len(),
        })
    };
    let code = st.project.as_ref().and_then(added_code);
    let none = BTreeMap::new();
    let taken = |new: &BTreeMap<u64, Arc<Vec<u8>>>| -> Result<Taken> {
        let files = Files::new(st, new)?;
        let mut largest = vec![Largest::default(); TRACKS];
        for (track, most) in largest.iter_mut().enumerate() {
            for id in (0..SLOTS).flat_map(|slot| files.disc_at_rates(slot, track)) {
                let size = size(id, new)?;
                if size > most.size {
                    let path = path(&id).to_string();
                    *most = Largest { path, size };
                }
            }
        }
        Ok(Taken { largest, code })
    };
    let (before, after) = (taken(&none)?, taken(new)?);

    // the largest stadium of each mode, besides those that change
    let mut parks: BTreeMap<usize, (String, usize)> = BTreeMap::new();
    let all = st.paths.iter().filter(|(_, p)| is_stadium(p));
    for (id, path) in all {
        let Some(e) = st.by_id(*id) else { continue };
        let now = size(*id, new)?;
        if let Some(data) = new.get(id) {
            let grew = now > size(*id, &none)?;
            let packed = packed(e, data).len();
            if let Some(why) =
                too_large(path, packed, now, &after).filter(|_| grew || packed > PACKED)
            {
                return edit_error(why);
            }
        }
        let mode = Mode::of(path) as usize;
        let most = parks.entry(mode).or_default();
        if now > most.1 {
            *most = (path.clone(), now);
        }
    }
    for mode in MODES {
        // what was too large before the change may stay
        if after.characters(mode) <= before.characters(mode) {
            continue;
        }
        let Some((path, size)) = parks.get(&(mode as usize)) else {
            continue;
        };
        if let Some(why) = characters_too_large(mode, (path, *size), &after) {
            return edit_error(why);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A game whose largest model has this size.
    fn with_model(size: usize) -> Taken {
        let mut largest: Vec<Largest> = LARGEST
            .map(|size| Largest {
                path: String::new(),
                size,
            })
            .to_vec();
        largest[0] = Largest {
            path: "char/luigi/model.dat".into(),
            size,
        };
        Taken {
            largest,
            code: Some(0),
        }
    }

    #[test]
    fn the_stadiums_are_told_apart() {
        assert!(is_stadium("stadium/mario_stadium.dat"));
        assert!(!is_stadium("stadium/previews.dat"));
        assert!(!is_stadium("stadium/props/mario_stadium.dat"));
        assert!(!is_stadium("prop/ball.dat"));
        assert_eq!(Mode::of("stadium/mario_stadium.dat"), Mode::Match);
        assert_eq!(Mode::of("stadium/toy_field.dat"), Mode::ToyField);
        assert_eq!(Mode::of("stadium/yoshi_park_minigame.dat"), Mode::Minigame);
    }

    #[test]
    fn a_stadium_that_is_too_large_is_refused() {
        // Peach Garden, the largest original
        let garden = "stadium/peach_garden.dat";
        let usual = Taken::default();
        assert_eq!(too_large(garden, 971_804, 1_491_256, &usual), None);
        let e = too_large(garden, 1_000_000, 1_491_256, &usual).unwrap();
        assert!(
            e.contains("packed: 1,000,000 bytes") && e.contains("971,840"),
            "{e}"
        );
        let e = too_large(garden, 900_000, 2_600_000, &usual).unwrap();
        assert!(
            e.contains("unpacked: 2,600,000 bytes") && e.contains("2,500,000"),
            "{e}"
        );
        assert_eq!(too_large(garden, 900_000, 2_100_000, &usual), None);
        assert!(too_large("stadium/toy_field.dat", 900_000, 2_100_000, &usual).is_some());
        let e = too_large(garden, 900_000, 2_100_000, &with_model(253_408)).unwrap();
        assert!(e.contains("2,000,000 (500,000 less than usual"), "{e}");
    }

    #[test]
    fn one_larger_character_costs_as_much_as_the_largest_of_all() {
        let garden = ("stadium/peach_garden.dat", 1_491_256);
        // measured in a match: a model of 204,800 bytes more took 1,024,000
        let large = with_model(153_396 + 204_800);
        assert_eq!(large.characters(Mode::Match), 1_024_000);
        assert_eq!(large.characters(Mode::ToyField), 819_200);
        assert_eq!(with_model(150_000).characters(Mode::Match), 0);

        assert_eq!(
            characters_too_large(Mode::Match, garden, &with_model(355_000)),
            None
        );
        let e = characters_too_large(Mode::Match, garden, &large).unwrap();
        assert!(
            e.contains("char/luigi/model.dat is too large for a match: 358,196 bytes"),
            "{e}"
        );
        assert!(e.contains("Make it 3,072 bytes smaller"), "{e}");
        assert_eq!(
            characters_too_large(Mode::Match, garden, &with_model(358_196 - 3_072)),
            None
        );

        // code that was added leaves less
        let code = |code| Taken {
            code,
            ..with_model(355_000)
        };
        let e = characters_too_large(Mode::Match, garden, &code(Some(50_000))).unwrap();
        assert!(e.contains("Added code takes 50,000 bytes"), "{e}");
        let e = Taken {
            code: None,
            ..large
        };
        let e = characters_too_large(Mode::Match, garden, &e).unwrap();
        assert!(e.contains("not counted here"), "{e}");
        // the original characters don't fit beside it either
        let park = ("stadium/peach_garden.dat", 2_600_000);
        let e = characters_too_large(Mode::Match, park, &with_model(200_000)).unwrap();
        assert!(
            e.contains("Even at its original size, 100,000 bytes"),
            "{e}"
        );
    }

    #[test]
    fn the_size_of_code_is_read_from_its_headers() {
        let mut dol = vec![0; 0x100];
        dol[0x48..0x4C].copy_from_slice(&0x8000_3100u32.to_be_bytes());
        dol[0x90..0x94].copy_from_slice(&0x100u32.to_be_bytes());
        dol[0xD8..0xDC].copy_from_slice(&0x8000_4000u32.to_be_bytes());
        dol[0xDC..0xE0].copy_from_slice(&0x20u32.to_be_bytes());
        assert_eq!(dol_end(&dol), Some(0x8000_4020));
        let mut rel = vec![0; 0x40];
        rel[0x23] = 8;
        assert_eq!(rel_size(&rel), Some(0x48));
        assert_eq!(rel_size(&[]), None);
    }
}
