//! Smoke tests for `mssbtool editor`, run against a real game.
//!
//! They need `MSSB_GAME` (the retail ISO or an extracted folder) and skip
//! otherwise. The child processes get a temporary `MSSB_EDITOR_HOME`, so the
//! user's settings are never written.

use std::path::Path;
use std::process::Command;

/// Runs `mssbtool editor <args>` and returns (succeeded, stdout).
fn run(args: &[&str], home: &Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_mssbtool"))
        .arg("editor")
        .args(args)
        .env("MSSB_EDITOR_HOME", home)
        .output()
        .expect("mssbtool runs");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
fn read_commands_on_the_game() {
    if std::env::var_os("MSSB_GAME").is_none() {
        eprintln!("skipped: MSSB_GAME is not set");
        return;
    }
    let home = std::env::temp_dir().join(format!("mssbtool-editor-test-{}", std::process::id()));
    std::fs::create_dir_all(&home).expect("temp folder");

    let (ok, out) = run(&["list", "--grep", "stadium"], &home);
    assert!(ok, "list failed");
    assert!(out.trim_end().ends_with("entries"), "list footer: {out}");

    let (ok, out) = run(&["info", "8"], &home);
    assert!(ok, "info failed");
    assert!(out.contains("kind: container"), "info 8: {out}");

    let (ok, out) = run(&["hexdump", "8", "--length", "0x20"], &home);
    assert!(ok, "hexdump failed");
    assert_eq!(out.lines().count(), 2, "hexdump rows: {out}");
    assert!(out.starts_with("00000000  "), "hexdump start: {out}");

    let (ok, out) = run(&["characters"], &home);
    assert!(ok, "characters failed");
    assert_eq!(out.lines().count(), 54, "characters rows: {out}");

    let (ok, out) = run(&["tables"], &home);
    assert!(ok, "tables failed");
    assert!(out.contains("looks consistent"), "tables: {out}");

    let (ok, out) = run(&["layout"], &home);
    assert!(ok, "layout failed");
    assert!(out.contains("gaps totalling"), "layout summary: {out}");

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn unknown_entry_fails() {
    if std::env::var_os("MSSB_GAME").is_none() {
        eprintln!("skipped: MSSB_GAME is not set");
        return;
    }
    let home = std::env::temp_dir().join(format!("mssbtool-editor-miss-{}", std::process::id()));
    std::fs::create_dir_all(&home).expect("temp folder");
    let (ok, out) = run(&["info", "999999"], &home);
    assert!(!ok, "info of a missing entry should fail: {out}");
    assert!(out.is_empty(), "no stdout on failure: {out}");
    let _ = std::fs::remove_dir_all(&home);
}

/// A folder given to one command stays out of the settings.
#[test]
fn a_music_root_is_not_saved() {
    let tmp = std::env::temp_dir().join(format!("mssbtool-music-root-{}", std::process::id()));
    let home = tmp.join("home");
    let snd = tmp.join("game/snd/my_snd_h");
    std::fs::create_dir_all(&home).expect("temp folder");
    std::fs::create_dir_all(&snd).expect("temp folder");
    for name in ["mario_01_h.adp", "koopa_01_h.adp", "koopa_h.adp"] {
        std::fs::write(snd.join(name), [0u8; 32]).expect("a track");
    }
    let root = tmp.join("game");
    let (ok, out) = run(&["music", "--root", &root.to_string_lossy(), "root"], &home);
    assert!(ok, "music root failed");
    assert!(out.trim_end().ends_with("game"), "root: {out}");
    assert!(
        !home.join("config.json").exists(),
        "the settings were written"
    );
    std::fs::remove_dir_all(&tmp).ok();
}
