//! Port of zzzzdat/twins.py: work out what the files nobody references are.
//!
//! About 40% of ZZZZ.dat is never named by a descriptor in the executables. It
//! falls into a few blocks, each recognisable from its contents:
//!
//! * 0x0F12C800-0x186A1800 (157 MB): the **animation sources**. One bank per
//!   character and category, with the sequence names still in them
//!   (`b00_wa_000`: category letter, character id, action, take). The shipped
//!   per-slot banks (17 per character in the sub-file table) hold the same
//!   animations with the names stripped; a source bank is matched to its shipped
//!   twin by sequence count, track count and duration, which lets the viewer
//!   show real names on the shipped banks. The two-digit number is the base
//!   roster slot (colour variants folded onto their first slot, the same 32
//!   values as `chars.ID_BASE_SLOT`).
//! * 0x0CE16800-0x0E581000 (25 MB): a **prototype library** - the same five
//!   categories for a placeholder rig (`f_k_01`, `p_k_01`), test packs
//!   (`hitomi.gpc`, `s16.gpc`, `taiki.gpc`, `koopa_skintest00.tpl`), each stored
//!   twice.
//! * 0x19A6F800-0x1A15E800 (7 MB): an **earlier copy of the character data**
//!   chunk that the master table addresses at 0x1A15E800 - mostly byte-identical.
//! * Small leftovers next to those blocks.
//!
//! The offsets above are the US build's. Nothing here is written down per
//! version: the blocks are found as unbroken runs of unreferenced files (`blocks`)
//! and then named by what is in them -- the run that ends where the ARAM chunk
//! begins is the mirror, and the rest are told apart by whether their banks carry
//! prototype or per-character sequence names. On GYQE01 that reproduces the three
//! ranges above exactly, and it works the same way on the other builds.
//!
//! `annotate` fills two Entry fields: `twin` (a referenced entry with identical
//! content, or for a source bank the shipped bank it names) and `tag`
//! (`animsrc:<base slot>:<category>`, `names:<source entry>`, `proto[:<category>]`,
//! `mirror`, `leftover`). The catalog turns those into names and groups.
//!
//! Deliberate differences from Python:
//!
//! * The data of an entry comes from a callback (`data`), where Python used
//!   `Store.data`. `Store` is not ported yet.
//! * Content is compared by SHA-1 (the crate has `sha1`, not `md5`). Two files
//!   match on the same terms as the MD5 match except for a collision.
//! * A `data` error skips the entry, as Python's `except Exception` does.

use std::collections::HashMap;

use anyhow::Result;
use sha1::{Digest, Sha1};

use crate::anim::{self, Bank};
use crate::chars;
use crate::game::ARCHIVE_NAME;
use crate::index::Entry;
use crate::layout;

/// category letter of a sequence name -> what the animations are for
pub const CATEGORIES: [(&str, &str); 7] = [
    ("b", "batting"),
    ("r", "running"),
    ("p", "pitching"),
    ("f", "fielding"),
    ("c", "catching"),
    ("e", "reactions"),
    ("o", "misc"),
];

/// A run of unreferenced files this big is one of the blocks.
const BLOCK_MIN: u64 = 1 << 20;

/// Sequence names are `^([a-z])(\d\d)_` (`b00_wa_000`): the category letter and the base slot.
fn seq_match(name: &str) -> Option<(char, u32)> {
    let b = name.as_bytes();
    if b.len() < 3 || !b[0].is_ascii_lowercase() || !b[1].is_ascii_digit() || !b[2].is_ascii_digit()
    {
        return None;
    }
    if b.get(3) != Some(&b'_') {
        return None;
    }
    let slot = (b[1] - b'0') as u32 * 10 + (b[2] - b'0') as u32;
    Some((b[0] as char, slot))
}

/// Prototype names are `^([a-z])(?:_k)?_\d+$` (`b_05`, `f_k_01`).
fn is_proto(name: &str) -> bool {
    let Some(first) = name.chars().next() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    let rest = &name[1..];
    let rest = if rest.starts_with("_k_") {
        &rest[2..]
    } else {
        rest
    };
    match rest.strip_prefix('_') {
        Some(digits) => !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()),
        None => false,
    }
}

fn is_loose(e: &Entry) -> bool {
    e.refs.is_empty() || e.refs[0].starts_with("scan:")
}

/// The unbroken runs of unreferenced files, in archive order, big ones only,
/// as indices into `entries`. A referenced file ends a run, and that is what
/// separates the source library from the prototype one and from the mirror of
/// the character chunk.
fn blocks(entries: &[Entry], zz: &[usize]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = zz.to_vec();
    order.sort_by_key(|&i| entries[i].offset);
    let mut out: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    for i in order {
        if is_loose(&entries[i]) {
            cur.push(i);
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out.into_iter()
        .filter(|b| {
            let first = entries[b[0]].offset;
            let last_end = entries[*b.last().unwrap_or(&b[0])].end();
            last_end
                .checked_sub(first)
                .is_some_and(|span| span >= BLOCK_MIN)
        })
        .collect()
}

/// What one unreferenced animation bank says about itself.
struct Parsed {
    bank: Bank,
    /// base slot -> number of sequences that name it (first-seen order)
    ids: Vec<(u32, usize)>,
    /// category letter -> number of sequences (first-seen order)
    cats: Vec<(char, usize)>,
    /// sequences named like a prototype
    proto: usize,
}

fn bump<K: PartialEq>(counts: &mut Vec<(K, usize)>, key: K) {
    match counts.iter_mut().find(|(k, _)| *k == key) {
        Some(entry) => entry.1 += 1,
        None => counts.push((key, 1)),
    }
}

/// Python's `Counter.most_common(1)`: the most common key, the first seen on a tie.
fn most_common<K: Copy>(counts: &[(K, usize)]) -> Option<K> {
    let mut best: Option<(K, usize)> = None;
    for &(k, n) in counts {
        if best.is_none_or(|b| n > b.1) {
            best = Some((k, n));
        }
    }
    best.map(|b| b.0)
}

/// Each block's kind: "mirror" for the copy of the character chunk that sits
/// right in front of it, then "source" or "proto" for the animation libraries,
/// by whether their banks are named per character (`b00_wa_000`) or after the
/// placeholder rig (`f_k_01`).
fn block_kinds(
    entries: &[Entry],
    blocks: &[Vec<usize>],
    parsed: &HashMap<usize, Parsed>,
) -> Vec<&'static str> {
    let aram = layout::current().aram_chunk;
    let mut kinds = vec![""; blocks.len()];
    let end_of = |b: &Vec<usize>| entries[*b.last().unwrap_or(&0)].end();
    let below: Vec<usize> = (0..blocks.len())
        .filter(|&i| end_of(&blocks[i]) <= aram)
        .collect();
    let mut best: Option<usize> = None;
    for &i in &below {
        if best.is_none_or(|b| end_of(&blocks[i]) > end_of(&blocks[b])) {
            best = Some(i);
        }
    }
    if let Some(i) = best {
        if aram - end_of(&blocks[i]) < 0x10000 {
            kinds[i] = "mirror";
        }
    }
    for (i, b) in blocks.iter().enumerate() {
        if !kinds[i].is_empty() {
            continue;
        }
        let proto = b
            .iter()
            .filter(|e| parsed.get(*e).is_some_and(|p| p.proto > 0))
            .count();
        let source = b
            .iter()
            .filter(|e| {
                parsed
                    .get(*e)
                    .is_some_and(|p| !p.ids.is_empty() && is_named(&p.bank))
            })
            .count();
        if proto > 0 || source > 0 {
            kinds[i] = if proto > source { "proto" } else { "source" };
        }
    }
    kinds
}

/// Per-sequence (track count, rounded duration): the key a source bank and its shipped twin share.
type Sig = Vec<(usize, i64)>;

/// One base slot's shipped banks, by signature: (slot, [(signature, entry index)]).
type ShippedBySlot = Vec<(Option<usize>, Vec<(Sig, usize)>)>;

fn sig(bank: &Bank) -> Sig {
    bank.sequences
        .iter()
        .map(|s| (s.tracks.len(), s.duration().round_ties_even() as i64))
        .collect()
}

fn is_named(bank: &Bank) -> bool {
    bank.sequences
        .iter()
        .any(|s| !s.name.starts_with("sequence "))
}

fn digest(data: &[u8]) -> [u8; 20] {
    let out = Sha1::digest(data);
    let mut a = [0u8; 20];
    a.copy_from_slice(&out);
    a
}

/// Insert or replace, keeping the first position of a key (a Python dict's behaviour).
fn upsert<K: PartialEq, V>(map: &mut Vec<(K, V)>, key: K, value: V) {
    match map.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = value,
        None => map.push((key, value)),
    }
}

/// Fill `twin` and `tag` for every ZZZZ.dat entry (see the module doc).
///
/// `data` returns an entry's decompressed bytes. `log` gets the same progress
/// lines Python printed.
pub fn annotate(
    data: &dyn Fn(&Entry) -> Result<Vec<u8>>,
    entries: &mut [Entry],
    log: &mut dyn FnMut(&str),
) {
    for e in entries.iter_mut() {
        e.twin = -1;
        e.tag.clear();
    }
    let zz: Vec<usize> = (0..entries.len())
        .filter(|&i| entries[i].archive == ARCHIVE_NAME)
        .collect();
    let referenced: Vec<usize> = zz
        .iter()
        .copied()
        .filter(|&i| !is_loose(&entries[i]))
        .collect();
    let loose: Vec<usize> = zz
        .iter()
        .copied()
        .filter(|&i| is_loose(&entries[i]))
        .collect();
    let block_list = blocks(entries, &zz);
    let mut block_of: HashMap<usize, usize> = HashMap::new();
    for (k, b) in block_list.iter().enumerate() {
        for &i in b {
            block_of.insert(i, k);
        }
    }

    // 1. identical content -> twin
    let mut by_hash: HashMap<[u8; 20], usize> = HashMap::new();
    for &i in &referenced {
        let e = &entries[i];
        if matches!(e.kind.as_str(), "hvqm4" | "musyx" | "adgc" | "dtk-adpcm")
            || e.disc_size > 0x40_0000
        {
            continue;
        }
        if let Ok(d) = data(e) {
            by_hash.entry(digest(&d)).or_insert(i);
        }
    }
    let mut dups = 0usize;
    for &i in &loose {
        let e = &entries[i];
        if matches!(e.kind.as_str(), "hvqm4" | "musyx" | "adgc") || e.disc_size > 0x40_0000 {
            continue;
        }
        let Ok(d) = data(e) else {
            continue;
        };
        if let Some(&t) = by_hash.get(&digest(&d)) {
            let twin_id = entries[t].id as i64;
            entries[i].twin = twin_id;
            dups += 1;
        }
    }
    log(&format!(
        "  twins: {dups} unreferenced files duplicate a referenced one"
    ));

    // 2. animation banks: shipped (referenced, unnamed) vs sources (named)
    let mut shipped: ShippedBySlot = Vec::new();
    for &i in &referenced {
        let e = &entries[i];
        if e.kind != "anim" {
            continue;
        }
        let slot = chars::classify_entry(&e.refs)
            .ok()
            .flatten()
            .and_then(|c| c.slot);
        let Ok(d) = data(e) else {
            continue;
        };
        let Some(b) = anim::parse_bank(&d, 0) else {
            continue;
        };
        if !b.sequences.is_empty() && !is_named(&b) {
            let key = sig(&b);
            match shipped.iter_mut().find(|(s, _)| *s == slot) {
                Some((_, dict)) => upsert(dict, key, i),
                None => shipped.push((slot, vec![(key, i)])),
            }
        }
    }
    let mut all_shipped: Vec<(Sig, usize)> = Vec::new();
    for (_, dict) in &shipped {
        for (key, i) in dict {
            upsert(&mut all_shipped, key.clone(), *i);
        }
    }
    let shipped_for = |slot: Option<usize>, key: &Sig| -> Option<usize> {
        shipped
            .iter()
            .find(|(s, _)| *s == slot)
            .and_then(|(_, dict)| dict.iter().find(|(k, _)| k == key).map(|(_, i)| *i))
    };
    let all_for = |key: &Sig| -> Option<usize> {
        all_shipped.iter().find(|(k, _)| k == key).map(|(_, i)| *i)
    };

    // what each unreferenced bank says about itself, and so what each block is
    let mut parsed: HashMap<usize, Parsed> = HashMap::new();
    for &i in &loose {
        let e = &entries[i];
        if e.kind != "anim" {
            continue;
        }
        let Ok(d) = data(e) else {
            continue;
        };
        let Some(bank) = anim::parse_bank(&d, 0) else {
            continue;
        };
        if bank.sequences.is_empty() {
            continue;
        }
        let mut ids: Vec<(u32, usize)> = Vec::new();
        let mut cats: Vec<(char, usize)> = Vec::new();
        let mut proto = 0usize;
        for s in &bank.sequences {
            if let Some((cat, slot)) = seq_match(&s.name) {
                bump(&mut cats, cat);
                bump(&mut ids, slot);
            } else if is_proto(&s.name) {
                bump(&mut cats, s.name.chars().next().unwrap_or('o'));
                proto += 1;
            }
        }
        parsed.insert(
            i,
            Parsed {
                bank,
                ids,
                cats,
                proto,
            },
        );
    }
    let kinds = block_kinds(entries, &block_list, &parsed);
    let listed: Vec<String> = block_list
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let kind = if kinds[i].is_empty() {
                "unnamed"
            } else {
                kinds[i]
            };
            format!(
                "{:#x}-{:#x} {kind}",
                entries[b[0]].offset,
                entries[*b.last().unwrap_or(&b[0])].end()
            )
        })
        .collect();
    let blocks_text = if listed.is_empty() {
        "none".to_string()
    } else {
        listed.join(", ")
    };
    log(&format!("  blocks: {blocks_text}"));

    let block_kind = |i: usize| -> &'static str { block_of.get(&i).map_or("", |&k| kinds[k]) };

    let mut named = 0usize;
    for &i in &loose {
        let Some(p) = parsed.get(&i) else {
            continue;
        };
        let cat = most_common(&p.cats).unwrap_or('o');
        let cat = if CATEGORIES.iter().any(|(k, _)| k.starts_with(cat)) {
            cat
        } else {
            'o'
        };
        if p.proto > 0 || block_kind(i) == "proto" {
            entries[i].tag = if p.cats.is_empty() {
                "proto".to_string()
            } else {
                format!("proto:{cat}")
            };
            continue;
        }
        if !is_named(&p.bank) {
            continue; // a plain copy of a shipped bank; twin (step 1) or mirror (step 3) covers it
        }
        let slot = most_common(&p.ids).filter(|s| chars::ID_BASE_SLOT.contains(&(*s as u8)));
        let slot_text = slot.map_or("-".to_string(), |s| s.to_string());
        entries[i].tag = format!("animsrc:{slot_text}:{cat}");
        let key = sig(&p.bank);
        let t = match slot {
            Some(s) => shipped_for(Some(s as usize), &key),
            None => all_for(&key),
        };
        if let Some(t) = t {
            if entries[i].twin < 0 {
                entries[i].twin = entries[t].id as i64;
                if entries[t].tag.is_empty() {
                    entries[t].tag = format!("names:{}", entries[i].id);
                    named += 1;
                }
            }
        }
    }

    // 2b. sources whose sequence names carry no slot: bank 13 (motrtoy) calls
    // all sixteen sequences "other01", so the bank belongs to whichever
    // character's run of sources it sits in; anything else without a slot in
    // the run (the Kuppa_B Bowser batting set, the test banks) is a prototype
    let mut by_offset = loose.clone();
    by_offset.sort_by_key(|&i| entries[i].offset);
    let mut last_slot: Option<usize> = None;
    let mut placed = 0usize;
    for i in by_offset {
        if block_kind(i) != "source" || entries[i].kind != "anim" {
            continue;
        }
        let parts: Vec<String> = entries[i].tag.split(':').map(str::to_string).collect();
        if parts[0] == "animsrc" && parts.get(1).is_some_and(|p| p.as_str() != "-") {
            last_slot = parts[1].parse().ok();
            continue;
        }
        if parts[0] != "animsrc" {
            continue;
        }
        let Some(p) = parsed.get(&i) else {
            continue;
        };
        let t = match last_slot {
            Some(s) => shipped_for(Some(s), &sig(&p.bank)),
            None => None,
        };
        match t {
            Some(t) => {
                let cat = parts.get(2).cloned().unwrap_or_default();
                entries[i].tag = format!("animsrc:{}:{cat}", last_slot.unwrap_or(0));
                placed += 1;
                entries[i].twin = entries[t].id as i64;
                if entries[t].tag.is_empty() {
                    named += 1;
                }
                if entries[t].tag.is_empty() || entries[t].tag.starts_with("names:") {
                    entries[t].tag = format!("names:{}", entries[i].id);
                }
            }
            None => entries[i].tag = "proto".to_string(),
        }
    }
    log(&format!(
        "  animation sources name {named} shipped banks ({placed} placed by their run)"
    ));

    // 3. the blocks
    for &i in &loose {
        if !entries[i].tag.is_empty() {
            continue;
        }
        entries[i].tag = match block_kind(i) {
            "mirror" => "mirror",
            "proto" => "proto",
            _ => "leftover",
        }
        .to_string();
    }
    tag_50hz(entries);
}

/// The tag of an animation file that the European release uses instead of another when it
/// runs at 50 Hz. Its twin is that other file.
pub const TAG_50HZ: &str = "50hz";

/// The files used at 60 Hz that have another one for 50 Hz, each with that one.
pub fn at_50hz(entries: &[Entry]) -> impl Iterator<Item = (u64, u64)> + '_ {
    let those = entries.iter().filter(|e| e.tag == TAG_50HZ);
    those.map(|e| (e.twin as u64, e.id))
}

/// Finds those files. main.dol lists them in a table of ten, and the ones they stand in for in
/// a second table right after it, which are also in the characters' table.
fn tag_50hz(entries: &mut [Entry]) {
    const ROWS: u64 = 10;
    let mut at: HashMap<u64, usize> = HashMap::new();
    for (i, e) in entries.iter().enumerate().filter(|(_, e)| e.kind == "anim") {
        let vas = e.refs.iter().filter_map(|r| r.strip_prefix("dol:.data:0x"));
        let vas = vas.map(|r| r.split(' ').next().unwrap_or_default());
        at.extend(vas.filter_map(|r| Some((u64::from_str_radix(r, 16).ok()?, i))));
    }
    let character = |i: usize| {
        let c = chars::classify_entry(&entries[i].refs).ok().flatten();
        c.is_some_and(|c| c.table == "subfiles")
    };
    let row = |va: u64| {
        let (a, b) = (*at.get(&va)?, *at.get(&(va + ROWS * 16))?);
        (!character(a) && character(b)).then_some((a, b))
    };
    let table = |va: u64| (0..ROWS).map(|k| row(va + k * 16)).collect();
    let found: Option<Vec<_>> = at.keys().find_map(|&va| table(va));
    for (a, b) in found.unwrap_or_default() {
        entries[a].twin = entries[b].id as i64;
        entries[a].tag = TAG_50HZ.to_string();
    }
}

/// Names for a shipped bank's sequences, read from its source twin.
///
/// `entries` is the whole index (the source is looked up by id), `data` as in
/// [`annotate`].
pub fn sequence_names(
    data: &dyn Fn(&Entry) -> Result<Vec<u8>>,
    entries: &[Entry],
    e: &Entry,
) -> Option<Vec<String>> {
    if e.tag == TAG_50HZ {
        // the same animations as in the file for 60 Hz, in the same order
        let twin = entries.iter().find(|x| x.id as i64 == e.twin)?;
        return sequence_names(data, entries, twin).or_else(|| bank_names(data, twin));
    }
    let id: u64 = e.tag.strip_prefix("names:")?.parse().ok()?;
    let src = entries.iter().find(|x| x.id == id)?;
    bank_names(data, src)
}

fn bank_names(data: &dyn Fn(&Entry) -> Result<Vec<u8>>, src: &Entry) -> Option<Vec<String>> {
    let d = data(src).ok()?;
    let bank = anim::parse_bank(&d, 0)?;
    Some(bank.sequences.iter().map(|s| s.name.clone()).collect())
}

/// The category name for a letter, from [`CATEGORIES`].
pub fn category_name(letter: &str) -> Option<&'static str> {
    CATEGORIES
        .iter()
        .find(|(k, _)| *k == letter)
        .map(|(_, v)| *v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_names_regex_shapes() {
        assert_eq!(seq_match("b00_wa_000"), Some(('b', 0)));
        assert_eq!(seq_match("o13_x"), Some(('o', 13)));
        assert_eq!(seq_match("b0_x"), None);
        assert_eq!(seq_match("B00_x"), None);
        assert_eq!(seq_match("other01"), None);
    }

    #[test]
    fn proto_names_regex_shapes() {
        assert!(is_proto("b_05"));
        assert!(is_proto("f_k_01"));
        assert!(!is_proto("f_k_"));
        assert!(!is_proto("b00_wa_000"));
        assert!(!is_proto("_05"));
    }

    #[test]
    fn categories_are_listed() {
        assert_eq!(category_name("p"), Some("pitching"));
        assert_eq!(category_name("e"), Some("reactions"));
        assert_eq!(category_name("z"), None);
    }

    #[test]
    fn most_common_takes_first_on_tie() {
        assert_eq!(most_common(&[(3u32, 2), (5, 2), (7, 1)]), Some(3));
        assert_eq!(most_common::<u32>(&[]), None);
    }

    #[test]
    fn annotate_without_data_tags_leftovers() {
        let _g = crate::layout::test_lock();
        // no archive data and no banks: every unreferenced file is a leftover
        // (it has no block, since it is far below the block size)
        let mut e = Entry::new(0, 0x800, 0x800, 0x800, 0, 0, 0);
        e.refs = vec![];
        let mut entries = vec![e];
        let mut lines = Vec::new();
        annotate(
            &|_| Err(anyhow::anyhow!("no data")),
            &mut entries,
            &mut |s| lines.push(s.to_string()),
        );
        assert_eq!(entries[0].tag, "leftover");
        assert_eq!(entries[0].twin, -1);
        assert_eq!(lines.len(), 3);
        assert_eq!(
            lines[0],
            "  twins: 0 unreferenced files duplicate a referenced one"
        );
        assert_eq!(lines[1], "  blocks: none");
    }
}
