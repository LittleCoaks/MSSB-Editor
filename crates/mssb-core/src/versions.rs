//! Port of zzzzdat/versions.py: which build of the game the user pointed at.
//!
//! Mario Superstar Baseball shipped in three retail regions and at least two
//! kiosk demos, and they are all the same engine: the same ZZZZ.dat format, the
//! same descriptor tables in the DOL, the same 54 character slots. What differs
//! is where those tables sit, so everything that reads the executable has to be
//! told which build it is looking at, and every build needs its own index of
//! ZZZZ.dat.
//!
//! The disc's six-character game id names the retail versions. Both demos call
//! themselves `RELSAB` ("Sample Game Name"), so they are told apart by the
//! country code in bi2.bin, which is where the disc records its region:
//!
//! ```text
//! GYQE01      USA           Mario Superstar Baseball
//! GYQP01      Europe        Mario Superstar Baseball
//! GYQJ01      Japan         Super Mario Stadium: Miracle Baseball
//! RELSAB/1    demo (USA)    the US/EU kiosk demo
//! RELSAB/0    demo (Japan)  the Japanese kiosk demo
//! ```
//!
//! A mod's ISO can have a game ID of its own (`modtoml`). It is known by its files
//! ([`identify_mod`]), and the country code says which release it was made from.
//!
//! Anything else is refused: Mario Super Sluggers (RMBE01) is a different game
//! on different hardware, not another version of this one.

use std::fmt;

/// The index key and the disc id of the US build, the one the shipped index,
/// community names and notes were made from.
pub const US_KEY: &str = "GYQE01";

/// The game id both kiosk demos report.
pub const DEMO_ID: &str = "RELSAB";

/// Length of the disc header `identify` needs: boot.bin (0x440) plus the start of bi2.bin.
pub const HEADER_LEN: usize = 0x460;

/// One build of the game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    /// Index file stem, e.g. "GYQE01" or "RELSAB-US".
    pub key: String,
    /// The disc's six-character id.
    pub game_id: String,
    /// What to call it in the interface.
    pub name: String,
    /// "USA", "Europe" or "Japan".
    pub region: String,
    /// True for the kiosk demos.
    pub demo: bool,
}

impl Version {
    /// True for the build the shipped index, community names and notes were made from.
    pub fn us(&self) -> bool {
        self.key == US_KEY
    }
}

/// The three retail builds, in the order Python lists them.
pub fn retail() -> Vec<Version> {
    vec![
        retail_version("GYQE01", "Mario Superstar Baseball (USA)", "USA"),
        retail_version("GYQP01", "Mario Superstar Baseball (Europe)", "Europe"),
        retail_version(
            "GYQJ01",
            "Super Mario Stadium: Miracle Baseball (Japan)",
            "Japan",
        ),
    ]
}

fn retail_version(id: &str, name: &str, region: &str) -> Version {
    Version {
        key: id.to_string(),
        game_id: id.to_string(),
        name: name.to_string(),
        region: region.to_string(),
        demo: false,
    }
}

/// Looks up a retail build by its id (`GYQE01`, `GYQP01` or `GYQJ01`).
pub fn retail_by_id(id: &str) -> Option<Version> {
    retail().into_iter().find(|v| v.key == id)
}

/// The disc is readable but is not one of the builds this program knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownVersion {
    message: String,
}

impl UnknownVersion {
    /// The message to show the user.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for UnknownVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UnknownVersion {}

/// bi2.bin's country code (offset 0x18 of the 0x2000-byte block after boot.bin).
/// Codes the table does not know give `None`; the caller treats those as USA.
fn country_name(code: u32) -> Option<&'static str> {
    match code {
        0 => Some("Japan"),
        1 => Some("USA"),
        2 => Some("Europe"),
        _ => None,
    }
}

/// Decodes bytes as ASCII the way Python's `decode("ascii", "replace")` does:
/// every byte above 0x7F becomes U+FFFD.
fn ascii_replace(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| if b < 0x80 { b as char } else { '\u{FFFD}' })
        .collect()
}

/// The country code in a disc header, if it is long enough to have one.
fn country(header: &[u8]) -> Option<u32> {
    let at = 0x440 + 0x18;
    let b = header.get(at..at + 4)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// The build a mod with a game ID of its own was made from, given the header of a disc that
/// has the game's files. The version keeps the mod's ID.
pub fn identify_mod(header: &[u8]) -> Option<Version> {
    let region = country_name(country(header)?)?;
    let base = retail().into_iter().find(|v| v.region == region)?;
    let game_id = ascii_replace(&header[..6]);
    Some(Version {
        name: format!("{}, mod {game_id}", base.name),
        game_id,
        ..base
    })
}

/// Works out the build from the start of the disc: boot.bin followed by at
/// least 0x20 bytes of bi2.bin (so 0x460 bytes in all).
///
/// A header shorter than 6 bytes is refused. A kiosk demo whose header is too
/// short to hold the region code is taken as USA, as Python does.
pub fn identify(header: &[u8]) -> Result<Version, UnknownVersion> {
    if header.len() < 6 {
        return Err(UnknownVersion {
            message: "could not read the disc header".to_string(),
        });
    }
    let game_id = ascii_replace(&header[..6]);
    if let Some(v) = retail_by_id(&game_id) {
        return Ok(v);
    }
    if game_id == DEMO_ID {
        let region = country_name(country(header).unwrap_or(1)).unwrap_or("USA");
        let key = match region {
            "Japan" => "RELSAB-JP",
            "Europe" => "RELSAB-EU",
            _ => "RELSAB-US",
        };
        return Ok(Version {
            key: key.to_string(),
            game_id: DEMO_ID.to_string(),
            name: format!("Mario Superstar Baseball kiosk demo ({region})"),
            region: region.to_string(),
            demo: true,
        });
    }
    let title = if header.len() >= 0x60 {
        let raw = &header[0x20..0x60];
        let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        ascii_replace(&raw[..end])
    } else {
        String::new()
    };
    let what = if title.is_empty() {
        game_id.clone()
    } else {
        format!("{game_id} ({title})")
    };
    let mut known: Vec<String> = retail().into_iter().map(|v| v.key).collect();
    known.sort();
    Err(UnknownVersion {
        message: format!(
            "{what} is not Mario Superstar Baseball; this program knows {} and the RELSAB kiosk demos",
            known.join(", ")
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A disc header with the given id, country code and title, as the tests build them.
    fn header(game_id: &[u8], country: u32, title: &[u8]) -> Vec<u8> {
        let mut h = vec![0u8; HEADER_LEN];
        h[0..game_id.len()].copy_from_slice(game_id);
        h[0x20..0x20 + title.len()].copy_from_slice(title);
        h[0x440 + 0x18..0x440 + 0x1C].copy_from_slice(&country.to_be_bytes());
        h
    }

    #[test]
    fn identify_names_each_build() {
        let cases: [(&[u8], u32, &str, bool); 5] = [
            (b"GYQE01", 1, "GYQE01", false),
            (b"GYQP01", 2, "GYQP01", false),
            (b"GYQJ01", 0, "GYQJ01", false),
            (b"RELSAB", 1, "RELSAB-US", true),
            (b"RELSAB", 0, "RELSAB-JP", true),
        ];
        for (game_id, country, key, demo) in cases {
            let v = identify(&header(game_id, country, b"TEST")).unwrap();
            assert_eq!(v.key, key);
            assert_eq!(v.demo, demo);
            assert_eq!(v.game_id.as_bytes(), game_id);
        }
    }

    #[test]
    fn identify_refuses_another_game() {
        let err = identify(&header(b"RMBE01", 1, b"Mario Super Sluggers")).unwrap_err();
        assert!(err.message().contains("Mario Super Sluggers"));
    }

    #[test]
    fn a_mod_is_the_release_it_was_made_from() {
        for (code, key) in [(1, "GYQE01"), (2, "GYQP01"), (0, "GYQJ01")] {
            let h = header(b"GYQX77", code, b"My mod");
            assert!(identify(&h).is_err());
            let v = identify_mod(&h).unwrap();
            assert_eq!((v.key.as_str(), v.game_id.as_str()), (key, "GYQX77"));
            assert!(!v.demo && v.name.ends_with("mod GYQX77"));
        }
        assert_eq!(identify_mod(&header(b"GYQX77", 9, b"")), None);
        assert_eq!(identify_mod(b"GYQX77"), None);
    }

    #[test]
    fn identify_refuses_a_short_header() {
        let err = identify(b"GYQ").unwrap_err();
        assert_eq!(err.message(), "could not read the disc header");
    }

    #[test]
    fn only_the_us_build_is_the_documented_one() {
        assert!(retail_by_id("GYQE01").unwrap().us());
        assert!(!retail_by_id("GYQJ01").unwrap().us());
    }

    #[test]
    fn retail_list_order_matches_python() {
        let keys: Vec<String> = retail().into_iter().map(|v| v.key).collect();
        assert_eq!(keys, ["GYQE01", "GYQP01", "GYQJ01"]);
    }
}
