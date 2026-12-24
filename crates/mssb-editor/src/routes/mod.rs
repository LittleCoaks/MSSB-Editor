//! The `/api/...` routes (Python server/routes/).

use mssb_core::index::Entry;
use mssb_core::store::Store;

use crate::ctx::{Ctx, StoreRead};
use crate::http::{matches, ApiError, ApiResult, Params, Req};

pub mod added;
pub mod characters;
pub mod edit;
pub mod entries;
pub mod game;
pub mod media;
pub mod movies;
pub mod music;
pub mod native;
pub mod newmod;
pub mod play;
pub mod roster;
pub mod songs;
pub mod sounds;
pub mod stadiums;
pub mod undo;
pub mod update;
pub mod values;

type Handler = fn(&Ctx, &Req, &Params) -> ApiResult;

/// Every route: method, pattern, handler. The first match wins, so a pattern
/// that is a special case of another comes first.
const ROUTES: &[(&str, &str, Handler)] = &[
    ("GET", "/api/game", game::get_game),
    ("POST", "/api/game", game::post_game),
    ("POST", "/api/game/index", game::post_index),
    ("POST", "/api/game/dump", game::post_dump),
    ("GET", "/api/fs", game::get_fs),
    ("GET", "/api/job/{id}", game::get_job),
    ("POST", "/api/job/{id}/cancel", game::post_cancel_job),
    ("GET", "/api/update", update::get_update),
    ("POST", "/api/update/settings", update::post_settings),
    ("POST", "/api/update/install", update::post_install),
    ("GET", "/api/emulator", play::get_emulator),
    ("POST", "/api/emulator", play::post_emulator),
    ("POST", "/api/play", play::post_play),
    ("POST", "/api/build", play::post_build),
    ("POST", "/api/iso", play::post_iso),
    ("POST", "/api/decomp/extract", play::post_extract),
    ("GET", "/api/mod/tools", newmod::get_tools),
    ("POST", "/api/mod/start", newmod::post_start),
    ("POST", "/api/decomp/release", game::post_release),
    ("POST", "/api/native/close", native::post_close),
    ("POST", "/api/native/unsaved", native::post_unsaved),
    ("POST", "/api/native/{what}", native::post_pick),
    // the index, the catalog and each entry
    ("GET", "/api/index", entries::get_index),
    ("GET", "/api/catalog", entries::get_catalog),
    ("GET", "/api/modified", entries::get_modified),
    ("GET", "/api/text/search", entries::get_text_search),
    ("GET", "/api/entry/{id}", entries::get_entry),
    ("GET", "/api/entry/{id}/hex", entries::get_hex),
    ("GET", "/api/entry/{id}/data", entries::get_data),
    ("GET", "/api/entry/{id}/raw", entries::get_raw),
    ("GET", "/api/entry/{id}/section/{n}", entries::get_section),
    ("GET", "/api/entry/{id}/extract", entries::get_extract),
    (
        "GET",
        "/api/entry/{id}/textures.zip",
        entries::get_textures_zip,
    ),
    ("GET", "/api/entry/{id}/text.json", entries::get_text),
    ("GET", "/api/entry/{id}/text", entries::get_text),
    ("GET", "/api/entry/{id}/text/{n}.png", entries::get_text_png),
    (
        "GET",
        "/api/entry/{id}/text/{n}/preview",
        entries::get_text_preview,
    ),
    (
        "GET",
        "/api/entry/{id}/text/{n}/preview.png",
        entries::get_text_preview_png,
    ),
    ("POST", "/api/entry/{id}/text", edit::post_text),
    ("GET", "/api/moved", edit::get_moved),
    ("GET", "/api/entry/{id}/text.txt", entries::get_text_txt),
    ("GET", "/api/entry/{id}/roster.json", entries::get_roster),
    ("GET", "/api/entry/{id}/roster", entries::get_roster),
    ("GET", "/api/entry/{id}/struct.json", entries::get_struct),
    ("GET", "/api/entry/{id}/struct", entries::get_struct),
    ("GET", "/api/entry/{id}/uses", values::get_uses),
    // the game's tables of values
    ("GET", "/api/tables", values::get_tables),
    ("GET", "/api/table", values::get_table),
    ("POST", "/api/table", values::post_table),
    ("POST", "/api/table/restore", values::post_restore),
    // the files a decomp folder adds to the game
    ("GET", "/api/added", added::get_added),
    ("POST", "/api/added", added::post_added),
    ("POST", "/api/added/copy", added::post_copy),
    ("POST", "/api/added/refresh", added::post_refresh),
    ("GET", "/api/added/{id}", added::get_one),
    ("POST", "/api/added/{id}/rename", added::post_rename),
    ("POST", "/api/added/{id}/remove", added::post_remove),
    ("POST", "/api/added/{id}/sounds", added::post_sound),
    (
        "POST",
        "/api/added/{id}/sounds/{n}/remove",
        added::post_remove_sound,
    ),
    (
        "POST",
        "/api/added/{id}/pictures/{n}/restore",
        added::post_restore_picture,
    ),
    // decoded media
    ("GET", "/api/thumb/{id}.png", media::get_thumb),
    ("GET", "/api/thumb/{id}", media::get_thumb),
    ("GET", "/api/entry/{id}/tex/{n}.png", media::get_texture),
    ("GET", "/api/entry/{id}/tex/{n}", media::get_texture),
    (
        "GET",
        "/api/entry/{id}/collision.json",
        media::get_collision,
    ),
    (
        "GET",
        "/api/entry/{id}/collision.glb",
        media::get_collision_glb,
    ),
    ("GET", "/api/entry/{id}/model/all.glb", media::get_scene),
    (
        "GET",
        "/api/entry/{id}/model/all.dae.zip",
        media::get_scene_dae_zip,
    ),
    ("GET", "/api/entry/{id}/model/all.dae", media::get_scene_dae),
    ("GET", "/api/entry/{id}/model/{file}", media::get_model_file),
    ("GET", "/api/entry/{id}/soundfont.sf2", media::get_soundfont),
    ("GET", "/api/entry/{id}/song/mix.wav", media::get_song_mix),
    ("GET", "/api/entry/{id}/song/{n}.wav", media::get_song_wav),
    ("GET", "/api/entry/{id}/song/{n}.mid", media::get_midi),
    ("GET", "/api/entry/{id}/song/{n}/kit.zip", songs::get_kit),
    ("POST", "/api/entry/{id}/song/{n}/plan", songs::post_plan),
    (
        "POST",
        "/api/entry/{id}/song/{n}/preview",
        songs::post_preview,
    ),
    (
        "POST",
        "/api/entry/{id}/song/{n}/import",
        songs::post_import,
    ),
    (
        "GET",
        "/api/entry/{id}/instrument/{number}.wav",
        songs::get_instrument,
    ),
    ("GET", "/api/entry/{id}/song/{n}", media::get_midi),
    (
        "GET",
        "/api/entry/{id}/audio/{n}/stereo.wav",
        media::get_audio_stereo,
    ),
    ("GET", "/api/entry/{id}/audio/{n}.wav", media::get_audio),
    ("GET", "/api/entry/{id}/audio/{n}", media::get_audio),
    // movies
    ("GET", "/api/entry/{id}/movie", movies::get_movie),
    (
        "POST",
        "/api/entry/{id}/movie/prepare",
        movies::post_prepare,
    ),
    (
        "GET",
        "/api/entry/{id}/movie/frame/{n}.jpg",
        movies::get_frame,
    ),
    ("GET", "/api/entry/{id}/movie/frame/{n}", movies::get_frame),
    (
        "GET",
        "/api/entry/{id}/movie/audio.wav",
        movies::get_movie_audio,
    ),
    (
        "GET",
        "/api/entry/{id}/movie/audio",
        movies::get_movie_audio,
    ),
    ("POST", "/api/entry/{id}/movie/mp4", movies::post_mp4),
    ("GET", "/api/entry/{id}/movie/export", movies::get_export),
    // undo and redo
    ("GET", "/api/undo", undo::get_state),
    ("POST", "/api/undo", undo::post_undo),
    ("POST", "/api/redo", undo::post_redo),
    ("POST", "/api/undo/join", undo::post_join),
    ("POST", "/api/undo/end", undo::post_end),
    // editing entries and character slots
    ("POST", "/api/entry/{id}/replace", edit::post_replace),
    ("POST", "/api/entry/{id}/restore", edit::post_restore),
    (
        "GET",
        "/api/entry/{id}/model/{sec}/replace",
        edit::get_model_replace,
    ),
    (
        "POST",
        "/api/entry/{id}/model/{sec}/replace",
        edit::post_model_replace,
    ),
    (
        "GET",
        "/api/entry/{id}/animation/{sec}",
        edit::get_animation,
    ),
    (
        "POST",
        "/api/entry/{id}/model/{sec}/animation",
        edit::post_animation,
    ),
    ("POST", "/api/animations", edit::post_animations_in),
    (
        "POST",
        "/api/entry/{id}/model/{sec}/animation/add",
        edit::post_add_animation,
    ),
    ("POST", "/api/entry/{id}/song/{n}/add", songs::post_add),
    (
        "POST",
        "/api/entry/{id}/collision/replace",
        edit::post_collision_replace,
    ),
    (
        "POST",
        "/api/entry/{id}/tex/{n}/replace",
        edit::post_replace_texture,
    ),
    ("POST", "/api/entry/{id}/roster", roster::post_stats),
    ("GET", "/api/characters", characters::get_characters),
    ("POST", "/api/characters/clone", characters::post_clone),
    ("POST", "/api/characters/restore", characters::post_restore),
    // custom music
    ("GET", "/api/music", music::get_music),
    ("GET", "/api/music/job/{job_id}", music::get_music_job),
    ("POST", "/api/music/root", music::post_root),
    ("POST", "/api/music/restore", music::post_restore),
    ("POST", "/api/music/install", music::post_install),
    // characters, sounds and stadiums
    ("GET", "/api/roster", roster::get_roster),
    ("GET", "/api/roster/{cid}/export", roster::get_export),
    ("GET", "/api/roster/{cid}", roster::get_character),
    ("GET", "/api/sounds", sounds::get_sounds),
    ("GET", "/api/entry/{id}/sounds/changed", sounds::get_changed),
    (
        "POST",
        "/api/entry/{id}/audio/{n}/replace",
        sounds::post_replace,
    ),
    (
        "POST",
        "/api/entry/{id}/audio/{n}/restore",
        sounds::post_restore,
    ),
    ("GET", "/api/stadiums", stadiums::get_stadiums),
    ("GET", "/api/stadiums/{sid}", stadiums::get_stadium),
];

/// Answers one `/api` request.
pub fn dispatch(ctx: &Ctx, req: &Req) -> ApiResult {
    for (method, pattern, f) in ROUTES {
        if *method != req.method {
            continue;
        }
        if let Some(p) = matches(pattern, &req.path) {
            return f(ctx, req, &p);
        }
    }
    Err(ApiError::not_found("not found"))
}

// ------------------------------------------------------------ helpers --

/// The open store (Python `require_store`): no game is a 400.
pub fn open<'a>(ctx: &Ctx, r: &'a StoreRead<'_>) -> Result<&'a Store, ApiError> {
    r.as_ref()
        .ok_or_else(|| ApiError::from(anyhow::Error::new(ctx.no_game())))
}

/// The entry an id names (Python `st.get`): a missing id is a 404.
pub fn entry<'a>(st: &'a Store, id: &str) -> Result<&'a Entry, ApiError> {
    let missing = || ApiError::not_found(format!("the game has no file \"{id}\""));
    if !is_digits(id) {
        return Err(missing());
    }
    st.get(id).map_err(|_| missing())
}

/// A query value; Python's parse_qs drops blank values, so blank counts as absent.
pub fn arg<'a>(req: &'a Req, key: &str) -> Option<&'a str> {
    req.q(key).filter(|s| !s.is_empty())
}

/// Python `str.isdigit()` for the ASCII case the routes see; empty is false.
pub fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Python `int(s)` (base 10) or `int(s, 16)`, or `int(s, 0)` with its prefixes.
pub fn py_int(s: &str, base: u32) -> Option<i64> {
    let t = s.trim();
    let (neg, t) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let lower = t.to_ascii_lowercase();
    let (radix, digits) = if base == 0 {
        if let Some(r) = lower.strip_prefix("0x") {
            (16, r.to_string())
        } else if let Some(r) = lower.strip_prefix("0o") {
            (8, r.to_string())
        } else if let Some(r) = lower.strip_prefix("0b") {
            (2, r.to_string())
        } else {
            // decimal, but Python refuses leading zeros unless the value is 0
            if lower.len() > 1
                && lower.starts_with('0')
                && lower.bytes().any(|b| b != b'0' && b != b'_')
            {
                return None;
            }
            (10, lower.clone())
        }
    } else if base == 16 {
        (16, lower.strip_prefix("0x").unwrap_or(&lower).to_string())
    } else {
        (base, lower.clone())
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
    {
        return None;
    }
    let clean: String = digits.chars().filter(|c| *c != '_').collect();
    let v = i64::from_str_radix(&clean, radix).ok()?;
    Some(if neg { -v } else { v })
}

/// An integer query value (Python `int(req.q(key, default), base)`); bad text is
/// the ValueError Python raises, which the server answered as a 500.
pub fn int_arg(req: &Req, key: &str, default: &str, base: u32) -> Result<i64, ApiError> {
    let v = arg(req, key).unwrap_or(default);
    py_int(v, base)
        .ok_or_else(|| ApiError::bad(format!("{key} must be a whole number, not \"{v}\"")))
}

/// The index range Python's `seq[start:stop]` takes from a sequence of `len`.
pub fn py_range(len: usize, start: i64, stop: i64) -> std::ops::Range<usize> {
    let norm = |i: i64| -> usize {
        let i = if i < 0 {
            i.saturating_add(len as i64)
        } else {
            i
        };
        i.clamp(0, len as i64) as usize
    };
    let s = norm(start);
    let e = norm(stop).max(s);
    s..e
}

/// Python `name.rsplit('.', 1)[0]`.
pub fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(a, _)| a)
}

/// Lower-case hex, as Python's `bytes.hex()`.
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A route's `{n}`-style capture that must be digits, else 404 (the regex did not match).
pub fn digits_param(p: &Params, key: &str) -> Result<usize, ApiError> {
    let s = p.str(key);
    if !is_digits(s) {
        return Err(ApiError::not_found("not found"));
    }
    s.parse().map_err(|_| ApiError::not_found("not found"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_ints() {
        assert_eq!(py_int(" 42 ", 10), Some(42));
        assert_eq!(py_int("-7", 10), Some(-7));
        assert_eq!(py_int("0x10", 0), Some(16));
        assert_eq!(py_int("0x10", 16), Some(16));
        assert_eq!(py_int("ffffffff", 16), Some(0xffff_ffff));
        assert_eq!(py_int("1_000", 10), Some(1000));
        assert_eq!(py_int("010", 0), None);
        assert_eq!(py_int("0", 0), Some(0));
        assert_eq!(py_int("", 10), None);
        assert_eq!(py_int("x", 10), None);
    }

    #[test]
    fn python_slices() {
        assert_eq!(py_range(10, 2, 5), 2..5);
        assert_eq!(py_range(10, -3, 10), 7..10);
        assert_eq!(py_range(10, 8, 4), 8..8);
        assert_eq!(py_range(10, 0, 99), 0..10);
        assert_eq!(py_range(10, -99, 2), 0..2);
    }

    #[test]
    fn names_and_stems() {
        assert_eq!(stem("a.b.wav"), "a.b");
        assert_eq!(stem("noext"), "noext");
        assert_eq!(hex(&[0, 0xab, 0x0f]), "00ab0f");
    }
}
