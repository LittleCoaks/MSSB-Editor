"""The index, the catalog and per-entry information."""
from __future__ import annotations

import json

from ... import presets, structview, text
from ...paths import EXTRACT_DIR
from .. import HttpError, Request, router


def entry_summary(e, st=None) -> dict:
    return {"path": st.paths.get(e.id, "") if st else "",
            "id": e.id, "offset": e.offset, "disc_size": e.disc_size, "size": e.size,
            "compressed": e.compressed, "lookback_bits": e.lookback_bits, "repeat_bits": e.repeat_bits,
            "kind": e.kind, "ntex": e.ntex, "nsec": e.nsec, "naud": e.naud, "thumb": e.thumb,
            "module": e.module, "symbol": e.symbol, "archive": e.archive, "name": e.name, "refs": e.refs,
            "label": e.label, "names": e.names, "known": e.known, "twin": e.twin, "tag": e.tag, "category": e.category}


def entry_detail(store, e) -> dict:
    d = entry_summary(e, store)
    fi = store.info(e)
    d["file_kind"] = fi.kind
    d["hvqm4"] = fi.hvqm4
    d["sections"] = [{"index": s.index, "offset": s.offset, "size": s.size, "kind": s.kind,
                      "magic": s.magic, "ntex": len(s.textures)} for s in fi.sections]
    d["textures"] = [{"n": n, "section": sec.index if sec else None, "index": t.index, "width": t.width,
                      "height": t.height, "fmt": t.fmt_name, "mips": t.mips, "offset": t.abs_data_offset,
                      "size": t.data_size, "tlut": t.tlut_count, "flags": t.flags.hex()}
                     for n, (sec, t) in enumerate(fi.all_textures())]
    d["audio"] = fi.audio
    d["sfx"] = fi.sfx
    d["songs"] = fi.songs
    d["group"] = fi.group
    d["text"] = fi.text
    d["roster"] = fi.roster
    d["models"] = store.models(e) if fi.kind == "container" else []
    d["banks"] = store.banks(e) if d["models"] else []
    d["parts"] = sorted({p["name"] for p in store.parts(e)}) if d["models"] else []
    d["variants"] = store.variants(e) if d["models"] else []
    d["file_name"] = store.file_name(e)
    d["dolphin_names"] = store.dolphin_names(e) if d["textures"] else []
    return d


@router.get(r"/api/index")
def get_index(req: Request):
    st = req.ctx.store
    if st is None:
        return req.json({"meta": {}, "archive": None, "archive_size": 0, "entries": [],
                         "error": req.ctx.store_error or "no game selected"})
    doc = json.loads(st.index_path.read_text(encoding="utf-8")) if st.index_path.exists() else {}
    arc_name = str(st.archive.path) if st.archive else str(st.game.files_dir)
    arc_size = st.archive.size if st.archive else doc.get("meta", {}).get("archive_size", 0)
    req.json({"meta": doc.get("meta", {}), "archive": arc_name, "archive_size": arc_size,
              "extract_dir": str(EXTRACT_DIR), "entries": [entry_summary(e, st) for e in st.entries]})


@router.get(r"/api/catalog")
def get_catalog(req: Request):
    req.ctx.require_store()
    req.json(req.ctx.catalog())


@router.get(r"/api/modified")
def get_modified(req: Request):
    req.json({"ids": req.ctx.require_store().modified_ids()})


@router.get(r"/api/entry/(?P<eid>\d+)")
def get_entry(req: Request, eid: str):
    st = req.ctx.require_store()
    req.json(entry_detail(st, st.get(eid)))


@router.get(r"/api/entry/(?P<eid>\d+)/hex")
def get_hex(req: Request, eid: str):
    st = req.ctx.require_store()
    e = st.get(eid)
    data = st.raw(e) if req.flag("raw") else st.data(e)
    off = int(req.q("offset", "0"), 0)
    ln = min(int(req.q("length", "4096"), 0), 65536)
    req.json({"offset": off, "total": len(data), "hex": data[off:off + ln].hex()})


@router.get(r"/api/entry/(?P<eid>\d+)/data")
def get_data(req: Request, eid: str):
    st = req.ctx.require_store()
    e = st.get(eid)
    req.bytes(st.data(e), "application/octet-stream", st.file_name(e))


@router.get(r"/api/entry/(?P<eid>\d+)/raw")
def get_raw(req: Request, eid: str):
    st = req.ctx.require_store()
    e = st.get(eid)
    req.bytes(st.raw(e), "application/octet-stream", st.file_name(e, "lz" if e.compressed else "bin"))


@router.get(r"/api/entry/(?P<eid>\d+)/section/(?P<n>\d+)")
def get_section(req: Request, eid: str, n: str):
    st = req.ctx.require_store()
    e = st.get(eid)
    s = st.info(e).sections[int(n)]
    req.bytes(st.data(e)[s.offset:s.offset + s.size], "application/octet-stream",
              f"{st.file_name(e).rsplit('.', 1)[0]}_sec{s.index}.bin")


@router.get(r"/api/entry/(?P<eid>\d+)/extract")
def get_extract(req: Request, eid: str):
    st = req.ctx.require_store()
    e = st.get(eid)
    paths = st.extract(e, EXTRACT_DIR, raw=req.flag("raw"), png=req.flag("png"), wav=req.flag("wav"),
                       model=req.q("model") or None, dolphin_pack=req.flag("dolphin"), sf2=req.flag("sf2"))
    req.json({"written": [str(p) for p in paths], "dolphin_pack": str(EXTRACT_DIR / "dolphin" / st.dolphin_id)})


@router.get(r"/api/entry/(?P<eid>\d+)/textures\.zip")
def get_textures_zip(req: Request, eid: str):
    st = req.ctx.require_store()
    e = st.get(eid)
    dolphin_names = not req.flag("plain")
    stem = st.file_name(e).rsplit(".", 1)[0]
    req.bytes(st.textures_zip(e, dolphin_names), "application/zip", f"{stem}_{'dolphin' if dolphin_names else 'textures'}.zip")


@router.get(r"/api/entry/(?P<eid>\d+)/text(?:\.json)?")
def get_text(req: Request, eid: str):
    st = req.ctx.require_store()
    e = st.get(eid)
    data = st.data(e)
    if not text.is_table(data):
        raise HttpError(400, "not a text string table")
    font = st.font()
    req.json({"count": len(text.codes_of(data)), "strings": text.strings(data), "font": font is not None,
              "colours": font.metrics.colour_css() if font else []})


@router.get(r"/api/entry/(?P<eid>\d+)/text/(?P<n>\d+)\.png")
def get_text_png(req: Request, eid: str, n: str):
    st = req.ctx.require_store()
    e = st.get(eid)
    style = int(req.q("style", "0"))
    colour = int(req.q("colour", "ffffffff"), 16)
    try:
        png = st.text_png(e, int(n), style if 0 <= style <= 3 else 0, colour)
    except (ValueError, IndexError) as ex:
        raise HttpError(404, str(ex))
    req.bytes(png, "image/png", cache="max-age=3600")


@router.get(r"/api/text/search")
def get_text_search(req: Request):
    st = req.ctx.require_store()
    q = (req.q("q") or "").strip()
    if len(q) < 2:
        raise HttpError(400, "q must be at least 2 characters")
    req.json({"q": q, "matches": st.text_search(q)})


@router.get(r"/api/entry/(?P<eid>\d+)/text\.txt")
def get_text_txt(req: Request, eid: str):
    st = req.ctx.require_store()
    e = st.get(eid)
    data = st.data(e)
    if not text.is_table(data):
        raise HttpError(400, "not a text string table")
    req.bytes(text.as_text(data).encode("utf-8"), "text/plain; charset=utf-8",
              f"{st.file_name(e).rsplit('.', 1)[0]}_strings.txt", inline=not req.flag("download"))


@router.get(r"/api/entry/(?P<eid>\d+)/roster(?:\.json)?")
def get_roster(req: Request, eid: str):
    st = req.ctx.require_store()
    e = st.get(eid)
    data = st.data(e)
    if not presets.is_roster(data):
        raise HttpError(400, "not a preset roster file")
    req.json(presets.parse(data))


@router.get(r"/api/entry/(?P<eid>\d+)/struct(?:\.json)?")
def get_struct(req: Request, eid: str):
    st = req.ctx.require_store()
    e = st.get(eid)
    data = st.data(e)
    d = structview.describe(data)
    stride = int(req.q("stride", "0"), 0)
    if stride and stride % 4 == 0:
        d["stride"] = stride
        d["columns"] = structview.column_kinds(data, stride)
    req.json(d)
