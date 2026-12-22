//! Port of zzzzdat/music/audioin.py: loads audio for the encoder, from more
//! than just .wav.
//!
//! Plain PCM .wav is read by `dtkadpcm::read_wav` with nothing else. Anything
//! compressed (mp3, flac, ogg, m4a) is decoded by symphonia, which replaces the
//! Python `miniaudio` module and is always present. Formats symphonia cannot
//! open (wma, and anything else it rejects) fall back to ffmpeg, when ffmpeg is
//! on PATH, beside the program, or named by the FFMPEG environment variable.
//!
//! Both backends are asked for the file's *native* sample rate, and for mono
//! files the duplication to stereo is done here rather than by the backend --
//! ffmpeg attenuates a mono upmix by 3 dB, which would quietly make mono sources
//! softer than they should be. Rate conversion is then dtkadpcm's job, so the
//! result does not depend on which decoder happened to be used.
//!
//! Differences from the Python: the Python installed miniaudio with pip when it
//! was missing, and reported that in its error hints. symphonia is always there,
//! so those parts are gone. For more than two channels, miniaudio did its own
//! downmix; symphonia's samples are mixed to stereo here with the usual
//! ITU-R BS.775 weights, so the two can differ slightly.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use super::dtkadpcm;
use crate::config;

/// Formats the decoders can open. symphonia covers mp3, flac, ogg, m4a/aac,
/// wav, aiff and more; the rest need ffmpeg.
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    ".wav", ".mp3", ".flac", ".ogg", ".oga", ".m4a", ".aac", ".wma", ".opus", ".aiff", ".aif",
    ".wv", ".mp4",
];
pub const WAV_EXTENSIONS: &[&str] = &[".wav"];

const FFMPEG_NAMES: &[&str] = &["ffmpeg", "ffmpeg.exe"];

/// Stereo samples (left, right) and the sample rate, as the Python returns them.
pub type Stereo = (Vec<i32>, Vec<i32>, u32);

/// A file that cannot be loaded. The message is the one the UI shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioError(pub String);

impl std::fmt::Display for AudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AudioError {}

/// A cheap description of a file, for the UI. `bits` is None for compressed
/// sources.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Probe {
    pub rate: u32,
    pub channels: u32,
    pub bits: Option<u32>,
    pub seconds: f64,
}

// --------------------------------------------------------------------------- //
// backend discovery
// --------------------------------------------------------------------------- //

/// The ffmpeg executable: `FFMPEG` if it names a file, else PATH, else the
/// data folder or the package data folder.
pub fn find_ffmpeg() -> Option<PathBuf> {
    if let Some(env) = env::var_os("FFMPEG") {
        let p = PathBuf::from(&env);
        if !env.is_empty() && p.is_file() {
            return Some(p);
        }
    }
    for name in FFMPEG_NAMES {
        if let Some(p) = which(name) {
            return Some(p);
        }
    }
    for base in [config::data_dir(), config::package_data_dir()] {
        for name in FFMPEG_NAMES {
            let p = base.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// `shutil.which` for a file name: the first PATH entry that holds it.
fn which(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

/// The compressed-audio decoders that are usable: symphonia always, then ffmpeg.
pub fn available_backends() -> Vec<&'static str> {
    let mut out = vec!["symphonia"];
    if find_ffmpeg().is_some() {
        out.push("ffmpeg");
    }
    out
}

/// MP4-family files (m4a, mp4). symphonia does not trim their encoder priming
/// samples, so these go to ffmpeg first, which does. The Python did the same:
/// miniaudio never read them, and ffmpeg did.
fn is_mp4(path: &Path) -> bool {
    let ext = ext_lower(path);
    ext == ".m4a" || ext == ".mp4"
}

fn ext_lower(path: &Path) -> String {
    path.extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default()
}

pub fn is_wav(path: &Path) -> bool {
    let ext = ext_lower(path);
    WAV_EXTENSIONS.contains(&ext.as_str())
}

/// True if this file cannot be read without a decoder (anything but .wav).
pub fn needs_backend(path: &Path) -> bool {
    !is_wav(path)
}

/// The file-dialog filters: (label, pattern string), with the all-audio one first.
pub fn file_dialog_types() -> Vec<(&'static str, String)> {
    let exts = SUPPORTED_EXTENSIONS
        .iter()
        .map(|e| format!("*{e}"))
        .collect::<Vec<_>>()
        .join(" ");
    vec![
        ("Audio files", exts),
        ("MP3 audio", "*.mp3".to_string()),
        ("WAV audio", "*.wav".to_string()),
        ("All files", "*.*".to_string()),
    ]
}

// --------------------------------------------------------------------------- //
// helpers
// --------------------------------------------------------------------------- //

/// Interleaved samples -> (left, right), preserving level.
fn to_stereo(vals: &[i32], nch: usize) -> (Vec<i32>, Vec<i32>) {
    if nch <= 1 {
        return (vals.to_vec(), vals.to_vec());
    }
    let left: Vec<i32> = vals.iter().step_by(nch).copied().collect();
    let right: Vec<i32> = vals.iter().skip(1).step_by(nch).copied().collect();
    let n = left.len().min(right.len());
    (left[..n].to_vec(), right[..n].to_vec())
}

/// Parse a RIFF/WAVE blob -> (interleaved 16-bit samples, channels, rate).
///
/// Tolerates the placeholder sizes ffmpeg writes when piping to stdout.
fn parse_wav_stream(raw: &[u8]) -> Result<(Vec<i32>, usize, u32), String> {
    if raw.len() < 12 || &raw[..4] != b"RIFF" || &raw[8..12] != b"WAVE" {
        return Err("decoder did not return WAV data".into());
    }
    let u32_at = |at: usize| -> Option<u32> {
        raw.get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let mut pos = 12usize;
    let mut fmt: Option<(u16, usize, u32, u16)> = None;
    while pos + 8 <= raw.len() {
        let cid = &raw[pos..pos + 4];
        let csz = u32_at(pos + 4).ok_or("truncated chunk header")? as usize;
        let body = pos + 8;
        if cid == b"fmt " {
            let b = raw.get(body..body + 16).ok_or("truncated format chunk")?;
            let tag = u16::from_le_bytes([b[0], b[1]]);
            let nch = u16::from_le_bytes([b[2], b[3]]) as usize;
            let rate = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
            let bits = u16::from_le_bytes([b[14], b[15]]);
            fmt = Some((tag, nch, rate, bits));
        } else if cid == b"data" {
            let mut csz = csz;
            if csz == 0xFFFF_FFFF || body + csz > raw.len() {
                csz = raw.len() - body;
            }
            let Some((_, nch, rate, bits)) = fmt else {
                return Err("WAV data before format information".into());
            };
            if bits != 16 {
                return Err(format!(
                    "expected 16-bit PCM from the decoder, got {bits}-bit"
                ));
            }
            let width = nch.max(1);
            let n = (csz / 2 / width) * width;
            let samples = raw[body..body + n * 2]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| i32::from(i16::from_le_bytes([c[0], c[1]])))
                .collect();
            return Ok((samples, nch, rate));
        }
        pos = body + csz + (csz & 1);
    }
    Err("no audio data in the decoder output".into())
}

// --------------------------------------------------------------------------- //
// backends
// --------------------------------------------------------------------------- //

/// Run ffmpeg and return its stdout. A failure gives the last line of stderr.
fn run_ffmpeg(exe: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("could not run ffmpeg: {e}"))?;
    if !out.status.success() || out.stdout.is_empty() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let text = stderr.trim();
        return Err(text
            .lines()
            .last()
            .map(str::to_string)
            .unwrap_or_else(|| "ffmpeg produced no audio".into()));
    }
    Ok(out.stdout)
}

fn load_ffmpeg(path: &Path, exe: &Path) -> Result<Stereo, String> {
    let p = path.to_string_lossy().into_owned();
    let p = p.as_str();
    let base = [
        "-v",
        "error",
        "-nostdin",
        "-i",
        p,
        "-map",
        "a:0",
        "-c:a",
        "pcm_s16le",
        "-f",
        "wav",
        "-",
    ];
    let (vals, nch, rate) = parse_wav_stream(&run_ffmpeg(exe, &base)?)?;
    let (vals, nch) = if nch > 2 {
        // Let ffmpeg apply a proper multichannel downmix.
        let mixed = [
            "-v",
            "error",
            "-nostdin",
            "-i",
            p,
            "-map",
            "a:0",
            "-ac",
            "2",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "-",
        ];
        let (v, n, _) = parse_wav_stream(&run_ffmpeg(exe, &mixed)?)?;
        (v, n)
    } else {
        (vals, nch)
    };
    let (left, right) = to_stereo(&vals, nch);
    Ok((left, right, rate))
}

/// Channel roles, by bit of symphonia's channel mask (the interleaved order).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Left,
    Right,
    Centre,
    Lfe,
    RearLeft,
    RearRight,
    Other,
}

fn channel_roles(mask: u32, nch: usize) -> Vec<Role> {
    let bits: Vec<u32> = (0..32).filter(|b| mask & (1 << b) != 0).collect();
    if bits.len() != nch {
        // No usable mask: the first two channels are left and right.
        return (0..nch)
            .map(|i| match i {
                0 => Role::Left,
                1 => Role::Right,
                _ => Role::Other,
            })
            .collect();
    }
    bits.iter()
        .map(|b| match 1u32 << b {
            0x1 => Role::Left,
            0x2 => Role::Right,
            0x4 => Role::Centre,
            0x8 => Role::Lfe,
            0x10 | 0x200 => Role::RearLeft,
            0x20 | 0x400 => Role::RearRight,
            _ => Role::Other,
        })
        .collect()
}

/// Mix interleaved multichannel 16-bit samples to stereo.
fn downmix(vals: &[i32], nch: usize, mask: u32) -> (Vec<i32>, Vec<i32>) {
    const K: f64 = std::f64::consts::FRAC_1_SQRT_2;
    let roles = channel_roles(mask, nch);
    let frames = vals.len() / nch;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    for f in 0..frames {
        let frame = &vals[f * nch..(f + 1) * nch];
        let (mut l, mut r) = (0.0f64, 0.0f64);
        for (role, &s) in roles.iter().zip(frame) {
            let s = f64::from(s);
            match role {
                Role::Left => l += s,
                Role::Right => r += s,
                Role::Centre => {
                    l += K * s;
                    r += K * s;
                }
                Role::RearLeft => l += K * s,
                Role::RearRight => r += K * s,
                Role::Lfe | Role::Other => {}
            }
        }
        left.push(l.round().clamp(-32768.0, 32767.0) as i32);
        right.push(r.round().clamp(-32768.0, 32767.0) as i32);
    }
    (left, right)
}

/// Decode a compressed file with symphonia at its native rate, as 16-bit samples.
fn open_symphonia(path: &Path) -> Result<Box<dyn symphonia::core::formats::FormatReader>, String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions {
                // Trim the encoder delay and padding, as miniaudio does.
                enable_gapless: true,
                ..Default::default()
            },
            &MetadataOptions::default(),
        )
        .map_err(|e| e.to_string())?;
    Ok(probed.format)
}

fn load_symphonia(path: &Path) -> Result<Stereo, String> {
    let mut format = open_symphonia(path)?;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or("no audio track")?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| e.to_string())?;

    let mut rate = 0u32;
    let mut nch = 0usize;
    let mut mask = 0u32;
    let mut interleaved: Vec<i32> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e.to_string()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let buf = match decoder.decode(&packet) {
            Ok(buf) => buf,
            Err(SymError::DecodeError(_)) => continue, // a damaged packet: skip it
            Err(e) => return Err(e.to_string()),
        };
        let spec = *buf.spec();
        if nch == 0 {
            rate = spec.rate;
            nch = spec.channels.count();
            mask = spec.channels.bits() as u32;
        }
        // A fresh buffer per packet: copy_interleaved_ref needs capacity for each one.
        let mut sb = SampleBuffer::<i16>::new(buf.capacity() as u64, spec);
        sb.copy_interleaved_ref(buf);
        interleaved.extend(sb.samples().iter().map(|&s| i32::from(s)));
    }
    if nch == 0 {
        return Err("no audio in the file".into());
    }
    Ok(if nch <= 2 {
        let (l, r) = to_stereo(&interleaved, nch);
        (l, r, rate)
    } else {
        let (l, r) = downmix(&interleaved, nch, mask);
        (l, r, rate)
    })
}

// --------------------------------------------------------------------------- //
// public entry points
// --------------------------------------------------------------------------- //

fn basename(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Load any supported audio file -> (left, right, native_sample_rate).
///
/// Samples are 16-bit and stereo, held in i32. The caller is expected to resample.
pub fn load(path: &Path) -> Result<Stereo, AudioError> {
    if !path.is_file() {
        return Err(AudioError(format!("File not found: {}", path.display())));
    }
    // more than two channels need mixing, which the decoder below does
    let surround = dtkadpcm::wav_info(path).is_ok_and(|i| i.channels > 2);
    if is_wav(path) && !surround {
        if let Ok(audio) = dtkadpcm::read_wav(path) {
            return Ok(audio);
        }
        // fall through: a compressed stream in a .wav wrapper
    }

    let exe = find_ffmpeg();
    let mut problems = Vec::new();
    let ffmpeg_first = is_mp4(path);
    if ffmpeg_first {
        if let Some(exe) = &exe {
            match load_ffmpeg(path, exe) {
                Ok(audio) => return Ok(audio),
                Err(e) => problems.push(format!("ffmpeg: {e}")),
            }
        }
    }
    match load_symphonia(path) {
        Ok(audio) => return Ok(audio),
        Err(e) => problems.push(format!("symphonia: {e}")),
    }
    if !ffmpeg_first {
        if let Some(exe) = &exe {
            match load_ffmpeg(path, exe) {
                Ok(audio) => return Ok(audio),
                Err(e) => problems.push(format!("ffmpeg: {e}")),
            }
        }
    }

    let mut hint = String::new();
    if exe.is_none() {
        let ext = ext_lower(path);
        let ext = if ext.is_empty() {
            "this format".to_string()
        } else {
            ext
        };
        hint = format!(
            "\n\nsymphonia reads mp3, flac, ogg, aac, m4a and wav. For {ext}, install \
             ffmpeg and put it on your PATH, or convert to .wav first."
        );
    }
    Err(AudioError(format!(
        "Could not decode {}\n\n{}{hint}",
        basename(path),
        problems.join("\n")
    )))
}

/// The start of the first `Audio:` stream line that has a "N Hz, layout" part:
/// (rate, layout text), as ffmpeg prints it.
fn banner_audio(text: &str) -> Option<(u32, String)> {
    for line in text.split('\n') {
        for (at, _) in line.match_indices("Audio:") {
            let rest = &line[at + "Audio:".len()..];
            for (sep, _) in rest.match_indices(", ") {
                let after = &rest[sep + 2..];
                let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
                if digits.is_empty() {
                    continue;
                }
                let Some(tail) = after[digits.len()..].strip_prefix(" Hz, ") else {
                    continue;
                };
                let layout: String = tail.chars().take_while(|&c| c != ',').collect();
                if layout.is_empty() {
                    continue;
                }
                let rate = digits.parse::<u32>().ok()?;
                return Some((rate, layout));
            }
        }
    }
    None
}

/// Parse `\d+:\d+:\d+\.?\d*` at the start of `s`: (hours, minutes, seconds).
fn duration_at(s: &str) -> Option<(u64, u64, f64)> {
    fn digits(s: &str) -> (&str, &str) {
        let n = s.bytes().take_while(u8::is_ascii_digit).count();
        s.split_at(n)
    }
    let (h, rest) = digits(s);
    let rest = rest.strip_prefix(':')?;
    let (m, rest) = digits(rest);
    let rest = rest.strip_prefix(':')?;
    let (whole, rest) = digits(rest);
    if h.is_empty() || m.is_empty() || whole.is_empty() {
        return None;
    }
    let mut sec = whole.to_string();
    if let Some(frac) = rest.strip_prefix('.') {
        let (f, _) = digits(frac);
        sec.push('.');
        sec.push_str(if f.is_empty() { "0" } else { f });
    }
    Some((h.parse().ok()?, m.parse().ok()?, sec.parse().ok()?))
}

/// The first `Duration: H:M:S` in ffmpeg's output, in seconds.
fn banner_duration(text: &str) -> Option<f64> {
    for (at, _) in text.match_indices("Duration: ") {
        if let Some((h, m, s)) = duration_at(&text[at + "Duration: ".len()..]) {
            return Some((h * 3600 + m * 60) as f64 + s);
        }
    }
    None
}

/// `ffmpeg -i` prints stream details to stderr; use it when ffprobe is absent.
fn probe_ffmpeg_banner(exe: &Path, path: &Path) -> Option<Probe> {
    let out = Command::new(exe)
        .args(["-hide_banner", "-nostdin", "-i"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let (rate, layout) = banner_audio(&text)?;
    let layout = layout.trim();
    let channels = match layout {
        "mono" => 1,
        "stereo" => 2,
        _ => {
            let digits: String = layout.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<u32>().unwrap_or(2)
        }
    };
    Some(Probe {
        rate,
        channels,
        bits: None,
        seconds: banner_duration(&text).unwrap_or(0.0),
    })
}

/// ffprobe, next to the ffmpeg executable. None when it is missing or unhappy.
fn probe_ffprobe(exe: &Path, path: &Path) -> Option<Probe> {
    let dir = exe.parent().unwrap_or(Path::new(""));
    for cand in ["ffprobe.exe", "ffprobe"] {
        let probe_exe = dir.join(cand);
        if !probe_exe.is_file() {
            continue;
        }
        let Ok(out) = Command::new(&probe_exe)
            .args([
                "-v",
                "error",
                "-select_streams",
                "a:0",
                "-show_entries",
                "stream=sample_rate,channels:format=duration",
                "-of",
                "default=noprint_wrappers=1",
            ])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
        else {
            continue;
        };
        let text = String::from_utf8_lossy(&out.stdout);
        let mut d: Vec<(String, String)> = Vec::new();
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                d.push((k.to_string(), v.to_string()));
            }
        }
        let get = |key: &str| {
            d.iter()
                .rev()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        };
        let Some(rate) = get("sample_rate").and_then(|v| v.parse::<u32>().ok()) else {
            continue;
        };
        let channels = get("channels").unwrap_or("2").parse::<u32>();
        let duration = match get("duration") {
            None | Some("") => Ok(0.0),
            Some(v) => v.parse::<f64>(),
        };
        if let (Ok(channels), Ok(seconds)) = (channels, duration) {
            return Some(Probe {
                rate,
                channels,
                bits: None,
                seconds,
            });
        }
    }
    None
}

/// symphonia's view of the file: the rate and channel count from the codec
/// parameters, and the length from a full decode. The container's frame count
/// can include encoder padding, so it is not used for the length.
fn probe_symphonia(path: &Path) -> Option<Probe> {
    let format = open_symphonia(path).ok()?;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)?;
    let rate = track.codec_params.sample_rate?;
    let channels = track.codec_params.channels?.count() as u32;
    let (l, _, _) = load_symphonia(path).ok()?;
    Some(Probe {
        rate,
        channels,
        bits: None,
        seconds: l.len() as f64 / f64::from(rate.max(1)),
    })
}

/// Cheap description of a file for the UI, or None if it cannot be read.
pub fn probe(path: &Path) -> Option<Probe> {
    if is_wav(path) {
        if let Ok(info) = dtkadpcm::wav_info(path) {
            return Some(Probe {
                rate: info.rate,
                channels: u32::from(info.channels),
                bits: Some(u32::from(info.width) * 8),
                seconds: info.nframes as f64 / f64::from(info.rate.max(1)),
            });
        }
    }
    let exe = find_ffmpeg();
    if is_mp4(path) {
        if let Some(exe) = &exe {
            if let Some(p) = probe_ffmpeg(exe, path) {
                return Some(p);
            }
        }
    }
    if let Some(p) = probe_symphonia(path) {
        return Some(p);
    }
    probe_ffmpeg(&exe?, path)
}

fn probe_ffmpeg(exe: &Path, path: &Path) -> Option<Probe> {
    probe_ffprobe(exe, path).or_else(|| probe_ffmpeg_banner(exe, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_and_dialog() {
        assert!(is_wav(Path::new("a/B.WAV")));
        assert!(!is_wav(Path::new("a.mp3")));
        assert!(needs_backend(Path::new("a.mp3")));
        assert!(!needs_backend(Path::new("a.wav")));
        let types = file_dialog_types();
        assert_eq!(types[0].0, "Audio files");
        assert!(types[0].1.starts_with("*.wav *.mp3"));
        assert_eq!(types.last().unwrap().1, "*.*");
    }

    #[test]
    fn ffmpeg_banner_parsing() {
        let text = "  Duration: 00:01:02.50, start: 0.0\n    Stream #0:0: Audio: mp3, 44100 Hz, stereo, fltp, 128 kb/s";
        assert_eq!(banner_audio(text), Some((44100, "stereo".into())));
        assert_eq!(banner_duration(text), Some(62.5));
        let text = "Stream #0:0: Audio: aac, 48000 Hz, 5.1(side), fltp";
        assert_eq!(banner_audio(text), Some((48000, "5.1(side)".into())));
        assert_eq!(banner_audio("nothing here"), None);
    }

    #[test]
    fn wav_stream_parsing_tolerates_placeholder_sizes() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"RIFF\xff\xff\xff\xffWAVE");
        raw.extend_from_slice(b"fmt ");
        raw.extend_from_slice(&16u32.to_le_bytes());
        raw.extend_from_slice(&1u16.to_le_bytes());
        raw.extend_from_slice(&2u16.to_le_bytes());
        raw.extend_from_slice(&22050u32.to_le_bytes());
        raw.extend_from_slice(&[0; 6]);
        raw.extend_from_slice(&16u16.to_le_bytes());
        raw.extend_from_slice(b"data\xff\xff\xff\xff");
        for s in [1i16, -2, 3, -4] {
            raw.extend_from_slice(&s.to_le_bytes());
        }
        let (v, nch, rate) = parse_wav_stream(&raw).unwrap();
        assert_eq!((v, nch, rate), (vec![1, -2, 3, -4], 2, 22050));
        assert!(parse_wav_stream(b"nope").is_err());
    }

    #[test]
    fn stereo_split_and_mono_duplicate() {
        assert_eq!(to_stereo(&[1, 2, 3, 4, 5], 2), (vec![1, 3], vec![2, 4]));
        assert_eq!(to_stereo(&[7, 8], 1), (vec![7, 8], vec![7, 8]));
    }

    #[test]
    fn downmix_uses_centre_and_rears() {
        // FL FR FC LFE BL BR, one frame, mask 0x3F
        let frame = [100, 200, 1000, 500, 1000, 0];
        let (l, r) = downmix(&frame, 6, 0x3F);
        let k = std::f64::consts::FRAC_1_SQRT_2;
        assert_eq!(l, vec![(100.0 + k * 1000.0 + k * 1000.0).round() as i32]);
        assert_eq!(r, vec![(200.0 + k * 1000.0).round() as i32]);
    }

    #[test]
    fn a_surround_wav_keeps_its_centre() {
        let (n, rate) = (4800u32, 48000u32);
        let mut raw = b"RIFF".to_vec();
        raw.extend((60 + n * 12).to_le_bytes());
        raw.extend(b"WAVEfmt ");
        raw.extend(40u32.to_le_bytes());
        raw.extend([0xFE, 0xFF, 6, 0]);
        raw.extend(rate.to_le_bytes());
        raw.extend((rate * 12).to_le_bytes());
        raw.extend([12, 0, 16, 0, 22, 0, 16, 0, 0x3F, 0, 0, 0]);
        raw.extend([
            1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71,
        ]);
        raw.extend(b"data");
        raw.extend((n * 12).to_le_bytes());
        for _ in 0..n {
            for s in [0i16, 0, 10000, 0, 0, 0] {
                raw.extend(s.to_le_bytes());
            }
        }
        let p = std::env::temp_dir().join(format!("mssb-surround-{}.wav", std::process::id()));
        fs::write(&p, raw).unwrap();
        let got = load(&p);
        let _ = fs::remove_file(&p);
        let (l, r, _) = got.unwrap();
        assert_eq!((l[100], r[100]), (7071, 7071));
    }

    #[test]
    fn missing_file_is_an_audio_error() {
        let err = load(Path::new("/definitely/not/here.mp3")).unwrap_err();
        assert!(err.0.starts_with("File not found: "));
    }
}
