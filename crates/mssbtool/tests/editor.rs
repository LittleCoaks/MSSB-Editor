//! Smoke tests for `mssbtool editor`, run against a real game.
//!
//! They need `MSSB_GAME` (the retail ISO or an extracted folder) and skip
//! otherwise. The child processes get a temporary `MSSB_EDITOR_HOME`, so the
//! user's settings are never written. The full comparison with the Python CLI
//! lives in `cli-vectors/compare_editor.py` (outside the repo).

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
