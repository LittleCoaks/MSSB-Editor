//! Checks textrender.rs and lzss.rs against outputs the Python backend saved
//! from the retail disc (textrender-vectors/make_vectors.py, outside the repo).
//! Gated on MSSB_VECTORS: the folder that script writes (skipped when unset).
//!
//! Layout under that folder: `textrender/` (font, tables, renders.json) and
//! `lzss/` (cases.json and the input files it names).

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use mssb_core::{lzss, text, textrender};
use serde_json::Value;
use sha1::{Digest, Sha1};

fn root() -> Option<PathBuf> {
    std::env::var_os("MSSB_VECTORS").map(PathBuf::from)
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).expect("read vector")).expect("parse vector JSON")
}

fn sha1_hex(parts: &[&[u8]]) -> String {
    let mut h = Sha1::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// sha1 of (w as u32 BE, h as u32 BE, RGBA pixels): what make_vectors.py hashes.
fn pixel_hash(w: usize, h: usize, rgba: &[u8]) -> String {
    sha1_hex(&[&(w as u32).to_be_bytes(), &(h as u32).to_be_bytes(), rgba])
}

fn u(v: &Value) -> u64 {
    v.as_u64().expect("unsigned number")
}

fn load_font(dir: &Path) -> textrender::Font {
    let font_dir = dir.join("font");
    let meta = read_json(&font_dir.join("font.json"));
    let image = |m: &Value| {
        let w = u(&m["w"]) as usize;
        let h = u(&m["h"]) as usize;
        let rgba = fs::read(font_dir.join(m["file"].as_str().unwrap())).expect("read page");
        assert_eq!(rgba.len(), w * h * 4, "page size");
        textrender::Image { w, h, rgba }
    };
    let pages: Vec<_> = meta["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(image)
        .collect();
    let icons: Vec<_> = meta["icons"]
        .as_array()
        .unwrap()
        .iter()
        .map(image)
        .collect();

    // the metrics as Metrics::find reads them from the DOL
    let dol = fs::read(font_dir.join("dol.bin")).expect("read dol");
    let found = textrender::Metrics::find(&dol)
        .expect("find")
        .expect("metrics present in the DOL");
    let want = read_json(&font_dir.join("metrics.json"));
    assert_eq!(serde_json::to_value(&found).unwrap(), want, "metrics");

    let bank0_id = meta["bank0"].as_u64().expect("bank0 id");
    let bank0 = text::codes_of(
        &fs::read(dir.join("tables").join(format!("{bank0_id}.bin"))).expect("read bank 0"),
    )
    .expect("codes of bank 0");
    let font = textrender::Font::from_bank0(pages, icons, found, &bank0).expect("font");

    let remap: Vec<u64> = font.remap.iter().map(|&c| c as u64).collect();
    let digits: Vec<u64> = font.digits.iter().map(|&c| c as u64).collect();
    let want_remap: Vec<u64> = meta["remap"].as_array().unwrap().iter().map(u).collect();
    let want_digits: Vec<u64> = meta["digits"].as_array().unwrap().iter().map(u).collect();
    assert_eq!(remap, want_remap, "remap");
    assert_eq!(digits, want_digits, "digits");
    assert_eq!(u64::from(font.base), u(&meta["base"]), "base");
    font
}

#[test]
fn font_vectors() {
    let Some(r) = root() else { return };
    let font = load_font(&r.join("textrender"));
    assert_eq!(font.pages.len(), 4);
    assert_eq!(font.icons.len(), 9);
    assert!(!font.remap.is_empty());
}

#[test]
fn text_render_vectors() {
    let Some(r) = root() else { return };
    let dir = r.join("textrender");
    let font = load_font(&dir);
    let renders = read_json(&dir.join("renders.json"));
    let mut tables = 0;
    let mut strings = 0;
    let mut checked = 0;
    for t in renders["tables"].as_array().unwrap() {
        let id = u(&t["id"]);
        let data = fs::read(dir.join("tables").join(format!("{id}.bin"))).expect("read table");
        let codes = text::codes_of(&data).expect("codes_of");
        assert_eq!(
            codes.len() as u64,
            u(&t["strings"]),
            "string count of table {id}"
        );
        tables += 1;
        strings += codes.len();
        for row in t["renders"].as_array().unwrap() {
            let r: Vec<&Value> = row.as_array().unwrap().iter().collect();
            let n = u(r[0]) as usize;
            let style = u(r[1]) as usize;
            let colour = u(r[2]) as u32;
            let (w, h) = (u(r[3]) as usize, u(r[4]) as usize);
            let want = r[5].as_str().unwrap();
            let img = textrender::render(&font, &codes[n], style, colour, textrender::PAD)
                .expect("render");
            let ctx = format!("table {id} string {n} style {style} colour {colour:#x}");
            assert_eq!((img.w, img.h), (w, h), "size: {ctx}");
            assert_eq!(pixel_hash(img.w, img.h, &img.rgba), want, "pixels: {ctx}");
            // the PNG path: encode, decode again, same pixels
            let png_bytes = img.png().expect("png");
            let mut reader = png::Decoder::new(Cursor::new(&png_bytes))
                .read_info()
                .expect("png header");
            let mut buf = vec![0; reader.output_buffer_size().expect("png buffer size")];
            let info = reader.next_frame(&mut buf).expect("png frame");
            assert_eq!(
                (info.width as usize, info.height as usize),
                (w, h),
                "png size: {ctx}"
            );
            assert_eq!(
                pixel_hash(w, h, &buf[..info.buffer_size()]),
                want,
                "png pixels: {ctx}"
            );
            checked += 1;
        }
    }
    eprintln!("textrender: {tables} tables, {strings} strings, {checked} renders match");
    assert!(checked > 0);
}

#[test]
fn lzss_decompress_ex_vectors() {
    let Some(r) = root() else { return };
    let dir = r.join("lzss");
    let cases = read_json(&dir.join("cases.json"));
    let list = cases["decompress"].as_array().unwrap();
    let mut checked = 0;
    let mut errors = 0;
    for c in list {
        let data = fs::read(dir.join(c["file"].as_str().unwrap())).expect("read input");
        let lb = u(&c["lb"]) as u32;
        let rb = u(&c["rb"]) as u32;
        let out_size = c["out_size"].as_u64().map(|v| v as usize);
        let max_out = u(&c["max_out"]) as usize;
        let tolerant = c["tolerant"].as_bool().unwrap();
        let got = lzss::decompress_ex(&data, lb, rb, out_size, max_out, tolerant);
        let expect = &c["expect"];
        let ctx = format!("{} {} lb {lb} rb {rb}", c["file"], c["kind"]);
        if expect.get("error").is_some() {
            assert!(got.is_err(), "expected an error: {ctx}");
            errors += 1;
        } else {
            let (out, used) = got.unwrap_or_else(|e| panic!("unexpected error {e}: {ctx}"));
            assert_eq!(out.len() as u64, u(&expect["len"]), "length: {ctx}");
            assert_eq!(used as u64, u(&expect["used"]), "consumed: {ctx}");
            assert_eq!(
                sha1_hex(&[&out]),
                expect["sha1"].as_str().unwrap(),
                "output: {ctx}"
            );
        }
        checked += 1;
    }
    eprintln!("lzss decompress_ex: {checked} cases match ({errors} expected errors)");
    assert!(checked > 0);
}

#[test]
fn lzss_compress_vectors() {
    let Some(r) = root() else { return };
    let dir = r.join("lzss");
    let cases = read_json(&dir.join("cases.json"));
    let list = cases["compress"].as_array().unwrap();
    for c in list {
        let raw = fs::read(dir.join(c["raw"].as_str().unwrap())).expect("read input");
        let lb = u(&c["lb"]) as u32;
        let rb = u(&c["rb"]) as u32;
        let align = u(&c["align"]) as usize;
        let out = lzss::compress_lazy(&raw, lb, rb, align);
        let ctx = format!("{} lb {lb} rb {rb} align {align}", c["raw"]);
        assert_eq!(out.len() as u64, u(&c["len"]), "length: {ctx}");
        assert_eq!(
            sha1_hex(&[&out]),
            c["sha1"].as_str().unwrap(),
            "bytes: {ctx}"
        );
    }
    eprintln!("lzss compress_lazy: {} cases match", list.len());
}
