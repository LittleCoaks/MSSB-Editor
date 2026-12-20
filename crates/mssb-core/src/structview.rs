//! Port of zzzzdat/structview.py.
//!
//! Guesses about a file nothing else recognises, for the Data tab.
//!
//! A table of fixed-size records repeats itself every `stride` bytes: the byte
//! at i often equals the byte at i + stride (zero padding, small counts, the
//! high bytes of similar values). `guess_stride` scores that agreement for a
//! range of strides against the chance level and returns the best few, so the
//! viewer can lay the bytes out in rows that line the fields up. `column_kinds`
//! then looks down each column of the chosen stride and says whether it reads
//! best as floats, shorts or bytes, which is the whole of what can be said
//! about a table without the code that reads it.

use std::collections::BTreeSet;

use serde::Serialize;

const SAMPLE: usize = 1 << 16;

/// Agreement between each byte and the one `stride` bytes on, over the first SAMPLE bytes.
fn agreement(data: &[u8], stride: usize) -> f64 {
    if stride >= data.len() {
        return 0.0;
    }
    let n = (data.len() - stride).min(SAMPLE);
    if n == 0 {
        return 0.0;
    }
    let same = data[..n]
        .iter()
        .zip(&data[stride..stride + n])
        .filter(|(x, y)| x == y)
        .count();
    same as f64 / n as f64
}

/// Python's `round(x, 3)`: correctly rounded from the exact binary value.
fn round3(x: f64) -> f64 {
    format!("{x:.3}").parse().unwrap_or(x)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stride {
    pub stride: usize,
    pub score: f64,
}

/// The strides the bytes repeat at, best first: the score is the agreement above
/// chance (0 = none, 1 = every byte repeats).
pub fn guess_stride(data: &[u8], limit: usize) -> Vec<Stride> {
    if data.len() < 32 {
        return Vec::new();
    }
    let base = agreement(data, 1); // runs of equal bytes inflate every stride alike
    let head = &data[..data.len().min(SAMPLE)];
    let zero = head.iter().filter(|&&b| b == 0).count() as f64 / head.len() as f64;
    let chance = (zero * zero).max(base * 0.5);

    let mut cands: BTreeSet<usize> = (2..=64).filter(|s| s % 2 == 0).collect();
    cands.extend((64..=1024).step_by(4));
    cands.extend([2, 3, 6]);

    let mut scored: Vec<Stride> = Vec::new();
    for s in cands {
        if s * 2 > data.len() {
            break;
        }
        let a = agreement(data, s);
        let score = round3(0f64.max((a - chance) / 1e-6f64.max(1.0 - chance)));
        scored.push(Stride { stride: s, score });
    }
    if scored.is_empty() {
        return Vec::new();
    }
    // a table's stride and its multiples score alike: prefer the shortest
    let top = scored
        .iter()
        .map(|d| d.score)
        .fold(f64::NEG_INFINITY, f64::max);
    let key = |d: &Stride| {
        if d.score < top - 0.05 {
            (true, -d.score)
        } else {
            (false, d.stride as f64)
        }
    };
    scored.sort_by(|a, b| {
        let (fa, va) = key(a);
        let (fb, vb) = key(b);
        fa.cmp(&fb)
            .then(va.partial_cmp(&vb).unwrap_or(std::cmp::Ordering::Equal))
    });

    let mut out: Vec<Stride> = Vec::new();
    for d in scored {
        // a multiple of a stride already listed repeats for the same reason
        if out
            .iter()
            .any(|o| d.stride % o.stride == 0 && d.score <= o.score + 0.02)
        {
            continue;
        }
        out.push(d);
        if out.len() >= limit {
            break;
        }
    }
    out
}

fn float_ok(v: f64) -> bool {
    v == 0.0 || (1e-6..=1e7).contains(&v.abs())
}

/// For every 4-byte column of the stride: "f32" when the column reads as
/// plausible floats in nearly every row, "s16" when as two shorts of small
/// magnitude, else "u8". Looks at the first `rows` rows.
pub fn column_kinds(data: &[u8], stride: usize, rows: usize) -> Vec<&'static str> {
    if stride < 4 || !stride.is_multiple_of(4) || data.len() < stride {
        return Vec::new();
    }
    let n = rows.min(data.len() / stride);
    let mut kinds = Vec::new();
    for c in (0..stride).step_by(4) {
        let (mut fl, mut sh, mut nz) = (0usize, 0usize, 0usize);
        for r in 0..n {
            let o = r * stride + c;
            let b = &data[o..o + 4];
            let v = f32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f64;
            if float_ok(v) && !v.is_nan() {
                fl += 1;
                nz += usize::from(v != 0.0);
            }
            let a = i16::from_be_bytes([b[0], b[1]]) as i32;
            let bb = i16::from_be_bytes([b[2], b[3]]) as i32;
            if a.abs() < 4096 && bb.abs() < 4096 {
                sh += 1;
            }
        }
        let kind = if n > 0 && fl as f64 >= n as f64 * 0.97 && nz as f64 >= n as f64 * 0.25 {
            "f32"
        } else if n > 0 && sh as f64 >= n as f64 * 0.9 {
            "s16"
        } else {
            "u8"
        };
        kinds.push(kind);
    }
    kinds
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Described {
    pub size: usize,
    pub strides: Vec<Stride>,
    pub stride: usize,
    pub columns: Vec<&'static str>,
}

pub fn describe(data: &[u8]) -> Described {
    let strides = guess_stride(data, 5);
    let mut best = match strides.first() {
        Some(s) if s.score >= 0.15 => s.stride,
        _ => 16,
    };
    if !best.is_multiple_of(4) {
        best = 16;
    }
    Described {
        size: data.len(),
        columns: column_kinds(data, best, 256),
        stride: best,
        strides,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stride_and_columns() {
        let data: Vec<u8> = (0..200)
            .flat_map(|i| {
                let mut v = Vec::new();
                v.extend_from_slice(&(1.5f32 * i as f32).to_be_bytes());
                v.extend_from_slice(&(-2.0f32).to_be_bytes());
                v.extend_from_slice(&(i as i16).to_be_bytes());
                v.extend_from_slice(&3i16.to_be_bytes());
                v.extend_from_slice(&7u32.to_be_bytes());
                v
            })
            .collect();
        let d = describe(&data);
        assert_eq!(d.stride, 16);
        assert_eq!(d.strides[0].stride, 16);
        // a u32 of 7 reads as two small shorts too
        assert_eq!(d.columns, vec!["f32", "f32", "s16", "s16"]);
    }

    #[test]
    fn tiny_file() {
        assert_eq!(
            describe(b"\x01\x02"),
            Described {
                size: 2,
                strides: Vec::new(),
                stride: 16,
                columns: Vec::new()
            }
        );
    }
}
