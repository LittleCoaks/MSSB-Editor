//! Port of zzzzdat/playtest.py.
//!
//! What *Build* means depends on the game that is open (see [`Game`]):
//!
//! - a decomp folder (a project) is compiled by its own build and packed by
//!   [`crate::decomp`], which writes `build/<ID>/mssb.iso`. A folder with a
//!   `build.py` of its own does all of that itself, and the editor runs it.
//! - a disc (an image or an extracted folder) has no build yet.
//!
//! *Play* starts the emulator on the game: a project's built ISO, a disc image
//! as it is, or an extracted folder through its `sys/main.dol` (Dolphin boots an
//! extracted game from there, so a disc needs no build to be tested).
//!
//! The emulator is Dolphin or Project Rio (a Dolphin fork with the same command
//! line). Its path is kept in config.json as "dolphin"; until one is set the
//! usual install places are tried.
//!
//! Errors are `anyhow` errors with the same messages the Python `PlayError`
//! carried. Functions that read config have a `_in`/`_at` variant that takes
//! the config and the emulator candidates explicitly, so tests never touch the
//! real user config.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::cancel;
use crate::config;
use crate::decomp::{has_own_build, Release};
use crate::game::Game;

/// Where a folder with a build of its own can put its ISO instead, relative to the root.
const OWN_ISO: &str = "build/mssb-mod.iso";

/// The ISO built from the decomp folder at `root` as `release`: the newest when there are
/// two, or the place it belongs when there is none.
fn project_iso(root: &Path, release: &Release) -> PathBuf {
    let usual = root.join("build").join(release.key).join("mssb.iso");
    let own = has_own_build(root).then(|| root.join(OWN_ISO));
    let newest = [Some(usual.clone()), own]
        .into_iter()
        .flatten()
        .filter(|p| p.is_file())
        .max_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok());
    newest.unwrap_or(usual)
}

/// What a build job keeps of its output (used by the UI's log).
pub const LOG_LINES: usize = 400;

/// The config key holding the emulator's path.
const KEY_DOLPHIN: &str = "dolphin";

/// Windows process-creation flags for a detached emulator.
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// ---------------------------------------------------------------- emulator --

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// PATH's folders. A macOS app isn't given the shell's PATH, so Homebrew's
/// folders are added there.
fn path_dirs() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    if cfg!(target_os = "macos") {
        for d in ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from) {
            if !dirs.contains(&d) {
                dirs.push(d);
            }
        }
    }
    dirs
}

/// The first file called `name` on PATH. On Windows `name.exe` is tried too,
/// as `shutil.which` does.
pub(crate) fn find_on_path(name: &str) -> Option<PathBuf> {
    for dir in path_dirs() {
        let mut candidates = vec![dir.join(name)];
        if cfg!(windows) {
            candidates.push(dir.join(format!("{name}.exe")));
        }
        if let Some(found) = candidates.into_iter().find(|c| c.is_file()) {
            return Some(found);
        }
    }
    None
}

/// The places Dolphin or Rio usually is installed, in the order they are tried.
pub fn usual_emulators() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(base) = non_empty_env(var) {
            out.push(Path::new(&base).join("Dolphin").join("Dolphin.exe"));
            out.push(Path::new(&base).join("Dolphin-x64").join("Dolphin.exe"));
        }
    }
    if let Some(local) = non_empty_env("LOCALAPPDATA") {
        out.push(
            Path::new(&local)
                .join("Programs")
                .join("Project Rio")
                .join("Project Rio.exe"),
        );
    }
    out.push(PathBuf::from(
        "/Applications/Dolphin.app/Contents/MacOS/Dolphin",
    ));
    for name in ["dolphin-emu", "Dolphin"] {
        if let Some(w) = find_on_path(name) {
            out.push(w);
        }
    }
    out
}

/// Python's truthiness for a JSON value.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// The configured emulator path: the "dolphin" key, when it is a non-empty string.
fn configured_emulator(cfg: &Map<String, Value>) -> Option<PathBuf> {
    match cfg.get(KEY_DOLPHIN) {
        Some(Value::String(s)) if !s.is_empty() => Some(PathBuf::from(s)),
        _ => None,
    }
}

/// The configured emulator, else the first candidate that is a file. A configured one that
/// has been moved is still named when nothing else is found.
fn emulator_in(cfg: &Map<String, Value>, candidates: &[PathBuf]) -> Option<PathBuf> {
    let set = configured_emulator(cfg);
    set.clone()
        .filter(|p| p.is_file())
        .or_else(|| candidates.iter().find(|p| p.is_file()).cloned())
        .or(set)
}

/// The configured Dolphin/Rio, else the first one found where it usually is.
pub fn emulator() -> Option<PathBuf> {
    emulator_in(&config::load_config(), &usual_emulators())
}

/// What the Game page shows about the emulator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EmulatorState {
    /// The emulator found, configured or not.
    pub path: Option<PathBuf>,
    /// Whether the config names one.
    pub configured: bool,
    /// Whether `path` is an existing file.
    pub exists: bool,
}

fn emulator_state_in(cfg: &Map<String, Value>, candidates: &[PathBuf]) -> EmulatorState {
    let path = emulator_in(cfg, candidates);
    EmulatorState {
        exists: path.as_ref().is_some_and(|p| p.is_file()),
        path,
        configured: cfg.get(KEY_DOLPHIN).is_some_and(truthy),
    }
}

/// [`emulator_state_in`] for the real config and the usual install places.
pub fn emulator_state() -> EmulatorState {
    emulator_state_in(&config::load_config(), &usual_emulators())
}

/// Sets the emulator path, or clears it with `None` or "". A folder that holds
/// Dolphin.exe, Project Rio.exe or dolphin-emu is accepted too. Saves config.json.
pub fn set_emulator(path: Option<&str>) -> Result<EmulatorState> {
    set_emulator_at(&config::config_path(), path, &usual_emulators())
}

fn set_emulator_at(
    cfg_path: &Path,
    path: Option<&str>,
    candidates: &[PathBuf],
) -> Result<EmulatorState> {
    let mut cfg = config::load_config_at(cfg_path);
    match path.filter(|s| !s.is_empty()) {
        Some(path) => {
            let mut p = config::expand_user(Path::new(path));
            if p.is_dir() {
                // a folder holding it is fine too
                let found = ["Dolphin.exe", "Project Rio.exe", "dolphin-emu"]
                    .iter()
                    .map(|name| p.join(name))
                    .find(|c| c.is_file());
                match found {
                    Some(f) => p = f,
                    None => bail!("no Dolphin.exe or Project Rio.exe in {}", p.display()),
                }
            }
            if !p.is_file() {
                bail!("{} does not exist", p.display());
            }
            let resolved = config::resolve_path(&p);
            cfg.insert(
                KEY_DOLPHIN.to_string(),
                Value::String(resolved.to_string_lossy().into_owned()),
            );
        }
        None => {
            cfg.remove(KEY_DOLPHIN);
        }
    }
    config::save_config_at(cfg_path, &cfg)?;
    Ok(emulator_state_in(&cfg, candidates))
}

// -------------------------------------------------------------------- play --

/// The emulator and the image or folder it will boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayCommand {
    pub exe: PathBuf,
    pub target: PathBuf,
}

/// What a started emulator reports back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Started {
    pub pid: u32,
    pub emulator: PathBuf,
    pub target: PathBuf,
}

/// What the emulator should boot for this game.
pub fn play_target(game: &Game) -> Result<PathBuf> {
    if game.project() {
        let Some(root) = game.project_root() else {
            bail!("this decomp folder has no folder");
        };
        let iso = project_iso(root, game.release);
        if !iso.is_file() {
            bail!("this decomp folder hasn't been built yet: press Build first");
        }
        return Ok(iso);
    }
    if game.layout == crate::game::Layout::Iso {
        if let Some(iso) = &game.iso {
            return Ok(iso.clone());
        }
    }
    if game.layout == crate::game::Layout::Dolphin {
        if let Some(dol) = game.sys_dir.as_ref().map(|s| s.join("main.dol")) {
            if dol.is_file() {
                return Ok(dol); // Dolphin boots the extracted folder around it
            }
        }
    }
    if let Some(iso) = &game.iso {
        return Ok(iso.clone());
    }
    bail!(
        "Dolphin can't start this folder: it needs Dolphin's extracted layout (files/ and sys/) \
         or a disc image"
    )
}

/// What to play for a disc image whose extracted folder was edited: the folder when it holds
/// the whole game. `None` when it doesn't, as neither the image nor the folder has it all.
pub fn edited_folder(game: &Game) -> Option<Game> {
    crate::foldiso::whole(game).map(|root| Game::detect(Some(&root), None))
}

/// The emulator command that plays `game`.
pub fn play_command(game: &Game) -> Result<PlayCommand> {
    play_command_in(game, &config::load_config(), &usual_emulators())
}

fn play_command_in(
    game: &Game,
    cfg: &Map<String, Value>,
    candidates: &[PathBuf],
) -> Result<PlayCommand> {
    let Some(exe) = emulator_in(cfg, candidates).filter(|p| p.is_file()) else {
        bail!("no Dolphin or Rio found: set its path on the Game page");
    };
    Ok(PlayCommand {
        exe,
        target: play_target(game)?,
    })
}

/// Starts the emulator on `game` as a detached process and returns at once.
pub fn play(game: &Game) -> Result<Started> {
    let cmd = play_command(game)?;
    let mut command = Command::new(&cmd.exe);
    command.arg("-e").arg(&cmd.target);
    if let Some(dir) = cmd.exe.parent().filter(|d| !d.as_os_str().is_empty()) {
        command.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = command
        .spawn()
        .with_context(|| format!("starting {}", cmd.exe.display()))?;
    Ok(Started {
        pid: child.id(),
        emulator: cmd.exe,
        target: cmd.target,
    })
}

// ------------------------------------------------------------------- build --

/// A Python program and the arguments that come before the script name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PythonCommand {
    pub program: PathBuf,
    pub args: Vec<&'static str>,
}

/// A Python to run a decomp folder's build scripts with: the one on PATH, as a person in a
/// terminal would use. The Windows Store stub (under WindowsApps) only opens
/// the Store, so it is skipped; `py -3` is the fallback.
pub fn python_command() -> Result<PythonCommand> {
    python_command_with(find_on_path)
}

fn python_command_with(which: impl Fn(&str) -> Option<PathBuf>) -> Result<PythonCommand> {
    for name in ["python", "python3"] {
        // the Store's stub only opens the Store
        let found = which(name).filter(|w| !w.to_string_lossy().contains("WindowsApps"));
        if let Some(program) = found {
            return Ok(PythonCommand {
                program,
                args: Vec::new(),
            });
        }
    }
    if which("py").is_some() {
        return Ok(PythonCommand {
            program: PathBuf::from("py"),
            args: vec!["-3"],
        });
    }
    bail!("building a decomp folder needs Python (python.org), on PATH")
}

/// The result of a successful build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Built {
    pub iso: PathBuf,
    /// The ISO's size, or `None` when the build did not leave one.
    pub size: Option<u64>,
}

/// The exit code of a finished process. A process killed by a signal gives
/// minus the signal number, as Python's `returncode` does.
fn exit_code(status: &ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return -sig;
        }
    }
    -1
}

/// Builds the decomp folder's ISO. `log` gets each line of output as it arrives.
pub fn build_project(game: &Game, mut log: impl FnMut(&str)) -> Result<Built> {
    if !game.project() {
        bail!("only a decomp folder can be built for now");
    }
    let Some(root) = game.project_root() else {
        bail!("this decomp folder has no folder");
    };
    if !has_own_build(root) {
        return crate::decomp::build(root, game.release, &mut log);
    }
    let py = python_command()?;
    let mut command = Command::new(&py.program);
    command.args(&py.args).arg("build.py").current_dir(root);
    let code = run_logged(command, &mut log)?;
    if code != 0 {
        bail!("the build failed (exit code {code}); its output says why");
    }
    let iso = project_iso(root, game.release);
    let size = fs::metadata(&iso)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len());
    Ok(Built { iso, size })
}

/// Runs `command` to its end and returns its exit code. `log` gets each line of
/// output (stdout and stderr together, without the line break), as it arrives.
/// Stopping the job ([`cancel`]) ends the command and what it started.
pub(crate) fn run_logged(mut command: Command, log: &mut dyn FnMut(&str)) -> Result<i32> {
    cancel::check()?;
    cancel::own_group(&mut command);
    let (reader, writer) = std::io::pipe().context("creating the build's output pipe")?;
    let writer_err = writer
        .try_clone()
        .context("creating the build's output pipe")?;
    if let Ok(path) = std::env::join_paths(path_dirs()) {
        command.env("PATH", path);
    }
    command
        .env("PYTHONUNBUFFERED", "1")
        .env("NINJA_STATUS", "[%f/%t] ")
        .stdin(Stdio::null())
        .stdout(Stdio::from(writer))
        .stderr(Stdio::from(writer_err));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("starting {}", command.get_program().to_string_lossy()))?;
    // The parent's copies of the pipe's write end must close before reading to
    // the end, or the read never finishes.
    drop(command);
    let running = cancel::running(child.id());

    let mut lines = BufReader::new(reader);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if lines.read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        let line = String::from_utf8_lossy(&buf);
        log(line.trim_end());
    }
    drop(running);
    let status = child.wait().context("waiting for the build")?;
    cancel::check()?;
    Ok(exit_code(&status))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::Layout;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A fresh temp folder for one test. Nothing under it is the real config.
    fn temp_dir(name: &str) -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "mssb-playtest-test-{}-{}-{}",
            std::process::id(),
            n,
            name
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The Game for a checkout at `root`, as Game::open_project would make it.
    fn project_game(root: &Path) -> Game {
        Game {
            setting: Some(root.to_path_buf()),
            layout: Layout::Decomp,
            iso: None,
            files_dir: Some(root.join("assets")),
            sys_dir: None,
            problem: String::new(),
            version: None,
            release: &crate::decomp::RELEASES[0],
        }
    }

    /// A checkout folder with assets/ and a build.py with `build_py` as its text.
    fn checkout(base: &Path, build_py: &str) -> Game {
        let root = base.join("decomp");
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(root.join("build.py"), build_py).unwrap();
        project_game(&root)
    }

    fn disc_game(iso: &Path) -> Game {
        Game {
            setting: Some(iso.to_path_buf()),
            layout: Layout::Iso,
            iso: Some(iso.to_path_buf()),
            files_dir: None,
            sys_dir: None,
            problem: String::new(),
            version: None,
            release: &crate::decomp::RELEASES[0],
        }
    }

    /// Python on PATH for the build tests, or `None` (the test then skips).
    fn python_or_skip() -> Option<PythonCommand> {
        match python_command() {
            Ok(py) => Some(py),
            Err(e) => {
                eprintln!("skipping: {e}");
                None
            }
        }
    }

    #[test]
    fn play_boots_what_each_kind_of_game_has() {
        let base = temp_dir("boots");
        let g = project_game(&base.join("decomp"));
        let err = play_target(&g).unwrap_err().to_string();
        assert!(err.contains("Build first"), "{err}");

        // the newest of the two places a build can put it
        let [new, old] =
            ["build/GYQE01/mssb.iso", OWN_ISO].map(|p| g.project_root().unwrap().join(p));
        fs::create_dir_all(new.parent().unwrap()).unwrap();
        fs::write(base.join("decomp").join("build.py"), "").unwrap();
        fs::write(&old, b"GYQE01").unwrap();
        assert_eq!(play_target(&g).unwrap(), old);
        let written = |p: &Path, secs| {
            let f = fs::File::options().append(true).open(p).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
                .unwrap();
        };
        fs::write(&new, b"GYQE01").unwrap();
        written(&old, 1_000_000_000);
        written(&new, 1_000_000_100);
        assert_eq!(play_target(&g).unwrap(), new);
        written(&old, 1_000_000_200);
        assert_eq!(play_target(&g).unwrap(), old);

        let disc = base.join("game.iso");
        assert_eq!(play_target(&disc_game(&disc)).unwrap(), disc);

        let dump = base.join("dump");
        fs::create_dir_all(dump.join("sys")).unwrap();
        fs::write(dump.join("sys").join("main.dol"), b"").unwrap();
        let g = Game {
            setting: Some(dump.clone()),
            layout: Layout::Dolphin,
            iso: None,
            files_dir: Some(dump.join("files")),
            sys_dir: Some(dump.join("sys")),
            problem: String::new(),
            version: None,
            release: &crate::decomp::RELEASES[0],
        };
        assert_eq!(play_target(&g).unwrap(), dump.join("sys").join("main.dol"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_folder_with_no_boot_image_cannot_play() {
        let base = temp_dir("nothing");
        let g = Game {
            setting: Some(base.clone()),
            layout: Layout::Dolphin,
            iso: None,
            files_dir: Some(base.join("files")),
            sys_dir: Some(base.join("sys")),
            problem: String::new(),
            version: None,
            release: &crate::decomp::RELEASES[0],
        };
        let err = play_target(&g).unwrap_err().to_string();
        assert!(err.contains("Dolphin can't start this folder"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn the_emulator_setting() {
        let base = temp_dir("setting");
        let cfg_path = base.join("config.json");
        let no_candidates: Vec<PathBuf> = Vec::new();

        let cfg = config::load_config_at(&cfg_path);
        assert_eq!(emulator_in(&cfg, &no_candidates), None);
        let disc = base.join("x.iso");
        let err = play_command_in(&disc_game(&disc), &cfg, &no_candidates)
            .unwrap_err()
            .to_string();
        assert!(err.contains("set its path"), "{err}");

        let folder = base.join("Project Rio");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("Project Rio.exe"), b"").unwrap();
        // the folder holding it is enough
        let st =
            set_emulator_at(&cfg_path, Some(folder.to_str().unwrap()), &no_candidates).unwrap();
        assert!(st.exists && st.configured);
        assert!(st.path.as_ref().unwrap().ends_with("Project Rio.exe"));

        let cfg = config::load_config_at(&cfg_path);
        let cmd = play_command_in(&disc_game(&disc), &cfg, &no_candidates).unwrap();
        assert!(cmd.exe.ends_with("Project Rio.exe"));
        assert_eq!(cmd.target, disc);

        let missing = base.join("nothing.exe");
        assert!(
            set_emulator_at(&cfg_path, Some(missing.to_str().unwrap()), &no_candidates).is_err()
        );
        let empty_folder = base.join("empty");
        fs::create_dir_all(&empty_folder).unwrap();
        let err = set_emulator_at(
            &cfg_path,
            Some(empty_folder.to_str().unwrap()),
            &no_candidates,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.starts_with("no Dolphin.exe or Project Rio.exe in "),
            "{err}"
        );

        let cleared = set_emulator_at(&cfg_path, Some(""), &no_candidates).unwrap();
        assert!(!cleared.configured);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_usual_install_is_found_when_nothing_is_configured() {
        let base = temp_dir("usual");
        let cfg_path = base.join("config.json");
        let installed = base.join("Dolphin.exe");
        fs::write(&installed, b"").unwrap();
        let candidates = vec![base.join("not-there.exe"), installed.clone()];
        let cfg = config::load_config_at(&cfg_path);
        let state = emulator_state_in(&cfg, &candidates);
        assert_eq!(state.path.as_deref(), Some(installed.as_path()));
        assert!(state.exists);
        assert!(!state.configured);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn build_runs_the_checkouts_build_and_reports_its_output() {
        let Some(_py) = python_or_skip() else { return };
        let base = temp_dir("build-ok");
        let g = checkout(
            &base,
            "import pathlib\nprint('[1/2] compiling')\n\
             pathlib.Path('build/GYQE01').mkdir(parents=True)\n\
             pathlib.Path('build/GYQE01/mssb.iso').write_bytes(b'x' * 8)\n",
        );
        let mut lines = Vec::new();
        let built = build_project(&g, |l| lines.push(l.to_string())).unwrap();
        assert_eq!(lines, vec!["[1/2] compiling".to_string()]);
        assert_eq!(built.size, Some(8));
        assert_eq!(
            built.iso,
            g.project_root().unwrap().join("build/GYQE01/mssb.iso")
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn build_failure_keeps_the_output_and_reports_the_exit_code() {
        let Some(_py) = python_or_skip() else { return };
        let base = temp_dir("build-bad");
        let g = checkout(
            &base,
            "import sys\nprint('src/x.c:3: error')\nsys.exit(2)\n",
        );
        let mut lines = Vec::new();
        let err = build_project(&g, |l| lines.push(l.to_string()))
            .unwrap_err()
            .to_string();
        assert!(err.contains("exit code 2"), "{err}");
        assert_eq!(lines, vec!["src/x.c:3: error".to_string()]);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn build_merges_stderr_into_the_output() {
        let Some(_py) = python_or_skip() else { return };
        let base = temp_dir("build-stderr");
        let g = checkout(
            &base,
            "import sys\nprint('to out')\nprint('to err', file=sys.stderr)\n",
        );
        let mut lines = Vec::new();
        // no ISO is written, so the build reports no size
        let built = build_project(&g, |l| lines.push(l.to_string())).unwrap();
        assert_eq!(built.size, None);
        assert_eq!(lines, vec!["to out".to_string(), "to err".to_string()]);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn only_a_checkout_builds() {
        let base = temp_dir("only-checkout");
        let disc = base.join("x.iso");
        let err = build_project(&disc_game(&disc), |_| {})
            .unwrap_err()
            .to_string();
        assert!(err.contains("only a decomp folder"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn python_is_found_on_path_and_the_store_stub_is_skipped() {
        let store = PathBuf::from(r"C:\Users\x\AppData\Local\Microsoft\WindowsApps\python.exe");
        let launcher = PathBuf::from(r"C:\Windows\py.exe");
        let py = python_command_with(|n| match n {
            "python" => Some(store.clone()),
            "py" => Some(launcher.clone()),
            _ => None,
        })
        .unwrap();
        // the Store stub is skipped; the py launcher is used with -3
        assert_eq!(
            py,
            PythonCommand {
                program: PathBuf::from("py"),
                args: vec!["-3"]
            }
        );

        let real = PathBuf::from(r"C:\Python313\python.exe");
        let py = python_command_with(|n| (n == "python").then(|| real.clone())).unwrap();
        assert_eq!(py.program, real);
        assert!(py.args.is_empty());

        let err = python_command_with(|_| None).unwrap_err().to_string();
        assert!(err.contains("needs Python"), "{err}");
    }

    #[test]
    fn exit_code_is_the_code() {
        let Some(py) = python_or_skip() else { return };
        let status = Command::new(&py.program)
            .args(&py.args)
            .args(["-c", "import sys; sys.exit(3)"])
            .status()
            .unwrap();
        assert_eq!(exit_code(&status), 3);
    }
}
