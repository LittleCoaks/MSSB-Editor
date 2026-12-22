//! Where a built game keeps its files.
//!
//! The index lists where every file of ZZZZ.dat is in the original game. A build that
//! changed files can hold them elsewhere: one that grew is at the end of the archive, and
//! so are the files that made room for a longer ARAM chunk. The game itself goes by the
//! records in its code, so this reads them again.
//!
//! Code that was added moves the records as well. Most still say what they said in the
//! original, so those are looked for first, and a changed record is where its unchanged
//! neighbours moved to.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::Result;
use serde_json::{Map, Value};

use crate::aram;
use crate::edit::Ref;
use crate::game::{Game, ARCHIVE_NAME};
use crate::index::{self, Binary, Entry, FLAG_COMPRESSED, REL_MODULES};
use crate::layout::Layout;
use crate::lzss;

/// The archive the RELs are in.
const CODE_ARCHIVE: &str = "aaaa.dat";
const SIZE_MASK: u32 = 0x0FFF_FFFF;
/// The most a REL may unpack to.
const MAX_REL: usize = 0x100_0000;

/// A file's place, as its record gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub offset: u64,
    pub disc_size: u64,
    pub size: u64,
}

type Record = [u32; 4];

/// The data of one module's section, by address. A DOL's sections count as one.
struct Data<'a> {
    parts: Vec<(u64, &'a [u8])>,
}

impl<'a> Data<'a> {
    fn new(b: &'a Binary, section: &str) -> Data<'a> {
        let named = |s: &&index::Section| b.module == "dol" || s.name == section;
        let parts = b.sections.iter().filter(named);
        Data {
            parts: parts
                .filter_map(|s| Some((s.base, b.data.get(s.offset..s.offset + s.len)?)))
                .collect(),
        }
    }

    fn record(&self, at: u64) -> Option<Record> {
        self.parts.iter().find_map(|(base, d)| {
            let i = usize::try_from(at.checked_sub(*base)?).ok()?;
            let b = d.get(i..i.checked_add(16)?)?;
            Some(words(b))
        })
    }

    /// The address of each of `wanted` that is in the data exactly once.
    fn find(&self, wanted: &BTreeSet<Record>) -> HashMap<Record, u64> {
        let mut found: HashMap<Record, Option<u64>> = HashMap::new();
        for (base, d) in &self.parts {
            for i in (0..d.len().saturating_sub(15)).step_by(4) {
                let r = words(&d[i..i + 16]);
                if wanted.contains(&r) {
                    let at = base + i as u64;
                    found.entry(r).and_modify(|v| *v = None).or_insert(Some(at));
                }
            }
        }
        found
            .into_iter()
            .filter_map(|(r, at)| Some((r, at?)))
            .collect()
    }
}

fn words(b: &[u8]) -> Record {
    std::array::from_fn(|i| {
        let w = &b[i * 4..i * 4 + 4];
        u32::from_be_bytes([w[0], w[1], w[2], w[3]])
    })
}

/// How far the records of one section moved, from those that didn't change.
struct Shift {
    /// (address in the original, how far it moved), by address
    known: Vec<(u64, i64)>,
}

impl Shift {
    fn new(data: &Data, stock: &[(u64, Record)]) -> Shift {
        let mut times: HashMap<Record, u32> = HashMap::new();
        for (_, r) in stock {
            *times.entry(*r).or_default() += 1;
        }
        let once: BTreeSet<Record> = stock
            .iter()
            .map(|s| s.1)
            .filter(|r| times[r] == 1)
            .collect();
        let found = data.find(&once);
        let mut known: Vec<(u64, i64)> = Vec::new();
        for (at, r) in stock {
            // a record that is where it was needs no search
            if data.record(*at) == Some(*r) {
                known.push((*at, 0));
            } else if let Some(now) = found.get(r) {
                known.push((*at, *now as i64 - *at as i64));
            }
        }
        known.sort_unstable();
        Shift { known }
    }

    /// Where the record that was at `at` can be now: as far along as the unchanged ones
    /// on either side of it.
    fn places(&self, at: u64) -> Vec<u64> {
        let i = self.known.partition_point(|k| k.0 < at);
        let sides = [i.checked_sub(1), Some(i)];
        let mut out: Vec<u64> = sides
            .into_iter()
            .flatten()
            .filter_map(|i| self.known.get(i))
            .filter_map(|(_, by)| at.checked_add_signed(*by))
            .collect();
        out.dedup();
        out
    }
}

/// The base the record at `r` counts its offset from.
fn base(layout: &Layout, r: &Ref) -> u64 {
    let tables = layout.relative_tables();
    let own = tables
        .iter()
        .find(|(at, n, _)| r.module == "dol" && (*at..at + n * 16).contains(&r.addr));
    own.map_or(0, |t| t.2)
}

/// The record that describes `e` in the original game.
fn stock_record(e: &Entry, base: u64) -> Option<Record> {
    let word = |v: u64| u32::try_from(v).ok();
    let (params, flag) = match e.compressed() {
        true => (e.repeat_bits << 8 | e.lookback_bits, FLAG_COMPRESSED << 28),
        false => (0, 0),
    };
    Some([
        params,
        flag | word(e.size)?,
        word(e.offset.checked_sub(base)?)?,
        word(e.disc_size)?,
    ])
}

/// `rec` as a place for `e`, when it can be one: packed the same way and inside the archive.
fn place(rec: Record, e: &Entry, base: u64, archive: u64) -> Option<Place> {
    let stock = stock_record(e, base)?;
    let p = Place {
        offset: base + u64::from(rec[2]),
        disc_size: rec[3].into(),
        size: (rec[1] & SIZE_MASK).into(),
    };
    let align = if base == 0 { 0x800 } else { aram::ALIGN };
    let fits = p.offset.is_multiple_of(align) && p.offset + p.disc_size <= archive;
    let whole = if e.compressed() {
        p.disc_size <= p.size + 32
    } else {
        p.disc_size >= p.size && p.disc_size - p.size < 32
    };
    let same = rec[0] == stock[0] && rec[1] & !SIZE_MASK == stock[1] & !SIZE_MASK;
    (same && fits && whole && p.size > 0).then_some(p)
}

/// The files that are somewhere else than the index says, or have another size. `skip`
/// has the records that are known to describe another file.
pub fn moved(
    bins: &[Binary],
    entries: &[Entry],
    layout: &Layout,
    sizes: &HashMap<&str, u64>,
    skip: &BTreeSet<(String, u64)>,
) -> Result<BTreeMap<u64, Place>> {
    // every record, by the section it is in
    let mut sections: BTreeMap<(String, String), Vec<(Ref, &Entry)>> = BTreeMap::new();
    for e in entries {
        if !sizes.contains_key(e.archive.as_str()) {
            continue;
        }
        for r in &e.refs {
            let Some(r) = Ref::parse(r)? else { continue };
            if skip.contains(&(r.module.clone(), r.addr)) {
                continue;
            }
            let part = if r.module == "dol" { "" } else { &r.section };
            let key = (r.module.clone(), part.to_string());
            sections.entry(key).or_default().push((r, e));
        }
    }
    let mut unchanged = BTreeSet::new();
    let mut out: BTreeMap<u64, Place> = BTreeMap::new();
    for ((module, section), refs) in &sections {
        let Some(b) = bins.iter().find(|b| b.module == *module) else {
            continue;
        };
        let data = Data::new(b, section);
        let stock: Vec<(u64, Record)> = refs
            .iter()
            .filter_map(|(r, e)| Some((r.addr, stock_record(e, base(layout, r))?)))
            .collect();
        let shift = Shift::new(&data, &stock);
        for (r, e) in refs {
            let from = base(layout, r);
            let Some(old) = stock_record(e, from) else {
                continue;
            };
            let now: Vec<Record> = shift
                .places(r.addr)
                .into_iter()
                .filter_map(|at| data.record(at))
                .collect();
            if now.contains(&old) {
                unchanged.insert(e.id);
                continue;
            }
            let mut fits: Vec<Place> = now
                .into_iter()
                .filter_map(|rec| place(rec, e, from, sizes[e.archive.as_str()]))
                .collect();
            fits.dedup();
            if let [one] = fits[..] {
                out.entry(e.id).or_insert(one);
            }
        }
    }
    // a file one of whose records still names it hasn't moved
    out.retain(|id, _| !unchanged.contains(id));
    Ok(out)
}

/// main.dol and the RELs as the game has them. A REL's place comes from main.dol, since a
/// build packs them again.
fn binaries(game: &Game, entries: &[Entry], layout: &Layout) -> Result<Vec<Binary>> {
    let dol = match (game.dol_path(), &game.iso) {
        (Some(p), _) => index::load_dol(&p)?,
        (None, Some(iso)) => index::load_dol_from_image(iso)?,
        (None, None) => return Ok(Vec::new()),
    };
    let mut rels = Vec::new();
    {
        let data = Data::new(&dol, "");
        let mut stock = Vec::new();
        for e in entries.iter().filter(|e| e.archive == ARCHIVE_NAME) {
            for r in &e.refs {
                if let Some(r) = Ref::parse(r)?.filter(|r| r.module == "dol") {
                    stock.extend(stock_record(e, base(layout, &r)).map(|s| (r.addr, s)));
                }
            }
        }
        let shift = Shift::new(&data, &stock);
        for (i, (module, _)) in REL_MODULES.iter().enumerate() {
            let at = layout.rel_table_va + i as u64 * 16;
            let rel = shift.places(at).into_iter().find_map(|at| {
                let [params, size, offset, packed] = data.record(at)?;
                if params != 0x40B || size >> 28 != FLAG_COMPRESSED {
                    return None;
                }
                let blob = game.read_at(CODE_ARCHIVE, offset.into(), packed as usize)?;
                let size = (size & SIZE_MASK) as usize;
                let d = lzss::decompress(&blob, 0xB, 4, size.min(MAX_REL)).ok()?;
                index::load_rel_bytes(module, &d).ok()
            });
            rels.extend(rel);
        }
    }
    rels.push(dol);
    Ok(rels)
}

/// The packed size of a REL in a copy the editor writes to, which changes whenever it packs
/// the REL again. `None` when its record isn't where the original has it.
pub fn code_size(game: &Game, e: &Entry) -> Option<u64> {
    let r = Ref::parse(e.refs.first()?).ok()??;
    let dol = index::load_dol(&game.dol_path()?).ok()?;
    let [_, _, offset, packed] = Data::new(&dol, "").record(r.addr)?;
    (u64::from(offset) == e.offset).then_some(packed.into())
}

/// Gives each entry its place in this copy of the game before the editor changed it.
/// `journal` has what the editor changed since.
pub fn follow(
    game: &Game,
    entries: &mut [Entry],
    layout: &Layout,
    archive: u64,
    journal: &Map<String, Value>,
) -> Result<()> {
    let mut skip = BTreeSet::new();
    let clones = journal.get("_clones").and_then(Value::as_object);
    for c in clones.into_iter().flat_map(|c| c.values()) {
        for va in c["backup"].as_object().into_iter().flat_map(|b| b.keys()) {
            if let Ok(va) = u64::from_str_radix(va.trim_start_matches("0x"), 16) {
                skip.insert(("dol".to_string(), va));
            }
        }
        for list in ["copied", "shared"] {
            for x in c[list].as_array().into_iter().flatten() {
                if let (Some(m), Some(at)) = (x["module"].as_str(), x["addr"].as_u64()) {
                    skip.insert((m.to_string(), at));
                }
            }
        }
    }
    let bins = binaries(game, entries, layout)?;
    let mut sizes = HashMap::from([(ARCHIVE_NAME, archive)]);
    if let Some(code) = game.locate(CODE_ARCHIVE).ok().flatten() {
        sizes.insert(CODE_ARCHIVE, code.size);
    }
    let now = moved(&bins, entries, layout, &sizes, &skip)?;
    let chunk = aram::journal_record(journal);
    for e in entries.iter_mut() {
        let edited = journal.get(&e.id.to_string()).map(|v| &v["original"]);
        let place = match edited {
            Some(o) => match (
                o["offset"].as_u64(),
                o["disc_size"].as_u64(),
                o["size"].as_u64(),
            ) {
                (Some(offset), Some(disc_size), Some(size)) => Some(Place {
                    offset,
                    disc_size,
                    size,
                }),
                _ => None,
            },
            None => now.get(&e.id).copied(),
        };
        if let Some(p) = place {
            let home = aram::offset_before(chunk, p.offset).filter(|_| e.archive == ARCHIVE_NAME);
            e.offset = home.unwrap_or(p.offset);
            e.disc_size = p.disc_size;
            e.size = p.size;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u64, offset: u64, addr: u64) -> Entry {
        serde_json::from_value(serde_json::json!({
            "id": id, "offset": offset, "disc_size": 0x40, "size": 0x80, "flags": 4,
            "lookback_bits": 11, "repeat_bits": 4, "refs": [format!("dol:.data:{addr:#x} t")],
        }))
        .unwrap()
    }

    fn dol(data: &[u32]) -> Binary {
        let data: Vec<u8> = data.iter().flat_map(|w| w.to_be_bytes()).collect();
        Binary {
            module: "dol".into(),
            path: Default::default(),
            sections: vec![index::Section {
                offset: 0,
                len: data.len(),
                name: ".data".into(),
                base: 0x8000_0000,
            }],
            data,
        }
    }

    fn rec(offset: u32, disc: u32, size: u32) -> Record {
        [0x40B, 0x4000_0000 | size, offset, disc]
    }

    fn find(d: &[u32]) -> Vec<(u64, u64, u64)> {
        let entries: Vec<Entry> = (0..3)
            .map(|i| entry(i, (i + 1) * 0x800, 0x8000_0000 + i * 16))
            .collect();
        let skip = BTreeSet::new();
        let sizes = HashMap::from([(ARCHIVE_NAME, 0x10_0000)]);
        let m = moved(&[dol(d)], &entries, &Layout::us(), &sizes, &skip).unwrap();
        m.into_iter()
            .map(|(id, p)| (id, p.offset, p.size))
            .collect()
    }

    #[test]
    fn a_record_that_changed_gives_the_new_place() {
        let same = [
            rec(0x800, 0x40, 0x80),
            rec(0x1000, 0x40, 0x80),
            rec(0x1800, 0x40, 0x80),
        ];
        assert_eq!(find(&same.concat()), []);
        let mut grown = same;
        grown[1] = rec(0x8000, 0x900, 0x1000);
        assert_eq!(find(&grown.concat()), [(1, 0x8000, 0x1000)]);
        // the last one has a neighbour on one side only
        let mut last = same;
        last[2] = rec(0x9000, 0x40, 0x90);
        assert_eq!(find(&last.concat()), [(2, 0x9000, 0x90)]);
    }

    #[test]
    fn records_that_moved_with_the_code_are_followed() {
        let mut d = vec![7, 7, 7];
        d.extend([rec(0x800, 0x40, 0x80), rec(0x8000, 0x900, 0x1000)].concat());
        d.extend(rec(0x1800, 0x40, 0x80));
        assert_eq!(find(&d), [(1, 0x8000, 0x1000)]);
    }

    #[test]
    fn a_record_that_is_no_place_is_left_alone() {
        for bad in [
            rec(0x8001, 0x40, 0x80),
            rec(0x80_0000, 0x40, 0x80),
            [0, 0x80, 0x8000, 0x80],
        ] {
            let d = [rec(0x800, 0x40, 0x80), bad, rec(0x1800, 0x40, 0x80)];
            assert_eq!(find(&d.concat()), []);
        }
    }
}
