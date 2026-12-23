//! Port of zzzzdat/text.py.
//!
//! The game's text string tables.
//!
//! menus.rel, game.rel and main.dol point at six ZZZZ.dat files of this shape:
//!
//! ```text
//!     u16 count, u16 version (0x131), u32 offset[count], then the strings
//! ```
//!
//! Each string is a run of big-endian u16 words ended by 0x4000. The decomp's
//! text engine (src/text/text_draw.c, DrawText) reads them like this:
//!
//! * a word with bit 14 set is a control word, `code = word & 0x3FFF`:
//!
//! ```text
//!       0     end of string              1     line break
//!       2     space (11 px, 9 small)     3     wide space (22 px, 18 small)
//!       5     colour back to the block's own
//!       6-E   colour 1..9 from the DOL's table (pink, gold, red, green, blue,
//!             dark red, teal, indigo, black)
//!       F-12  splice in the block's inserted value 1..4 as decimal digits
//!       19-1C, 23-26  splice in a bank-0 string chosen by the block
//!       2D-35 a controller icon (stick, A, B, X, Y, R, L, Z, note), 28 px
//!       37    switch to the large font (style 3)   38  back to the block's style
//!       39    fixed-grid font on                   3A  proportional font
//!       42-4A typewriter speed 10..90 frames per letter
//!       4B-72 challenge-mode sound cue (fn_80062890(code - 0x39))
//! ```
//!
//! * any other word is a glyph. With the grid font on (which nearly every
//!   string switches on first) the word indexes an 11-px grid of ASCII order,
//!   '!' is 0, digits start at 0x0F, 'A' at 0x20 and 'a' at 0x3E; `glyph` has
//!   the whole order ('_', '`' and '~' have no glyph in both fonts). With the proportional font on, a
//!   word below 0x8000 goes through the remap table (bank 0's string 7) and a
//!   word at 0x8000 and above is a cell number on the 22-px page directly:
//!   `row = cell // 46, col = cell % 46`.
//!
//! The Japanese release has other fonts and no switch between them. A word with bit 15 is a
//! cell of the 22-px page, as above, and any other word is a half-width letter in an order of
//! its own. [`Script`] says which of the two a game writes in, and the editor shows cells as
//! full-width characters and half-width letters as plain ones, so the two stay apart.
//!
//! `textrender.py` draws strings with the real font pages and metrics; this
//! module only decodes them to readable text.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::LazyLock;

use anyhow::{anyhow, Result};
use serde::Serialize;

use crate::edit::edit_error;

/// The second header word on the US disc; other builds differ (see `is_table`).
pub const VERSIONS: [u16; 2] = [0x131, 0x132];

pub const COLOURS: [&str; 10] = [
    "", "pink", "gold", "red", "green", "blue", "dark red", "teal", "indigo", "black",
];
pub const ICONS: [&str; 9] = ["stick", "A", "B", "X", "Y", "R", "L", "Z", "note"];

/// A token: ("t" text, "c" control word, "g" font cell, "?" unknown code)
/// and its text.
pub type Token = (&'static str, String);

/// How wide a string is drawn, and in how many lines.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Extent {
    pub width: i64,
    pub lines: usize,
}

/// One string of a table, as `strings()` reports it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TextString {
    pub n: usize,
    pub text: String,
    pub tokens: Vec<Token>,
    pub codes: usize,
}

/// The name of a control code (the word with bit 14 masked off).
fn control_label(code: u16) -> Option<String> {
    let s = match code {
        0x00 => "end".to_string(),
        0x01 => "\n".to_string(),
        0x02 => " ".to_string(),
        0x03 => "  ".to_string(),
        0x05 => "/colour".to_string(),
        0x06..=0x0E => COLOURS[(code - 5) as usize].to_string(),
        0x0F..=0x12 => format!("value {}", code - 0x0E),
        0x19..=0x1C => format!("string {}", code - 0x18),
        0x23..=0x26 => format!("string {}", code - 0x1E),
        0x2D..=0x35 => ICONS[(code - 0x2D) as usize].to_string(),
        0x37 => "large".to_string(),
        0x38 => "/large".to_string(),
        0x39 => "grid font".to_string(),
        0x3A => "prop font".to_string(),
        0x42..=0x4A => format!("speed {}", (code - 0x41) * 10),
        0x4B..=0x72 => format!("cue {:#x}", code - 0x39),
        _ => return None,
    };
    Some(s)
}

/// The name of a control word, falling back to its hex value.
fn control_text(word: u16) -> String {
    control_label(word & 0x3FFF).unwrap_or_else(|| format!("{word:04x}"))
}

/// The name of a control word (bit 14 set), or None for a glyph.
pub fn control_name(word: u16) -> Option<String> {
    if word & 0x4000 == 0 {
        return None;
    }
    Some(control_text(word))
}

/// The character a glyph code stands for, or None for control words and codes whose glyph
/// isn't an ASCII character. The order is the font pages': ASCII without the backslash up
/// to '^', a blank, the small letters, then the signs left over.
pub fn glyph(code: u16) -> Option<char> {
    Some(match code {
        0x00..=0x3A => char::from(0x21 + code as u8),
        0x3B => ']',
        0x3C => '^',
        0x3E..=0x57 => char::from(0x61 + (code - 0x3E) as u8),
        0x58 => '{',
        0x59 => '|',
        0x5A => '}',
        0x5C => '\\',
        _ => return None,
    })
}

/// What a release writes its text in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Script {
    Latin,
    Japanese,
}

/// The Japanese page's first cell with a full-width character of its own.
const FIRST_CELL: u16 = 0x2F;

/// The Japanese page's characters from [`FIRST_CELL`] on, in its order.
const CELLS: &str = "\
、。，．・？！゛ー／～…‘’（）「」『』＋−゜＃＆＊★○♪\
０１２３４５６７８９ＡＢＣＤＥＦＧＨＩＪＫＬＭＮＯＰＱＲＳＴＵＶＷＸＹＺａｂｃｄｅｆｇｈｉｊｋｌｍｎｏｐｑｒｓｔｕｖｗｘｙｚ\
ぁあぃいぅうぇえぉおかがきぎくぐけげこごさざしじすずせぜそぞただちぢっつづてでとどなにぬねのはばぱひびぴふぶぷへべぺほぼぽまみむめもゃやゅゆょよらりるれろゎわをん\
ァアィイゥウェエォオカガキギクグケゲコゴサザシジスズセゼソゾタダチヂッツヅテデトドナニヌネノハバパヒビピフブプヘベペホボポマミムメモャヤュユョヨラリルレロヮワヲンヴヵヶ\
安以域一右遠応下化何画回海外害各完危期犠球敬撃牽険後御向行合左三残使四子死試時自失守手終出初勝少上場審振\
進人数制牲席責接先川線前走足続打体対退代大地中点投逃内入敗発判備必封変法妨防本満面野容用要率了量領力塁";

/// The signs after the letters among the Japanese release's half-width ones.
const HALF_SIGNS: &str = "\\｡｢｣､･ｰﾞﾟ";

static CELL_CHARS: LazyLock<Vec<char>> = LazyLock::new(|| CELLS.chars().collect());

impl Script {
    /// The character a word is shown as, or None for one that needs a tag.
    fn show(self, word: u16) -> Option<char> {
        match (self, word) {
            (_, 0x4001) => Some('\n'),
            (_, 0x4002) => Some(' '),
            (Script::Latin, _) => glyph(word),
            (_, 0x4003) => Some('\u{3000}'),
            (_, 0x00..=0x39) => Some(char::from(0x21 + word as u8)),
            (_, 0x3A..=0x53) => Some(char::from(0x61 + (word - 0x3A) as u8)),
            (_, 0x54..=0x5C) => HALF_SIGNS.chars().nth(usize::from(word - 0x54)),
            (_, 0x8000..=0xBFFF) => {
                let n = (word & 0x7FFF).checked_sub(FIRST_CELL)?;
                CELL_CHARS.get(usize::from(n)).copied()
            }
            _ => None,
        }
    }

    /// The word for a character somebody typed, the inverse of `show`.
    fn word(self, ch: char) -> Option<u16> {
        // the quotes phones and word processors type, and the same signs under other codes
        let ch = match (self, ch) {
            (Script::Latin, '\u{2018}' | '\u{2019}') => '\'',
            (_, '\u{201C}' | '\u{201D}') => '"',
            (Script::Japanese, '〜') => '～',
            (Script::Japanese, '－') => '−',
            (Script::Japanese, '◯') => '○',
            (_, c) => c,
        };
        let cells = 0x8000 + FIRST_CELL..0x8000 + FIRST_CELL + CELL_CHARS.len() as u16;
        (0..=0x5C)
            .chain(0x4001..=0x4003)
            .chain(cells)
            .find(|&w| self.show(w) == Some(ch))
    }
}

/// `n` big-endian u32s at `pos` as a Vec, or None when they run past the data.
fn be_u32_vec(data: &[u8], pos: usize, n: usize) -> Option<Vec<u32>> {
    let bytes = data.get(pos..)?.get(..4 * n)?;
    Some(
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
    )
}

/// `n` bytes at `pos`, or None when they run past the data.
fn bytes_at(data: &[u8], pos: usize, n: usize) -> Option<&[u8]> {
    data.get(pos..)?.get(..n)
}

pub fn is_table(data: &[u8]) -> bool {
    if data.len() < 16 {
        return false;
    }
    // the second word is not a version: it differs per build and per table
    // (0x131/0x132 US, 0x10d/0x10e EU, 0x1c4 JP, 0x1d8 and 0x2ed.. demos), so
    // the table is recognised by its shape: an offset table that starts right
    // after itself, ascends, and whose strings each end in the end word
    let n = match bytes_at(data, 0, 2) {
        Some(b) => u16::from_be_bytes([b[0], b[1]]) as usize,
        None => return false,
    };
    if n == 0 || n > 4096 || 4 + n * 4 + 2 > data.len() {
        return false;
    }
    let Some(offs) = be_u32_vec(data, 4, n) else {
        return false;
    };
    let offs: Vec<usize> = offs.into_iter().map(|o| o as usize).collect();
    let len = data.len();
    if offs[0] != 4 + n * 4 {
        return false;
    }
    if !offs.windows(2).all(|w| w[0] < w[1] && w[1] <= len - 2) {
        return false;
    }
    offs.windows(2).all(|w| (w[1] - w[0]) % 2 == 0) && offs[n - 1] <= len - 2
}

/// Every string of the table as its list of u16 words (end word dropped).
pub fn codes_of(data: &[u8]) -> Result<Vec<Vec<u16>>> {
    let n = bytes_at(data, 0, 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]) as usize)
        .ok_or_else(|| anyhow!("text table is shorter than its header"))?;
    let offs =
        be_u32_vec(data, 4, n).ok_or_else(|| anyhow!("text table offsets run past the data"))?;
    let mut out = Vec::with_capacity(n);
    for (i, &o) in offs.iter().enumerate() {
        let o = o as usize;
        let end = offs.get(i + 1).map_or(data.len(), |&e| e as usize);
        if end < o {
            return Err(anyhow!("text string {i} ends before it starts"));
        }
        let words = bytes_at(data, o, (end - o) / 2 * 2)
            .ok_or_else(|| anyhow!("text string {i} runs past the data"))?;
        let mut codes: Vec<u16> = words
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        if let Some(p) = codes.iter().position(|&c| c == 0x4000) {
            codes.truncate(p);
        }
        out.push(codes);
    }
    Ok(out)
}

/// Bank 0 is the table the text engine reads its own data from: string 1
/// holds the digit glyphs, string 5 the first metrics cell and string 7 the
/// glyph remap table (all cell numbers, 0x8000 and above).
pub fn is_bank0(strings: &[Vec<u16>]) -> bool {
    if strings.len() < 8 {
        return false;
    }
    let (Some(s1), Some(s5), Some(s7)) = (strings.get(1), strings.get(5), strings.get(7)) else {
        return false;
    };
    matches!(s5.as_slice(), [c] if *c >= 0x8000)
        && s7.len() > 60
        && s7.iter().all(|&c| c >= 0x8000 || c == 0x4001)
        && s1.len() == 11
}

/// [`is_bank0`] for the Japanese release, which has the same things in other places: string 1
/// holds the digits, and strings 4 and 5 the cells before and after the narrow ones.
pub fn is_japanese_bank0(strings: &[Vec<u16>]) -> bool {
    matches!(strings, [_, digits, _, _, first, last, ..]
        if digits.len() == 11
            && digits[0] == 0x804C
            && first.as_slice() == [0x8000 | FIRST_CELL]
            && last.as_slice() == [0x808A])
}

/// Bank 0's glyph remap table: string 7 up to its first line-break word,
/// which is where initTextRendering stops copying.
pub fn remap_table(strings: &[Vec<u16>]) -> Result<&[u16]> {
    let s = strings
        .get(7)
        .ok_or_else(|| anyhow!("text tables have no string 7"))?;
    Ok(match s.iter().position(|&c| c == 0x4001) {
        Some(p) => &s[..p],
        None => s,
    })
}

fn flush(buf: &mut String, out: &mut Vec<Token>) {
    if !buf.is_empty() {
        out.push(("t", std::mem::take(buf)));
    }
}

/// (kind, text) pairs: "t" text, "c" a control word by name, "g" a glyph
/// given as a font cell (0x80xx), "?" a code nothing explains.
pub fn tokens(codes: &[u16], script: Script) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::new();
    let mut buf = String::new();
    for &c in codes {
        if let Some(ch) = script.show(c) {
            buf.push(ch);
        } else if c & 0x4000 != 0 {
            let name = control_text(c);
            // the words with bit 15 too, which `show` leaves out
            if name == "\n" || name == " " || name == "  " {
                buf.push_str(&name);
            } else {
                flush(&mut buf, &mut out);
                out.push(("c", name));
            }
        } else if c & 0x8000 != 0 {
            flush(&mut buf, &mut out);
            out.push(("g", format!("cell {:#x}", c & 0x7FFF)));
        } else {
            flush(&mut buf, &mut out);
            out.push(("?", format!("{c:04x}")));
        }
    }
    flush(&mut buf, &mut out);
    out
}

/// The readable text alone: glyphs, spaces and line breaks; control words
/// in angle brackets so nothing is silently lost.
pub fn plain(codes: &[u16], script: Script) -> String {
    let mut s = String::new();
    for (k, t) in tokens(codes, script) {
        if k == "t" {
            s.push_str(&t);
        } else {
            s.push('<');
            s.push_str(&t);
            s.push('>');
        }
    }
    s
}

pub fn strings(data: &[u8], script: Script) -> Result<Vec<TextString>> {
    Ok(codes_of(data)?
        .iter()
        .enumerate()
        .map(|(n, c)| TextString {
            n,
            text: plain(c, script),
            tokens: tokens(c, script),
            codes: c.len(),
        })
        .collect())
}

/// The tag of a control word or glyph that plain text can't show, without its brackets.
fn tag_of(word: u16) -> String {
    let name = match word {
        0x4003 => Some("wide space".to_string()),
        0x8000..=0xBFFF => Some(format!("cell {:#x}", word & 0x7FFF)),
        // bit 15 is not part of a control code, so a word with both keeps its number
        0x4005..=0x7FFF => control_label(word & 0x3FFF),
        _ => None,
    };
    name.unwrap_or_else(|| format!("{word:04x}"))
}

/// The word a tag stands for.
fn word_of(tag: &str) -> Option<u16> {
    if tag == "lt" {
        return Some(0x1B); // '<' starts a tag, so the glyph needs one
    }
    if let Some(cell) = tag.strip_prefix("cell 0x") {
        let cell = u16::from_str_radix(cell, 16).ok()?;
        return (cell < 0x4000).then_some(0x8000 | cell);
    }
    if tag.len() == 4 && tag.bytes().all(|b| b.is_ascii_hexdigit()) {
        return u16::from_str_radix(tag, 16).ok();
    }
    (0x4003..=0x4072).find(|&w| tag_of(w) == tag)
}

/// A string as text to edit: like `plain`, but every word can be told apart, so `encode`
/// gives the same words back.
pub fn editable(codes: &[u16], script: Script) -> String {
    let mut s = String::new();
    for &c in codes {
        match script.show(c).filter(|&ch| ch != '<') {
            Some(ch) => s.push(ch),
            None => {
                let tag = if c == 0x1B { "lt".into() } else { tag_of(c) };
                let _ = write!(s, "<{tag}>");
            }
        }
    }
    s
}

/// The words of an edited string, without the end word. The inverse of `editable`.
/// An error says what the game can't show, in words for the person who typed it.
pub fn encode(s: &str, script: Script) -> Result<Vec<u16>> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(ch) = rest.chars().next() {
        if ch == '<' {
            let Some(end) = rest.find('>') else {
                return edit_error(
                    "a < starts a tag that no > ends. Write <lt> for the sign itself",
                );
            };
            let tag = &rest[1..end];
            match word_of(tag) {
                // the game stops at an end word, so what follows would be lost
                Some(w) if w & 0x4000 != 0 && w & 0x3FFF == 0 => {
                    return edit_error(format!(
                        "<{tag}> ends the text, so it can't be put inside it"
                    ))
                }
                Some(w) => out.push(w),
                None => return edit_error(format!("the game has no tag <{tag}>")),
            }
            rest = &rest[end + 1..];
            continue;
        }
        rest = &rest[ch.len_utf8()..];
        match ch {
            '\r' => {}
            '\t' => return edit_error("the game's font has no tab"),
            c => match script.word(c) {
                Some(w) => out.push(w),
                None => return edit_error(format!("the game's font has no {c}")),
            },
        }
    }
    Ok(out)
}

/// The strings the text engine reads its own numbers from, which are not text.
pub fn engine_strings(strings: &[Vec<u16>]) -> &'static [usize] {
    if is_bank0(strings) {
        &[1, 2, 5, 6, 7]
    } else if is_japanese_bank0(strings) {
        &[1, 2, 4, 5]
    } else {
        &[]
    }
}

/// The table with some strings rewritten. The other strings keep their bytes.
pub fn with_strings(
    data: &[u8],
    changes: &BTreeMap<usize, String>,
    script: Script,
) -> Result<Vec<u8>> {
    if !is_table(data) {
        return edit_error("this file is not a text table");
    }
    let old = codes_of(data)?;
    let n = old.len();
    if let Some(i) = changes.keys().find(|&&i| i >= n) {
        return edit_error(format!("this file has no string {i}"));
    }
    let locked = engine_strings(&old);
    if let Some(i) = changes.keys().find(|i| locked.contains(i)) {
        return edit_error(format!(
            "string {i} is a table of the text engine, not text"
        ));
    }
    let offs = be_u32_vec(data, 4, n).ok_or_else(|| anyhow!("text table is cut short"))?;
    let mut head = data[..4].to_vec();
    let mut body: Vec<u8> = Vec::new();
    for (i, codes) in old.iter().enumerate() {
        head.extend(u32::try_from(4 + 4 * n + body.len())?.to_be_bytes());
        let start = offs[i] as usize;
        let end = offs.get(i + 1).map_or(data.len(), |&e| e as usize);
        match changes.get(&i) {
            Some(s) => {
                let new = encode(s, script).or_else(|e| edit_error(format!("string {i}: {e}")))?;
                for w in new.iter().chain(&[0x4000]) {
                    body.extend(w.to_be_bytes());
                }
                // what follows the old string's end word stays
                let after = start + 2 * (codes.len() + 1);
                body.extend(data.get(after..end).unwrap_or_default());
            }
            None => body.extend(&data[start..end]),
        }
    }
    head.extend(body);
    Ok(head)
}

/// Where the last string's end word ends.
fn end_of_text(data: &[u8]) -> Result<usize> {
    let codes = codes_of(data)?;
    let offs = be_u32_vec(data, 4, codes.len());
    match (codes.last(), offs.as_deref().and_then(<[u32]>::last)) {
        (Some(last), Some(&at)) => Ok(at as usize + 2 * (last.len() + 1)),
        _ => Err(anyhow!("the text table is empty")),
    }
}

/// `data` with zeros after its last string when its text is shorter than `original`'s, up to
/// where that ends. Zeros from an earlier time go away again.
pub fn filled_to(mut data: Vec<u8>, original: &[u8]) -> Result<Vec<u8>> {
    data.truncate(end_of_text(&data)?);
    data.resize(data.len().max(end_of_text(original)?), 0);
    Ok(data)
}

/// The table as numbered lines for a .txt export (line breaks shown as |).
pub fn as_text(data: &[u8], script: Script) -> Result<String> {
    let mut out = String::new();
    for (i, c) in codes_of(data)?.iter().enumerate() {
        let _ = writeln!(out, "{i}\t{}", plain(c, script).replace('\n', "|"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::Script::{Japanese, Latin};
    use super::*;

    fn enc(s: &str) -> Vec<u16> {
        let mut out: Vec<u16> = s
            .chars()
            .map(|ch| match ch {
                ' ' => 0x4002,
                '\n' => 0x4001,
                'a'..='z' => ch as u16 - 0x61 + 0x3E,
                _ => ch as u16 - 0x21,
            })
            .collect();
        out.push(0x4000);
        out
    }

    fn table(strings: &[Vec<u16>]) -> Vec<u8> {
        let n = strings.len();
        let mut offs = Vec::new();
        let mut o = 4 + 4 * n;
        for s in strings {
            offs.push(o as u32);
            o += 2 * s.len();
        }
        let mut data = Vec::new();
        data.extend((n as u16).to_be_bytes());
        data.extend(0x131u16.to_be_bytes());
        for x in offs {
            data.extend(x.to_be_bytes());
        }
        for s in strings {
            for w in s {
                data.extend(w.to_be_bytes());
            }
        }
        data
    }

    #[test]
    fn roundtrip_and_controls() {
        let mut mario = vec![0x4039, 0x4008];
        let e = enc("Mario");
        mario.extend_from_slice(&e[..e.len() - 1]);
        mario.extend([0x4005, 0x80BD, 0x402E, 0x4043, 0x404C, 0x4000]);
        let data = table(&[enc("Hit 5 home runs!"), mario, vec![0x4000]]);
        assert!(is_table(&data));
        let s = strings(&data, Latin).unwrap();
        assert_eq!(s[0].text, "Hit 5 home runs!");
        assert_eq!(
            s[1].text,
            "<grid font><red>Mario</colour><cell 0xbd><A><speed 20><cue 0x13>"
        );
        assert_eq!(s[1].tokens[0], ("c", "grid font".to_string()));
        assert_eq!(s[2].text, "");
        assert_eq!(
            as_text(&data, Latin).unwrap().lines().next().unwrap(),
            "0\tHit 5 home runs!"
        );
    }

    #[test]
    fn every_word_can_be_edited_and_comes_back() {
        let words: Vec<u16> = (0..=0xFFFF)
            .filter(|w| w & 0x4000 == 0 || w & 0x3FFF != 0)
            .collect();
        assert_eq!(encode(&editable(&words, Latin), Latin).unwrap(), words);
        assert_eq!(
            encode("<red>Hi</colour>\n<A>\u{2019}s <lt>3", Latin).unwrap(),
            [0x4008, 0x27, 0x46, 0x4005, 0x4001, 0x402E, 6, 0x50, 0x4002, 0x1B, 0x12]
        );
        for bad in [
            "a_b", "é", "\t", "<nope>", "<red", "<4000>", "<end>", "<c000>",
        ] {
            assert!(encode(bad, Latin).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn japanese_text_comes_back_too() {
        let words: Vec<u16> = (0..=0xFFFF)
            .filter(|w| w & 0x4000 == 0 || w & 0x3FFF != 0)
            .collect();
        let shown = editable(&words, Japanese);
        assert_eq!(encode(&shown, Japanese).unwrap(), words);
        // full-width characters are cells, plain ones the half-width letters
        assert_eq!(
            encode("Ａあア塁\u{3000}Aa･ <A>\n〜", Japanese).unwrap(),
            [
                0x8056, 0x808B, 0x80DC, 0x8195, 0x4003, 0x20, 0x3A, 0x59, 0x4002, 0x402E, 0x4001,
                0x8039
            ]
        );
        assert_eq!(plain(&[0x808B, 0x4008, 0x8195], Japanese), "あ<red>塁");
        for bad in ["龍", "é", "[", "<grid"] {
            assert!(encode(bad, Japanese).is_err(), "{bad:?}");
        }
        let mut chars: Vec<char> = CELLS.chars().collect();
        assert_eq!(chars.len(), 0x196 - 0x2F);
        chars.sort();
        chars.dedup();
        assert_eq!(chars.len(), 0x196 - 0x2F, "a character is there twice");
    }

    #[test]
    fn knows_the_japanese_engine_strings() {
        let bank: Vec<Vec<u16>> = vec![
            vec![0x4001],
            (0..11).map(|i| 0x804C + i).collect(),
            vec![0x0F],
            vec![0x8056],
            vec![0x802F],
            vec![0x808A],
        ];
        assert!(is_japanese_bank0(&bank) && !is_bank0(&bank));
        assert_eq!(engine_strings(&bank), [1, 2, 4, 5]);
        assert!(!is_japanese_bank0(&bank[..5]));
    }

    #[test]
    fn rewrites_only_the_strings_asked_for() {
        let mut data = table(&[enc("One"), enc("Two"), enc("Three")]);
        data.extend([0, 0]); // padding after the last string
        let same = BTreeMap::from([(0, "One".to_string()), (2, "Three".to_string())]);
        assert_eq!(with_strings(&data, &same, Latin).unwrap(), data);
        assert_eq!(with_strings(&data, &BTreeMap::new(), Latin).unwrap(), data);

        let new = with_strings(&data, &BTreeMap::from([(1, "Longer <A>".into())]), Latin).unwrap();
        assert!(is_table(&new));
        let texts: Vec<String> = strings(&new, Latin)
            .unwrap()
            .into_iter()
            .map(|s| s.text)
            .collect();
        assert_eq!(texts, ["One", "Longer <A>", "Three"]);
        assert_eq!(&new[..4], &data[..4]);
        let empty = with_strings(&new, &BTreeMap::from([(1, String::new())]), Latin).unwrap();
        assert_eq!(codes_of(&empty).unwrap()[1], Vec::<u16>::new());

        // shorter text is filled up, and the filling goes away again
        let set = |d: &[u8], s: &str| {
            let new = with_strings(d, &BTreeMap::from([(1, s.to_string())]), Latin).unwrap();
            filled_to(new, &data).unwrap()
        };
        let old = strings(&data, Latin).unwrap()[1].text.clone();
        let short = set(&data, "");
        assert!(is_table(&short));
        assert_eq!(short.len(), end_of_text(&data).unwrap());
        assert_eq!(strings(&short, Latin).unwrap()[2].text, "Three");
        assert_eq!(set(&short, "Longer <A>"), set(&data, "Longer <A>"));
        assert!(set(&short, "Longer <A>").len() > data.len());
        assert_eq!(set(&short, &old), data[..end_of_text(&data).unwrap()]);

        assert!(with_strings(&data, &BTreeMap::from([(3, "x".into())]), Latin).is_err());
        let err = with_strings(&data, &BTreeMap::from([(1, "é".into())]), Latin).unwrap_err();
        assert_eq!(err.to_string(), "string 1: the game's font has no é");
    }

    #[test]
    fn glyph_range() {
        assert_eq!(glyph(0x0F), Some('0'));
        assert_eq!(glyph(0x20), Some('A'));
        assert_eq!(glyph(0x3E), Some('a'));
        assert_eq!(glyph(0x57), Some('z'));
        assert_eq!(glyph(0x1E), Some('?'));
        assert_eq!(glyph(0x3B), Some(']'));
        assert_eq!(glyph(0x3D), None);
        assert_eq!(glyph(0x4002), None);
    }

    #[test]
    fn not_a_table() {
        let mut data = vec![0x00, 0x05, 0x01, 0x31];
        data.extend([0u8; 30]);
        assert!(!is_table(&data));
    }

    #[test]
    fn text_table_detection() {
        // two strings in a table that starts right after its offsets
        let recs: [&[u8]; 2] = [
            &[0x00, 0x2f, 0x00, 0x4f, 0x40, 0x00],
            &[0x00, 0x3e, 0x40, 0x00],
        ];
        let n = recs.len();
        let mut offs = Vec::new();
        let mut body = Vec::new();
        for r in recs {
            offs.push((4 + n * 4 + body.len()) as u32);
            body.extend_from_slice(r);
        }
        let mut data = Vec::new();
        data.extend((n as u16).to_be_bytes());
        data.extend(0x131u16.to_be_bytes());
        for o in offs {
            data.extend(o.to_be_bytes());
        }
        data.extend(body);
        assert!(is_table(&data));
        assert!(!is_table(&[0x00, 0x02, 0x01, 0x31, 0x00, 0x00, 0x00, 0x00]));
    }

    #[test]
    fn bank0() {
        let strings: Vec<Vec<u16>> = vec![
            vec![],
            (0..11).map(|i| 0x80C1 + i).collect(),
            vec![],
            vec![],
            vec![],
            vec![0x8033],
            vec![0x800F],
            (0..70)
                .map(|i| 0x8040 + i)
                .chain([0x4001, 0x8001])
                .collect(),
        ];
        assert!(is_bank0(&strings));
        let want: Vec<u16> = (0..70).map(|i| 0x8040 + i).collect();
        assert_eq!(remap_table(&strings).unwrap(), want.as_slice());
        assert!(!is_bank0(&strings[..7]));
        assert!(remap_table(&strings[..7]).is_err());
    }

    #[test]
    fn short_data_is_an_error() {
        assert!(codes_of(&[0]).is_err());
        assert!(codes_of(&[]).is_err());
    }
}
