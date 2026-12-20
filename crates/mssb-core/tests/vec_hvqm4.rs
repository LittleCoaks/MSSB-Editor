//! HVQM4 vectors: every movie in the folder named by `MSSB_VECTORS` is decoded and
//! compared with the reference dump of the vendored decoder (the helper's own decode,
//! before its JPEG step).
//!
//! Layout of each movie folder `<dir>/<id>/`:
//!   movie.h4m          the movie
//!   yuv.bin            decoded planes (Y, U, V, 4:2:0) per frame, slot = display index
//!   rgb.bin            the RGB the helper encodes, per frame, slot = display index
//!   helper/audio.wav   the helper's audio.wav
//!   patched/<name>/    yuv.bin and rgb.bin from the helper with its sat_mean8 bug fixed,
//!                      used instead of the movie's own when present
//!
//! The test skips when `MSSB_VECTORS` is unset.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use mssb_core::hvqm4::{yuv_to_rgb, Hvqm4, YuvFrame};

/// Byte stats of one comparison: frames that matched exactly, and the largest difference.
#[derive(Default)]
struct Stats {
    frames: usize,
    matched: usize,
    max_diff: u8,
    first_bad: Option<u32>,
}

fn read_slot(file: &mut File, slot: u64, size: usize) -> Vec<u8> {
    let mut buf = vec![0u8; size];
    file.seek(SeekFrom::Start(slot * size as u64))
        .expect("seek reference");
    file.read_exact(&mut buf).expect("read reference");
    buf
}

fn max_byte_diff(a: &[u8], b: &[u8]) -> u8 {
    a.iter()
        .zip(b.iter())
        .map(|(&x, &y)| x.abs_diff(y))
        .max()
        .unwrap_or(0)
}

/// Reads the PCM samples of a 16-bit WAV written by the helper (44-byte header).
fn wav_samples(path: &Path) -> Vec<i16> {
    let raw = fs::read(path).expect("read audio.wav");
    let pcm = &raw[44..];
    (0..pcm.len() / 2)
        .map(|i| i16::from_le_bytes([pcm[2 * i], pcm[2 * i + 1]]))
        .collect()
}

/// Decodes one movie and compares it with its reference folder.
/// Where a movie's expected frames are: `patched/<name>/` when that exists,
/// else the movie's own folder. The old helper had a bug (its sat_mean8 summed
/// into a byte and wrapped) that the game does not have; `patched/` holds the
/// output of the helper with that fixed, which is what the port must match.
fn expected_dir(dir: &Path) -> PathBuf {
    let patched = dir
        .parent()
        .map(|r| r.join("patched").join(dir.file_name().unwrap_or_default()));
    match patched {
        Some(p) if p.join("yuv.bin").is_file() => p,
        _ => dir.to_path_buf(),
    }
}

fn check_movie(dir: &Path) -> (Stats, Stats, usize, usize) {
    let data = fs::read(dir.join("movie.h4m")).expect("read movie.h4m");
    let movie = Hvqm4::open(&data).expect("open movie");
    let header = movie.header().clone();
    let (w, h) = (header.width as usize, header.height as usize);
    let (cw, ch) = (w >> 1, h >> 1);
    let yuv_size = w * h + 2 * cw * ch;
    let rgb_size = w * h * 3;
    let want = expected_dir(dir);
    let mut yuv_ref = File::open(want.join("yuv.bin")).expect("open yuv.bin");
    let mut rgb_ref = File::open(want.join("rgb.bin")).expect("open rgb.bin");

    let mut yuv_stats = Stats::default();
    let mut rgb_stats = Stats::default();
    let mut rgb_buf = Vec::new();
    let mut seen = vec![false; header.video_frames as usize];
    let mut out_of_range = 0usize;
    movie
        .decode_yuv(|index, frame: &YuvFrame| {
            let mut ours = Vec::with_capacity(yuv_size);
            ours.extend_from_slice(frame.y);
            ours.extend_from_slice(frame.u);
            ours.extend_from_slice(frame.v);
            let want = read_slot(&mut yuv_ref, index as u64, yuv_size);
            yuv_stats.frames += 1;
            let d = max_byte_diff(&ours, &want);
            yuv_stats.max_diff = yuv_stats.max_diff.max(d);
            if d == 0 {
                yuv_stats.matched += 1;
            } else if yuv_stats.first_bad.is_none() {
                yuv_stats.first_bad = Some(index);
            }
            match seen.get_mut(index as usize) {
                Some(s) => *s = true,
                None => out_of_range += 1,
            }

            yuv_to_rgb(frame, &mut rgb_buf);
            let want_rgb = read_slot(&mut rgb_ref, index as u64, rgb_size);
            rgb_stats.frames += 1;
            let d = max_byte_diff(&rgb_buf, &want_rgb);
            rgb_stats.max_diff = rgb_stats.max_diff.max(d);
            if d == 0 {
                rgb_stats.matched += 1;
            } else if rgb_stats.first_bad.is_none() {
                rgb_stats.first_bad = Some(index);
            }
        })
        .expect("decode video");
    let missing = seen.iter().filter(|s| !**s).count();
    (yuv_stats, rgb_stats, missing, out_of_range)
}

/// Decodes the audio of one movie and compares it with the helper's WAV.
fn check_audio(dir: &Path) -> (usize, usize, Option<usize>) {
    let data = fs::read(dir.join("movie.h4m")).expect("read movie.h4m");
    let movie = Hvqm4::open(&data).expect("open movie");
    let audio = movie.decode_audio().expect("decode audio");
    let want = wav_samples(&dir.join("helper").join("audio.wav"));
    let n = audio.samples.len().min(want.len());
    let mismatch = (0..n).find(|&i| audio.samples[i] != want[i]);
    let same = audio.samples.len() == want.len() && mismatch.is_none();
    (
        audio.samples.len(),
        want.len(),
        if same {
            None
        } else {
            Some(mismatch.unwrap_or(n))
        },
    )
}

fn movie_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(root)
        .expect("read MSSB_VECTORS")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("movie.h4m").is_file())
        .collect();
    dirs.sort();
    dirs
}

#[test]
fn hvqm4_movies_match_helper() {
    let Some(root) = std::env::var_os("MSSB_VECTORS") else {
        return;
    };
    let root = PathBuf::from(root);
    let dirs = movie_dirs(&root);
    assert!(!dirs.is_empty(), "no HVQM4 movies under {}", root.display());
    let mut failures = Vec::new();
    for dir in &dirs {
        let name = dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let (yuv, rgb, missing, out_of_range) = check_movie(dir);
        let (ours_samples, want_samples, audio_bad) = check_audio(dir);
        println!(
            "movie {name}: yuv {}/{} frames match (max byte diff {}, first bad {:?}); \
             rgb {}/{} match (max diff {}); frames not emitted {missing}, out of range {out_of_range}; \
             audio {} samples (helper {}), {}",
            yuv.matched,
            yuv.frames,
            yuv.max_diff,
            yuv.first_bad,
            rgb.matched,
            rgb.frames,
            rgb.max_diff,
            ours_samples,
            want_samples,
            match audio_bad {
                None => "identical".to_string(),
                Some(i) => format!("first difference at sample {i}"),
            },
        );
        if yuv.matched != yuv.frames
            || rgb.matched != rgb.frames
            || missing != 0
            || audio_bad.is_some()
        {
            failures.push(name);
        }
    }
    assert!(failures.is_empty(), "movies with differences: {failures:?}");
}
