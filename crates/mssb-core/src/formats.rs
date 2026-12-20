//! Port of zzzzdat/formats.py.
//!
//! Recognise and parse the file formats found inside ZZZZ.dat entries.
//!
//! Everything here was worked out from the data itself (there is no format
//! documentation in the decomp repo). Known shapes:
//!
//! * **Section container** - header of big-endian u32 section offsets, the first
//!   of which is the header size (0x20, 0x40, 0x60 ...). Unused slots are zero.
//!   Sections are individually typed; the most useful is the texture table.
//! * **Texture table** - 0x20-byte records:
//!
//!   ```text
//!   u16 count (first record only, else 0)
//!   u16 pad
//!   u32 data offset (relative to the table start)
//!   u32 tlut offset (palette formats)
//!   u16 height, u16 width      (SDK TEXHeader order: height first)
//!   u8  flags[4]   (wrap s, wrap t, filter, ?)
//!   f32 LOD bias
//!   u16 pad, u8 mip levels, u8 GX texture format
//!   u16 tlut entries, u8 tlut format, u8 pad
//!   ```
//!
//! * **HVQM4** - Nintendo's HVQM4 1.3 movie container ("HVQM4 1.3" magic).
//! * **DSP-ADPCM** - raw 8-byte DSP frames (header nibble byte < 0x80 on every
//!   8th byte); this is how the un-indexed audio region looks.
//! * **0x007B7960 block** - `u32 magic, u32 a, u32 count, u32 b` then `count`
//!   fixed-stride records. As a small container section it holds an object's
//!   transform floats and ends with its source file name (e.g. `stadium0.gpc`).
//!   The 544 standalone files of this kind (kind "anim") are large, carry no
//!   names, hold s16 keyframe-looking data, and are pointed at by the DOL's
//!   per-character tables, so they are most likely animation sets. Unverified.
//! * **0x005BBC61 / 0x00184300** - geometry chunks that end with the name of the
//!   `.tpl` texture set they use plus group names (`Group01`...).
//!
//! Asset names embedded this way are collected into `FileInfo.names`; the first
//! `.gpc` name is the best human label for an entry.

use anyhow::{anyhow, Result};
use serde::{Serialize, Serializer};

use crate::{dsp, gx, musyx, presets, song, text};

/// Python slicing `data[start:end]`: the bounds clamp to the data.
pub(crate) fn span(data: &[u8], start: usize, end: usize) -> &[u8] {
    let s = start.min(data.len());
    let e = end.min(data.len()).max(s);
    &data[s..e]
}

/// Python's `round(x, ndigits)` for a float: correctly rounded from the exact
/// binary value, ties to even.
pub fn py_round(x: f64, ndigits: usize) -> f64 {
    format!("{:.*}", ndigits, x).parse().unwrap_or(x)
}

/// Python `struct.unpack_from(">N...", data, pos)` for one big-endian field.
fn be_bytes<const N: usize>(data: &[u8], pos: usize) -> Option<[u8; N]> {
    data.get(pos..pos.checked_add(N)?)?.try_into().ok()
}

fn be_u16(data: &[u8], pos: usize) -> Option<u16> {
    be_bytes::<2>(data, pos).map(u16::from_be_bytes)
}

fn be_u32(data: &[u8], pos: usize) -> Option<u32> {
    be_bytes::<4>(data, pos).map(u32::from_be_bytes)
}

fn hex_flags<S: Serializer>(flags: &[u8; 4], s: S) -> Result<S::Ok, S::Error> {
    let hex: String = flags.iter().map(|b| format!("{b:02x}")).collect();
    s.serialize_str(&hex)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Texture {
    pub index: usize,
    /// absolute offset of the table this texture belongs to
    pub base: usize,
    /// relative to base
    pub data_offset: usize,
    pub tlut_offset: usize,
    pub width: usize,
    pub height: usize,
    #[serde(serialize_with = "hex_flags")]
    pub flags: [u8; 4],
    pub fmt: u32,
    pub tlut_count: usize,
    pub tlut_fmt: u32,
    pub mips: u32,
    pub lod_bias: f64,
}

impl Texture {
    /// The GX format name, or `fmtN` for a number the table does not know.
    pub fn fmt_name(&self) -> String {
        gx::format_name(self.fmt)
            .map(str::to_string)
            .unwrap_or_else(|| format!("fmt{}", self.fmt))
    }

    /// Bytes the base level takes in its GX format.
    pub fn data_size(&self) -> Result<usize> {
        gx::encoded_size(self.fmt, self.width, self.height)
    }

    /// Absolute offset of the base level's pixel data.
    pub fn abs_data_offset(&self) -> usize {
        self.base + self.data_offset
    }

    /// RGBA8 pixels of the base level. `data` is the whole decompressed entry.
    pub fn decode_rgba(&self, data: &[u8]) -> Result<Vec<u8>> {
        let tlut = if matches!(self.fmt, gx::GX_TF_C4 | gx::GX_TF_C8 | gx::GX_TF_C14X2)
            && self.tlut_count != 0
        {
            let start = self.base + self.tlut_offset;
            Some(gx::decode_tlut(
                span(data, start, data.len()),
                self.tlut_fmt,
                self.tlut_count,
            )?)
        } else {
            None
        };
        let start = self.abs_data_offset();
        let size = self.data_size()?;
        gx::decode(
            self.fmt,
            self.width,
            self.height,
            span(data, start, start + size),
            tlut.as_deref(),
        )
    }

    /// The base level as a PNG file.
    pub fn decode_png(&self, data: &[u8]) -> Result<Vec<u8>> {
        gx::to_png(self.width, self.height, &self.decode_rgba(data)?)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Section {
    pub index: usize,
    pub offset: usize,
    pub size: usize,
    pub kind: &'static str,
    pub textures: Vec<Texture>,
    pub magic: u32,
}

fn valid_dim(v: usize) -> bool {
    (1..=1024).contains(&v)
}

/// One 0x20-byte texture record at `base + index * 0x20`, if it is a valid one.
fn texture_record(data: &[u8], base: usize, index: usize) -> Option<Texture> {
    let pos = base + index * 0x20;
    let rec = data.get(pos..)?.get(..0x20)?;
    let count = be_u16(rec, 0)?;
    let pad = be_u16(rec, 2)?;
    let doff = be_u32(rec, 4)? as usize;
    let toff = be_u32(rec, 8)? as usize;
    let h = be_u16(rec, 12)? as usize;
    let w = be_u16(rec, 14)? as usize;
    let flags: [u8; 4] = rec.get(16..20)?.try_into().ok()?;
    let lod = f32::from_be_bytes(rec.get(20..24)?.try_into().ok()?) as f64;
    let pad2 = be_u16(rec, 24)?;
    let mips = *rec.get(26)?;
    let fmt = *rec.get(27)? as u32;
    let tlut_n = be_u16(rec, 28)? as usize;
    let tlut_fmt = *rec.get(30)? as u32;
    let pad3 = *rec.get(31)?;
    if gx::format_name(fmt).is_none()
        || !valid_dim(w)
        || !valid_dim(h)
        || pad != 0
        || pad2 != 0
        || pad3 != 0
        || mips > 11
    {
        return None;
    }
    let size = gx::encoded_size(fmt, w, h).ok()?;
    if base + doff + size > data.len() {
        return None;
    }
    if index != 0 && count != 0 {
        return None;
    }
    Some(Texture {
        index,
        base,
        data_offset: doff,
        tlut_offset: toff,
        width: w,
        height: h,
        flags,
        fmt,
        tlut_count: tlut_n,
        tlut_fmt,
        mips: mips as u32,
        lod_bias: lod,
    })
}

/// Parse a texture table starting at `pos`; empty if it does not look like one.
pub fn parse_texture_table(data: &[u8], pos: usize) -> Vec<Texture> {
    let Some(first) = texture_record(data, pos, 0) else {
        return Vec::new();
    };
    let Some(count) = be_u16(data, pos).map(usize::from) else {
        return Vec::new();
    };
    if count == 0 || count > 4096 {
        return Vec::new();
    }
    let mut texs = vec![first];
    for i in 1..count {
        match texture_record(data, pos, i) {
            Some(t) => texs.push(t),
            None => return Vec::new(),
        }
    }
    texs
}

/// The sections of a container, `None` if the data is not one. Errors come from
/// the MusyX and song checks inside `classify_blob`, as they do in Python.
pub fn parse_container(data: &[u8]) -> Result<Option<Vec<Section>>> {
    if data.len() < 0x20 {
        return Ok(None);
    }
    let Some(hdr) = be_u32(data, 0) else {
        return Ok(None);
    };
    if !(0x20..=0x400).contains(&hdr) || hdr & 3 != 0 || hdr as usize >= data.len() {
        return Ok(None);
    }
    let n = (hdr / 4) as usize;
    let mut offs = Vec::with_capacity(n);
    for i in 0..n {
        match be_u32(data, i * 4) {
            Some(o) => offs.push(o),
            None => return Ok(None),
        }
    }
    if offs.first() != Some(&hdr) {
        return Ok(None);
    }
    let mut used: Vec<usize> = Vec::new();
    for &o in &offs {
        if o == 0 {
            continue;
        }
        if o as usize >= data.len() || o & 3 != 0 {
            return Ok(None);
        }
        used.push(o as usize);
    }
    // the table is usually in file order, but a prop pack (ball.gpc: ball,
    // shadow, bat, banana, egg...) lists shared sections more than once and
    // out of order, so each section runs to the next distinct offset after it
    let mut starts = used.clone();
    starts.sort_unstable();
    starts.dedup();
    if starts.len() < used.len() / 2 {
        return Ok(None);
    }
    let mut secs = Vec::with_capacity(used.len());
    for (i, &o) in used.iter().enumerate() {
        let k = starts.partition_point(|&x| x < o);
        let end = starts.get(k + 1).copied().unwrap_or(data.len());
        let textures = parse_texture_table(data, o);
        let kind = if textures.is_empty() {
            classify_blob(span(data, o, end))?
        } else {
            "textures"
        };
        secs.push(Section {
            index: i,
            offset: o,
            size: end - o,
            kind,
            textures,
            magic: be_u32(data, o).unwrap_or(0),
        });
    }
    Ok(Some(secs))
}

pub fn is_hvqm4(data: &[u8]) -> bool {
    data.starts_with(b"HVQM4 ")
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hvqm4Info {
    pub version: String,
    pub width: u16,
    pub height: u16,
    pub video_frames: u32,
    pub audio_frames: u32,
    pub usec_per_frame: u32,
    pub fps: f64,
    pub audio_hz: u32,
    pub body_size: u32,
}

/// Header fields of an HVQM4 movie. Errors when the header is cut short.
pub fn hvqm4_info(data: &[u8]) -> Result<Hvqm4Info> {
    let short = || anyhow!("HVQM4 header runs past the data");
    let bs = be_u32(data, 0x14).ok_or_else(short)?;
    let vframes = be_u32(data, 0x1C).ok_or_else(short)?;
    let aframes = be_u32(data, 0x20).ok_or_else(short)?;
    let usec = be_u32(data, 0x24).ok_or_else(short)?;
    let w = be_u16(data, 0x30).ok_or_else(short)?;
    let h = be_u16(data, 0x32).ok_or_else(short)?;
    let audio_hz = be_u32(data, 0x40).unwrap_or(0);
    // Python: data[:16].rstrip(b"\0").decode("ascii", "replace")
    let head = span(data, 0, 16);
    let end = head.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    let version: String = head[..end]
        .iter()
        .map(|&b| if b < 0x80 { b as char } else { '\u{FFFD}' })
        .collect();
    Ok(Hvqm4Info {
        version,
        width: w,
        height: h,
        video_frames: vframes,
        audio_frames: aframes,
        usec_per_frame: usec,
        fps: if usec != 0 {
            py_round(1e6 / usec as f64, 3)
        } else {
            0.0
        },
        audio_hz,
        body_size: bs,
    })
}

/// True when every 8th byte is a DSP frame header (< 0x80) and the
/// frame-header byte after it is not all zero.
pub fn looks_like_dsp_adpcm(data: &[u8]) -> bool {
    let n = data.len().min(0x4000) / 8;
    if data.len() < 0x2000 || n < 64 {
        return false;
    }
    if !(0..n).all(|i| data.get(i * 8).is_some_and(|&b| b < 0x80)) {
        return false;
    }
    let sum: u64 = (0..n)
        .filter_map(|i| data.get(i * 8 + 1))
        .map(|&b| b as u64)
        .sum();
    sum > 0
}

// Section/file type words. 0x005BBC61 is the version word of a Nintendo
// CharPipeline (C3) GeoPalette (see roeming/MSSB-Export-Models, helper_c3.py);
// the others sit in the same containers and are presumably the matching
// actor/animation/texture palettes.
const SECTION_KINDS: [(u32, &str); 4] = [
    (0x005BBC61, "geopalette"),
    (0x007B7960, "c3-7b7960"),
    (0x00184300, "c3-184300"),
    (0x00014300, "c3-014300"),
];

fn section_kind(magic: u32) -> Option<&'static str> {
    SECTION_KINDS
        .iter()
        .find(|(m, _)| *m == magic)
        .map(|(_, k)| *k)
}

/// The kind of a blob, as the first matching check says.
pub fn classify_blob(data: &[u8]) -> Result<&'static str> {
    if is_hvqm4(data) {
        return Ok("hvqm4");
    }
    if musyx::is_group(data)? {
        return Ok("musyx");
    }
    if !song::song_offsets(data)?.is_empty() {
        return Ok("songs");
    }
    if is_text_table(data) {
        return Ok("text");
    }
    if data.starts_with(b"AdGCForm") {
        return Ok("adgc");
    }
    let magic = be_u32(data, 0).unwrap_or(0);
    if let Some(kind) = section_kind(magic) {
        if magic != 0x007B7960 {
            return Ok(kind);
        }
    }
    if magic == 0 && data.len() >= 0x18 {
        // a GeoPalette whose version word is 0 (the Wario Palace and Toy Field field packs)
        let ndesc = be_u32(data, 12).unwrap_or(0);
        let pdesc = be_u32(data, 16).unwrap_or(0);
        if ndesc > 0 && ndesc <= 512 && pdesc == 0x14 {
            return Ok("geopalette");
        }
    }
    if data.starts_with(b"\x00\x7b\x79\x60") {
        return Ok("anim");
    }
    if !parse_texture_table(data, 0).is_empty() {
        return Ok("textures");
    }
    if looks_like_dsp_adpcm(data) {
        return Ok("dsp-adpcm");
    }
    Ok("unknown")
}

/// A name byte of the form `[A-Za-z0-9_]` (the regex's lookaround set).
fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// A name byte after the first letter: `[A-Za-z0-9_-]`.
fn is_name_char(b: u8) -> bool {
    is_word(b) || b == b'-'
}

/// Match `(?<![A-Za-z0-9_])[A-Za-z][A-Za-z0-9_\-]{0,39}\.(?:gpc|tpl)(?![A-Za-z0-9_])`
/// at `p`. Returns the end of the match. The name part has no `.`, so the only
/// candidate end is the first `.` after the run of name bytes.
fn name_at(data: &[u8], p: usize) -> Option<usize> {
    if p > 0 && data.get(p - 1).is_some_and(|&b| is_word(b)) {
        return None;
    }
    if !data.get(p)?.is_ascii_alphabetic() {
        return None;
    }
    // stop one past 40 so a long run is rejected without scanning all of it
    let mut j = p;
    while j < data.len() && j - p < 41 && is_name_char(data[j]) {
        j += 1;
    }
    if j - p > 40 || data.get(j) != Some(&b'.') {
        return None;
    }
    let ext = data.get(j + 1..j + 4)?;
    if ext != b"gpc".as_slice() && ext != b"tpl".as_slice() {
        return None;
    }
    if data.get(j + 4).is_some_and(|&b| is_word(b)) {
        return None;
    }
    Some(j + 4)
}

/// Distinct embedded asset names (*.gpc models, *.tpl texture sets), in order.
pub fn find_names(data: &[u8], limit: usize) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut p = 0;
    while p < data.len() {
        match name_at(data, p) {
            Some(end) => {
                let name = String::from_utf8_lossy(&data[p..end]).into_owned();
                if !seen.contains(&name) {
                    seen.push(name);
                }
                if seen.len() >= limit {
                    break;
                }
                p = end;
            }
            None => p += 1,
        }
    }
    seen
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Audio {
    pub pos: usize,
    pub kind: &'static str,
    pub rate: u32,
    pub channels: u32,
    pub seconds: f64,
    pub samples: usize,
    #[serde(rename = "loop")]
    pub looped: bool,
    /// MusyX samples only
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// MusyX samples only
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SfxInfo {
    pub id: u16,
    #[serde(rename = "macro")]
    pub macro_id: u16,
    pub priority: u8,
    /// indexes into the group's samples
    pub streams: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SongInfo {
    pub n: usize,
    pub offset: usize,
    pub bpm: u32,
    pub tracks: usize,
    pub notes: usize,
    pub seconds: f64,
    pub tempo: usize,
    pub channels: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TextInfo {
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GroupInfo {
    pub id: u16,
    #[serde(rename = "type")]
    pub typ: u16,
    pub kind: &'static str,
    pub samples: usize,
    pub sfx: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileInfo {
    pub kind: &'static str,
    pub sections: Vec<Section>,
    pub textures: Vec<Texture>,
    pub hvqm4: Option<Hvqm4Info>,
    pub names: Vec<String>,
    /// {pos, kind, rate, channels, seconds, samples, loop, label?, note?}
    pub audio: Vec<Audio>,
    /// MusyX groups
    pub sfx: Vec<SfxInfo>,
    /// sequenced songs
    pub songs: Vec<SongInfo>,
    /// text string tables
    pub text: Option<TextInfo>,
    /// character stats + line-ups
    pub roster: Option<presets::Summary>,
    /// MusyX groups
    pub group: Option<GroupInfo>,
    pub musyx: Option<musyx::Group>,
}

impl FileInfo {
    fn new(kind: &'static str) -> Self {
        FileInfo {
            kind,
            sections: Vec::new(),
            textures: Vec::new(),
            hvqm4: None,
            names: Vec::new(),
            audio: Vec::new(),
            sfx: Vec::new(),
            songs: Vec::new(),
            text: None,
            roster: None,
            group: None,
            musyx: None,
        }
    }

    /// The first `.gpc` name, else the first name, else "".
    pub fn label(&self) -> String {
        if let Some(gpc) = self.names.iter().find(|n| n.ends_with(".gpc")) {
            return gpc.clone();
        }
        self.names.first().cloned().unwrap_or_default()
    }

    /// The file's own textures, then each section's, with the section (None for the file's own).
    pub fn all_textures(&self) -> Vec<(Option<&Section>, &Texture)> {
        let mut out: Vec<(Option<&Section>, &Texture)> =
            self.textures.iter().map(|t| (None, t)).collect();
        for s in &self.sections {
            out.extend(s.textures.iter().map(|t| (Some(s), t)));
        }
        out
    }
}

pub const REL_NAMES: [(u32, &str); 3] = [(1, "debug.rel"), (2, "menus.rel"), (3, "game.rel")];

/// A relocatable module (the game's overlay code, kept compressed in
/// aaaa.dat): OSModuleInfo id, next, prev, numSections, ...
pub fn is_rel(data: &[u8]) -> bool {
    if data.len() < 0x40 {
        return false;
    }
    let (Some(mid), Some(nxt), Some(prev), Some(nsec)) = (
        be_u32(data, 0),
        be_u32(data, 4),
        be_u32(data, 8),
        be_u32(data, 12),
    ) else {
        return false;
    };
    (1..=16).contains(&mid) && nxt == 0 && prev == 0 && (1..=64).contains(&nsec)
}

/// What a ZZZZ.dat entry is, and what is in it. Errors where the Python
/// raises (a struct unpack or a parser running past the data).
pub fn identify(data: &[u8]) -> Result<FileInfo> {
    if is_hvqm4(data) {
        let mut fi = FileInfo::new("hvqm4");
        fi.hvqm4 = Some(hvqm4_info(data)?);
        return Ok(fi);
    }
    if is_rel(data) {
        let mid = be_u32(data, 0).unwrap_or(0);
        let sections = be_u32(data, 12).unwrap_or(0);
        let mut fi = FileInfo::new("rel");
        let known = REL_NAMES
            .iter()
            .find(|(m, _)| *m == mid)
            .map(|(_, n)| n.to_string());
        fi.names = vec![
            known.unwrap_or_else(|| format!("module {mid}.rel")),
            format!("code module {mid}, {sections} sections"),
        ];
        // code: nothing in it is a sound, whatever the sample scanner finds
        return Ok(fi);
    }
    if musyx::is_group(data)? {
        return musyx_info(data);
    }
    if !song::song_offsets(data)?.is_empty() {
        return songs_info(data);
    }
    if is_text_table(data) {
        let n = be_u16(data, 0).unwrap_or(0) as usize;
        let mut fi = FileInfo::new("text");
        fi.text = Some(TextInfo { count: n });
        fi.names = vec![format!("Text strings ({n})")];
        return Ok(fi);
    }
    if presets::is_roster(data) {
        let s = presets::summary(data);
        let mut fi = FileInfo::new("roster");
        fi.names = vec![format!(
            "Character stats ({}) and line-ups ({})",
            s.rows, s.lineups
        )];
        fi.roster = Some(s);
        return Ok(fi);
    }
    let texs = parse_texture_table(data, 0);
    let mut fi = if !texs.is_empty() {
        let mut fi = FileInfo::new("textures");
        fi.textures = texs;
        fi
    } else {
        match parse_container(data)? {
            Some(secs) if !secs.is_empty() => {
                let mut fi = FileInfo::new("container");
                fi.sections = secs;
                fi
            }
            _ => FileInfo::new(classify_blob(data)?),
        }
    };
    if !matches!(fi.kind, "dsp-adpcm" | "musyx" | "songs" | "text" | "roster") {
        fi.names = find_names(data, 64);
    }
    for (pos, h) in dsp::find_dsp_streams(data, 4, 256) {
        fi.audio.push(Audio {
            pos,
            kind: "dsp-adpcm",
            rate: h.sample_rate,
            channels: 1,
            seconds: py_round(h.seconds(), 2),
            samples: h.sample_count as usize,
            looped: h.loop_flag != 0,
            label: None,
            note: None,
        });
    }
    Ok(fi)
}

pub fn is_text_table(data: &[u8]) -> bool {
    text::is_table(data)
}

pub fn songs_info(data: &[u8]) -> Result<FileInfo> {
    let mut fi = FileInfo::new("songs");
    for (n, s) in song::parse_songs(data)?.iter().enumerate() {
        fi.songs.push(SongInfo {
            n,
            offset: s.offset,
            bpm: s.bpm,
            tracks: s.track_count,
            notes: s.notes(),
            seconds: py_round(s.seconds(), 1),
            tempo: s.tempo.len(),
            channels: s.channels.iter().copied().filter(|&c| c != 0xFF).collect(),
        });
    }
    fi.names = vec![format!("Sequenced songs ({})", fi.songs.len())];
    Ok(fi)
}

/// Python's `str.capitalize` for the group kinds.
fn capitalize(s: &str) -> String {
    let mut cs = s.chars();
    match cs.next() {
        Some(c) => c
            .to_uppercase()
            .chain(cs.flat_map(|c| c.to_lowercase()))
            .collect(),
        None => String::new(),
    }
}

pub fn musyx_info(data: &[u8]) -> Result<FileInfo> {
    let Some(g) = musyx::parse_group(data)? else {
        return Ok(FileInfo::new("musyx"));
    };
    let mut fi = FileInfo::new("musyx");
    // a later sample with the same id wins, as the Python dict comprehension does
    let mut stream_of = std::collections::HashMap::new();
    for (n, s) in g.samples.iter().enumerate() {
        stream_of.insert(s.id, n);
    }
    let mut users: std::collections::HashMap<u16, Vec<u16>> = std::collections::HashMap::new();
    for f in &g.sfx {
        for &sid in &f.samples {
            users.entry(sid).or_default().push(f.id);
        }
    }
    for (n, s) in g.samples.iter().enumerate() {
        let used: &[u16] = users.get(&s.id).map_or(&[], Vec::as_slice);
        let label = if used.is_empty() {
            format!("sample {:#x}", s.id)
        } else {
            let ids: Vec<String> = used.iter().take(4).map(|u| format!("{u:#x}")).collect();
            let more = if used.len() > 4 { " …" } else { "" };
            format!("sample {:#x} · sfx {}{}", s.id, ids.join(", "), more)
        };
        fi.audio.push(Audio {
            pos: n,
            kind: "musyx",
            rate: s.rate,
            channels: 1,
            seconds: py_round(s.seconds(), 2),
            samples: s.count as usize,
            looped: s.loop_length != 0,
            label: Some(label),
            note: Some(s.base_note),
        });
    }
    fi.sfx = g
        .sfx
        .iter()
        .map(|f| SfxInfo {
            id: f.id,
            macro_id: f.macro_id,
            priority: f.priority,
            streams: f
                .samples
                .iter()
                .filter_map(|s| stream_of.get(s).copied())
                .collect(),
        })
        .collect();
    let kind = g.kind();
    fi.group = Some(GroupInfo {
        id: g.id,
        typ: g.typ,
        kind,
        samples: g.samples.len(),
        sfx: g.sfx.len(),
    });
    fi.names = vec![format!("{} group {}", capitalize(kind), g.id)];
    fi.musyx = Some(g);
    Ok(fi)
}

/// FileInfo for a disc .adp (DTK) stream, which has no header to parse.
pub fn dtk_info(size: usize) -> FileInfo {
    let mut fi = FileInfo::new("dtk-adpcm");
    fi.audio.push(Audio {
        pos: 0,
        kind: "dtk-adpcm",
        rate: dsp::DTK_RATE,
        channels: 2,
        seconds: py_round(dsp::dtk_seconds(size), 2),
        samples: size / dsp::DTK_FRAME * 28,
        looped: false,
        label: None,
        note: None,
    });
    fi
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bare texture table, as `tests/test_texedit.py::_texture_file` builds
    /// it: each entry is (w, h, fmt, mips, tlut_fmt, tlut_count).
    fn texture_file(entries: &[(usize, usize, u32, u32, u32, usize)]) -> Vec<u8> {
        let n = entries.len();
        let mut table = vec![0u8; 0x20 * n];
        let mut body: Vec<u8> = Vec::new();
        let base = 0x20 * n;
        for (i, &(w, h, fmt, mips, tf, tc)) in entries.iter().enumerate() {
            let mut toff = 0;
            if tc != 0 {
                toff = base + body.len();
                body.resize(body.len() + tc * 2, 0);
            }
            let doff = base + body.len();
            let (mut lw, mut lh) = (w, h);
            for _ in 0..=mips {
                let size = gx::encoded_size(fmt, lw, lh).unwrap_or(0);
                body.resize(body.len() + size, 0);
                lw = (lw / 2).max(1);
                lh = (lh / 2).max(1);
            }
            while !body.len().is_multiple_of(32) {
                body.push(0);
            }
            let count: u16 = if i == 0 { n as u16 } else { 0 };
            let rec = &mut table[i * 0x20..(i + 1) * 0x20];
            rec[0..2].copy_from_slice(&count.to_be_bytes());
            rec[4..8].copy_from_slice(&(doff as u32).to_be_bytes());
            rec[8..12].copy_from_slice(&(toff as u32).to_be_bytes());
            rec[12..14].copy_from_slice(&(h as u16).to_be_bytes());
            rec[14..16].copy_from_slice(&(w as u16).to_be_bytes());
            rec[16..20].copy_from_slice(&[1, 1, 1, 1]);
            rec[26] = mips as u8;
            rec[27] = fmt as u8;
            rec[28..30].copy_from_slice(&(tc as u16).to_be_bytes());
            rec[30] = tf as u8;
        }
        table.extend(body);
        table
    }

    #[test]
    fn texture_table_identifies() {
        let data = texture_file(&[(16, 8, 14, 1, 0, 0), (8, 8, 9, 0, 2, 256)]);
        let fi = identify(&data).expect("identify");
        assert_eq!(fi.kind, "textures");
        assert_eq!(fi.textures.len(), 2);
        let t0 = &fi.textures[0];
        assert_eq!((t0.width, t0.height, t0.fmt, t0.mips), (16, 8, 14, 1));
        assert_eq!(t0.fmt_name(), "CMPR");
        assert_eq!(t0.flags, [1, 1, 1, 1]);
        assert_eq!(fi.textures[1].tlut_count, 256);
        assert_eq!(classify_blob(&data).expect("classify"), "textures");
    }

    #[test]
    fn texture_decode_has_no_panic_on_short_data() {
        let data = texture_file(&[(16, 8, 14, 0, 0, 0)]);
        let fi = identify(&data).expect("identify");
        let t = &fi.textures[0];
        assert_eq!(t.decode_rgba(&data).map(|v| v.len()).ok(), Some(16 * 8 * 4));
        let _ = t.decode_rgba(&data[..10]);
    }

    #[test]
    fn rounding_is_python_round() {
        assert_eq!(py_round(0.125, 2), 0.12);
        assert_eq!(py_round(0.375, 2), 0.38);
        assert_eq!(py_round(2.5, 0), 2.0);
        assert_eq!(py_round(1e6 / 3.0, 3), 333333.333);
    }

    #[test]
    fn names_follow_the_regex() {
        let data = b"xx stadium0.gpc, ball.tpl! a-b.gpc-z 9bad.gpc .gpc gpc.gpcx";
        assert_eq!(
            find_names(data, 64),
            vec!["stadium0.gpc", "ball.tpl", "a-b.gpc"]
        );
        // a 41-byte name is too long; 40 is the limit
        let long = format!("{}.gpc", "a".repeat(41));
        assert!(find_names(long.as_bytes(), 64).is_empty());
        let ok = format!("{}.gpc", "a".repeat(40));
        assert_eq!(find_names(ok.as_bytes(), 64), vec![ok.clone()]);
        assert_eq!(find_names(b"xab.gpc", 64), vec!["xab.gpc"]);
    }

    #[test]
    fn text_table_detection() {
        let recs: [&[u8]; 2] = [b"\x00\x2f\x00\x4f\x40\x00", b"\x00\x3e\x40\x00"];
        let n = recs.len();
        let mut offs = Vec::new();
        let mut body = Vec::new();
        for r in recs {
            offs.push((4 + n * 4 + body.len()) as u32);
            body.extend_from_slice(r);
        }
        let mut data = Vec::new();
        data.extend_from_slice(&(n as u16).to_be_bytes());
        data.extend_from_slice(&0x131u16.to_be_bytes());
        for o in offs {
            data.extend_from_slice(&o.to_be_bytes());
        }
        data.extend(body);
        assert!(is_text_table(&data));
        assert_eq!(classify_blob(&data).expect("classify"), "text");
        let fi = identify(&data).expect("identify");
        assert_eq!(fi.kind, "text");
        assert_eq!(fi.label(), "Text strings (2)");
        assert!(!is_text_table(b"\x00\x02\x01\x31\x00\x00\x00\x00"));
    }

    #[test]
    fn roster_identifies() {
        let mut data = vec![0u8; presets::SIZE];
        for cid in 0..presets::ROWS {
            let o = cid * presets::ROW;
            data[o + 0x24..o + 0x26].copy_from_slice(&(cid as i16).to_be_bytes());
        }
        let o = presets::STATS_SIZE + 481 * presets::LINEUP;
        data[o..o + 3].copy_from_slice(&[0, 1, 0x12]);
        assert!(presets::is_roster(&data));
        let fi = identify(&data).expect("identify");
        assert_eq!(fi.kind, "roster");
        let r = fi.roster.expect("roster");
        assert_eq!((r.rows, r.lineups), (presets::ROWS, 1));
        let mut bad = data.clone();
        bad.pop();
        assert!(!presets::is_roster(&bad));
    }

    #[test]
    fn short_inputs_do_not_panic() {
        for n in 0..0x50usize {
            let mut d = vec![0u8; n];
            if n >= 6 {
                d[..6].copy_from_slice(b"HVQM4 ");
            }
            let _ = identify(&d);
            let _ = classify_blob(&d);
            let _ = parse_container(&d);
        }
        // a short HVQM4 header is an error, as struct.unpack_from is in Python
        assert!(identify(b"HVQM4 1.3\0\0\0\0\0\0").is_err());
    }

    #[test]
    fn hvqm4_header_fields() {
        let mut d = vec![0u8; 0x44];
        d[..10].copy_from_slice(b"HVQM4 1.3\0");
        d[0x14..0x18].copy_from_slice(&7u32.to_be_bytes());
        d[0x1C..0x20].copy_from_slice(&30u32.to_be_bytes());
        d[0x24..0x28].copy_from_slice(&33333u32.to_be_bytes());
        d[0x30..0x32].copy_from_slice(&640u16.to_be_bytes());
        d[0x32..0x34].copy_from_slice(&480u16.to_be_bytes());
        d[0x40..0x44].copy_from_slice(&32000u32.to_be_bytes());
        let fi = identify(&d).expect("identify");
        let h = fi.hvqm4.expect("hvqm4");
        assert_eq!(h.version, "HVQM4 1.3");
        assert_eq!((h.width, h.height, h.video_frames), (640, 480, 30));
        assert_eq!(h.fps, py_round(1e6 / 33333.0, 3));
        assert_eq!((h.audio_hz, h.body_size), (32000, 7));
    }
}
