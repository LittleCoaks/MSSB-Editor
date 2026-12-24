//! Store methods for text, textures, thumbnails, audio, songs, extraction and
//! the index (the matching parts of zzzzdat/store.py).
//!
//! Decoded bytes come back as `Arc<Vec<u8>>` where the caches keep them, so a
//! cached WAV is shared, not copied. Changes to the index take `&mut self`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map};

use super::{ext_by_kind, lock, read_dol, safe_name, BlobCache, Lru, Store};
use crate::cancel;
use crate::config;
use crate::dolphin;
use crate::dsp;
use crate::formats::{self, FileInfo, Section, Texture};
use crate::game::{Archive, Game, ARCHIVE_NAME};
use crate::index::{self, Entry};
use crate::player::Start;
use crate::render::{self, Bank};
use crate::song::{self, Song};
use crate::text::{Extent, Script};
use crate::textrender::{self, Font};
use crate::values::Values;
use crate::{catalog, instruments, lzss, midi, musyx, sf2, text, thumbs, twins};

/// Probe sizes Python passes to `verify_entries` and `scan_unreferenced`.
const VERIFY_PROBE: u64 = 0x2000;
const UNREFERENCED_PROBE: u64 = 0x200;
/// Python's `decompress` default output limit.
const MAX_OUT: usize = 1 << 28;
/// Python's `_wav` cache holds this many items.
const WAV_CACHE: usize = 8;

/// Caches owned by this file.
pub(crate) struct Cache {
    /// (entry id, number, extra key) -> WAV, song WAV, mix, SoundFont (Python `_wav`, 8 items).
    pub(crate) wav: BlobCache,
    /// The text engine's font (Python `_font`). None until first built;
    /// Some(None) when this build has no usable font.
    font: Mutex<Option<Option<Arc<Font>>>>,
    /// The instrument bank (Python `_bank`). None until first looked up;
    /// Some(None) when the game has no instrument bank.
    bank: Mutex<Option<Option<Arc<Mutex<Bank>>>>>,
    /// The instruments of songs, by the entry that has them.
    song_banks: Mutex<HashMap<u64, Arc<Mutex<Bank>>>>,
}

/// How wide the game draws a string, and in how many lines.
fn extent(font: &Font, codes: &[u16], style: usize) -> Result<Extent> {
    let (_, width, _) = textrender::layout(font, codes, style, u32::MAX)?;
    let lines = 1 + codes.iter().filter(|&&c| c == 0x4001).count();
    Ok(Extent { width, lines })
}

impl Default for Cache {
    fn default() -> Self {
        Cache {
            wav: Mutex::new(Lru::new(WAV_CACHE)),
            font: Mutex::new(None),
            bank: Mutex::new(None),
            song_banks: Mutex::default(),
        }
    }
}

impl Cache {
    /// Drops cached items for the entries `drop` picks.
    pub(crate) fn forget_where(&self, drop: impl Fn(u64) -> bool) {
        let mut banks = lock(&self.song_banks);
        let had = banks.len();
        banks.retain(|id, _| !drop(*id));
        // songs sound like the samples they play
        let songs = banks.len() < had;
        let song = |k: &str| k == "song" || k.starts_with("mix:");
        lock(&self.wav).retain(|k| !drop(k.0) && !(songs && song(&k.2)));
    }
}

/// Options for `Store::extract` (Python's keyword arguments).
#[derive(Debug, Clone, Default)]
pub struct ExtractOpts {
    /// Write the entry's stored bytes (Python `raw`).
    pub raw: bool,
    /// Write every texture as PNG into `<stem>_tex/`.
    pub png: bool,
    /// Write the audio and MIDI into `<stem>_wav/` and `<stem>_midi/`.
    pub wav: bool,
    /// Write the models in this format ("glb" or "dae") into `<stem>_model/`.
    pub model: Option<String>,
    /// Write the textures under Dolphin's names in `dolphin/<game id>/`.
    pub dolphin_pack: bool,
    /// Write the SoundFont bank of a MusyX group.
    pub sf2: bool,
}

/// One hit of `Store::text_search`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextHit {
    pub entry: u64,
    pub n: usize,
    pub text: String,
}

/// The stream `Store::wav_stream` returns: the WAV bytes, read in order.
///
/// The Python version yields the file as it decodes. The DSP decoders here
/// borrow their input, so the whole WAV is decoded (and cached) first.
#[derive(Debug, Clone)]
pub struct WavStream {
    wav: Arc<Vec<u8>>,
    pos: usize,
}

impl Read for WavStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let rest = &self.wav[self.pos.min(self.wav.len())..];
        let n = rest.len().min(buf.len());
        buf[..n].copy_from_slice(&rest[..n]);
        self.pos += n;
        Ok(n)
    }
}

impl thumbs::ThumbEntry for Entry {
    fn id(&self) -> u64 {
        self.id
    }
    fn ntex(&self) -> usize {
        usize::try_from(self.ntex).unwrap_or(usize::MAX)
    }
    fn thumb(&self) -> usize {
        usize::try_from(self.thumb).unwrap_or(0)
    }
}

impl thumbs::ThumbStore for Store {
    type Entry = Entry;
    fn game(&self) -> &Game {
        &self.game
    }
    fn zzzz_entries(&self) -> Vec<Entry> {
        Store::zzzz_entries(self).into_iter().cloned().collect()
    }
    fn data(&self, e: &Entry) -> Result<Arc<Vec<u8>>> {
        Store::data(self, e)
    }
    fn info(&self, e: &Entry) -> Result<Arc<FileInfo>> {
        Store::info(self, e)
    }
    fn forget_memory(&self, e: &Entry) {
        Store::forget_memory(self, e.id)
    }
}

impl Store {
    // -------------------------------------------------------------- text --

    /// What this game writes its text in.
    pub fn script(&self) -> Script {
        match self.layout.key.as_str() {
            "GYQJ01" => Script::Japanese,
            _ => Script::Latin,
        }
    }

    /// The text table the engine reads its own font data from.
    pub fn text_bank0(&self) -> Result<Option<&Entry>> {
        let is_bank0 = match self.script() {
            Script::Latin => text::is_bank0,
            Script::Japanese => text::is_japanese_bank0,
        };
        for e in &self.entries {
            if e.kind == "text"
                && e.archive == ARCHIVE_NAME
                && is_bank0(&text::codes_of(&self.data(e)?)?)
            {
                return Ok(Some(e));
            }
        }
        Ok(None)
    }

    /// The entry whose descriptor sits `delta` bytes from this one's in the same table.
    pub fn neighbour_by_ref(&self, e: &Entry, delta: i64) -> Result<Option<&Entry>> {
        for r in &e.refs {
            let head = r.split(' ').next().unwrap_or("");
            let parts: Vec<&str> = head.split(':').collect();
            if parts.len() != 3 || parts[0] == "scan" || parts[0] == "disc" {
                continue;
            }
            let addr = parse_python_hex(parts[2])?;
            let want = format!(
                "{}:{}:{}",
                parts[0],
                parts[1],
                signed_hex(addr + i128::from(delta))
            );
            let found = self.entries.iter().find(|o| {
                o.refs
                    .iter()
                    .any(|x| x.split(' ').next() == Some(want.as_str()))
            });
            if let Some(o) = found {
                return Ok(Some(o));
            }
        }
        Ok(None)
    }

    /// The text engine's font: pages, icons, metrics, remap. Built once.
    pub fn font(&self) -> Result<Option<Arc<Font>>> {
        let mut cache = lock(&self.media.font);
        if let Some(f) = cache.as_ref() {
            return Ok(f.clone());
        }
        let f = self.build_font()?.map(Arc::new);
        *cache = Some(f.clone());
        Ok(f)
    }

    fn build_font(&self) -> Result<Option<Font>> {
        let Some(bank0) = self.text_bank0()? else {
            return Ok(None);
        };
        let pages_e = self.neighbour_by_ref(bank0, -0x10)?;
        let icons_e = self.neighbour_by_ref(bank0, 0x10)?;
        let dol = read_dol(&self.game);
        let metrics = if dol.is_empty() {
            None
        } else {
            match self.script() {
                Script::Latin => {
                    let rows = match self.layout.key.as_str() {
                        "GYQP01" => textrender::PROP_COUNT_EU,
                        _ => textrender::PROP_COUNT,
                    };
                    textrender::Metrics::find(&dol, rows)?
                }
                Script::Japanese => textrender::Metrics::find_japanese(&dol),
            }
        };
        let (Some(pages_e), Some(icons_e), Some(metrics)) = (pages_e, icons_e, metrics) else {
            return Ok(None);
        };
        let images = |e: &Entry| -> Result<Vec<textrender::Image>> {
            let data = self.data(e)?;
            let fi = self.info(e)?;
            let mut out = Vec::new();
            for (_, t) in fi.all_textures() {
                out.push(textrender::Image {
                    w: t.width,
                    h: t.height,
                    rgba: t.decode_rgba(&data)?,
                });
            }
            Ok(out)
        };
        let pages = images(pages_e)?;
        let icons = images(icons_e)?;
        let strings = text::codes_of(&self.data(bank0)?)?;
        if pages.len() < 4 || icons.len() < 9 {
            return Ok(None);
        }
        let pages: Vec<_> = pages.into_iter().take(4).collect();
        let icons: Vec<_> = icons.into_iter().take(9).collect();
        let font = match self.script() {
            Script::Latin => Font::from_bank0,
            Script::Japanese => Font::japanese,
        };
        Ok(Some(font(pages, icons, metrics, &strings)?))
    }

    /// One string of a text table as a PNG (`n` is the string's index).
    pub fn text_png(&self, e: &Entry, n: usize, style: usize, colour: u32) -> Result<Vec<u8>> {
        let font = self
            .font()?
            .ok_or_else(|| anyhow!("the font pages or metrics for this build were not found"))?;
        let strings = text::codes_of(&self.data(e)?)?;
        let codes = strings
            .get(n)
            .ok_or_else(|| anyhow!("text table {} has no string {n}", e.id))?;
        let img = textrender::render(&font, codes, style, colour, textrender::PAD)?;
        img.png()
    }

    /// Why this game's text can't be edited, or None when it can.
    pub fn text_locked(&self) -> Result<Option<String>> {
        if !self.game.writable() {
            return Ok(Some("This game is view only.".into()));
        }
        // without it the engine's own strings can't be told from text (the demos, which write
        // with cell numbers whose characters aren't known)
        Ok(match self.text_bank0()? {
            Some(_) => None,
            None => Some("Text in the kiosk demos can't be edited yet.".into()),
        })
    }

    /// An edited string drawn with the game's font: the PNG and its size. None without a font.
    pub fn text_preview(&self, s: &str, style: usize) -> Result<Option<(Vec<u8>, Extent)>> {
        let codes = text::encode(s, self.script())?;
        let Some(font) = self.font()? else {
            return Ok(None);
        };
        let img = textrender::render(&font, &codes, style, 0xFFFF_FFFF, textrender::PAD)?;
        Ok(Some((img.png()?, extent(&font, &codes, style)?)))
    }

    /// The size a string of a table is drawn at. None without a font.
    pub fn text_extent(&self, e: &Entry, n: usize, style: usize) -> Result<Option<Extent>> {
        let strings = text::codes_of(&self.data(e)?)?;
        match (self.font()?, strings.get(n)) {
            (Some(font), Some(codes)) => Ok(Some(extent(&font, codes, style)?)),
            _ => Ok(None),
        }
    }

    /// Strings containing `q` (case-insensitive) across every text table.
    pub fn text_search(&self, q: &str, limit: usize) -> Result<Vec<TextHit>> {
        let ql = q.to_lowercase();
        let mut out = Vec::new();
        for e in &self.entries {
            if e.kind != "text" || e.archive != ARCHIVE_NAME {
                continue;
            }
            for (n, codes) in text::codes_of(&self.data(e)?)?.iter().enumerate() {
                let t = text::plain(codes, self.script());
                if t.to_lowercase().contains(&ql) {
                    out.push(TextHit {
                        entry: e.id,
                        n,
                        text: t,
                    });
                    if out.len() >= limit {
                        return Ok(out);
                    }
                }
            }
        }
        Ok(out)
    }

    // ------------------------------------------------------------ images --

    /// A texture as PNG, cached on disk per game.
    pub fn texture_png(&self, e: &Entry, n: usize) -> Result<Vec<u8>> {
        let p = thumbs::cache_dir(&self.game)?.join(format!("{}_{}.png", e.id, n));
        if p.exists() && !self.modified_ids()?.contains(&e.id) {
            return Ok(fs::read(&p)?);
        }
        let fi = self.info(e)?;
        let texs = fi.all_textures();
        let (_, t) = texs
            .get(n)
            .copied()
            .ok_or_else(|| anyhow!("entry {} has no texture {n}", e.id))?;
        let png = t.decode_png(&self.data(e)?)?;
        let _ = fs::write(&p, &png);
        Ok(png)
    }

    /// Thumbnail from this game's cache; None until the background build has
    /// produced it (unless `build`, used when a single card is opened).
    pub fn thumb_png(&self, e: &Entry, build: bool) -> Result<Option<Vec<u8>>> {
        if e.ntex == 0 {
            return Ok(None);
        }
        let p = thumbs::thumb_dir(&self.game)?.join(format!("{}.png", e.id));
        if p.exists() {
            return Ok(Some(fs::read(&p)?));
        }
        if !build {
            return Ok(None);
        }
        let data = self.data(e)?;
        let fi = self.info(e)?;
        let tex = thumbs::thumb_texture(&fi, usize::try_from(e.thumb).unwrap_or(0))?;
        let png = thumbs::make_thumb_png(&data, tex)?;
        let _ = fs::write(&p, &png);
        Ok(Some(png))
    }

    /// Every texture as PNG. With `dolphin_names` the files carry Dolphin's dump
    /// names, so `dest` can be a Dolphin custom-texture pack folder; identical
    /// textures collapse to one file.
    pub fn extract_textures(
        &self,
        e: &Entry,
        dest: &Path,
        dolphin_names: bool,
    ) -> Result<Vec<PathBuf>> {
        let data = self.data(e)?;
        let fi = self.info(e)?;
        let texs = fi.all_textures();
        if texs.is_empty() {
            return Ok(Vec::new());
        }
        fs::create_dir_all(dest)?;
        let mut out = Vec::new();
        for (n, (sec, t)) in texs.iter().copied().enumerate() {
            let p = dest.join(format!(
                "{}.png",
                texture_stem(&data, sec, n, t, dolphin_names)?
            ));
            if dolphin_names && p.exists() {
                continue;
            }
            fs::write(&p, t.decode_png(&data)?)?;
            out.push(p);
        }
        Ok(out)
    }

    /// The Dolphin dump name (without .png) of every texture of the entry.
    pub fn dolphin_names(&self, e: &Entry) -> Result<Vec<String>> {
        let data = self.data(e)?;
        let fi = self.info(e)?;
        fi.all_textures()
            .into_iter()
            .map(|(_, t)| dolphin::texture_name(&data, t, None))
            .collect()
    }

    /// A zip of the entry's textures as PNG, Dolphin-named by default.
    pub fn textures_zip(&self, e: &Entry, dolphin_names: bool) -> Result<Vec<u8>> {
        let data = self.data(e)?;
        let fi = self.info(e)?;
        let mut seen = HashSet::new();
        let mut files: Vec<(String, Vec<u8>)> = Vec::new();
        for (n, (sec, t)) in fi.all_textures().into_iter().enumerate() {
            let name = format!("{}.png", texture_stem(&data, sec, n, t, dolphin_names)?);
            if !seen.insert(name.clone()) {
                continue;
            }
            files.push((name, t.decode_png(&data)?));
        }
        zip_files(&files)
    }

    // -------------------------------------------------------------- audio --

    /// Decodes audio stream `n` of an entry to a WAV file (cached).
    pub fn wav(&self, e: &Entry, n: usize, max_seconds: Option<f64>) -> Result<Arc<Vec<u8>>> {
        let key = wav_key(e.id, n, max_seconds);
        if let Some(w) = lock(&self.media.wav).get(&key) {
            return Ok(w);
        }
        let fi = self.info(e)?;
        let st = fi
            .audio
            .get(n)
            .ok_or_else(|| anyhow!("entry {} has no audio stream {n}", e.id))?;
        let data = self.data(e)?;
        let w = match st.kind {
            "dtk-adpcm" => dsp::dtk_wav(&data, max_seconds)?,
            "musyx" => {
                let g = fi
                    .musyx
                    .as_ref()
                    .ok_or_else(|| anyhow!("entry {} has no MusyX group", e.id))?;
                let s = g
                    .samples
                    .get(st.pos)
                    .ok_or_else(|| anyhow!("MusyX group {} has no sample {}", g.id, st.pos))?;
                musyx::wav(&data, g, s, max_seconds)?
            }
            _ => dsp::decode_stream(&data, st.pos, max_seconds)?.1,
        };
        let w = Arc::new(w);
        lock(&self.media.wav).put(key, w.clone());
        Ok(w)
    }

    /// Samples `n` and `n + 1` interleaved as one stereo WAV: the music the
    /// MusyX groups carry is stored as separate left and right samples.
    pub fn stereo_wav(&self, e: &Entry, n: usize) -> Result<Vec<u8>> {
        let fi = self.info(e)?;
        if n + 1 >= fi.audio.len() {
            bail!(
                "entry {} has no sample {} to pair with {}",
                e.id,
                n + 2,
                n + 1
            );
        }
        let left = self.wav(e, n, None)?;
        let right = self.wav(e, n + 1, None)?;
        interleave_stereo(&left, &right, fi.audio[n].rate)
    }

    /// The length in bytes of `wav(e, n, max_seconds)`, without decoding it
    /// when the stream's length is known up front.
    pub fn wav_size(&self, e: &Entry, n: usize, max_seconds: Option<f64>) -> Result<usize> {
        let fi = self.info(e)?;
        let st = fi
            .audio
            .get(n)
            .ok_or_else(|| anyhow!("entry {} has no audio stream {n}", e.id))?;
        match st.kind {
            "dtk-adpcm" => dsp::dtk_wav_size(usize::try_from(e.size)?, max_seconds),
            "musyx" => Ok(self.wav(e, n, max_seconds)?.len()),
            _ => dsp::dsp_wav_size(&self.data(e)?, st.pos, max_seconds),
        }
    }

    /// The WAV of stream `n`, to read in order. The whole file is decoded
    /// first (see `WavStream`).
    pub fn wav_stream(&self, e: &Entry, n: usize, max_seconds: Option<f64>) -> Result<WavStream> {
        Ok(WavStream {
            wav: self.wav(e, n, max_seconds)?,
            pos: 0,
        })
    }

    /// Writes every audio stream of the entry as a WAV file into `dest`.
    pub fn extract_audio(
        &self,
        e: &Entry,
        dest: &Path,
        max_seconds: Option<f64>,
    ) -> Result<Vec<PathBuf>> {
        let fi = self.info(e)?;
        if fi.audio.is_empty() {
            return Ok(Vec::new());
        }
        fs::create_dir_all(dest)?;
        let mut out = Vec::new();
        for (n, st) in fi.audio.iter().enumerate() {
            let p = dest.join(format!(
                "{n:02}_{}_{}Hz_{:?}s.wav",
                st.kind, st.rate, st.seconds
            ));
            fs::write(&p, self.wav(e, n, max_seconds)?.as_slice())?;
            out.push(p);
        }
        Ok(out)
    }

    // -------------------------------------------------------------- songs --

    /// Song `n` of the entry as a Standard MIDI File.
    pub fn midi(&self, e: &Entry, n: usize) -> Result<Vec<u8>> {
        let songs = song::parse_songs(&self.data(e)?)?;
        let s = songs
            .get(n)
            .ok_or_else(|| anyhow!("entry {} has no song {n}", e.id))?;
        let name = match self.song_names(e).get(n) {
            Some(name) => name.to_string(),
            None => format!("{} song {}", stem(&self.file_name(e, None)), n + 1),
        };
        midi::write(s, &name, |c| instruments::part_name(s, c))
    }

    /// The MusyX song group (type 0) that sequenced songs play on, parsed once.
    /// None when the game has none.
    pub fn instrument_bank(&self) -> Result<Option<Arc<Mutex<Bank>>>> {
        let mut cache = lock(&self.media.bank);
        if let Some(b) = cache.as_ref() {
            return Ok(b.clone());
        }
        let mut found = None;
        for x in self.zzzz_entries() {
            if x.kind == "musyx" && x.label.starts_with("Instrument bank") {
                found = Some(Arc::new(Mutex::new(Bank::new(&self.data(x)?)?)));
                break;
            }
        }
        *cache = Some(found.clone());
        Ok(found)
    }

    /// The instruments that the game plays an entry's songs with.
    pub fn song_bank(&self, e: &Entry) -> Result<Arc<Mutex<Bank>>> {
        let sounds = self.song_use(e).and_then(|u| self.at_path(u.sounds));
        let Some(sounds) = sounds else {
            return self.instrument_bank()?.ok_or_else(|| {
                anyhow!("the instrument bank (MusyX song group) was not found in this game")
            });
        };
        if let Some(b) = lock(&self.media.song_banks).get(&sounds.id) {
            return Ok(b.clone());
        }
        let bank = Arc::new(Mutex::new(Bank::for_songs(&self.data(sounds)?)?));
        lock(&self.media.song_banks).insert(sounds.id, bank.clone());
        Ok(bank)
    }

    fn song_use(&self, e: &Entry) -> Option<&'static song::Use> {
        song::use_of(self.paths.get(&e.id)?)
    }

    fn at_path(&self, path: &str) -> Option<&Entry> {
        let id = self.paths.iter().find(|p| p.1 == path)?.0;
        self.entries.iter().find(|e| e.id == *id)
    }

    /// When the game plays each of an entry's songs. Empty when that isn't known.
    pub fn song_names(&self, e: &Entry) -> &'static [&'static str] {
        self.song_use(e).map_or(&[], |u| u.names)
    }

    /// How the game starts song `n`: `sound_playCrowdSequence` sets the volume from a table that
    /// has two numbers for each track.
    pub(crate) fn song_start(&self, e: &Entry, n: usize, setup: Option<u16>) -> Start {
        let table = self.song_use(e).and_then(|_| {
            let values = Values::open(&self.game, &self.layout).ok()?;
            values.numbers("sequenceMix")
        });
        let volume = table.and_then(|t| t.get(n * 2).copied());
        Start {
            setup,
            volume: volume.map_or(100, |v| v as u8),
        }
    }

    /// A song rendered with the samples the game plays it with (cached).
    pub fn song_wav(&self, e: &Entry, n: usize) -> Result<Arc<Vec<u8>>> {
        let bank = self.song_bank(e)?;
        let start = self.song_start(e, n, lock(&bank).setup());
        // the volume is a game value, which can be changed
        let key = (e.id, n as i64, format!("song:{}", start.volume));
        if let Some(w) = lock(&self.media.wav).get(&key) {
            return Ok(w);
        }
        let songs = song::parse_songs(&self.data(e)?)?;
        let s = songs
            .get(n)
            .ok_or_else(|| anyhow!("entry {} has no song {n}", e.id))?;
        let mut guard = lock(&bank);
        let w = Arc::new(render::render(s, &mut guard, start)?);
        drop(guard);
        lock(&self.media.wav).put(key, w.clone());
        Ok(w)
    }

    /// Several of an entry's songs layered (and optionally looped).
    pub fn song_mix_wav(&self, e: &Entry, ns: &[usize], loops: i64) -> Result<Arc<Vec<u8>>> {
        let bank = self.song_bank(e)?;
        let songs = song::parse_songs(&self.data(e)?)?;
        let setup = lock(&bank).setup();
        let parts: Vec<(Song, Start)> = ns
            .iter()
            .filter(|&&n| n < songs.len())
            .map(|&n| (songs[n].clone(), self.song_start(e, n, setup)))
            .collect();
        let volumes: Vec<u8> = parts.iter().map(|p| p.1.volume).collect();
        let key = (e.id, -1, format!("mix:{ns:?}:{volumes:?}:{loops}"));
        if let Some(w) = lock(&self.media.wav).get(&key) {
            return Ok(w);
        }
        let mut guard = lock(&bank);
        let w = Arc::new(render::render_layered(&parts, &mut guard, loops)?);
        drop(guard);
        lock(&self.media.wav).put(key, w.clone());
        Ok(w)
    }

    /// Writes each song of the entry as a MIDI file into `dest`.
    pub fn extract_midi(&self, e: &Entry, dest: &Path) -> Result<Vec<PathBuf>> {
        let songs = song::parse_songs(&self.data(e)?)?;
        if songs.is_empty() {
            return Ok(Vec::new());
        }
        fs::create_dir_all(dest)?;
        let mut out = Vec::new();
        for (n, s) in songs.iter().enumerate() {
            let p = dest.join(format!("{:02}_{}bpm_{:.0}s.mid", n + 1, s.bpm, s.seconds()));
            fs::write(&p, self.midi(e, n)?)?;
            out.push(p);
        }
        Ok(out)
    }

    // ----------------------------------------------------------- soundfont --

    /// The entry's MusyX group as a SoundFont 2 bank: its samples with the page
    /// (or FX) table as presets. Cached, as the decode is not cheap.
    pub fn soundfont(&self, e: &Entry) -> Result<Arc<Vec<u8>>> {
        let fi = self.info(e)?;
        let g = fi
            .musyx
            .as_ref()
            .ok_or_else(|| anyhow!("entry {} is not a MusyX group", e.id))?;
        let key = (e.id, 0, "sf2".to_string());
        if let Some(b) = lock(&self.media.wav).get(&key) {
            return Ok(b);
        }
        let name = [&e.known, &e.label]
            .into_iter()
            .find(|s| !s.is_empty())
            .cloned()
            .or_else(|| fi.names.first().filter(|s| !s.is_empty()).cloned())
            .unwrap_or_else(|| format!("MusyX group {}", g.id));
        let b = Arc::new(sf2::build(&self.data(e)?, &name)?);
        lock(&self.media.wav).put(key, b.clone());
        Ok(b)
    }

    /// Writes the entry's SoundFont bank into `dest`. Empty when it is not a MusyX group.
    pub fn extract_soundfont(&self, e: &Entry, dest: &Path) -> Result<Vec<PathBuf>> {
        if self.info(e)?.musyx.is_none() {
            return Ok(Vec::new());
        }
        fs::create_dir_all(dest)?;
        let p = dest.join(format!("{}.sf2", stem(&self.file_name(e, None))));
        fs::write(&p, self.soundfont(e)?.as_slice())?;
        Ok(vec![p])
    }

    // ------------------------------------------------------------- naming --

    /// The file name an entry is extracted under.
    pub fn file_name(&self, e: &Entry, ext: Option<&str>) -> String {
        file_name_for(e, ext)
    }

    // ---------------------------------------------------------- extraction --

    /// Writes an entry to `dest`: its own bytes plus whatever decoded forms are
    /// asked for. A MusyX group's own `.grp` is left out once something decoded
    /// was asked for; `raw` still writes it.
    pub fn extract(&self, e: &Entry, dest: &Path, opts: &ExtractOpts) -> Result<Vec<PathBuf>> {
        fs::create_dir_all(dest)?;
        let model = opts.model.as_deref().filter(|m| !m.is_empty());
        let decoded = opts.png || opts.wav || model.is_some() || opts.dolphin_pack || opts.sf2;
        let mut written = Vec::new();
        if opts.raw {
            let ext = if e.compressed() {
                "lz"
            } else {
                ext_by_kind(&e.kind)
            };
            let p = dest.join(self.file_name(e, Some(ext)));
            fs::write(&p, self.raw(e)?)?;
            written.push(p);
        } else if !(decoded && e.kind == "musyx") {
            let p = dest.join(self.file_name(e, None));
            fs::write(&p, self.data(e)?.as_slice())?;
            written.push(p);
        }
        let base = stem(&self.file_name(e, None)).to_string();
        if opts.png {
            written.extend(self.extract_textures(e, &dest.join(format!("{base}_tex")), false)?);
        }
        if opts.dolphin_pack {
            let pack = dest.join("dolphin").join(self.dolphin_id());
            written.extend(self.extract_textures(e, &pack, true)?);
        }
        if opts.wav {
            written.extend(self.extract_audio(e, &dest.join(format!("{base}_wav")), None)?);
            written.extend(self.extract_midi(e, &dest.join(format!("{base}_midi")))?);
        }
        if let Some(fmt) = model {
            written.extend(self.extract_models(e, &dest.join(format!("{base}_model")), fmt)?);
        }
        if opts.sf2 {
            written.extend(self.extract_soundfont(e, dest)?);
        }
        Ok(written)
    }

    // ---------------------------------------------------------- indexing --

    /// Rebuilds the index from the archive. `log` gets the progress lines.
    pub fn rebuild_index(
        &mut self,
        verify: bool,
        classify: bool,
        scan: bool,
        log: &mut dyn FnMut(&str),
    ) -> Result<()> {
        let t0 = Instant::now();
        let elapsed = move || format!("{:.0}", t0.elapsed().as_secs_f64());
        // files the editor moved would get other numbers, and the list of changes goes by them
        if !self.modified_ids()?.is_empty() {
            return crate::edit::edit_error(
                "restore the changes to this copy first, or index the original disc image",
            );
        }
        let archive: Archive = self.archive.clone().ok_or_else(|| {
            anyhow!(
                "indexing reads ZZZZ.dat, which isn't readable here: open the disc image \
                 (.iso/.gcm) or an extracted folder to build an index"
            )
        })?;
        let config_dir = crate::game::decomp_root().map(|r| r.join("config").join("GYQE01"));
        let mut ents = index::build_index(
            archive.size,
            &self.game,
            &self.layout,
            config_dir.as_deref(),
        )?;
        log(&format!(
            "scanned executables: {} candidate descriptors",
            ents.len()
        ));
        if verify {
            ents = index::verify_entries(ents, &archive, VERIFY_PROBE);
            // reads that a stopped job refused would look like files that aren't there
            cancel::check()?;
            log(&format!(
                "verified: {} entries ({}s)",
                ents.len(),
                elapsed()
            ));
        }
        if scan {
            let adgc = index::scan_adgc(&archive, log)?;
            log(&format!(
                "AdGCForm scan: {} sound files ({}s)",
                adgc.len(),
                elapsed()
            ));
            ents.extend(adgc);
            let extra = index::scan_unreferenced(&archive, &ents, log, UNREFERENCED_PROBE)?;
            log(&format!(
                "unreferenced scan: {} streams ({}s)",
                extra.len(),
                elapsed()
            ));
            ents.extend(extra);
            ents.sort_by_key(|e| (e.archive != ARCHIVE_NAME, e.offset, e.disc_size));
            for (i, e) in ents.iter_mut().enumerate() {
                e.id = i as u64;
            }
            // the numbers stay as they are: edits are kept under them
            ents.retain(|e| e.refs != [index::FALSE_HIT]);
        }
        // the community's names are a list of offsets in the US ZZZZ.dat, so
        // they mean nothing on another build
        let us = self.version.as_ref().is_none_or(|v| v.us());
        let known = if us {
            index::load_known_names(&config::index_dir().join("known_names.json"))?
        } else {
            BTreeMap::new()
        };
        for e in ents.iter_mut() {
            e.known = if e.archive == ARCHIVE_NAME {
                known.get(&e.offset).cloned().unwrap_or_default()
            } else {
                String::new()
            };
        }
        if classify {
            for i in 0..ents.len() {
                cancel::check()?;
                if ents[i].archive != ARCHIVE_NAME {
                    ents[i].kind = "rel".to_string();
                    continue;
                }
                let fi = match identify_entry(&archive, &ents[i]) {
                    Ok(fi) => fi,
                    Err(ex) => {
                        // keep going; the entry is still listed
                        log(&format!("  entry {}: {ex}", ents[i].id));
                        ents[i].kind = "error".to_string();
                        continue;
                    }
                };
                let e = &mut ents[i];
                describe(e, &fi);
                let category = catalog::categorise(e, Some(&fi), None);
                e.category = category;
                if i % 100 == 0 {
                    log(&format!("  classified {i}/{} ({}s)", ents.len(), elapsed()));
                }
            }
            lock(&self.data).retain(|_| false);
            lock(&self.info).clear();
            {
                let this: &Store = self;
                let data = |e: &Entry| this.data(e).map(|d| d.as_ref().clone());
                twins::annotate(&data, &mut ents, log);
            }
            if let Err(e) = cancel::check() {
                // what was read here is kept under the new numbers, and the old index stays
                lock(&self.data).retain(|_| false);
                lock(&self.info).clear();
                return Err(e);
            }
            log(&format!("annotated unreferenced files ({}s)", elapsed()));
        }
        let cov = index::coverage(&ents, archive.size);
        let mut meta = Map::new();
        meta.insert(
            "archive".into(),
            json!(archive
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()),
        );
        meta.insert("archive_size".into(), json!(archive.size));
        meta.insert("source".into(), json!(archive.source.as_str()));
        meta.insert("covered_bytes".into(), json!(cov.covered));
        meta.insert("version".into(), json!(self.layout.key));
        meta.insert("layout".into(), serde_json::to_value(&self.layout)?);
        meta.insert("built".into(), json!(utc_stamp()));
        let index_path = self.index_path.clone();
        if let Some(parent) = index_path.parent() {
            fs::create_dir_all(parent)?;
        }
        index::save_index(&ents, &index_path, Some(&meta))?;
        let count = ents.len();
        self.meta = meta;
        let disc = self.disc_entries();
        self.entries = ents;
        self.entries.extend(disc);
        self.reindex();
        lock(&self.data).retain(|_| false);
        lock(&self.info).clear();
        log(&format!(
            "wrote {} ({count} entries, {:.1} of {:.1} MB accounted for)",
            index_path.display(),
            cov.covered as f64 / 1e6,
            archive.size as f64 / 1e6
        ));
        Ok(())
    }
}

/// Python's `file_name`: `<id>_<offset>_<label>_<symbol>.<ext>`, `ext` falling back to the kind's.
pub fn file_name_for(e: &Entry, ext: Option<&str>) -> String {
    let ext = ext
        .filter(|x| !x.is_empty())
        .unwrap_or(ext_by_kind(&e.kind));
    let sym = safe_name(&e.symbol().replace(' ', "_"));
    let src = if e.known.is_empty() {
        &e.label
    } else {
        &e.known
    };
    let lab = if src.is_empty() {
        String::new()
    } else {
        safe_name(stem(src))
    };
    let mut name = format!("{:04}_{:08x}", e.id, e.offset);
    if !lab.is_empty() {
        name.push('_');
        name.push_str(&lab);
    }
    if !sym.is_empty() {
        name.push('_');
        name.push_str(&sym);
    }
    name.push('.');
    name.push_str(ext);
    name
}

/// Python's `name.rsplit(".", 1)[0]`.
fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(a, _)| a)
}

/// The name a texture is stored under, without ".png".
fn texture_stem(
    data: &[u8],
    sec: Option<&Section>,
    n: usize,
    t: &Texture,
    dolphin_names: bool,
) -> Result<String> {
    if dolphin_names {
        return dolphin::texture_name(data, t, None);
    }
    let tag = sec.map_or(String::new(), |s| format!("s{}_", s.index));
    Ok(format!(
        "{n:03}_{tag}t{}_{}x{}_{}",
        t.index,
        t.width,
        t.height,
        t.fmt_name()
    ))
}

/// The cache key of a WAV (Python's `(id, n, max_seconds)`).
fn wav_key(id: u64, n: usize, max_seconds: Option<f64>) -> (u64, i64, String) {
    let extra = match max_seconds {
        None => "all".to_string(),
        Some(s) => format!("sec:{:016x}", s.to_bits()),
    };
    (id, n as i64, extra)
}

/// Left and right 16-bit mono WAVs (44-byte headers) as one stereo WAV at `rate`.
/// The output takes the shorter stream's whole samples.
pub fn interleave_stereo(left: &[u8], right: &[u8], rate: u32) -> Result<Vec<u8>> {
    let lp = left.get(44..).unwrap_or(&[]);
    let rp = right.get(44..).unwrap_or(&[]);
    let m = lp.len().min(rp.len()) / 2;
    let mut out = vec![0u8; m * 4];
    for k in 0..m {
        out[4 * k..4 * k + 2].copy_from_slice(&lp[2 * k..2 * k + 2]);
        out[4 * k + 2..4 * k + 4].copy_from_slice(&rp[2 * k..2 * k + 2]);
    }
    dsp::wav(&out, rate, 2)
}

/// Writes the files into a zip (deflated), in the order given.
pub fn zip_files(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in files {
        z.start_file(name.as_str(), opts)?;
        z.write_all(bytes)?;
    }
    Ok(z.finish()?.into_inner())
}

/// The entry's bytes straight from the archive, decompressed, identified
/// (Python's `archive.read` then `decompress` in `rebuild_index`).
fn identify_entry(archive: &Archive, e: &Entry) -> Result<FileInfo> {
    let raw = archive.read(e.offset, e.disc_size)?;
    let data = if e.compressed() {
        let size = usize::try_from(e.size)?;
        lzss::decompress_ex(
            &raw,
            e.lookback_bits,
            e.repeat_bits,
            Some(size),
            MAX_OUT,
            false,
        )?
        .0
    } else {
        raw
    };
    formats::identify(&data)
}

/// The index of the largest value (the first one on a tie, as Python's `max`).
/// Fills in what a file holds.
pub(super) fn describe(e: &mut Entry, fi: &FileInfo) {
    e.kind = fi.kind.to_string();
    let texs = fi.all_textures();
    e.ntex = texs.len() as u64;
    e.naud = fi.audio.len() as u64;
    e.thumb = largest_index(texs.iter().map(|(_, t)| t.width * t.height)) as i64;
    e.nsec = fi.sections.len() as u64;
    e.label = fi.label();
    e.names = fi.names.iter().take(16).cloned().collect();
}

fn largest_index(sizes: impl Iterator<Item = usize>) -> usize {
    let mut best = (0usize, 0usize);
    for (i, px) in sizes.enumerate() {
        if i == 0 || px > best.1 {
            best = (i, px);
        }
    }
    best.0
}

/// Python's `int(s, 16)` for a reference's address (an optional 0x prefix).
fn parse_python_hex(s: &str) -> Result<i128> {
    let t = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    i128::from_str_radix(t, 16)
        .map_err(|_| anyhow!("invalid literal for int() with base 16: {s:?}"))
}

/// Python's `f"{v:#x}"`: a minus sign in front for negatives.
fn signed_hex(v: i128) -> String {
    if v < 0 {
        format!("-{:#x}", -v)
    } else {
        format!("{v:#x}")
    }
}

/// The UTC time as `%Y-%m-%d %H:%M:%S`. Python writes local time.
fn utc_stamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // days since 1970-01-01 to a civil date (H. Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u64, offset: u64, kind: &str, label: &str) -> Entry {
        let mut e = Entry::new(id, offset, 0x800, 0x800, 0, 0, 0);
        e.kind = kind.to_string();
        e.label = label.to_string();
        e
    }

    #[test]
    fn file_names_follow_python() {
        let e = entry(4, 0x1234, "textures", "bat.tex");
        assert_eq!(file_name_for(&e, None), "0004_00001234_bat.tex");
        let e = entry(12, 0x20, "", "");
        assert_eq!(file_name_for(&e, None), "0012_00000020.bin");
        assert_eq!(file_name_for(&e, Some("lz")), "0012_00000020.lz");
        let mut e = entry(7, 0x10, "musyx", "Sound effects group 30");
        e.known = "Known Name.grp".to_string();
        assert_eq!(file_name_for(&e, None), "0007_00000010_Known_Name.grp");
    }

    #[test]
    fn stereo_pairs_left_then_right_per_sample() {
        let left = dsp::wav(&[1, 2, 3, 4], 32_000, 1).unwrap();
        let right = dsp::wav(&[5, 6, 7, 8], 32_000, 1).unwrap();
        let out = interleave_stereo(&left, &right, 32_000).unwrap();
        assert_eq!(&out[44..], &[1, 2, 5, 6, 3, 4, 7, 8]);
    }

    #[test]
    fn stereo_takes_the_shorter_stream() {
        let left = dsp::wav(&[1, 2, 3, 4], 32_000, 1).unwrap();
        let right = dsp::wav(&[5, 6], 32_000, 1).unwrap();
        let out = interleave_stereo(&left, &right, 32_000).unwrap();
        assert_eq!(&out[44..], &[1, 2, 5, 6]);
    }

    #[test]
    fn largest_texture_is_the_first_of_equals() {
        assert_eq!(largest_index([3usize, 5, 5].into_iter()), 1);
        assert_eq!(largest_index([9usize, 2].into_iter()), 0);
        assert_eq!(largest_index(std::iter::empty()), 0);
    }

    #[test]
    fn hex_keys_print_like_python() {
        assert_eq!(signed_hex(0x10), "0x10");
        assert_eq!(signed_hex(0x10 - 0x20), "-0x10");
        assert_eq!(parse_python_hex("0x1f").unwrap(), 0x1f);
        assert!(parse_python_hex("zz").is_err());
    }

    #[test]
    fn utc_stamp_has_the_python_shape() {
        let s = utc_stamp();
        assert_eq!(s.len(), 19);
        assert_eq!(&s[4..5], "-");
        assert_eq!(&s[10..11], " ");
    }

    #[test]
    fn zip_holds_each_file_under_its_name() {
        let files = vec![
            ("a.png".to_string(), vec![1u8, 2, 3]),
            ("b.png".to_string(), vec![9u8; 100]),
        ];
        let bytes = zip_files(&files).unwrap();
        let mut za = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert_eq!(za.len(), 2);
        let mut got = Vec::new();
        for i in 0..za.len() {
            let mut f = za.by_index(i).unwrap();
            let mut buf = Vec::new();
            f.read_to_end(&mut buf).unwrap();
            got.push((f.name().to_string(), buf));
        }
        assert_eq!(got, files);
    }

    #[test]
    fn wav_stream_reads_the_whole_file_in_pieces() {
        let mut s = WavStream {
            wav: Arc::new(vec![7u8; 10]),
            pos: 0,
        };
        let mut a = [0u8; 4];
        assert_eq!(s.read(&mut a).unwrap(), 4);
        let mut rest = Vec::new();
        s.read_to_end(&mut rest).unwrap();
        assert_eq!(rest.len(), 6);
    }
}
