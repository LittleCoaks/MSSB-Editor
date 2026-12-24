//! The memory the game loads character files into.
//!
//! The game reads a character's model, hands and selection-screen animation from the
//! ARAM chunk, but sets memory aside by the size of the same file on the disc
//! (`CharacterFiles`, `CharacterHandFiles`). An ARAM file larger than that memory
//! would write over whatever follows. The two are copies of each other for most
//! characters and change together. The rest are put together from parts: a colour
//! variant is the first colour's model with its own textures laid over the model's,
//! and a hand set is a hand and its glove or poses. [`check`] holds a change to the
//! sizes that work, and `together.rs` makes the other files larger along with it.
//!
//! A few animations are loaded into memory that was set aside for another kind, when that is not
//! in use ([`LENT`]). Those have to fit the character's own file of the other kind.
//!
//! Practice is the exception: it loads the fielders' low-detail models into memory whose
//! size is written in the code (`allocMatchModelMemory`).
//!
//! The rules are from the decomp's `character_files.c` and `model.c`, and every file of
//! the American disc keeps them except two Piantas and two Hammer Bros., so a rule is
//! only applied to a change that makes it worse.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use anyhow::Result;

use crate::chars::{RIGS_BASE, SHARED_BASE, SLOTS, TRACKS};
use crate::edit::{edit_error, Ref};
use crate::layout::{self, Layout};
use crate::store::Store;
use crate::twins;

/// `modelBaseAndVariantFiles`: each slot's model, and the textures laid over it.
pub(crate) const MODEL_PARTS: [(usize, Option<usize>); SLOTS] = {
    const fn m(a: usize) -> (usize, Option<usize>) {
        (a, None)
    }
    const fn v(a: usize, b: usize) -> (usize, Option<usize>) {
        (a, Some(b))
    }
    [
        m(0),
        m(1),
        m(2),
        m(3),
        m(4),
        m(5),
        m(6),
        m(7),
        m(8),
        m(9),
        m(10),
        m(11),
        m(12),
        m(13),
        m(14),
        m(15),
        m(16),
        m(17),
        m(18),
        m(19),
        m(20),
        m(21),
        v(21, 43),
        v(21, 44),
        m(22),
        v(22, 45),
        v(22, 46),
        v(32, 47),
        m(23),
        v(13, 34),
        v(13, 35),
        v(13, 36),
        v(13, 37),
        m(24),
        v(24, 49),
        v(24, 50),
        v(24, 51),
        m(25),
        m(26),
        m(27),
        m(28),
        m(29),
        v(12, 33),
        v(20, 42),
        v(16, 38),
        v(16, 39),
        v(16, 40),
        v(16, 41),
        m(30),
        v(30, 52),
        m(31),
        v(30, 53),
        m(32),
        v(32, 48),
    ]
};
/// `handItemPatterns`: the two ARAM files each of a character's six hand sets is made of.
const HAND_PARTS: [[(usize, usize); 6]; 2] = [
    [(0, 4), (1, 5), (2, 6), (3, 6), (0, 5), (1, 4)],
    [(0, 4), (1, 5), (0, 4), (1, 4), (0, 5), (1, 4)],
];
/// `handItemPatternBySlot`: the slots that use the second pattern.
const SECOND_PATTERN: [usize; 6] = [18, 33, 34, 35, 36, 38];
const ARAM_HANDS: usize = 7;
const DISC_HANDS: usize = 6;
/// The file of a character's 19 that is its selection-screen animation.
const SELECT_ANIM: usize = 15;
const SHARED_POSES: usize = 29;
/// Files of a character's 19 that are loaded into the memory for another of them: a scene's
/// animations into the batters' (`loadSlotAnimBank`), those after the game into the fielders' and
/// a runner's (`loadRecordAnimBank`, `loadExtraSlotAnimBank`), and in practice the ones before a
/// match into the batter's.
const LENT: [(usize, usize); 4] = [(16, 2), (17, 4), (17, 3), (SELECT_ANIM, 10)];
/// The file of a character's 19 that is its low-detail model.
const LOD: usize = 1;
/// The memory practice has for the pitcher's low-detail model, who can be any character,
/// and for each of the other fielders'.
const PRACTICE_PITCHER: usize = 0x13E80;
const PRACTICE_FIELDER: usize = 0x12C40;
/// The slots practice puts in the field (`practiceLineupCharIDs`, and the green Shy Guy
/// that stands in for the player's own character).
const PRACTICE_FIELDERS: [usize; 9] = [16, 20, 21, 22, 23, 43, 44, 45, 46];

/// One rule: what a load needs, what it gets, and what to say when that is too little.
pub(crate) struct Rule {
    pub need: usize,
    pub room: usize,
    /// The file that sets the room, or that has to fit when the room is fixed.
    pub by: u64,
    pub kind: Kind,
    /// Every file the rule is about.
    pub files: Vec<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The memory is as large as the file `by`.
    File,
    /// The memory is as large as the textures inside the model `by`.
    Textures,
    /// The memory is always the same.
    Fixed,
}

impl Rule {
    pub fn over(&self) -> usize {
        self.need.saturating_sub(self.room)
    }
}

/// A rule's name, the same before and after a change.
pub(crate) type Key = (u8, usize);

/// What a character's model file is to its colours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Colours {
    /// They all have this model. These files have the textures of the other ones.
    All(Vec<u64>),
    /// The game only looks at how large this file is. The model is in that one.
    SizeOnly(Option<u64>),
}

/// The files of the character tables, with their sizes and contents.
pub(crate) struct Files<'a> {
    st: &'a Store,
    layout: Layout,
    at: HashMap<u64, u64>,
    /// the files the European release uses at 50 Hz, by the ones they stand in for
    at_50hz: HashMap<u64, u64>,
    new: &'a BTreeMap<u64, Arc<Vec<u8>>>,
}

impl<'a> Files<'a> {
    pub fn new(st: &'a Store, new: &'a BTreeMap<u64, Arc<Vec<u8>>>) -> Result<Files<'a>> {
        let mut at = HashMap::new();
        for e in &st.entries {
            for r in &e.refs {
                if let Some(r) = Ref::parse(r)?.filter(|r| r.module == "dol") {
                    at.insert(r.addr, e.id);
                }
            }
        }
        Ok(Files {
            st,
            layout: layout::current(),
            at,
            at_50hz: twins::at_50hz(&st.entries).collect(),
            new,
        })
    }

    /// The same files with other changes.
    pub fn with<'b>(&self, new: &'b BTreeMap<u64, Arc<Vec<u8>>>) -> Files<'b>
    where
        'a: 'b,
    {
        Files {
            st: self.st,
            layout: self.layout.clone(),
            at: self.at.clone(),
            at_50hz: self.at_50hz.clone(),
            new,
        }
    }

    /// The colours of a character: each one's textures and its own model.
    pub fn colours(&self) -> Vec<(u64, u64)> {
        self.parts()
            .filter_map(|(slot, (_, v))| Some((self.aram(v?)?, self.disc(slot, 0)?)))
            .collect()
    }

    /// Which colours of a character a model file is for.
    pub fn colours_of(&self, id: u64) -> Colours {
        let mut over = Vec::new();
        for (slot, (base, variant)) in self.parts() {
            let model = self.aram(base);
            let own = self.disc(slot, 0) == Some(id);
            match variant {
                Some(_) if own => return Colours::SizeOnly(model),
                Some(v) if model == Some(id) => over.extend(self.aram(v)),
                None if own && model != Some(id) => {
                    return model.map_or(Colours::All(Vec::new()), |m| self.colours_of(m));
                }
                _ => {}
            }
        }
        Colours::All(over)
    }

    /// Each slot with its model and textures. A clone can use those of its source.
    fn parts(&self) -> impl Iterator<Item = (usize, (usize, Option<usize>))> + '_ {
        (0..SLOTS).map(|slot| {
            let from = self.st.model_of.get(&slot).copied().unwrap_or(slot);
            (slot, MODEL_PARTS[from])
        })
    }

    pub fn data(&self, id: u64) -> Result<Arc<Vec<u8>>> {
        match self.new.get(&id) {
            Some(d) => Ok(d.clone()),
            None => self.st.data(self.st.get(&id.to_string())?),
        }
    }

    fn size(&self, id: u64) -> Result<usize> {
        match self.new.get(&id) {
            Some(d) => Ok(d.len()),
            None => Ok(self.st.get(&id.to_string())?.size as usize),
        }
    }

    fn aram(&self, n: usize) -> Option<u64> {
        self.at
            .get(&(self.layout.master_va + n as u64 * 16))
            .copied()
    }

    pub(crate) fn disc(&self, slot: usize, track: usize) -> Option<u64> {
        let n = (slot * TRACKS + track) as u64;
        self.at.get(&(self.layout.subfiles_va + n * 16)).copied()
    }

    /// The file at 60 Hz, and the one at 50 Hz where that is another.
    pub(crate) fn disc_at_rates(&self, slot: usize, track: usize) -> impl Iterator<Item = u64> {
        let usual = self.disc(slot, track);
        let other = usual.and_then(|id| self.at_50hz.get(&id).copied());
        usual.into_iter().chain(other)
    }

    fn hand(&self, slot: usize, n: usize) -> Option<u64> {
        let n = (slot * DISC_HANDS + n) as u64;
        self.at.get(&(self.layout.hand_table_va + n * 16)).copied()
    }

    /// The other files with the hand or glove of this one. A match reads it from ARAM, together
    /// with a file of poses. A disc file has one of each, and practice and minigames can read
    /// those.
    pub fn hands_of(&self, id: u64) -> BTreeSet<u64> {
        let mut out = BTreeSet::new();
        for slot in 0..SLOTS {
            let sets = HAND_PARTS[usize::from(SECOND_PATTERN.contains(&slot))];
            for hand in 0..ARAM_HANDS {
                let disc = (0..DISC_HANDS).filter(|&n| sets[n].0 == hand);
                let mut all: BTreeSet<u64> = disc.filter_map(|n| self.hand(slot, n)).collect();
                if !all.is_empty() {
                    all.extend(self.aram(SLOTS + slot * ARAM_HANDS + hand));
                }
                if all.remove(&id) {
                    out.extend(all);
                }
            }
        }
        out
    }

    /// Every rule, by a name that is the same before and after a change. Only rules
    /// about one of `about` are worked out.
    pub fn rules(&self, about: &[u64]) -> Result<BTreeMap<Key, Rule>> {
        let mut out = BTreeMap::new();
        let asked = |ids: &[u64]| ids.iter().any(|i| about.contains(i));
        for (slot, (base, variant)) in self.parts() {
            let (Some(a), Some(d)) = (self.aram(base), self.disc(slot, 0)) else {
                continue;
            };
            if asked(&[a, d]) {
                let rule = Rule {
                    need: self.size(a)?,
                    room: up(self.size(d)?),
                    by: d,
                    kind: Kind::File,
                    files: vec![a, d],
                };
                out.insert((0, slot), rule);
            }
            if let Some(t) = variant
                .and_then(|v| self.aram(v))
                .filter(|&t| asked(&[a, t]))
            {
                let rule = Rule {
                    need: self.size(t)?,
                    room: textures_room(&self.data(a)?),
                    by: a,
                    kind: Kind::Textures,
                    files: vec![a, t],
                };
                out.insert((1, slot), rule);
            }
        }
        for slot in 0..SLOTS {
            let Some(d) = self.disc(slot, LOD).filter(|&d| asked(&[d])) else {
                continue;
            };
            let fielder = PRACTICE_FIELDERS.contains(&slot);
            let rule = Rule {
                need: self.size(d)?,
                room: if fielder {
                    PRACTICE_FIELDER
                } else {
                    PRACTICE_PITCHER
                },
                by: d,
                kind: Kind::Fixed,
                files: vec![d],
            };
            out.insert((4, slot), rule);
        }
        for slot in 0..SLOTS {
            let sets = HAND_PARTS[usize::from(SECOND_PATTERN.contains(&slot))];
            let disc: Vec<u64> = (0..DISC_HANDS).filter_map(|n| self.hand(slot, n)).collect();
            for (n, (a, b)) in sets.into_iter().enumerate() {
                let part = |x: usize| self.aram(SLOTS + slot * ARAM_HANDS + x);
                let (Some(a), Some(b), Some(&by)) = (part(a), part(b), disc.get(n)) else {
                    continue;
                };
                if !asked(&[a, b]) && !asked(&disc) {
                    continue;
                }
                let sizes = disc.iter().map(|&d| self.size(d));
                let rule = Rule {
                    need: up(self.size(a)?) + self.size(b)?,
                    room: up(sizes
                        .collect::<Result<Vec<_>>>()?
                        .into_iter()
                        .max()
                        .unwrap_or(0)),
                    by,
                    kind: Kind::File,
                    files: disc.iter().copied().chain([a, b]).collect(),
                };
                out.insert((2, slot * DISC_HANDS + n), rule);
            }
        }
        for slot in 0..SLOTS {
            for (n, (file, memory)) in LENT.into_iter().enumerate() {
                let (Some(a), Some(by)) = (self.disc(slot, file), self.disc(slot, memory)) else {
                    continue;
                };
                // at 50 Hz, either can be another file
                let other = |id: u64| self.at_50hz.get(&id).copied();
                let at_50hz = (other(a).is_some() || other(by).is_some())
                    .then(|| (6, other(a).unwrap_or(a), other(by).unwrap_or(by)));
                for (key, a, by) in [Some((5, a, by)), at_50hz].into_iter().flatten() {
                    if !asked(&[a, by]) {
                        continue;
                    }
                    let rule = Rule {
                        need: self.size(a)?,
                        room: up(self.size(by)?),
                        by,
                        kind: Kind::File,
                        files: vec![a, by],
                    };
                    out.insert((key, slot * LENT.len() + n), rule);
                }
            }
        }
        let copies = (0..SLOTS)
            .map(|s| (RIGS_BASE + s, self.disc(s, SELECT_ANIM)))
            .chain((0..SHARED_POSES).map(|n| {
                let va = self.layout.event_copy_va + n as u64 * 16;
                (SHARED_BASE + n, self.at.get(&va).copied())
            }));
        for (n, d) in copies {
            let (Some(a), Some(d)) = (self.aram(n), d) else {
                continue;
            };
            if asked(&[a, d]) {
                let rule = Rule {
                    need: self.size(a)?,
                    room: up(self.size(d)?),
                    by: d,
                    kind: Kind::File,
                    files: vec![a, d],
                };
                out.insert((3, n), rule);
            }
        }
        Ok(out)
    }
}

fn up(n: usize) -> usize {
    n.div_ceil(32) * 32
}

/// The room a model has for its textures: its first section, up to the next one.
pub(crate) fn textures_room(model: &[u8]) -> usize {
    let mut starts: Vec<usize> = model
        .as_chunks::<4>()
        .0
        .iter()
        .take(8)
        .map(|b| u32::from_be_bytes(*b) as usize)
        .filter(|&v| v != 0)
        .collect();
    starts.sort_unstable();
    match starts[..] {
        [first, next, ..] => next - first,
        [first] => model.len().saturating_sub(first),
        [] => 0,
    }
}

/// Why a change that breaks `r` can't be made.
pub(crate) fn refusal(st: &Store, r: &Rule) -> String {
    let by = match st.paths.get(&r.by) {
        Some(p) => p.clone(),
        None => format!("file {}", r.by),
    };
    let kb = |n: usize| n.div_ceil(1024);
    match r.kind {
        Kind::Fixed => format!(
            "practice mode loads {by} into memory for {} bytes, and it would be {} bytes. Make it \
             smaller",
            r.room, r.need
        ),
        Kind::Textures => format!(
            "the game lays a colour's textures over those inside {by}, which have {} KB: \
             these would need {} KB. Make the ones in {by} as large first, or keep the size",
            kb(r.room),
            kb(r.need)
        ),
        Kind::File => format!(
            "the game sets memory aside for this by the size of {by}, which is {} KB: it \
             would need {} KB. Make {by} that large first",
            kb(r.room),
            kb(r.need)
        ),
    }
}

/// Refuses to change files to `new` when the game would load one of them, or one that
/// depends on them, into too little memory.
pub fn check(st: &Store, new: &BTreeMap<u64, Arc<Vec<u8>>>) -> Result<()> {
    let about: Vec<u64> = new.keys().copied().collect();
    let files = Files::new(st, new)?;
    let after = files.rules(&about)?;
    if after.values().all(|r| r.over() == 0) {
        return Ok(());
    }
    let none = BTreeMap::new();
    let before = files.with(&none).rules(&about)?;
    for (k, r) in &after {
        if r.over() > before.get(k).map_or(0, Rule::over) {
            return edit_error(refusal(st, r));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn textures_end_at_the_next_section() {
        let head = |v: [u32; 8]| -> Vec<u8> { v.iter().flat_map(|w| w.to_be_bytes()).collect() };
        assert_eq!(
            textures_room(&head([0x20, 0x5C00, 0x6880, 0, 0, 0, 0, 0])),
            0x5BE0
        );
        assert_eq!(textures_room(&head([0; 8])), 0);
        assert_eq!(textures_room(b"short"), 0);
    }

    #[test]
    fn every_colour_is_laid_over_a_model_of_its_own_character() {
        for (slot, (base, variant)) in MODEL_PARTS.into_iter().enumerate() {
            assert!(base < 33, "slot {slot}");
            assert!(variant.is_none_or(|v| (33..54).contains(&v)), "slot {slot}");
        }
        let used: std::collections::BTreeSet<usize> =
            MODEL_PARTS.iter().filter_map(|p| p.1).collect();
        assert_eq!(used.len(), 21);
    }
}
