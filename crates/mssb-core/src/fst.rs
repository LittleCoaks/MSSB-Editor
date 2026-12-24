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

/// Adds files to a disc, by their paths, after everything it has. Their folders have to be new
/// too. Returns each file's place in `entries` with its place in `paths`.
pub fn append(entries: &mut Vec<Entry>, paths: &[String]) -> Result<Vec<(usize, usize)>> {
    let had = entries.len();
    let mut order: Vec<usize> = (0..paths.len()).collect();
    // a folder's files together: '/' before anything a name can have
    order.sort_by_key(|&i| paths[i].split('/').collect::<Vec<_>>());
    let mut out = Vec::new();
    let mut open: Vec<(usize, &str)> = Vec::new(); // the folders the last file is in
    let close = |entries: &mut Vec<Entry>, open: &mut Vec<(usize, &str)>, keep: usize| {
        let end = entries.len() as u32;
        for (i, _) in open.drain(keep..) {
            if let Kind::Dir { next, .. } = &mut entries[i].kind {
                *next = end;
            }
        }
    };
    for i in order {
        let mut parts: Vec<&str> = paths[i].split('/').collect();
        let file = parts.pop().unwrap_or_default();
        let taken = entries[1..had].iter().any(|e| {
            parts
                .first()
                .is_some_and(|p| e.name.eq_ignore_ascii_case(p))
        });
        if parts.is_empty() || taken || !parts.iter().chain([&file]).all(|p| usable_name(p)) {
            bail!("{} can't be added to the disc", paths[i]);
        }
        let same = open.iter().zip(&parts).take_while(|(o, p)| o.1 == **p);
        let same = same.count();
        close(entries, &mut open, same);
        for p in &parts[same..] {
            let parent = open.last().map_or(0, |o| o.0) as u32;
            open.push((entries.len(), p));
            entries.push(Entry {
                name: p.to_string(),
                kind: Kind::Dir { parent, next: 0 },
            });
        }
        out.push((entries.len(), i));
        entries.push(Entry {
            name: file.to_string(),
            kind: Kind::File { offset: 0, size: 0 },
        });
    }
    close(entries, &mut open, 0);
    let count = entries.len() as u32;
    if let Some(Kind::Dir { next, .. }) = entries.first_mut().map(|e| &mut e.kind) {
        *next = count;
    }
    Ok(out)
}

/// The place of the folder `path` is in, when the disc has it.
fn folder_of(entries: &[Entry], path: &str) -> Option<usize> {
    let (dir, _) = path.rsplit_once('/')?;
    let all = paths(entries).ok()?;
    all.iter()
        .zip(entries)
        .position(|(p, e)| matches!(e.kind, Kind::Dir { .. }) && p == dir)
}

/// Whether the disc has the folder the file `path` goes into.
pub fn has_folder_of(entries: &[Entry], path: &str) -> bool {
    folder_of(entries, path).is_some()
}

/// Adds a file to a folder the disc has, after the others in it. Returns its place in
/// `entries`: everything from there on moved up by one.
pub fn insert(entries: &mut Vec<Entry>, path: &str) -> Result<usize> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let taken = paths(entries)?.iter().any(|p| p.eq_ignore_ascii_case(path));
    let dir = folder_of(entries, path).filter(|_| !taken && usable_name(name));
    let Some((dir, Kind::Dir { next: at, .. })) = dir.map(|d| (d, entries[d].kind.clone())) else {
        bail!("{path} can't be added to the disc");
    };
    // the folder and the ones around it hold the new file; one that ends just before it doesn't
    let mut around = vec![0, dir];
    let mut up = dir;
    while let Kind::Dir { parent, .. } = entries[up].kind {
        if up == 0 {
            break;
        }
        up = parent as usize;
        around.push(up);
    }
    for (i, e) in entries.iter_mut().enumerate() {
        if let Kind::Dir { parent, next } = &mut e.kind {
            if *next > at || (*next == at && around.contains(&i)) {
                *next += 1;
            }
            if *parent >= at {
                *parent += 1;
            }
        }
    }
    let at = at as usize;
    let kind = Kind::File { offset: 0, size: 0 };
    entries.insert(
        at,
        Entry {
            name: name.to_string(),
            kind,
        },
    );
    Ok(at)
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
    fn added_files_go_last() {
        let mut e = sample();
        let new = ["added/music/b.adp", "added/x.adp", "added/music/a.adp"].map(String::from);
        let at = append(&mut e, &new).unwrap();
        let e = parse(&build(&e)).unwrap();
        assert_eq!(files(&e).unwrap()[..4], files(&sample()).unwrap()[..]);
        let all = paths(&e).unwrap();
        assert_eq!(at.len(), 3);
        for (idx, i) in at {
            assert_eq!(all[idx], new[i]);
        }
        let ends = |n: &str| e.iter().find(|x| x.name == n).unwrap().kind.clone();
        let dir = |parent, next| Kind::Dir { parent, next };
        assert_eq!(ends("added"), dir(0, 12));
        assert_eq!(ends("music"), dir(7, 11));
        assert_eq!(ends(""), dir(0, 12));
        for bad in ["sub/x", "x", "added//x", "added/../x"] {
            assert!(append(&mut sample(), &[bad.to_string()]).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_file_goes_into_a_folder_the_disc_has() {
        let mut e = sample();
        assert_eq!(insert(&mut e, "sub/new.bin").unwrap(), 5);
        assert_eq!(insert(&mut e, "empty/only.bin").unwrap(), 7);
        let e = parse(&build(&e)).unwrap();
        let all: Vec<_> = files(&e).unwrap().into_iter().map(|(_, p)| p).collect();
        let want = [
            "a.dat",
            "sub/x.bin",
            "sub/y.bin",
            "sub/new.bin",
            "empty/only.bin",
            "z.txt",
        ];
        assert_eq!(all, want);
        for bad in ["sub/X.bin", "nope/x", "sub/", "sub/..", "x"] {
            assert!(insert(&mut sample(), bad).is_err(), "{bad}");
        }

        // folders in folders: only the ones around the file grow
        let d = |n: &str, parent, next| Entry {
            name: n.into(),
            kind: Kind::Dir { parent, next },
        };
        let deep = vec![
            d("", 0, 5),
            d("a", 0, 4),
            d("b", 1, 3),
            d("c", 1, 4),
            d("e", 0, 5),
        ];
        for (path, at) in [("a/x", 4), ("a/b/x", 3), ("a/c/x", 4), ("e/x", 5)] {
            let mut e = deep.clone();
            assert_eq!(insert(&mut e, path).unwrap(), at);
            let e = parse(&build(&e)).unwrap();
            let mut all = paths(&e).unwrap();
            assert_eq!(all.remove(at), path);
            assert_eq!(all, paths(&deep).unwrap());
        }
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
