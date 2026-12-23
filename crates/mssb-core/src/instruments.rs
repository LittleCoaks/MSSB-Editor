//! What the instruments of the sequenced songs sound like.
//!
//! The game has no names for them. These were judged from each one's harmonics, how it starts and
//! dies away, and the notes that the game's songs give it, so they are guesses. Pages say so and
//! let the user listen.

use crate::render::Bank;
use crate::song::{EventKind, Song};

/// An instrument: a program number of the songs' sound group, or a drum kit's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Instrument {
    pub number: u8,
    pub drums: bool,
}

/// (number, what it sounds like, a key in the middle of what the game plays with it)
const TONES: [(u8, &str, u8); 27] = [
    (0, "soft lead, like a flute", 79),
    (1, "organ", 64),
    (2, "vibraphone", 74),
    (3, "strings and brass together", 60),
    (4, "plucked, like a guitar", 58),
    (5, "bass", 36),
    (7, "soft and held, like a horn", 62),
    (8, "held, like a reed", 60),
    (9, "flourish that ends in a crash", 60),
    (10, "flourish that ends in a crash", 60),
    (11, "bright and low, like a guitar", 50),
    (13, "organ", 75),
    (16, "organ", 55),
    (17, "bass", 38),
    (18, "organ", 77),
    (19, "cymbal", 76),
    (20, "short mallets, like a marimba", 67),
    (21, "brass that slides up", 58),
    (22, "lead with vibrato", 78),
    (24, "bell", 81),
    (25, "bright lead, like a trumpet", 74),
    (30, "distorted guitar", 48),
    (43, "bright lead, like a trumpet", 75),
    (44, "held, like a reed", 67),
    (45, "short brass that falls", 62),
    (47, "low drum, like timpani", 45),
    (61, "brass section", 57),
];

/// What an instrument sounds like, as far as that was judged.
pub fn sound(i: Instrument) -> &'static str {
    if i.drums {
        return "drum kit";
    }
    let found = TONES.iter().find(|t| t.0 == i.number);
    found.map_or("instrument", |t| t.1)
}

/// The keys that let one hear an instrument. A drum kit's are the drums that it has.
pub fn sample_keys(bank: &Bank, i: Instrument) -> Vec<u8> {
    if i.drums {
        return drum_keys(bank, i.number);
    }
    let key = TONES.iter().find(|t| t.0 == i.number).map_or(60, |t| t.2);
    vec![key, key + 4, key + 7]
}

/// The keys that a drum kit has a sound for.
pub fn drum_keys(bank: &Bank, kit: u8) -> Vec<u8> {
    let plays = |&k: &u8| bank.commands(kit, k, true).is_ok_and(|c| !c.is_empty());
    (0..128).filter(plays).collect()
}

/// A drum's name. The kits have General MIDI's drums on the keys that General MIDI gives them.
pub fn drum(key: u8) -> String {
    let name = match key {
        35 | 36 => "bass drum",
        38 | 40 => "snare",
        39 => "clap",
        42 => "closed hi-hat",
        46 => "open hi-hat",
        41 | 43 | 45 | 47 | 48 | 50 => "tom",
        49 | 57 => "crash",
        51 | 53 | 59 => "ride",
        54 => "tambourine",
        58 => "vibraslap",
        80 | 81 => "triangle",
        84 => "chimes",
        _ => "drum",
    };
    format!("{name} ({key})")
}

/// What a part's name says of its instrument.
pub fn by_name(name: &str) -> Option<Instrument> {
    const WORDS: [(&[&str], u8); 9] = [
        (&["bass"], 17),
        (&["guitar", "piano", "keys"], 4),
        (&["string"], 3),
        (&["flute", "whistle"], 0),
        (&["organ"], 13),
        (&["bell"], 24),
        (&["trumpet"], 25),
        (&["brass", "horn"], 61),
        (&["marimba", "xylo"], 20),
    ];
    let name = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
    if has(&["drum", "perc"]) {
        return Some(Instrument {
            number: 3,
            drums: true,
        });
    }
    let found = WORDS.iter().find(|w| has(w.0));
    found.map(|w| Instrument {
        number: w.1,
        drums: false,
    })
}

/// The game's instrument for a General MIDI program, as a first suggestion.
pub fn like_general_midi(program: u8) -> u8 {
    match program {
        0..=7 | 24..=28 => 4,
        8..=10 | 14 | 112 => 24,
        11 => 2,
        12 | 13 | 108 | 115 => 20,
        16..=23 => 13,
        29..=31 => 30,
        32..=39 => 17,
        47 | 116..=118 => 47,
        40..=46 | 48..=55 => 7,
        56 | 57 | 59 | 80..=87 => 25,
        58 | 60 | 88..=95 => 7,
        61..=63 => 61,
        64..=71 => 44,
        72..=79 => 0,
        119 => 19,
        _ => 13,
    }
}

/// The first instrument that a song's channel has.
pub fn of_channel(song: &Song, channel: u8) -> Option<Instrument> {
    let first = |e: &&crate::song::Event| e.channel == channel && e.kind == EventKind::Program;
    song.events.iter().find(first).map(|e| Instrument {
        number: e.a,
        drums: channel == 9,
    })
}

/// A channel's name in an exported file. The import knows the part by its number again.
pub fn part_name(song: &Song, channel: u8) -> String {
    let n = channel + 1;
    match of_channel(song, channel) {
        Some(i) => format!("Part {n} - {} ({})", sound(i), i.number),
        None => format!("Part {n}"),
    }
}

/// The number that `part_name` put into a track's or file's name.
pub fn part_number(name: &str) -> Option<u8> {
    let lower = name.to_ascii_lowercase();
    let at = lower.find("part ")? + 5;
    let digits: String = lower[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok().filter(|n| (1..=16).contains(n))
}
