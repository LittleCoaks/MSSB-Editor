//! Port of mssb-dtk libs/HVQM4/src/hvqm4dec.c (replaces native/hvqm4 and hvqm.py's helper).
//! Mario Superstar Baseball disc and archive code, shared by MSSB Editor and the `mssbtool` command line.
//!
//! The picture decode (I, P and B pictures, the Huffman trees, the block modes and the
//! motion compensation) follows the game's own decoder as decompiled in mssb-dtk. The
//! container (header, blocks, frame headers) and the audio follow the vendored Tilka
//! decoder (native/hvqm4/h4m_decoder.c), which the helper used. Pictures go out as YUV
//! 4:2:0 and RGB, with the same BT.601 conversion as the helper's emit_frame.
//!
//! Rules for this file: no panics on bad data. Reads past the end of a stream return 0,
//! writes past the end of a picture are dropped, and a bad container is an error.

use anyhow::{bail, Result};

/// Frame types in the frame header (the second u16).
const I_FRAME: u16 = 0x10;
const P_FRAME: u16 = 0x20;
const B_FRAME: u16 = 0x30;

/// Version magic at the start of the file.
const MAGIC_13: &[u8; 16] = b"HVQM4 1.3\0\0\0\0\0\0\0";
const MAGIC_15: &[u8; 16] = b"HVQM4 1.5\0\0\0\0\0\0\0";

/// Size of the file header; blocks start right after it.
const HEADER_SIZE: usize = 0x44;

/// IMA ADPCM step size table and step index adjustments (Tilka's audio decoder).
const IMA_STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];
const IMA_INDEX: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

/// `lbl_80328FA0` in the decomp: (0x1000 / (n * 16)) << 4 for n in 1..16, 0 for n = 0.
const WEIGHT_SCALE: [i32; 16] = {
    let mut t = [0i32; 16];
    let mut i = 1;
    while i < 16 {
        t[i] = ((0x1000 / (i * 16)) as i32) << 4;
        i += 1;
    }
    t
};

/// `lbl_80328FE0` in the decomp: 0x1000 / n for n in 1..512, 0 for n = 0. Used with a
/// block range (max - min) as the index.
const RECIP: [i32; 512] = {
    let mut t = [0i32; 512];
    let mut i = 1;
    while i < 512 {
        t[i] = (0x1000 / i) as i32;
        i += 1;
    }
    t
};

/// Mode transition table of the tag reader, indexed [bit * 3 + state] (decomp lbl_800E82D8).
const TRANSITIONS: [i32; 6] = [1, 2, 0, 2, 0, 1];

/// The decomp's clamp table `lbl_80328DA0`: index i gives clamp(i - 128, 0, 255).
fn tbl(index: i32) -> u8 {
    (index - 128).clamp(0, 255) as u8
}

/// Reads a byte of a slice, or 0 past its end.
fn byte(data: &[u8], index: usize) -> u8 {
    data.get(index).copied().unwrap_or(0)
}

/// Reads a big-endian u32, or 0 bytes past the end.
fn be32(data: &[u8], index: usize) -> u32 {
    ((byte(data, index) as u32) << 24)
        | ((byte(data, index + 1) as u32) << 16)
        | ((byte(data, index + 2) as u32) << 8)
        | (byte(data, index + 3) as u32)
}

/// Reads a big-endian u16, or 0 bytes past the end.
fn be16(data: &[u8], index: usize) -> u16 {
    ((byte(data, index) as u16) << 8) | (byte(data, index + 1) as u16)
}

/// Writes one byte of a picture. Out-of-range writes are dropped.
fn put(buf: &mut [u8], index: isize, value: u8) {
    if let Ok(i) = usize::try_from(index) {
        if let Some(slot) = buf.get_mut(i) {
            *slot = value;
        }
    }
}

/// Reads one byte of a picture. Out-of-range reads return 0.
fn px(buf: &[u8], index: isize) -> u8 {
    match usize::try_from(index) {
        Ok(i) => buf.get(i).copied().unwrap_or(0),
        Err(_) => 0,
    }
}

/// True when every sample of a `w` by `h` block at `off`, with row distance `stride`, lies
/// inside `buf`. When it does, the block can be read or written without a check per sample.
fn span_in(buf: &[u8], off: isize, stride: isize, w: usize, h: usize) -> bool {
    if off < 0 || stride < 0 || w == 0 || h == 0 {
        return false;
    }
    let last = off as usize + (h - 1) * stride as usize + (w - 1);
    last < buf.len()
}

/// Reads the 5 by 5 samples at `off` (row distance `stride`) of a picture, with `px`
/// semantics: samples past the picture are 0.
fn window5(src: &[u8], off: isize, stride: isize) -> [[u8; 5]; 5] {
    let mut win = [[0u8; 5]; 5];
    if span_in(src, off, stride, 5, 5) {
        let (o, st) = (off as usize, stride as usize);
        for (r, row) in win.iter_mut().enumerate() {
            row.copy_from_slice(&src[o + r * st..o + r * st + 5]);
        }
    } else {
        for (r, row) in win.iter_mut().enumerate() {
            for (c, v) in row.iter_mut().enumerate() {
                *v = px(src, off + r as isize * stride + c as isize);
            }
        }
    }
    win
}

/// Gathers the 16 samples of a 4 by 4 block at `off`, with the given row and column
/// distances, with `px` semantics.
fn gather4(buf: &[u8], off: isize, row_step: isize, col_step: isize) -> [u8; 16] {
    let mut out = [0u8; 16];
    if off >= 0 && row_step >= 0 && col_step >= 0 {
        let last = off as usize + 3 * row_step as usize + 3 * col_step as usize;
        if last < buf.len() {
            let (o, rs, cs) = (off as usize, row_step as usize, col_step as usize);
            for r in 0..4 {
                for c in 0..4 {
                    out[r * 4 + c] = buf[o + r * rs + c * cs];
                }
            }
            return out;
        }
    }
    for r in 0..4isize {
        for c in 0..4isize {
            out[(r * 4 + c) as usize] = px(buf, off + r * row_step + c * col_step);
        }
    }
    out
}

/// Writes a 4 by 4 block of a picture from a row-major array. Samples past the picture are
/// dropped.
fn put4(out: &mut [u8], dst: isize, stride: isize, block: &[u8; 16]) {
    if span_in(out, dst, stride, 4, 4) {
        let (o, st) = (dst as usize, stride as usize);
        for (r, row) in block.as_chunks::<4>().0.iter().enumerate() {
            out[o + r * st..o + r * st + 4].copy_from_slice(row);
        }
        return;
    }
    for r in 0..4isize {
        for c in 0..4isize {
            put(out, dst + r * stride + c, block[(r * 4 + c) as usize]);
        }
    }
}

/// Sets the mode byte of a cell. Out-of-range writes are dropped.
fn set_mode(plane: &mut Plane, index: usize, mode: u8) {
    if let Some(cell) = plane.cells.get_mut(index) {
        cell.mode = mode;
    }
}

/// The cell at an index, or the zero cell past the end.
fn cell_at(plane: &Plane, index: usize) -> Cell {
    plane.cells.get(index).copied().unwrap_or_default()
}

// ---------------------------------------------------------------------------
// File header and container
// ---------------------------------------------------------------------------

/// The HVQM4 version, from the magic at the start of the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    V1_3,
    V1_5,
}

/// The file header (bytes 0x00 to 0x43).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub version: Version,
    pub header_size: u32,
    pub body_size: u32,
    /// Number of blocks (GOPs) in the file.
    pub blocks: u32,
    pub video_frames: u32,
    pub audio_frames: u32,
    pub usec_per_frame: u32,
    pub max_frame_size: u32,
    pub audio_frame_size: u32,
    pub width: u16,
    pub height: u16,
    /// Chroma subsampling factors: 1 or 2 pixels per sample.
    pub h_samp: u8,
    pub v_samp: u8,
    pub video_mode: u8,
    pub audio_channels: u8,
    pub audio_bitdepth: u8,
    pub audio_format: u8,
    pub audio_tracks: u8,
    pub audio_sample_rate: u32,
}

impl Header {
    /// Frames per second, from the frame time (0 when the frame time is 0).
    pub fn frame_rate(&self) -> f64 {
        if self.usec_per_frame == 0 {
            0.0
        } else {
            1_000_000.0 / self.usec_per_frame as f64
        }
    }
}

/// Parses the 0x44-byte file header. Checks the same fields the helper checks.
pub fn parse_header(raw: &[u8]) -> Result<Header> {
    if raw.len() < HEADER_SIZE {
        bail!("HVQM4: file is shorter than its header");
    }
    let version = if &raw[..16] == MAGIC_13 {
        Version::V1_3
    } else if &raw[..16] == MAGIC_15 {
        Version::V1_5
    } else {
        bail!("HVQM4: not an HVQM4 movie");
    };
    let header = Header {
        version,
        header_size: be32(raw, 0x10),
        body_size: be32(raw, 0x14),
        blocks: be32(raw, 0x18),
        video_frames: be32(raw, 0x1C),
        audio_frames: be32(raw, 0x20),
        usec_per_frame: be32(raw, 0x24),
        max_frame_size: be32(raw, 0x28),
        audio_frame_size: be32(raw, 0x30),
        width: be16(raw, 0x34),
        height: be16(raw, 0x36),
        h_samp: raw[0x38],
        v_samp: raw[0x39],
        video_mode: raw[0x3A],
        audio_channels: raw[0x3C],
        audio_bitdepth: raw[0x3D],
        audio_format: raw[0x3E],
        audio_tracks: raw[0x3F],
        audio_sample_rate: be32(raw, 0x40),
    };
    if be32(raw, 0x2C) != 0 {
        bail!("HVQM4: unexpected value at 0x2C");
    }
    if header.header_size != HEADER_SIZE as u32 {
        bail!(
            "HVQM4: header size 0x{:x}, expected 0x44",
            header.header_size
        );
    }
    if header.blocks == 0 {
        bail!("HVQM4: no blocks");
    }
    if header.video_mode != 0 && header.video_mode != 0x12 {
        bail!("HVQM4: unexpected video mode {}", header.video_mode);
    }
    if raw[0x3B] != 0 {
        bail!("HVQM4: unexpected value at 0x3B");
    }
    if header.width == 0 || header.height == 0 {
        bail!("HVQM4: zero picture size");
    }
    if !matches!(header.h_samp, 1 | 2) || !matches!(header.v_samp, 1 | 2) {
        bail!(
            "HVQM4: unsupported chroma subsampling {} x {}",
            header.h_samp,
            header.v_samp
        );
    }
    Ok(header)
}

/// One frame of the container, in stream order. Video frames keep their whole body
/// (display index first). Audio frames keep the bytes after the sample count.
#[derive(Debug, Clone, Copy)]
enum Event<'a> {
    Video {
        gop_start: u32,
        frame_type: u16,
        frame: &'a [u8],
    },
    Audio {
        first_in_block: bool,
        sample_count: u32,
        body: &'a [u8],
    },
}

/// Decoded PCM audio. `samples` is interleaved, `channels` per frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Audio {
    pub sample_rate: u32,
    pub channels: u8,
    pub samples: Vec<i16>,
}

/// One decoded picture in planar YUV 4:2:0 (the decoder's own output, before any RGB step).
#[derive(Debug, Clone, Copy)]
pub struct YuvFrame<'a> {
    pub width: usize,
    pub height: usize,
    /// Chroma plane width and height.
    pub chroma_width: usize,
    pub chroma_height: usize,
    pub y: &'a [u8],
    pub u: &'a [u8],
    pub v: &'a [u8],
}

fn clamp_u8(v: f32) -> u8 {
    if v < 0.0 {
        0
    } else if v > 255.0 {
        255
    } else {
        (v + 0.5) as u8
    }
}

/// Converts a YUV frame to RGB8 (w * h * 3 bytes, row by row). The conversion is the one
/// the helper used for its JPEG frames: video-range BT.601, computed in f32. Each term that
/// depends on one sample is computed once per sample value, with the same f32 operations
/// as the per-pixel formula, so the result is unchanged.
pub fn yuv_to_rgb(frame: &YuvFrame, rgb: &mut Vec<u8>) {
    let (w, h) = (frame.width, frame.height);
    rgb.clear();
    rgb.resize(w * h * 3, 0);
    let (cw, ch) = (frame.chroma_width, frame.chroma_height);
    let y_term: [f32; 256] = std::array::from_fn(|v| 1.164383f32 * (v as f32 - 16.0));
    let r_v: [f32; 256] = std::array::from_fn(|v| 1.596027f32 * (v as f32 - 128.0));
    let g_u: [f32; 256] = std::array::from_fn(|v| 0.391762f32 * (v as f32 - 128.0));
    let g_v: [f32; 256] = std::array::from_fn(|v| 0.812968f32 * (v as f32 - 128.0));
    let b_u: [f32; 256] = std::array::from_fn(|v| 2.017232f32 * (v as f32 - 128.0));
    for i in 0..h {
        let row = i * w;
        let crow = (i / 2).min(ch.saturating_sub(1)) * cw;
        for j in 0..w {
            let yv = frame.y.get(row + j).copied().unwrap_or(0) as usize;
            let ci = crow + (j / 2).min(cw.saturating_sub(1));
            let uv = frame.u.get(ci).copied().unwrap_or(0) as usize;
            let vv = frame.v.get(ci).copied().unwrap_or(0) as usize;
            let y = y_term[yv];
            let o = (row + j) * 3;
            rgb[o] = clamp_u8(y + r_v[vv]);
            rgb[o + 1] = clamp_u8(y - g_u[uv] - g_v[vv]);
            rgb[o + 2] = clamp_u8(y + b_u[uv]);
        }
    }
}

/// An HVQM4 movie in memory. `open` reads the header and checks the block structure;
/// the decode functions run the picture and audio decoders.
#[derive(Debug, Clone)]
pub struct Hvqm4<'a> {
    header: Header,
    events: Vec<Event<'a>>,
}

impl<'a> Hvqm4<'a> {
    /// Reads the header and the block and frame structure of a movie.
    pub fn open(data: &'a [u8]) -> Result<Self> {
        let header = parse_header(data)?;
        let mut events = Vec::new();
        let mut pos = HEADER_SIZE;
        let mut total_vid: u32 = 0;
        let mut total_aud: u32 = 0;
        for _ in 0..header.blocks {
            // The first word of each block is not used by the decoder.
            pos += 4;
            let block_size = be32(data, pos);
            let expected_vid = be32(data, pos + 4);
            let expected_aud = be32(data, pos + 8);
            if be32(data, pos + 12) != 0x0100_0000 {
                bail!("HVQM4: bad block marker at 0x{:x}", pos + 12);
            }
            pos += 16;
            let data_start = pos;
            let gop_start = total_vid;
            let mut vid_count: u32 = 0;
            let mut aud_count: u32 = 0;
            let mut first_aud = true;
            while aud_count < expected_aud || vid_count < expected_vid {
                if pos + 8 > data.len() {
                    bail!("HVQM4: movie ends inside a block");
                }
                let id1 = be16(data, pos);
                let id2 = be16(data, pos + 2);
                let size = be32(data, pos + 4) as usize;
                pos += 8;
                let end = pos.checked_add(size).filter(|&e| e <= data.len());
                let Some(end) = end else {
                    bail!(
                        "HVQM4: frame at 0x{:x} runs past the end of the file",
                        pos - 8
                    );
                };
                match id1 {
                    1 => {
                        vid_count += 1;
                        if size < 4 {
                            bail!("HVQM4: video frame too short");
                        }
                        events.push(Event::Video {
                            gop_start,
                            frame_type: id2,
                            frame: &data[pos..end],
                        });
                    }
                    0 => {
                        aud_count += 1;
                        total_aud = total_aud.wrapping_add(1);
                        if size < 4 {
                            bail!("HVQM4: audio frame too short");
                        }
                        let sample_count = be32(data, pos);
                        events.push(Event::Audio {
                            first_in_block: first_aud,
                            sample_count,
                            body: &data[pos + 4..end],
                        });
                        first_aud = false;
                    }
                    _ => bail!("HVQM4: unknown frame id 0x{:04x} at 0x{:x}", id1, pos - 8),
                }
                pos = end;
            }
            if aud_count != expected_aud || vid_count != expected_vid {
                bail!("HVQM4: frame count mismatch in a block");
            }
            total_vid = total_vid.wrapping_add(vid_count);
            if pos != data_start + block_size as usize {
                bail!("HVQM4: block size mismatch");
            }
        }
        if total_aud != header.audio_frames || total_vid != header.video_frames {
            bail!("HVQM4: total frame count mismatch");
        }
        Ok(Hvqm4 { header, events })
    }

    /// The file header.
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// Decodes every video frame in stream order and passes each one to `sink` as the
    /// picture and its display index. Stream order is not display order when the movie
    /// has B pictures.
    pub fn decode_yuv(&self, mut sink: impl FnMut(u32, &YuvFrame)) -> Result<()> {
        let mut dec = Decoder::new(&self.header)?;
        for event in &self.events {
            if let Event::Video {
                gop_start,
                frame_type,
                frame,
            } = *event
            {
                let index = dec.decode_frame(gop_start, frame_type, frame)?;
                let frame = dec.yuv();
                sink(index, &frame);
                dec.finish_frame(frame_type);
            }
        }
        Ok(())
    }

    /// Decodes every video frame in stream order to RGB8 (width * height * 3 bytes).
    pub fn decode_rgb(&self, mut sink: impl FnMut(u32, &[u8])) -> Result<()> {
        let mut rgb = Vec::new();
        self.decode_yuv(|index, frame| {
            yuv_to_rgb(frame, &mut rgb);
            sink(index, &rgb);
        })
    }

    /// Decodes the audio track to 16-bit PCM.
    pub fn decode_audio(&self) -> Result<Audio> {
        let channels = self.header.audio_channels as usize;
        let mut out = Audio {
            sample_rate: self.header.audio_sample_rate,
            channels: self.header.audio_channels,
            samples: Vec::new(),
        };
        let mut state = AudioState::new(channels);
        for event in &self.events {
            if let Event::Audio {
                first_in_block,
                sample_count,
                body,
            } = *event
            {
                if first_in_block {
                    state = AudioState::new(channels);
                }
                decode_audio_frame(
                    &mut state,
                    first_in_block,
                    sample_count,
                    body,
                    channels,
                    &mut out.samples,
                )?;
            }
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Audio (Tilka's IMA ADPCM decoder, as the helper ran it)
// ---------------------------------------------------------------------------

/// Per-block audio state: the predictor and step index of each channel.
struct AudioState {
    hist: Vec<i16>,
    idx: Vec<i32>,
}

impl AudioState {
    fn new(channels: usize) -> Self {
        AudioState {
            hist: vec![0; channels],
            idx: vec![0; channels],
        }
    }
}

/// Reads one byte of an audio body, failing when the frame is used up.
fn audio_byte(body: &[u8], pos: &mut usize) -> Result<u8> {
    match body.get(*pos) {
        Some(&b) => {
            *pos += 1;
            Ok(b)
        }
        None => bail!("HVQM4: audio frame is shorter than its sample count"),
    }
}

fn clamp16(v: i32) -> i16 {
    v.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

/// Decodes one audio frame. The first frame of a block starts with the per channel
/// predictor and step index. Samples are interleaved as they are written.
fn decode_audio_frame(
    state: &mut AudioState,
    first: bool,
    sample_count: u32,
    body: &[u8],
    channels: usize,
    out: &mut Vec<i16>,
) -> Result<()> {
    let mut pos = 0usize;
    let mut i: u32 = 0;
    if first {
        for c in (0..channels).rev() {
            let b0 = audio_byte(body, &mut pos)?;
            let mut hist = ((b0 as i32) << 8) as i16;
            let b = audio_byte(body, &mut pos)?;
            hist |= (b & 0x80) as i16;
            let idx = (b & 0x7F) as i32;
            if idx > 88 {
                bail!("HVQM4: invalid audio step index {idx}");
            }
            state.hist[c] = hist;
            state.idx[c] = idx;
        }
        if sample_count > 0 {
            out.extend(state.hist.iter().take(channels).copied());
        }
        i = 1;
    }
    let mut b: u8 = 0;
    let mut bitsleft: i32 = 0;
    while i < sample_count {
        for c in (0..channels).rev() {
            if bitsleft == 0 {
                b = audio_byte(body, &mut pos)?;
                bitsleft = 8;
            }
            let step = IMA_STEPS[state.idx[c] as usize];
            let mut delta = step >> 3;
            if b & 0x10 != 0 {
                delta += step >> 2;
            }
            if b & 0x20 != 0 {
                delta += step >> 1;
            }
            if b & 0x40 != 0 {
                delta += step;
            }
            if b & 0x80 != 0 {
                state.hist[c] = clamp16(state.hist[c] as i32 - delta);
            } else {
                state.hist[c] = clamp16(state.hist[c] as i32 + delta);
            }
            state.idx[c] = (state.idx[c] + IMA_INDEX[((b & 0xF0) >> 4) as usize]).clamp(0, 88);
            b <<= 4;
            bitsleft -= 4;
        }
        out.extend(state.hist.iter().take(channels).copied());
        i += 1;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Picture decoder state (the decomp's HVQM4Work, HVQM4Plane, HVQM4Reader ...)
// ---------------------------------------------------------------------------

/// The picture sizes of the stream.
#[derive(Debug, Clone, Copy)]
struct Seq {
    width: usize,
    height: usize,
}

/// A block mode cell: the base sample and the mode byte.
#[derive(Debug, Clone, Copy, Default)]
struct Cell {
    base: u8,
    mode: u8,
}

/// One plane of the work buffer. `cells` has a guard border of one cell on every side;
/// `data` is the first visible cell.
#[derive(Debug, Clone, Default)]
struct Plane {
    cells: Vec<Cell>,
    data: usize,
    cols: usize,
    rows: usize,
    stride: usize,
    /// Cell offset of each block of a macroblock.
    block_index: [usize; 4],
    /// Pixel offset of each block of a macroblock.
    block_offset: [isize; 4],
    width: usize,
    height: usize,
    pixels: usize,
    h_shift: u32,
    v_shift: u32,
    h_scale: usize,
    v_scale: usize,
    scale: usize,
}

impl Plane {
    /// Sets up a plane for a sampling factor (decomp setHVQPlaneDesc). The plane's cells
    /// start with a guard border of base 0x7F, mode 0xFF.
    fn new(seq: &Seq, h_samp: u8, v_samp: u8) -> Self {
        let h_shift = u32::from(h_samp == 2);
        let v_shift = u32::from(v_samp == 2);
        let width = seq.width >> h_shift;
        let height = seq.height >> v_shift;
        let h_scale = 2usize >> h_shift;
        let v_scale = 2usize >> v_shift;
        let cols = seq.width / (h_samp as usize * 4);
        let rows = seq.height / (v_samp as usize * 4);
        let stride = cols + 2;
        let row_count = rows + 2;
        let mut cells = vec![
            Cell {
                base: 0x7F,
                mode: 0xFF
            };
            stride * row_count
        ];
        for r in 1..=rows {
            for c in 1..=cols {
                cells[r * stride + c] = Cell::default();
            }
        }
        let width_blocks = width * 4;
        Plane {
            cells,
            data: stride + 1,
            cols,
            rows,
            stride,
            block_index: [0, stride, stride + 1, 1],
            block_offset: [0, width_blocks as isize, width_blocks as isize + 4, 4],
            width,
            height,
            pixels: width * height,
            h_shift,
            v_shift,
            h_scale,
            v_scale,
            scale: h_scale * v_scale,
        }
    }
}

/// Canonical Huffman tree read from the stream. Entries below 0x100 are leaves.
#[derive(Debug, Clone)]
struct Tree {
    count: i32,
    root: i32,
    left: Vec<i16>,
    right: Vec<i16>,
    /// Decoded symbol and code length for each HUFF_BITS-bit prefix of the stream. A code
    /// longer than HUFF_BITS has the length HUFF_SLOW, and is walked bit by bit.
    lut: Vec<(i16, u8)>,
}

/// Prefix length of the lookup table of each tree.
const HUFF_BITS: u32 = 10;
/// Lookup table length marking a prefix that is not resolved within HUFF_BITS.
const HUFF_SLOW: u8 = 0xFF;

impl Default for Tree {
    fn default() -> Self {
        Tree {
            count: 0,
            root: 0,
            left: vec![0; 0x200],
            right: vec![0; 0x200],
            lut: vec![(0, 0); 1 << HUFF_BITS],
        }
    }
}

/// Fills the lookup table of a tree from its nodes. A walk of the tree from the root reads
/// one bit per internal node, so a leaf at depth d is the symbol for every prefix that
/// starts with its code of d bits.
fn build_lut(tree: &mut Tree) {
    let root = tree.root as u16 as usize;
    tree.lut.clear();
    tree.lut
        .resize(1 << HUFF_BITS, (HUFF_SLOW as i16, HUFF_SLOW));
    if root < 0x100 {
        // The walk reads no bits and returns the root's value.
        let v = tree.left.get(root).copied().unwrap_or(0);
        tree.lut.fill((v, 0));
        return;
    }
    let mut stack = vec![(root, 0usize, 0u32)];
    while let Some((node, code, depth)) = stack.pop() {
        for bit in 0..2usize {
            let next = if bit == 0 {
                tree.left.get(node).copied()
            } else {
                tree.right.get(node).copied()
            };
            let child = next.unwrap_or(0) as u16 as usize;
            let (ccode, cdepth) = ((code << 1) | bit, depth + 1);
            if cdepth > HUFF_BITS {
                continue;
            }
            if child < 0x100 {
                let v = tree.left.get(child).copied().unwrap_or(0);
                let shift = HUFF_BITS - cdepth;
                let first = ccode << shift;
                for slot in &mut tree.lut[first..first + (1 << shift)] {
                    *slot = (v, cdepth as u8);
                }
            } else {
                stack.push((child, ccode, cdepth));
            }
        }
    }
}

/// An MSB-first bit reader over the picture data, with its tree.
#[derive(Debug, Clone, Copy, Default)]
struct Reader {
    /// Byte offset of the stream in the picture data.
    ptr: usize,
    size: u32,
    /// Bits read so far, counted from `ptr`.
    pos: usize,
    tree: usize,
}

/// A raw byte stream for the block codes.
#[derive(Debug, Clone, Copy, Default)]
struct Stream {
    ptr: usize,
}

/// The state the picture decode keeps from frame to frame.
struct Work {
    plane: [Plane; 3],
    trees: [Tree; 6],
    dc_reader: [Reader; 3],
    dc_run_reader: [Reader; 3],
    weight_reader: [Reader; 3],
    value_reader: [Reader; 2],
    run_reader: [Reader; 2],
    stream: [Stream; 3],
    mv_reader: [Reader; 2],
    tag_reader: [Reader; 2],
    block_w: usize,
    block_h: usize,
    landscape: bool,
    /// 4-bit samples of the luma nest (decomp MakeNest).
    block: Vec<u8>,
    escape_low: i16,
    escape_high: i16,
    shift: u8,
    shift2: u8,
    mv_shift_x: [u8; 2],
    mv_shift_y: [u8; 2],
}

impl Work {
    /// The decomp's HVQM4SetBuffer: planes, block size and which tree each reader uses.
    fn new(seq: &Seq, h_samp: u8, v_samp: u8) -> Self {
        let luma = Plane::new(seq, 1, 1);
        let chroma = Plane::new(seq, h_samp, v_samp);
        let landscape = seq.width >= seq.height;
        let (block_w, block_h) = if landscape {
            (0x46, 0x26)
        } else {
            (0x26, 0x46)
        };
        let reader = |tree: usize| Reader {
            tree,
            ..Reader::default()
        };
        Work {
            plane: [luma, chroma.clone(), chroma],
            trees: Default::default(),
            dc_reader: [reader(0), reader(0), reader(0)],
            dc_run_reader: [reader(1), reader(1), reader(1)],
            weight_reader: [reader(2), reader(2), reader(2)],
            value_reader: [reader(3), reader(3)],
            run_reader: [reader(1), reader(1)],
            stream: [Stream::default(); 3],
            mv_reader: [reader(4), reader(4)],
            tag_reader: [reader(5), reader(5)],
            block_w,
            block_h,
            landscape,
            block: vec![0; block_w * block_h],
            escape_low: 0,
            escape_high: 0,
            shift: 0,
            shift2: 0,
            mv_shift_x: [0; 2],
            mv_shift_y: [0; 2],
        }
    }
}

// ---------------------------------------------------------------------------
// Bit reading and Huffman trees
// ---------------------------------------------------------------------------

/// Reads the next bit (MSB first). Bits past the end of the data are 0.
fn read_bit(rd: &mut Reader, data: &[u8]) -> bool {
    let bit = byte(data, rd.ptr + (rd.pos >> 3)) >> (7 - (rd.pos & 7));
    rd.pos += 1;
    bit & 1 != 0
}

/// The next `n` bits (n <= 16) without reading them, MSB first, as an index.
fn peek_bits(rd: &Reader, data: &[u8], n: u32) -> usize {
    let i = rd.ptr + (rd.pos >> 3);
    let word = (u32::from(byte(data, i)) << 16)
        | (u32::from(byte(data, i + 1)) << 8)
        | u32::from(byte(data, i + 2));
    let shift = 24 - (rd.pos & 7) as u32 - n;
    ((word >> shift) & ((1 << n) - 1)) as usize
}

/// Reads eight bits, MSB first.
fn get_byte(rd: &mut Reader, data: &[u8]) -> i16 {
    let mut value: i16 = 0;
    for bit in (0..8).rev() {
        if read_bit(rd, data) {
            value |= 1 << bit;
        }
    }
    value
}

/// Reads one tree node (decomp _readTree). Returns the node index or the leaf value.
fn read_tree_node(
    tree: &mut Tree,
    rd: &mut Reader,
    data: &[u8],
    signed: bool,
    shift: u32,
) -> Result<i16> {
    if read_bit(rd, data) {
        let node = tree.count;
        if !(0x100..0x200).contains(&node) {
            bail!("HVQM4: Huffman tree has too many nodes");
        }
        tree.count = node + 1;
        let left = read_tree_node(tree, rd, data, signed, shift)?;
        tree.left[node as usize] = left;
        let right = read_tree_node(tree, rd, data, signed, shift)?;
        tree.right[node as usize] = right;
        return Ok(node as i16);
    }
    let value = get_byte(rd, data);
    let mut leaf = value;
    if signed && value > 0x7F {
        leaf -= 0x100;
    }
    tree.left[value as usize] = (leaf as i32).wrapping_shl(shift) as i16;
    Ok(value)
}

/// Reads the Huffman tree of a reader (decomp readTree). An absent stream gives an empty tree.
fn read_tree(
    trees: &mut [Tree; 6],
    rd: &mut Reader,
    data: &[u8],
    signed: bool,
    shift: u32,
) -> Result<()> {
    let tree = &mut trees[rd.tree];
    tree.count = 0x100;
    if rd.size != 0 {
        let root = read_tree_node(tree, rd, data, signed, shift)?;
        tree.root = root as i32;
    } else {
        tree.root = 0;
    }
    build_lut(tree);
    Ok(())
}

/// Decodes one symbol from a reader's tree (decomp decodeHuff / decodeSymbol).
fn huff(rd: &mut Reader, trees: &[Tree; 6], data: &[u8]) -> i16 {
    let tree = &trees[rd.tree];
    let (sym, len) = tree.lut[peek_bits(rd, data, HUFF_BITS)];
    if len != HUFF_SLOW {
        rd.pos += usize::from(len);
        return sym;
    }
    let mut node = tree.root as i16;
    let mut steps = 0;
    while node >= 0x100 && steps < 0x200 {
        let next = if read_bit(rd, data) {
            tree.right.get(node as u16 as usize)
        } else {
            tree.left.get(node as u16 as usize)
        };
        node = next.copied().unwrap_or(0);
        steps += 1;
    }
    tree.left.get(node as u16 as usize).copied().unwrap_or(0)
}

/// Reads an escape-coded value: symbols are summed while they fall inside the escape
/// bounds (decomp readEscaped). The iteration cap only stops a run of garbage bits.
fn read_escaped(rd: &mut Reader, trees: &[Tree; 6], data: &[u8], lo: i16, hi: i16) -> i32 {
    let mut sum: i32 = 0;
    for _ in 0..0x1_0000 {
        let v = huff(rd, trees, data) as i32;
        sum = sum.wrapping_add(v);
        if !(hi as i32 >= v || v >= lo as i32) {
            break;
        }
    }
    sum
}

/// Repeats the symbol sum while symbols are 0xFF or more (the tag run lengths).
fn read_run(rd: &mut Reader, trees: &[Tree; 6], data: &[u8]) -> i32 {
    let mut sum: i32 = 0;
    for _ in 0..0x1_0000 {
        let v = huff(rd, trees, data) as i32;
        sum = sum.wrapping_add(v);
        if v < 0xFF {
            break;
        }
    }
    sum
}

/// One bit of a tag stream, as 0 or 1 << shift.
fn read_tag_bit(rd: &mut Reader, data: &[u8], shift: u32) -> i32 {
    if read_bit(rd, data) {
        1i32.wrapping_shl(shift)
    } else {
        0
    }
}

/// Reads a motion vector component: a Huffman high part, then `shift` raw low bits.
fn read_mv(rd: &mut Reader, trees: &[Tree; 6], data: &[u8], shift: u32) -> i32 {
    let mut val = (huff(rd, trees, data) as i32).wrapping_shl(shift);
    for k in (0..shift).rev() {
        if read_bit(rd, data) {
            val = val.wrapping_add(1i32.wrapping_shl(k));
        }
    }
    val
}

/// Sets up a reader from the picture's stream table (decomp SETUP_STREAM).
fn setup_reader(rd: &mut Reader, data: &[u8], blocks: usize, index: usize) {
    let (ptr, size) = setup_stream(data, blocks, index);
    rd.ptr = ptr;
    rd.size = size;
    rd.pos = 0;
}

/// Sets up a raw stream from the picture's stream table (decomp SETUP_STREAM).
fn setup_raw_stream(st: &mut Stream, data: &[u8], blocks: usize, index: usize) {
    st.ptr = setup_stream(data, blocks, index).0;
}

/// Where a stream starts and its size. An empty stream has pointer 0 and size 0.
fn setup_stream(data: &[u8], blocks: usize, index: usize) -> (usize, u32) {
    let block = blocks + be32(data, 8 + index * 4) as usize;
    let size = be32(data, block);
    let ptr = if size == 0 { 0 } else { block + 4 };
    (ptr, size)
}

// ---------------------------------------------------------------------------
// Intra pictures
// ---------------------------------------------------------------------------

/// Builds the luma nest of 4-bit samples for a block (decomp MakeNest). The block mirrors
/// past the right and bottom edges, and pads with zeros beyond that.
fn make_nest(w: &mut Work, x: usize, y: usize) {
    let p = &w.plane[0];
    let stride = p.stride;
    let cols = p.cols;
    let rows = p.rows;
    let cells = &p.cells;
    let mut src = p.data + x + y * stride;
    let (bw, bh) = (w.block_w, w.block_h);
    let (copy_w, mirror_w, pad_w) = if cols < bw {
        let mut m = bw - cols;
        if m > cols {
            m = cols;
        }
        (cols, m, bw - (cols + m))
    } else {
        (bw, 0, 0)
    };
    let (copy_h, mirror_h, pad_h) = if rows < bh {
        let mut m = bh - rows;
        if m > rows {
            m = rows;
        }
        (rows, m, bh - (rows + m))
    } else {
        (bh, 0, 0)
    };
    let block = &mut w.block;
    let mut dst = 0usize;
    let sample = |i: usize| (cells.get(i).map_or(0, |c| c.base) >> 4) & 0xF;
    for _ in 0..copy_h {
        let mut s = src;
        for _ in 0..copy_w {
            if let Some(slot) = block.get_mut(dst) {
                *slot = sample(s);
            }
            dst += 1;
            s += 1;
        }
        for _ in 0..mirror_w {
            s = s.saturating_sub(1);
            if let Some(slot) = block.get_mut(dst) {
                *slot = sample(s);
            }
            dst += 1;
        }
        for _ in 0..pad_w {
            if let Some(slot) = block.get_mut(dst) {
                *slot = 0;
            }
            dst += 1;
        }
        src += stride;
    }
    let mut prev = dst.saturating_sub(bw);
    for _ in 0..mirror_h {
        for r in (prev..).take(bw) {
            let v = block.get(r).copied().unwrap_or(0);
            if let Some(slot) = block.get_mut(dst) {
                *slot = v;
            }
            dst += 1;
        }
        prev = prev.saturating_sub(bw);
    }
    for _ in 0..pad_h {
        for _ in 0..bw {
            if let Some(slot) = block.get_mut(dst) {
                *slot = 0;
            }
            dst += 1;
        }
    }
}

/// Decodes the mode runs of the three planes (decomp Ipic_BasisNumDec). Luma writes its
/// mode bytes, chroma packs U and V into one symbol.
fn ipic_basis_num_dec(w: &mut Work, data: &[u8]) {
    let (cols, rows) = (w.plane[0].cols, w.plane[0].rows);
    let mut run: i32 = 0;
    let mut out = w.plane[0].data;
    for _ in 0..rows {
        for _ in 0..cols {
            if run == 0 {
                let v = huff(&mut w.value_reader[0], &w.trees, data);
                if v == 0 {
                    run = huff(&mut w.run_reader[0], &w.trees, data) as i32;
                }
                set_mode(&mut w.plane[0], out, v as u8);
            } else {
                set_mode(&mut w.plane[0], out, 0);
                run -= 1;
            }
            out += 1;
        }
        out += 2;
    }

    let (cols2, rows2) = (w.plane[1].cols, w.plane[1].rows);
    let mut out_u = w.plane[1].data;
    let mut out_v = w.plane[2].data;
    let mut run2: i32 = 0;
    for _ in 0..rows2 {
        for _ in 0..cols2 {
            if run2 == 0 {
                let v = huff(&mut w.value_reader[1], &w.trees, data);
                if v == 0 {
                    run2 = huff(&mut w.run_reader[1], &w.trees, data) as i32;
                }
                set_mode(&mut w.plane[1], out_u, (v & 0xF) as u8);
                set_mode(&mut w.plane[2], out_v, ((v >> 4) & 0xF) as u8);
            } else {
                set_mode(&mut w.plane[1], out_u, 0);
                run2 -= 1;
                set_mode(&mut w.plane[2], out_v, 0);
            }
            out_u += 1;
            out_v += 1;
        }
        out_u += 2;
        out_v += 2;
    }
}

/// Reads one escape-coded DC delta of plane k, with zero deltas run-length coded
/// (decomp getDeltaDC).
fn get_delta_dc(w: &mut Work, data: &[u8], k: usize, run: &mut i32) -> i32 {
    if *run == 0 {
        let delta = read_escaped(
            &mut w.dc_reader[k],
            &w.trees,
            data,
            w.escape_low,
            w.escape_high,
        ) as i16 as i32;
        if delta == 0 {
            *run = huff(&mut w.dc_run_reader[k], &w.trees, data) as i32;
        }
        delta
    } else {
        *run -= 1;
        0
    }
}

/// Decodes the DC values of the three planes (decomp fn_800E10B4): each base is the
/// neighbour average plus a delta.
fn dc_planes(w: &mut Work, data: &[u8]) {
    for k in 0..3 {
        let (cols, rows, stride) = (w.plane[k].cols, w.plane[k].rows, w.plane[k].stride);
        let mut dst = w.plane[k].data;
        let mut run: i32 = 0;
        for _ in 0..rows {
            let mut prev = dst - stride;
            let mut pred = cell_at(&w.plane[k], prev).base as i32;
            for _ in 0..cols {
                let val = pred + get_delta_dc(w, data, k, &mut run);
                prev += 1;
                let neighbor = cell_at(&w.plane[k], prev).base as i32;
                pred = (neighbor + (val as u8 as i32) + 1) >> 1;
                let base = val as u8;
                if let Some(c) = w.plane[k].cells.get_mut(dst) {
                    c.base = base;
                }
                dst += 1;
            }
            dst += 2;
        }
    }
}

/// Fills the 4x4 block at `dst` with one level and the ramps from its four neighbours
/// (decomp WeightImBlock).
#[allow(clippy::too_many_arguments)]
fn weight_im_block(
    out: &mut [u8],
    dst: isize,
    stride: isize,
    base: u8,
    up: u8,
    down: u8,
    left: u8,
    right: u8,
) {
    let (base, up, down, left, right) = (
        base as i32,
        up as i32,
        down as i32,
        left as i32,
        right as i32,
    );
    let dv = up - down;
    let dh = left - right;
    let sum = dv + dh;
    let diff = dv - dh;
    let base2 = base * 2;
    let mid = (base + 0x80) * 8 + 4;
    let ul = up + left - base2;
    let ur = up + right - base2;
    let dr = down + right - base2;
    let dl = left + down - base2;
    let uml = up - left;
    let umr = up - right;
    let dmr = down - right;
    let dml = down - left;
    let rows = [
        [
            mid + sum + ul,
            mid + sum + uml,
            mid + diff + umr,
            mid + diff + ur,
        ],
        [mid + sum - uml, mid - dr, mid - dl, mid + diff - umr],
        [mid - diff - dml, mid - ur, mid - ul, mid - sum - dmr],
        [
            mid - diff + dl,
            mid - diff + dml,
            mid - sum + dmr,
            mid - sum + dr,
        ],
    ];
    let mut res = [0u8; 16];
    for (r, row) in rows.iter().enumerate() {
        for (c, &v) in row.iter().enumerate() {
            res[r * 4 + c] = tbl(v >> 3);
        }
    }
    put4(out, dst, stride, &res);
}

/// Reads a 4x4 block code and returns the weight of the block and its 16 samples
/// (decomp GetAotBasis / GetMCAotBasis). `nibble` reads the high nibble of each byte.
#[allow(clippy::too_many_arguments)]
fn get_aot_basis(
    stream: &mut Stream,
    wr: &mut Reader,
    trees: &[Tree; 6],
    data: &[u8],
    landscape: bool,
    base: &[u8],
    base_off: isize,
    stride: isize,
    nibble: bool,
    acc: &mut i32,
) -> (i32, [u8; 16]) {
    let code = ((byte(data, stream.ptr) as u16) << 8) | byte(data, stream.ptr + 1) as u16;
    stream.ptr += 2;
    let (src, col_step, row_step) = if landscape {
        (
            base_off + ((code >> 6) & 0x1F) as isize * stride + (code & 0x3F) as isize,
            1isize << ((code >> 11) & 1),
            stride << ((code >> 12) & 1),
        )
    } else {
        (
            base_off + (code & 0x3F) as isize * stride + ((code >> 6) & 0x1F) as isize,
            1isize << ((code >> 12) & 1),
            stride << ((code >> 11) & 1),
        )
    };
    let mut block = gather4(base, src, row_step, col_step);
    if nibble {
        for v in block.iter_mut() {
            *v = (*v >> 4) & 0xF;
        }
    }
    let min = block.iter().copied().min().unwrap_or(0);
    let max = block.iter().copied().max().unwrap_or(0);
    let v = huff(wr, trees, data) as i32;
    *acc = acc.wrapping_add(v);
    let scale = WEIGHT_SCALE.get((max - min) as usize).copied().unwrap_or(0);
    let t = acc.wrapping_add(((code >> 13) & 3) as i32);
    let weight = if code & 0x8000 != 0 {
        t.wrapping_mul(-scale)
    } else {
        t.wrapping_mul(scale)
    };
    (weight, block)
}

/// Mean of the 16 accumulated sums, with the weighted sums of `count` blocks
/// (decomp GetAotSum / GetMCAotSum).
#[allow(clippy::too_many_arguments)]
fn aot_sum(
    stream: &mut Stream,
    wr: &mut Reader,
    trees: &[Tree; 6],
    data: &[u8],
    landscape: bool,
    count: u8,
    base: &[u8],
    base_off: isize,
    stride: isize,
    nibble: bool,
    out: &mut [i32; 16],
) -> i32 {
    let mut acc: i32 = 0;
    *out = [0; 16];
    for _ in 0..count {
        let (weight, block) = get_aot_basis(
            stream, wr, trees, data, landscape, base, base_off, stride, nibble, &mut acc,
        );
        for (o, &b) in out.iter_mut().zip(block.iter()) {
            *o = o.wrapping_add(weight.wrapping_mul(b as i32));
        }
    }
    out.iter().fold(0i32, |s, &v| s.wrapping_add(v)) >> 4
}

/// Writes a 4x4 block of a picture from a row-major array.
fn put_block(out: &mut [u8], dst: isize, stride: isize, block: &[u8; 16]) {
    put4(out, dst, stride, block);
}

/// Copies a raw 4x4 block from a stream (mode 6). Advances the stream by 16 bytes.
fn copy_raw(out: &mut [u8], dst: isize, stride: isize, stream: &mut Stream, data: &[u8]) {
    for r in 0..4isize {
        for c in 0..4isize {
            put(out, dst + r * stride + c, byte(data, stream.ptr));
            stream.ptr += 1;
        }
    }
}

/// Reconstructs an intra block with a mode from 1 to 15 (decomp IntraAotBlock).
#[allow(clippy::too_many_arguments)]
fn intra_aot_block(
    w: &mut Work,
    data: &[u8],
    out: &mut [u8],
    dst: isize,
    stride: isize,
    base: u8,
    mode: u8,
    k: usize,
) {
    if mode == 6 {
        copy_raw(out, dst, stride, &mut w.stream[k], data);
        return;
    }
    let shift = w.shift as u32;
    let block = std::mem::take(&mut w.block);
    let block_w = w.block_w as isize;
    let mut sums = [0i32; 16];
    let mut bias = aot_sum(
        &mut w.stream[k],
        &mut w.weight_reader[k],
        &w.trees,
        data,
        w.landscape,
        mode,
        &block,
        0,
        block_w,
        false,
        &mut sums,
    );
    w.block = block;
    bias = ((base as i32 + 0x80).wrapping_shl(shift)).wrapping_sub(bias);
    for r in 0..4usize {
        for c in 0..4usize {
            let v = sums[r * 4 + c].wrapping_add(bias).wrapping_shr(shift);
            put(out, dst + r as isize * stride + c as isize, tbl(v));
        }
    }
}

/// Decodes one block of an intra plane (decomp IpicBlockDec).
#[derive(Debug, Clone, Copy)]
struct BlockCtx {
    k: usize,
    upper: usize,
    code: usize,
    lower: usize,
    next_base: u8,
    next_mode: u8,
    base: u8,
    mode: u8,
    last: u8,
}

fn ipic_block(
    w: &mut Work,
    data: &[u8],
    out: &mut [u8],
    dst: isize,
    stride: isize,
    ctx: &mut BlockCtx,
) {
    let plane = &w.plane[ctx.k];
    if ctx.mode == 0 {
        let up = cell_at(plane, ctx.upper);
        let lo = cell_at(plane, ctx.lower);
        let a = if up.mode & 0x77 != 0 {
            ctx.base
        } else {
            up.base
        };
        let b = if lo.mode & 0x77 != 0 {
            ctx.base
        } else {
            lo.base
        };
        let c = if ctx.next_mode & 0x77 != 0 {
            ctx.base
        } else {
            ctx.next_base
        };
        weight_im_block(out, dst, stride, ctx.base, a, b, ctx.last, c);
        ctx.last = ctx.base;
    } else if ctx.mode == 8 {
        let fill = ctx.base;
        for r in 0..4isize {
            for c in 0..4isize {
                put(out, dst + r * stride + c, fill);
            }
        }
        ctx.last = fill;
    } else {
        intra_aot_block(w, data, out, dst, stride, ctx.base, ctx.mode, ctx.k);
        ctx.last = ctx.next_base;
    }
    ctx.upper += 1;
    ctx.lower += 1;
}

/// Decodes one row of blocks (decomp IpicLineDec).
fn ipic_line(
    w: &mut Work,
    data: &[u8],
    out: &mut [u8],
    dst: isize,
    stride: isize,
    ctx: &mut BlockCtx,
    count: usize,
) {
    let mut n = count as i64 - 1;
    let first = cell_at(&w.plane[ctx.k], ctx.code);
    ctx.next_base = first.base;
    ctx.next_mode = first.mode;
    ctx.last = first.base;
    let mut d = dst;
    while n > 0 {
        ctx.base = ctx.next_base;
        ctx.mode = ctx.next_mode;
        ctx.code += 1;
        let next = cell_at(&w.plane[ctx.k], ctx.code);
        ctx.next_base = next.base;
        ctx.next_mode = next.mode;
        ipic_block(w, data, out, d, stride, ctx);
        d += 4;
        n -= 1;
    }
    ctx.base = ctx.next_base;
    ctx.mode = ctx.next_mode;
    ctx.code += 3;
    ipic_block(w, data, out, d, stride, ctx);
    ctx.upper += 2;
    ctx.lower += 2;
}

/// Decodes a whole plane of intra blocks into `out` at `dst0` (decomp fn_800E2AB0).
fn ipic_plane(w: &mut Work, data: &[u8], index: usize, out: &mut [u8], dst0: usize) {
    let (stride, cols, skip, step, rows, origin) = {
        let p = &w.plane[index];
        (
            p.width as isize,
            p.cols,
            p.stride,
            p.width as isize * 4,
            p.rows,
            p.data,
        )
    };
    let mut ctx = BlockCtx {
        k: index,
        upper: origin,
        code: origin,
        lower: origin + skip,
        next_base: 0,
        next_mode: 0,
        base: 0,
        mode: 0,
        last: 0,
    };
    let mut dst = dst0 as isize;
    ipic_line(w, data, out, dst, stride, &mut ctx, cols);
    dst += step;
    ctx.upper = origin;
    for _ in 0..rows.saturating_sub(2) {
        ipic_line(w, data, out, dst, stride, &mut ctx, cols);
        dst += step;
    }
    ctx.lower = ctx.code;
    ipic_line(w, data, out, dst, stride, &mut ctx, cols);
}

/// Decodes an intra picture into the three planes of `out` (decomp HVQM4DecodeIpic).
fn decode_ipic(w: &mut Work, data: &[u8], out: &mut [u8], plane_off: [usize; 3]) -> Result<()> {
    let blocks = 0x48;
    w.shift = byte(data, 1);
    setup_reader(&mut w.value_reader[0], data, blocks, 0);
    setup_reader(&mut w.run_reader[0], data, blocks, 1);
    setup_reader(&mut w.value_reader[1], data, blocks, 2);
    setup_reader(&mut w.run_reader[1], data, blocks, 3);
    setup_reader(&mut w.dc_reader[0], data, blocks, 4);
    setup_reader(&mut w.weight_reader[0], data, blocks, 5);
    setup_raw_stream(&mut w.stream[0], data, blocks, 6);
    setup_reader(&mut w.dc_reader[1], data, blocks, 7);
    setup_reader(&mut w.weight_reader[1], data, blocks, 8);
    setup_raw_stream(&mut w.stream[1], data, blocks, 9);
    setup_reader(&mut w.dc_reader[2], data, blocks, 10);
    setup_reader(&mut w.weight_reader[2], data, blocks, 11);
    setup_raw_stream(&mut w.stream[2], data, blocks, 12);
    setup_reader(&mut w.dc_run_reader[0], data, blocks, 13);
    setup_reader(&mut w.dc_run_reader[1], data, blocks, 14);
    setup_reader(&mut w.dc_run_reader[2], data, blocks, 15);
    read_tree(&mut w.trees, &mut w.value_reader[0], data, false, 0)?;
    read_tree(&mut w.trees, &mut w.run_reader[0], data, false, 0)?;
    read_tree(
        &mut w.trees,
        &mut w.dc_reader[0],
        data,
        true,
        byte(data, 0) as u32,
    )?;
    read_tree(&mut w.trees, &mut w.weight_reader[0], data, false, 2)?;
    w.escape_low = (0x7Fi32.wrapping_shl(byte(data, 0) as u32)) as i16;
    w.escape_high = ((-0x80i32).wrapping_shl(byte(data, 0) as u32)) as i16;
    ipic_basis_num_dec(w, data);
    dc_planes(w, data);
    let nest_x = be16(data, 4) as usize;
    let nest_y = be16(data, 6) as usize;
    make_nest(w, nest_x, nest_y);
    for (i, &off) in plane_off.iter().enumerate() {
        ipic_plane(w, data, i, out, off);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Predicted and bidirectional pictures
// ---------------------------------------------------------------------------

/// Per plane cursor of a predicted picture (decomp HVQM4PlaneCursor).
#[derive(Debug, Clone, Copy, Default)]
struct Cursor {
    /// Remaining run length of block tags.
    run: i32,
    /// Running DC predictor.
    dc: i32,
    /// Cell index of the current macroblock.
    data: usize,
    data2: usize,
    /// Pixel offset of the plane in the output picture (moves down a row at a time).
    out: isize,
    /// Pixel offset of the current block in the output picture.
    dst: isize,
    /// Pixel offset of the plane in a reference picture (fixed).
    plane_off: isize,
    /// Which reference picture motion compensation reads: 0 = U (past), 1 = V (future).
    ref_frame: usize,
    block_step: isize,
    row_step: isize,
    h_scale: usize,
    v_stride: usize,
}

/// A motion compensation source: a picture from the decoder, or the picture being decoded.
/// The game's P pictures read their V reference from the output itself (movie.c passes the
/// output picture as both the Y output and the V reference), so reads see the blocks already
/// written in this picture.
#[derive(Clone, Copy)]
enum RefSrc<'a> {
    Pic(&'a [u8]),
    Current,
}

impl<'a> RefSrc<'a> {
    /// The picture to read from. `out` is the picture being decoded.
    fn get<'b>(self, out: &'b [u8]) -> &'b [u8]
    where
        'a: 'b,
    {
        match self {
            RefSrc::Pic(p) => p,
            RefSrc::Current => out,
        }
    }
}

/// Sets up the three cursors for an output picture at `plane_off` (decomp initMCHandler).
fn init_mc_handler(w: &Work, plane_off: [usize; 3]) -> [Cursor; 3] {
    let mut cur = [Cursor::default(); 3];
    for (i, c) in cur.iter_mut().enumerate() {
        let p = &w.plane[i];
        *c = Cursor {
            run: 0,
            dc: 0x7F,
            data: p.data,
            data2: p.data,
            out: plane_off[i] as isize,
            dst: 0,
            plane_off: plane_off[i] as isize,
            ref_frame: 0,
            block_step: (8 >> p.h_shift) as isize,
            row_step: ((8 >> p.v_shift) * p.width) as isize,
            h_scale: p.h_scale,
            v_stride: p.stride * p.v_scale,
        };
    }
    cur
}

/// Half-pel prediction of a 4x4 block (decomp fn_800E2C18). `xf` and `yf` pick the half-pel
/// averages.
fn mc_hpel(src: &[u8], off: isize, stride: isize, xf: bool, yf: bool) -> [u8; 16] {
    let win = window5(src, off, stride);
    let mut b = [0u8; 16];
    for r in 0..4 {
        for c in 0..4 {
            let s = |rr: usize, cc: usize| u32::from(win[rr][cc]);
            let v = match (xf, yf) {
                (false, false) => s(r, c),
                (true, false) => (s(r, c) + s(r, c + 1) + 1) >> 1,
                (false, true) => (s(r, c) + s(r + 1, c) + 1) >> 1,
                (true, true) => (s(r, c) + s(r, c + 1) + s(r + 1, c) + s(r + 1, c + 1) + 2) >> 2,
            };
            b[r * 4 + c] = v as u8;
        }
    }
    b
}

/// Sets the base byte of a cell. Out-of-range writes are dropped.
fn set_base(plane: &mut Plane, index: usize, base: u8) {
    if let Some(cell) = plane.cells.get_mut(index) {
        cell.base = base;
    }
}

/// Adds the next escape-coded delta to each plane's DC and stores it in the macroblock's cells
/// (decomp decode_PB_dc).
fn decode_pb_dc(w: &mut Work, data: &[u8], cur: &mut [Cursor; 3]) {
    for i in 0..3 {
        let index = w.plane[i].block_index;
        let scale = w.plane[i].scale;
        for &idx in index.iter().take(scale) {
            let delta = read_escaped(
                &mut w.dc_reader[i],
                &w.trees,
                data,
                w.escape_low,
                w.escape_high,
            );
            cur[i].dc = cur[i].dc.wrapping_add(delta);
            let cell = cur[i].data + idx;
            set_base(&mut w.plane[i], cell, cur[i].dc as u8);
        }
    }
}

/// Writes the block tags of one macroblock (decomp decode_PB_cc). `mode` 1 is a constant
/// tag. Otherwise the luma tag is Huffman coded, and chroma packs U and V into one symbol.
fn decode_pb_cc(w: &mut Work, data: &[u8], cur: &mut [Cursor; 3], mode: i32, flag: i32) {
    let tag = ((flag << 5) | (mode << 4)) as u8;
    if mode == 1 {
        for i in 0..3 {
            let index = w.plane[i].block_index;
            let scale = w.plane[i].scale;
            for &idx in index.iter().take(scale) {
                set_mode(&mut w.plane[i], cur[i].data + idx, tag);
            }
        }
        return;
    }
    let index = w.plane[0].block_index;
    let scale = w.plane[0].scale;
    for &idx in index.iter().take(scale) {
        let cell = cur[0].data + idx;
        if cur[0].run == 0 {
            let v = huff(&mut w.value_reader[0], &w.trees, data);
            if v == 0 {
                set_mode(&mut w.plane[0], cell, tag);
                cur[0].run = huff(&mut w.run_reader[0], &w.trees, data) as i32;
            } else {
                set_mode(&mut w.plane[0], cell, (tag as i32 | v as i32) as u8);
            }
        } else {
            set_mode(&mut w.plane[0], cell, tag);
            cur[0].run -= 1;
        }
    }
    let index = w.plane[1].block_index;
    let scale = w.plane[1].scale;
    for &idx in index.iter().take(scale) {
        let cu = cur[1].data + idx;
        let cv = cur[2].data + idx;
        if cur[1].run == 0 {
            let v = huff(&mut w.value_reader[1], &w.trees, data) as i32;
            if v == 0 {
                set_mode(&mut w.plane[1], cu, tag);
                set_mode(&mut w.plane[2], cv, tag);
                cur[1].run = huff(&mut w.run_reader[1], &w.trees, data) as i32;
            } else {
                set_mode(&mut w.plane[1], cu, (tag as i32 | (v & 0xF)) as u8);
                set_mode(&mut w.plane[2], cv, (tag as i32 | ((v >> 4) & 0xF)) as u8);
            }
        } else {
            set_mode(&mut w.plane[1], cu, tag);
            set_mode(&mut w.plane[2], cv, tag);
            cur[1].run -= 1;
        }
    }
}

/// Decodes the reference choices, block tags and intra DC values of a predicted picture
/// (decomp fn_800E423C).
fn decode_tags(w: &mut Work, data: &[u8], seq: &Seq, cur: &mut [Cursor; 3]) {
    let mut tag_flag: i32 = 0;
    let mut mode_run: i32 = 0;
    let mut state: i32 = 0;
    let mut state_run: i32 = 0;
    if w.tag_reader[0].size != 0 {
        tag_flag = read_tag_bit(&mut w.tag_reader[0], data, 0);
        mode_run = read_run(&mut w.tag_reader[0], &w.trees, data);
    }
    if w.tag_reader[1].size != 0 {
        let hi = read_tag_bit(&mut w.tag_reader[1], data, 1);
        let lo = read_tag_bit(&mut w.tag_reader[1], data, 0);
        state = hi | lo;
        state_run = read_run(&mut w.tag_reader[1], &w.trees, data);
    }
    for _row in (0..seq.height).step_by(8) {
        for c in cur.iter_mut() {
            c.dst = c.out;
        }
        for _col in (0..seq.width).step_by(8) {
            if state_run == 0 {
                let bit = read_tag_bit(&mut w.tag_reader[1], data, 0);
                let next = (bit * 3 + state) as usize;
                state = TRANSITIONS.get(next).copied().unwrap_or(0);
                state_run = read_run(&mut w.tag_reader[1], &w.trees, data);
            }
            state_run -= 1;
            if state == 0 {
                decode_pb_dc(w, data, cur);
                decode_pb_cc(w, data, cur, 0, state);
            } else {
                for c in cur.iter_mut() {
                    c.dc = 0x7F;
                }
                if mode_run == 0 {
                    tag_flag ^= 1;
                    mode_run = read_run(&mut w.tag_reader[0], &w.trees, data);
                }
                mode_run -= 1;
                decode_pb_cc(w, data, cur, tag_flag, state);
            }
            for c in cur.iter_mut() {
                c.dst += c.block_step;
                c.data += c.h_scale;
            }
        }
        for c in cur.iter_mut() {
            c.out += c.row_step;
            c.data2 += c.v_stride;
            c.data = c.data2;
        }
    }
}

/// Reconstructs the intra blocks of every plane of a macroblock (decomp MCBlockDecDCNest).
fn mcblock_dc_nest(w: &mut Work, data: &[u8], out: &mut [u8], cur: &[Cursor; 3]) {
    for i in 0..3 {
        let (stride, width, index, offsets, scale) = {
            let p = &w.plane[i];
            (p.stride, p.width, p.block_index, p.block_offset, p.scale)
        };
        for j in 0..scale {
            let idx = cur[i].data + index[j];
            let code = cell_at(&w.plane[i], idx);
            let base = code.base;
            let dst = cur[i].dst + offsets[j];
            let mode = code.mode & 0xF;
            if mode == 0 {
                let plane = &w.plane[i];
                let neighbor = |cell: Cell| {
                    if cell.mode & 0x77 != 0 {
                        base
                    } else {
                        cell.base
                    }
                };
                let up = neighbor(cell_at(plane, idx.saturating_sub(stride)));
                let left = neighbor(cell_at(plane, idx.saturating_sub(1)));
                let right = neighbor(cell_at(plane, idx + 1));
                let down = neighbor(cell_at(plane, idx + stride));
                weight_im_block(out, dst, width as isize, base, up, down, left, right);
            } else {
                intra_aot_block(w, data, out, dst, width as isize, base, mode, i);
            }
        }
    }
}

/// Motion-compensates one 4x4 block of a macroblock in plane `i` from `refpic` and
/// decodes its residual (decomp fn_800E3860). `count` is the block's mode.
#[allow(clippy::too_many_arguments)]
fn residual_block(
    w: &mut Work,
    data: &[u8],
    out: &mut [u8],
    dst: isize,
    refsrc: RefSrc,
    ref_off: isize,
    stride: isize,
    count: u8,
    base_off: isize,
    base_stride: isize,
    k: usize,
    xf: bool,
    yf: bool,
) {
    let mut acc = [0i32; 16];
    let refpic = refsrc.get(out);
    let weighted = aot_sum(
        &mut w.stream[k],
        &mut w.weight_reader[k],
        &w.trees,
        data,
        w.landscape,
        count.wrapping_sub(1),
        refpic,
        base_off,
        base_stride,
        true,
        &mut acc,
    );
    let pred = mc_hpel(refpic, ref_off, stride, xf, yf);
    let sum: i32 = pred.iter().map(|&p| p as i32).sum();
    let mean = (sum + 8) >> 4;
    let mut diff = [0i32; 16];
    let (mut min, mut max) = (i32::MAX, i32::MIN);
    for (d, &p) in diff.iter_mut().zip(pred.iter()) {
        *d = p as i32 - mean;
        min = min.min(*d);
        max = max.max(*d);
    }
    let shift = w.shift as u32;
    let shift2 = w.shift2 as u32;
    let (lo, hi) = (w.escape_low, w.escape_high);
    let first = read_escaped(&mut w.dc_reader[k], &w.trees, data, lo, hi);
    let dc = (first.wrapping_shr(shift2).wrapping_shl(shift)).wrapping_sub(weighted);
    let second = read_escaped(&mut w.dc_reader[k], &w.trees, data, lo, hi);
    let range = (max - min).clamp(0, 511) as usize;
    let contrast = RECIP
        .get(range)
        .copied()
        .unwrap_or(0)
        .wrapping_mul(second.wrapping_shr(shift2));
    for (a, &d) in acc.iter_mut().zip(diff.iter()) {
        *a = dc.wrapping_add(contrast.wrapping_mul(d)).wrapping_add(*a);
    }
    let mut res = [0u8; 16];
    for (i, r) in res.iter_mut().enumerate() {
        let index = (pred[i] as i32)
            .wrapping_add(acc[i].wrapping_shr(shift))
            .wrapping_add(0x80);
        *r = tbl(index);
    }
    put4(out, dst, stride, &res);
}

/// Predicts a block of plane `i` from the reference picture, with a residual
/// (decomp fn_800E3E3C). Mode 6 is a raw copy, mode 0 a plain prediction.
#[allow(clippy::too_many_arguments)]
fn mc_block_planes(
    w: &mut Work,
    data: &[u8],
    out: &mut [u8],
    refsrc: RefSrc,
    cur: &[Cursor; 3],
    x: i32,
    y: i32,
) {
    let w0 = w.plane[0].width as isize;
    let luma_base = cur[0].plane_off + (x >> 1) as isize + (((y >> 1) - 0x10) as isize * w0 - 0x20);
    let (xf, yf) = (x & 1 != 0, y & 1 != 0);
    for i in 0..3 {
        let (index, offset, width, h_shift, v_shift, scale) = {
            let p = &w.plane[i];
            (
                p.block_index,
                p.block_offset,
                p.width as isize,
                p.h_shift,
                p.v_shift,
                p.scale,
            )
        };
        let src = cur[i].plane_off
            + (x >> (h_shift + 1)) as isize
            + (y >> (v_shift + 1)) as isize * width;
        for j in 0..scale {
            let idx = index[j];
            let dst = cur[i].dst + offset[j];
            let mode = cell_at(&w.plane[i], cur[i].data + idx).mode & 0xF;
            if mode == 6 {
                copy_raw(out, dst, width, &mut w.stream[i], data);
            } else if mode == 0 {
                let block = mc_hpel(refsrc.get(out), src + offset[j], width, xf, yf);
                put_block(out, dst, width, &block);
            } else {
                residual_block(
                    w,
                    data,
                    out,
                    dst,
                    refsrc,
                    src + offset[j],
                    width,
                    mode,
                    luma_base,
                    w0,
                    i,
                    xf,
                    yf,
                );
            }
        }
    }
}

/// Predicts a macroblock with a half-pel motion vector (decomp fn_800E32E8).
fn mc_block_plain(out: &mut [u8], refsrc: RefSrc, w: &Work, cur: &[Cursor; 3], x: i32, y: i32) {
    let (xf, yf) = (x & 1 != 0, y & 1 != 0);
    for i in 0..3 {
        let p = &w.plane[i];
        let width = p.width as isize;
        let dx = (x >> (p.h_shift + 1)) as isize;
        let src = cur[i].plane_off + dx + (y >> (p.v_shift + 1)) as isize * width;
        for &off in p.block_offset.iter().take(p.scale) {
            let block = mc_hpel(refsrc.get(out), src + off, width, xf, yf);
            put_block(out, cur[i].dst + off, width, &block);
        }
    }
}

/// The motion vector shift of a reference set. The decomp indexes its two-entry arrays
/// with a set of 2; in the work buffer that reads the first Y shift, and past the end the
/// Y table reads 0.
fn mv_shift(w: &Work, set: usize, x: bool) -> u32 {
    if x {
        if set < 2 {
            w.mv_shift_x[set] as u32
        } else {
            w.mv_shift_y.get(set - 2).copied().unwrap_or(0) as u32
        }
    } else {
        w.mv_shift_y.get(set).copied().unwrap_or(0) as u32
    }
}

/// Decodes a predicted picture into `out` (decomp fn_800E46D4).
fn decode_mc_picture(
    w: &mut Work,
    seq: &Seq,
    data: &[u8],
    out: &mut [u8],
    refs: [RefSrc; 2],
    plane_off: [usize; 3],
) {
    let mut cur = init_mc_handler(w, plane_off);
    decode_tags(w, data, seq, &mut cur);
    for (i, c) in cur.iter_mut().enumerate() {
        c.out = plane_off[i] as isize;
        c.data = w.plane[i].data;
        c.data2 = w.plane[i].data;
    }
    let mut ref_set: i32 = -1;
    let mut mvx: i32 = 0;
    let mut mvy: i32 = 0;
    for y in (0..seq.height).step_by(8) {
        for c in cur.iter_mut() {
            c.dst = c.out;
        }
        for x in (0..seq.width).step_by(8) {
            let tag = cell_at(&w.plane[0], cur[0].data).mode;
            let ref_sel = ((tag >> 5) & 3) as i32;
            if ref_sel == 0 {
                mcblock_dc_nest(w, data, out, &cur);
            } else {
                let which = ref_sel - 1;
                if which != ref_set {
                    ref_set = which;
                    let frame = if which == 0 { 0 } else { 1 };
                    for c in cur.iter_mut() {
                        c.ref_frame = frame;
                    }
                    mvy = 0;
                    mvx = 0;
                }
                let set = ref_set as usize;
                let shift_x = mv_shift(w, set, true);
                let range_x = 1i32.wrapping_shl(shift_x.wrapping_add(5));
                mvx = mvx.wrapping_add(read_mv(&mut w.mv_reader[0], &w.trees, data, shift_x));
                if mvx >= range_x {
                    mvx = mvx.wrapping_sub(range_x.wrapping_mul(2));
                } else if mvx < -range_x {
                    mvx = mvx.wrapping_add(range_x.wrapping_mul(2));
                }
                let shift_y = mv_shift(w, set, false);
                let range_y = 1i32.wrapping_shl(shift_y.wrapping_add(5));
                mvy = mvy.wrapping_add(read_mv(&mut w.mv_reader[1], &w.trees, data, shift_y));
                if mvy >= range_y {
                    mvy = mvy.wrapping_sub(range_y.wrapping_mul(2));
                } else if mvy < -range_y {
                    mvy = mvy.wrapping_add(range_y.wrapping_mul(2));
                }
                let px_x = (x as i32).wrapping_mul(2).wrapping_add(mvx);
                let px_y = (y as i32).wrapping_mul(2).wrapping_add(mvy);
                let refsrc = refs[cur[0].ref_frame];
                if (tag >> 4) & 1 == 0 {
                    mc_block_planes(w, data, out, refsrc, &cur, px_x, px_y);
                } else {
                    mc_block_plain(out, refsrc, w, &cur, px_x, px_y);
                }
            }
            for c in cur.iter_mut() {
                c.dst += c.block_step;
                c.data += c.h_scale;
            }
        }
        for c in cur.iter_mut() {
            c.out += c.row_step;
            c.data2 += c.v_stride;
            c.data = c.data2;
        }
    }
}

/// Decodes a predicted or bidirectional picture (decomp HVQM4DecodeBpic).
fn decode_bpic(
    w: &mut Work,
    seq: &Seq,
    data: &[u8],
    out: &mut [u8],
    refs: [RefSrc; 2],
    plane_off: [usize; 3],
) -> Result<()> {
    let blocks = 0x4C;
    w.shift = byte(data, 1);
    w.shift2 = byte(data, 0);
    w.mv_shift_x = [byte(data, 2), byte(data, 4)];
    w.mv_shift_y = [byte(data, 3), byte(data, 5)];
    setup_reader(&mut w.value_reader[0], data, blocks, 0);
    setup_reader(&mut w.run_reader[0], data, blocks, 1);
    setup_reader(&mut w.value_reader[1], data, blocks, 2);
    setup_reader(&mut w.run_reader[1], data, blocks, 3);
    setup_reader(&mut w.dc_reader[0], data, blocks, 4);
    setup_reader(&mut w.weight_reader[0], data, blocks, 5);
    setup_raw_stream(&mut w.stream[0], data, blocks, 6);
    setup_reader(&mut w.dc_reader[1], data, blocks, 7);
    setup_reader(&mut w.weight_reader[1], data, blocks, 8);
    setup_raw_stream(&mut w.stream[1], data, blocks, 9);
    setup_reader(&mut w.dc_reader[2], data, blocks, 10);
    setup_reader(&mut w.weight_reader[2], data, blocks, 11);
    setup_raw_stream(&mut w.stream[2], data, blocks, 12);
    setup_reader(&mut w.mv_reader[0], data, blocks, 13);
    setup_reader(&mut w.mv_reader[1], data, blocks, 14);
    setup_reader(&mut w.tag_reader[1], data, blocks, 15);
    setup_reader(&mut w.tag_reader[0], data, blocks, 16);
    read_tree(&mut w.trees, &mut w.value_reader[0], data, false, 0)?;
    read_tree(&mut w.trees, &mut w.run_reader[0], data, false, 0)?;
    read_tree(
        &mut w.trees,
        &mut w.dc_reader[0],
        data,
        true,
        byte(data, 0) as u32,
    )?;
    read_tree(&mut w.trees, &mut w.weight_reader[0], data, false, 2)?;
    read_tree(&mut w.trees, &mut w.mv_reader[0], data, true, 0)?;
    read_tree(&mut w.trees, &mut w.tag_reader[1], data, false, 0)?;
    w.escape_low = 0x7Fi32.wrapping_shl(byte(data, 0) as u32) as i16;
    w.escape_high = (-0x80i32).wrapping_shl(byte(data, 0) as u32) as i16;
    decode_mc_picture(w, seq, data, out, refs, plane_off);
    Ok(())
}

// ---------------------------------------------------------------------------
// Decoder state across frames
// ---------------------------------------------------------------------------

/// The decoder: the work buffer and the three picture buffers, rotated as the helper
/// rotates them (past, present and future).
struct Decoder {
    seq: Seq,
    work: Work,
    pics: [Vec<u8>; 3],
    past: usize,
    present: usize,
    future: usize,
    plane_off: [usize; 3],
}

impl Decoder {
    fn new(header: &Header) -> Result<Self> {
        let seq = Seq {
            width: header.width as usize,
            height: header.height as usize,
        };
        let work = Work::new(&seq, header.h_samp, header.v_samp);
        let (p0, p1, p2) = (
            work.plane[0].pixels,
            work.plane[1].pixels,
            work.plane[2].pixels,
        );
        let total = p0 + p1 + p2;
        Ok(Decoder {
            seq,
            work,
            pics: [vec![0; total], vec![0; total], vec![0; total]],
            past: 0,
            present: 1,
            future: 2,
            plane_off: [0, p0, p0 + p1],
        })
    }

    /// Decodes one video frame into the present picture and returns its display index.
    /// Call `yuv` for the picture, then `finish_frame`.
    fn decode_frame(&mut self, gop_start: u32, frame_type: u16, frame: &[u8]) -> Result<u32> {
        let disp = be32(frame, 0);
        let data = frame.get(4..).unwrap_or(&[]);
        if frame_type != B_FRAME {
            std::mem::swap(&mut self.past, &mut self.future);
        }
        let mut out = std::mem::take(&mut self.pics[self.present]);
        let result = match frame_type {
            I_FRAME => decode_ipic(&mut self.work, data, &mut out, self.plane_off),
            P_FRAME => {
                // movie.c passes (present, past): U reads past, V reads the picture being decoded
                let past = &self.pics[self.past][..];
                let refs = [RefSrc::Pic(past), RefSrc::Current];
                decode_bpic(
                    &mut self.work,
                    &self.seq,
                    data,
                    &mut out,
                    refs,
                    self.plane_off,
                )
            }
            B_FRAME => {
                let refs = [
                    RefSrc::Pic(&self.pics[self.past][..]),
                    RefSrc::Pic(&self.pics[self.future][..]),
                ];
                decode_bpic(
                    &mut self.work,
                    &self.seq,
                    data,
                    &mut out,
                    refs,
                    self.plane_off,
                )
            }
            other => Err(anyhow::anyhow!(
                "HVQM4: unknown video frame type 0x{other:x}"
            )),
        };
        self.pics[self.present] = out;
        result?;
        Ok(gop_start.wrapping_add(disp))
    }

    /// The present picture as planes.
    fn yuv(&self) -> YuvFrame<'_> {
        let pic = &self.pics[self.present];
        let (p0, p1) = (self.work.plane[0].pixels, self.work.plane[1].pixels);
        let chroma = &self.work.plane[1];
        YuvFrame {
            width: self.seq.width,
            height: self.seq.height,
            chroma_width: chroma.width,
            chroma_height: chroma.height,
            y: pic.get(..p0).unwrap_or(&[]),
            u: pic.get(p0..p0 + p1).unwrap_or(&[]),
            v: pic.get(p0 + p1..).unwrap_or(&[]),
        }
    }

    /// Rotates the picture buffers after a frame (the helper's swap after each non-B frame).
    fn finish_frame(&mut self, frame_type: u16) {
        if frame_type != B_FRAME {
            std::mem::swap(&mut self.present, &mut self.future);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal valid file header: one block, the given frame counts.
    fn header_bytes(width: u16, height: u16, blocks: u32, video: u32, audio: u32) -> Vec<u8> {
        let mut raw = vec![0u8; HEADER_SIZE];
        raw[..16].copy_from_slice(MAGIC_13);
        raw[0x10..0x14].copy_from_slice(&(HEADER_SIZE as u32).to_be_bytes());
        raw[0x18..0x1C].copy_from_slice(&blocks.to_be_bytes());
        raw[0x1C..0x20].copy_from_slice(&video.to_be_bytes());
        raw[0x20..0x24].copy_from_slice(&audio.to_be_bytes());
        raw[0x24..0x28].copy_from_slice(&33333u32.to_be_bytes());
        raw[0x34..0x36].copy_from_slice(&width.to_be_bytes());
        raw[0x36..0x38].copy_from_slice(&height.to_be_bytes());
        raw[0x38] = 2;
        raw[0x39] = 2;
        raw[0x3C] = 2;
        raw[0x40..0x44].copy_from_slice(&32028u32.to_be_bytes());
        raw
    }

    #[test]
    fn yuv_black_and_white() {
        let y = [16u8, 235];
        let u = [128u8];
        let v = [128u8];
        let frame = YuvFrame {
            width: 2,
            height: 1,
            chroma_width: 1,
            chroma_height: 1,
            y: &y,
            u: &u,
            v: &v,
        };
        let mut rgb = Vec::new();
        yuv_to_rgb(&frame, &mut rgb);
        assert_eq!(&rgb[..3], &[0, 0, 0]);
        assert_eq!(&rgb[3..6], &[255, 255, 255]);
    }

    #[test]
    fn yuv_to_rgb_matches_the_per_pixel_formula() {
        // Every sample value appears in Y, U and V. Each pixel is checked against the
        // formula applied to its own samples.
        let (w, h, cw, ch) = (32usize, 32usize, 16usize, 16usize);
        let y: Vec<u8> = (0..w * h).map(|i| (i % 256) as u8).collect();
        let u: Vec<u8> = (0..cw * ch).map(|i| (i % 256) as u8).collect();
        let v: Vec<u8> = (0..cw * ch).map(|i| (255 - i % 256) as u8).collect();
        let frame = YuvFrame {
            width: w,
            height: h,
            chroma_width: cw,
            chroma_height: ch,
            y: &y,
            u: &u,
            v: &v,
        };
        let mut rgb = Vec::new();
        yuv_to_rgb(&frame, &mut rgb);
        assert_eq!(rgb.len(), w * h * 3);
        for i in 0..h {
            for j in 0..w {
                let ci = (i / 2) * cw + j / 2;
                let (yv, uv, vv) = (y[i * w + j] as f32, u[ci] as f32, v[ci] as f32);
                let yy = 1.164383f32 * (yv - 16.0);
                let (uu, vv) = (uv - 128.0, vv - 128.0);
                let want = [
                    clamp_u8(yy + 1.596027f32 * vv),
                    clamp_u8(yy - 0.391762f32 * uu - 0.812968f32 * vv),
                    clamp_u8(yy + 2.017232f32 * uu),
                ];
                let o = (i * w + j) * 3;
                assert_eq!(&rgb[o..o + 3], &want, "pixel ({i}, {j})");
            }
        }
    }

    #[test]
    fn rejects_bad_magic_and_short_input() {
        assert!(parse_header(&[0u8; 10]).is_err());
        let mut raw = header_bytes(16, 16, 1, 0, 0);
        raw[0] = b'X';
        assert!(parse_header(&raw).is_err());
    }

    #[test]
    fn open_rejects_inconsistent_blocks() {
        // One block that claims a video frame but has no bytes after its header.
        let mut data = header_bytes(16, 16, 1, 1, 0);
        data.extend_from_slice(&[0u8; 4]); // first word (unused)
        data.extend_from_slice(&0u32.to_be_bytes()); // block size
        data.extend_from_slice(&1u32.to_be_bytes()); // video frames
        data.extend_from_slice(&0u32.to_be_bytes()); // audio frames
        data.extend_from_slice(&0x0100_0000u32.to_be_bytes());
        assert!(Hvqm4::open(&data).is_err());
    }

    #[test]
    fn random_picture_data_does_not_panic() {
        // A structurally valid 32x32 movie whose one I frame is pseudo-random bytes.
        let mut seed: u32 = 0x1234_5678;
        for round in 0..64 {
            let frame_len = 4 + 0x48 + 512 + round * 37;
            let mut frame = vec![0u8; frame_len];
            for b in frame.iter_mut() {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                *b = (seed >> 16) as u8;
            }
            frame[..4].copy_from_slice(&0u32.to_be_bytes());
            let mut data = header_bytes(32, 32, 1, 1, 0);
            let block_size = 8 + frame_len as u32;
            data.extend_from_slice(&[0u8; 4]);
            data.extend_from_slice(&block_size.to_be_bytes());
            data.extend_from_slice(&1u32.to_be_bytes());
            data.extend_from_slice(&0u32.to_be_bytes());
            data.extend_from_slice(&0x0100_0000u32.to_be_bytes());
            data.extend_from_slice(&1u16.to_be_bytes());
            data.extend_from_slice(&(I_FRAME).to_be_bytes());
            data.extend_from_slice(&(frame_len as u32).to_be_bytes());
            data.extend_from_slice(&frame);
            let movie = Hvqm4::open(&data).expect("structure is valid");
            let mut frames = 0;
            let _ = movie.decode_rgb(|_, rgb| {
                assert_eq!(rgb.len(), 32 * 32 * 3);
                frames += 1;
            });
            assert!(frames <= 1);
        }
    }
}
