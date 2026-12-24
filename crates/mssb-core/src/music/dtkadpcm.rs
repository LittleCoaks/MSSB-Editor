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
//! decode to audio of equal measured SNR.
//!
//! `resample` is a Kaiser-windowed-sinc filter built with numpy's `sinc` and
//! `i0`. It runs the same f64 operations in the same order as the numpy code,
//! so its output rounds to the same int16 values. The command line is not
//! ported (the app does not use it).
//!
//! Samples are `i32` here (the Python ints are 16-bit in practice). The encoder
//! works on the samples as `i64` internally.

use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{anyhow, bail, Result};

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
    encode_with_progress(left, right, None)
}

/// [`encode`], calling `progress(done_frames, total_frames)` every 1% of the
/// frames and once more at the end (after padding), as Python's `progress`
/// argument does. Empty when the job is stopped ([`crate::cancel`]).
pub fn encode_with_progress(
    left: &[i32],
    right: &[i32],
    mut progress: Option<&mut dyn FnMut(usize, usize)>,
) -> Vec<u8> {
    let n = left.len().min(right.len());
    let nframes = n / SAMPLES_PER_FRAME;
    if nframes == 0 {
        return Vec::new();
    }
    let lp = frame_params(&left[..nframes * SAMPLES_PER_FRAME], nframes);
    let rp = frame_params(&right[..nframes * SAMPLES_PER_FRAME], nframes);

    let step_ticks = (nframes / 100).max(1);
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
        if f % step_ticks == 0 {
            if crate::cancel::check().is_err() {
                return Vec::new();
            }
            if let Some(p) = progress.as_mut() {
                p(f, nframes);
            }
        }
    }

    let rem = out.len() % PAD_ALIGN;
    if rem != 0 {
        out.resize(out.len() + (PAD_ALIGN - rem), 0);
    }
    if let Some(p) = progress.as_mut() {
        p(nframes, nframes);
    }
    out
}

// --------------------------------------------------------------------------- //
// WAV files
// --------------------------------------------------------------------------- //

/// Header facts of a PCM WAV file, as Python's `wave` module reports them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavInfo {
    pub channels: u16,
    /// Bytes per sample (1 to 4).
    pub width: u16,
    pub rate: u32,
    /// Whole frames in the data chunk.
    pub nframes: u64,
}

/// Where the PCM bytes of a WAV file are, and how many the reader takes.
struct WavLayout {
    info: WavInfo,
    data_start: u64,
    /// `nframes * framesize`: whole frames only, as Python's `readframes` asks for.
    data_len: u64,
}

/// KSDATAFORMAT_SUBTYPE_PCM, as the bytes of the GUID in a WAVE_FORMAT_EXTENSIBLE header.
const KS_PCM_SUBTYPE: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// The next chunk header (id and size), or None at the end of the file.
fn read_chunk_head<R: Read>(r: &mut R) -> std::io::Result<Option<([u8; 4], u64)>> {
    let mut head = [0u8; 8];
    let mut got = 0;
    while got < head.len() {
        match r.read(&mut head[got..])? {
            0 => break,
            n => got += n,
        }
    }
    if got < head.len() {
        return Ok(None);
    }
    let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
    Ok(Some((
        [head[0], head[1], head[2], head[3]],
        u64::from(size),
    )))
}

/// Walk the RIFF chunks the way Python's `wave` module does: `fmt ` must come
/// before `data`, other chunks are skipped, and the data size is not checked
/// against the file.
fn parse_wav_header<R: Read + Seek>(r: &mut R) -> Result<WavLayout> {
    let (riff, _) = read_chunk_head(r)?.ok_or_else(|| anyhow!("EOF in the RIFF header"))?;
    if &riff != b"RIFF" {
        bail!("file does not start with RIFF id");
    }
    let mut form = [0u8; 4];
    if r.read_exact(&mut form).is_err() || &form != b"WAVE" {
        bail!("not a WAVE file");
    }

    // (channels, bytes per sample, rate)
    let mut fmt: Option<(u16, u16, u32)> = None;
    while let Some((name, size)) = read_chunk_head(r)? {
        let pad = size & 1;
        match &name {
            b"fmt " => {
                if size < 16 {
                    bail!("fmt chunk too short");
                }
                let mut b = [0u8; 16];
                r.read_exact(&mut b)?;
                let tag = u16::from_le_bytes([b[0], b[1]]);
                if tag != 1 && tag != 0xFFFE {
                    bail!("unknown format: {tag}");
                }
                let nch = u16::from_le_bytes([b[2], b[3]]);
                let rate = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
                let bits = u32::from(u16::from_le_bytes([b[14], b[15]]));
                let width = bits.div_ceil(8) as u16;
                let mut rest = size - 16;
                if tag == 0xFFFE {
                    // cbSize, valid bits, channel mask, then the sub-format GUID.
                    if rest < 24 {
                        bail!("EOF in the WAVE_FORMAT_EXTENSIBLE header");
                    }
                    let mut ext = [0u8; 24];
                    r.read_exact(&mut ext)?;
                    rest -= 24;
                    if ext[8..24] != KS_PCM_SUBTYPE {
                        bail!("unknown extended format");
                    }
                }
                if width == 0 {
                    bail!("bad sample width");
                }
                if nch == 0 {
                    bail!("bad # of channels");
                }
                fmt = Some((nch, width, rate));
                r.seek(SeekFrom::Current((rest + pad) as i64))?;
            }
            b"data" => {
                let Some((nch, width, rate)) = fmt else {
                    bail!("data chunk before fmt chunk");
                };
                let framesize = u64::from(nch) * u64::from(width);
                let nframes = size / framesize;
                return Ok(WavLayout {
                    info: WavInfo {
                        channels: nch,
                        width,
                        rate,
                        nframes,
                    },
                    data_start: r.stream_position()?,
                    data_len: nframes * framesize,
                });
            }
            _ => {
                r.seek(SeekFrom::Current((size + pad) as i64))?;
            }
        }
    }
    bail!("fmt chunk and/or data chunk missing")
}

/// The header of a PCM WAV file, without reading its samples.
pub fn wav_info(path: &Path) -> Result<WavInfo> {
    let mut r = BufReader::new(File::open(path)?);
    Ok(parse_wav_header(&mut r)?.info)
}

/// Read a PCM WAV file -> (left, right, sample_rate).
///
/// Accepts 8/16/24/32-bit integer PCM, mono or multi-channel; everything is
/// converted to two channels of 16-bit samples.  Sample rate is returned
/// unchanged -- call resample() if it is not 48000.
pub fn read_wav(path: &Path) -> Result<(Vec<i32>, Vec<i32>, u32)> {
    let mut r = BufReader::new(File::open(path)?);
    let lay = parse_wav_header(&mut r)?;
    r.seek(SeekFrom::Start(lay.data_start))?;
    let mut raw = Vec::new();
    (&mut r).take(lay.data_len).read_to_end(&mut raw)?;

    let width = usize::from(lay.info.width);
    let total = raw.len() / width;
    let vals: Vec<i32> = match width {
        1 => raw.iter().map(|&b| (i32::from(b) - 128) << 8).collect(),
        2 => raw[..total * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i32::from(i16::from_le_bytes([c[0], c[1]])))
            .collect(),
        3 => raw[..total * 3]
            .as_chunks::<3>()
            .0
            .iter()
            .map(|c| {
                let mut v = i32::from(c[0]) | (i32::from(c[1]) << 8) | (i32::from(c[2]) << 16);
                if v & 0x80_0000 != 0 {
                    v -= 0x100_0000;
                }
                v >> 8
            })
            .collect(),
        4 => raw[..total * 4]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]) >> 16)
            .collect(),
        _ => bail!("unsupported WAV sample width: {width} bytes"),
    };

    let rate = lay.info.rate;
    let nch = usize::from(lay.info.channels);
    if nch == 1 {
        return Ok((vals.clone(), vals, rate));
    }
    let left: Vec<i32> = vals.iter().step_by(nch).copied().collect();
    let right: Vec<i32> = vals.iter().skip(1).step_by(nch).copied().collect();
    let m = left.len().min(right.len());
    Ok((left[..m].to_vec(), right[..m].to_vec(), rate))
}

/// Write two channels of 16-bit samples as a 16-bit stereo PCM WAV file.
pub fn write_wav(path: &Path, left: &[i32], right: &[i32], rate: u32) -> Result<()> {
    if left.len() != right.len() {
        bail!("left and right have different lengths");
    }
    let mut data = Vec::with_capacity(left.len() * 4);
    for (&l, &r) in left.iter().zip(right) {
        for v in [l, r] {
            let s = i16::try_from(v).map_err(|_| anyhow!("sample {v} does not fit in 16 bits"))?;
            data.extend_from_slice(&s.to_le_bytes());
        }
    }
    let datalen = u32::try_from(data.len()).map_err(|_| anyhow!("WAV data too long"))?;
    let byte_rate = rate
        .checked_mul(4)
        .ok_or_else(|| anyhow!("sample rate too high"))?;

    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + datalen).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&datalen.to_le_bytes());
    out.extend_from_slice(&data);
    fs::write(path, out)?;
    Ok(())
}

// --------------------------------------------------------------------------- //
// resampling
// --------------------------------------------------------------------------- //

/// Taps per polyphase branch.  The transition band of a Kaiser design scales as
/// 1/taps relative to the cutoff, so with a ratio near 1 (44.1 -> 48 kHz being the
/// common one) this has to be generous or the skirt eats the top of the passband.
const RESAMPLE_TAPS: usize = 48;
/// About 70 dB of stopband, well under ADPCM's noise floor.
const RESAMPLE_BETA: f64 = 7.0;

/// Cephes `i0.c`, Chebyshev coefficients for exp(-x) I0(x) on [0, 8], as numpy
/// stores them (`numpy.lib._function_base_impl._i0A`).
const I0_A: [f64; 30] = [
    -4.4153416464793395e-18,
    3.3307945188222384e-17,
    -2.431279846547955e-16,
    1.715391285555133e-15,
    -1.1685332877993451e-14,
    7.676185498604936e-14,
    -4.856446783111929e-13,
    2.95505266312964e-12,
    -1.726826291441556e-11,
    9.675809035373237e-11,
    -5.189795601635263e-10,
    2.6598237246823866e-09,
    -1.300025009986248e-08,
    6.046995022541919e-08,
    -2.670793853940612e-07,
    1.1173875391201037e-06,
    -4.4167383584587505e-06,
    1.6448448070728896e-05,
    -5.754195010082104e-05,
    0.00018850288509584165,
    -0.0005763755745385824,
    0.0016394756169413357,
    -0.004324309995050576,
    0.010546460394594998,
    -0.02373741480589947,
    0.04930528423967071,
    -0.09490109704804764,
    0.17162090152220877,
    -0.3046826723431984,
    0.6767952744094761,
];

/// Cephes `i0.c`, the second interval (x > 8). numpy's `_i0B`.
const I0_B: [f64; 25] = [
    -7.233180487874754e-18,
    -4.830504485944182e-18,
    4.46562142029676e-17,
    3.461222867697461e-17,
    -2.8276239805165836e-16,
    -3.425485619677219e-16,
    1.7725601330565263e-15,
    3.8116806693526224e-15,
    -9.554846698828307e-15,
    -4.150569347287222e-14,
    1.54008621752141e-14,
    3.8527783827421426e-13,
    7.180124451383666e-13,
    -1.7941785315068062e-12,
    -1.3215811840447713e-11,
    -3.1499165279632416e-11,
    1.1889147107846439e-11,
    4.94060238822497e-10,
    3.3962320257083865e-09,
    2.266668990498178e-08,
    2.0489185894690638e-07,
    2.8913705208347567e-06,
    6.889758346916825e-05,
    0.0033691164782556943,
    0.8044904110141088,
];

/// numpy's `_chbevl`: Clenshaw evaluation of a Chebyshev series.
fn chbevl(x: f64, vals: &[f64]) -> f64 {
    let mut b0 = vals[0];
    let mut b1 = 0.0;
    let mut b2 = 0.0;
    for &v in &vals[1..] {
        b2 = b1;
        b1 = b0;
        b0 = x * b1 - b2 + v;
    }
    0.5 * (b0 - b2)
}

/// numpy's `i0`: modified Bessel function of the first kind, order 0.
fn i0(x: f64) -> f64 {
    let x = x.abs();
    if x <= 8.0 {
        x.exp() * chbevl(x / 2.0 - 2.0, &I0_A)
    } else {
        x.exp() * chbevl(32.0 / x - 2.0, &I0_B) / x.sqrt()
    }
}

/// numpy's `sinc`: sin(pi x) / (pi x), with sinc(0) = 1.
fn sinc(x: f64) -> f64 {
    let y = std::f64::consts::PI * x;
    let y = if y == 0.0 { f64::EPSILON } else { y };
    y.sin() / y
}

/// The windowed-sinc lowpass for an L/M rational resampler, gain L, and its
/// half length. Coordinates are in samples of the L-times-upsampled rate; the
/// cutoff sits at the lower of the two Nyquist limits.
fn kaiser_sinc(taps_per_phase: usize, l: usize, m: usize) -> (Vec<f64>, usize) {
    let big = l.max(m);
    let half = taps_per_phase * big / 2;
    let cutoff = 0.5 / big as f64;
    let i0_beta = i0(RESAMPLE_BETA);
    let len = 2 * half + 1;
    let mut h = Vec::with_capacity(len);
    for k in 0..len {
        let n = k as f64 - half as f64;
        let mut v = 2.0 * cutoff * sinc(2.0 * cutoff * n);
        let r = n / half as f64;
        let arg = RESAMPLE_BETA * (1.0 - r * r).max(0.0).sqrt();
        v *= i0(arg) / i0_beta;
        h.push(v * l as f64);
    }
    (h, half)
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// Polyphase rational resampler (the numpy `_resample_poly`).
///
/// Output n reads the input around n*M/L with polyphase branch (n*M) mod L,
/// tap by tap in the same order as the numpy code, so the sums match it.
fn resample_poly(x: &[i32], src: u32, dst: u32) -> Result<Vec<i32>> {
    let g = gcd(u64::from(src), u64::from(dst));
    if g == 0 {
        bail!("sample rate must be positive");
    }
    if src > 768_000 {
        bail!("the file says it has {src} samples a second, which can't be right");
    }
    let l = (u64::from(dst) / g) as usize;
    let m = (u64::from(src) / g) as usize;
    if m == 0 {
        bail!("sample rate must be positive");
    }
    let n_out = x.len() * l / m;
    if n_out == 0 {
        return Ok(Vec::new());
    }

    let (h, half) = kaiser_sinc(RESAMPLE_TAPS, l, m);
    let reach = (half / l + 2) as i64;
    let mut out = Vec::with_capacity(n_out);
    for n in 0..n_out {
        let b = n / l;
        let p = n % l;
        let p_idx = p * m;
        let off = p_idx / l;
        let ph = p_idx - off * l;
        let mut acc = 0.0f64;
        for j in -reach..=reach {
            // Input sample b*M+off-j sits (ph + j*L) kernel steps from the output instant.
            let hi = j * l as i64 + half as i64 + ph as i64;
            if hi < 0 || hi >= h.len() as i64 {
                continue;
            }
            let c = h[hi as usize];
            if c == 0.0 {
                continue;
            }
            let k = (b * m + off) as i64 - j;
            if k < 0 || k >= x.len() as i64 {
                continue; // zero padding adds nothing
            }
            acc += c * f64::from(x[k as usize]);
        }
        out.push(acc.round_ties_even().clamp(-32768.0, 32767.0) as i32);
    }
    Ok(out)
}

/// Convert a channel to `dst` Hz with the Kaiser-windowed-sinc resampler.
///
/// Returns the input unchanged when the rates match, and an empty vector for
/// empty input. A zero rate is an error (Python divides by zero there).
pub fn resample(samples: &[i32], src_rate: u32, dst_rate: u32) -> Result<Vec<i32>> {
    if src_rate == dst_rate || samples.is_empty() {
        return Ok(samples.to_vec());
    }
    resample_poly(samples, src_rate, dst_rate)
}

/// Read a WAV file, conform it to 48 kHz stereo 16-bit, and encode it.
pub fn encode_wav_file(
    path: &Path,
    progress: Option<&mut dyn FnMut(usize, usize)>,
) -> Result<Vec<u8>> {
    let (mut left, mut right, rate) = read_wav(path)?;
    if rate != SAMPLE_RATE {
        left = resample(&left, rate, SAMPLE_RATE)?;
        right = resample(&right, rate, SAMPLE_RATE)?;
    }
    Ok(encode_with_progress(&left, &right, progress))
}

/// Decode an .adp file to a 48 kHz stereo WAV (handy for previewing).
/// Returns the number of sample frames written.
pub fn decode_to_wav(adp_path: &Path, wav_path: &Path) -> Result<usize> {
    let data = fs::read(adp_path)?;
    let pcm = decode(&data);
    let left: Vec<i32> = pcm.iter().map(|p| i32::from(p.0)).collect();
    let right: Vec<i32> = pcm.iter().map(|p| i32::from(p.1)).collect();
    write_wav(wav_path, &left, &right, SAMPLE_RATE)?;
    Ok(pcm.len())
}

#[cfg(test)]
mod wav_tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("mssb-dtk-{}-{name}", std::process::id()))
    }

    /// A PCM WAV file with `nch` channels of `width`-byte samples, from raw bytes.
    fn wav_bytes(nch: u16, bits: u16, data: &[u8]) -> Vec<u8> {
        let width = u32::from(bits.div_ceil(8));
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&nch.to_le_bytes());
        out.extend_from_slice(&44100u32.to_le_bytes());
        out.extend_from_slice(&(44100 * u32::from(nch) * width).to_le_bytes());
        out.extend_from_slice(&((nch as u32 * width) as u16).to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn i0_matches_the_power_series() {
        // I0(x) = sum (x/2)^(2k) / (k!)^2
        for &x in &[0.0f64, 0.5, 1.0, 3.0, 7.0, 8.0, 8.5, 20.0, 40.0] {
            let mut term = 1.0f64;
            let mut sum = 1.0f64;
            for k in 1..200 {
                term *= (x / 2.0) * (x / 2.0) / (k as f64 * k as f64);
                sum += term;
            }
            let got = i0(x);
            assert!(
                ((got - sum) / sum).abs() < 1e-12,
                "i0({x}) = {got}, series {sum}"
            );
        }
    }

    #[test]
    fn sinc_at_zero_and_known_points() {
        assert_eq!(sinc(0.0), 1.0);
        assert!((sinc(0.5) - 2.0 / std::f64::consts::PI).abs() < 1e-15);
    }

    #[test]
    fn resample_keeps_a_dc_level_and_length() {
        let dc = vec![1000i32; 4410];
        let out = resample(&dc, 44100, 48000).unwrap();
        assert_eq!(out.len(), 4410 * 48000 / 44100);
        // away from the edges the filter passes DC unchanged
        assert!(out[200..out.len() - 200]
            .iter()
            .all(|&v| (v - 1000).abs() <= 1));
    }

    #[test]
    fn resample_same_rate_is_identity_and_empty_stays_empty() {
        let x = vec![1, -2, 3];
        assert_eq!(resample(&x, 48000, 48000).unwrap(), x);
        assert!(resample(&[], 22050, 48000).unwrap().is_empty());
        assert!(resample(&x, 0, 48000).is_err());
    }

    #[test]
    fn write_then_read_round_trips() {
        let p = temp("rt.wav");
        let l: Vec<i32> = (0..300).map(|i| (i * 97 % 65536) - 32768).collect();
        let r: Vec<i32> = (0..300).map(|i| -(i * 31 % 2000)).collect();
        write_wav(&p, &l, &r, 32000).unwrap();
        let (l2, r2, rate) = read_wav(&p).unwrap();
        assert_eq!((l2, r2, rate), (l, r, 32000));
        assert_eq!(wav_info(&p).unwrap().nframes, 300);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn read_8_24_32_bit_and_mono() {
        let p = temp("bits.wav");
        // 8-bit mono: unsigned, centred on 128
        fs::write(&p, wav_bytes(1, 8, &[128, 255, 0])).unwrap();
        let (l, r, _) = read_wav(&p).unwrap();
        assert_eq!(l, vec![0, 127 << 8, -128 << 8]);
        assert_eq!(l, r);
        // 24-bit stereo: top 16 bits of each sample
        let d24 = [0x00, 0x00, 0x01, 0xFF, 0xFF, 0xFF];
        fs::write(&p, wav_bytes(2, 24, &d24)).unwrap();
        let (l, r, _) = read_wav(&p).unwrap();
        assert_eq!((l, r), (vec![0x100], vec![-1]));
        // 32-bit mono
        let d32 = (-70000i32).to_le_bytes();
        fs::write(&p, wav_bytes(1, 32, &d32)).unwrap();
        let (l, _, _) = read_wav(&p).unwrap();
        assert_eq!(l, vec![-70000 >> 16]);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn bad_wav_is_an_error() {
        let p = temp("bad.wav");
        fs::write(&p, b"not a wav file at all").unwrap();
        assert!(read_wav(&p).is_err());
        let _ = fs::remove_file(&p);
    }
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
