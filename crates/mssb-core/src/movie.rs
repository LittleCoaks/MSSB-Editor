//! Port of zzzzdat/hvqm.py (frames, cache, audio track).
//!
//! The Python decodes a movie by running the `hvqm4dec` C helper as a subprocess.
//! That helper is gone: `decode_into` runs `crate::hvqm4` in-process and writes the
//! same cache folder the helper wrote:
//!
//!   frames.mjpg   every frame as a baseline JPEG, back to back (stream order)
//!   frames.idx    u32 little-endian (offset, size) per frame, in display order
//!   audio.wav     the decoded audio: 44-byte PCM16 WAV header, then the samples
//!   info.json     width, height, frames, usec_per_frame, fps (%.4f), sample_rate, channels
//!
//! Frames are JPEG-encoded at the quality tiny_jpeg used for them (quality 3, which
//! is an all-ones quantisation table) with 4:4:4 sampling, so jpeg-encoder at quality
//! 100 gives the same tables. The exact bytes differ from tiny_jpeg's, the layout
//! does not.
//!
//! `Movie::make_mp4` turns a decoded movie into one file. With ffmpeg found (beside
//! the app, or on PATH) that is H.264 and AAC, which plays anywhere; without it the
//! frames are muxed as they are by `mp4` - lossless and quick, but Motion JPEG, so it
//! is as large as the frames and a browser will not play it.
//!
//! The helper's C source (vendored under native/hvqm4) remains the reference for the
//! file layout above.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;

use crate::cancel;
use crate::config;
use crate::hvqm4::{yuv_to_rgb, Audio, Hvqm4, YuvFrame};
use crate::mp4;

/// Progress callback: (done, total).
pub type Progress<'a> = Option<&'a mut dyn FnMut(usize, usize)>;

/// tiny_jpeg quality 3 is an all-ones quantisation table; jpeg-encoder quality 100 gives the same.
const JPEG_QUALITY: u8 = 100;

/// Cache layout version, as in movie_dir.
const MOVIE_CACHE_VERSION: &str = "v3";

fn ffmpeg_name() -> &'static str {
    if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

/// Where package managers put programs on a Mac. An app opened from the Finder or the Dock
/// doesn't get them on its PATH.
const MAC_BIN: [&str; 3] = ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"];

/// ffmpeg, if it is bundled beside the app or anywhere on PATH.
pub fn ffmpeg_path() -> Option<PathBuf> {
    let exe = ffmpeg_name();
    let bundled = [
        config::package_data_dir()
            .join("native")
            .join("bin")
            .join(exe),
        config::exe_dir().join(exe),
    ];
    if let Some(p) = bundled.into_iter().find(|p| p.is_file()) {
        return Some(p);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mac = MAC_BIN.iter().map(PathBuf::from);
    std::env::split_paths(&path)
        .chain(mac.filter(|_| cfg!(target_os = "macos")))
        .map(|d| d.join(exe))
        .find(|p| p.is_file())
}

/// Reads up to `n` bytes, fewer only at end of file (Python's `f.read(n)`).
fn read_up_to<R: Read>(r: &mut R, n: u64) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    r.by_ref().take(n).read_to_end(&mut buf)?;
    Ok(buf)
}

/// A decoded movie in the cache.
#[derive(Debug, Clone)]
pub struct Movie {
    pub folder: PathBuf,
    /// info.json as written by the decoder.
    pub info: Value,
    /// (offset, size) per frame in display order, from frames.idx.
    pub index: Vec<(u32, u32)>,
}

impl Movie {
    /// Opens a decoded movie folder. Fails when info.json or frames.idx is missing or
    /// not valid, like Movie.__init__ raising.
    pub fn open(folder: &Path) -> Result<Movie> {
        let info_text = fs::read_to_string(folder.join("info.json"))?;
        let info: Value = serde_json::from_str(&info_text).context("info.json")?;
        let raw = fs::read(folder.join("frames.idx"))?;
        let index = raw
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| {
                (
                    u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
                    u32::from_le_bytes([c[4], c[5], c[6], c[7]]),
                )
            })
            .collect();
        Ok(Movie {
            folder: folder.to_path_buf(),
            info,
            index,
        })
    }

    /// True when there are frames and the audio file is there.
    pub fn ready(&self) -> bool {
        !self.index.is_empty() && self.audio_path().exists()
    }

    /// One info.json field as an integer. Python's int(): floats truncate and
    /// numeric strings parse.
    fn info_int(&self, key: &str) -> Result<i64> {
        match self.info.get(key) {
            None => bail!("info.json has no {key}"),
            Some(v) => {
                if let Some(n) = v.as_i64() {
                    Ok(n)
                } else if let Some(f) = v.as_f64() {
                    Ok(f.trunc() as i64)
                } else if let Some(s) = v.as_str() {
                    s.trim()
                        .parse::<i64>()
                        .with_context(|| format!("info.json {key} is not an integer"))
                } else {
                    bail!("info.json {key} is not a number")
                }
            }
        }
    }

    /// The JPEG bytes of frame `n` (display order). Errors when `n` is out of range.
    pub fn frame(&self, n: usize) -> Result<Vec<u8>> {
        let &(off, size) = self
            .index
            .get(n)
            .ok_or_else(|| anyhow!("frame {n} is out of range"))?;
        let mut f = File::open(self.frames_path())?;
        f.seek(SeekFrom::Start(u64::from(off)))?;
        Ok(read_up_to(&mut f, u64::from(size))?)
    }

    pub fn audio_path(&self) -> PathBuf {
        self.folder.join("audio.wav")
    }

    pub fn mp4_path(&self) -> PathBuf {
        self.folder.join("movie.mp4")
    }

    fn frames_path(&self) -> PathBuf {
        self.folder.join("frames.mjpg")
    }

    pub fn has_mp4(&self) -> bool {
        fs::metadata(self.mp4_path())
            .map(|m| m.len() > 0)
            .unwrap_or(false)
    }

    /// The movie as one file, cached beside the frames. H.264/AAC when ffmpeg is
    /// available, otherwise the frames muxed as Motion JPEG.
    pub fn make_mp4(&self, progress: Progress) -> Result<PathBuf> {
        let exe = ffmpeg_path();
        self.make_mp4_with(exe.as_deref(), progress)
    }

    /// `make_mp4` with the ffmpeg given: `None` uses the built-in muxer. Writes to a
    /// `.part` file and renames it into place once finished.
    pub fn make_mp4_with(&self, exe: Option<&Path>, progress: Progress) -> Result<PathBuf> {
        let dest = self.mp4_path();
        // one as large as the frames was made without ffmpeg, so ffmpeg makes it again
        let size = fs::metadata(&dest).map_or(0, |m| m.len());
        if size > 0 && (exe.is_none() || size < self.frames_size()) {
            return Ok(dest);
        }
        // Python: dest.with_suffix(".part")
        let tmp = self.folder.join("movie.part");
        let _ = fs::remove_file(&tmp);
        let made = self.write_mp4(exe, &tmp, progress);
        if made.is_err() {
            // it can be over 1 GB
            let _ = fs::remove_file(&tmp);
        }
        made?;
        fs::rename(&tmp, &dest)?;
        Ok(dest)
    }

    fn write_mp4(&self, exe: Option<&Path>, tmp: &Path, progress: Progress) -> Result<()> {
        match exe {
            Some(exe) => self.run_ffmpeg(exe, tmp, progress)?,
            None => {
                let index: Vec<(u64, u64)> = self
                    .index
                    .iter()
                    .map(|&(o, s)| (u64::from(o), u64::from(s)))
                    .collect();
                let usec = self.info_int("usec_per_frame")?;
                let width = self.info_int("width")?;
                let height = self.info_int("height")?;
                mp4::write(
                    tmp,
                    &self.frames_path(),
                    &index,
                    u64::try_from(usec).context("usec_per_frame is negative")?,
                    u32::try_from(width).context("width")?,
                    u32::try_from(height).context("height")?,
                    &self.audio_path(),
                    progress,
                )?;
            }
        }
        Ok(())
    }

    /// `make_mp4`, with the finished file moved out of the cache. `dest` is asked for once
    /// the file is ready. It must not exist yet.
    ///
    /// The app saves the file itself, because one from the built-in muxer can be over 1 GB
    /// and a download through the page has to be in memory whole, several times over.
    pub fn save_mp4(
        &self,
        dest: impl FnOnce() -> Result<PathBuf>,
        progress: Progress,
    ) -> Result<PathBuf> {
        let made = self.make_mp4(progress)?;
        let dest = dest()?;
        move_file(&made, &dest).with_context(|| format!("saving {}", dest.display()))?;
        Ok(dest)
    }

    /// The size of the frames, which is about the size of an MP4 made without ffmpeg.
    pub fn frames_size(&self) -> u64 {
        fs::metadata(self.frames_path()).map_or(0, |m| m.len())
    }

    /// The ffmpeg command line: H.264 and AAC, with the frame rate as the exact
    /// ratio the movie was decoded at (not a rounded 30.0).
    pub fn ffmpeg_cmd(&self, exe: &Path, dest: &Path) -> Result<Vec<String>> {
        let usec = self.info_int("usec_per_frame")?;
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let a = |x: &str| x.to_string();
        Ok(vec![
            s(exe),
            a("-y"),
            a("-nostdin"),
            a("-f"),
            a("mjpeg"),
            a("-framerate"),
            format!("1000000/{usec}"),
            a("-i"),
            s(&self.frames_path()),
            a("-i"),
            s(&self.audio_path()),
            a("-c:v"),
            a("libx264"),
            a("-preset"),
            a("veryfast"),
            a("-crf"),
            a("20"),
            a("-pix_fmt"),
            a("yuv420p"),
            // AAC has a fixed list of rates and the game's 32028 Hz is not on it
            a("-c:a"),
            a("aac"),
            a("-b:a"),
            a("192k"),
            a("-ar"),
            a("48000"),
            a("-shortest"),
            a("-movflags"),
            a("+faststart"),
            a("-progress"),
            a("pipe:1"),
            a("-nostats"),
            a("-loglevel"),
            a("error"),
            // the output is written to movie.part first, an extension ffmpeg
            // cannot pick a format from (the Python had this bug too)
            a("-f"),
            a("mp4"),
            s(dest),
        ])
    }

    fn run_ffmpeg(&self, exe: &Path, dest: &Path, mut progress: Progress) -> Result<()> {
        let total = self.index.len();
        let cmd = self.ffmpeg_cmd(exe, dest)?;
        let mut command = Command::new(&cmd[0]);
        command
            .args(&cmd[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW
            command.creation_flags(0x0800_0000);
        }
        cancel::check()?;
        cancel::own_group(&mut command);
        let mut child = command
            .spawn()
            .with_context(|| format!("starting {}", cmd[0]))?;
        let running = cancel::running(child.id());

        // Python merges stderr into stdout; both streams feed one channel here.
        let (tx, rx) = mpsc::channel::<String>();
        let mut readers = Vec::new();
        if let Some(out) = child.stdout.take() {
            readers.push(spawn_lines(out, tx.clone()));
        }
        if let Some(err) = child.stderr.take() {
            readers.push(spawn_lines(err, tx.clone()));
        }
        drop(tx);

        let mut tail: Vec<String> = Vec::new();
        for raw in rx {
            let line = raw.trim();
            if line.starts_with("frame=") && progress.is_some() && total > 0 {
                if let Ok(n) = line[6..].trim().parse::<i64>() {
                    let done = usize::try_from(n).unwrap_or(0).min(total);
                    if let Some(p) = progress.as_mut() {
                        p(done, total);
                    }
                }
            } else if !line.is_empty() && !SKIP_PREFIXES.iter().any(|p| line.starts_with(p)) {
                tail.push(line.to_string());
            }
        }
        for h in readers {
            let _ = h.join();
        }
        drop(running);
        let status = child.wait()?;
        if !status.success() {
            let _ = fs::remove_file(dest);
            cancel::check()?;
            let detail = if tail.is_empty() {
                "no output".to_string()
            } else {
                tail[tail.len().saturating_sub(3)..].join(" / ")
            };
            bail!("ffmpeg failed: {detail}");
        }
        Ok(())
    }

    /// Numbered JPEGs and the WAV, for ffmpeg or an editor.
    pub fn export(&self, dest: &Path) -> Result<Vec<PathBuf>> {
        fs::create_dir_all(dest)?;
        let mut out = Vec::new();
        let mut f = File::open(self.frames_path())?;
        for (n, &(off, size)) in self.index.iter().enumerate() {
            f.seek(SeekFrom::Start(u64::from(off)))?;
            let bytes = read_up_to(&mut f, u64::from(size))?;
            let p = dest.join(format!("frame_{n:05}.jpg"));
            fs::write(&p, bytes)?;
            out.push(p);
        }
        let wav = dest.join("audio.wav");
        fs::copy(self.audio_path(), &wav)?;
        out.push(wav);
        Ok(out)
    }
}

/// Moves a file, to another disk too.
fn move_file(from: &Path, dest: &Path) -> Result<()> {
    if fs::rename(from, dest).is_err() {
        copy_over(from, dest)?;
        let _ = fs::remove_file(from);
    }
    Ok(())
}

/// Copies a file to another disk. `dest` appears once it is complete.
fn copy_over(from: &Path, dest: &Path) -> Result<()> {
    let mut part = dest.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let done = fs::copy(from, &part).and_then(|_| fs::rename(&part, dest));
    if done.is_err() {
        let _ = fs::remove_file(&part);
    }
    Ok(done?)
}

/// ffmpeg output that is progress or noise, not an error to show.
const SKIP_PREFIXES: [&str; 9] = [
    "out_time",
    "total_size",
    "bitrate",
    "speed",
    "fps=",
    "stream_",
    "dup_frames",
    "drop_frames",
    "progress=",
];

/// Reads a stream line by line (lossy UTF-8, newline included) and sends each line.
fn spawn_lines<R: Read + Send + 'static>(
    stream: R,
    tx: mpsc::Sender<String>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut r = BufReader::new(stream);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match r.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if tx.send(String::from_utf8_lossy(&buf).into_owned()).is_err() {
                        break;
                    }
                }
            }
        }
    })
}

/// The cache folder of one movie: `<cache>/<game key>/v3/movies/<id>`.
pub fn movie_dir(game_key: &str, entry_id: u32) -> PathBuf {
    config::cache_dir()
        .join(game_key)
        .join(MOVIE_CACHE_VERSION)
        .join("movies")
        .join(entry_id.to_string())
}

/// The cached movie for an entry, or None when it is missing or incomplete.
pub fn load(game_key: &str, entry_id: u32) -> Option<Movie> {
    let d = movie_dir(game_key, entry_id);
    if d.join("info.json").exists() && d.join("frames.idx").exists() {
        match Movie::open(&d) {
            Ok(m) if m.ready() => Some(m),
            _ => None,
        }
    } else {
        None
    }
}

/// Decodes the movie bytes into the entry's cache folder and returns it.
pub fn decode(game_key: &str, entry_id: u32, h4m: &[u8], progress: Progress) -> Result<Movie> {
    decode_into(&movie_dir(game_key, entry_id), h4m, progress)
}

/// One decoded picture on its way to a JPEG worker. The planes are copied out because the
/// decoder reuses its picture buffer for the next frame.
struct PlaneJob {
    /// Position in decode order (the order the frames are stored in).
    seq: usize,
    /// Display index of the picture.
    index: u32,
    width: usize,
    height: usize,
    chroma_width: usize,
    chroma_height: usize,
    y_len: usize,
    u_len: usize,
    /// Y, then U, then V.
    planes: Vec<u8>,
}

/// The JPEG of one picture, from a worker.
struct Encoded {
    seq: usize,
    index: u32,
    jpeg: Result<Vec<u8>>,
}

/// Converts and encodes pictures until the jobs run out or the writer stops.
fn encode_worker(jobs: &Mutex<mpsc::Receiver<PlaneJob>>, done: &mpsc::Sender<Encoded>) {
    let mut rgb = Vec::new();
    loop {
        let job = match jobs.lock() {
            Ok(rx) => rx.recv(),
            Err(_) => return,
        };
        let Ok(job) = job else { return };
        let (yl, ul) = (job.y_len, job.u_len);
        let frame = YuvFrame {
            width: job.width,
            height: job.height,
            chroma_width: job.chroma_width,
            chroma_height: job.chroma_height,
            y: &job.planes[..yl],
            u: &job.planes[yl..yl + ul],
            v: &job.planes[yl + ul..],
        };
        yuv_to_rgb(&frame, &mut rgb);
        let mut jpeg = Vec::new();
        let jpeg = encode_jpeg(&mut jpeg, &rgb, job.width as u16, job.height as u16).map(|()| jpeg);
        let out = Encoded {
            seq: job.seq,
            index: job.index,
            jpeg,
        };
        if done.send(out).is_err() {
            return;
        }
    }
}

/// Decodes the movie bytes into `d` (replacing whatever is there). Writes the files the
/// helper wrote; see the module comment.
///
/// The picture decode is one thread, because each picture depends on the ones before it.
/// Each picture's RGB conversion and JPEG encode run on a worker thread, and this thread
/// writes the JPEGs in decode order.
pub fn decode_into(d: &Path, h4m: &[u8], progress: Progress) -> Result<Movie> {
    let made = decode_files(d, h4m, progress);
    if made.is_err() {
        // half a movie is of no use, and can be over 1 GB
        let _ = fs::remove_dir_all(d);
    }
    made
}

fn decode_files(d: &Path, h4m: &[u8], mut progress: Progress) -> Result<Movie> {
    if d.exists() {
        fs::remove_dir_all(d)?;
    }
    fs::create_dir_all(d)?;
    let movie = Hvqm4::open(h4m).context("hvqm4 decode")?;
    let header = movie.header().clone();
    let count = header.video_frames as usize;

    let mut frames = BufWriter::new(File::create(d.join("frames.mjpg"))?);
    let mut idx = vec![(0u32, 0u32); count];
    let mut pos: u64 = 0;
    let mut written: usize = 0;

    let workers = thread::available_parallelism().map_or(1, |n| n.get());
    let (job_tx, job_rx) = mpsc::sync_channel::<PlaneJob>(2 * workers);
    let job_rx = Arc::new(Mutex::new(job_rx));
    let (done_tx, done_rx) = mpsc::channel::<Encoded>();

    let (audio, written_ok) = thread::scope(|s| {
        for _ in 0..workers {
            let jobs = Arc::clone(&job_rx);
            let done = done_tx.clone();
            s.spawn(move || encode_worker(&jobs, &done));
        }
        drop(done_tx);
        drop(job_rx);

        let decoder = s.spawn(move || {
            let mut seq = 0usize;
            let mut open = true;
            movie.decode_yuv(|index, frame: &YuvFrame| {
                if !open {
                    return;
                }
                let (yl, ul) = (frame.y.len(), frame.u.len());
                let mut planes = Vec::with_capacity(yl + ul + frame.v.len());
                planes.extend_from_slice(frame.y);
                planes.extend_from_slice(frame.u);
                planes.extend_from_slice(frame.v);
                let job = PlaneJob {
                    seq,
                    index,
                    width: frame.width,
                    height: frame.height,
                    chroma_width: frame.chroma_width,
                    chroma_height: frame.chroma_height,
                    y_len: yl,
                    u_len: ul,
                    planes,
                };
                seq += 1;
                // Fails only when every worker has stopped, after a write error.
                open = job_tx.send(job).is_ok();
            })?;
            movie.decode_audio()
        });

        // Write in decode order: a worker may finish a later picture first.
        let mut write_one = |index: u32, jpeg: &[u8]| -> Result<()> {
            if (index as usize) < count {
                idx[index as usize] = (pos as u32, jpeg.len() as u32);
            }
            frames.write_all(jpeg)?;
            pos += jpeg.len() as u64;
            written += 1;
            if written.is_multiple_of(16) || written == count {
                if let Some(p) = progress.as_mut() {
                    p(written, count);
                }
            }
            Ok(())
        };
        let mut next = 0usize;
        let mut waiting: BTreeMap<usize, Encoded> = BTreeMap::new();
        let mut write_result: Result<()> = Ok(());
        'recv: for done in done_rx {
            waiting.insert(done.seq, done);
            while let Some(item) = waiting.remove(&next) {
                next += 1;
                let step = cancel::check()
                    .and(item.jpeg)
                    .and_then(|jpeg| write_one(item.index, &jpeg));
                if let Err(e) = step {
                    write_result = Err(e);
                    break 'recv;
                }
            }
        }
        // Dropping done_rx (and the job receiver, held only by the workers) lets the
        // threads stop after an error.
        drop(waiting);
        let decoded = match decoder.join() {
            Ok(r) => r,
            Err(_) => Err(anyhow!("hvqm4 decoder thread panicked")),
        };
        (decoded, write_result)
    });
    let audio = audio.context("hvqm4 decode")?;
    written_ok?;
    frames.flush()?;

    let mut idx_bytes = Vec::with_capacity(count * 8);
    for (off, size) in &idx {
        idx_bytes.extend_from_slice(&off.to_le_bytes());
        idx_bytes.extend_from_slice(&size.to_le_bytes());
    }
    fs::write(d.join("frames.idx"), idx_bytes)?;

    write_wav(&d.join("audio.wav"), &audio)?;

    let fps = if header.usec_per_frame != 0 {
        1e6 / f64::from(header.usec_per_frame)
    } else {
        0.0
    };
    let info = format!(
        "{{\"width\": {}, \"height\": {}, \"frames\": {}, \"usec_per_frame\": {}, \"fps\": {:.4}, \"sample_rate\": {}, \"channels\": {}}}\n",
        header.width,
        header.height,
        header.video_frames,
        header.usec_per_frame,
        fps,
        header.audio_sample_rate,
        header.audio_channels
    );
    fs::write(d.join("info.json"), info)?;

    Movie::open(d)
}

/// One JPEG of an RGB frame, as the helper's tiny_jpeg wrote it (see JPEG_QUALITY).
fn encode_jpeg(out: &mut Vec<u8>, rgb: &[u8], w: u16, h: u16) -> Result<()> {
    let mut enc = jpeg_encoder::Encoder::new(out, JPEG_QUALITY);
    enc.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_4_4);
    enc.encode(rgb, w, h, jpeg_encoder::ColorType::Rgb)?;
    Ok(())
}

/// Writes the decoded audio as a 16-bit PCM WAV, with the header the helper's
/// make_wav_header writes. Data is clipped to the channel count, so a channel count
/// of 0 gives an empty data chunk, as the helper did.
fn write_wav(path: &Path, audio: &Audio) -> Result<()> {
    let channels = audio.channels as u32;
    let frames = if channels == 0 {
        0
    } else {
        audio.samples.len() / channels as usize
    };
    let bytecount = (frames as u32).wrapping_mul(channels).wrapping_mul(2);
    let rate = audio.sample_rate;
    let mut out = BufWriter::new(File::create(path)?);
    out.write_all(b"RIFF")?;
    out.write_all(&bytecount.wrapping_add(0x2c - 8).to_le_bytes())?;
    out.write_all(b"WAVE")?;
    out.write_all(b"fmt ")?;
    out.write_all(&0x10u32.to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?; // PCM
    out.write_all(&(channels as u16).to_le_bytes())?;
    out.write_all(&rate.to_le_bytes())?;
    out.write_all(&rate.wrapping_mul(channels).wrapping_mul(2).to_le_bytes())?;
    out.write_all(&((channels * 2) as u16).to_le_bytes())?; // block align
    out.write_all(&16u16.to_le_bytes())?; // bits per sample
    out.write_all(b"data")?;
    out.write_all(&bytecount.to_le_bytes())?;
    let n_samples = frames * channels as usize;
    for s in audio.samples.iter().take(n_samples) {
        out.write_all(&s.to_le_bytes())?;
    }
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const USEC: u32 = 33333;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mssb-movie-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// A decoded-movie folder in the shape the decoder leaves behind.
    fn movie_folder(dir: &Path, frames: usize, rate: u32, channels: u8, seconds: f64) -> Movie {
        let d = dir.join("movie");
        fs::create_dir_all(&d).unwrap();
        let mut index = Vec::new();
        let mut blob = Vec::new();
        for n in 0..frames {
            let mut jpg = vec![0xff, 0xd8];
            jpg.extend(std::iter::repeat_n(n as u8, 10 + n));
            jpg.extend([0xff, 0xd9]);
            index.push((blob.len() as u32, jpg.len() as u32));
            blob.extend(jpg);
        }
        fs::write(d.join("frames.mjpg"), &blob).unwrap();
        let idx: Vec<u8> = index
            .iter()
            .flat_map(|&(o, s)| o.to_le_bytes().into_iter().chain(s.to_le_bytes()))
            .collect();
        fs::write(d.join("frames.idx"), idx).unwrap();
        let n_samples = (seconds * f64::from(rate)).round() as usize;
        let samples: Vec<i16> = (0..n_samples * usize::from(channels))
            .map(|i| ((i * 7) % 251) as i16)
            .collect();
        let audio = Audio {
            sample_rate: rate,
            channels,
            samples,
        };
        write_wav(&d.join("audio.wav"), &audio).unwrap();
        let info = format!(
            "{{\"width\": 64, \"height\": 48, \"frames\": {frames}, \"usec_per_frame\": {USEC}, \"fps\": 30.0, \"sample_rate\": {rate}, \"channels\": {channels}}}\n"
        );
        fs::write(d.join("info.json"), info).unwrap();
        Movie::open(&d).unwrap()
    }

    fn movie_with_seconds(name: &str) -> Movie {
        movie_folder(&temp(name), 7, 8000, 2, 7.0 * f64::from(USEC) / 1e6)
    }

    #[test]
    fn ffmpeg_command_keeps_the_frame_rate_exact() {
        let m = movie_with_seconds("cmd");
        let cmd = m
            .ffmpeg_cmd(Path::new("ffmpeg"), Path::new("o.mp4"))
            .unwrap();
        let at = |flag: &str| cmd[cmd.iter().position(|x| x == flag).unwrap() + 1].clone();
        assert_eq!(at("-framerate"), format!("1000000/{USEC}"));
        assert_eq!(at("-f"), "mjpeg");
        // AAC will not take the game's 32028 Hz, so the resample is explicit
        assert_eq!(at("-ar"), "48000");
        assert_eq!(cmd.last().unwrap(), "o.mp4");
    }

    #[test]
    fn make_mp4_falls_back_to_the_muxer_and_caches() {
        let m = movie_with_seconds("fallback");
        assert!(!m.has_mp4());
        let dest = m.make_mp4_with(None, None).unwrap();
        assert_eq!(dest, m.mp4_path());
        let data = fs::read(&dest).unwrap();
        // the muxer's sample entries are jpeg (video) and sowt (audio)
        assert!(data.windows(4).any(|w| w == b"jpeg"));
        assert!(data.windows(4).any(|w| w == b"sowt"));
        assert!(!m.folder.join("movie.part").exists());
        assert!(m.has_mp4());
        // cached: a second call does not rewrite the file
        let again = m.make_mp4_with(None, None).unwrap();
        assert_eq!(again, dest);
    }

    /// Runs `f` as a job that is stopped by `stop`, which `f` can call.
    fn stopped_job(f: impl FnOnce(&cancel::Cancel) -> Result<()> + Send) {
        let job = Arc::new(cancel::Cancel::default());
        let e = thread::scope(|s| {
            let run = s.spawn(|| {
                job.attach();
                f(&job)
            });
            run.join().unwrap().unwrap_err()
        });
        assert_eq!(e.to_string(), "stopped");
    }

    #[test]
    fn a_stopped_export_leaves_nothing() {
        let folder = temp("stop");
        let m = movie_folder(&folder, 90, 8000, 1, 3.0);
        stopped_job(|job| {
            let mut stop = |_, _| job.stop();
            m.make_mp4_with(None, Some(&mut stop)).map(|_| ())
        });
        assert!(!folder.join("movie.part").exists());
        assert!(!m.has_mp4());
        m.make_mp4_with(None, None).unwrap();
        assert!(m.has_mp4());
    }

    #[cfg(windows)]
    #[test]
    fn stopping_ends_ffmpeg() {
        let m = movie_with_seconds("ffstop");
        let dir = temp("ffstop-bin");
        let body = "echo half> \"%LAST%\"\r\necho frame=3\r\nping -n 60 127.0.0.1 > nul\r\n";
        let exe = stub(
            &dir,
            &format!("set \"LAST=\"\r\nfor %%x in (%*) do set \"LAST=%%~x\"\r\n{body}"),
        );
        let t = std::time::Instant::now();
        stopped_job(|job| {
            let mut stop = |_, _| job.stop();
            m.make_mp4_with(Some(&exe), Some(&mut stop)).map(|_| ())
        });
        assert!(t.elapsed().as_secs() < 30);
        assert!(!m.folder.join("movie.part").exists());
        assert!(!m.has_mp4());
    }

    #[test]
    fn a_saved_mp4_leaves_the_cache() {
        let m = movie_with_seconds("save");
        let file = m.make_mp4_with(None, None).unwrap();
        let made = fs::read(&file).unwrap();
        let dest = temp("save-out").join("o.mp4");
        move_file(&file, &dest).unwrap();
        assert!(!m.has_mp4());
        assert_eq!(fs::read(&dest).unwrap(), made);

        // to another disk
        let other = dest.with_file_name("other.mp4");
        copy_over(&dest, &other).unwrap();
        assert_eq!(fs::read(&other).unwrap(), made);
        let nowhere = dest.with_file_name("no-folder").join("o.mp4");
        assert!(copy_over(&dest, &nowhere).is_err());
    }

    #[test]
    fn frame_and_export_return_the_stored_frames() {
        let m = movie_with_seconds("export");
        let f3 = m.frame(3).unwrap();
        assert_eq!(f3.len(), 10 + 3 + 4);
        assert!(m.frame(7).is_err());
        let out = temp("export-out");
        let files = m.export(&out).unwrap();
        assert_eq!(files.len(), 7 + 1);
        assert_eq!(fs::read(out.join("frame_00003.jpg")).unwrap(), f3);
        assert!(out.join("audio.wav").exists());
    }

    #[test]
    fn load_needs_a_complete_folder() {
        let dir = temp("load");
        let m = movie_folder(&dir, 2, 8000, 1, 0.5);
        assert!(m.ready());
        assert!(load("no-such-game", 99_999_999).is_none());
        // Movie::open on a folder without info.json fails instead of panicking
        let empty = temp("load-empty");
        assert!(Movie::open(&empty).is_err());
    }

    #[test]
    fn garbage_movie_is_an_error_not_a_panic() {
        let dir = temp("garbage");
        let d = dir.join("m");
        assert!(decode_into(&d, &[0u8; 100], None).is_err());
        assert!(decode_into(&d, b"", None).is_err());
    }

    #[test]
    fn wav_header_matches_the_helper_layout() {
        let dir = temp("wav");
        let p = dir.join("a.wav");
        let audio = Audio {
            sample_rate: 32028,
            channels: 2,
            samples: vec![1, -1, 2, -2, 3, -3],
        };
        write_wav(&p, &audio).unwrap();
        let b = fs::read(&p).unwrap();
        assert_eq!(b.len(), 44 + 12);
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()), 12 + 36);
        assert_eq!(&b[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes(b[22..24].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(b[24..28].try_into().unwrap()), 32028);
        assert_eq!(u32::from_le_bytes(b[28..32].try_into().unwrap()), 32028 * 4);
        assert_eq!(u16::from_le_bytes(b[32..34].try_into().unwrap()), 4);
        assert_eq!(&b[36..40], b"data");
        assert_eq!(u32::from_le_bytes(b[40..44].try_into().unwrap()), 12);
        assert_eq!(i16::from_le_bytes(b[44..46].try_into().unwrap()), 1);
    }

    #[test]
    fn jpeg_is_framed_with_soi_and_eoi() {
        let rgb = vec![128u8; 16 * 16 * 3];
        let mut out = Vec::new();
        encode_jpeg(&mut out, &rgb, 16, 16).unwrap();
        assert_eq!(&out[..2], &[0xff, 0xd8]);
        assert_eq!(&out[out.len() - 2..], &[0xff, 0xd9]);
        // a short buffer is an error, not a panic
        assert!(encode_jpeg(&mut Vec::new(), &rgb[..10], 16, 16).is_err());
    }

    #[cfg(windows)]
    fn stub(dir: &Path, body: &str) -> PathBuf {
        let p = dir.join("ffmpeg_stub.bat");
        fs::write(&p, format!("@echo off\r\n{body}")).unwrap();
        p
    }

    #[cfg(windows)]
    #[test]
    fn ffmpeg_progress_is_reported_and_output_kept() {
        let m = movie_with_seconds("ffprog");
        let dir = temp("ffprog-bin");
        let out = dir.join("o.mp4");
        let exe = stub(
            &dir,
            &format!(
                "echo frame=3\r\necho frame=7\r\necho progress=end\r\necho encoded> \"{}\"\r\n",
                out.display()
            ),
        );
        let mut seen = Vec::new();
        let mut cb = |a: usize, b: usize| seen.push((a, b));
        m.run_ffmpeg(&exe, &out, Some(&mut cb)).unwrap();
        assert_eq!(seen, vec![(3, m.index.len()), (7, m.index.len())]);
        assert!(out.exists());
    }

    #[cfg(windows)]
    #[test]
    fn ffmpeg_failure_is_an_error_and_leaves_no_half_file() {
        let m = movie_with_seconds("ffFail");
        let dir = temp("ffFail-bin");
        let out = dir.join("o.mp4");
        let exe = stub(
            &dir,
            &format!(
                "echo half> \"{}\"\r\necho Unknown encoder libx264\r\nexit /b 1\r\n",
                out.display()
            ),
        );
        let err = m.run_ffmpeg(&exe, &out, None).unwrap_err().to_string();
        assert!(err.contains("libx264"), "{err}");
        assert!(!out.exists());
    }

    #[cfg(windows)]
    #[test]
    fn make_mp4_prefers_ffmpeg_then_caches() {
        let m = movie_with_seconds("ffmake");
        let dir = temp("ffmake-bin");
        let log = dir.join("calls.txt");
        // writes to the last argument (the .part file), and logs each run
        let exe = stub(
            &dir,
            &format!(
                "set \"LAST=\"\r\nfor %%x in (%*) do set \"LAST=%%~x\"\r\necho via-ffmpeg> \"%LAST%\"\r\necho run>> \"{}\"\r\n",
                log.display()
            ),
        );
        assert!(!m.has_mp4());
        let dest = m.make_mp4_with(Some(&exe), None).unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap().trim(), "via-ffmpeg");
        assert!(m.has_mp4());
        m.make_mp4_with(Some(&exe), None).unwrap();
        assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 1);

        // a file made before ffmpeg was installed isn't used
        fs::remove_file(&dest).unwrap();
        m.make_mp4_with(None, None).unwrap();
        m.make_mp4_with(Some(&exe), None).unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap().trim(), "via-ffmpeg");
    }
}
