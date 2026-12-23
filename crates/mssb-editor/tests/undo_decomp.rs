//! Undo and Redo in a decomp folder: each step has to leave the files as they were then.
//!
//! Skips unless `MSSB_DECOMP` names a decomp folder with its assets extracted. It adds files
//! and changes a table there, and undoes all of it.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use mssb_editor::app_ctx;
use mssb_editor::http::{Req, Resp};
use mssb_editor::routes;
use serde_json::{json, Value};

fn send(method: &str, path: &str, ctype: &str, body: Vec<u8>) -> Value {
    let request = tauri::http::Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", ctype)
        .body(body)
        .expect("a request");
    let r =
        routes::dispatch(app_ctx(), &Req::from_http(&request)).unwrap_or_else(|e| Resp::error(&e));
    let text = String::from_utf8_lossy(&r.body);
    assert_eq!(r.status, 200, "{path}: {text}");
    serde_json::from_slice(&r.body).unwrap()
}

fn post(path: &str, body: &Value) -> Value {
    send("POST", path, "application/json", body.to_string().into())
}

/// Sends a form with a picture of one colour.
fn picture(path: &str, name: &str, colour: [u8; 4]) -> Value {
    let mut b = format!(
        "--XX\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\n{name}\r\n--XX\r\n\
         Content-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\n\r\n"
    )
    .into_bytes();
    let mut enc = png::Encoder::new(&mut b, 16, 16);
    enc.set_color(png::ColorType::Rgba);
    let mut w = enc.write_header().unwrap();
    w.write_image_data(&colour.repeat(256)).unwrap();
    w.finish().unwrap();
    b.extend(b"\r\n--XX--\r\n");
    send("POST", path, "multipart/form-data; boundary=XX", b)
}

fn files(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, out);
        } else {
            out.insert(p.clone(), fs::read(&p).unwrap());
        }
    }
}

#[test]
fn every_step_goes_back_and_forward() {
    let Ok(root) = std::env::var("MSSB_DECOMP") else {
        eprintln!("MSSB_DECOMP not set, skipping");
        return;
    };
    let root = PathBuf::from(root);
    let home = std::env::temp_dir().join(format!("mssb_undo_decomp_{}", std::process::id()));
    // the app reads these; this file has one test, so nothing else is running
    std::env::set_var("MSSB_EDITOR_HOME", &home);
    std::env::set_var("MSSB_GAME", &root);
    let now = || {
        let mut m = BTreeMap::new();
        files(&root.join("added"), &mut m);
        files(&root.join("src"), &mut m);
        m
    };
    let state = || send("GET", "/api/undo", "", Vec::new());
    let id = |v: Value| v["id"].as_u64().unwrap();

    let mut was = vec![now()];
    let logo = id(picture("/api/added", "undo_test/logo", [9, 9, 250, 255]));
    was.push(now());
    let new = json!({"name": "undo_test/other/mark"});
    let logo = id(post(&format!("/api/added/{logo}/rename"), &new));
    was.push(now());
    let tex = format!("/api/entry/{logo}/tex/0/replace");
    picture(&tex, "", [250, 9, 9, 255]);
    was.push(now());
    post(&format!("/api/added/{logo}/remove"), &json!({}));
    was.push(now());
    let tables = send("GET", "/api/tables", "", Vec::new());
    let table = tables["tables"].as_array().unwrap().iter();
    let key = table
        .filter(|t| t["name"] == "recordsCharacterToCharID")
        .find_map(|t| t["key"].as_str())
        .expect("a table of characters");
    let path = format!("/api/table?key={key}");
    post(&path, &json!({"changes": {"0": "CHAR_ID_LUIGI"}}));
    was.push(now());

    let same = |i: usize, when: &str| {
        let (a, b) = (now(), &was[i]);
        let names = |m: &BTreeMap<PathBuf, Vec<u8>>| m.keys().cloned().collect::<Vec<_>>();
        assert_eq!(names(&a), names(b), "{when} {i}");
        assert!(a == *b, "{when} {i}");
    };
    let last = was.len() - 1;
    for i in (0..last).rev() {
        post("/api/undo", &json!({}));
        same(i, "undo to");
    }
    assert!(state()["undo"].is_null());
    for i in 1..=last {
        post("/api/redo", &json!({}));
        same(i, "redo to");
    }
    assert!(state()["redo"].is_null());

    // edits between join and end are one step
    for _ in 0..last {
        post("/api/undo", &json!({}));
    }
    post("/api/undo/join?what=Two", &json!({}));
    picture("/api/added", "undo_test/a", [1, 1, 1, 255]);
    picture("/api/added", "undo_test/b", [1, 1, 1, 255]);
    post("/api/undo/end", &json!({}));
    assert_eq!(state()["undo"]["what"], "Two");
    post("/api/undo", &json!({}));
    same(0, "undo of both to");
    let _ = fs::remove_dir_all(home);
}
