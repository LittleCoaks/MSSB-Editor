//! Port of zzzzdat/music/installer.py: encode an audio file and drop it into a
//! game dump, keeping a backup of the stock file.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use serde::Serialize;

use super::audioin::{self, Probe};
use super::dolinfo;
use super::dtkadpcm;
use super::tracks;

/// A refused install, with the message the UI shows. Functions here return it
/// inside an `anyhow::Error`; callers can `downcast_ref::<InstallError>()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallError(pub String);

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InstallError {}

fn refuse<T>(msg: impl Into<String>) -> Result<T> {
    Err(InstallError(msg.into()).into())
}

/// Where the stock copy of a track is kept: `snd/my_snd_h/_original_backup/<file>`.
pub fn backup_path(root: &Path, filename: &str) -> PathBuf {
    tracks::snd_dir(root)
        .join(tracks::BACKUP_DIRNAME)
        .join(filename)
}

/// `shutil.copy2`: the bytes, the permission bits and the modification time.
fn copy2(src: &Path, dst: &Path) -> Result<()> {
    fs::copy(src, dst)?;
    let mtime = fs::metadata(src)?.modified()?;
    File::options().write(true).open(dst)?.set_modified(mtime)?;
    Ok(())
}

/// `copy2` through a temporary file: a copy cut short must not pass for the original.
fn copy_whole(src: &Path, dst: &Path) -> Result<()> {
    let tmp = PathBuf::from(format!("{}.tmp", dst.display()));
    copy2(src, &tmp)?;
    fs::rename(&tmp, dst)?;
    Ok(())
}

/// Copy the stock file aside once, the first time it is touched.
///
/// Returns the backup path if one exists (or was just made), else None.
pub fn make_backup(root: &Path, filename: &str) -> Result<Option<PathBuf>> {
    let src = tracks::snd_dir(root).join(filename);
    if !src.is_file() {
        return Ok(None);
    }
    let dst = backup_path(root, filename);
    if dst.is_file() {
        return Ok(Some(dst));
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    copy_whole(&src, &dst)?;
    Ok(Some(dst))
}

/// Put the stock file back from its backup, which is then used up.
pub fn restore_backup(root: &Path, filename: &str) -> Result<()> {
    let src = backup_path(root, filename);
    if !src.is_file() {
        return refuse(format!("No backup stored for {filename}"));
    }
    fs::rename(&src, tracks::snd_dir(root).join(filename))?;
    // the last one out takes the folder with it; any other leaves it
    if let Some(dir) = src.parent() {
        let _ = fs::remove_dir(dir);
    }
    Ok(())
}

/// `filecmp.cmp(a, b, shallow=False)`: same size and same bytes.
pub fn files_equal(a: &Path, b: &Path) -> Result<bool> {
    if fs::metadata(a)?.len() != fs::metadata(b)?.len() {
        return Ok(false);
    }
    let mut fa = File::open(a)?;
    let mut fb = File::open(b)?;
    let mut ba = vec![0u8; 1 << 16];
    let mut bb = vec![0u8; 1 << 16];
    loop {
        let n = read_full(&mut fa, &mut ba)?;
        let m = read_full(&mut fb, &mut bb)?;
        if n != m || ba[..n] != bb[..m] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

/// Fill `buf` as far as the file allows; returns the count read.
fn read_full(f: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut got = 0;
    while got < buf.len() {
        match f.read(&mut buf[got..])? {
            0 => break,
            n => got += n,
        }
    }
    Ok(got)
}

/// The probe of any supported audio file, plus whether it needs resampling.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceInfo {
    #[serde(flatten)]
    pub probe: Probe,
    pub needs_resample: bool,
}

/// Cheap probe of any supported audio file, for showing in the UI.
pub fn describe_source(path: &Path) -> Option<SourceInfo> {
    let probe = audioin::probe(path)?;
    let needs_resample = probe.rate != dtkadpcm::SAMPLE_RATE;
    Some(SourceInfo {
        probe,
        needs_resample,
    })
}

/// What `install` did. Field names are the ones the UI reads.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstallResult {
    pub destination: PathBuf,
    /// Bytes written, padding included.
    pub bytes: usize,
    /// Bytes the encoder produced, before padding.
    pub audio_bytes: usize,
    pub seconds: f64,
    pub source_rate: u32,
    pub resampled: bool,
    pub backup: Option<PathBuf>,
    pub is_custom_slot: bool,
    pub stock_size: Option<u32>,
    pub padded: bool,
    pub truncated: bool,
    pub gecko: Vec<String>,
    pub dol: Option<PathBuf>,
    pub in_stream_table: bool,
}

/// Encode `audio_path` and write it as `target` inside the dump.
///
/// The console streams `size` bytes from the DOL's music table rather than the
/// real file length, so by default a shorter track is padded with silence up to
/// the stock size. That keeps the game from reading past the end of the file;
/// apply the returned Gecko lines instead if you want the loop to be tight.
pub fn install(
    audio_path: &Path,
    root: &Path,
    target: &str,
    progress: Option<&mut dyn FnMut(usize, usize)>,
    backup: bool,
    pad_to_stock: bool,
) -> Result<InstallResult> {
    if !audio_path.is_file() {
        return refuse(format!("Audio file not found: {}", audio_path.display()));
    }
    if !tracks::is_valid_root(root) {
        let sub = Path::new("snd").join("my_snd_h");
        return refuse(format!(
            "That does not look like a dumped game root.\nExpected to find {} inside it.",
            sub.display()
        ));
    }

    let (mut left, mut right, rate) = match audioin::load(audio_path) {
        Ok(audio) => audio,
        Err(e) => return refuse(e.0),
    };

    let n = left.len().min(right.len());
    if n < dtkadpcm::SAMPLES_PER_FRAME {
        return refuse("That audio file is too short to encode.");
    }

    let mut resampled = false;
    if rate != dtkadpcm::SAMPLE_RATE {
        left = dtkadpcm::resample(&left, rate, dtkadpcm::SAMPLE_RATE)?;
        right = dtkadpcm::resample(&right, rate, dtkadpcm::SAMPLE_RATE)?;
        resampled = true;
    }

    let mut data = dtkadpcm::encode_with_progress(&left, &right, progress);
    if data.is_empty() {
        return refuse("Encoding produced no audio.");
    }

    let audio_bytes = data.len();
    let table = dolinfo::read_table(root);
    let info = table.get(target);
    let stock_size = match info {
        Some(i) => match i.size {
            Some(s) => Some(s),
            None => bail!("the stream table entry for {target} has no size"),
        },
        None => None,
    };
    let mut padded = false;
    let mut truncated = false;
    let mut gecko = Vec::new();

    if let (Some(info), Some(stock)) = (info, stock_size) {
        let stock = stock as usize;
        if audio_bytes < stock && pad_to_stock {
            data.resize(stock, 0);
            padded = true;
        } else if audio_bytes > stock {
            truncated = true;
        }
        if audio_bytes != stock {
            gecko = dolinfo::gecko_for_length(info, audio_bytes as u64);
        }
    }

    let dest = tracks::snd_dir(root).join(target);
    let backed_up = if backup {
        make_backup(root, target)?
    } else {
        None
    };

    let tmp = PathBuf::from(format!("{}.tmp", dest.display()));
    {
        let mut fh = File::create(&tmp)?;
        fh.write_all(&data)?;
    }
    fs::rename(&tmp, &dest)?;

    Ok(InstallResult {
        destination: dest,
        bytes: data.len(),
        audio_bytes,
        seconds: left.len() as f64 / f64::from(dtkadpcm::SAMPLE_RATE),
        source_rate: rate,
        resampled,
        backup: backed_up,
        is_custom_slot: target.starts_with("custom_"),
        stock_size,
        padded,
        truncated,
        gecko,
        dol: table.dol_path.clone(),
        in_stream_table: info.is_some(),
    })
}

/// Decode a track from the dump to a WAV file (for previewing). Returns the
/// number of sample frames written.
pub fn extract(root: &Path, filename: &str, wav_path: &Path) -> Result<usize> {
    let src = tracks::snd_dir(root).join(filename);
    if !src.is_file() {
        return refuse(format!("{filename} is not present in this dump."));
    }
    dtkadpcm::decode_to_wav(&src, wav_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("mssb-installer-{}-{name}", std::process::id()))
    }

    #[test]
    fn backup_path_is_under_the_snd_folder() {
        let p = backup_path(Path::new("/g"), "toy_h.adp");
        assert!(p.ends_with(Path::new("snd/my_snd_h/_original_backup/toy_h.adp")));
    }

    #[test]
    fn files_equal_compares_size_then_bytes() {
        let a = temp("a.bin");
        let b = temp("b.bin");
        fs::write(&a, b"same bytes").unwrap();
        fs::write(&b, b"same bytes").unwrap();
        assert!(files_equal(&a, &b).unwrap());
        fs::write(&b, b"same byteX").unwrap();
        assert!(!files_equal(&a, &b).unwrap());
        fs::write(&b, b"short").unwrap();
        assert!(!files_equal(&a, &b).unwrap());
        let _ = fs::remove_file(&a);
        let _ = fs::remove_file(&b);
    }

    #[test]
    fn restoring_uses_up_the_backup() {
        let root = temp("restore");
        let snd = tracks::snd_dir(&root);
        fs::create_dir_all(&snd).unwrap();
        fs::write(snd.join("toy_h.adp"), b"stock").unwrap();
        make_backup(&root, "toy_h.adp").unwrap();
        fs::write(snd.join("toy_h.adp"), b"mine").unwrap();
        restore_backup(&root, "toy_h.adp").unwrap();
        assert_eq!(fs::read(snd.join("toy_h.adp")).unwrap(), b"stock");
        assert!(!snd.join(tracks::BACKUP_DIRNAME).exists());
        assert!(restore_backup(&root, "toy_h.adp").is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn install_refuses_a_folder_that_is_not_a_game() {
        let audio = temp("audio.wav");
        fs::write(&audio, b"").unwrap();
        let err =
            install(&audio, &temp("no-such-root"), "toy_h.adp", None, true, true).unwrap_err();
        assert!(err.downcast_ref::<InstallError>().is_some());
        let _ = fs::remove_file(&audio);
    }
}
