//! Strings in the game's `char` arrays: Shift-JIS, ended by a zero and filled up with zeros.

use anyhow::{bail, Result};

/// The bytes before the first zero.
fn head(cell: &[u8]) -> &[u8] {
    let n = cell.iter().position(|&b| b == 0).unwrap_or(cell.len());
    &cell[..n]
}

/// The text of a cell, as well as it can be shown.
pub fn show(cell: &[u8]) -> String {
    let (t, _) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(head(cell));
    t.into_owned()
}

/// Whether writing the shown text back gives the same bytes. It doesn't when there is
/// something after the first zero, or a character a text box can't hold.
pub fn plain(cell: &[u8]) -> bool {
    let t = show(cell);
    !t.chars().any(char::is_control)
        && encode(&t).is_ok_and(|b| b == head(cell))
        && cell[head(cell).len()..].iter().all(|&b| b == 0)
}

/// The most bytes a cell takes. One is kept for the ending zero, unless the original text
/// does without it.
pub fn room(original: &[u8]) -> usize {
    match original.contains(&0) {
        true => original.len() - 1,
        false => original.len(),
    }
}

fn encode(text: &str) -> Result<Vec<u8>> {
    if let Some(c) = text.chars().find(|c| c.is_control()) {
        bail!("the text can't have the control character {:#x}", c as u32);
    }
    let mut out = Vec::new();
    for c in text.chars() {
        let s = c.to_string();
        let (b, _, bad) = encoding_rs::SHIFT_JIS.encode(&s);
        // some characters, like the yen sign, are stored as another one
        let (back, _) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(&b);
        if bad || back != s {
            bail!("the game's text can't have the character {c}");
        }
        out.extend_from_slice(&b);
    }
    Ok(out)
}

/// `text` as the bytes of a cell like `original`.
pub fn cell(text: &str, original: &[u8]) -> Result<Vec<u8>> {
    let mut b = encode(text)?;
    let room = room(original);
    if b.len() > room {
        bail!(
            "\"{text}\" is {} bytes long, and there is room for {room}",
            b.len()
        );
    }
    b.resize(original.len(), 0);
    Ok(b)
}

/// The bytes one or more C string literals stand for (`"a" "b"`), or None when `src` is
/// anything else.
pub fn from_c(src: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut c = src.trim().chars().peekable();
    c.peek()?;
    while let Some(q) = c.next() {
        if q.is_whitespace() {
            continue;
        }
        if q != '"' {
            return None;
        }
        loop {
            match c.next()? {
                '"' => break,
                '\\' => {
                    let e = c.next()?;
                    out.push(match e {
                        'n' => b'\n',
                        't' => b'\t',
                        'r' => b'\r',
                        'a' => 7,
                        'b' => 8,
                        'f' => 12,
                        'v' => 11,
                        '\\' | '"' | '\'' | '?' => e as u8,
                        '0'..='7' => {
                            let mut v = e.to_digit(8)?;
                            for _ in 0..2 {
                                let Some(d) = c.peek().and_then(|d| d.to_digit(8)) else {
                                    break;
                                };
                                v = v * 8 + d;
                                c.next();
                            }
                            u8::try_from(v).ok()?
                        }
                        'x' => {
                            let mut v = c.next()?.to_digit(16)?;
                            while let Some(d) = c.peek().and_then(|d| d.to_digit(16)) {
                                v = v.checked_mul(16)?.checked_add(d)?;
                                c.next();
                            }
                            u8::try_from(v).ok()?
                        }
                        _ => return None,
                    });
                }
                ch => out.extend(encode(&ch.to_string()).ok()?),
            }
        }
    }
    Some(out)
}

/// A C string literal for a cell, without the zeros C fills in by itself. Bytes outside
/// ASCII are written as numbers, which no compiler setting can read another way.
pub fn to_c(cell: &[u8]) -> String {
    let n = cell.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    let mut out = String::from("\"");
    let mut last = 0;
    for &b in &cell[..n] {
        match b {
            b'"' | b'\\' => {
                out.push('\\');
                out.push(b as char);
            }
            // `??(` and the like mean something else in C
            b'?' if last == b'?' => out.push_str("\\?"),
            b' '..=b'~' => out.push(b as char),
            _ => out.push_str(&format!("\\{b:03o}")),
        }
        last = b;
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_fills_its_cell() {
        assert_eq!(show(b"ON\0\0"), "ON");
        assert_eq!(cell("OFF", b"ON\0\0").unwrap(), b"OFF\0");
        assert!(cell("LONG", b"ON\0\0").is_err());
        // this one has no zero to begin with
        assert_eq!(cell("LONG", b"FULL").unwrap(), b"LONG");
        assert_eq!(cell("", b"FULL").unwrap(), b"\0\0\0\0");
        assert!(cell("a\nb", &[0; 8]).is_err());
        assert!(cell("\u{1F600}", &[0; 8]).is_err());
        assert!(cell("\u{A5}", &[0; 8]).is_err());
    }

    #[test]
    fn japanese_text_takes_two_bytes_a_character() {
        let b = cell("スター", &[0; 7]).unwrap();
        assert_eq!(b, b"\x83\x58\x83\x5E\x81\x5B\0");
        assert_eq!(show(&b), "スター");
        assert!(plain(&b));
        assert!(cell("スター", &[0; 6]).is_err());
        assert_eq!(from_c("\"スター\"").unwrap(), b[..6]);
        assert_eq!(from_c(&to_c(&b)).unwrap(), b[..6]);
    }

    #[test]
    fn cells_that_hold_more_than_a_text_are_not_plain() {
        assert!(plain(b"  ?  \0"));
        assert!(plain(b"\0\0"));
        assert!(!plain(b"A\0B\0"));
        assert!(!plain(b"A\nB\0"));
        assert!(!plain(b"\x83\0"));
    }

    #[test]
    fn c_literals_go_both_ways() {
        assert_eq!(from_c(r#""a\"b\\" "\x41\1012""#).unwrap(), b"a\"b\\AA2");
        assert_eq!(from_c("\"\"").unwrap(), b"");
        for bad in ["NAME", "\"a\" NAME", "", "\"\\q\"", "\"\\x100\""] {
            assert_eq!(from_c(bad), None, "{bad}");
        }
        for b in [&b"what??("[..], b"a\"\\b", b"\x83\x3412", b"A\0B"] {
            assert_eq!(from_c(&to_c(b)).unwrap(), b);
        }
        assert_eq!(to_c(b"ON\0\0"), "\"ON\"");
    }
}
