"""Record what the Python backend produces for every file of a disc, as hashes.

    python tools/reference.py [--game PATH] [--out tests/reference/GYQE01.json]
    python tools/reference.py --check        # compare against the saved file

The Rust rewrite is checked against this file: a module is ported when its
output hashes the same. Only hashes are written, so the file holds no game
data and can be committed.

What is hashed, per entry (each value is the first 16 hex digits of a SHA-1):

- `file`: the decompressed bytes.
- the index fields: kind, ntex, nsec, naud, label, names, category, path.
- `sections`: [index, kind, offset, size] for each container section.
- `textures`: [fmt, width, height, hash of the decoded RGBA8 pixels].
- `models`: per GeoPalette section, the parsed meshes (name, positions,
  normals, UVs, colours, and each draw's texture, wrap, overlay, matrix and
  triangles).
- `actors`: per section holding a skeleton, the bones.
- `banks`: per section holding an animation bank, its sequences and keys.
- `audio`: per stream, the PCM samples of its WAV.
- `text`: the decoded strings of a text table.

Floats are hashed as the bits of the value rounded to float32, so a port
that computes in f64 and stores f32 matches exactly. Everything is packed
little-endian in the order listed in `_pack`.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import struct
import sys
import time
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

FORMAT = 1   # bump when what is hashed changes


def h(b: bytes) -> str:
    return hashlib.sha1(b).hexdigest()[:16]


def _pack(v) -> bytes:
    """A canonical byte form: None, bool, int, float (as f32 bits), str,
    bytes, and sequences of those, each with a one-byte tag."""
    if v is None:
        return b"N"
    if isinstance(v, bool):
        return b"T" if v else b"F"
    if isinstance(v, int):
        return b"I" + struct.pack("<q", v)
    if isinstance(v, float):
        return b"f" + struct.pack("<f", v)
    if isinstance(v, str):
        e = v.encode("utf-8")
        return b"S" + struct.pack("<I", len(e)) + e
    if isinstance(v, (bytes, bytearray)):
        return b"B" + struct.pack("<I", len(v)) + bytes(v)
    if isinstance(v, (list, tuple)):
        return b"L" + struct.pack("<I", len(v)) + b"".join(_pack(x) for x in v)
    raise TypeError(f"cannot pack {type(v).__name__}")


def hv(v) -> str:
    return h(_pack(v))


def _model(m) -> list:
    return [[mm.name, mm.positions, mm.normals, mm.uvs, mm.colors,
             [[d.texture, d.wrap, d.overlay, d.matrix, d.tris] for d in mm.draws]]
            for mm in m.meshes]


def _bones(bones) -> list:
    return [[b.offset, b.id, b.parent, b.geo, b.inherit, b.scale, b.quat, b.trans] for b in bones]


def _bank(b) -> list:
    return [b.skipped, [[s.name, [[t.bone, t.duration, t.quat_step, t.trans_step,
                                   [[k.time, k.quat, k.trans, k.scale] for k in t.keys]]
                                  for t in s.tracks]] for s in b.sequences]]


def entry_record(store, e) -> dict:
    from zzzzdat import anim, c3, text

    rec: dict = {"kind": e.kind, "ntex": e.ntex, "nsec": e.nsec, "naud": e.naud,
                 "label": e.label, "names": e.names, "category": e.category,
                 "path": store.paths.get(e.id, "")}
    try:
        data = store.data(e)
    except Exception as ex:          # noqa: BLE001 - recorded, not hidden
        rec["error"] = f"data: {type(ex).__name__}"
        return rec
    rec["file"] = h(data)
    rec["size"] = len(data)
    try:
        fi = store.info(e)
    except Exception as ex:          # noqa: BLE001
        rec["error"] = f"info: {type(ex).__name__}"
        return rec
    if fi.sections:
        rec["sections"] = [[s.index, s.kind, s.offset, s.size] for s in fi.sections]
    texs = fi.all_textures()
    if texs:
        out = []
        for _, t in texs:
            try:
                out.append([t.fmt, t.width, t.height, h(bytes(t.decode_rgba(data)))])
            except Exception as ex:  # noqa: BLE001
                out.append([t.fmt, t.width, t.height, f"error: {type(ex).__name__}"])
        rec["textures"] = out

    bases = [(None, 0)] + [(s.index, s.offset) for s in fi.sections]
    models, actors, banks = {}, {}, {}
    for idx, base in bases:
        key = "file" if idx is None else str(idx)
        if idx is not None and fi.sections[idx].kind == "geopalette":
            try:
                m = c3.parse_geopalette(data, base)
                if m and m.triangle_count:
                    models[key] = hv(_model(m))
            except Exception as ex:  # noqa: BLE001
                models[key] = f"error: {type(ex).__name__}"
        if c3.is_actor(data, base):
            try:
                a = c3.parse_actor(data, base)
                if a:
                    actors[key] = hv(_bones(a))
            except Exception as ex:  # noqa: BLE001
                actors[key] = f"error: {type(ex).__name__}"
        if anim.is_bank(data, base):
            try:
                b = anim.parse_bank(data, base)
                if b:
                    banks[key] = hv(_bank(b))
            except Exception as ex:  # noqa: BLE001
                banks[key] = f"error: {type(ex).__name__}"
    if models:
        rec["models"] = models
    if actors:
        rec["actors"] = actors
    if banks:
        rec["banks"] = banks

    if fi.audio:
        out = []
        for n in range(len(fi.audio)):
            try:
                out.append(h(store.wav(e, n)[44:]))
            except Exception as ex:  # noqa: BLE001
                out.append(f"error: {type(ex).__name__}")
        rec["audio"] = out
    if fi.text:
        rec["text"] = hv([[text.plain(c), c] for c in text.codes_of(data)])
    store.forget_memory(e)
    return rec


def record(game: str | None) -> dict:
    if game:
        os.environ["MSSB_GAME"] = game
    from zzzzdat.store import Store

    store = Store()
    g = store.game
    disc = {"version": store.version.key, "header": h(g.disc_header())}
    loc = g.file("ZZZZ.dat")
    if loc:
        p, off, size = loc
        with open(p, "rb") as f:
            f.seek(off)
            disc["ZZZZ.dat"] = h(f.read(size))
    ids = [e.id for e in store.entries]
    entries = {}
    t0 = time.time()
    jobs = max(1, min(8, (os.cpu_count() or 2) - 1))
    chunks = [ids[i::jobs * 4] for i in range(jobs * 4)]
    with ProcessPoolExecutor(jobs, initializer=_init_worker) as pool:
        for done, part in enumerate(pool.map(_work, chunks), 1):
            entries.update(part)
            print(f"  {done}/{len(chunks)} chunks  {time.time() - t0:.0f}s", file=sys.stderr)
    entries = {k: entries[k] for k in sorted(entries, key=int)}
    return {"format": FORMAT, "disc": disc, "count": len(entries), "entries": entries}


_store = None


def _init_worker() -> None:
    global _store
    from zzzzdat.store import Store
    _store = Store()


def _work(ids: list[int]) -> dict:
    return {str(i): entry_record(_store, _store.by_id[i]) for i in ids}


def diff(old: dict, new: dict, limit: int = 40) -> list[str]:
    out = []
    if old.get("format") != new.get("format"):
        out.append(f"format {old.get('format')} -> {new.get('format')}")
    for k in sorted(set(old["entries"]) | set(new["entries"]), key=int):
        a, b = old["entries"].get(k), new["entries"].get(k)
        if a == b:
            continue
        if a is None or b is None:
            out.append(f"entry {k}: {'added' if a is None else 'removed'}")
            continue
        for f in sorted(set(a) | set(b)):
            if a.get(f) != b.get(f):
                out.append(f"entry {k} {f}: {str(a.get(f))[:60]} -> {str(b.get(f))[:60]}")
    return out[:limit] + ([f"... {len(out) - limit} more"] if len(out) > limit else [])


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--game", help="disc image or extracted folder (default: the configured game)")
    ap.add_argument("--out", type=Path, help="default tests/reference/<version>.json")
    ap.add_argument("--check", action="store_true", help="compare with the saved file instead of writing it")
    args = ap.parse_args()
    new = record(args.game)
    out = args.out or ROOT / "tests" / "reference" / f"{new['disc']['version']}.json"
    if args.check:
        old = json.loads(out.read_text())
        if old["disc"] != new["disc"]:
            print(f"different disc: {old['disc']} vs {new['disc']}")
            return 2
        d = diff(old, new)
        print("\n".join(d) if d else f"{new['count']} entries match {out.name}")
        return 1 if d else 0
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(new, indent=0, sort_keys=True, separators=(",", ":")) + "\n", newline="\n")
    print(f"wrote {out} ({new['count']} entries)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
