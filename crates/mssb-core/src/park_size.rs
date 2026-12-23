//! How large a stadium's file can be.
//!
//! The game checks neither of the two places a stadium's file goes, and writes over whatever
//! follows:
//!
//! - When the stadium is picked, the menus copy the packed file to the end of audio memory,
//!   into a block of a fixed size (`loadStadiumFileAsync`).
//! - A match unpacks it into main memory, which also holds both teams.
//!
//! The second limit was measured on the American disc in Dolphin. With the original characters a
//! match had room for a file of 2.90 to 3.14 MB, depending on the stadium and the teams, and
//! Toy Field's own mode for 2.45 MB. The limits here leave about 400 KB of that, since not
//! every team and scene was tried.

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::Result;

use crate::edit::{edit_error, packed};
use crate::store::Store;

pub const PACKED: usize = 0xF_0000 - 0x2BC0;
const UNPACKED: usize = 2_500_000;
const TOY_FIELD: usize = 2_000_000;
/// How many characters are in a match.
const TEAMS: usize = 18;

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

/// What is wrong with a stadium of these sizes, when the characters of a match take `more`
/// than the original ones.
fn too_large(path: &str, packed: usize, unpacked: usize, more: usize) -> Option<String> {
    if packed > PACKED {
        return Some(format!(
            "{path} would be too large packed: {} bytes, and the game has room for {}. Textures \
             usually take the most, so use fewer or smaller ones",
            number(packed),
            number(PACKED)
        ));
    }
    let most = match path.contains("toy_field") {
        true => TOY_FIELD,
        false => UNPACKED,
    };
    let limit = most.saturating_sub(more);
    if unpacked <= limit {
        return None;
    }
    let mut out = format!(
        "{path} would be too large unpacked: {} bytes, and the limit is {}",
        number(unpacked),
        number(limit)
    );
    if more > 0 {
        out += &format!(
            " ({} less than usual, because this game's larger characters use the same memory)",
            number(most - limit)
        );
    }
    out += ". Use fewer triangles, or fewer or smaller textures";
    Some(out)
}

/// Refuses changes that leave a changed stadium without the memory it needs: a larger stadium,
/// or larger characters next to one.
pub fn check(st: &Store, new: &BTreeMap<u64, Arc<Vec<u8>>>) -> Result<()> {
    let path = |id: &u64| st.paths.get(id).map(String::as_str).unwrap_or_default();
    let character = |id: &u64| {
        path(id)
            .strip_prefix("char/")
            .and_then(|p| p.split('/').next())
    };
    let modified = st.modified_ids()?;
    let ids = || {
        modified
            .iter()
            .chain(new.keys().filter(|i| !modified.contains(i)))
    };
    if !new
        .keys()
        .any(|i| is_stadium(path(i)) || character(i).is_some())
    {
        return Ok(());
    }
    let size = |id: u64| -> Result<usize> {
        Ok(match new.get(&id) {
            Some(d) => d.len(),
            None => st.bytes(id)?.len(),
        })
    };
    // what each character takes more than it did
    let mut grown: BTreeMap<&str, i64> = BTreeMap::new();
    for id in ids() {
        let (Some(name), Some(e)) = (character(id), st.by_id(*id)) else {
            continue;
        };
        let was = match st.original(e)? {
            Some(d) => d.len(),
            None => st.bytes(*id)?.len(),
        };
        *grown.entry(name).or_default() += size(*id)? as i64 - was as i64;
    }
    let mut grown: Vec<usize> = grown.values().map(|&g| g.max(0) as usize).collect();
    grown.sort_unstable_by(|a, b| b.cmp(a));
    let more = grown.iter().take(TEAMS).sum();
    for id in ids().filter(|i| is_stadium(path(i))) {
        let Some(e) = st.by_id(*id) else { continue };
        let data = match new.get(id) {
            Some(d) => d.clone(),
            None => st.bytes(*id)?,
        };
        // a stadium that was fine stays fine when only the characters change
        let small = match new.contains_key(id) {
            true => packed(e, &data).len(),
            false => 0,
        };
        if let Some(why) = too_large(path(id), small, data.len(), more) {
            return edit_error(why);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stadiums_are_told_apart() {
        assert!(is_stadium("stadium/mario_stadium.dat"));
        assert!(!is_stadium("stadium/previews.dat"));
        assert!(!is_stadium("stadium/props/mario_stadium.dat"));
        assert!(!is_stadium("prop/ball.dat"));
    }

    #[test]
    fn a_stadium_that_is_too_large_is_refused() {
        // Peach Garden, the largest original
        let garden = "stadium/peach_garden.dat";
        assert_eq!(too_large(garden, 971_804, 1_491_256, 0), None);
        let e = too_large(garden, 1_000_000, 1_491_256, 0).unwrap();
        assert!(
            e.contains("packed: 1,000,000 bytes") && e.contains("971,840"),
            "{e}"
        );
        let e = too_large(garden, 900_000, 2_600_000, 0).unwrap();
        assert!(
            e.contains("unpacked: 2,600,000 bytes") && e.contains("2,500,000"),
            "{e}"
        );
        assert_eq!(too_large(garden, 900_000, 2_100_000, 0), None);
        assert!(too_large("stadium/toy_field.dat", 900_000, 2_100_000, 0).is_some());
        let e = too_large(garden, 900_000, 2_100_000, 500_000).unwrap();
        assert!(e.contains("2,000,000 (500,000 less than usual"), "{e}");
    }
}
