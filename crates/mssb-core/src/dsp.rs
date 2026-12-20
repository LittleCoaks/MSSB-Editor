//! Port of zzzzdat/dsp.py.
//!
//! Nintendo DSP-ADPCM decoding and WAV output.
//!
//! The standard 0x60-byte DSPADPCM header (as written by Nintendo's dspadpcm
//! tool) is:
//!
//! ```text
//!     u32 sample_count      u32 nibble_count     u32 sample_rate
//!     u16 loop_flag         u16 format (0 = ADPCM)
//!     u32 loop_start        u32 loop_end         u32 current_address
//!     s16 coef[16]
//!     u16 gain  u16 pred_scale  s16 hist1  s16 hist2
//!     u16 loop_pred_scale  s16 loop_hist1  s16 loop_hist2
//!     u16 pad[11]
//! ```
//!
//! Data follows as 8-byte frames: 1 header byte (predictor index << 4 | scale)
//! and 14 4-bit nibbles = 14 samples.
//!
//! The `AdGCForm` bank in ZZZZ.dat wraps exactly this: 8-byte magic, 0x20 bytes
//! of form header, then the DSP header at 0x28 and frames at 0x88.
//!
//! Differences from the Python, all for bad input or limits Python never hits:
//! where Python raises, these functions return `Err` (a predictor index of 8 or
//! more, a negative `max_seconds`, a non-finite one, a WAV too big for its
//! 32-bit fields). The Python generators are plain iterators here.

use anyhow::{anyhow, bail, Context, Result};

pub const HEADER_SIZE: usize = 0x60;
pub const COMMON_RATES: [u32; 9] = [8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000];
pub const ADGC_DSP_OFFSET: usize = 0x28;

/// One DSP-ADPCM header. Counts and rates are unsigned 32-bit as on disc.
#[derive(Debug, Clone, PartialEq)]
pub struct DspHeader {
    pub sample_count: u32,
    pub nibble_count: u32,
    pub sample_rate: u32,
    pub loop_flag: u16,
    pub format: u16,
    pub loop_start: u32,
    pub loop_end: u32,
    pub coefs: [i16; 16],
    pub pred_scale: u16,
    pub hist1: i16,
    pub hist2: i16,
}

impl DspHeader {
    /// Bytes of ADPCM data for the nibble count (rounded up).
    pub fn data_size(&self) -> u64 {
        (self.nibble_count as u64).div_ceil(2)
    }

    /// Length in seconds; 0.0 for a zero rate.
    pub fn seconds(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.sample_count as f64 / self.sample_rate as f64
        }
    }
}

/// Parse the DSP header at `pos`. `None` when there is no plausible header.
pub fn parse_header(data: &[u8], pos: usize) -> Option<DspHeader> {
    let end = pos.checked_add(HEADER_SIZE)?;
    if end > data.len() {
        return None;
    }
    // The fields below are read from a slice of exactly HEADER_SIZE bytes, at
    // fixed offsets inside it.
    let b = &data[pos..end];
    let u32_at = |o: usize| u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let u16_at = |o: usize| u16::from_be_bytes([b[o], b[o + 1]]);
    let i16_at = |o: usize| i16::from_be_bytes([b[o], b[o + 1]]);

    let sc = u32_at(0);
    let nc = u32_at(4);
    let rate = u32_at(8);
    let loop_flag = u16_at(12);
    let fmt = u16_at(14);
    let ls = u32_at(16);
    let le = u32_at(20);
    let mut coefs = [0i16; 16];
    for (i, c) in coefs.iter_mut().enumerate() {
        *c = i16_at(28 + 2 * i);
    }
    let pred_scale = u16_at(62);
    let h1 = i16_at(64);
    let h2 = i16_at(66);

    if fmt != 0 || !COMMON_RATES.contains(&rate) || sc == 0 || nc < sc || loop_flag > 1 {
        return None;
    }
    // nibbles = samples * 16/14 rounded up to a frame, give or take one frame
    let expect = (sc as u64).div_ceil(14) * 16;
    let nc64 = nc as u64;
    if !((sc as u64) <= nc64 && nc64 <= expect + 16) || nc64 / 2 > (data.len() - pos) as u64 {
        return None;
    }
    if loop_flag != 0 && !(ls <= le && le <= nc) {
        return None;
    }
    if coefs.iter().all(|&c| c == 0) {
        return None;
    }
    Some(DspHeader {
        sample_count: sc,
        nibble_count: nc,
        sample_rate: rate,
        loop_flag,
        format: fmt,
        loop_start: ls,
        loop_end: le,
        coefs,
        pred_scale,
        hist1: h1,
        hist2: h2,
    })
}

/// Turn a seconds value into a sample count the way Python's `int()` does:
/// truncate toward zero. Errors for values Python rejects (NaN, infinity) and
/// for negative counts, which Python rejects later when it allocates.
fn count_of(v: f64) -> Result<usize> {
    if !v.is_finite() {
        bail!("max_seconds is not a finite number");
    }
    let t = v.trunc();
    if t < 0.0 {
        bail!("max_seconds is negative");
    }
    // `as` saturates for values past usize::MAX; the callers take a minimum.
    Ok(t as usize)
}

/// Decode `n` samples from ADPCM frames with the given coefficients and
/// history. Returns the little-endian 16-bit PCM actually produced (fewer
/// samples when the frames run out).
fn decode_samples(
    coefs: &[i16; 16],
    hist1: i64,
    hist2: i64,
    frames: &[u8],
    n: usize,
) -> Result<Vec<u8>> {
    let mut out: Vec<u8> = Vec::new();
    let (mut h1, mut h2) = (hist1, hist2);
    let mut pos = 0usize;
    let mut i = 0usize;
    let mut nib = [0i64; 14];
    while i < n && pos + 8 <= frames.len() {
        let head = frames[pos];
        let scale: i64 = 1 << (head & 0xF);
        let ci = ((head >> 4) as usize) * 2;
        let c1 = *coefs
            .get(ci)
            .ok_or_else(|| anyhow!("DSP predictor index {} out of range", head >> 4))?
            as i64;
        let c2 = *coefs
            .get(ci + 1)
            .ok_or_else(|| anyhow!("DSP predictor index {} out of range", head >> 4))?
            as i64;
        for k in 0..7 {
            let b = frames[pos + 1 + k];
            nib[k * 2] = (b >> 4) as i64;
            nib[k * 2 + 1] = (b & 0xF) as i64;
        }
        pos += 8;
        for &raw in nib.iter() {
            let v = if raw >= 8 { raw - 16 } else { raw };
            let s = ((v * scale * 2048 + c1 * h1 + c2 * h2 + 1024) >> 11).clamp(-32768, 32767);
            h2 = h1;
            h1 = s;
            out.extend_from_slice(&(s as i16).to_le_bytes());
            i += 1;
            if i >= n {
                break;
            }
        }
    }
    Ok(out)
}

/// Decode ADPCM frames to little-endian 16-bit PCM. `max_samples` caps the
/// sample count.
pub fn decode(hdr: &DspHeader, frames: &[u8], max_samples: Option<usize>) -> Result<Vec<u8>> {
    let sc = hdr.sample_count as usize;
    let n = match max_samples {
        None => sc,
        Some(m) => sc.min(m),
    };
    decode_samples(&hdr.coefs, hdr.hist1 as i64, hdr.hist2 as i64, frames, n)
}

/// A 44-byte PCM WAV header for `pcm_len` bytes of data.
pub fn wav_header(pcm_len: usize, rate: u32, channels: u16) -> Result<Vec<u8>> {
    let pcm_len = u32::try_from(pcm_len).context("PCM too long for a WAV file")?;
    let riff = pcm_len
        .checked_add(36)
        .context("PCM too long for a WAV file")?;
    let byte_rate = rate
        .checked_mul(channels as u32 * 2)
        .context("sample rate too high for a WAV file")?;
    let block = channels
        .checked_mul(2)
        .context("too many channels for a WAV file")?;
    let mut v = Vec::with_capacity(44);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&riff.to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&channels.to_le_bytes());
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&byte_rate.to_le_bytes());
    v.extend_from_slice(&block.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&pcm_len.to_le_bytes());
    Ok(v)
}

/// A WAV file: header, then the PCM.
pub fn wav(pcm: &[u8], rate: u32, channels: u16) -> Result<Vec<u8>> {
    let mut v = wav_header(pcm.len(), rate, channels)?;
    v.extend_from_slice(pcm);
    Ok(v)
}

/// Yields a WAV file progressively: the header, then PCM chunks as they are
/// decoded, then zeros when the frames end before the header's sample count.
/// The header carries the final length, so the total size is known up front
/// (see [`dsp_wav_size`]).
pub struct DspWavStream<'a> {
    frames: &'a [u8],
    coefs: [i16; 16],
    rate: u32,
    n: usize,
    chunk_frames: usize,
    done: usize,
    fpos: usize,
    hist: (i64, i64),
    phase: Phase,
}

#[derive(PartialEq)]
enum Phase {
    Header,
    Runs,
    Tail,
    Done,
}

impl Iterator for DspWavStream<'_> {
    type Item = Result<Vec<u8>>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match self.phase {
                Phase::Header => {
                    self.phase = Phase::Runs;
                    return Some(wav_header(self.n * 2, self.rate, 1));
                }
                Phase::Runs => {
                    if self.done >= self.n || self.fpos >= self.frames.len() {
                        self.phase = Phase::Tail;
                        continue;
                    }
                    // decode in runs of frames, carrying the predictor history across runs
                    let end = self
                        .frames
                        .len()
                        .min(self.fpos + self.chunk_frames.saturating_mul(8));
                    let run = &self.frames[self.fpos..end];
                    let want = (self.n - self.done).min((run.len() / 8) * 14);
                    if want == 0 {
                        self.phase = Phase::Tail;
                        continue;
                    }
                    let pcm = match decode_samples(&self.coefs, self.hist.0, self.hist.1, run, want)
                    {
                        Ok(p) => p,
                        Err(e) => {
                            self.phase = Phase::Done;
                            return Some(Err(e));
                        }
                    };
                    if pcm.is_empty() {
                        self.phase = Phase::Tail;
                        continue;
                    }
                    let last = pcm.len();
                    let s1 = i16::from_le_bytes([pcm[last - 2], pcm[last - 1]]) as i64;
                    let s2 = if last >= 4 {
                        i16::from_le_bytes([pcm[last - 4], pcm[last - 3]]) as i64
                    } else {
                        self.hist.0
                    };
                    self.hist = (s1, s2);
                    self.done += pcm.len() / 2;
                    self.fpos += run.len();
                    return Some(Ok(pcm));
                }
                Phase::Tail => {
                    self.phase = Phase::Done;
                    if self.done < self.n {
                        return Some(Ok(vec![0u8; (self.n - self.done) * 2]));
                    }
                    return None;
                }
                Phase::Done => return None,
            }
        }
    }
}

/// Progressive WAV of the DSP stream at `pos`. Errors up front when there is
/// no header there.
pub fn dsp_wav_stream<'a>(
    data: &'a [u8],
    pos: usize,
    max_seconds: Option<f64>,
    chunk_frames: usize,
) -> Result<DspWavStream<'a>> {
    let h = parse_header(data, pos).ok_or_else(|| anyhow!("no DSP header at {pos:#x}"))?;
    let n = match max_seconds {
        None => h.sample_count as usize,
        Some(m) => (h.sample_count as usize).min(count_of(m * h.sample_rate as f64)?),
    };
    let frames = frames_at(data, pos, &h);
    Ok(DspWavStream {
        frames,
        coefs: h.coefs,
        rate: h.sample_rate,
        n,
        chunk_frames,
        done: 0,
        fpos: 0,
        hist: (h.hist1 as i64, h.hist2 as i64),
        phase: Phase::Header,
    })
}

/// The ADPCM frames of the stream at `pos` (clipped to the data length).
fn frames_at<'a>(data: &'a [u8], pos: usize, h: &DspHeader) -> &'a [u8] {
    let start = pos + HEADER_SIZE;
    let end = start.saturating_add(h.data_size() as usize).min(data.len());
    &data[start.min(end)..end]
}

/// Total size of the WAV [`dsp_wav_stream`] writes, in bytes.
pub fn dsp_wav_size(data: &[u8], pos: usize, max_seconds: Option<f64>) -> Result<usize> {
    let h = parse_header(data, pos).ok_or_else(|| anyhow!("no DSP header at {pos:#x}"))?;
    let n = match max_seconds {
        None => h.sample_count as usize,
        Some(m) => (h.sample_count as usize).min(count_of(m * h.sample_rate as f64)?),
    };
    Ok(44 + n * 2)
}

/// Locate DSPADPCM headers anywhere in a blob (headers are 4-byte aligned).
/// Python's defaults are `step = 4`, `limit = 256`. A `step` of 0 is taken as 1
/// (Python would loop forever on it).
pub fn find_dsp_streams(data: &[u8], step: usize, limit: usize) -> Vec<(usize, DspHeader)> {
    let step = step.max(1);
    let mut found = Vec::new();
    let mut pos = 0usize;
    while pos + HEADER_SIZE <= data.len() && found.len() < limit {
        if let Some(h) = parse_header(data, pos) {
            if (pos + HEADER_SIZE) as u64 + h.data_size() <= data.len() as u64 + 16 {
                let size = h.data_size() as usize;
                found.push((pos, h));
                pos = (pos + HEADER_SIZE + size + 3) & !3;
                continue;
            }
        }
        pos += step;
    }
    found
}

/// Decode the DSP stream at `pos`. Returns the header and a WAV file.
pub fn decode_stream(
    data: &[u8],
    pos: usize,
    max_seconds: Option<f64>,
) -> Result<(DspHeader, Vec<u8>)> {
    let h = parse_header(data, pos).ok_or_else(|| anyhow!("no DSP header at {pos:#x}"))?;
    let frames = frames_at(data, pos, &h);
    let n = match max_seconds {
        None => None,
        Some(m) => Some(count_of(m * h.sample_rate as f64)?),
    };
    let pcm = decode(&h, frames, n)?;
    let w = wav(&pcm, h.sample_rate, 1)?;
    Ok((h, w))
}

// ------------------------------------------------------------------ DTK --
// The .adp files under snd/ on the disc are GameCube DTK streams: raw 32-byte
// frames (no file header), 48 kHz stereo. Bytes 0/1 are the channel 0/1 frame
// headers (predictor << 4 | shift), bytes 2/3 repeat them, and bytes 4..31
// carry 28 sample pairs: low nibble = channel 0, high nibble = channel 1.
// Arithmetic follows vgmstream's ngc_dtk_decoder.c (XA coefficients, history
// kept at 6 extra bits of precision).

pub const DTK_RATE: u32 = 48000;
pub const DTK_FRAME: usize = 32;
pub const DTK_COEFS: [(i64, i64); 4] = [(0, 0), (60, 0), (115, 52), (98, 55)];

/// Decode DTK frames of `data`, starting from `hist` and writing the 28 pairs
/// of each frame to `out` as interleaved little-endian 16-bit stereo. `nframes`
/// frames starting at `first` must lie inside `data`.
fn dtk_run(data: &[u8], first: usize, nframes: usize, hist: &mut [[i64; 2]; 2]) -> Vec<u8> {
    let mut out = vec![0u8; nframes * 28 * 4];
    let mut o = 0usize;
    for f in first..first + nframes {
        let base = f * DTK_FRAME;
        for ch in 0..2 {
            let hdr = data[base + ch];
            let shift = (hdr & 0xF) as u32;
            let (c1, c2) = DTK_COEFS[((hdr >> 4) & 3) as usize];
            let [mut h1, mut h2] = hist[ch];
            for i in 0..28 {
                let b = data[base + 4 + i];
                let mut v = if ch == 0 {
                    (b & 0xF) as i64
                } else {
                    (b >> 4) as i64
                };
                if v >= 8 {
                    v -= 16;
                }
                let pred = ((h1 * c1 - h2 * c2 + 32) >> 6).clamp(-2097152, 2097151);
                let s = (((v << 12) >> shift) << 6) + pred;
                h2 = h1;
                h1 = s;
                let o16 = (s >> 6).clamp(-32768, 32767);
                let at = (o + i) * 4 + ch * 2;
                out[at..at + 2].copy_from_slice(&(o16 as i16).to_le_bytes());
            }
            hist[ch] = [h1, h2];
        }
        o += 28;
    }
    out
}

/// Decode DTK frames to interleaved little-endian 16-bit stereo PCM.
/// `max_frames` caps the frame count.
pub fn dtk_decode(data: &[u8], max_frames: Option<usize>) -> Vec<u8> {
    let mut nframes = data.len() / DTK_FRAME;
    if let Some(m) = max_frames {
        nframes = nframes.min(m);
    }
    let mut hist = [[0i64; 2]; 2];
    dtk_run(data, 0, nframes, &mut hist)
}

pub fn dtk_seconds(size: usize) -> f64 {
    ((size / DTK_FRAME) * 28) as f64 / DTK_RATE as f64
}

/// Frame count for `max_seconds` of DTK audio, as Python computes it.
fn dtk_frames_for(max_seconds: f64) -> Result<usize> {
    count_of(max_seconds * DTK_RATE as f64 / 28.0)
}

pub fn dtk_wav(data: &[u8], max_seconds: Option<f64>) -> Result<Vec<u8>> {
    let n = match max_seconds {
        None => None,
        Some(m) => Some(dtk_frames_for(m)?),
    };
    wav(&dtk_decode(data, n), DTK_RATE, 2)
}

/// Total size of the WAV [`dtk_wav`] writes for a stream of `size` bytes.
pub fn dtk_wav_size(size: usize, max_seconds: Option<f64>) -> Result<usize> {
    let mut n = size / DTK_FRAME;
    if let Some(m) = max_seconds {
        n = n.min(dtk_frames_for(m)?);
    }
    Ok(44 + n * 28 * 4)
}

/// Yields a DTK WAV progressively: the header, then decoded PCM in runs of
/// `chunk_frames` frames.
pub struct DtkWavStream<'a> {
    data: &'a [u8],
    nframes: usize,
    chunk_frames: usize,
    first: usize,
    hist: [[i64; 2]; 2],
    header_sent: bool,
}

impl Iterator for DtkWavStream<'_> {
    type Item = Result<Vec<u8>>;

    fn next(&mut self) -> Option<Self::Item> {
        if !self.header_sent {
            self.header_sent = true;
            return Some(wav_header(self.nframes * 28 * 4, DTK_RATE, 2));
        }
        if self.first >= self.nframes {
            return None;
        }
        let run = self.chunk_frames.min(self.nframes - self.first);
        let pcm = dtk_run(self.data, self.first, run, &mut self.hist);
        self.first += run;
        Some(Ok(pcm))
    }
}

/// Progressive DTK WAV. A `chunk_frames` of 0 is taken as 1 (Python would loop
/// forever on it).
pub fn dtk_wav_stream(
    data: &[u8],
    max_seconds: Option<f64>,
    chunk_frames: usize,
) -> Result<DtkWavStream<'_>> {
    let mut nframes = data.len() / DTK_FRAME;
    if let Some(m) = max_seconds {
        nframes = nframes.min(dtk_frames_for(m)?);
    }
    Ok(DtkWavStream {
        data,
        nframes,
        chunk_frames: chunk_frames.max(1),
        first: 0,
        hist: [[0, 0], [0, 0]],
        header_sent: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::music::dtkadpcm;

    fn sine(n: usize, rate: f64, hz: f64, amp: f64) -> Vec<i64> {
        (0..n)
            .map(|i| (amp * (2.0 * std::f64::consts::PI * hz * i as f64 / rate).sin()) as i64)
            .collect()
    }

    /// Python's `int(amp * math.sin(...))`, same arithmetic order.
    fn sine_i16(n: usize, hz: f64) -> Vec<i16> {
        sine(n, 48000.0, hz, 8000.0)
            .into_iter()
            .map(|v| v as i16)
            .collect()
    }

    #[test]
    fn dtk_roundtrip_matches_custom_music_encoder() {
        let n = 28 * 200;
        let left = sine_i16(n, 440.0);
        let right = sine_i16(n, 660.0);
        let adp = dtkadpcm::encode(&to32(&left), &to32(&right));
        let ours = dtk_decode(&adp, None);
        let theirs = dtkadpcm::decode(&adp);
        let got = le16s(&ours);
        let l2: Vec<i16> = theirs.iter().map(|p| p.0).collect();
        let r2: Vec<i16> = theirs.iter().map(|p| p.1).collect();
        let gl: Vec<i16> = got.iter().step_by(2).copied().collect();
        let gr: Vec<i16> = got.iter().skip(1).step_by(2).copied().collect();
        assert_eq!(&gl[..l2.len()], &l2[..]);
        assert_eq!(&gr[..r2.len()], &r2[..]);
        // decoded audio tracks the source within the codec's error
        let err: i64 = gl
            .iter()
            .zip(left.iter())
            .map(|(a, b)| (*a as i64 - *b as i64).abs())
            .sum();
        assert!((err as f64 / n as f64) < 200.0);
    }

    fn le16s(b: &[u8]) -> Vec<i16> {
        (0..b.len() / 2)
            .map(|k| i16::from_le_bytes([b[2 * k], b[2 * k + 1]]))
            .collect()
    }

    fn to32(v: &[i16]) -> Vec<i32> {
        v.iter().map(|&x| x as i32).collect()
    }

    #[test]
    fn dtk_stream_equals_whole() {
        let n = 28 * 3000;
        let adp = dtkadpcm::encode(&to32(&sine_i16(n, 440.0)), &to32(&sine_i16(n, 300.0)));
        let whole = dtk_wav(&adp, None).unwrap();
        let streamed: Vec<u8> = dtk_wav_stream(&adp, None, 97)
            .unwrap()
            .flat_map(|c| c.unwrap())
            .collect();
        assert_eq!(whole, streamed);
        assert_eq!(whole.len(), dtk_wav_size(adp.len(), None).unwrap());
    }

    #[test]
    fn dsp_header_rejects_garbage() {
        assert!(parse_header(&[0u8; HEADER_SIZE], 0).is_none());
        assert!(find_dsp_streams(&[0u8; 4096], 4, 256).is_empty());
        assert!(parse_header(&[0u8; 10], 0).is_none());
        assert!(parse_header(&[0u8; 100], 200).is_none());
    }

    #[test]
    fn wav_header_layout() {
        let w = wav(&[0u8; 20], 32000, 1).unwrap();
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(&w[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes([w[24], w[25], w[26], w[27]]), 32000);
        assert_eq!(w.len(), 44 + 20);
        assert!(wav_header(u32::MAX as usize, 48000, 2).is_err());
    }

    /// A DSP header for `count` samples with the given coefficients, followed
    /// by `frames` bytes of ADPCM data.
    fn dsp_blob(count: u32, coefs: [i16; 16], frames: &[u8]) -> Vec<u8> {
        let nc = count.div_ceil(14) * 16;
        let mut v = Vec::new();
        v.extend_from_slice(&count.to_be_bytes());
        v.extend_from_slice(&nc.to_be_bytes());
        v.extend_from_slice(&32000u32.to_be_bytes());
        v.extend_from_slice(&0u16.to_be_bytes());
        v.extend_from_slice(&0u16.to_be_bytes());
        v.extend_from_slice(&[0u8; 8]);
        v.extend_from_slice(&[0u8; 4]);
        for c in coefs {
            v.extend_from_slice(&c.to_be_bytes());
        }
        v.resize(HEADER_SIZE, 0);
        v.extend_from_slice(frames);
        v
    }

    #[test]
    fn dsp_decode_rejects_bad_predictor_without_panic() {
        let mut coefs = [0i16; 16];
        coefs[0] = 2048;
        // predictor index 8 needs coefficients 16 and 17, which do not exist
        let mut frames = vec![0x00u8; 8];
        frames[0] = 0x80;
        let blob = dsp_blob(14, coefs, &frames);
        let h = parse_header(&blob, 0).expect("header");
        assert!(decode(&h, &blob[HEADER_SIZE..], None).is_err());
        assert!(decode_stream(&blob, 0, None).is_err());
    }

    #[test]
    fn dsp_decode_silence_and_length() {
        let mut coefs = [0i16; 16];
        coefs[0] = 1000;
        let frames = vec![0u8; 8 * 4];
        let blob = dsp_blob(14 * 4, coefs, &frames);
        let (h, w) = decode_stream(&blob, 0, None).unwrap();
        assert_eq!(h.sample_count, 56);
        assert_eq!(w.len(), 44 + 56 * 2);
        assert_eq!(dsp_wav_size(&blob, 0, None).unwrap(), w.len());
        let streamed: Vec<u8> = dsp_wav_stream(&blob, 0, None, 1)
            .unwrap()
            .flat_map(|c| c.unwrap())
            .collect();
        assert_eq!(streamed, w);
    }

    #[test]
    fn negative_or_nan_seconds_are_errors() {
        let mut coefs = [0i16; 16];
        coefs[0] = 1000;
        let blob = dsp_blob(14, coefs, &[0u8; 8]);
        assert!(decode_stream(&blob, 0, Some(-1.0)).is_err());
        assert!(decode_stream(&blob, 0, Some(f64::NAN)).is_err());
        assert!(dtk_wav(&[0u8; 32], Some(-1.0)).is_err());
        assert!(dtk_wav_size(32, Some(f64::INFINITY)).is_err());
    }

    #[test]
    fn dtk_seconds_and_sizes() {
        assert_eq!(dtk_seconds(0), 0.0);
        assert_eq!(dtk_seconds(32 * 3000), 3000.0 * 28.0 / 48000.0);
        assert_eq!(dtk_wav_size(0, None).unwrap(), 44);
        assert_eq!(dtk_wav_size(32 * 10, None).unwrap(), 44 + 10 * 112);
    }

    #[test]
    fn header_seconds_and_data_size() {
        let h = DspHeader {
            sample_count: 32000,
            nibble_count: 0,
            sample_rate: 32000,
            loop_flag: 0,
            format: 0,
            loop_start: 0,
            loop_end: 0,
            coefs: [0; 16],
            pred_scale: 0,
            hist1: 0,
            hist2: 0,
        };
        assert_eq!(h.seconds(), 1.0);
        assert_eq!(h.data_size(), 0);
    }
}
