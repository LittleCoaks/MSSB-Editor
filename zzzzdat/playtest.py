"""Building the game and starting it in Dolphin or Rio.

What *Build* means depends on the game that is open (see `Game`):

- an mssb-mods checkout (a project) is built by mssb-mods itself:
  `python build.py` in its root packs `assets/`, compiles the C source and
  writes `build/mssb-mod.iso`. The editor runs it and shows its output.
- a disc (an image or an extracted folder) has no build yet.

*Play* starts the emulator on the game: a project's built ISO, a disc image
as it is, or an extracted folder through its `sys/main.dol` (Dolphin boots an
extracted game from there, so a disc needs no build to be tested).

The emulator is Dolphin or Project Rio (a Dolphin fork with the same command
line). Its path is kept in config.json as "dolphin"; until one is set the
usual install places are tried.
"""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

from .disc import Game, load_config, save_config
from .paths import FROZEN

PROJECT_ISO = Path("build") / "mssb-mod.iso"
LOG_LINES = 400   # what a build job keeps of the output


class PlayError(Exception):
    pass


# ---------------------------------------------------------------- emulator --

def _usual_emulators() -> list[Path]:
    local = Path(os.environ.get("LOCALAPPDATA", ""))
    out = []
    for base in filter(None, (os.environ.get("ProgramFiles"), os.environ.get("ProgramFiles(x86)"))):
        out += [Path(base) / "Dolphin" / "Dolphin.exe", Path(base) / "Dolphin-x64" / "Dolphin.exe"]
    if local.parts:
        out.append(local / "Programs" / "Project Rio" / "Project Rio.exe")
    out += [Path("/Applications/Dolphin.app/Contents/MacOS/Dolphin")]
    for name in ("dolphin-emu", "Dolphin"):
        w = shutil.which(name)
        if w:
            out.append(Path(w))
    return out


def emulator() -> Path | None:
    """The configured Dolphin/Rio, else the first one found where it usually is."""
    set_ = load_config().get("dolphin")
    if set_:
        return Path(set_)
    return next((p for p in _usual_emulators() if p.is_file()), None)


def emulator_state() -> dict:
    cfg = load_config().get("dolphin")
    p = emulator()
    return {"path": str(p) if p else None, "configured": bool(cfg), "exists": bool(p and p.is_file())}


def set_emulator(path: str | None) -> dict:
    cfg = load_config()
    if path:
        p = Path(path).expanduser()
        if p.is_dir():   # a folder holding it is fine too
            found = [c for c in (p / "Dolphin.exe", p / "Project Rio.exe", p / "dolphin-emu") if c.is_file()]
            if not found:
                raise PlayError(f"no Dolphin.exe or Project Rio.exe in {p}")
            p = found[0]
        if not p.is_file():
            raise PlayError(f"{p} does not exist")
        cfg["dolphin"] = str(p.resolve())
    else:
        cfg.pop("dolphin", None)
    save_config(cfg)
    return emulator_state()


# -------------------------------------------------------------------- play --

def play_target(game: Game) -> Path:
    """What the emulator should boot for this game."""
    if game.project:
        iso = game.project_root / PROJECT_ISO
        if not iso.is_file():
            raise PlayError("this checkout hasn't been built yet: press Build first")
        return iso
    if game.layout == "iso" and game.iso:
        return game.iso
    dol = game.sys_dir / "main.dol" if game.sys_dir else None
    if game.layout == "dolphin" and dol and dol.is_file():
        return dol   # Dolphin boots the extracted folder around it
    if game.iso:
        return game.iso
    raise PlayError("Dolphin can't start this folder: it needs Dolphin's extracted layout (files/ and sys/) "
                    "or a disc image")


def play_command(game: Game) -> list[str]:
    exe = emulator()
    if not exe or not exe.is_file():
        raise PlayError("no Dolphin or Rio found: set its path on the Game page")
    return [str(exe), "-e", str(play_target(game))]


def play(game: Game) -> dict:
    cmd = play_command(game)
    flags = 0
    if sys.platform == "win32":
        flags = subprocess.DETACHED_PROCESS | subprocess.CREATE_NEW_PROCESS_GROUP
    proc = subprocess.Popen(cmd, cwd=Path(cmd[0]).parent, creationflags=flags, close_fds=True,
                            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return {"pid": proc.pid, "emulator": cmd[0], "target": cmd[2]}


# ------------------------------------------------------------------- build --

def python_command() -> list[str]:
    """A Python to run mssb-mods' build.py with. The packaged editor has none
    of its own to offer (sys.executable is the editor), so it uses the one on
    PATH, as a person in a terminal would."""
    if not FROZEN:
        return [sys.executable]
    for name in ("python", "python3"):
        w = shutil.which(name)
        if w and "WindowsApps" not in w:   # the Store's stub only opens the Store
            return [w]
    if shutil.which("py"):
        return ["py", "-3"]
    raise PlayError("building an mssb-mods checkout needs Python (python.org), on PATH")


def build_project(game: Game, log) -> dict:
    """Run `python build.py` in the checkout; `log(line)` gets each line of output."""
    if not game.project:
        raise PlayError("only an mssb-mods checkout can be built for now")
    root = game.project_root
    cmd = python_command() + ["build.py"]
    env = {**os.environ, "PYTHONUNBUFFERED": "1", "NINJA_STATUS": "[%f/%t] "}
    flags = subprocess.CREATE_NO_WINDOW if sys.platform == "win32" else 0
    proc = subprocess.Popen(cmd, cwd=root, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, creationflags=flags)
    assert proc.stdout
    for raw in proc.stdout:
        log(raw.decode("utf-8", "replace").rstrip())
    code = proc.wait()
    if code:
        raise PlayError(f"the build failed (exit code {code}); its output says why")
    iso = root / PROJECT_ISO
    return {"iso": str(iso), "size": iso.stat().st_size if iso.is_file() else None}
