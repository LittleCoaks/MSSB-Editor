"""Refresh index/assets_GYQE01.txt, the editor's copy of mssb-dtk's asset list.

    python tools/update_asset_list.py                    # download from GitHub
    python tools/update_asset_list.py ../mssb-dtk        # copy from a checkout

mssb-dtk decides the names of the game's asset files; see zzzzdat/assetlist.py.
"""
from __future__ import annotations

import sys
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from zzzzdat import assetlist  # noqa: E402

URL = "https://raw.githubusercontent.com/ProjectRio/mssb-dtk/main/config/GYQE01/assets.txt"


def main() -> None:
    if len(sys.argv) > 1:
        src = Path(sys.argv[1]) / "config" / "GYQE01" / "assets.txt"
        text = src.read_text(encoding="utf-8")
        where = str(src)
    else:
        with urllib.request.urlopen(URL, timeout=30) as r:
            text = r.read().decode("utf-8")
        where = URL
    files = assetlist.parse(text)  # refuse a file that doesn't parse
    dest = assetlist.list_path()
    dest.write_text(text, encoding="utf-8", newline="\n")
    print(f"Wrote {dest.relative_to(ROOT)}: {len(files)} files, from {where}")


if __name__ == "__main__":
    main()
