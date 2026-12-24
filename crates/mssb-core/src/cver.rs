//! Reading the decomp's C source as one release of the game.
//!
//! mssb-dtk builds every release from the same files. Where they differ, the source has
//! `#if VERSION >= VERSION_US` or a macro that picks a value, `US_JP(5, 3)`. [`active`]
//! blanks out what the release being built doesn't use, so that what is left is plain C with
//! everything still at its place in the file.

use crate::ctable::blank;

/// A retail release: its ID, its number in include/BuildSettings.h, and what to call it.
pub struct Build {
    pub key: &'static str,
    pub version: i64,
    pub word: &'static str,
}

/// The releases mssb-dtk builds, oldest first.
pub const BUILDS: [Build; 3] = [
    Build {
        key: "GYQJ01",
        version: 2,
        word: "Japanese",
    },
    Build {
        key: "GYQE01",
        version: 3,
        word: "American",
    },
    Build {
        key: "GYQP01",
        version: 4,
        word: "European",
    },
];

/// The release with this ID.
pub fn build(key: &str) -> Option<&'static Build> {
    BUILDS.iter().find(|b| b.key == key)
}

/// Holds a value for 60 Hz and one for 50 Hz. The European release has both, the others
/// have the first.
const RATES: &str = "BOTH_RATES";

/// Which argument a macro picks for a version.
fn picks(name: &str, version: i64) -> Option<usize> {
    match name {
        // the demos have values of their own, which no release uses
        "US_JP" | "LANG_US_JP" | "US_JP_DEMO" | "US_JP_DEMOS" => Some(usize::from(version < 3)),
        "DEMO_VALUE" => Some(1),
        // sounds are written with the number the releases have
        "SOUND_ID" | "SOUND_GROUP_ID" | "VOICE_ID_BASE" => Some(0),
        RATES => Some(0),
        "EU_VALUE" => Some(usize::from(version < 4)),
        "EU_US_JP" => Some((4 - version).clamp(0, 2) as usize),
        _ => None,
    }
}

fn number(t: &str, version: i64) -> Option<i64> {
    match t.trim() {
        "VERSION" => Some(version),
        "VERSION_US_DEMO" => Some(0),
        "VERSION_JP_DEMO" => Some(1),
        "VERSION_JP" => Some(2),
        "VERSION_US" => Some(3),
        "VERSION_EU" => Some(4),
        t => t.parse().ok(),
    }
}

/// Whether an `#if` condition holds. None when it asks about more than the version.
fn holds(cond: &str, version: i64) -> Option<bool> {
    if let Some((a, b)) = cond.split_once("||") {
        return Some(holds(a, version)? | holds(b, version)?);
    }
    if let Some((a, b)) = cond.split_once("&&") {
        return Some(holds(a, version)? & holds(b, version)?);
    }
    if !cond.contains("VERSION") {
        return None;
    }
    for op in [">=", "<=", "==", "!=", ">", "<"] {
        if let Some((a, b)) = cond.split_once(op) {
            let (a, b) = (number(a, version)?, number(b, version)?);
            return Some(match op {
                ">=" => a >= b,
                "<=" => a <= b,
                "==" => a == b,
                "!=" => a != b,
                ">" => a > b,
                _ => a < b,
            });
        }
    }
    None
}

/// One open `#if`.
struct Level {
    /// It depends on the version alone, so its lines go too.
    ours: bool,
    outer: bool,
    taken: bool,
    on: bool,
}

fn wipe(b: &mut [u8]) {
    for c in b {
        if !matches!(*c, b'\n' | b'\r') {
            *c = b' ';
        }
    }
}

/// `src` as `version` sees it: the same length, with the rest as spaces.
pub fn active(src: &str, version: i64) -> String {
    // each macro of `picks` has one of these in its name
    let words = ["VERSION", "US_JP", "_VALUE", "SOUND_", "VOICE_ID", RATES];
    if !words.iter().any(|w| src.contains(w)) {
        return src.to_string();
    }
    let mut out = src.as_bytes().to_vec();
    let mut code = blank(src);
    let mut open: Vec<Level> = Vec::new();
    let mut at = 0;
    while at < code.len() {
        let end = (at..code.len())
            .find(|&k| code[k] == b'\n')
            .unwrap_or(code.len());
        let line = String::from_utf8_lossy(&code[at..end]).into_owned();
        let on = open.last().is_none_or(|l| l.on);
        let mut keep = on;
        if let Some(d) = line.trim().strip_prefix('#') {
            let d = d.trim_start();
            let word = d.split(|c: char| !c.is_ascii_alphabetic()).next();
            let word = word.unwrap_or_default();
            let cond = &d[word.len()..];
            match (word, open.last_mut()) {
                ("if" | "ifdef" | "ifndef", _) => {
                    let v = (word == "if").then(|| holds(cond, version)).flatten();
                    keep = on && v.is_none();
                    open.push(Level {
                        ours: v.is_some(),
                        outer: on,
                        taken: v.unwrap_or(true),
                        on: on && v.unwrap_or(true),
                    });
                }
                ("elif" | "else", Some(l)) => {
                    keep = l.outer && !l.ours;
                    if l.ours {
                        let v = word == "else" || holds(cond, version).unwrap_or(true);
                        l.on = l.outer && !l.taken && v;
                        l.taken |= v;
                    }
                }
                ("endif", Some(l)) => {
                    keep = l.outer && !l.ours;
                    open.pop();
                }
                _ => {}
            }
        }
        if !keep {
            wipe(&mut out[at..end]);
            wipe(&mut code[at..end]);
        }
        at = end + 1;
    }
    pick(&mut out, &mut code, version);
    // whole characters were blanked, so it is still UTF-8
    String::from_utf8(out).unwrap_or_else(|_| src.to_string())
}

/// Leaves only the argument the version uses of each `US_JP(..)` and the like.
fn pick(out: &mut [u8], code: &mut [u8], version: i64) {
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut i = 0;
    while i < code.len() {
        if !word(code[i]) {
            i += 1;
            continue;
        }
        let end = (i..code.len())
            .find(|&k| !word(code[k]))
            .unwrap_or(code.len());
        let name = std::str::from_utf8(&code[i..end]).unwrap_or_default();
        let defines = code[..i].trim_ascii_end().ends_with(b"#define");
        let n = picks(name, version).filter(|_| !defines && code.get(end) == Some(&b'('));
        let args = n.and_then(|n| Some((n, arguments(code, end)?)));
        let Some((n, (args, close))) = args else {
            i = end;
            continue;
        };
        let Some(&(from, mut to)) = args.get(n) else {
            i = end;
            continue;
        };
        if name == RATES && version >= 4 {
            to = close;
        }
        for r in [i..from, to..close + 1] {
            wipe(&mut out[r.clone()]);
            wipe(&mut code[r]);
        }
        // the one that is left can hold another
        i = from;
    }
}

pub(crate) type Args = Vec<(usize, usize)>;

/// The arguments between the bracket at `open` and the one that closes it.
pub(crate) fn arguments(code: &[u8], open: usize) -> Option<(Args, usize)> {
    let (mut depth, mut from, mut args) = (0, open + 1, Vec::new());
    for (k, c) in code.iter().enumerate().skip(open) {
        match c {
            b'(' | b'{' | b'[' => depth += 1,
            b')' | b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    args.push((from, k));
                    return Some((args, k));
                }
            }
            b',' if depth == 1 => {
                args.push((from, k));
                from = k + 1;
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What each release sees, without the spaces.
    fn seen(src: &str) -> [String; 3] {
        [2, 3, 4].map(|v| {
            let a = active(src, v);
            assert_eq!(a.len(), src.len());
            a.split_whitespace().collect::<Vec<_>>().join(" ")
        })
    }

    #[test]
    fn follows_the_version_conditions() {
        let src = "a\n#if VERSION >= VERSION_EU // 50 Hz\nb\n#elif VERSION >= VERSION_US\nc\n\
                   #else\nd é\n#endif\ne\n";
        assert_eq!(seen(src), ["a d é e", "a c e", "a b e"]);
        let nested = "#if VERSION <= VERSION_JP\n#if VERSION == VERSION_JP\na\n#endif\n#else\n\
                      #if VERSION < VERSION_EU\nb\n#endif\n#endif\n";
        assert_eq!(seen(nested), ["a", "b", ""]);
    }

    #[test]
    fn leaves_other_conditions_alone() {
        let src = "#ifdef X\na\n#if VERSION >= VERSION_US\nb\n#endif\n#else\nc\n#endif\n";
        assert_eq!(
            seen(src),
            [
                "#ifdef X a #else c #endif",
                "#ifdef X a b #else c #endif",
                "#ifdef X a b #else c #endif"
            ]
        );
        let off = "#if VERSION >= VERSION_EU\n#ifdef X\na\n#else\nb\n#endif\n#endif\nc\n";
        assert_eq!(seen(off)[0], "c");
    }

    #[test]
    fn picks_the_macro_argument() {
        let src = "int a[2] = { US_JP(5, 3), EU_US_JP(7, 8, f(9, 1)) };\n";
        assert_eq!(
            seen(src),
            [
                "int a[2] = { 3 , f(9, 1) };",
                "int a[2] = { 5 , 8 };",
                "int a[2] = { 5 , 7 };"
            ]
        );
        assert_eq!(
            seen("x = EU_VALUE(1, US_JP(\"a, (\", 2)); // US_JP(1, 2)")[1],
            "x = \"a, (\" ; // US_JP(1, 2)"
        );
        assert_eq!(seen("MY_US_JP(1, 2) US_JP")[0], "MY_US_JP(1, 2) US_JP");
        let demos = "DEMO_VALUE(1, 2) LANG_US_JP(3, 4) US_JP_DEMO(5, 6, 7) SOUND_ID(8)";
        assert_eq!(seen(demos), ["2 4 6 8", "2 3 5 8", "2 3 5 8"]);
        assert_eq!(
            seen("{ BOTH_RATES(60, 50) }"),
            ["{ 60 }", "{ 60 }", "{ 60, 50 }"]
        );
        let define = "#define SOUND_ID(id) (id)";
        assert_eq!(seen(define)[0], define);
    }
}
