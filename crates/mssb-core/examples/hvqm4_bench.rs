//! Timing harness for the HVQM4 decoder and the movie cache writer.
//!
//! Usage (release only; debug numbers mean nothing):
//!   MSSB_VECTORS=<folder with <id>/movie.h4m> cargo run --release -p mssb-core --example hvqm4_bench
//!
//! Each movie is decoded three ways: picture only (YUV planes, best of three runs), picture
//! to RGB (one run), and the full movie cache write (`movie::decode_into`, one run). Prints
//! frames per second for each, and a fingerprint of the YUV output so two builds can be
//! compared without the vector folders.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use mssb_core::hvqm4::Hvqm4;
use mssb_core::movie;

fn movie_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(root)
        .expect("read MSSB_VECTORS")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("movie.h4m").is_file())
        .collect();
    dirs.sort();
    dirs
}

fn main() {
    let root = std::env::var_os("MSSB_VECTORS").expect("set MSSB_VECTORS");
    let root = PathBuf::from(root);
    let mut total_frames = 0usize;
    let mut total_yuv = 0.0f64;
    let mut total_rgb = 0.0f64;
    let mut total_cache = 0.0f64;
    for dir in movie_dirs(&root) {
        let name = dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let data = fs::read(dir.join("movie.h4m")).expect("read movie.h4m");
        let movie = Hvqm4::open(&data).expect("open movie");
        let frames = movie.header().video_frames as usize;

        let mut yuv = f64::MAX;
        let mut hash: u64 = 0;
        for rep in 0..3 {
            let t = Instant::now();
            let mut n = 0usize;
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            movie
                .decode_yuv(|index, f| {
                    n += 1;
                    // FNV-1a over the index and the three planes
                    for b in index.to_le_bytes().iter().chain(f.y).chain(f.u).chain(f.v) {
                        h = (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
                    }
                })
                .expect("decode yuv");
            yuv = yuv.min(t.elapsed().as_secs_f64());
            assert_eq!(n, frames);
            if rep == 0 {
                hash = h;
            } else {
                assert_eq!(h, hash, "output changed between runs");
            }
        }
        println!("movie {name}: yuv fingerprint {hash:016x}");

        let t = Instant::now();
        let mut n = 0usize;
        movie.decode_rgb(|_, _| n += 1).expect("decode rgb");
        let rgb = t.elapsed().as_secs_f64();
        assert_eq!(n, frames);

        let out = std::env::temp_dir().join(format!("mssb-hvqm4-bench-{name}"));
        let t = Instant::now();
        movie::decode_into(&out, &data, None).expect("decode into cache");
        let cache = t.elapsed().as_secs_f64();
        let _ = fs::remove_dir_all(&out);

        println!(
            "movie {name}: {frames} frames | yuv {:.1} fps | rgb {:.1} fps | cache {:.1} fps",
            frames as f64 / yuv,
            frames as f64 / rgb,
            frames as f64 / cache,
        );
        total_frames += frames;
        total_yuv += yuv;
        total_rgb += rgb;
        total_cache += cache;
    }
    println!(
        "total {total_frames} frames | yuv {:.2}s {:.1} fps | rgb {:.2}s {:.1} fps | cache {:.2}s {:.1} fps",
        total_yuv,
        total_frames as f64 / total_yuv,
        total_rgb,
        total_frames as f64 / total_rgb,
        total_cache,
        total_frames as f64 / total_cache,
    );
}
