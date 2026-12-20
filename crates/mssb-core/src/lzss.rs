//! The game's bit-stream LZSS: decompression, and a compressor for the packer.
//!
//! The stream is a sequence of big-endian 32-bit words. Fields are read from
//! the low end of a bit buffer:
//!
//! * 1 bit flag: 1 = literal, 0 = back-reference
//! * 8 bits literal (flag 1)
//! * `lookback_bits` distance (flag 0): copy from `out[len - 1 - distance]`
//! * `repeat_bits` length (flag 0): copy `length + 2` bytes
//!
//! When a field does not fit in the bits left in the buffer, the leftover
//! bits become the HIGH part of the value and the low part comes from the next
//! word, so this is not a plain LSB-first stream.

use anyhow::{bail, Result};

/// Bit counts the packer uses (the vanilla RELs use the same).
pub const LOOKBACK_BITS: u32 = 11;
pub const REPEAT_BITS: u32 = 4;

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u64,
    nbits: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        BitReader {
            data,
            pos: 0,
            buf: 0,
            nbits: 0,
        }
    }

    /// Python `BitReader.exhausted`: no input word left and no buffered bits.
    fn exhausted(&self) -> bool {
        self.pos + 4 > self.data.len() && self.buf == 0
    }

    fn read(&mut self, count: u32) -> Result<u64> {
        if count <= self.nbits {
            let v = self.buf & ((1u64 << count) - 1);
            self.buf >>= count;
            self.nbits -= count;
            return Ok(v);
        }
        if self.pos + 4 > self.data.len() {
            bail!("compressed stream ended early");
        }
        let word = u32::from_be_bytes(self.data[self.pos..self.pos + 4].try_into().unwrap()) as u64;
        self.pos += 4;
        let need = count - self.nbits;
        let v = (self.buf << need) | (word & ((1u64 << need) - 1));
        self.buf = word >> need;
        self.nbits = 32 - need;
        Ok(v)
    }
}

/// Decompress `data` to exactly `out_size` bytes. With both bit counts 0 the
/// data is stored and is returned truncated to `out_size`.
pub fn decompress(
    data: &[u8],
    lookback_bits: u32,
    repeat_bits: u32,
    out_size: usize,
) -> Result<Vec<u8>> {
    if lookback_bits == 0 && repeat_bits == 0 {
        if data.len() < out_size {
            bail!("stored data is {} bytes, expected {}", data.len(), out_size);
        }
        return Ok(data[..out_size].to_vec());
    }
    if lookback_bits > 24 || repeat_bits > 24 {
        bail!("implausible LZSS bit counts ({lookback_bits}, {repeat_bits})");
    }
    let mut out: Vec<u8> = Vec::with_capacity(out_size);
    let mut rd = BitReader::new(data);
    while out.len() < out_size {
        if rd.read(1)? == 1 {
            out.push(rd.read(8)? as u8);
        } else {
            let dist = rd.read(lookback_bits)? as usize;
            let len = rd.read(repeat_bits)? as usize + 2;
            if dist >= out.len() {
                bail!(
                    "bad back-reference: distance {} at output {}",
                    dist,
                    out.len()
                );
            }
            let start = out.len() - 1 - dist;
            for src in start..start + len {
                let b = out[src];
                out.push(b);
            }
        }
    }
    out.truncate(out_size);
    Ok(out)
}

/// Encoder mirroring `BitReader`: a field that doesn't fit in the current
/// word puts its HIGH bits at the top of this word and its low bits at the
/// bottom of the next.
pub struct BitWriter {
    pub out: Vec<u8>,
    buf: u64,
    nbits: u32,
}

impl Default for BitWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl BitWriter {
    pub fn new() -> Self {
        BitWriter {
            out: Vec::new(),
            buf: 0,
            nbits: 0,
        }
    }
    pub fn write(&mut self, value: u64, count: u32) {
        let space = 32 - self.nbits;
        if count <= space {
            self.buf |= value << self.nbits;
            self.nbits += count;
            if self.nbits == 32 {
                self.flush();
            }
        } else {
            let low = count - space;
            self.buf |= (value >> low) << self.nbits;
            self.nbits = 32;
            self.flush();
            self.buf = value & ((1 << low) - 1);
            self.nbits = low;
        }
    }
    fn flush(&mut self) {
        self.out.extend_from_slice(&(self.buf as u32).to_be_bytes());
        self.buf = 0;
        self.nbits = 0;
    }
    pub fn finish(mut self) -> Vec<u8> {
        if self.nbits > 0 {
            self.flush();
        }
        self.out
    }
    /// Python `BitWriter.finish(align)`: flush, then pad with zero bytes to a
    /// multiple of `align` (no padding when `align` is 0).
    pub fn finish_aligned(mut self, align: usize) -> Vec<u8> {
        if self.nbits > 0 {
            self.flush();
        }
        if align > 0 {
            while !self.out.len().is_multiple_of(align) {
                self.out.push(0);
            }
        }
        self.out
    }
}

/// Compress `data` so `decompress(.., LOOKBACK_BITS, REPEAT_BITS, data.len())`
/// returns it.
pub fn compress(data: &[u8]) -> Vec<u8> {
    compress_with(data, LOOKBACK_BITS, REPEAT_BITS)
}

/// Compress `data` with the given field widths, so
/// `decompress(.., lookback_bits, repeat_bits, data.len())` returns it.
/// Greedy matching over a hash chain.
pub fn compress_with(data: &[u8], lookback_bits: u32, repeat_bits: u32) -> Vec<u8> {
    let window = 1usize << lookback_bits; // distance field 0..window-1 => back 1..window
    let max_len = (1usize << repeat_bits) + 1; // length field + 2
    const HASH: usize = 1 << 16;
    let hash = |i: usize| ((data[i] as usize) << 8 | data[i + 1] as usize) & (HASH - 1);
    let mut head = vec![usize::MAX; HASH];
    let mut prev = vec![usize::MAX; data.len()];
    let insert = |i: usize, head: &mut Vec<usize>, prev: &mut Vec<usize>| {
        if i + 1 < data.len() {
            let h = hash(i);
            prev[i] = head[h];
            head[h] = i;
        }
    };
    let mut w = BitWriter::new();
    let mut i = 0;
    while i < data.len() {
        let mut best_len = 0;
        let mut best_pos = 0;
        if i + 1 < data.len() {
            let limit = max_len.min(data.len() - i);
            let mut cand = head[hash(i)];
            while cand != usize::MAX && i - cand <= window {
                let mut l = 0;
                while l < limit && data[cand + l] == data[i + l] {
                    l += 1;
                }
                if l > best_len {
                    best_len = l;
                    best_pos = cand;
                    if l == limit {
                        break;
                    }
                }
                cand = prev[cand];
            }
        }
        if best_len >= 2 {
            w.write(0, 1);
            w.write((i - best_pos - 1) as u64, lookback_bits);
            w.write((best_len - 2) as u64, repeat_bits);
            for k in i..i + best_len {
                insert(k, &mut head, &mut prev);
            }
            i += best_len;
        } else {
            w.write(1, 1);
            w.write(data[i] as u64, 8);
            insert(i, &mut head, &mut prev);
            i += 1;
        }
    }
    w.finish()
}

/// Port of Python `decompress_ex`: decompress and also return how many input
/// bytes were consumed.
///
/// With `out_size` None the stream is read until the input is exhausted (or,
/// when `tolerant`, until it becomes invalid), and the output stops at
/// `max_out` bytes. A copy that starts below that limit can run past it, as in
/// Python. With `out_size` given, the output is cut to that size. When
/// `tolerant` is set, a bad back-reference or a read past the end ends the
/// stream and the output so far is returned; otherwise it is an error.
///
/// Bit counts above 32 are an error here (Python reads them as big integers;
/// only a corrupt descriptor asks for them).
pub fn decompress_ex(
    data: &[u8],
    lookback_bits: u32,
    repeat_bits: u32,
    out_size: Option<usize>,
    max_out: usize,
    tolerant: bool,
) -> Result<(Vec<u8>, usize)> {
    if lookback_bits == 0 && repeat_bits == 0 {
        let o = match out_size {
            None => data.to_vec(),
            Some(n) => data[..n.min(data.len())].to_vec(),
        };
        let used = o.len();
        return Ok((o, used));
    }
    if lookback_bits > 32 || repeat_bits > 32 {
        // Python reads wider fields as big integers; this port reads 32-bit
        // fields at most. Only corrupt descriptors ask for more.
        bail!("implausible LZSS bit counts ({lookback_bits}, {repeat_bits})");
    }
    let limit = out_size.unwrap_or(max_out);
    let mut out: Vec<u8> = Vec::new();
    let mut rd = BitReader::new(data);
    let res = decode_stream(
        &mut rd,
        &mut out,
        lookback_bits,
        repeat_bits,
        limit,
        out_size.is_none(),
    );
    if let Err(e) = res {
        if !tolerant {
            return Err(e);
        }
    }
    if let Some(n) = out_size {
        out.truncate(n);
    }
    Ok((out, rd.pos))
}

/// The loop of `decompress_ex`. Stops at `limit` output bytes, or when the
/// input is used up (`unbounded`, the out_size None case).
fn decode_stream(
    rd: &mut BitReader,
    out: &mut Vec<u8>,
    lookback_bits: u32,
    repeat_bits: u32,
    limit: usize,
    unbounded: bool,
) -> Result<()> {
    while out.len() < limit {
        if unbounded && rd.exhausted() {
            break;
        }
        if rd.read(1)? == 1 {
            out.push(rd.read(8)? as u8);
        } else {
            let dist = rd.read(lookback_bits)?;
            let length = rd
                .read(repeat_bits)?
                .checked_add(2)
                .ok_or_else(|| anyhow::anyhow!("copy length overflows"))?;
            let n = out.len() as u64;
            if dist >= n {
                bail!("bad back-reference: distance {dist} at output {n}");
            }
            let src = (n - 1 - dist) as usize;
            let length = length as usize;
            if dist + 1 >= length as u64 {
                out.extend_from_within(src..src + length);
            } else {
                // overlapping run: byte-wise copy from the bytes just written
                for k in 0..length {
                    let b = out[src + k];
                    out.push(b);
                }
            }
        }
    }
    Ok(())
}

/// Port of Python `compress` (the packer's encoder): greedy longest match
/// with one step of lazy matching, a hash chain of at most 256 candidates,
/// and the output padded to `align` bytes (0 for no padding). Decodes with
/// `decompress_ex`. This is the exact Python output; `compress_with` is a
/// different greedy encoder that decodes to the same bytes.
pub fn compress_lazy(data: &[u8], lookback_bits: u32, repeat_bits: u32, align: usize) -> Vec<u8> {
    let mut bw = BitWriter::new();
    let n = data.len();
    if n == 0 {
        return bw.finish_aligned(align);
    }
    let max_dist = 1i64.checked_shl(lookback_bits).unwrap_or(i64::MAX);
    let max_len = 1i64
        .checked_shl(repeat_bits)
        .unwrap_or(i64::MAX)
        .saturating_sub(1)
        .saturating_add(2);
    let mut m = Matcher {
        data,
        head: vec![-1; 1 << 16],
        prev: vec![-1; n],
    };
    let mut pos = 0usize;
    while pos < n {
        let (mut best_len, best_dist) = m.find(pos, max_dist, max_len);
        if best_len >= 2 && pos + 1 < n {
            // lazy matching: a literal now may enable a longer match next byte
            let (nl, _) = m.find(pos + 1, max_dist, max_len);
            if nl > best_len {
                best_len = 0;
            }
        }
        if best_len >= 2 {
            bw.write(0, 1);
            bw.write((best_dist - 1) as u64, lookback_bits);
            bw.write((best_len - 2) as u64, repeat_bits);
            for i in 0..best_len as usize {
                m.insert(pos + i);
            }
            pos += best_len as usize;
        } else {
            bw.write(1, 1);
            bw.write(data[pos] as u64, 8);
            m.insert(pos);
            pos += 1;
        }
    }
    bw.finish_aligned(align)
}

/// The hash chain behind `compress_lazy`. `head` holds the last position of
/// each 2-byte key, `prev` the position before it with the same key (-1 for
/// none).
struct Matcher<'a> {
    data: &'a [u8],
    head: Vec<i64>,
    prev: Vec<i64>,
}

impl Matcher<'_> {
    fn key(&self, p: usize) -> usize {
        ((self.data[p] as usize) << 8) | self.data[p + 1] as usize
    }

    fn insert(&mut self, p: usize) {
        if p + 1 < self.data.len() {
            let h = self.key(p);
            self.prev[p] = self.head[h];
            self.head[h] = p as i64;
        }
    }

    /// (length, distance) of the longest match at `pos`, length below 2 when
    /// there is none.
    fn find(&self, pos: usize, max_dist: i64, max_len: i64) -> (i64, i64) {
        let data = self.data;
        let n = data.len();
        let limit = max_len.min((n - pos) as i64);
        let mut best_len = 0i64;
        let mut best_dist = 0i64;
        if limit >= 2 && pos + 1 < n {
            let win = (pos as i64 - max_dist).max(0);
            let mut p = self.head[self.key(pos)];
            let mut depth = 0;
            while p >= win && depth < 256 {
                let pu = p as usize;
                let mut l = 2i64;
                while l < limit && data[pu + l as usize] == data[pos + l as usize] {
                    l += 1;
                }
                if l > best_len {
                    best_len = l;
                    best_dist = (pos - pu) as i64;
                    if l == limit {
                        break;
                    }
                }
                p = self.prev[pu];
                depth += 1;
            }
        }
        (best_len, best_dist)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn literals_and_backrefs() {
        // "abcabcabcX": 3 literals, then copy 6 bytes from distance 2 (out[-3]),
        // then literal X. Lookback 11 bits, repeat 4 bits.
        let mut w = BitWriter::new();
        for &c in b"abc" {
            w.write(1, 1);
            w.write(c as u64, 8);
        }
        w.write(0, 1);
        w.write(2, 11); // out[len-1-2] = 'a'
        w.write(4, 4); // length 6
        w.write(1, 1);
        w.write(b'X' as u64, 8);
        let data = w.finish();
        let out = decompress(&data, 11, 4, 10).unwrap();
        assert_eq!(out, b"abcabcabcX");
    }

    #[test]
    fn overlapping_run() {
        let mut w = BitWriter::new();
        w.write(1, 1);
        w.write(7, 8);
        w.write(0, 1);
        w.write(0, 11); // distance 0: repeat last byte
        w.write(13, 4); // 15 bytes
        let out = decompress(&w.finish(), 11, 4, 16).unwrap();
        assert_eq!(out, vec![7u8; 16]);
    }

    #[test]
    fn field_straddles_word() {
        // 31 bits of literal-ish data first so the next field straddles words.
        let mut w = BitWriter::new();
        let mut expect = Vec::new();
        for i in 0..40u8 {
            w.write(1, 1);
            w.write(i as u64 * 5, 8);
            expect.push(i.wrapping_mul(5));
        }
        let out = decompress(&w.finish(), 11, 4, 40).unwrap();
        assert_eq!(out, expect);
    }

    #[test]
    fn errors() {
        let mut w = BitWriter::new();
        w.write(0, 1);
        w.write(0, 11);
        w.write(0, 4);
        assert!(decompress(&w.finish(), 11, 4, 4).is_err()); // lookback before start
        assert!(decompress(&[0, 0, 0, 1], 11, 4, 100).is_err()); // too short
    }

    #[test]
    fn compress_roundtrip() {
        let mut cases: Vec<Vec<u8>> =
            vec![vec![], vec![9], vec![0; 5000], b"abcabcabcabcX".to_vec()];
        // Pseudo-random bytes with repeats at many distances.
        let mut x: u32 = 1;
        let mut v = Vec::new();
        for i in 0..100_000usize {
            x = x.wrapping_mul(1103515245).wrapping_add(12345);
            if i > 3000 && x.is_multiple_of(7) {
                let d = (x >> 8) as usize % 3000 + 1;
                v.push(v[v.len() - d]);
            } else {
                v.push((x >> 16) as u8 & 0x1f);
            }
        }
        cases.push(v);
        for c in cases {
            let z = compress(&c);
            assert_eq!(
                decompress(&z, LOOKBACK_BITS, REPEAT_BITS, c.len()).unwrap(),
                c
            );
        }
    }

    #[test]
    fn stored() {
        assert_eq!(decompress(&[1, 2, 3, 4], 0, 0, 3).unwrap(), vec![1, 2, 3]);
        assert!(decompress(&[1], 0, 0, 3).is_err());
    }

    #[test]
    fn other_widths_round_trip() {
        let data: Vec<u8> = (0..20000u32)
            .map(|i| ((i * 7) % 251) as u8 ^ ((i / 300) as u8))
            .collect();
        for (lb, rb) in [(11, 4), (14, 5), (8, 3)] {
            let z = compress_with(&data, lb, rb);
            assert_eq!(
                decompress(&z, lb, rb, data.len()).unwrap(),
                data,
                "lookback {lb}, repeat {rb}"
            );
        }
    }
}

#[cfg(test)]
mod port_tests {
    use super::*;

    /// Deterministic pseudo-random bytes (LCG), with some repeats at distance.
    fn noise(n: usize, seed: u32) -> Vec<u8> {
        let mut x = seed;
        let mut v: Vec<u8> = Vec::with_capacity(n);
        for i in 0..n {
            x = x.wrapping_mul(1103515245).wrapping_add(12345);
            if i > 40 && (x >> 8).is_multiple_of(5) {
                let d = (x >> 12) as usize % 40 + 1;
                v.push(v[v.len() - d]);
            } else {
                v.push((x >> 16) as u8);
            }
        }
        v
    }

    #[test]
    fn bitwriter_reader_symmetry() {
        let mut x: u32 = 1;
        let mut fields = Vec::new();
        for _ in 0..500 {
            x = x.wrapping_mul(1103515245).wrapping_add(12345);
            let bits = (x >> 4) % 16 + 1;
            let val = ((x >> 8) as u64) & ((1 << bits) - 1);
            fields.push((bits, val));
        }
        let mut bw = BitWriter::new();
        for &(bits, val) in &fields {
            bw.write(val, bits);
        }
        let data = bw.finish_aligned(4);
        let mut rd = BitReader::new(&data);
        for &(bits, val) in &fields {
            assert_eq!(rd.read(bits).unwrap(), val);
        }
    }

    #[test]
    fn roundtrip_compress_lazy() {
        let text = b"stadium0.gpc Group01 Group02 the quick brown fox ".repeat(80);
        let kinds: Vec<Vec<u8>> = vec![
            vec![0; 5000],
            noise(3000, 7),
            text[..3777].to_vec(),
            noise(6000, 9)[..].iter().map(|b| b & 0x0f).collect(),
        ];
        for (lb, rb) in [(11u32, 4u32), (14, 5)] {
            for raw in &kinds {
                let comp = compress_lazy(raw, lb, rb, 32);
                assert_eq!(decompress(&comp, lb, rb, raw.len()).unwrap(), *raw);
                let (out, used) = decompress_ex(&comp, lb, rb, None, 1 << 28, false).unwrap();
                assert_eq!(&out[..raw.len()], &raw[..]);
                assert!(used <= comp.len());
            }
        }
    }

    #[test]
    fn compress_lazy_compresses_repetition() {
        let raw = b"abcdefgh".repeat(500);
        let comp = compress_lazy(&raw, 11, 4, 32);
        assert!(comp.len() < raw.len() / 4);
        assert_eq!(comp.len() % 32, 0);
    }

    #[test]
    fn compress_lazy_empty_and_tiny() {
        assert!(compress_lazy(b"", 11, 4, 32).is_empty());
        for n in 1..5u8 {
            let raw: Vec<u8> = (0..n).collect();
            let comp = compress_lazy(&raw, 11, 4, 32);
            assert_eq!(decompress(&comp, 11, 4, n as usize).unwrap(), raw);
        }
    }

    #[test]
    fn decompress_ex_stored() {
        let raw = noise(100, 3);
        assert_eq!(
            decompress_ex(&raw, 0, 0, Some(50), 1 << 28, false).unwrap(),
            (raw[..50].to_vec(), 50)
        );
        assert_eq!(
            decompress_ex(&raw, 0, 0, None, 1 << 28, false).unwrap(),
            (raw.clone(), 100)
        );
        // Short stored data: Python slices, so the output is short without an error.
        assert_eq!(
            decompress_ex(&raw[..10], 0, 0, Some(50), 1 << 28, false)
                .unwrap()
                .0
                .len(),
            10
        );
    }

    #[test]
    fn decompress_ex_consumed_and_limits() {
        let raw = noise(20000, 11);
        let comp = compress_lazy(&raw, 11, 4, 32);
        // Sized read: exactly the bytes asked for, consumed up to the end of the stream.
        let (out, used) = decompress_ex(&comp, 11, 4, Some(raw.len()), 1 << 28, false).unwrap();
        assert_eq!(out, raw);
        // The reader stops at the last word it needed; alignment padding follows.
        assert!(used <= comp.len() && used + 32 > comp.len());
        // Unsized read stops at max_out; a copy may run past it.
        let (out, _) = decompress_ex(&comp, 11, 4, None, 1000, false).unwrap();
        assert!(out.len() >= 1000 && out.len() < 1000 + 18);
        assert_eq!(&out[..], &raw[..out.len()]);
        // Sized read of a larger size than the stream gives: error unless tolerant.
        assert!(decompress_ex(&comp, 11, 4, Some(raw.len() + 100), 1 << 28, false).is_err());
        // Alignment padding decodes as more data, so only the prefix is the input.
        let (part, _) = decompress_ex(&comp, 11, 4, Some(raw.len() + 100), 1 << 28, true).unwrap();
        assert_eq!(&part[..raw.len()], &raw[..]);
    }

    #[test]
    fn decompress_ex_truncated_and_tolerant() {
        let raw = noise(4000, 5);
        let comp = compress_lazy(&raw, 11, 4, 32);
        let cut = &comp[..comp.len() / 2];
        assert!(decompress_ex(cut, 11, 4, Some(raw.len()), 1 << 28, false).is_err());
        assert!(decompress_ex(cut, 11, 4, None, 1 << 28, false).is_err());
        let (out, used) = decompress_ex(cut, 11, 4, None, 1 << 28, true).unwrap();
        assert!(!out.is_empty() && out.len() < raw.len());
        assert_eq!(&out[..], &raw[..out.len()]);
        assert!(used <= cut.len());
    }

    #[test]
    fn decompress_ex_bad_backref_and_wide_fields() {
        let mut w = BitWriter::new();
        w.write(0, 1);
        w.write(0, 11);
        w.write(0, 4);
        let bad = w.finish();
        assert!(decompress_ex(&bad, 11, 4, Some(4), 1 << 28, false).is_err());
        assert_eq!(
            decompress_ex(&bad, 11, 4, None, 1 << 28, true).unwrap(),
            (Vec::new(), 4)
        );
        assert!(decompress_ex(&bad, 40, 4, None, 1 << 28, true).is_err());
    }
}
