//! Port of zzzzdat/music/dtkadpcm.py: GameCube DTK ADPCM (.adp) codec for
//! Mario Superstar Baseball music.
//!
//! This is a clean-room reimplementation of the container/codec that Nintendo's
//! `trkmake` (shipped as WavToAdp.exe) produces, derived by black-box analysis of
//! its output. It exists so that music mods can be built and shared without
//! redistributing Nintendo's tool.
//!
//! Format
//! ------
//! No header. A stream of 32-byte frames, each holding 28 stereo samples:
//!
//! ```text
//!     byte 0   : left  channel parameters -- (filter << 4) | shift
//!     byte 1   : right channel parameters
//!     byte 2-3 : exact copy of bytes 0-1
//!     byte 4-31: 28 packed sample bytes; low nibble = left, high nibble = right,
//!                each a signed 4-bit (-8..7) ADPCM residual
//! ```
//!
//! Decoding, per channel, with `hist1`/`hist2` carrying the two previous outputs in
//! 6-bit fixed point:
//!
//! ```text
//!     pred = (c1 * hist1 + c2 * hist2 + 32) >> 6      clamped to [-0x200000, 0x1FFFFF]
//!     cur  = ((int16(nibble << 12) >> shift) << 6) + pred
//!     hist2, hist1 = hist1, cur                       (cur is stored unclamped)
//!     output = clamp16(cur >> 6)
//! ```
//!
//! The file is zero-padded to a multiple of 32768 bytes, and any trailing partial
//! frame of input (fewer than 28 samples) is dropped, exactly as trkmake does.
//!
//! Fidelity
//! --------
//! The decoder is bit-exact against trkmake's own decoder over every test signal
//! used during development. The encoder reproduces trkmake's output byte-for-byte
//! on ~99.96% of frames; the rest are near-ties in scale/filter selection that
//! decode to audio of equal measured SNR. See README.md.
//!
//! Not ported yet: `read_wav`, `write_wav`, `resample`, `encode_wav_file`,
//! `decode_to_wav` and the command line. `resample` is a Kaiser-windowed-sinc
//! filter built with numpy's `sinc` and `i0`; matching it bit for bit needs
//! the same float operations, so it needs its own decision.
//! TODO(port): resample and the WAV file helpers.
//!
//! Samples are `i32` here (the Python ints are 16-bit in practice). The encoder
//! works on the samples as `i64` internally.

pub const SAMPLE_RATE: u32 = 48000;
pub const FRAME_BYTES: usize = 32;
pub const SAMPLES_PER_FRAME: usize = 28;
pub const PAD_ALIGN: usize = 32768;

/// Predictor coefficients, in 1/64 units, indexed by filter.
pub const COEF: [(i64, i64); 4] = [(0, 0), (0x3C, 0), (0x73, -0x34), (0x62, -0x37)];

/// Predictor clamp used by the decoder (and by the encoder's reconstruction).
pub const PRED_MIN: i64 = -0x200000;
pub const PRED_MAX: i64 = 0x1FFFFF;

/// Largest residual (in 16-bit sample units) that trkmake will accept at a given
/// shift. Derived empirically: an exact halving chain from 29126.
const K: i64 = 29126;
/// In 6-bit fixed point.
pub const SHIFT_LIMIT: [i64; 13] = shift_limits();

const fn shift_limits() -> [i64; 13] {
    let mut a = [0i64; 13];
    let mut s = 0;
    while s < 13 {
        a[s] = (K >> s) << 6;
        s += 1;
    }
    a
}

/// Decode .adp bytes to (left, right) 16-bit sample pairs. A trailing partial
/// frame is ignored.
pub fn decode(data: &[u8]) -> Vec<(i16, i16)> {
    let nframes = data.len() / FRAME_BYTES;
    let mut out = Vec::with_capacity(nframes * SAMPLES_PER_FRAME);
    let (mut h1l, mut h2l, mut h1r, mut h2r) = (0i64, 0i64, 0i64, 0i64);
    for f in 0..nframes {
        let off = f * FRAME_BYTES;
        let (bl, br) = (data[off], data[off + 1]);
        let (c1l, c2l) = COEF[((bl >> 4) & 3) as usize];
        let (c1r, c2r) = COEF[((br >> 4) & 3) as usize];
        let shl = (bl & 0xF) as u32;
        let shr = (br & 0xF) as u32;
        for &byte in &data[off + 4..off + 32] {
            let nib = (byte & 0xF) as i64;
            let mut pred = (c1l * h1l + c2l * h2l + 32) >> 6;
            pred = pred.clamp(PRED_MIN, PRED_MAX);
            let signed = if nib > 7 { nib - 16 } else { nib };
            let cur = (((signed << 12) >> shl) << 6) + pred;
            h2l = h1l;
            h1l = cur;
            let left = (cur >> 6).clamp(-32768, 32767);

            let nib = (byte >> 4) as i64;
            let mut pred = (c1r * h1r + c2r * h2r + 32) >> 6;
            pred = pred.clamp(PRED_MIN, PRED_MAX);
            let signed = if nib > 7 { nib - 16 } else { nib };
            let cur = (((signed << 12) >> shr) << 6) + pred;
            h2r = h1r;
            h1r = cur;
            let right = (cur >> 6).clamp(-32768, 32767);

            out.push((left as i16, right as i16));
        }
    }
    out
}

/// Choose (filter, shift) for each frame of one channel. `chan` holds at least
/// `nframes * 28` samples.
///
/// The analysis predictor runs open-loop over the *original* samples and is
/// deliberately left unclamped -- that is what trkmake does, and clamping here
/// measurably changes its choices on loud material.
fn frame_params(chan: &[i32], nframes: usize) -> Vec<(u8, u8)> {
    let mut res = Vec::with_capacity(nframes);
    // history from the previous frame, already scaled by 64
    let (mut h1, mut h2) = (0i64, 0i64);
    for f in 0..nframes {
        let tg = &chan[f * SAMPLES_PER_FRAME..(f + 1) * SAMPLES_PER_FRAME];
        let mut best_key = 0i64;
        let mut best_max = 0i64;
        let mut best_filt = 0u8;
        let mut have_key = false;
        for (filt, &(c1, c2)) in COEF.iter().enumerate() {
            let (mut a, mut b) = (h1, h2);
            let mut m = 0i64;
            for &s in tg {
                let t = (s as i64) << 6;
                let mut d = t - ((c1 * a + c2 * b + 32) >> 6);
                if d < 0 {
                    d = -d;
                }
                if d > m {
                    m = d;
                }
                b = a;
                a = t;
            }
            // Frames whose residual exceeds the coarsest scale are all equally
            // unrepresentable; trkmake then keeps the lowest filter index.
            let key = m.min(SHIFT_LIMIT[0]);
            if !have_key || key < best_key {
                have_key = true;
                best_key = key;
                best_max = m;
                best_filt = filt as u8;
            }
        }
        // The largest shift whose limit the residual still fits under; frames
        // that overflow even SHIFT_LIMIT[0] keep shift 0.
        let mut sh = 0u8;
        for s in (0..13).rev() {
            if best_max <= SHIFT_LIMIT[s] {
                sh = s as u8;
                break;
            }
        }
        res.push((best_filt, sh));
        h1 = (tg[SAMPLES_PER_FRAME - 1] as i64) << 6;
        h2 = (tg[SAMPLES_PER_FRAME - 2] as i64) << 6;
    }
    res
}

/// Encode two channels of 16-bit samples into .adp bytes. The channels are
/// cut to the shorter length; a partial frame at the end is dropped. Returns
/// an empty vector when there is less than one frame.
pub fn encode(left: &[i32], right: &[i32]) -> Vec<u8> {
    let n = left.len().min(right.len());
    let nframes = n / SAMPLES_PER_FRAME;
    if nframes == 0 {
        return Vec::new();
    }
    let lp = frame_params(&left[..nframes * SAMPLES_PER_FRAME], nframes);
    let rp = frame_params(&right[..nframes * SAMPLES_PER_FRAME], nframes);

    let mut out = vec![0u8; nframes * FRAME_BYTES];
    let (mut h1l, mut h2l, mut h1r, mut h2r) = (0i64, 0i64, 0i64, 0i64);
    for f in 0..nframes {
        let off = f * FRAME_BYTES;
        let (fl, shl) = lp[f];
        let (fr, shr) = rp[f];
        let (c1l, c2l) = COEF[fl as usize];
        let (c1r, c2r) = COEF[fr as usize];
        let stepl: i64 = 4096 >> shl;
        let stepr: i64 = 4096 >> shr;
        let stepcl = stepl << 6;
        let stepcr = stepr << 6;
        let halfl = stepl >> 1;
        let halfr = stepr >> 1;

        let hb0 = (((fl as u32) << 4) | shl as u32) as u8;
        let hb1 = (((fr as u32) << 4) | shr as u32) as u8;
        out[off] = hb0;
        out[off + 2] = hb0;
        out[off + 1] = hb1;
        out[off + 3] = hb1;

        let base = f * SAMPLES_PER_FRAME;
        for i in 0..SAMPLES_PER_FRAME {
            let s = left[base + i] as i64;
            let pred = ((c1l * h1l + c2l * h2l + 32) >> 6).clamp(PRED_MIN, PRED_MAX);
            let nl = ((s - (pred >> 6) + halfl).div_euclid(stepl)).clamp(-8, 7);
            let cur = nl * stepcl + pred;
            h2l = h1l;
            h1l = cur;

            let s = right[base + i] as i64;
            let pred = ((c1r * h1r + c2r * h2r + 32) >> 6).clamp(PRED_MIN, PRED_MAX);
            let nr = ((s - (pred >> 6) + halfr).div_euclid(stepr)).clamp(-8, 7);
            let cur = nr * stepcr + pred;
            h2r = h1r;
            h1r = cur;

            out[off + 4 + i] = (((nr & 0xF) << 4) | (nl & 0xF)) as u8;
        }
    }

    let rem = out.len() % PAD_ALIGN;
    if rem != 0 {
        out.resize(out.len() + (PAD_ALIGN - rem), 0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(n: usize, hz: f64, amp: f64) -> Vec<i32> {
        (0..n)
            .map(|i| (amp * (2.0 * std::f64::consts::PI * hz * i as f64 / 48000.0).sin()) as i32)
            .collect()
    }

    #[test]
    fn roundtrip_is_close_and_padded() {
        let n = SAMPLES_PER_FRAME * 300;
        let l = sine(n, 440.0, 8000.0);
        let r = sine(n, 660.0, 8000.0);
        let adp = encode(&l, &r);
        assert_eq!(adp.len() % PAD_ALIGN, 0);
        // decoding runs over the zero padding too
        let dec = decode(&adp);
        assert_eq!(dec.len(), adp.len() / FRAME_BYTES * SAMPLES_PER_FRAME);
        let err: i64 = dec
            .iter()
            .zip(l.iter())
            .map(|(a, b)| (a.0 as i64 - *b as i64).abs())
            .sum();
        assert!((err as f64 / n as f64) < 200.0);
    }

    #[test]
    fn short_input_gives_empty_output() {
        assert!(encode(&[0; 27], &[0; 27]).is_empty());
        assert!(encode(&[], &[]).is_empty());
    }

    #[test]
    fn decode_ignores_partial_frame() {
        let dec = decode(&[0u8; 33]);
        assert_eq!(dec.len(), SAMPLES_PER_FRAME);
        assert!(dec.iter().all(|&p| p == (0, 0)));
    }

    #[test]
    fn extreme_samples_do_not_panic() {
        let l: Vec<i32> = (0..SAMPLES_PER_FRAME * 50)
            .map(|i| if i % 2 == 0 { 32767 } else { -32768 })
            .collect();
        let r: Vec<i32> = (0..SAMPLES_PER_FRAME * 50)
            .map(|i| {
                if i % 3 == 0 {
                    i32::MAX / 2
                } else {
                    i32::MIN / 2
                }
            })
            .collect();
        let adp = encode(&l, &r);
        let dec = decode(&adp);
        assert_eq!(dec.len(), adp.len() / FRAME_BYTES * SAMPLES_PER_FRAME);
    }
}
