//! Files a mod adds to the game, in a decomp folder's `added/`.
//!
//! Each has a description, `added/tex/my_logo.toml`, which gives it the name
//! `tex/my_logo` and says what it holds:
//!
//! ```toml
//! file = "my_logo.dat"                 # beside the description, in the game's format
//! ```
//!
//! or
//!
//! ```toml
//! built = "my_font.dat"                # the same, made by the folder's own build in build/<ID>/
//! ```
//!
//! or
//!
//! ```toml
//! copy = "stadium/mario_stadium.dat"   # one of the game's own files, by its path in assets/
//! [pictures]                           # if any of its pictures are the mod's own
//! 12 = "sign.png"
//! ```
//!
//! or
//!
//! ```toml
//! pictures = ["my_logo.png"]           # a new texture table made of these
//! format = "CMPR"                      # RGB5A3 without this line
//! ```
//!
//! or
//!
//! ```toml
//! stream = "my_song.adp"               # music the drive plays by itself, a file of its own
//! ```
//!
//! or
//!
//! ```toml
//! sounds = ["boing.wav", "bell.wav"]   # a new sound group with a sound effect for each
//! ```
//!
//! A `[GYQJ01]` table replaces those lines for that release. `compress = false` stores a
//! `file`, `built` or `pictures` as they are, for code that streams them from the disc.
//!
//! The game finds a file by a 16-byte record in its code (see [`crate::assets`]). C code
//! gets the record from a macro in `build/<ID>/include/added_assets.h`, which
//! [`write_header`] writes before the code is compiled. The macro holds a marker made from
//! the file's name ([`marker`]). Once the code is linked, [`patch`] writes the real record
//! over each marker, so changing a file doesn't compile anything again.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha1::{Digest, Sha1};

use crate::formats::{self, Texture};
use crate::music::{audioin, dtkadpcm};
use crate::{assets, gx, image, soundgroup, texedit, versions};

pub const FOLDER: &str = "added";
pub const HEADER: &str = "added_assets.h";

/// How every marker starts. No record starts like this: a record's first two bytes are zero.
const MAGIC: [u8; 8] = [0xAD, 0xDE, 0xDA, 0x55, 0xE7, 0x5E, 0xC0, 0xDE];

/// The LZSS settings nearly all of the game's own files have.
pub const LOOKBACK: u32 = 11;
pub const REPEAT: u32 = 4;

/// What an added file holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A file in the game's format.
    File { path: PathBuf, compress: bool },
    /// A file in the game's format that the folder's ninja build makes, in the release's build
    /// folder. It isn't there before the first build, so nothing may need it until then.
    Built { path: PathBuf, compress: bool },
    /// One of the game's files, by its path in assets/, as the original disc has it but for
    /// these pictures: a texture's number and a PNG file.
    Copy {
        path: String,
        pictures: Vec<(usize, PathBuf)>,
    },
    /// A texture table made from PNG files.
    Pictures {
        files: Vec<PathBuf>,
        format: u32,
        compress: bool,
    },
    /// A sound group made from WAV files. Its number, and its first sound's, are given by
    /// [`load`]: no other group may have them.
    Sounds {
        files: Vec<PathBuf>,
        group: u16,
        first: u16,
    },
    /// Streamed music, which is a file of its own on the disc and not in ZZZZ.dat.
    Stream(PathBuf),
}

/// The numbers of the first added sound group and sound effect. The game's own groups go up to
/// 54, and its sound effects, macros and samples to 846. It keeps a group's number in a byte,
/// and MusyX uses the two highest bits of the others' for something else.
const FIRST_GROUP: u16 = 100;
const LAST_GROUP: u16 = 255;
const FIRST_SOUND: u16 = 0x1000;
const LAST_SOUND: u16 = 0x3FFF;

/// The texture formats a new picture can have, the first one unless a description says.
pub const FORMATS: [u32; 10] = [
    gx::GX_TF_RGB5A3,
    gx::GX_TF_CMPR,
    gx::GX_TF_RGBA8,
    gx::GX_TF_RGB565,
    gx::GX_TF_C8,
    gx::GX_TF_C4,
    gx::GX_TF_IA8,
    gx::GX_TF_IA4,
    gx::GX_TF_I8,
    gx::GX_TF_I4,
];

impl Source {
    /// The file's contents, decompressed. `original` reads one of the game's files by its path
    /// in assets/, as the original disc has it.
    pub fn contents(&self, original: impl FnOnce(&str) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
        match self {
            Source::File { path, .. } | Source::Built { path, .. } | Source::Stream(path) => {
                read(path)
            }
            Source::Copy { path, pictures } => {
                let mut data = original(path)?;
                for (n, png) in pictures {
                    let fi = formats::identify(&data)?;
                    let new = texedit::replace_texture(&data, &fi, *n as i64, &read(png)?, true);
                    data = new.with_context(|| format!("picture {}", png.display()))?.0;
                }
                Ok(data)
            }
            Source::Pictures { files, format, .. } => texture_table(files, *format),
            Source::Sounds {
                files,
                group,
                first,
            } => {
                let samples = files.iter().map(|f| read_sound(f)?.sample());
                soundgroup::build(*group, *first, &samples.collect::<Result<Vec<_>>>()?)
            }
        }
    }
}

fn read(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).with_context(|| format!("can't read {}", path.display()))
}

/// Checks that data is streamed music. The drive reads it in blocks of 32 KB and the game stops
/// at a file of any other length.
pub fn check_stream(data: &[u8]) -> Result<()> {
    // each frame has its two header bytes twice
    let (frames, _) = data.as_chunks::<{ dtkadpcm::FRAME_BYTES }>();
    let ok = frames.iter().all(|f| f[0] == f[2] && f[1] == f[3]);
    if data.is_empty() || !data.len().is_multiple_of(dtkadpcm::PAD_ALIGN) || !ok {
        bail!("this is not streamed music (.adp): add your WAV or MP3 in MSSB Editor, which converts it");
    }
    Ok(())
}

/// Checks that a sound is there and can be one.
pub fn check_sound(path: &Path) -> Result<()> {
    read_sound(path).map(|_| ())
}

fn read_sound(path: &Path) -> Result<soundgroup::Mono> {
    let shown = || format!("sound {}", path.display());
    if !path.is_file() {
        bail!("{} isn't there", shown());
    }
    if !audioin::is_wav(path) {
        bail!("{} isn't a WAV file", shown());
    }
    let sound = soundgroup::load(path).and_then(|s| s.mono());
    let sound = sound.with_context(shown)?;
    if sound.pcm.is_empty() {
        bail!("{} has no sound in it", shown());
    }
    Ok(sound)
}

/// Checks that a picture is there and can be one.
pub fn check_png(path: &Path) -> Result<()> {
    read_picture(path).map(|_| ())
}

/// A PNG's width, height and pixels.
fn read_picture(path: &Path) -> Result<(usize, usize, Vec<u8>)> {
    let shown = || format!("picture {}", path.display());
    let (w, h, rgba) = image::read_png(&read(path)?).with_context(shown)?;
    if !(1..=1024).contains(&w) || !(1..=1024).contains(&h) {
        bail!(
            "{}: it is {w}×{h}, and a side can be 1 to 1024 pixels",
            shown()
        );
    }
    Ok((w, h, rgba))
}

/// A texture table with a picture per file, laid out like the game's own: the records, then
/// each picture's palette and pixels.
fn texture_table(files: &[PathBuf], format: u32) -> Result<Vec<u8>> {
    const RECORD: usize = 0x20;
    let align = |n: usize| n.next_multiple_of(0x20);
    let colours = match format {
        gx::GX_TF_C4 => 16,
        gx::GX_TF_C8 => 256,
        _ => 0,
    };
    let mut out = vec![0; files.len() * RECORD];
    for (index, path) in files.iter().enumerate() {
        let (width, height, rgba) = read_picture(path)?;
        let tlut_offset = if colours > 0 { out.len() } else { 0 };
        let t = Texture {
            index,
            base: 0,
            data_offset: out.len() + colours * 2,
            tlut_offset,
            width,
            height,
            flags: [0, 0, 1, 1], // smooth when drawn larger or smaller
            fmt: format,
            tlut_count: colours,
            tlut_fmt: gx::GX_TL_RGB5A3,
            mips: 0,
            lod_bias: 0.0,
        };
        let (pixels, tlut, ..) = texedit::encode_texture(&t, &rgba, width, height)
            .with_context(|| format!("picture {}", path.display()))?;
        if let Some(tlut) = tlut {
            out.extend(tlut);
            out.resize(tlut_offset + colours * 2, 0);
        }
        out.extend(pixels);
        out.resize(align(out.len()), 0);
        let count = if index == 0 { files.len() as u16 } else { 0 };
        let r = &mut out[index * RECORD..][..RECORD];
        r[..2].copy_from_slice(&count.to_be_bytes());
        r[4..8].copy_from_slice(&(t.data_offset as u32).to_be_bytes());
        r[8..12].copy_from_slice(&(t.tlut_offset as u32).to_be_bytes());
        r[12..14].copy_from_slice(&(height as u16).to_be_bytes());
        r[14..16].copy_from_slice(&(width as u16).to_be_bytes());
        r[16..20].copy_from_slice(&t.flags);
        r[27] = format as u8;
        r[28..30].copy_from_slice(&(colours as u16).to_be_bytes());
        r[30] = if colours > 0 { t.tlut_fmt as u8 } else { 0 };
    }
    Ok(out)
}

/// A file a mod adds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    /// `tex/my_logo`
    pub name: String,
    /// Its description.
    pub toml: PathBuf,
    pub source: Source,
}

impl Added {
    pub fn macro_name(&self) -> String {
        let m = macro_name(&self.name);
        match self.source {
            Source::Stream(_) => m.replacen("ADDED_ASSET_", "ADDED_STREAM_", 1),
            _ => m,
        }
    }

    /// The C names of a sound group's number and of its sound effects, with the numbers.
    pub fn sounds(&self) -> Vec<(String, u16)> {
        let Source::Sounds {
            files,
            group,
            first,
        } = &self.source
        else {
            return Vec::new();
        };
        let mine = macro_name(&self.name);
        let leaf = self.name.rsplit('/').next().unwrap_or(&self.name);
        let one = |f: &PathBuf| {
            let stem = f.file_stem().unwrap_or_default().to_string_lossy();
            // boing.wav of sfx/boing doesn't say it twice
            let name = if stem == leaf {
                mine.clone()
            } else {
                macro_name(&format!("{}/{stem}", self.name))
            };
            name.replacen("ADDED_ASSET_", "ADDED_SOUND_", 1)
        };
        std::iter::once((mine.replacen("ADDED_ASSET_", "ADDED_GROUP_", 1), *group))
            .chain(files.iter().map(one).zip(*first..))
            .collect()
    }

    /// The file the build has to make for it, if it is one of those.
    pub fn built(&self) -> Option<&Path> {
        match &self.source {
            Source::Built { path, .. } => Some(path),
            _ => None,
        }
    }

    /// Where streamed music is on the disc.
    pub fn stream(&self) -> Option<(String, &Path)> {
        match &self.source {
            Source::Stream(path) => Some((format!("{FOLDER}/{}.adp", self.name), path)),
            _ => None,
        }
    }
}

/// The C name of an added file: mssb-dtk's rule for its own (tools/gen_assets_h.py), with a
/// prefix of its own so that a later name there can't be the same.
pub fn macro_name(name: &str) -> String {
    let words: Vec<_> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    format!("ADDED_ASSET_{}", words.join("_").to_ascii_uppercase())
}

/// Checks a name such as `tex/my_logo`.
pub fn check_name(name: &str) -> Result<()> {
    let ok = |part: &str| {
        part.bytes().any(|b| b.is_ascii_alphanumeric())
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    if !name.split('/').all(ok) {
        bail!("{name:?} can't be a name: use letters, digits, _ and -, with / between folders");
    }
    Ok(())
}

/// The folder's added files for the release `base`, by name. None without an `added/` folder.
pub fn load(root: &Path, base: &str) -> Result<Option<Vec<Added>>> {
    let dir = root.join(FOLDER);
    if !dir.is_dir() {
        return Ok(None);
    }
    let build = root.join("build").join(base);
    let mut found = Vec::new();
    descriptions(&dir, "", &mut found)?;
    let mut out: Vec<Added> = Vec::new();
    let mut macros: BTreeMap<String, String> = BTreeMap::new();
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    let (mut next_group, mut next_sound) = (FIRST_GROUP, FIRST_SOUND);
    for (name, toml) in found {
        let shown = format!("{FOLDER}/{name}.toml");
        check_name(&name).with_context(|| shown.clone())?;
        if let Some(other) = macros.insert(macro_name(&name), name.clone()) {
            bail!(
                "{FOLDER}/{other}.toml and {shown} would both be {} in C: rename one of them",
                macro_name(&name)
            );
        }
        let text = fs::read_to_string(&toml).with_context(|| format!("reading {shown}"))?;
        let mut source = parse(&text, base, toml.parent().unwrap_or(&dir), &build)
            .with_context(|| format!("{shown} can't be used"))?;
        if let Source::Sounds {
            files,
            group,
            first,
        } = &mut source
        {
            let end = usize::from(next_sound) + files.len();
            if next_group > LAST_GROUP || end > usize::from(LAST_SOUND) + 1 {
                bail!("{shown}: there are too many added sounds");
            }
            (*group, *first) = (next_group, next_sound);
            (next_group, next_sound) = (next_group + 1, end as u16);
        }
        let a = Added { name, toml, source };
        for (c, _) in a.sounds() {
            if let Some(other) = names.insert(c.clone(), a.name.clone()) {
                bail!("two sounds would both be {c} in C, in {FOLDER}/{other}.toml and {shown}: rename one of the files");
            }
        }
        out.push(a);
    }
    Ok(Some(out))
}

/// The .toml files under `dir`, by the name each gives: (`tex/my_logo`, its path), sorted.
fn descriptions(dir: &Path, before: &str, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    let list = fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))?;
    let mut paths = list
        .map(|e| Ok(e?.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.sort();
    for p in paths {
        let file = p.file_name().unwrap_or_default().to_string_lossy();
        if file.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            descriptions(&p, &format!("{before}{file}/"), out)?;
        } else if let Some(stem) = file.strip_suffix(".toml") {
            out.push((format!("{before}{stem}"), p.clone()));
        }
    }
    Ok(())
}

/// Reads a description. `build` is the build folder of the release `base`.
fn parse(text: &str, base: &str, beside: &Path, build: &Path) -> Result<Source> {
    // Notepad can put a byte-order mark at the start
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let doc: toml::Table = text.parse()?;
    let is_release = |k: &str| versions::retail_by_id(k).is_some();
    let own = match doc.get(base) {
        Some(toml::Value::Table(t)) => t,
        Some(_) => bail!("{base} has to be a table: [{base}]"),
        None => &doc,
    };
    // a line that is skipped would give the game something else than the mod asks for
    let known = |k: &str| {
        matches!(
            k,
            "file" | "built" | "copy" | "compress" | "pictures" | "format" | "stream" | "sounds"
        )
    };
    let mut keys = doc.keys().filter(|k| !is_release(k)).chain(own.keys());
    if let Some(k) = keys.find(|k| !known(k) && !is_release(k)) {
        bail!("this version of the editor doesn't know {k:?}");
    }
    let string = |key: &str| match own.get(key) {
        None => Ok(None),
        Some(toml::Value::String(s)) if !s.is_empty() => Ok(Some(s.as_str())),
        Some(_) => bail!("{key} has to be text in quotes"),
    };
    let compress = match own.get("compress") {
        None => None,
        Some(toml::Value::Boolean(b)) => Some(*b),
        Some(_) => bail!("compress has to be true or false"),
    };
    // a path that stays inside the folder it starts from
    let inside = |f: &str| {
        let plain = |c: Component| matches!(c, Component::Normal(_));
        !f.is_empty() && !f.contains(['\\', ':']) && Path::new(f).components().all(plain)
    };
    let here = |f: &str| {
        if !inside(f) {
            bail!("file {f:?} has to be beside the description or in a folder there, with / between folders");
        }
        Ok(beside.join(f))
    };
    let format = match string("format")? {
        None => None,
        Some(f) => Some(format_by_name(f)?),
    };
    let pictures = own.get("pictures");
    if format.is_some() && !matches!(pictures, Some(toml::Value::Array(_))) {
        bail!("format is for a file made with pictures = [...]");
    }
    if let Some(f) = string("stream")? {
        if let Some(k) = own.keys().find(|k| *k != "stream" && known(k)) {
            bail!("stream can't be used with {k}");
        }
        return Ok(Source::Stream(here(f)?));
    }
    if let Some(f) = string("built")? {
        let other = |k: &&String| !matches!(k.as_str(), "built" | "compress") && known(k);
        if let Some(k) = own.keys().find(other) {
            bail!("built can't be used with {k}");
        }
        if !inside(f) {
            bail!("built {f:?} has to be in the release's build folder: a path from build/{base}/, with / between folders");
        }
        return Ok(Source::Built {
            path: build.join(f),
            compress: compress.unwrap_or(true),
        });
    }
    if let Some(list) = own.get("sounds") {
        if let Some(k) = own.keys().find(|k| *k != "sounds" && known(k)) {
            bail!("sounds can't be used with {k}");
        }
        let names = list.as_array().filter(|a| !a.is_empty());
        let names = names.and_then(|a| a.iter().map(|f| f.as_str()).collect::<Option<Vec<_>>>());
        let Some(names) = names else {
            bail!("sounds has to be a list of WAV files: [\"boing.wav\"]");
        };
        let files: Vec<PathBuf> = names.into_iter().map(here).collect::<Result<_>>()?;
        let named = |f: &PathBuf| {
            let stem = f.file_stem().unwrap_or_default().to_string_lossy();
            stem.bytes().any(|b| b.is_ascii_alphanumeric())
        };
        if let Some(f) = files.iter().find(|f| !named(f)) {
            bail!("{} needs a letter or digit in its name", f.display());
        }
        return Ok(Source::Sounds {
            files,
            group: 0,
            first: 0,
        });
    }
    match (string("file")?, string("copy")?, pictures) {
        (Some(f), None, None) => Ok(Source::File {
            path: here(f)?,
            compress: compress.unwrap_or(true),
        }),
        (None, Some(_), _) if compress.is_some() => {
            bail!("a copy is stored the way the game's own file is: remove the compress line")
        }
        (None, Some(c), pictures) => {
            let mut list = Vec::new();
            match pictures {
                None => {}
                Some(toml::Value::Table(t)) => {
                    for (n, f) in t {
                        let (Ok(n), Some(f)) = (n.parse(), f.as_str()) else {
                            bail!("under [pictures], a line is a texture's number and a PNG file: 12 = \"sign.png\"");
                        };
                        list.push((n, here(f)?));
                    }
                }
                Some(_) => bail!(
                    "the pictures of a copy go in a table, by their numbers: [pictures], then 12 = \"sign.png\""
                ),
            }
            list.sort();
            if let Some(w) = list.windows(2).find(|w| w[0].0 == w[1].0) {
                bail!("picture {} is there twice", w[0].0);
            }
            Ok(Source::Copy {
                path: c.to_string(),
                pictures: list,
            })
        }
        (None, None, Some(toml::Value::Array(a))) if !a.is_empty() => {
            let names = a.iter().map(|f| match f.as_str() {
                Some(f) => here(f),
                None => bail!("pictures has to be a list of PNG files: [\"my_logo.png\"]"),
            });
            Ok(Source::Pictures {
                files: names.collect::<Result<_>>()?,
                format: format.unwrap_or(FORMATS[0]),
                compress: compress.unwrap_or(true),
            })
        }
        (None, None, Some(_)) => {
            bail!("pictures has to be a list of PNG files: [\"my_logo.png\"]")
        }
        (None, None, None) => {
            bail!("it has to say file = \"...\", built = \"...\", copy = \"...\", pictures = [\"...\"], sounds = [\"...\"] or stream = \"...\"")
        }
        _ => bail!("it can have only one of file, copy and pictures = [...]"),
    }
}

/// One of [`FORMATS`] by its name.
pub fn format_by_name(name: &str) -> Result<u32> {
    let names = || FORMATS.into_iter().filter_map(gx::format_name);
    let same = |f: &u32| gx::format_name(*f) == Some(name);
    FORMATS.into_iter().find(same).with_context(|| {
        let all: Vec<_> = names().collect();
        format!(
            "there is no picture format {name:?}: choose one of {}",
            all.join(", ")
        )
    })
}

/// The four words C code holds in place of the file's record until the code is linked.
pub fn marker(name: &str) -> [u8; 16] {
    let mut m = [0; 16];
    m[..8].copy_from_slice(&MAGIC);
    m[8..].copy_from_slice(&Sha1::digest(name.as_bytes())[..8]);
    m
}

fn header(list: &[Added]) -> String {
    let mut s = String::from(
        "#ifndef _ADDED_ASSETS_H\n#define _ADDED_ASSETS_H\n\n\
         /*\n \
         * Written by MSSB Editor from the folder's added/. Don't edit it.\n \
         *\n \
         * One macro per added file, used like the ASSET_ ones in main/file/assets.h:\n \
         *     MatchFileDescriptor f = { ADDED_ASSET_TEX_MY_LOGO };\n \
         * The words are a marker. Building with MSSB Editor or `mssbtool decomp build`\n \
         * writes the file's record over it; ninja on its own does not.\n \
         *\n \
         * A sound group also has its number, and one for each of its sounds:\n \
         *     sndFXStart(ADDED_SOUND_SFX_BOING, 0x7F, SOUND_PAN_CENTER);\n \
         *\n \
         * Streamed music has a path and its length instead:\n \
         *     StreamDescriptor s = { ADDED_STREAM_MUSIC_MY_SONG };\n \
         */\n\n",
    );
    for a in list {
        let words = match a.stream() {
            // the same four words as a row of the game's streamDescriptors
            Some((path, file)) => {
                let len = fs::metadata(file).map_or(0, |m| m.len());
                let len = format!("0x{len:X}");
                vec![format!("\"{path}\""), len.clone(), "0".to_string(), len]
            }
            None => {
                let m = marker(&a.name);
                m.chunks(4).map(|w| format!("0x{}", hex(w))).collect()
            }
        };
        s.push_str(&format!(
            "#define {} {} /* {} */\n",
            a.macro_name(),
            words.join(", "),
            a.name
        ));
        for (c, n) in a.sounds() {
            s.push_str(&format!("#define {c} {n}\n"));
        }
    }
    s.push_str("\n#endif\n");
    s
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02X}")).collect()
}

/// Writes the header into `build`, a release's build folder, and returns its path. It is left
/// alone when it wouldn't change, so ninja compiles nothing again. Without an `added/` folder
/// (`list` is None) there is no header.
pub fn write_header(build: &Path, list: Option<&[Added]>) -> Result<Option<PathBuf>> {
    let path = build.join("include").join(HEADER);
    let Some(list) = list else {
        if path.exists() {
            fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
        return Ok(None);
    };
    assets::write_if_changed(&path, header(list).as_bytes())?;
    Ok(Some(path))
}

/// Per added file, the record that goes over its marker.
pub type Records = BTreeMap<String, [u8; 16]>;

/// Writes the records over the markers in a linked binary, and adds to `counts` how many each
/// file has. An error when a marker is left that belongs to none of them.
pub fn patch(
    bin: &mut [u8],
    records: &Records,
    counts: &mut BTreeMap<String, usize>,
) -> Result<()> {
    let by_marker: BTreeMap<[u8; 16], (&String, &[u8; 16])> = records
        .iter()
        .map(|(name, r)| (marker(name), (name, r)))
        .collect();
    let mut i = 0;
    while i + 16 <= bin.len() {
        // byte by byte: a table of bytes can start anywhere
        if bin[i] != MAGIC[0] || bin[i..i + 8] != MAGIC {
            i += 1;
            continue;
        }
        let Some((name, record)) = by_marker.get(&bin[i..i + 16]) else {
            bail!(
                "the code uses an added file that isn't in {FOLDER}/ any more: \
                 delete the build folder and build again"
            );
        };
        bin[i..i + 16].copy_from_slice(*record);
        *counts.entry(name.to_string()).or_default() += 1;
        i += 16;
    }
    Ok(())
}

const RECORDS: &str = "added_records.txt";
const USES: &str = "added_uses.txt";

/// Saves the records of the last pack in `out`.
pub fn save_records(out: &Path, records: &Records) -> Result<()> {
    let lines = records.iter().map(|(n, r)| format!("{n} {}\n", hex(r)));
    assets::write_if_changed(&out.join(RECORDS), lines.collect::<String>().as_bytes())?;
    Ok(())
}

/// The records [`save_records`] saved.
pub fn read_records(out: &Path) -> Result<Records> {
    let path = out.join(RECORDS);
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let line = |l: &str| {
        let (name, h) = l.split_once(' ')?;
        let r = u128::from_str_radix(h, 16).ok()?;
        Some((name.to_string(), r.to_be_bytes()))
    };
    text.lines()
        .map(|l| line(l).with_context(|| format!("{}: can't read {l:?}", path.display())))
        .collect()
}

/// Saves how often the code of the last build uses each file.
pub fn save_uses(build: &Path, uses: &BTreeMap<String, usize>) -> Result<()> {
    let lines = uses.iter().map(|(n, c)| format!("{n} {c}\n"));
    assets::write_if_changed(&build.join(USES), lines.collect::<String>().as_bytes())?;
    Ok(())
}

/// How often the code of the last build uses each file it packed. Empty before a build.
pub fn uses(build: &Path) -> BTreeMap<String, usize> {
    let text = fs::read_to_string(build.join(USES)).unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let (name, n) = l.split_once(' ')?;
            Some((name.to_string(), n.parse().ok()?))
        })
        .collect()
}

// ------------------------------------------------------------- changes --

/// Refuses a name that can't be used, or that a file already has, also only in C.
fn check_free(root: &Path, name: &str, except: Option<&str>) -> Result<()> {
    check_name(name)?;
    let dir = root.join(FOLDER);
    let mut found = Vec::new();
    if dir.is_dir() {
        descriptions(&dir, "", &mut found)?;
    }
    for (other, _) in found {
        // on Windows and macOS, names that differ in capitals only are the same file
        let same = other.eq_ignore_ascii_case(name);
        if Some(other.as_str()) == except {
            if same {
                bail!("it already has that name");
            }
            continue;
        }
        if same {
            bail!("there is already an added file {other}");
        }
        if macro_name(&other) == macro_name(name) {
            bail!(
                "{name} would have the same name in C as {other}, {}: choose another",
                macro_name(name)
            );
        }
    }
    Ok(())
}

fn toml_of(root: &Path, name: &str) -> PathBuf {
    root.join(FOLDER).join(format!("{name}.toml"))
}

/// Writes a file that isn't there yet.
fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
    }
    let f = fs::File::options().write(true).create_new(true).open(path);
    let mut f = f.with_context(|| format!("can't make {}", path.display()))?;
    std::io::Write::write_all(&mut f, data)?;
    Ok(())
}

/// Adds a file in the game's format under a new name.
pub fn create(root: &Path, name: &str, data: &[u8]) -> Result<()> {
    check_free(root, name, None)?;
    if data.is_empty() {
        bail!("the file is empty");
    }
    create_with(root, name, data, "file", "dat")
}

/// Adds streamed music, already in the game's format, under a new name.
pub fn create_stream(root: &Path, name: &str, adp: &[u8]) -> Result<()> {
    check_free(root, name, None)?;
    check_stream(adp)?;
    create_with(root, name, adp, "stream", "adp")
}

fn create_with(root: &Path, name: &str, data: &[u8], key: &str, extension: &str) -> Result<()> {
    let toml = toml_of(root, name);
    let file = toml.with_extension(extension);
    write_new(&file, data)?;
    let leaf = file.file_name().unwrap_or_default().to_string_lossy();
    let line = if key == "sounds" {
        format!("{key} = [\"{leaf}\"]\n")
    } else {
        format!("{key} = \"{leaf}\"\n")
    };
    write_new(&toml, line.as_bytes())
}

/// Adds a file made of one PNG picture under a new name.
pub fn create_picture(root: &Path, name: &str, png: &[u8], format: u32) -> Result<()> {
    check_free(root, name, None)?;
    let toml = toml_of(root, name);
    let file = toml.with_extension("png");
    write_new(&file, png)?;
    let leaf = file.file_name().unwrap_or_default().to_string_lossy();
    let mut text = format!("pictures = [\"{leaf}\"]\n");
    if format != FORMATS[0] {
        let f = gx::format_name(format).unwrap_or_default();
        text.push_str(&format!("format = \"{f}\"\n"));
    }
    // a picture that can't be used leaves nothing behind
    let made = texture_table(std::slice::from_ref(&file), format).map(|_| ());
    let made = made.and_then(|()| write_new(&toml, text.as_bytes()));
    if made.is_err() {
        let _ = fs::remove_file(&file);
        forget_empty(root, &toml);
    }
    made
}

/// Gives a copy a picture of the mod's own in place of texture `n`, or the game's own again
/// when `png` is None. The other release keeps what it has when the two have lines of their own.
pub fn set_copy_picture(
    root: &Path,
    name: &str,
    base: &str,
    n: usize,
    png: Option<&[u8]>,
) -> Result<()> {
    let toml = toml_of(root, name);
    let old = fs::read_to_string(&toml).with_context(|| format!("reading {}", toml.display()))?;
    let old_text = old.trim_start_matches('\u{FEFF}').to_string();
    // the other release may use the same picture, which then has to stay
    let twice = |text: &str, f: &str| text.matches(&format!("\"{f}\"")).count() > 1;
    let mut doc: toml_edit::DocumentMut = old_text.parse()?;
    let table = match doc.get_mut(base).and_then(|t| t.as_table_mut()) {
        Some(t) => t,
        None => doc.as_table_mut(),
    };
    let key = n.to_string();
    let had = table.get("pictures").and_then(|p| p.get(&key));
    let had = had.and_then(|f| f.as_str()).map(str::to_string);
    let mut gone = None;
    match png {
        Some(png) => {
            let file = match had {
                Some(f) if own_files(root, name)?.contains(&f) && !twice(&old_text, &f) => f,
                _ => {
                    let leaf = name.rsplit('/').next().unwrap_or(name);
                    let free = |f: &String| !toml.with_file_name(f).exists();
                    let first = std::iter::once(format!("{leaf}.{n}.png"));
                    let more = (2..).map(|i| format!("{leaf}.{n}-{i}.png"));
                    first.chain(more).find(free).unwrap_or_default()
                }
            };
            write_over(&toml.with_file_name(&file), png)?;
            let pictures = table
                .entry("pictures")
                .or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
            pictures[&key] = toml_edit::value(file);
        }
        None => {
            let own = own_files(root, name)?;
            let pictures = table
                .get_mut("pictures")
                .and_then(|p| p.as_table_like_mut());
            let Some(pictures) = pictures.filter(|p| p.contains_key(&key)) else {
                bail!("picture {n} is the game's own already");
            };
            pictures.remove(&key);
            if pictures.is_empty() {
                table.remove("pictures");
            }
            gone = had.filter(|f| own.contains(f));
        }
    }
    let text = doc.to_string();
    write_over(&toml, text.as_bytes())?;
    if let Some(f) = gone.filter(|f| !named_files(&toml).unwrap_or_default().contains(f)) {
        fs::remove_file(toml.with_file_name(f))?;
    }
    Ok(())
}

/// Adds a sound group with one sound, a WAV file, under a new name.
pub fn create_sounds(root: &Path, name: &str, base: &str, wav: &[u8]) -> Result<()> {
    check_free(root, name, None)?;
    create_with(root, name, wav, "sounds", "wav")?;
    let toml = toml_of(root, name);
    let made = check_sound(&toml.with_extension("wav")).and_then(|()| load(root, base));
    if made.is_err() {
        // what can't be used leaves nothing behind
        remove(root, name)?;
    }
    made.map(|_| ())
}

/// What to do with a sound group's list.
pub enum SoundEdit<'a> {
    /// A new sound at the end, with a name for its file.
    Add(&'a str, &'a [u8]),
    Replace(usize, &'a [u8]),
    Remove(usize),
}

/// Changes the sounds of a group for the release `base`.
pub fn edit_sounds(root: &Path, name: &str, base: &str, edit: SoundEdit) -> Result<()> {
    let toml = toml_of(root, name);
    let old = fs::read_to_string(&toml).with_context(|| format!("reading {}", toml.display()))?;
    let mut doc: toml_edit::DocumentMut = old.trim_start_matches('\u{FEFF}').parse()?;
    let table = match doc.get_mut(base).and_then(|t| t.as_table_mut()) {
        Some(t) => t,
        None => doc.as_table_mut(),
    };
    let list = table.get_mut("sounds").and_then(|s| s.as_array_mut());
    let list = list.with_context(|| format!("{name} has no sounds of its own"))?;
    let file = |list: &toml_edit::Array, n: usize| {
        let f = list.get(n).and_then(|f| f.as_str());
        f.map(str::to_string)
            .with_context(|| format!("there is no sound {n}"))
    };
    let mut made = None;
    let mut gone = None;
    match edit {
        SoundEdit::Replace(n, wav) => {
            return write_over(&toml.with_file_name(file(list, n)?), wav);
        }
        SoundEdit::Add(stem, wav) => {
            let word = |c: char| if c.is_ascii_alphanumeric() { c } else { '_' };
            let stem: String = stem.chars().map(word).collect();
            let stem = stem.trim_matches('_');
            let stem = if stem.is_empty() { "sound" } else { stem };
            let free = |f: &String| !toml.with_file_name(f).exists();
            let first = std::iter::once(format!("{stem}.wav"));
            let more = (2..).map(|i| format!("{stem}_{i}.wav"));
            let leaf = first.chain(more).find(free).unwrap_or_default();
            let path = toml.with_file_name(&leaf);
            write_new(&path, wav)?;
            list.push(leaf);
            made = Some(path);
        }
        SoundEdit::Remove(n) => {
            if list.len() == 1 {
                bail!("it is the only sound in {name}: remove the whole file instead");
            }
            gone = Some(file(list, n)?);
            list.remove(n);
        }
    }
    let own = own_files(root, name)?;
    write_over(&toml, doc.to_string().as_bytes())?;
    if let Err(e) = load(root, base) {
        write_over(&toml, old.as_bytes())?;
        if let Some(path) = made {
            fs::remove_file(path)?;
        }
        return Err(e);
    }
    let unused =
        |f: &String| own.contains(f) && !named_files(&toml).is_ok_and(|now| now.contains(f));
    if let Some(f) = gone.filter(unused) {
        fs::remove_file(toml.with_file_name(f))?;
    }
    Ok(())
}

/// Writes a file in one step, so that a failure leaves the old one.
pub fn write_over(path: &Path, data: &[u8]) -> Result<()> {
    let mut tmp = path.to_path_buf().into_os_string();
    tmp.push(".tmp");
    fs::write(&tmp, data).with_context(|| format!("writing {}", path.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

/// Adds a copy of one of the game's files, by its path in assets/.
pub fn create_copy(root: &Path, name: &str, of: &str) -> Result<()> {
    check_free(root, name, None)?;
    write_new(
        &toml_of(root, name),
        format!("copy = \"{of}\"\n").as_bytes(),
    )
}

/// The files a description names, for every release, as it names them.
fn named_files(toml: &Path) -> Result<Vec<String>> {
    let text = fs::read_to_string(toml).with_context(|| format!("reading {}", toml.display()))?;
    let doc: toml::Table = text.trim_start_matches('\u{FEFF}').parse()?;
    let tables = doc.values().filter_map(|v| v.as_table());
    let mut out: Vec<String> = std::iter::once(&doc)
        .chain(tables)
        .flat_map(|t| {
            let lists = [t.get("pictures"), t.get("sounds")];
            let pictures = lists.into_iter().flat_map(|l| match l {
                Some(toml::Value::Array(a)) => a.iter().collect(),
                Some(toml::Value::Table(t)) => t.values().collect::<Vec<_>>(),
                _ => Vec::new(),
            });
            let one = [t.get("file"), t.get("stream")];
            one.into_iter().flatten().chain(pictures)
        })
        .filter_map(|f| Some(f.as_str()?.to_string()))
        .collect();
    out.sort();
    out.dedup();
    Ok(out)
}

/// The files an added file is made of that are there: its description first.
pub fn parts(root: &Path, name: &str) -> Result<Vec<PathBuf>> {
    let toml = toml_of(root, name);
    let files = named_files(&toml)?;
    let files = files.iter().map(|f| toml.with_file_name(f));
    Ok(std::iter::once(toml.clone())
        .chain(files.filter(|p| p.is_file()))
        .collect())
}

/// The files only this description uses, which go where it goes.
fn own_files(root: &Path, name: &str) -> Result<Vec<String>> {
    let toml = toml_of(root, name);
    let beside = |t: &Path, f: &str| t.parent().unwrap_or(root).join(f);
    let mut all = Vec::new();
    descriptions(&root.join(FOLDER), "", &mut all)?;
    let mut others = Vec::new();
    for (_, t) in all.iter().filter(|(n, _)| n != name) {
        others.extend(named_files(t)?.iter().map(|f| beside(t, f)));
    }
    let mut mine = named_files(&toml)?;
    mine.retain(|f| {
        let p = beside(&toml, f);
        p.is_file() && !others.contains(&p)
    });
    Ok(mine)
}

/// Gives an added file another name. Its data moves with it, under the new name when it had
/// the old one.
pub fn rename(root: &Path, name: &str, new: &str) -> Result<()> {
    check_free(root, new, Some(name))?;
    let (from, to) = (toml_of(root, name), toml_of(root, new));
    if !from.is_file() {
        bail!("there is no added file {name}");
    }
    let mut text = fs::read_to_string(&from)?;
    let stem = |n: &str| n.rsplit('/').next().unwrap_or(n).to_string();
    let same_folder = from.parent() == to.parent();
    let mut moves = Vec::new();
    for f in own_files(root, name)? {
        let base = f.rsplit('/').next().unwrap_or(&f);
        let renamed = match base.strip_prefix(&stem(name)) {
            Some(rest) if rest.starts_with('.') => {
                format!("{}{}{rest}", &f[..f.len() - base.len()], stem(new))
            }
            _ => f.clone(),
        };
        if same_folder && renamed == f {
            continue;
        }
        if renamed != f {
            let (old, new) = (format!("\"{f}\""), format!("\"{renamed}\""));
            if !text.contains(&old) {
                bail!("{FOLDER}/{name}.toml has to be renamed by hand: a file in it isn't in plain quotes");
            }
            text = text.replace(&old, &new);
        }
        let at = |t: &Path, f: &str| t.parent().unwrap_or(root).join(f);
        moves.push((at(&from, &f), at(&to, &renamed)));
    }
    if !same_folder {
        // a file shared with another description stays, so this one couldn't find it
        let moved = own_files(root, name)?;
        if let Some(f) = named_files(&from)?.iter().find(|f| !moved.contains(f)) {
            bail!(
                "another added file uses {f} too, or it isn't there: keep the folder in the name"
            );
        }
    }
    for (_, to) in &moves {
        if to.exists() {
            bail!("{} is already there", to.display());
        }
    }
    let mut done: Vec<&(PathBuf, PathBuf)> = Vec::new();
    let mut go = || -> Result<()> {
        for m in &moves {
            if let Some(dir) = m.1.parent() {
                fs::create_dir_all(dir)?;
            }
            fs::rename(&m.0, &m.1).with_context(|| format!("moving {}", m.0.display()))?;
            done.push(m);
        }
        write_new(&to, text.as_bytes())
    };
    if let Err(e) = go() {
        for (from, to) in done {
            let _ = fs::rename(to, from);
        }
        return Err(e);
    }
    fs::remove_file(&from).with_context(|| format!("removing {}", from.display()))?;
    forget_empty(root, &from);
    Ok(())
}

/// The files [`remove`] deletes, by their paths in the decomp folder.
pub fn files_of(root: &Path, name: &str) -> Result<Vec<String>> {
    let toml = format!("{FOLDER}/{name}.toml");
    let dir = toml.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    let mut out = vec![toml];
    let own = own_files(root, name)?;
    out.extend(own.iter().map(|f| format!("{dir}/{f}")));
    Ok(out)
}

/// Deletes an added file: its description, and the data no other description uses.
pub fn remove(root: &Path, name: &str) -> Result<()> {
    let files = files_of(root, name)?;
    // the description last: without it nothing says what the rest is
    for f in files.iter().rev() {
        let p = root.join(f);
        fs::remove_file(&p).with_context(|| format!("removing {}", p.display()))?;
    }
    forget_empty(root, &toml_of(root, name));
    Ok(())
}

/// Removes the folders in added/ that a file left empty. added/ itself stays, so that C code
/// that includes the header still finds one.
pub fn forget_empty(root: &Path, file: &Path) {
    let top = root.join(FOLDER);
    let mut dir = file.parent();
    while let Some(d) = dir.filter(|d| *d != top && d.starts_with(&top)) {
        // fails when something is in it
        if fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

/// Where the folder's own code uses a C name: `src/main/a.c:12`.
pub fn used_in(root: &Path, c_name: &str) -> Vec<String> {
    fn walk(dir: &Path, shown: &str, c_name: &str, out: &mut Vec<String>) {
        let Ok(list) = fs::read_dir(dir) else { return };
        let mut paths: Vec<_> = list.flatten().map(|e| e.path()).collect();
        paths.sort();
        for p in paths {
            let shown = format!(
                "{shown}/{}",
                p.file_name().unwrap_or_default().to_string_lossy()
            );
            if p.is_dir() {
                walk(&p, &shown, c_name, out);
                continue;
            }
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
            if !matches!(ext, "c" | "h" | "cpp" | "hpp" | "inc") {
                continue;
            }
            let Ok(data) = fs::read(&p) else { continue };
            for (n, line) in String::from_utf8_lossy(&data).lines().enumerate() {
                let mut words = line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
                if words.any(|w| w == c_name) {
                    out.push(format!("{shown}:{}", n + 1));
                }
            }
        }
    }
    let mut out = Vec::new();
    for d in ["src", "include", "libs"] {
        walk(&root.join(d), d, c_name, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("mssb-added-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        for (p, text) in files {
            let p = root.join(p);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
        root
    }

    fn copy(path: &str) -> Source {
        Source::Copy {
            path: path.into(),
            pictures: Vec::new(),
        }
    }

    fn get(text: &str, base: &str) -> Result<Source> {
        parse(text, base, Path::new("x"), &Path::new("build").join(base))
    }

    #[test]
    fn c_names_follow_the_decomps_rule() {
        assert_eq!(macro_name("tex/my_logo"), "ADDED_ASSET_TEX_MY_LOGO");
        assert_eq!(macro_name("a--b/c_1_"), "ADDED_ASSET_A_B_C_1");
        assert!(check_name("tex/my-logo_2").is_ok());
        for bad in ["", "/a", "a/", "a//b", "../a", "a b", "a.b", "é", "a/_"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn reads_descriptions() {
        let root = folder(
            "read",
            &[
                ("added/README.md", "hello"),
                (
                    "added/tex/my_logo.toml",
                    "\u{FEFF}file = \"my_logo.dat\"\r\n",
                ),
                ("added/field.toml", "copy = \"stadium/a.dat\""),
            ],
        );
        let list = load(&root, "GYQE01").unwrap().unwrap();
        let names: Vec<_> = list.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["field", "tex/my_logo"]);
        assert_eq!(list[0].source, copy("stadium/a.dat"));
        let path = root.join("added/tex").join("my_logo.dat");
        let compress = true;
        assert_eq!(list[1].source, Source::File { path, compress });
        assert_eq!(load(&root.join("added/tex"), "GYQE01").unwrap(), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_release_can_have_lines_of_its_own() {
        let t = "copy = \"a.dat\"\n[GYQJ01]\ncopy = \"b.dat\"\n";
        assert_eq!(get(t, "GYQE01").unwrap(), copy("a.dat"));
        assert_eq!(get(t, "GYQJ01").unwrap(), copy("b.dat"));
        assert_eq!(get("copy = \"a.dat\"", "GYQJ01").unwrap(), copy("a.dat"));
    }

    #[test]
    fn refuses_unclear_descriptions() {
        for bad in [
            "",
            "file = 1",
            "file = \"\"",
            "file = \"a\"\ncopy = \"b\"",
            "file = \"../a\"",
            "file = \"/a\"",
            "file = \"C:/a\"",
            "file = \"a\\\\b\"",
            "file = \"a\"\ncompress = 1",
            "copy = \"a\"\ncompress = false",
            "file = \"a\"\ntextures = [\"b.png\"]",
            "file = \"a\"\npictures = [\"b.png\"]",
            "file = \"a\"\nformat = \"CMPR\"",
            "copy = \"a\"\npictures = [\"b.png\"]",
            "copy = \"a\"\nformat = \"CMPR\"",
            "copy = \"a\"\n[pictures]\nx = \"b.png\"",
            "copy = \"a\"\n[pictures]\n1 = \"b.png\"\n01 = \"c.png\"",
            "copy = \"a\"\n[pictures]\n1 = \"../b.png\"",
            "[pictures]\n1 = \"b.png\"",
            "pictures = []",
            "built = \"\"",
            "built = 1",
            "built = [\"a.dat\"]",
            "built = \"../a.dat\"",
            "built = \"x/../../a.dat\"",
            "built = \"./a.dat\"",
            "built = \"/a.dat\"",
            "built = \"C:/a.dat\"",
            "built = \"C:a.dat\"",
            "built = \"x\\\\a.dat\"",
            "built = \"a.dat\"\nfile = \"b\"",
            "built = \"a.dat\"\npictures = [\"b.png\"]",
            "built = \"a.dat\"\nformat = \"CMPR\"",
            "built = \"a.dat\"\nstream = \"b.adp\"",
            "file = \"a\"\n[GYQE01]\nbuilt = \"../GYQJ01/a.dat\"",
            "stream = \"a.adp\"\nfile = \"b\"",
            "stream = \"a.adp\"\ncompress = false",
            "stream = \"../a.adp\"",
            "sounds = []",
            "sounds = \"a.wav\"",
            "sounds = [\"_.wav\"]",
            "sounds = [\"a.wav\"]\ncompress = true",
            "pictures = [1]",
            "pictures = [\"a.png\"]\nformat = \"PNG\"",
            "file = \"a\"\n[GYQE01]\nfile = \"b\"\nsounds = 1",
            "file = \"a\"\nGYQE01 = 1",
        ] {
            assert!(get(bad, "GYQE01").is_err(), "{bad}");
        }
    }

    #[test]
    fn a_built_file_is_in_the_releases_build_folder() {
        let root = folder(
            "built",
            &[("added/tex/font.toml", "built = \"gen/font.dat\"\n")],
        );
        for base in ["GYQE01", "GYQJ01"] {
            let list = load(&root, base).unwrap().unwrap();
            let path = root.join("build").join(base).join("gen/font.dat");
            assert_eq!(list[0].built(), Some(&*path));
            assert_eq!(list[0].macro_name(), "ADDED_ASSET_TEX_FONT");
            // the header is the same before the file is there and after
            let before = header(&list);
            assert!(before.contains("#define ADDED_ASSET_TEX_FONT 0xADDEDA55, "));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "made").unwrap();
            assert_eq!(header(&load(&root, base).unwrap().unwrap()), before);
        }
        let stored = get("built = \"a.dat\"\ncompress = false", "GYQE01").unwrap();
        assert!(matches!(
            stored,
            Source::Built {
                compress: false,
                ..
            }
        ));
        // what the build makes isn't the description's to move or delete
        rename(&root, "tex/font", "ui/font").unwrap();
        assert_eq!(files_of(&root, "ui/font").unwrap(), ["added/ui/font.toml"]);
        remove(&root, "ui/font").unwrap();
        assert!(root.join("build/GYQE01/gen/font.dat").is_file());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn refuses_two_names_that_are_one_in_c() {
        let t = "file = \"a.dat\"";
        let root = folder(
            "same",
            &[("added/tex/my-logo.toml", t), ("added/tex/my_logo.toml", t)],
        );
        let e = load(&root, "GYQE01").unwrap_err().to_string();
        assert!(e.contains("my-logo") && e.contains("my_logo.toml"), "{e}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_header_changes_only_with_the_list() {
        let a = |name: &str| Added {
            name: name.into(),
            toml: PathBuf::new(),
            source: copy("a"),
        };
        let build = folder("header", &[]);
        let path = write_header(&build, Some(&[])).unwrap().unwrap();
        let empty = fs::read_to_string(&path).unwrap();
        assert!(empty.contains("#endif") && !empty.contains("#define ADDED_ASSET_"));
        write_header(&build, Some(&[a("tex/x")])).unwrap();
        let one = fs::read_to_string(&path).unwrap();
        assert!(one.contains("#define ADDED_ASSET_TEX_X 0xADDEDA55, 0xE75EC0DE, 0x"));
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        let f = fs::File::options().write(true).open(&path).unwrap();
        f.set_modified(old).unwrap();
        drop(f);
        write_header(&build, Some(&[a("tex/x")])).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), old);
        assert_eq!(write_header(&build, None).unwrap(), None);
        assert!(!path.exists());
        fs::remove_dir_all(&build).unwrap();
    }

    #[test]
    fn patches_every_use_and_nothing_else() {
        let records: Records = [("a".to_string(), [1; 16]), ("b".to_string(), [2; 16])].into();
        let a = marker("a");
        let mut bin = vec![0u8; 200];
        bin[4..20].copy_from_slice(&a);
        bin[33..49].copy_from_slice(&a); // in a table of bytes, not aligned
                                         // parts of a marker that are there by chance
        bin[60..67].copy_from_slice(&MAGIC[..7]);
        bin[80..88].copy_from_slice(&a[8..]);
        bin[192..200].copy_from_slice(&MAGIC); // cut off by the end
        let mut want = bin.clone();
        want[4..20].fill(1);
        want[33..49].fill(1);
        let mut counts = BTreeMap::new();
        patch(&mut bin, &records, &mut counts).unwrap();
        assert!(bin == want);
        assert_eq!(counts, [("a".to_string(), 2)].into());
        // a marker nobody owns
        bin[100..116].copy_from_slice(&marker("gone"));
        assert!(patch(&mut bin, &records, &mut counts).is_err());
    }

    #[test]
    fn records_and_uses_are_kept() {
        let out = folder("keep", &[]);
        let mut r = [0; 16];
        r[2..5].copy_from_slice(&[4, 11, 0x40]);
        let records: Records = [("tex/x".to_string(), r)].into();
        save_records(&out, &records).unwrap();
        assert_eq!(read_records(&out).unwrap(), records);
        assert!(uses(&out).is_empty());
        save_uses(&out, &[("tex/x".to_string(), 0)].into()).unwrap();
        assert_eq!(uses(&out)["tex/x"], 0);
        fs::remove_dir_all(&out).unwrap();
    }

    #[test]
    fn a_file_is_added_renamed_and_removed() {
        let root = folder(
            "changes",
            &[(
                "src/a.c",
                "x\nf = { ADDED_ASSET_TEX_LOGO };\ng = ADDED_ASSET_TEX_LOGO_2;",
            )],
        );
        create(&root, "tex/logo", b"data").unwrap();
        create_copy(&root, "park", "stadium/a.dat").unwrap();
        assert!(create(&root, "tex/Logo", b"data").is_err());
        assert!(create(&root, "tex-logo", b"data").is_err());
        assert!(create(&root, "../x", b"data").is_err());
        assert_eq!(used_in(&root, "ADDED_ASSET_TEX_LOGO"), ["src/a.c:2"]);

        rename(&root, "tex/logo", "ui/new").unwrap();
        assert!(!root.join("added/tex").exists());
        let names = |r: &Path| -> Vec<(String, Source)> {
            let list = load(r, "GYQE01").unwrap().unwrap();
            list.into_iter().map(|a| (a.name, a.source)).collect()
        };
        let file = Source::File {
            path: root.join("added/ui/new.dat"),
            compress: true,
        };
        assert_eq!(
            names(&root),
            [
                ("park".into(), copy("stadium/a.dat")),
                ("ui/new".into(), file)
            ]
        );
        assert_eq!(fs::read(root.join("added/ui/new.dat")).unwrap(), b"data");
        assert!(rename(&root, "ui/new", "park").is_err());
        assert!(rename(&root, "ui/new", "ui/new").is_err());

        let gone = ["added/ui/new.toml", "added/ui/new.dat"];
        assert_eq!(files_of(&root, "ui/new").unwrap(), gone);
        remove(&root, "ui/new").unwrap();
        remove(&root, "park").unwrap();
        assert!(names(&root).is_empty() && !root.join("added/ui").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    fn png(w: usize, h: usize, rgba: [u8; 4]) -> Vec<u8> {
        gx::to_png(w, h, &rgba.repeat(w * h)).unwrap()
    }

    #[test]
    fn pictures_become_a_texture_table() {
        let root = folder("pictures", &[]);
        let red = [255, 0, 0, 255];
        fs::write(root.join("a.png"), png(20, 10, red)).unwrap();
        fs::write(root.join("b.png"), png(8, 8, [0, 0, 255, 255])).unwrap();
        let files = vec![root.join("a.png"), root.join("b.png")];
        for format in FORMATS {
            let compress = true;
            let s = Source::Pictures {
                files: files.clone(),
                format,
                compress,
            };
            let data = s.contents(|_| unreachable!()).unwrap();
            assert_eq!(data.len() % 32, 0);
            let texs = formats::parse_texture_table(&data, 0);
            let sizes: Vec<_> = texs.iter().map(|t| (t.width, t.height, t.fmt)).collect();
            assert_eq!(sizes, [(20, 10, format), (8, 8, format)]);
            let gray = [gx::GX_TF_I4, gx::GX_TF_I8, gx::GX_TF_IA4, gx::GX_TF_IA8];
            if !gray.contains(&format) {
                let pixels = texs[0].decode_rgba(&data).unwrap();
                assert_eq!(pixels[..4], red, "{format}");
            }
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_picture_is_added_as_a_png() {
        let root = folder("picture", &[]);
        create_picture(&root, "ui/sign", &png(8, 8, [9; 4]), gx::GX_TF_CMPR).unwrap();
        let text = fs::read_to_string(root.join("added/ui/sign.toml")).unwrap();
        assert_eq!(text, "pictures = [\"sign.png\"]\nformat = \"CMPR\"\n");
        assert_eq!(files_of(&root, "ui/sign").unwrap().len(), 2);
        rename(&root, "ui/sign", "x/board").unwrap();
        assert!(root.join("added/x/board.png").is_file());
        // too large, and nothing stays of it
        let wide = png(1032, 8, [9; 4]);
        assert!(create_picture(&root, "big/one", &wide, FORMATS[0]).is_err());
        assert!(!root.join("added/big").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_copy_takes_pictures_and_gives_them_back() {
        let text = "# the park\ncopy = \"a.dat\" # mine\n";
        let root = folder("copy-pictures", &[("added/f/park.toml", text)]);
        let toml = root.join("added/f/park.toml");
        let red = png(8, 8, [255, 0, 0, 255]);
        set_copy_picture(&root, "f/park", "GYQE01", 3, Some(&red)).unwrap();
        set_copy_picture(&root, "f/park", "GYQE01", 12, Some(&red)).unwrap();
        let written = fs::read_to_string(&toml).unwrap();
        assert!(written.starts_with(text), "{written}");
        let list = load(&root, "GYQJ01").unwrap().unwrap();
        let at = |f: &str| root.join("added").join("f").join(f);
        let pictures = vec![(3, at("park.3.png")), (12, at("park.12.png"))];
        let path = "a.dat".to_string();
        assert_eq!(list[0].source, Source::Copy { path, pictures });
        rename(&root, "f/park", "f/field").unwrap();
        assert!(at("field.3.png").is_file() && at("field.12.png").is_file());

        let restore = |n| set_copy_picture(&root, "f/field", "GYQE01", n, None);
        restore(3).unwrap();
        assert!(!at("field.3.png").exists() && restore(3).is_err());
        restore(12).unwrap();
        assert_eq!(fs::read_to_string(at("field.toml")).unwrap(), text);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_release_with_its_own_lines_changes_alone() {
        let text = "copy = \"a.dat\"\n[pictures]\n1 = \"p.png\"\n\
                    [GYQJ01]\ncopy = \"b.dat\"\n[GYQJ01.pictures]\n1 = \"p.png\"\n";
        let root = folder(
            "own-lines",
            &[("added/a.toml", text), ("added/p.png", "old")],
        );
        let new = png(8, 8, [1; 4]);
        set_copy_picture(&root, "a", "GYQJ01", 1, Some(&new)).unwrap();
        assert_eq!(fs::read(root.join("added/p.png")).unwrap(), b"old");
        assert_eq!(fs::read(root.join("added/a.1.png")).unwrap(), new);
        set_copy_picture(&root, "a", "GYQE01", 1, None).unwrap();
        assert!(!root.join("added/p.png").exists() && root.join("added/a.1.png").is_file());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn streamed_music_has_a_path_and_a_length() {
        let root = folder("stream", &[]);
        let song = dtkadpcm::encode(&[1000; 60_000], &[-1000; 60_000]);
        assert!(create_stream(&root, "music/song", &song[..100]).is_err());
        assert!(create_stream(&root, "music/song", &[1, 2, 3, 4].repeat(8192)).is_err());
        create_stream(&root, "music/song", &song).unwrap();
        let list = load(&root, "GYQE01").unwrap().unwrap();
        assert_eq!(list[0].macro_name(), "ADDED_STREAM_MUSIC_SONG");
        let n = song.len();
        let want = format!(
            "#define ADDED_STREAM_MUSIC_SONG \"added/music/song.adp\", 0x{n:X}, 0, 0x{n:X} "
        );
        assert!(header(&list).contains(&want), "{}", header(&list));
        rename(&root, "music/song", "tune").unwrap();
        assert_eq!(
            files_of(&root, "tune").unwrap(),
            ["added/tune.toml", "added/tune.adp"]
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn sounds_have_numbers_of_their_own() {
        let root = folder("sounds", &[]);
        let wav = |n: usize| {
            let mono = soundgroup::Mono {
                pcm: (0..n).map(|i| (i % 100) as i16 * 50).collect(),
                rate: 16000,
                repeat: None,
            };
            mono.wav().unwrap()
        };
        let base = "GYQE01";
        assert!(create_sounds(&root, "sfx/bad", base, b"RIFF").is_err());
        assert!(load(&root, base).unwrap().is_none_or(|l| l.is_empty()));
        create_sounds(&root, "sfx/boing", base, &wav(500)).unwrap();
        create_sounds(&root, "sfx/zap", base, &wav(400)).unwrap();
        let add = |f, n| edit_sounds(&root, "sfx/boing", base, SoundEdit::Add(f, &wav(n)));
        add("door bell!", 600).unwrap();
        add("door-bell", 700).unwrap();
        let names = || {
            let list = load(&root, base).unwrap().unwrap();
            list.iter().flat_map(|a| a.sounds()).collect::<Vec<_>>()
        };
        let is = |c: &str, n: u16| (format!("ADDED_{c}"), n);
        assert_eq!(
            names(),
            [
                is("GROUP_SFX_BOING", 100),
                is("SOUND_SFX_BOING", 0x1000),
                is("SOUND_SFX_BOING_DOOR_BELL", 0x1001),
                is("SOUND_SFX_BOING_DOOR_BELL_2", 0x1002),
                is("GROUP_SFX_ZAP", 101),
                is("SOUND_SFX_ZAP", 0x1003),
            ]
        );
        // two that would be the same in C leave everything as it was
        let bell = root.join("added/sfx/door_bell.wav");
        fs::remove_file(&bell).unwrap();
        assert!(add("door-bell", 9).is_err());
        assert!(!bell.exists());
        let cut = |n| edit_sounds(&root, "sfx/boing", base, SoundEdit::Remove(n));
        cut(1).unwrap();
        cut(1).unwrap();
        assert!(cut(0).is_err());
        assert!(!root.join("added/sfx/door_bell_2.wav").exists());
        edit_sounds(&root, "sfx/boing", base, SoundEdit::Replace(0, &wav(90))).unwrap();
        let list = load(&root, base).unwrap().unwrap();
        assert!(header(&list).contains("#define ADDED_SOUND_SFX_ZAP 4097\n"));
        let data = list[0].source.contents(|_| unreachable!()).unwrap();
        let g = crate::musyx::parse_group(&data).unwrap().unwrap();
        assert_eq!((g.id, g.sfx.len(), g.samples[0].count), (100, 1, 90));
        rename(&root, "sfx/boing", "hop").unwrap();
        let files = files_of(&root, "hop").unwrap();
        assert_eq!(files, ["added/hop.toml", "added/hop.wav"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn data_two_descriptions_share_stays() {
        let root = folder(
            "shared",
            &[
                (
                    "added/a.toml",
                    "file = \"both.dat\"\n[GYQJ01]\nfile = \"a.jp.dat\"",
                ),
                ("added/b.toml", "file = \"both.dat\""),
                ("added/both.dat", "1"),
                ("added/a.jp.dat", "2"),
            ],
        );
        assert!(rename(&root, "a", "x/a").is_err());
        rename(&root, "a", "c").unwrap();
        assert!(root.join("added/c.jp.dat").is_file());
        assert_eq!(
            files_of(&root, "c").unwrap(),
            ["added/c.toml", "added/c.jp.dat"]
        );
        remove(&root, "c").unwrap();
        assert!(root.join("added/both.dat").is_file());
        assert!(load(&root, "GYQE01").unwrap().unwrap().len() == 1);
        fs::remove_dir_all(&root).unwrap();
    }
}
