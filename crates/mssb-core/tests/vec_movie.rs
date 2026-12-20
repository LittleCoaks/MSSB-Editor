//! Movie and thumbnail vectors, written by movie-vectors/make_vectors.py from the
//! Python backend. The folder is named by `MSSB_VECTORS`; the test skips when it is unset.
//!
//! Movies (`movies/movie_<id>.h4m` + `.json`): the Rust decode of each movie must give
//! the same info.json text, the same file names, the same frame count and the same
//! audio WAV bytes. Frames are JPEG-encoded by a different encoder, so their sizes and
//! bytes differ. The test writes Rust's JPEGs of the sampled frames to `rust/`, and
//! movie-vectors/compare_movies.py decodes both sides and reports the pixel difference.
//!
//! Thumbnails (`thumbs.json`): the Rust thumbnail of each entry must decode to the
//! same RGBA pixels as the Python one.

use std::fs;
use std::path::PathBuf;

use mssb_core::{formats, image, movie, thumbs};
use serde_json::Value;
use sha1::{Digest, Sha1};

fn vectors() -> Option<PathBuf> {
    std::env::var_os("MSSB_VECTORS").map(PathBuf::from)
}

fn sha1_hex(data: &[u8]) -> String {
    Sha1::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn json_list(v: &Value) -> Vec<String> {
    v.as_array()
        .expect("list")
        .iter()
        .map(|x| x.as_str().expect("string").to_string())
        .collect()
}

#[test]
fn movies_match_the_python_cache() {
    let Some(dir) = vectors() else { return };
    let out = dir.join("rust");
    fs::create_dir_all(&out).unwrap();
    let mut checked = 0;
    let mut entries: Vec<_> = fs::read_dir(dir.join("movies"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    entries.sort();
    for path in entries {
        let rec: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let id = rec["id"].as_u64().unwrap();
        let h4m = fs::read(dir.join("movies").join(format!("movie_{id}.h4m"))).unwrap();
        let tmp = std::env::temp_dir().join(format!("mssb-vec-movie-{id}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let m =
            movie::decode_into(&tmp, &h4m, None).unwrap_or_else(|e| panic!("movie {id}: {e:#}"));

        let mut names: Vec<String> = fs::read_dir(&tmp)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, json_list(&rec["files"]), "movie {id}: file names");

        let info = fs::read_to_string(tmp.join("info.json")).unwrap();
        assert_eq!(info, rec["info"].as_str().unwrap(), "movie {id}: info.json");

        let wav = fs::read(tmp.join("audio.wav")).unwrap();
        assert_eq!(
            wav.len() as u64,
            rec["audio_bytes"].as_u64().unwrap(),
            "movie {id}: audio size"
        );
        assert_eq!(
            sha1_hex(&wav),
            rec["audio_sha1"].as_str().unwrap(),
            "movie {id}: audio bytes"
        );

        let frames = rec["frames"].as_u64().unwrap() as usize;
        assert_eq!(m.index.len(), frames, "movie {id}: frame count");

        for k in rec["samples"].as_array().unwrap() {
            let k = k.as_u64().unwrap() as usize;
            let jpg = m.frame(k).unwrap();
            assert_eq!(&jpg[..2], &[0xff, 0xd8], "movie {id} frame {k}: SOI");
            assert_eq!(
                &jpg[jpg.len() - 2..],
                &[0xff, 0xd9],
                "movie {id} frame {k}: EOI"
            );
            fs::write(out.join(format!("movie_{id}_{k}.jpg")), &jpg).unwrap();
        }
        fs::remove_dir_all(&tmp).unwrap();
        checked += 1;
    }
    assert!(checked > 0, "no movie vectors in {}", dir.display());
    println!("movie vectors: {checked} movies checked");
}

#[test]
fn thumbnails_match_the_python_pixels() {
    let Some(dir) = vectors() else { return };
    let recs: Vec<Value> =
        serde_json::from_str(&fs::read_to_string(dir.join("thumbs.json")).unwrap()).unwrap();
    assert!(!recs.is_empty(), "no thumbnail vectors");
    for r in &recs {
        let id = r["id"].as_u64().unwrap();
        let data = fs::read(dir.join(r["data"].as_str().unwrap())).unwrap();
        let info = formats::identify(&data).unwrap_or_else(|e| panic!("entry {id}: {e:#}"));
        assert_eq!(
            info.all_textures().len() as u64,
            r["ntex"].as_u64().unwrap(),
            "entry {id}: texture count"
        );
        let thumb = r["thumb"].as_u64().unwrap() as usize;
        let tex = thumbs::thumb_texture(&info, thumb).unwrap();
        let png =
            thumbs::make_thumb_png(&data, tex).unwrap_or_else(|e| panic!("entry {id}: {e:#}"));
        let (w, h, rgba) = image::read_png(&png).unwrap();
        assert_eq!(w as u64, r["w"].as_u64().unwrap(), "entry {id}: width");
        assert_eq!(h as u64, r["h"].as_u64().unwrap(), "entry {id}: height");
        assert_eq!(
            sha1_hex(&rgba),
            r["rgba_sha1"].as_str().unwrap(),
            "entry {id}: pixels"
        );
    }
    println!("thumbnail vectors: {} entries checked", recs.len());
}
