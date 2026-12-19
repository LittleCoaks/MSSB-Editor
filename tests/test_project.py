"""An mssb-mods checkout opened as a project: edits are files in assets/."""
import hashlib

import pytest

from zzzzdat.descriptors import Entry
from zzzzdat.disc import Game
from zzzzdat.project import Project, ProjectError

STADIUM = b"stadium" * 100
MODEL = b"model" * 20


def sha(b: bytes) -> str:
    return hashlib.sha1(b).hexdigest()


@pytest.fixture
def checkout(tmp_path):
    root = tmp_path / "mssb-mods"
    (root / "config" / "GYQE01").mkdir(parents=True)
    (root / "build.py").write_text("", encoding="utf-8")
    # path offset disc_size flags_size lookback repeat slot rel
    (root / "config" / "GYQE01" / "assets.txt").write_text(
        "stadium/a.dat 1000 400 400 0 0 800 0\n"
        "aram/char/b.dat 2000 80 80 0 0 80 1\n", encoding="utf-8")
    orig = root / "orig" / "GYQE01"
    (orig / "sys").mkdir(parents=True)
    (orig / "sys" / "boot.bin").write_bytes(b"GYQE01".ljust(0x440, b"\0"))
    (orig / "assets.sha1").write_text(f"{sha(STADIUM)} stadium/a.dat\n{sha(MODEL)} aram/char/b.dat\n",
                                      encoding="utf-8")
    for path, data in (("stadium/a.dat", STADIUM), ("aram/char/b.dat", MODEL)):
        p = root / "assets" / path
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(data)
    return root


def entries():
    return [Entry(1, 0x1000, len(STADIUM), 0x400, 0, 0, 0), Entry(2, 0x2000, len(MODEL), 0x80, 0, 0, 0),
            Entry(3, 0x3000, 0x10, 0x10, 0, 0, 0)]


def test_a_checkout_is_a_project(checkout):
    g = Game.detect(checkout)
    assert g.project and g.ok and g.writable and g.version.key == "GYQE01"
    assert g.files_dir == checkout / "assets"


def test_a_checkout_without_assets_says_how_to_extract(tmp_path, checkout):
    (checkout / "orig" / "GYQE01" / "assets.sha1").unlink()
    assert "build.py --disc" in Game.detect(checkout).problem


def test_replace_and_restore(checkout):
    a, b, c = entries()
    proj = Project(Game.detect(checkout), {1: "stadium/a.dat", 2: "aram/char/b.dat", 3: "unreferenced/x"})
    assert proj.modified_ids() == []
    r = proj.replace(a, b"new stadium")
    assert r["path"] == "assets/stadium/a.dat"
    assert (checkout / "assets" / "stadium" / "a.dat").read_bytes() == b"new stadium"
    assert proj.modified_ids() == [1]
    proj.replace(a, b"newer")   # the backup keeps the original, not the first edit
    proj.restore(a)
    assert (checkout / "assets" / "stadium" / "a.dat").read_bytes() == STADIUM
    assert proj.modified_ids() == []
    with pytest.raises(ProjectError):   # not one of the checkout's assets
        proj.replace(c, b"x")


def test_aram_files_cannot_grow(checkout):
    a, b, c = entries()
    proj = Project(Game.detect(checkout), {1: "stadium/a.dat", 2: "aram/char/b.dat"})
    proj.replace(b, b"m" * 0x80)          # fills its place exactly
    with pytest.raises(ProjectError, match="ARAM"):
        proj.replace(b, b"m" * 0x81)
    proj.replace(a, b"s" * 0x1000)        # outside the chunk files may grow
