//! Starting a code mod: a new copy of mssb-dtk, the game's decomp, on this computer.
//!
//! With git the copy is a clone, so the mod has its history and can take in later changes.
//! Without it the newest source is downloaded as a zip.

use std::fs;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::Serialize;

use crate::config::{expand_user, home_dir};
use crate::decomp::{self, Release};
use crate::game::{self, is_decomp_folder};
use crate::playtest::{find_on_path, python_command, run_logged};
use crate::update::VERSION;

pub const REPO: &str = "https://github.com/ProjectRio/mssb-dtk";
const ZIP: &str = "https://codeload.github.com/ProjectRio/mssb-dtk/zip/refs/heads/main";

/// What starting and building a mod needs from this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tools {
    pub git: bool,
    pub python: bool,
    pub ninja: bool,
    /// A place for the mod that is still free.
    pub folder: PathBuf,
}

/// Looks for the tools. Starts programs, so it can take a moment.
pub fn tools() -> Tools {
    Tools {
        git: git_works(),
        python: python_command().is_ok(),
        ninja: decomp::has_ninja(),
        folder: free_folder(&home_dir()),
    }
}

fn free_folder(home: &Path) -> PathBuf {
    let name = |n: u32| match n {
        1 => home.join("mssb-mod"),
        n => home.join(format!("mssb-mod-{n}")),
    };
    (1..100)
        .map(name)
        .find(|p| !p.exists())
        .unwrap_or_else(|| name(1))
}

fn git() -> Option<Command> {
    let mut c = Command::new(find_on_path("git")?);
    // there is no terminal to ask for a password in
    c.env("GIT_TERMINAL_PROMPT", "0");
    Some(c)
}

/// Whether git runs. macOS has a `git` that only offers to install the real one.
fn git_works() -> bool {
    let Some(mut c) = git() else { return false };
    c.arg("--version");
    run_logged(c, &mut |_| {}).is_ok_and(|code| code == 0)
}

/// The release a disc image is of, when a decomp folder can be built from it.
pub fn release_of(image: &Path) -> Result<&'static Release> {
    if !image.is_file() {
        bail!("{} does not exist", image.display());
    }
    let id = game::image_id(image)
        .with_context(|| format!("{} is not a disc image", image.display()))?;
    decomp::release(&id)
}

/// Whether `from` is an address git can clone from: nothing local, and no option.
fn is_address(from: &str) -> bool {
    ["https://", "ssh://", "git@"]
        .iter()
        .any(|s| from.starts_with(s))
        && !from.contains(char::is_whitespace)
}

/// The folder a mod is to be made in, checked.
pub fn place(folder: &str) -> Result<PathBuf> {
    let text = folder.trim().trim_matches('"');
    if text.is_empty() {
        bail!("choose a folder for the mod");
    }
    let dest = expand_user(Path::new(text));
    if !dest.is_absolute() {
        bail!("give the whole path of the folder");
    }
    if dest.exists() {
        let mut inside =
            fs::read_dir(&dest).with_context(|| format!("{} is not a folder", dest.display()))?;
        if inside.next().is_some() {
            bail!(
                "{} already has something in it: choose a new folder",
                dest.display()
            );
        }
    }
    Ok(dest)
}

/// Makes a copy of mssb-dtk in `dest`, which is new or empty. `fork` is the address of the
/// person's own fork, or empty for the original. When this fails, `dest` is as it was.
pub fn create(
    dest: &Path,
    fork: &str,
    log: &mut dyn FnMut(&str),
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    let fork = fork.trim();
    if !fork.is_empty() && !is_address(fork) {
        bail!("{fork} is not the address of a fork: it starts with https:// or git@");
    }
    let git = git_works();
    if !fork.is_empty() && !git {
        bail!("copying a fork needs git (git-scm.com)");
    }
    let parent = dest.parent().context("choose a folder for the mod")?;
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    // under another name until it is whole
    let part = tempfile_beside(dest)?;
    let made = (|| {
        if git {
            clone(&part, fork, log)?;
        } else {
            download(&part, log, progress)?;
        }
        if !is_decomp_folder(&part) || decomp::releases(&part).is_empty() {
            bail!("what is there is not a copy of mssb-dtk the editor can build");
        }
        if dest.exists() {
            fs::remove_dir(dest).with_context(|| format!("replacing {}", dest.display()))?;
        }
        fs::rename(&part, dest).with_context(|| format!("creating {}", dest.display()))
    })();
    if made.is_err() {
        let _ = fs::remove_dir_all(&part);
    }
    made
}

/// A path next to `dest` that is not in use.
fn tempfile_beside(dest: &Path) -> Result<PathBuf> {
    let name = dest.file_name().context("choose a folder for the mod")?;
    let mut name = name.to_os_string();
    name.push(format!(".{}.part", std::process::id()));
    let part = dest.with_file_name(name);
    if part.exists() {
        bail!("{} is in the way", part.display());
    }
    Ok(part)
}

fn clone(to: &Path, fork: &str, log: &mut dyn FnMut(&str)) -> Result<()> {
    let from = if fork.is_empty() { REPO } else { fork };
    log(&format!("Copying {from}"));
    let run = |args: &[&str], at: Option<&Path>| -> Result<()> {
        let mut c = git().context("git is gone")?;
        if let Some(at) = at {
            c.arg("-C").arg(at);
        }
        c.args(args);
        if at.is_none() {
            c.arg(to);
        }
        let mut last = String::new();
        let code = run_logged(c, &mut |s| {
            if !s.trim().is_empty() {
                last = s.trim().to_string();
            }
        })?;
        if code != 0 {
            bail!("git could not copy {from}: {last}");
        }
        Ok(())
    };
    run(&["clone", "--", from], None)?;
    if from != REPO {
        // where later changes to the decomp come from
        run(&["remote", "add", "upstream", REPO], Some(to))?;
    }
    Ok(())
}

fn download(
    to: &Path,
    log: &mut dyn FnMut(&str),
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    log("Downloading the newest mssb-dtk");
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_per_read(Some(Duration::from_secs(60)))
            .build(),
    );
    let mut r = agent
        .get(ZIP)
        .header("User-Agent", format!("MSSB-Editor/{VERSION}"))
        .call()
        .context("downloading mssb-dtk")?;
    // GitHub makes the zip as it sends it, so its size is not known
    let mut file = tempfile(to)?;
    let mut body = r.body_mut().as_reader();
    let mut buf = vec![0; 1 << 16];
    let mut done = 0;
    loop {
        let n = body.read(&mut buf).context("downloading mssb-dtk")?;
        if n == 0 {
            break;
        }
        file.0.write_all(&buf[..n])?;
        done += n as u64;
        log(&format!(
            "Downloading the newest mssb-dtk: {} MB",
            done >> 20
        ));
    }
    log("Unpacking");
    unpack(&mut file.0, to, progress)
}

/// A file that is deleted when it is dropped.
struct Scratch(fs::File, PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.1);
    }
}

fn tempfile(beside: &Path) -> Result<Scratch> {
    let path = beside.with_extension("zip");
    let file = fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .with_context(|| format!("creating {}", path.display()))?;
    Ok(Scratch(file, path))
}

/// Unpacks a zip of a repository. GitHub puts everything in one folder, which is left out.
fn unpack(
    zip: &mut (impl Read + Seek),
    to: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    let mut z = zip::ZipArchive::new(zip).context("reading the download")?;
    let total = z.len();
    for i in 0..total {
        let mut f = z.by_index(i).context("reading the download")?;
        let name = f
            .enclosed_name()
            .with_context(|| format!("the download has an odd path: {}", f.name()))?;
        let path = to.join(name.components().skip(1).collect::<PathBuf>());
        if f.is_dir() {
            fs::create_dir_all(&path)?;
        } else {
            if let Some(p) = path.parent() {
                fs::create_dir_all(p)?;
            }
            let mut out =
                fs::File::create(&path).with_context(|| format!("creating {}", path.display()))?;
            std::io::copy(&mut f, &mut out)?;
        }
        progress(i as u64 + 1, total as u64);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn scratch(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("mssb-newmod-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn a_mod_goes_in_a_new_or_empty_folder() {
        let dir = scratch("place");
        let full = |p: &Path| place(&p.display().to_string());
        assert_eq!(full(&dir).unwrap(), dir);
        assert_eq!(full(&dir.join("new")).unwrap(), dir.join("new"));
        assert_eq!(free_folder(&dir), dir.join("mssb-mod"));
        fs::create_dir(dir.join("mssb-mod")).unwrap();
        assert_eq!(free_folder(&dir), dir.join("mssb-mod-2"));
        assert!(full(&dir).is_err());
        assert!(place("some/folder").is_err());
        assert!(place(" ").is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_addresses_are_cloned() {
        assert!(is_address("https://github.com/me/mssb-dtk"));
        assert!(is_address("git@github.com:me/mssb-dtk.git"));
        for bad in ["--upload-pack=x", "ext::sh -c x", "C:/dtk", "https://a b"] {
            assert!(!is_address(bad), "{bad}");
        }
    }

    #[test]
    fn a_zip_is_unpacked_without_its_folder() {
        let dir = scratch("zip");
        let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        z.add_directory("mssb-dtk-main/", opts).unwrap();
        z.start_file("mssb-dtk-main/src/a.c", opts).unwrap();
        z.write_all(b"int a;").unwrap();
        let mut bytes = z.finish().unwrap();
        let mut seen = (0, 0);
        unpack(&mut bytes, &dir, &mut |a, b| seen = (a, b)).unwrap();
        assert_eq!(fs::read(dir.join("src/a.c")).unwrap(), b"int a;");
        assert_eq!(seen, (2, 2));
        fs::remove_dir_all(dir).unwrap();
    }
}
