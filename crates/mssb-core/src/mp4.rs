//! Port of zzzzdat/mp4.py.
//!
//! A minimal MP4 (ISO base media) writer for Motion JPEG video and PCM audio.
//!
//! The HVQM4 helper leaves a movie as JPEG frames plus a WAV (see hvqm.py). With
//! ffmpeg on PATH those become a real H.264/AAC file; without it this module packs
//! the same frames into an MP4 unchanged, so the feature works on a machine that
//! has nothing installed. Nothing is re-encoded, which is why it is quick and
//! lossless - and also why the result is as big as the frames are, a bit over
//! 200 KB each at 640x480.
//!
//! The video sample entry is `jpeg` and the audio one is `sowt` (the little-endian
//! PCM16 a WAV already holds), both QuickTime codings that the ISO container
//! carries perfectly well; `qt  ` is in the compatible brands so a reader knows to
//! expect them. ffmpeg, VLC and the editors read this; a browser will not, since
//! none of them decode Motion JPEG.
//!
//! `mdat` is written first and streamed straight from the frame file, so a
//! 1.2 GB movie never has to be held in memory; the tables that point into it are
//! gathered as it goes and `moov` is appended once the offsets are known.
//!
//! The ffmpeg command line lives in hvqm.py, not here.

use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::cancel;

// the sample tables index into mdat with file offsets, so a movie past 4 GB
// needs the 64-bit flavour of the chunk offset box
const U32_MAX: u64 = 0xFFFF_FFFF;
const VIDEO_TIMESCALE: u32 = 1_000_000; // frame durations arrive as whole microseconds
const MOVIE_TIMESCALE: u32 = 1000;

/// A big-endian u32, or an error where Python's `struct.pack(">I")` would raise.
fn be32<T>(v: T) -> Result<[u8; 4]>
where
    u32: TryFrom<T>,
{
    Ok(u32::try_from(v)
        .map_err(|_| anyhow::anyhow!("value does not fit in 32 bits"))?
        .to_be_bytes())
}

/// A big-endian u16, or an error where Python's `struct.pack(">H")` would raise.
fn be16(v: u32) -> Result<[u8; 2]> {
    Ok(u16::try_from(v)
        .map_err(|_| anyhow::anyhow!("value does not fit in 16 bits"))?
        .to_be_bytes())
}

/// Concatenate the parts, like Python's `b"".join(parts)`.
fn join(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(parts.iter().map(|p| p.len()).sum());
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Result<Vec<u8>> {
    let size = be32(body.len() as u64 + 8)?;
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend_from_slice(&size);
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    Ok(out)
}

fn full(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Result<Vec<u8>> {
    let mut inner = Vec::with_capacity(body.len() + 4);
    inner.push(version);
    inner.extend_from_slice(&flags.to_be_bytes()[1..]);
    inner.extend_from_slice(body);
    boxed(kind, &inner)
}

/// The sample tables for one track, filled in as mdat is written.
struct Track {
    timescale: u32,
    /// (sample size, count) per run of equal sizes. Audio is one sample per PCM
    /// frame, so a run-length form keeps a long movie's table small.
    runs: Vec<(u64, u64)>,
    /// Total samples: the sum of the run counts.
    samples: u64,
    /// (file offset, sample count) per chunk.
    chunks: Vec<(u64, u64)>,
}

impl Track {
    fn new(timescale: u32) -> Track {
        Track {
            timescale,
            runs: Vec::new(),
            samples: 0,
            chunks: Vec::new(),
        }
    }

    fn push_size(&mut self, size: u64, n: u64) {
        if n == 0 {
            return;
        }
        match self.runs.last_mut() {
            Some(last) if last.0 == size => last.1 += n,
            _ => self.runs.push((size, n)),
        }
        self.samples += n;
    }

    fn add_chunk(&mut self, offset: u64, sizes: &[u64]) {
        if sizes.is_empty() {
            return;
        }
        self.chunks.push((offset, sizes.len() as u64));
        for &s in sizes {
            self.push_size(s, 1);
        }
    }

    /// `add_chunk(offset, [size] * n)` without building the list.
    fn add_uniform_chunk(&mut self, offset: u64, size: u64, n: u64) {
        if n == 0 {
            return;
        }
        self.chunks.push((offset, n));
        self.push_size(size, n);
    }

    /// One entry per run of chunks holding the same number of samples.
    fn stsc(&self) -> Result<Vec<u8>> {
        let mut runs: Vec<(u64, u64)> = Vec::new();
        for (i, &(_off, n)) in self.chunks.iter().enumerate() {
            match runs.last() {
                Some(last) if last.1 == n => {}
                _ => runs.push((i as u64 + 1, n)),
            }
        }
        let mut body = Vec::with_capacity(4 + runs.len() * 12);
        body.extend_from_slice(&be32(runs.len() as u64)?);
        for (a, b) in runs {
            body.extend_from_slice(&be32(a)?);
            body.extend_from_slice(&be32(b)?);
            body.extend_from_slice(&be32(1u32)?);
        }
        full(b"stsc", 0, 0, &body)
    }

    fn stsz(&self) -> Result<Vec<u8>> {
        if self.runs.len() == 1 {
            // every sample the same size: one number stands for all of them
            let mut body = Vec::with_capacity(8);
            body.extend_from_slice(&be32(self.runs[0].0)?);
            body.extend_from_slice(&be32(self.samples)?);
            return full(b"stsz", 0, 0, &body);
        }
        let mut body = Vec::new();
        body.extend_from_slice(&be32(0u32)?);
        body.extend_from_slice(&be32(self.samples)?);
        for &(size, n) in &self.runs {
            let s = be32(size)?;
            for _ in 0..n {
                body.extend_from_slice(&s);
            }
        }
        full(b"stsz", 0, 0, &body)
    }

    fn stco(&self) -> Result<Vec<u8>> {
        let wide = self
            .chunks
            .iter()
            .map(|c| c.0)
            .max()
            .is_some_and(|m| m > U32_MAX);
        let mut body = Vec::with_capacity(4 + self.chunks.len() * 8);
        body.extend_from_slice(&be32(self.chunks.len() as u64)?);
        if wide {
            for &(o, _n) in &self.chunks {
                body.extend_from_slice(&o.to_be_bytes());
            }
            full(b"co64", 0, 0, &body)
        } else {
            for &(o, _n) in &self.chunks {
                body.extend_from_slice(&be32(o)?);
            }
            full(b"stco", 0, 0, &body)
        }
    }
}

fn ftyp() -> Result<Vec<u8>> {
    boxed(
        b"ftyp",
        &join(&[
            b"isom",
            &be32(0x200u32)?,
            b"isom",
            b"iso2",
            b"mp41",
            b"qt  ",
        ]),
    )
}

fn visual_entry(width: u32, height: u32) -> Result<Vec<u8>> {
    let name = b"Motion JPEG";
    let mut body = Vec::new();
    body.extend_from_slice(&[0u8; 6]); // reserved
    body.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    body.extend_from_slice(&[0u8; 16]); // pre_defined / reserved
    body.extend_from_slice(&be16(width)?);
    body.extend_from_slice(&be16(height)?);
    body.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // 72 dpi
    body.extend_from_slice(&0x0048_0000u32.to_be_bytes());
    body.extend_from_slice(&[0u8; 4]);
    body.extend_from_slice(&1u16.to_be_bytes()); // frame_count
    body.push(name.len() as u8);
    body.extend_from_slice(name);
    body.resize(body.len() + (31 - name.len()), 0);
    body.extend_from_slice(&0x0018u16.to_be_bytes()); // depth
    body.extend_from_slice(&(-1i16).to_be_bytes()); // pre_defined
    boxed(b"jpeg", &body)
}

fn audio_entry(channels: u16, rate: u32, bits: u16) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    body.extend_from_slice(&[0u8; 6]);
    body.extend_from_slice(&1u16.to_be_bytes());
    body.extend_from_slice(&0u16.to_be_bytes()); // version
    body.extend_from_slice(&0u16.to_be_bytes()); // revision
    body.extend_from_slice(&0u32.to_be_bytes()); // vendor
    body.extend_from_slice(&channels.to_be_bytes());
    body.extend_from_slice(&bits.to_be_bytes());
    body.extend_from_slice(&0u16.to_be_bytes()); // compression_id
    body.extend_from_slice(&0u16.to_be_bytes()); // packet_size
    body.extend_from_slice(&be32(u64::from(rate) << 16)?); // 16.16 fixed
    boxed(b"sowt", &body)
}

fn stbl(entry: &[u8], t: &Track, stts: &[u8]) -> Result<Vec<u8>> {
    let stsd = full(b"stsd", 0, 0, &join(&[&be32(1u32)?, entry]))?;
    boxed(
        b"stbl",
        &join(&[&stsd, stts, &t.stsc()?, &t.stsz()?, &t.stco()?]),
    )
}

fn mdia(
    t: &Track,
    handler: &[u8; 4],
    name: &[u8],
    duration: u64,
    header: &[u8],
    stbl: &[u8],
) -> Result<Vec<u8>> {
    let mut mdhd_body = Vec::with_capacity(20);
    mdhd_body.extend_from_slice(&be32(0u32)?);
    mdhd_body.extend_from_slice(&be32(0u32)?);
    mdhd_body.extend_from_slice(&be32(t.timescale)?);
    mdhd_body.extend_from_slice(&be32(duration)?);
    mdhd_body.extend_from_slice(&0x55C4u16.to_be_bytes());
    mdhd_body.extend_from_slice(&0u16.to_be_bytes());
    let mdhd = full(b"mdhd", 0, 0, &mdhd_body)?;

    let mut hdlr_body = Vec::new();
    hdlr_body.extend_from_slice(&be32(0u32)?);
    hdlr_body.extend_from_slice(handler);
    hdlr_body.extend_from_slice(&[0u8; 12]);
    hdlr_body.extend_from_slice(name);
    hdlr_body.push(0);
    let hdlr = full(b"hdlr", 0, 0, &hdlr_body)?;

    let url = full(b"url ", 0, 1, &[])?;
    let dref = full(b"dref", 0, 0, &join(&[&be32(1u32)?, &url]))?;
    let dinf = boxed(b"dinf", &dref)?;
    let minf = boxed(b"minf", &join(&[header, &dinf, stbl]))?;
    boxed(b"mdia", &join(&[&mdhd, &hdlr, &minf]))
}

/// The 3x3 transformation matrix every movie and track header carries.
fn unity() -> Vec<u8> {
    let vals: [i32; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000];
    vals.iter().flat_map(|v| v.to_be_bytes()).collect()
}

fn trak(
    track_id: u32,
    movie_duration: u64,
    mdia: &[u8],
    width: u32,
    height: u32,
) -> Result<Vec<u8>> {
    // the volume is 1.0 for a track with sound, and 0 for the picture one
    let volume: i16 = if width != 0 { 0 } else { 0x0100 };
    let mut body = Vec::new();
    body.extend_from_slice(&be32(0u32)?);
    body.extend_from_slice(&be32(0u32)?);
    body.extend_from_slice(&be32(track_id)?);
    body.extend_from_slice(&be32(0u32)?);
    body.extend_from_slice(&be32(movie_duration)?);
    body.extend_from_slice(&[0u8; 8]);
    body.extend_from_slice(&0i16.to_be_bytes()); // layer
    body.extend_from_slice(&0i16.to_be_bytes()); // alternate_group
    body.extend_from_slice(&volume.to_be_bytes());
    body.extend_from_slice(&0i16.to_be_bytes());
    body.extend_from_slice(&unity());
    body.extend_from_slice(&be32(u64::from(width) << 16)?);
    body.extend_from_slice(&be32(u64::from(height) << 16)?);
    let tkhd = full(b"tkhd", 0, 7, &body)?; // enabled, in movie, in preview
    boxed(b"trak", &join(&[&tkhd, mdia]))
}

/// The layout of a PCM WAV: where its data starts, and the fmt fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavPcm {
    /// File offset of the first data byte.
    pub data_offset: u64,
    /// Size of the data chunk as the header says, not clipped to the file.
    pub data_size: u64,
    pub channels: u16,
    pub rate: u32,
    pub bits: u16,
}

/// Read up to `n` bytes, fewer only at end of file (Python's `f.read(n)`).
fn read_up_to<R: Read>(r: &mut R, n: u64) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    r.by_ref().take(n).read_to_end(&mut buf)?;
    Ok(buf)
}

/// The data offset, data size, channels, sample rate and bits of a PCM WAV.
pub fn wav_pcm(path: &Path) -> Result<WavPcm> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut f = File::open(path)?;
    if read_up_to(&mut f, 4)? != b"RIFF" {
        bail!("{name} is not a WAV");
    }
    // the 4-byte size, then WAVE: read(8)[4:] in the Python
    let head = read_up_to(&mut f, 8)?;
    if head.len() != 8 || head[4..] != *b"WAVE" {
        bail!("{name} is not a WAV");
    }
    let mut channels = 0u16;
    let mut rate = 0u32;
    let mut bits = 0u16;
    loop {
        let head = read_up_to(&mut f, 8)?;
        if head.len() < 8 {
            bail!("{name} has no data chunk");
        }
        let kind = [head[0], head[1], head[2], head[3]];
        let size = u64::from(u32::from_le_bytes([head[4], head[5], head[6], head[7]]));
        if &kind == b"fmt " {
            // the fmt chunk is read as its declared size; no pad byte is skipped
            let fmt = read_up_to(&mut f, size)?;
            if fmt.len() < 8 {
                bail!("{name}: fmt chunk too short");
            }
            channels = u16::from_le_bytes([fmt[2], fmt[3]]);
            rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
            if fmt.len() < 16 {
                bail!("{name}: fmt chunk too short");
            }
            bits = u16::from_le_bytes([fmt[14], fmt[15]]);
        } else if &kind == b"data" {
            let data_offset = f.stream_position()?;
            return Ok(WavPcm {
                data_offset,
                data_size: size,
                channels,
                rate,
                bits,
            });
        } else {
            // an odd-sized chunk is padded to an even length
            let skip = i64::try_from(size + (size & 1)).context("chunk too large to skip")?;
            f.seek(SeekFrom::Current(skip))?;
        }
    }
}

/// Buffered output that keeps its own position, so `mdat` can be patched later.
struct Out {
    w: BufWriter<File>,
    pos: u64,
}

impl Out {
    fn put(&mut self, data: &[u8]) -> Result<()> {
        self.w.write_all(data)?;
        self.pos += data.len() as u64;
        Ok(())
    }

    fn seek_to(&mut self, pos: u64) -> Result<()> {
        self.w.seek(SeekFrom::Start(pos))?;
        self.pos = pos;
        Ok(())
    }
}

/// Mux `index` frames of `frames_path` and the PCM of `wav_path` into `dest`.
///
/// `index` is (offset, size) per frame in display order, as frames.idx holds
/// it. Video and audio are interleaved a second at a time so the file plays
/// without seeking around. `progress`, when given, is called with (frames done,
/// frames total) after each second of video.
#[allow(clippy::too_many_arguments)]
pub fn write(
    dest: &Path,
    frames_path: &Path,
    index: &[(u64, u64)],
    usec_per_frame: u64,
    width: u32,
    height: u32,
    wav_path: &Path,
    mut progress: Option<&mut dyn FnMut(usize, usize)>,
) -> Result<PathBuf> {
    let wav = wav_pcm(wav_path)?;
    let block = u64::from(wav.channels) * u64::from(wav.bits) / 8; // bytes per PCM frame
    let total_pcm = wav.data_size.checked_div(block).unwrap_or(0);
    if usec_per_frame == 0 {
        bail!("usec_per_frame is 0");
    }
    // a second of video
    let per_chunk = ((1_000_000.0 / usec_per_frame as f64)
        .round_ties_even()
        .max(1.0)) as usize;
    let mut vid = Track::new(VIDEO_TIMESCALE);
    let mut aud = Track::new(if wav.rate != 0 { wav.rate } else { 1 });

    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut out = Out {
        w: BufWriter::new(File::create(dest)?),
        pos: 0,
    };
    let mut fr = File::open(frames_path)?;
    let mut wf = File::open(wav_path)?;

    out.put(&ftyp()?)?;
    let mdat_at = out.pos;
    // the size is not known until the samples are in, so reserve the 64-bit
    // form and come back for it
    let mut mdat_head = Vec::with_capacity(16);
    mdat_head.extend_from_slice(&1u32.to_be_bytes());
    mdat_head.extend_from_slice(b"mdat");
    mdat_head.extend_from_slice(&0u64.to_be_bytes());
    out.put(&mdat_head)?;
    wf.seek(SeekFrom::Start(wav.data_offset))?;
    let mut audio_left = wav.data_size;
    let mut done = 0usize;
    for group in index.chunks(per_chunk) {
        cancel::check()?;
        let offset = out.pos;
        let mut sizes = Vec::with_capacity(group.len());
        for &(off, size) in group {
            fr.seek(SeekFrom::Start(off))?;
            let data = read_up_to(&mut fr, size)?;
            out.put(&data)?;
            sizes.push(size);
        }
        vid.add_chunk(offset, &sizes);
        // the audio that plays under those frames, to the nearest PCM frame
        let samples = group.len() as u128 * u128::from(usec_per_frame) * u128::from(wav.rate);
        let pcm_frames = (samples as f64 / 1_000_000.0).round_ties_even();
        let want = u128::from(block)
            .saturating_mul(pcm_frames as u128)
            .min(u128::from(audio_left)) as u64;
        if want > 0 {
            let offset = out.pos;
            let data = read_up_to(&mut wf, want)?;
            out.put(&data)?;
            audio_left -= want;
            aud.add_uniform_chunk(offset, block, want / block);
        }
        done = (done + group.len()).min(index.len());
        if let Some(cb) = progress.as_deref_mut() {
            cb(done, index.len());
        }
    }
    if audio_left > 0 {
        // a tail longer than the video
        if block == 0 {
            bail!("PCM frame size is 0");
        }
        let offset = out.pos;
        let data = read_up_to(&mut wf, audio_left)?;
        out.put(&data)?;
        aud.add_uniform_chunk(offset, block, audio_left / block);
    }
    let end = out.pos;
    out.seek_to(mdat_at + 8)?;
    out.put(&(end - mdat_at).to_be_bytes())?;
    out.seek_to(end)?;

    let vdur = (index.len() as u64)
        .checked_mul(usec_per_frame)
        .context("movie duration overflows")?;
    let video_secs = vdur as f64 / f64::from(VIDEO_TIMESCALE);
    let audio_secs = if wav.rate != 0 {
        total_pcm as f64 / f64::from(wav.rate)
    } else {
        0.0
    };
    let seconds = if audio_secs > video_secs {
        audio_secs
    } else {
        video_secs
    };
    let movie_dur = (seconds * f64::from(MOVIE_TIMESCALE)).round_ties_even() as u64;

    let mut mvhd_body = Vec::new();
    mvhd_body.extend_from_slice(&be32(0u32)?);
    mvhd_body.extend_from_slice(&be32(0u32)?);
    mvhd_body.extend_from_slice(&be32(MOVIE_TIMESCALE)?);
    mvhd_body.extend_from_slice(&be32(movie_dur)?);
    mvhd_body.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
    mvhd_body.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
    mvhd_body.extend_from_slice(&0u16.to_be_bytes());
    mvhd_body.extend_from_slice(&[0u8; 8]);
    mvhd_body.extend_from_slice(&unity());
    mvhd_body.extend_from_slice(&[0u8; 24]);
    mvhd_body.extend_from_slice(&be32(3u32)?);
    let mvhd = full(b"mvhd", 0, 0, &mvhd_body)?;

    let vstts = full(
        b"stts",
        0,
        0,
        &join(&[
            &be32(1u32)?,
            &be32(index.len() as u64)?,
            &be32(usec_per_frame)?,
        ]),
    )?;
    let astts = full(
        b"stts",
        0,
        0,
        &join(&[&be32(1u32)?, &be32(aud.samples)?, &be32(1u32)?]),
    )?;

    let vmhd = full(b"vmhd", 0, 1, &[0u8; 8])?;
    let vmdia = mdia(
        &vid,
        b"vide",
        b"Video",
        vdur,
        &vmhd,
        &stbl(&visual_entry(width, height)?, &vid, &vstts)?,
    )?;
    let mut traks = vec![trak(1, movie_dur, &vmdia, width, height)?];
    if aud.samples > 0 {
        let smhd = boxed(b"smhd", &[0u8; 8])?;
        let amdia = mdia(
            &aud,
            b"soun",
            b"Sound",
            aud.samples,
            &smhd,
            &stbl(
                &audio_entry(wav.channels, wav.rate, wav.bits)?,
                &aud,
                &astts,
            )?,
        )?;
        traks.push(trak(2, movie_dur, &amdia, 0, 0)?);
    }
    let mut moov_body = mvhd;
    for t in &traks {
        moov_body.extend_from_slice(t);
    }
    out.put(&boxed(b"moov", &moov_body)?)?;
    out.w.flush()?;
    Ok(dest.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::process;

    fn tmp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mssb-mp4-{}-{}", process::id(), name));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    const USEC: u64 = 33333;

    /// A 16-bit PCM WAV with a 16-byte fmt chunk, as the `wave` module writes it.
    fn wav_bytes(channels: u16, rate: u32, pcm: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&((36 + pcm.len()) as u32).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
        out.extend_from_slice(&(channels * 2).to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        out.extend_from_slice(pcm);
        out
    }

    struct Movie {
        frames: Vec<u8>,
        index: Vec<(u64, u64)>,
        wav: Vec<u8>,
    }

    /// A decoded-movie folder in the shape the helper leaves behind.
    fn movie_data(frames: usize, rate: u32, channels: u16, seconds: Option<f64>) -> Movie {
        let mut index = Vec::new();
        let mut blob = Vec::new();
        for n in 0..frames {
            let mut jpg = vec![0xFF, 0xD8];
            jpg.extend(std::iter::repeat_n(n as u8, 10 + n));
            jpg.extend_from_slice(&[0xFF, 0xD9]);
            index.push((blob.len() as u64, jpg.len() as u64));
            blob.extend_from_slice(&jpg);
        }
        let secs = seconds.unwrap_or(frames as f64 * USEC as f64 / 1e6);
        let n_samples = (secs * f64::from(rate)).round_ties_even() as usize;
        let pcm: Vec<u8> = (0..n_samples * usize::from(channels) * 2)
            .map(|i| ((i * 7) % 251) as u8)
            .collect();
        Movie {
            frames: blob,
            index,
            wav: wav_bytes(channels, rate, &pcm),
        }
    }

    type Boxes = HashMap<[u8; 4], Vec<(usize, usize)>>;

    /// Every box as {type: [(payload start, box end)]}, checking the sizes chain.
    fn boxes(data: &[u8], start: usize, end: usize, out: &mut Boxes) {
        let mut pos = start;
        while pos < end {
            let size32 = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap());
            let kind: [u8; 4] = data[pos + 4..pos + 8].try_into().unwrap();
            let mut size = u64::from(size32);
            let mut body = pos + 8;
            if size32 == 1 {
                size = u64::from_be_bytes(data[pos + 8..pos + 16].try_into().unwrap());
                body = pos + 16;
            }
            assert!(
                8 <= size && pos as u64 + size <= end as u64,
                "{kind:?} of {size} at {pos} overruns {end}"
            );
            let box_end = pos + size as usize;
            out.entry(kind).or_default().push((body, box_end));
            if matches!(
                &kind,
                b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"dinf"
            ) {
                boxes(data, body, box_end, out);
            }
            pos = box_end;
        }
        assert_eq!(pos, end);
    }

    fn be_u32(data: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(data[at..at + 4].try_into().unwrap())
    }

    /// (offset, size) per sample, resolved the way a player resolves them.
    fn samples(
        data: &[u8],
        stsz_at: usize,
        stsc_at: usize,
        stco_at: usize,
        wide: bool,
    ) -> Vec<(usize, usize)> {
        let sample_size = be_u32(data, stsz_at + 4) as usize;
        let count = be_u32(data, stsz_at + 8) as usize;
        let sizes: Vec<usize> = if sample_size != 0 {
            vec![sample_size; count]
        } else {
            (0..count)
                .map(|i| be_u32(data, stsz_at + 12 + i * 4) as usize)
                .collect()
        };
        let n = be_u32(data, stsc_at + 4) as usize;
        let runs: Vec<(usize, usize)> = (0..n)
            .map(|i| {
                let at = stsc_at + 8 + i * 12;
                (be_u32(data, at) as usize, be_u32(data, at + 4) as usize)
            })
            .collect();
        let n = be_u32(data, stco_at + 4) as usize;
        let offs: Vec<usize> = (0..n)
            .map(|i| {
                if wide {
                    let at = stco_at + 8 + i * 8;
                    u64::from_be_bytes(data[at..at + 8].try_into().unwrap()) as usize
                } else {
                    be_u32(data, stco_at + 8 + i * 4) as usize
                }
            })
            .collect();
        let mut per = Vec::new();
        for (i, &(first, spc)) in runs.iter().enumerate() {
            let last = if i + 1 < runs.len() {
                runs[i + 1].0 - 1
            } else {
                offs.len()
            };
            for _ in first..=last {
                per.push(spc);
            }
        }
        assert_eq!(per.len(), offs.len());
        assert_eq!(per.iter().sum::<usize>(), count);
        let mut out = Vec::new();
        let mut si = 0;
        for (ci, &spc) in per.iter().enumerate() {
            let mut o = offs[ci];
            for _ in 0..spc {
                out.push((o, sizes[si]));
                o += sizes[si];
                si += 1;
            }
        }
        out
    }

    /// Mux a movie into a file and read the bytes back.
    fn mux(name: &str, m: &Movie, width: u32, height: u32) -> (PathBuf, Vec<u8>) {
        let d = tmp_dir(name);
        let frames_path = d.join("frames.mjpg");
        let wav_path = d.join("audio.wav");
        fs::write(&frames_path, &m.frames).unwrap();
        fs::write(&wav_path, &m.wav).unwrap();
        let dest = d.join("out.mp4");
        write(
            &dest,
            &frames_path,
            &m.index,
            USEC,
            width,
            height,
            &wav_path,
            None,
        )
        .unwrap();
        let data = fs::read(&dest).unwrap();
        (d, data)
    }

    fn tables(data: &[u8]) -> (Boxes, bool) {
        let mut b = HashMap::new();
        boxes(data, 0, data.len(), &mut b);
        let wide = b.contains_key(b"co64");
        (b, wide)
    }

    #[test]
    fn every_frame_and_pcm_byte_survives() {
        // The muxer re-wraps, it does not re-encode: what comes out has to be the
        // frames and the PCM exactly as they went in.
        let m = movie_data(7, 8000, 2, None);
        let (d, data) = mux("survives", &m, 64, 48);
        let (b, wide) = tables(&data);
        assert_eq!(&data[8..12], b"isom");
        let stco = b.get(b"stco").or(b.get(b"co64")).unwrap();
        let vs = samples(&data, b[b"stsz"][0].0, b[b"stsc"][0].0, stco[0].0, wide);
        let aud = samples(&data, b[b"stsz"][1].0, b[b"stsc"][1].0, stco[1].0, wide);

        let got: Vec<&[u8]> = vs.iter().map(|&(o, n)| &data[o..o + n]).collect();
        let want: Vec<&[u8]> = m
            .index
            .iter()
            .map(|&(o, n)| &m.frames[o as usize..(o + n) as usize])
            .collect();
        assert_eq!(got, want);

        let info = wav_pcm(&d.join("audio.wav")).unwrap();
        let pcm = &m.wav[info.data_offset as usize..(info.data_offset + info.data_size) as usize];
        let got_pcm: Vec<u8> = aud
            .iter()
            .flat_map(|&(o, n)| data[o..o + n].to_vec())
            .collect();
        assert_eq!(got_pcm, pcm);

        // and every sample has to lie inside mdat, or a player reads garbage
        let (lo, hi) = b[b"mdat"][0];
        assert!(vs
            .iter()
            .chain(aud.iter())
            .all(|&(o, n)| lo <= o && o + n <= hi));
    }

    #[test]
    fn codings_and_timing() {
        let m = movie_data(7, 8000, 2, None);
        let (_d, data) = mux("timing", &m, 64, 48);
        let (b, _wide) = tables(&data);
        let codings: Vec<[u8; 4]> = b[b"stsd"]
            .iter()
            .map(|&(at, _e)| data[at + 12..at + 16].try_into().unwrap())
            .collect();
        assert_eq!(codings, vec![*b"jpeg", *b"sowt"]);
        // video: one stts run of every frame, at the microsecond the decoder reported
        let count = be_u32(&data, b[b"stts"][0].0 + 8);
        let delta = be_u32(&data, b[b"stts"][0].0 + 12);
        assert_eq!((count as usize, u64::from(delta)), (m.index.len(), USEC));
        assert_eq!(be_u32(&data, b[b"mdhd"][0].0 + 12), VIDEO_TIMESCALE);
        // audio: one PCM frame per sample, so the timescale is the sample rate
        assert_eq!(be_u32(&data, b[b"mdhd"][1].0 + 12), 8000);
        assert_eq!(be_u32(&data, b[b"stts"][1].0 + 12), 1);
    }

    #[test]
    fn audio_longer_than_the_video_is_not_cut() {
        // The decoded WAV can run past the last frame; dropping the tail would lose
        // real audio, so it goes into a final chunk of its own.
        let m = movie_data(3, 8000, 2, Some(2.0));
        let (d, data) = mux("long_audio", &m, 64, 48);
        let (b, wide) = tables(&data);
        let stco = b.get(b"stco").or(b.get(b"co64")).unwrap();
        let aud = samples(&data, b[b"stsz"][1].0, b[b"stsc"][1].0, stco[1].0, wide);
        let info = wav_pcm(&d.join("audio.wav")).unwrap();
        assert_eq!(
            aud.iter().map(|&(_o, n)| n as u64).sum::<u64>(),
            info.data_size
        );
        let got: Vec<u8> = aud
            .iter()
            .flat_map(|&(o, n)| data[o..o + n].to_vec())
            .collect();
        let pcm = &m.wav[info.data_offset as usize..(info.data_offset + info.data_size) as usize];
        assert_eq!(got, pcm);
    }

    #[test]
    fn silent_movie_still_writes_one_track() {
        let m = movie_data(7, 8000, 2, Some(0.0));
        let (_d, data) = mux("silent", &m, 64, 48);
        let (b, _wide) = tables(&data);
        assert_eq!(b[b"trak"].len(), 1);
        assert_eq!(&data[b[b"stsd"][0].0 + 12..b[b"stsd"][0].0 + 16], b"jpeg");
    }

    #[test]
    fn non_wav_is_an_error() {
        let d = tmp_dir("not_wav");
        let p = d.join("x.wav");
        fs::write(&p, b"RIFX0000WAVE").unwrap();
        assert!(wav_pcm(&p).is_err());
        fs::write(&p, b"RIFF0000WAVEfmt ").unwrap();
        assert!(wav_pcm(&p).is_err());
    }

    #[test]
    fn chunk_offsets_past_4gb_use_co64() {
        // no test file holds a movie past 4 GB, so check the box here
        let mut t = Track::new(VIDEO_TIMESCALE);
        t.add_chunk(0x1_0000_0010, &[5, 5]);
        let b = t.stco().unwrap();
        assert_eq!(&b[4..8], b"co64");
        assert_eq!(be_u32(&b, 12), 1); // entry count
        assert_eq!(&b[16..24], &0x1_0000_0010u64.to_be_bytes());
        let mut small = Track::new(VIDEO_TIMESCALE);
        small.add_chunk(0x10, &[5]);
        assert_eq!(&small.stco().unwrap()[4..8], b"stco");
    }
}
