//! Gated on MSSB_ORIG_DIR (an extracted vanilla disc with sys/main.dol and files/aaaa.dat).

use std::fs;
use std::path::PathBuf;

use mssb_core::{aaaa, disc, pack};

fn orig() -> Option<PathBuf> {
    match std::env::var_os("MSSB_ORIG_DIR") {
        Some(p) => Some(PathBuf::from(p)),
        None => {
            eprintln!("MSSB_ORIG_DIR not set; skipping");
            None
        }
    }
}

#[test]
fn vanilla_rels_hash_and_pack_roundtrip() {
    let Some(dir) = orig() else { return };
    let dol = fs::read(dir.join("sys/main.dol")).unwrap();
    let aaaa_dat = fs::read(dir.join("files/aaaa.dat")).unwrap();
    assert_eq!(disc::sha1_hex(&dol), disc::KNOWN_SHA1[0].1);

    // The vanilla table matches the documented descriptors.
    let t = aaaa::read_table_at(&dol, aaaa::REL_TABLE_VA).unwrap();
    assert_eq!(
        t[0].encode(),
        [0, 0, 4, 0x0b, 0x40, 0x10, 0x27, 0xe4, 0, 0, 0x08, 0, 0, 5, 0xa8, 0x18]
    );
    assert_eq!(
        (t[1].offset, t[1].disc_size, t[1].size()),
        (0x5b800, 0xf4450, 0x2220f8)
    );
    assert_eq!(
        (t[2].offset, t[2].disc_size, t[2].size()),
        (0x150000, 0x271c0, 0x5912c)
    );

    let rels = aaaa::read_rels_at(&dol, &aaaa_dat, aaaa::REL_TABLE_VA).unwrap();
    for (i, r) in rels.iter().enumerate() {
        assert_eq!(
            disc::sha1_hex(r),
            disc::KNOWN_SHA1[i + 1].1,
            "{}.rel",
            aaaa::REL_NAMES[i]
        );
    }

    // Pack (compressed, same bit counts as vanilla), patch the table, read
    // back through the patched table.
    let (new_dol, new_aaaa) = pack::pack_bytes(
        dol.clone(),
        [&rels[0], &rels[1], &rels[2]],
        aaaa::REL_TABLE_VA,
    )
    .unwrap();
    assert_eq!(new_dol.len(), dol.len());
    let t2 = aaaa::read_table_at(&new_dol, aaaa::REL_TABLE_VA).unwrap();
    for (a, b) in t2.iter().zip(&t) {
        assert!(a.is_compressed());
        assert_eq!(
            (a.repeat_bits, a.lookback_bits),
            (b.repeat_bits, b.lookback_bits)
        );
        assert_eq!(a.size(), b.size());
        eprintln!(
            "compressed {:#x} bytes to {:#x} (vanilla {:#x})",
            a.size(),
            a.disc_size,
            b.disc_size
        );
    }
    assert_eq!(t2[0].offset, 0x800);
    let back = aaaa::read_rels_at(&new_dol, &new_aaaa, aaaa::REL_TABLE_VA).unwrap();
    assert_eq!(back, rels);
    // At most the 48 table bytes changed in the dol.
    let diff = dol.iter().zip(&new_dol).filter(|(a, b)| a != b).count();
    assert!(diff <= aaaa::TABLE_SIZE);
}

#[test]
fn extract_from_folder_in_place_and_copy() {
    let Some(dir) = orig() else { return };
    // Copy only the two inputs to a temp folder, then extract folder -> folder.
    let tmp = tempdir("real-extract");
    let src = tmp.join("src");
    fs::create_dir_all(src.join("sys")).unwrap();
    fs::create_dir_all(src.join("files")).unwrap();
    fs::copy(dir.join("sys/main.dol"), src.join("sys/main.dol")).unwrap();
    fs::copy(dir.join("files/aaaa.dat"), src.join("files/aaaa.dat")).unwrap();
    let out = tmp.join("out");
    disc::extract(&src, &out, false).unwrap();
    for (rel, want) in &disc::KNOWN_SHA1[1..] {
        assert_eq!(disc::sha1_hex(&fs::read(out.join(rel)).unwrap()), *want);
    }
    // In place (same folder) works too.
    disc::extract(&src, &src, false).unwrap();
    assert!(src.join("files/game.rel").is_file());
    fs::remove_dir_all(&tmp).unwrap();
}

fn tempdir(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("mssbtool-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}
