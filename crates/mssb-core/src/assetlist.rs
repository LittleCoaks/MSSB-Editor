//! Port of zzzzdat/assetlist.py: mssb-dtk's list of the files in ZZZZ.dat, which
//! decides their names.
//!
//! mssb-dtk (the decompilation) owns the names of the game's asset files: its
//! `config/GYQE01/assets.txt` gives each file the game loads by a record a path
//! such as `stadium/mario_stadium.dat` or `aram/char/mario/model.dat`, and the C
//! source refers to the file by a macro made from that path. A decomp folder extracts
//! the files into an `assets/` folder under the same paths. The editor ships a
//! copy for each release a decomp folder can be opened as (`index/assets_<ID>.txt`; refresh
//! them with `mssbtool editor update-asset-list`) and shows the same tree.
//!
//! Each line: `path offset disc_size flags_size lookback repeat slot rel
//! [original]`, numbers in hex where prefixed 0x. A build without a list borrows the
//! American one's names through `names::asset_paths`.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::{anyhow, Context, Result};

use crate::config::index_dir;

/// The build whose names the ones without a list borrow.
pub const LIST_VERSION: &str = "GYQE01";

/// One line of the list: a file ZZZZ.dat holds, with its record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedFile {
    /// The file's path (`stadium/mario_stadium.dat`).
    pub path: String,
    /// Offset in ZZZZ.dat.
    pub offset: u64,
    /// Bytes on disc.
    pub disc_size: u64,
    /// The record's flags and decompressed size word.
    pub flags_size: u64,
    /// LZSS settings (0 when the file is stored).
    pub lookback: u32,
    pub repeat: u32,
    /// Bytes the file may take in place.
    pub slot: u64,
    /// True when the record is inside the ARAM chunk, so its offset is chunk-relative.
    pub rel: bool,
    /// The file name embedded in it, or "".
    pub original: String,
}

/// The list file for `version`, in the index folder.
pub fn list_path(version: &str) -> PathBuf {
    index_dir().join(format!("assets_{version}.txt"))
}

/// Parses a hex number, with or without a `0x` prefix (Python's `int(s, 16)`).
fn parse_hex(s: &str) -> Result<u64> {
    let t = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u64::from_str_radix(t, 16).map_err(|e| anyhow!("{s:?} is not a hex number: {e}"))
}

/// Parses the text of an asset list. Blank lines, `#` comments and the
/// `aram_chunk` header line are skipped. A line with fewer than 8 columns is an
/// error, as in Python.
pub fn parse(text: &str) -> Result<Vec<ListedFile>> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let n = n + 1;
        let f: Vec<&str> = line.split_whitespace().collect();
        let Some(&first) = f.first() else {
            continue;
        };
        if first.starts_with('#') || first == "aram_chunk" {
            continue;
        }
        if f.len() < 8 {
            return Err(anyhow!("asset list line {n}: expected at least 8 columns"));
        }
        let original = match f.get(8) {
            Some(&o) if o != "-" => o.to_string(),
            _ => String::new(),
        };
        out.push(ListedFile {
            path: first.to_string(),
            offset: parse_hex(f[1]).with_context(|| format!("asset list line {n}"))?,
            disc_size: parse_hex(f[2]).with_context(|| format!("asset list line {n}"))?,
            flags_size: parse_hex(f[3]).with_context(|| format!("asset list line {n}"))?,
            lookback: f[4].parse().unwrap_or(0),
            repeat: f[5].parse().unwrap_or(0),
            slot: parse_hex(f[6]).with_context(|| format!("asset list line {n}"))?,
            rel: f[7] == "1",
            original,
        });
    }
    Ok(out)
}

/// The list for `version`, or an empty list when the editor has none for it.
pub fn load(version: &str) -> Result<Vec<ListedFile>> {
    let p = list_path(version);
    if !p.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
    parse(&text)
}

/// The list for `version` keyed by offset. When two lines share an offset the
/// later one wins, as Python's dict does.
pub fn by_offset(version: &str) -> Result<BTreeMap<u64, ListedFile>> {
    Ok(load(version)?.into_iter().map(|f| (f.offset, f)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
# mssb-dtk asset list
aram_chunk 0x1A00000 0x400000
stadium/mario_stadium.dat 0x2000 0x4000 0x8000 0x1000 0x20 0x2000 0 -
aram/char/mario/model.dat 0x0 0x40 0x80 0x10 0x0 0x40 1 mario00.gpc
";

    #[test]
    fn parses_columns_and_skips_comments_and_header() {
        let files = parse(SAMPLE).unwrap();
        assert_eq!(files.len(), 2);
        let stadium = &files[0];
        assert_eq!(stadium.path, "stadium/mario_stadium.dat");
        assert_eq!((stadium.offset, stadium.disc_size), (0x2000, 0x4000));
        assert_eq!((stadium.flags_size, stadium.slot), (0x8000, 0x2000));
        assert!(!stadium.rel);
        assert_eq!(stadium.original, "");
        assert!(files[1].rel);
        assert_eq!(files[1].original, "mario00.gpc");
    }

    #[test]
    fn a_short_line_is_an_error() {
        assert!(parse("name 0x1 0x2\n").is_err());
    }

    #[test]
    fn by_offset_keeps_the_later_line() {
        let text = "a 0x10 0x1 0x1 0x0 0x0 0x0 0 -\nb 0x10 0x2 0x2 0x0 0x0 0x0 0 -\n";
        let map = parse(text)
            .map(|v| {
                v.into_iter()
                    .map(|f| (f.offset, f))
                    .collect::<BTreeMap<_, _>>()
            })
            .unwrap();
        assert_eq!(map[&0x10].path, "b");
    }
}
