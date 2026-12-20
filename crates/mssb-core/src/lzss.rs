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
