//! GameCube file system table (fst.bin): parse and build.
//!
//! Layout: N 12-byte entries, then the NUL-terminated name table. Entry 0 is
//! the root directory. Byte 0 of an entry is 1 for a directory, 0 for a file;
//! bytes 1-3 are the name offset in the name table. A file has (offset, size);
//! a directory has (parent index, index one past its last descendant). On a
//! GameCube disc the file offset is a plain byte offset.

use anyhow::{bail, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Dir { parent: u32, next: u32 },
    File { offset: u32, size: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        matches!(self.kind, Kind::Dir { .. })
    }
}

fn be32(d: &[u8], off: usize) -> u32 {
    u32::from_be_bytes(d[off..off + 4].try_into().unwrap())
}

pub fn parse(buf: &[u8]) -> Result<Vec<Entry>> {
    if buf.len() < 12 {
        bail!("fst.bin is too small");
    }
    if buf[0] != 1 {
        bail!("fst.bin root entry is not a directory");
    }
    let count = be32(buf, 8) as usize;
    let names_at = count
        .checked_mul(12)
        .filter(|&n| n >= 12 && n <= buf.len())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "fst.bin entry count {count} does not fit in {} bytes",
                buf.len()
            )
        })?;
    let names = &buf[names_at..];
    let mut v = Vec::with_capacity(count);
    for i in 0..count {
        let e = &buf[i * 12..i * 12 + 12];
        let name_off = (u32::from_be_bytes([0, e[1], e[2], e[3]])) as usize;
        let (a, b) = (be32(e, 4), be32(e, 8));
        let name = if i == 0 {
            String::new()
        } else {
            let rest = names
                .get(name_off..)
                .ok_or_else(|| anyhow::anyhow!("entry {i}: name offset out of range"))?;
            let end = rest
                .iter()
                .position(|&c| c == 0)
                .ok_or_else(|| anyhow::anyhow!("entry {i}: unterminated name"))?;
            String::from_utf8(rest[..end].to_vec())
                .map_err(|_| anyhow::anyhow!("entry {i}: file name is not UTF-8"))?
        };
        let kind = match e[0] {
            0 => Kind::File { offset: a, size: b },
            1 => {
                if (b as usize) > count || (b as usize) <= i || (a as usize) >= count.max(1) {
                    bail!("entry {i}: bad directory range (parent {a}, next {b})");
                }
                Kind::Dir { parent: a, next: b }
            }
            f => bail!("entry {i}: unknown flags {f}"),
        };
        v.push(Entry { name, kind });
    }
    Ok(v)
}

pub fn build(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(entries.len() * 12 + 256);
    let mut names: Vec<u8> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let name_off = if i == 0 {
            0
        } else {
            let o = names.len() as u32;
            names.extend_from_slice(e.name.as_bytes());
            names.push(0);
            o
        };
        let (flag, a, b) = match e.kind {
            Kind::Dir { parent, next } => (1u8, parent, next),
            Kind::File { offset, size } => (0u8, offset, size),
        };
        out.push(flag);
        out.extend_from_slice(&name_off.to_be_bytes()[1..]);
        out.extend_from_slice(&a.to_be_bytes());
        out.extend_from_slice(&b.to_be_bytes());
    }
    out.extend_from_slice(&names);
    out
}

/// Whether a name from a disc can be a file's name here and stay inside the folder.
pub fn usable_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':'])
}

/// Full path ("dir/sub/file") of every entry; the root is "".
pub fn paths(entries: &[Entry]) -> Result<Vec<String>> {
    let mut res = vec![String::new(); entries.len()];
    let mut stack: Vec<(usize, String)> = Vec::new(); // (end index, prefix)
    for (i, e) in entries.iter().enumerate().skip(1) {
        while stack.last().is_some_and(|(end, _)| *end <= i) {
            stack.pop();
        }
        if !usable_name(&e.name) {
            bail!("entry {i}: unusable name {:?}", e.name);
        }
        let prefix = stack.last().map(|(_, p)| p.as_str()).unwrap_or("");
        let p = format!("{prefix}{}", e.name);
        if let Kind::Dir { next, .. } = e.kind {
            stack.push((next as usize, format!("{p}/")));
        }
        res[i] = p;
    }
    Ok(res)
}

/// Indices of file entries with their paths, in FST order.
pub fn files(entries: &[Entry]) -> Result<Vec<(usize, String)>> {
    let p = paths(entries)?;
    Ok(entries
        .iter()
        .enumerate()
        .filter(|(_, e)| !e.is_dir())
        .map(|(i, _)| (i, p[i].clone()))
        .collect())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn sample() -> Vec<Entry> {
        let f = |n: &str, o, s| Entry {
            name: n.into(),
            kind: Kind::File { offset: o, size: s },
        };
        let d = |n: &str, p, x| Entry {
            name: n.into(),
            kind: Kind::Dir { parent: p, next: x },
        };
        vec![
            d("", 0, 7),
            f("a.dat", 0x8000, 10),
            d("sub", 0, 5),
            f("x.bin", 0x10000, 20),
            f("y.bin", 0x18000, 0),
            d("empty", 0, 6),
            f("z.txt", 0x20000, 5),
        ]
    }

    #[test]
    fn roundtrip() {
        let e = sample();
        let b = build(&e);
        assert_eq!(parse(&b).unwrap(), e);
        assert_eq!(build(&parse(&b).unwrap()), b);
        assert_eq!(&b[..12], &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7]);
    }

    #[test]
    fn path_listing() {
        let p = paths(&sample()).unwrap();
        assert_eq!(p[1], "a.dat");
        assert_eq!(p[3], "sub/x.bin");
        assert_eq!(p[4], "sub/y.bin");
        assert_eq!(p[5], "empty");
        assert_eq!(p[6], "z.txt");
        let f = files(&sample()).unwrap();
        assert_eq!(f.len(), 4);
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse(&[0; 4]).is_err());
        let mut b = build(&sample());
        b[8..12].copy_from_slice(&1000u32.to_be_bytes());
        assert!(parse(&b).is_err());
    }
}
