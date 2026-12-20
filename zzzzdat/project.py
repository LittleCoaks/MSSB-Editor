"""Editing an mssb-mods checkout: edits are files in its assets/ folder.

mssb-mods (the decomp's C source rebuilt into an ISO) extracts the game's
data from the user's disc into `assets/`: the files of ZZZZ.dat decompressed
under mssb-dtk's names (`stadium/mario_stadium.dat`), and the disc's other
files. Its build packs whatever differs from the original back into ZZZZ.dat
and rewrites the records that point at it. So in a checkout the editor never
touches an archive or an executable: replacing a file writes the new
contents to `assets/<path>`, and that is the whole edit. The next
`python build.py` puts it in the ISO.

What the original is comes from mssb-mods itself: `orig/GYQE01/assets.sha1`
holds the SHA-1 of every extracted file as it came off the disc. A file whose
hash differs is modified. Before the first replacement of an untouched file
the editor copies it to `orig/GYQE01/editor_backup/` (ignored by git, like
the rest of orig/), which is what *Restore* puts back.
"""
from __future__ import annotations

import hashlib
import os
import shutil
from pathlib import Path

from . import assetlist, lzss
from .descriptors import Entry
from .disc import GAME_ID, Game
from .edit import EditError

BACKUP_DIRNAME = "editor_backup"
# The game DMAs from ZZZZ.dat in 32-byte units; mssb-mods pads packed files so.
ALIGN = 32

# (path) -> (size, mtime_ns, sha1): files are hashed again only when they change
_hash_cache: dict[str, tuple[int, int, str]] = {}


class ProjectError(EditError):
    """Shown to the user like any other editing error."""


def editor_for(store):
    """What replaces and restores files: the project in a checkout, else the
    disc editor that patches ZZZZ.dat and the executables."""
    if store.game.project:
        return store.project
    from .edit import Editor
    return Editor(store.game)


def _sha1_file(p: Path) -> str:
    st = p.stat()
    key = str(p)
    hit = _hash_cache.get(key)
    if hit and hit[0] == st.st_size and hit[1] == st.st_mtime_ns:
        return hit[2]
    h = hashlib.sha1(p.read_bytes()).hexdigest()
    _hash_cache[key] = (st.st_size, st.st_mtime_ns, h)
    return h


class Project:
    """An mssb-mods checkout, opened for editing."""

    def __init__(self, game: Game, paths: dict[int, str]):
        if not game.project or not game.project_root:
            raise ProjectError("not an mssb-mods checkout")
        self.game = game
        self.root = game.project_root
        self.assets = self.root / "assets"
        self.orig = self.root / "orig" / GAME_ID
        self.backup_dir = self.orig / BACKUP_DIRNAME
        self.paths = paths
        self.original = self._load_hashes()
        # the checkout's own list: it is what its build packs by
        own = self.root / "config" / GAME_ID / "assets.txt"
        self.slots = {f.path: f for f in assetlist.parse(own.read_text(encoding="utf-8"))}

    def _load_hashes(self) -> dict[str, str]:
        p = self.orig / "assets.sha1"
        out = {}
        for line in p.read_text(encoding="utf-8").splitlines():
            sha, _, path = line.partition(" ")
            if path:
                out[path] = sha
        return out

    # ------------------------------------------------------------ lookup --
    def path_of(self, e: Entry) -> str | None:
        """The entry's file under assets/, or None if mssb-mods doesn't extract it."""
        p = self.paths.get(e.id)
        return p if p in self.original else None

    def file_of(self, e: Entry) -> Path:
        p = self.path_of(e)
        if p is None:
            raise ProjectError("this file isn't one of the checkout's assets: nothing in the game's code "
                               "loads it by a record, so mssb-mods leaves it inside ZZZZ.dat")
        return self.assets / p

    def is_modified(self, e: Entry) -> bool:
        p = self.path_of(e)
        return p is not None and _is_changed(self.assets / p, self.original[p])

    def modified_ids(self) -> list[int]:
        return sorted(e_id for e_id, p in self.paths.items()
                      if p in self.original and _is_changed(self.assets / p, self.original[p]))

    # ------------------------------------------------------------- edits --
    def replace(self, e: Entry, new_data: bytes) -> dict:
        path = self.path_of(e)
        dst = self.file_of(e)
        self._check_fits(e, path, new_data)
        self._backup(path, dst)
        tmp = dst.with_name(dst.name + ".tmp")
        tmp.write_bytes(new_data)
        os.replace(tmp, dst)
        e.size = len(new_data)
        return {"ok": True, "path": f"assets/{path}", "size": len(new_data),
                "note": "Saved to the checkout's assets/. Run `python build.py` there to put it in the ISO."}

    def restore(self, e: Entry) -> None:
        path = self.path_of(e)
        dst = self.file_of(e)
        b = self.backup_dir / path
        if b.exists() and _sha1_file(b) == self.original[path]:
            tmp = dst.with_name(dst.name + ".tmp")
            shutil.copyfile(b, tmp)
            os.replace(tmp, dst)
        else:
            raise ProjectError(f"no original copy of {path} was kept. Delete assets/{path} and run "
                               "`python build.py --disc <your disc image>` in the checkout: it extracts it again")
        e.size = dst.stat().st_size

    def _backup(self, path: str, dst: Path) -> None:
        """Keep the original before the first change (only if it still is the original)."""
        b = self.backup_dir / path
        if b.exists() or not dst.exists() or _sha1_file(dst) != self.original[path]:
            return
        b.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(dst, b)

    def _check_fits(self, e: Entry, path: str, new_data: bytes) -> None:
        """Files inside the ARAM chunk can't move (the game loads the chunk
        whole), so mssb-mods' build refuses one that outgrows its place; say
        so now rather than at the build."""
        f = self.slots.get(path)
        if not f or not f.rel:
            return
        packed = lzss.compress(new_data, e.lookback_bits, e.repeat_bits) if e.compressed else bytes(new_data)
        size = -(-len(packed) // ALIGN) * ALIGN
        if size > f.slot:
            raise ProjectError(f"{path} is in the ARAM chunk the game loads whole, so it can't grow: it packs to "
                               f"{size} bytes and its place holds {f.slot}")


def _is_changed(f: Path, sha: str) -> bool:
    return not f.exists() or _sha1_file(f) != sha
