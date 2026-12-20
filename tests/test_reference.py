"""The saved reference hashes (tools/reference.py) still match the Python
backend, for a sample of entries of every kind. Run the full comparison with
`python tools/reference.py --check`. Skipped unless the game is the retail
disc the reference was recorded from."""
from __future__ import annotations

import json
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

REF = ROOT / "tests" / "reference" / "GYQE01.json"


@pytest.fixture(scope="module")
def ref():
    return json.loads(REF.read_text())


def _sample(entries: dict, per_kind: int = 4) -> list[str]:
    by_kind: dict[str, list[str]] = {}
    for k, r in entries.items():
        by_kind.setdefault(r["kind"], []).append(k)
    out = []
    for ks in by_kind.values():
        step = max(1, len(ks) // per_kind)
        out += ks[::step][:per_kind]
    return out


def test_reference_file_is_well_formed(ref):
    import reference
    assert ref["format"] == reference.FORMAT
    assert ref["count"] == len(ref["entries"]) > 2500


@pytest.mark.game
def test_sample_matches(store, ref):
    import reference
    loc = store.game.file("ZZZZ.dat")
    with open(loc[0], "rb") as f:
        f.seek(loc[1])
        if reference.h(f.read(loc[2])) != ref["disc"]["ZZZZ.dat"]:
            pytest.skip("the game's ZZZZ.dat is not the retail one the reference was recorded from")
    bad = []
    for k in _sample(ref["entries"]):
        got = reference.entry_record(store, store.by_id[int(k)])
        if got != ref["entries"][k]:
            bad.append(k)
    assert not bad, f"entries differ from the reference: {bad} (python tools/reference.py --check shows how)"
