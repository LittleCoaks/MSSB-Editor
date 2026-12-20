"""Build and Play: what Play boots, the emulator setting, and running a checkout's build."""
import sys

import pytest

from zzzzdat import playtest
from zzzzdat.disc import Game
from zzzzdat.playtest import PlayError


@pytest.fixture
def config(monkeypatch):
    cfg = {}
    monkeypatch.setattr(playtest, "load_config", lambda: dict(cfg))
    monkeypatch.setattr(playtest, "save_config", lambda c: (cfg.clear(), cfg.update(c)))
    monkeypatch.setattr(playtest, "_usual_emulators", lambda: [])
    return cfg


def project(tmp_path, build_py="print('ok')"):
    root = tmp_path / "mssb-mods"
    (root / "assets").mkdir(parents=True)
    (root / "build.py").write_text(build_py, encoding="utf-8")
    return Game(root, layout="mssb-mods", files_dir=root / "assets")


def test_play_boots_what_each_kind_of_game_has(tmp_path):
    g = project(tmp_path)
    with pytest.raises(PlayError, match="Build first"):
        playtest.play_target(g)
    iso = g.project_root / "build" / "mssb-mod.iso"
    iso.parent.mkdir()
    iso.write_bytes(b"GYQE01")
    assert playtest.play_target(g) == iso

    disc = tmp_path / "game.iso"
    assert playtest.play_target(Game(disc, layout="iso", iso=disc)) == disc

    dump = tmp_path / "dump"
    (dump / "sys").mkdir(parents=True)
    (dump / "sys" / "main.dol").write_bytes(b"")
    g = Game(dump, layout="dolphin", files_dir=dump / "files", sys_dir=dump / "sys")
    assert playtest.play_target(g) == dump / "sys" / "main.dol"


def test_the_emulator_setting(tmp_path, config):
    assert playtest.emulator() is None
    with pytest.raises(PlayError, match="set its path"):
        playtest.play_command(Game(tmp_path / "x.iso", layout="iso", iso=tmp_path / "x.iso"))
    folder = tmp_path / "Project Rio"
    folder.mkdir()
    (folder / "Project Rio.exe").write_bytes(b"")
    st = playtest.set_emulator(str(folder))   # the folder holding it is enough
    assert st["exists"] and st["configured"] and st["path"].endswith("Project Rio.exe")
    disc = tmp_path / "x.iso"
    assert playtest.play_command(Game(disc, layout="iso", iso=disc))[1:] == ["-e", str(disc)]
    with pytest.raises(PlayError):
        playtest.set_emulator(str(tmp_path / "nothing.exe"))
    assert not playtest.set_emulator("")["configured"]


def test_build_runs_the_checkouts_build_and_reports_its_output(tmp_path):
    g = project(tmp_path, "import pathlib\nprint('[1/2] compiling')\n"
                          "pathlib.Path('build').mkdir()\npathlib.Path('build/mssb-mod.iso').write_bytes(b'x' * 8)\n")
    lines = []
    r = playtest.build_project(g, lines.append)
    assert lines == ["[1/2] compiling"] and r["size"] == 8

    g = project(tmp_path / "bad", "import sys\nprint('src/x.c:3: error')\nsys.exit(2)\n")
    lines = []
    with pytest.raises(PlayError, match="exit code 2"):
        playtest.build_project(g, lines.append)
    assert lines == ["src/x.c:3: error"]


def test_only_a_checkout_builds(tmp_path):
    disc = tmp_path / "x.iso"
    with pytest.raises(PlayError):
        playtest.build_project(Game(disc, layout="iso", iso=disc), print)


def test_the_packaged_editor_uses_the_python_on_path(monkeypatch):
    monkeypatch.setattr(playtest, "FROZEN", True)
    monkeypatch.setattr(playtest.shutil, "which",
                        lambda n: {"python": r"C:\Users\x\AppData\Local\Microsoft\WindowsApps\python.exe",
                                   "py": r"C:\Windows\py.exe"}.get(n))
    assert playtest.python_command() == ["py", "-3"]   # the Store stub is skipped
    monkeypatch.setattr(playtest.shutil, "which", lambda n: None)
    with pytest.raises(PlayError, match="needs Python"):
        playtest.python_command()
    monkeypatch.setattr(playtest, "FROZEN", False)
    assert playtest.python_command() == [sys.executable]
