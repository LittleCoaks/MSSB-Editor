//! `mod.toml`, an optional file in a decomp folder's root: the disc header's game ID and
//! title for the ISO built from it.
//!
//! ```toml
//! game_id = "GYQE77"
//! title = "My mod"
//! ```
//!
//! Those lines are for the American release. Another release that the folder builds has a
//! table of its own, named after its original ID, because an ISO needs an ID that no other
//! game has:
//!
//! ```toml
//! [GYQJ01]
//! game_id = "GYQJ77"
//! ```
//!
//! `build_date` changes the date stamp in main.dol the same way, with or without a `game_id`:
//! `now`, or a date in the original's form, `Ver.05/07/23-11:48:04`.
//!
//! Without the file, or without a `game_id` for the release being built, the ISO keeps the
//! original header. Keys this version doesn't know are left alone, so the file can hold more
//! later.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::versions::{self, DEMO_ID, US_KEY};

pub const FILE: &str = "mod.toml";

/// Where the disc header keeps the title, and how much room it has.
const TITLE_AT: usize = 0x20;
const TITLE_LEN: usize = 0x40;

/// What a mod writes into the disc header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub game_id: String,
    pub title: Option<String>,
}

impl Header {
    /// Writes it into boot.bin.
    pub fn apply(&self, boot: &mut [u8]) {
        boot[..6].copy_from_slice(self.game_id.as_bytes());
        if let Some(t) = &self.title {
            let room = &mut boot[TITLE_AT..TITLE_AT + TITLE_LEN];
            room.fill(0);
            room[..t.len()].copy_from_slice(t.as_bytes());
        }
    }
}

/// The header `mod.toml` in `root` asks for, or None when it doesn't ask for one.
/// `base` is the ID of the release being built.
pub fn read(root: &Path, base: &str) -> Result<Option<Header>> {
    with_file(root, |text| parse(text, base))
}

/// The date stamp `mod.toml` asks for, as mssb-dtk's `configure.py --build-date` takes it.
pub fn build_date(root: &Path, base: &str) -> Result<Option<String>> {
    with_file(root, |text| parse_date(text, base))
}

fn with_file<T>(root: &Path, f: impl Fn(&str) -> Result<Option<T>>) -> Result<Option<T>> {
    let path = root.join(FILE);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("can't read {}", path.display())),
    };
    f(&text).with_context(|| format!("{} can't be used", path.display()))
}

/// The lines for one release.
fn lines_for(text: &str, base: &str) -> Result<toml::Table> {
    // Notepad can put a byte-order mark at the start
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let doc: toml::Table = text.parse()?;
    match doc.get(base) {
        Some(toml::Value::Table(t)) => Ok(t.clone()),
        Some(_) => bail!("{base} has to be a table: [{base}]"),
        None if base == US_KEY => Ok(doc),
        None => Ok(toml::Table::new()),
    }
}

fn string_in(own: &toml::Table, key: &str) -> Result<Option<String>> {
    match own.get(key) {
        None => Ok(None),
        Some(toml::Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => bail!("{key} has to be text in quotes"),
    }
}

fn parse_date(text: &str, base: &str) -> Result<Option<String>> {
    const FORM: &str = "Ver.00/00/00-00:00:00";
    let Some(date) = string_in(&lines_for(text, base)?, "build_date")? else {
        return Ok(None);
    };
    let same = |(a, b): (u8, u8)| {
        if b == b'0' {
            a.is_ascii_digit()
        } else {
            a == b
        }
    };
    let fits = date.len() == FORM.len() && date.bytes().zip(FORM.bytes()).all(same);
    if date != "now" && !fits {
        bail!("build_date {date:?} has to be \"now\" or look like \"Ver.05/07/23-11:48:04\"");
    }
    Ok(Some(date))
}

fn parse(text: &str, base: &str) -> Result<Option<Header>> {
    let own = lines_for(text, base)?;
    let string = |key: &str| string_in(&own, key);
    let Some(game_id) = string("game_id")? else {
        return Ok(None);
    };
    if game_id.len() != 6
        || !game_id
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        bail!("game_id {game_id:?} has to be six characters, each A to Z or 0 to 9");
    }
    let taken = versions::retail_by_id(&game_id).is_some() || game_id == DEMO_ID;
    if taken && game_id != base {
        bail!("game_id {game_id} is the ID of another release of the game");
    }
    let title = string("title")?;
    if let Some(t) = &title {
        // the last byte stays zero, to end it
        let fits = !t.trim().is_empty() && t.len() < TITLE_LEN;
        if !fits || !t.bytes().all(|b| (b' '..=b'~').contains(&b)) {
            bail!(
                "title {t:?} has to be 1 to {} plain characters (no accents or Japanese)",
                TITLE_LEN - 1
            );
        }
    }
    Ok(Some(Header { game_id, title }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(text: &str) -> Result<Option<Header>> {
        parse(text, "GYQE01")
    }

    #[test]
    fn no_id_means_no_change() {
        for t in ["", "# nothing\n", "title = \"Mine\"\n", "[other]\nx = 1\n"] {
            assert_eq!(get(t).unwrap(), None, "{t:?}");
        }
        let gone = std::env::temp_dir().join("mssb-no-such-folder");
        assert_eq!(read(&gone, "GYQE01").unwrap(), None);
    }

    #[test]
    fn reads_the_id_and_title() {
        let h = get("\u{FEFF}game_id = \"GYQE77\"\r\ntitle = \"My mod\"\r\nnew = [1]\r\n");
        let h = h.unwrap().unwrap();
        assert_eq!(h.game_id, "GYQE77");
        assert_eq!(h.title.as_deref(), Some("My mod"));
        assert_eq!(get("game_id = \"GYQE77\"").unwrap().unwrap().title, None);
        assert!(get("game_id = \"GYQE01\"").unwrap().is_some());
    }

    #[test]
    fn reads_the_build_date() {
        let get = |t: &str| parse_date(t, "GYQE01");
        assert_eq!(get("game_id = \"GYQE77\"").unwrap(), None);
        for d in ["now", "Ver.05/07/23-11:48:04"] {
            let text = format!("build_date = \"{d}\"\n[GYQJ01]\ngame_id = \"GYQJ77\"\n");
            assert_eq!(get(&text).unwrap().as_deref(), Some(d));
            assert_eq!(parse_date(&text, "GYQJ01").unwrap(), None);
        }
        for d in [
            "\"\"",
            "\"today\"",
            "\"Ver.5/7/23-11:48:04\"",
            "\"Ver.05/07/23 11:48:04\"",
            "1",
        ] {
            assert!(get(&format!("build_date = {d}")).is_err(), "{d}");
        }
    }

    #[test]
    fn each_release_has_its_own_id() {
        let text = "game_id = \"GYQE77\"\ntitle = \"Mine\"\n[GYQJ01]\ngame_id = \"GYQJ77\"\n";
        let jp = parse(text, "GYQJ01").unwrap().unwrap();
        assert_eq!((jp.game_id.as_str(), jp.title), ("GYQJ77", None));
        assert_eq!(get(text).unwrap().unwrap().game_id, "GYQE77");
        // the American release's lines are not the Japanese one's
        assert_eq!(parse("game_id = \"GYQE77\"", "GYQJ01").unwrap(), None);
        let own = "[GYQE01]\ngame_id = \"GYQE78\"";
        assert_eq!(get(own).unwrap().unwrap().game_id, "GYQE78");
        assert!(parse("GYQJ01 = 1", "GYQJ01").is_err());
        assert!(parse("[GYQJ01]\ngame_id = \"GYQE01\"", "GYQJ01").is_err());
    }

    #[test]
    fn refuses_what_a_header_cannot_hold() {
        for bad in [
            "game_id = GYQE77",
            "game_id = 5",
            "game_id = \"\"",
            "game_id = \"GYQE7\"",
            "game_id = \"GYQE777\"",
            "game_id = \"gyqe77\"",
            "game_id = \"GYQ-77\"",
            "game_id = \"GYQÉ7\"",
            "game_id = \"GYQP01\"",
            "game_id = \"RELSAB\"",
            "game_id = \"GYQE77\"\ntitle = \"\"",
            "game_id = \"GYQE77\"\ntitle = 1",
            "game_id = \"GYQE77\"\ntitle = \"スター\"",
            "game_id = \"GYQE77\"\ntitle = \"a\\nb\"",
        ] {
            assert!(get(bad).is_err(), "{bad}");
        }
        let long = |n| format!("game_id = \"GYQE77\"\ntitle = \"{}\"", "x".repeat(n));
        assert!(get(&long(63)).is_ok());
        assert!(get(&long(64)).is_err());
    }

    #[test]
    fn changes_only_the_id_and_title() {
        let old: Vec<u8> = (0..0x440).map(|i| i as u8 | 1).collect();
        let mut boot = old.clone();
        let mut h = Header {
            game_id: "GYQE77".into(),
            title: None,
        };
        h.apply(&mut boot);
        assert_eq!((&boot[..6], &boot[6..]), (&b"GYQE77"[..], &old[6..]));
        h.title = Some("Mine".into());
        h.apply(&mut boot);
        assert_eq!(&boot[0x20..0x26], b"Mine\0\0");
        assert!(boot[0x24..0x60].iter().all(|&b| b == 0));
        assert_eq!(
            (&boot[6..0x20], &boot[0x60..]),
            (&old[6..0x20], &old[0x60..])
        );
    }
}
