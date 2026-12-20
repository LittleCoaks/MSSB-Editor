//! Port of zzzzdat/placement.py.
//!
//! Stadium prop placement tables (game.rel).
//!
//! A prop pack's actors place the scenery that exists once (the waves, the
//! river, the smoke). Objects the park uses several times - palm trees, Thwomps,
//! Chain Chomps - sit at the pack's origin, and game.rel's .data lists where each
//! copy goes. The tables differ per park but share a shape: records of a
//! position (x, y, z floats, actor space: -Y is up, +Z is the outfield), a
//! four-byte tag whose first byte is the record type and third the copy number,
//! and for some a Y rotation in degrees and a scale; a record of another type
//! ends the table.
//!
//! ```text
//!     Mario Stadium  `marioStadiumTrees` (US .data+0x17B98): five palm trees
//!     Bowser Castle  `thwompStaticValues` (+0x17514): six Thwomps, 18 up;
//!                    +0x17704: two upright and six flat star panels
//!     Wario Palace   `chompPlacementConfig` (+0x182C8): the two Chain Chomps;
//!                    +0x185D0: eight bench plants;
//!                    `sandStarPlacementConfig` (+0x18730): three sand stars
//!     Yoshi Park     `parkPlantData` (+0x18ED0): six Piranha Plants
//!     Peach's Garden `blocks` (+0x1BA98): sixteen floating blocks, 9-12 up
//!     DK Jungle      `barrelLauncherDataStruct` (+0x1B884): the two cannons;
//!                    `jungleKlaptrapData` (+0x1B9A4): three Klaptraps in the river
//!     Toy Field      +0x19090: eight floor panels
//!
//! ```
//! The tables are found by their first record's bytes, not by address, so every
//! build that carries the same values works. The tag's first byte is the object's
//! number in the pack - in most parks simply the n-th model (Mario 2 = the palm,
//! Bowser 2/4/5 = Thwomp and the two star panels, Peach 0-3 = brick, brick made
//! of pieces, ? block, note block, Toy 0/2/4/5 = panels). DK Jungle counts the
//! barrel and its broken twin as one (1 = cannon, 2 = Klaptrap), so each table
//! names its sections outright. Records left at the origin (Peach's nine block
//! shadows) and the things that only appear mid-game (Wario Palace's sandstorms,
//! Bowser's fireballs, DK's rolling barrels) are not drawn.

use std::collections::BTreeMap;

use serde::Serialize;

/// The key of a section entry: a record type, or a (type, copy) pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Type(u8),
    TypeCopy(u8, u8),
}

#[derive(Debug, Clone, Copy)]
pub struct Table {
    /// the first record's position: the anchor searched for
    pub first: (f64, f64, f64),
    pub stride: usize,
    /// offset of the 4-byte tag
    pub tag: usize,
    /// record type -> section, or (type, copy) -> section
    pub sections: &'static [(Section, u32)],
    /// offset of the Y rotation (degrees)
    pub rot: Option<usize>,
    /// offset of the 3-float scale
    pub scale: Option<usize>,
}

/// The placement tables of a stadium (stadiums.NAMES order). Empty for any other index.
pub fn tables(stadium: usize) -> &'static [Table] {
    match stadium {
        0 => &[Table {
            first: (24.4, 0.0, 117.2),
            stride: 0x20,
            tag: 0x1C,
            sections: &[(Section::Type(2), 7)],
            rot: Some(0x18),
            scale: Some(0x0C),
        }],
        1 => &[
            Table {
                first: (-51.592, -18.0, 68.051),
                stride: 0x14,
                tag: 0x10,
                sections: &[(Section::Type(2), 6)],
                rot: Some(0x0C),
                scale: None,
            },
            Table {
                first: (-12.891, -5.93, 87.961),
                stride: 0x14,
                tag: 0x10,
                sections: &[(Section::Type(4), 10), (Section::Type(5), 12)],
                rot: Some(0x0C),
                scale: None,
            },
        ],
        2 => &[
            Table {
                first: (55.0, 0.0, 40.0),
                stride: 0x34,
                tag: 0x0C,
                sections: &[(Section::TypeCopy(0, 1), 2), (Section::TypeCopy(0, 2), 4)],
                rot: Some(0x14),
                scale: None,
            },
            Table {
                first: (37.4, 0.0, 8.0),
                stride: 0x20,
                tag: 0x0C,
                sections: &[(Section::Type(7), 17)],
                rot: Some(0x1C),
                scale: Some(0x10),
            },
            Table {
                first: (0.0, 0.15, 60.0),
                stride: 0x10,
                tag: 0x0C,
                sections: &[
                    (Section::TypeCopy(8, 1), 20),
                    (Section::TypeCopy(8, 2), 22),
                    (Section::TypeCopy(8, 3), 24),
                ],
                rot: None,
                scale: None,
            },
        ],
        3 => &[Table {
            first: (-18.0, 0.0, 52.0),
            stride: 0x1C,
            tag: 0x10,
            sections: &[(Section::Type(0), 2)],
            rot: Some(0x0C),
            scale: None,
        }],
        4 => &[Table {
            first: (-12.0, -12.0, 55.0),
            stride: 0x14,
            tag: 0x10,
            sections: &[
                (Section::Type(0), 2),
                (Section::Type(1), 4),
                (Section::Type(2), 7),
                (Section::Type(3), 9),
            ],
            rot: Some(0x0C),
            scale: None,
        }],
        5 => &[
            Table {
                first: (32.536, 4.0, 100.625),
                stride: 0x14,
                tag: 0x10,
                sections: &[(Section::Type(1), 8)],
                rot: Some(0x0C),
                scale: None,
            },
            Table {
                first: (-22.621, 0.0, 66.963),
                stride: 0x18,
                tag: 0x10,
                sections: &[(Section::Type(2), 10)],
                rot: Some(0x0C),
                scale: None,
            },
        ],
        6 => &[Table {
            first: (17.6, 0.11, 36.0),
            stride: 0x14,
            tag: 0x10,
            sections: &[
                (Section::Type(0), 2),
                (Section::Type(2), 6),
                (Section::Type(4), 10),
                (Section::Type(5), 12),
            ],
            rot: Some(0x0C),
            scale: None,
        }],
        _ => &[],
    }
}

/// A pack's day and night twins of the same object (Mario Stadium: the boat and the palm): (day, night).
pub fn night_twins(stadium: usize) -> &'static [(u32, u32)] {
    match stadium {
        0 => &[(4, 10), (7, 13)],
        _ => &[],
    }
}

/// One placed copy, in the viewer's space.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Instance {
    pub pos: [f64; 3],
    pub rot: f64,
    pub scale: [f64; 3],
}

/// Python `_section`: the section a tag names, if any. The (type, copy) key wins over the type alone.
fn section_for(t: &Table, tag: Option<&[u8]>) -> Option<u32> {
    let tag = tag?;
    if tag.len() < 4 {
        return None;
    }
    let pair = Section::TypeCopy(tag[0], tag[2]);
    let by_pair = t.sections.iter().find(|(k, _)| *k == pair).map(|(_, v)| *v);
    by_pair.or_else(|| {
        t.sections
            .iter()
            .find(|(k, _)| *k == Section::Type(tag[0]))
            .map(|(_, v)| *v)
    })
}

fn be_f32_at(data: &[u8], off: usize) -> Option<f64> {
    let b = data.get(off..off + 4)?;
    Some(f32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f64)
}

fn be_vec3_at(data: &[u8], off: usize) -> Option<(f64, f64, f64)> {
    Some((
        be_f32_at(data, off)?,
        be_f32_at(data, off + 4)?,
        be_f32_at(data, off + 8)?,
    ))
}

/// The first position in `data` at or after `start` where `pat` occurs.
fn find_from(data: &[u8], pat: &[u8], start: usize) -> Option<usize> {
    if pat.is_empty() || data.len() < pat.len() {
        return None;
    }
    (start..=data.len() - pat.len()).find(|&p| &data[p..p + pat.len()] == pat)
}

/// Where a table starts: the first 4-aligned match of its anchor whose tag names a section.
fn find_table(data: &[u8], t: &Table) -> Option<usize> {
    let (x, y, z) = t.first;
    let mut pat = Vec::with_capacity(12);
    for v in [x, y, z] {
        pat.extend_from_slice(&(v as f32).to_be_bytes());
    }
    let mut start = 0;
    while let Some(at) = find_from(data, &pat, start) {
        if at % 4 == 0
            && at + t.stride <= data.len()
            && section_for(t, data.get(at + t.tag..at + t.tag + 4)).is_some()
        {
            return Some(at);
        }
        start = at + 1;
    }
    None
}

/// {section: [{pos, rot, scale}]} in the viewer's space (the static export's
/// half-turn about X: x, -y, -z, and a Y rotation that turns the other way).
pub fn instances(rel_data: &[u8], stadium: usize) -> BTreeMap<u32, Vec<Instance>> {
    let mut out: BTreeMap<u32, Vec<Instance>> = BTreeMap::new();
    for t in tables(stadium) {
        let Some(mut at) = find_table(rel_data, t) else {
            continue;
        };
        for _ in 0..64 {
            if at + t.stride > rel_data.len() {
                break;
            }
            let Some(sec) = section_for(t, rel_data.get(at + t.tag..at + t.tag + 4)) else {
                break;
            };
            let Some((x, y, z)) = be_vec3_at(rel_data, at) else {
                break;
            };
            if !(x != 0.0 || y != 0.0 || z != 0.0) {
                at += t.stride; // parked at the origin until the game needs it
                continue;
            }
            let rot = match t.rot {
                Some(r) => match be_f32_at(rel_data, at + r) {
                    Some(v) => v,
                    None => break,
                },
                None => 0.0,
            };
            let scale = match t.scale {
                Some(s) => match be_vec3_at(rel_data, at + s) {
                    Some((a, b, c)) => [a, b, c],
                    None => break,
                },
                None => [1.0, 1.0, 1.0],
            };
            out.entry(sec).or_default().push(Instance {
                pos: [x, -y, -z],
                rot: -rot,
                scale,
            });
            at += t.stride;
        }
    }
    for &(day, night) in night_twins(stadium) {
        if let Some(v) = out.get(&day).cloned() {
            out.insert(night, v);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(x: f32, z: f32, s: f32, rot: f32, tag: [u8; 4]) -> Vec<u8> {
        let mut v = Vec::new();
        for f in [x, 0.0, z, s, s, s, rot] {
            v.extend_from_slice(&f.to_be_bytes());
        }
        v.extend_from_slice(&tag);
        v
    }

    fn f32r(v: f32) -> f64 {
        v as f64
    }

    #[test]
    fn tree_table_is_found_and_read() {
        let mut table = rec(24.4, 117.2, 1.0, -16.0, [2, 1, 0, 0]);
        table.extend(rec(-22.0, 109.8, 0.9, 32.0, [2, 1, 0, 0]));
        table.extend(rec(0.0, 0.0, 0.0, 0.0, [4, 0, 0, 0]));
        let mut data = vec![0u8; 0x40];
        data.extend(&table);
        data.extend(vec![0u8; 0x40]);
        let got = instances(&data, 0);
        assert_eq!(got[&7].len(), 2);
        assert_eq!(got[&13].len(), 2); // the day palm and its night twin
        let first = &got[&7][0];
        // actor space (-Y up, +Z outfield) to the viewer's: x, -y, -z, and the turn reversed
        assert_eq!(first.pos, [f32r(24.4), -0.0, -f32r(117.2)]);
        assert_eq!(first.rot, 16.0);
        assert!((got[&7][1].scale[0] - 0.9).abs() < 1e-6);
    }

    #[test]
    fn copy_number_picks_the_model() {
        // Wario Palace's Chain Chomps: 0x34-byte records, the tag's third byte is the copy
        let rec = |x: f32, copy: u8| {
            let mut v = Vec::new();
            for f in [x, 0.0, 40.0] {
                v.extend_from_slice(&f.to_be_bytes());
            }
            v.extend_from_slice(&[0, 1, copy, 0]);
            for f in [0.0, 180.0, 0.0, 0.0, 180.0, 0.0, 160.0, 120.0, 0.0] {
                v.extend_from_slice(&(f as f32).to_be_bytes());
            }
            v
        };
        let mut data = rec(55.0, 1);
        data.extend(rec(-55.0, 2));
        data.extend(
            [0.0f32, 0.0, 0.0]
                .iter()
                .flat_map(|f| f.to_be_bytes())
                .chain([0xD, 0, 0, 0])
                .collect::<Vec<u8>>(),
        );
        data.extend(vec![0u8; 0x40]);
        let got = instances(&data, 2);
        assert_eq!(got[&2][0].pos[0], 55.0);
        assert_eq!(got[&4][0].pos[0], -55.0);
        assert_eq!(got[&2][0].rot, -180.0);
    }

    #[test]
    fn missing_table_is_no_instances() {
        assert!(instances(&[0u8; 256], 1).is_empty());
        assert!(instances(&[], 5).is_empty());
        assert!(instances(&[0u8; 256], 99).is_empty());
    }
}
