//! The memory the game loads character files into.
//!
//! The game reads a character's model, hands and selection-screen animation from the
//! ARAM chunk, but sets memory aside by the size of the same file on the disc
//! (`CharacterFiles`, `CharacterHandFiles`). An ARAM file larger than that memory
//! would write over whatever follows. The two are copies of each other for most
//! characters and change together. The rest are put together from parts: a colour
//! variant is the first colour's model with its own textures laid over the model's,
//! and a hand set is a hand and its glove or poses. [`check`] holds a change to the
//! sizes that work.
//!
//! The rules are from the decomp's `character_files.c` and `model.c`, and every file of
//! the American disc keeps them except two Piantas and two Hammer Bros., so a rule is
//! only applied to a change that makes it worse.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use anyhow::Result;

use crate::chars::{RIGS_BASE, SHARED_BASE, SLOTS, TRACKS};
use crate::edit::{edit_error, Ref};
use crate::layout::{self, Layout};
use crate::store::Store;

/// `modelBaseAndVariantFiles`: each slot's model, and the textures laid over it.
const MODEL_PARTS: [(usize, Option<usize>); SLOTS] = {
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

/// One rule: what a load needs, what it gets, and what to say when that is too little.
struct Rule {
    need: usize,
    room: usize,
    /// The file that sets the room.
    by: u64,
}

/// The files of the character tables, with their sizes and contents.
struct Files<'a> {
    st: &'a Store,
    layout: Layout,
    at: HashMap<u64, u64>,
    new: &'a BTreeMap<u64, Arc<Vec<u8>>>,
}

impl Files<'_> {
    fn data(&self, id: u64) -> Result<Arc<Vec<u8>>> {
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

    fn disc(&self, slot: usize, track: usize) -> Option<u64> {
        let n = (slot * TRACKS + track) as u64;
        self.at.get(&(self.layout.subfiles_va + n * 16)).copied()
    }

    fn hand(&self, slot: usize, n: usize) -> Option<u64> {
        let n = (slot * DISC_HANDS + n) as u64;
        self.at.get(&(self.layout.hand_table_va + n * 16)).copied()
    }

    /// Every rule, by a name that is the same before and after a change. Only rules
    /// about one of `about` are worked out.
    fn rules(&self, about: &[u64]) -> Result<BTreeMap<(u8, usize), Rule>> {
        let mut out = BTreeMap::new();
        let asked = |ids: &[u64]| ids.iter().any(|i| about.contains(i));
        for (slot, (base, variant)) in MODEL_PARTS.into_iter().enumerate() {
            let (Some(a), Some(d)) = (self.aram(base), self.disc(slot, 0)) else {
                continue;
            };
            if asked(&[a, d]) {
                let rule = Rule {
                    need: self.size(a)?,
                    room: up(self.size(d)?),
                    by: d,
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
                };
                out.insert((1, slot), rule);
            }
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
                };
                out.insert((2, slot * DISC_HANDS + n), rule);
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
fn textures_room(model: &[u8]) -> usize {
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

/// Refuses to change files to `new` when the game would load one of them, or one that
/// depends on them, into too little memory.
pub fn check(st: &Store, new: &BTreeMap<u64, Arc<Vec<u8>>>) -> Result<()> {
    let mut at = HashMap::new();
    for e in &st.entries {
        for r in &e.refs {
            if let Some(r) = Ref::parse(r)?.filter(|r| r.module == "dol") {
                at.insert(r.addr, e.id);
            }
        }
    }
    let about: Vec<u64> = new.keys().copied().collect();
    let none = BTreeMap::new();
    let files = |new| Files {
        st,
        layout: layout::current(),
        at: at.clone(),
        new,
    };
    let after = files(new).rules(&about)?;
    if after.values().all(|r| r.need <= r.room) {
        return Ok(());
    }
    let before = files(&none).rules(&about)?;
    for (k, r) in &after {
        let over = |r: &Rule| r.need.saturating_sub(r.room);
        let was = before.get(k).map_or(0, over);
        if over(r) <= was {
            continue;
        }
        let by = match st.paths.get(&r.by) {
            Some(p) => p.clone(),
            None => format!("file {}", r.by),
        };
        let kb = |n: usize| n.div_ceil(1024);
        return edit_error(if k.0 == 1 {
            format!(
                "the game lays a colour's textures over those inside {by}, which have {} KB: \
                 these would need {} KB. Make the ones in {by} as large first, or keep the size",
                kb(r.room),
                kb(r.need)
            )
        } else {
            format!(
                "the game sets memory aside for this by the size of {by}, which is {} KB: it \
                 would need {} KB. Make {by} that large first",
                kb(r.room),
                kb(r.need)
            )
        });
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
