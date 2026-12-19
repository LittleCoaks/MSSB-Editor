"""mssb-dtk's list of the files in ZZZZ.dat, which decides their names.

mssb-dtk (the decompilation) owns the names of the game's asset files: its
`config/GYQE01/assets.txt` gives each file the game loads by a record a path
such as `stadium/mario_stadium.dat` or `aram/char/mario/model.dat`, and the C
source refers to the file by a macro made from that path. mssb-mods extracts
the files into an `assets/` folder under the same paths. The editor ships a
copy (`index/assets_GYQE01.txt`; refresh it with `python
tools/update_asset_list.py`) and shows the same tree.

Each line: `path offset disc_size flags_size lookback repeat slot rel
[original]`, numbers in hex where prefixed 0x. Only the American build
(GYQE01) has a list; the other builds borrow its names through
`names.asset_paths`.
"""
from __future__ import annotations

from dataclasses import dataclass
from functools import lru_cache
from pathlib import Path

from .paths import INDEX_DIR

LIST_VERSION = "GYQE01"


@dataclass(frozen=True)
class ListedFile:
    path: str
    offset: int
    disc_size: int
    flags_size: int
    slot: int        # bytes it may take in place
    rel: bool        # inside the ARAM chunk (its record is chunk-relative)
    original: str    # the file name embedded in it, or ""


def list_path(version: str = LIST_VERSION) -> Path:
    return INDEX_DIR / f"assets_{version}.txt"


def parse(text: str) -> list[ListedFile]:
    out = []
    for n, line in enumerate(text.splitlines(), 1):
        f = line.split()
        if not f or f[0].startswith("#") or f[0] == "aram_chunk":
            continue
        if len(f) < 8:
            raise ValueError(f"asset list line {n}: expected at least 8 columns")
        orig = f[8] if len(f) > 8 and f[8] != "-" else ""
        out.append(ListedFile(f[0], int(f[1], 16), int(f[2], 16), int(f[3], 16), int(f[6], 16), f[7] == "1", orig))
    return out


@lru_cache(maxsize=None)
def load(version: str = LIST_VERSION) -> tuple[ListedFile, ...]:
    """The list for `version`, or () when the editor has none for it."""
    p = list_path(version)
    if not p.exists():
        return ()
    return tuple(parse(p.read_text(encoding="utf-8")))


def by_offset(version: str = LIST_VERSION) -> dict[int, ListedFile]:
    return {f.offset: f for f in load(version)}
