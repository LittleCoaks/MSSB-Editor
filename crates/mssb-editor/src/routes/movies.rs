//! HVQM4 movies: decode (as a job), then serve frames by number and the audio
//! track; export frames + WAV, or the whole movie as one MP4 (also a job).
//! Python routes/movies.py.

use mssb_core::config::extract_dir;
use mssb_core::index::Entry;
use mssb_core::movie::{self, Movie};
use mssb_core::store::Store;
use mssb_core::thumbs::game_key;
use serde_json::{json, Map, Value};

use super::{digits_param, entry, open, stem};
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Params, Req, Resp};

const CACHE_HOUR: &str = "max-age=3600";

/// The entry, which must be a movie, and its decoded copy if there is one (Python `_movie`).
fn movie_of<'a>(st: &'a Store, id: &str) -> Result<(&'a Entry, Option<Movie>), ApiError> {
    let e = entry(st, id)?;
    if e.kind != "hvqm4" {
        return Err(ApiError::bad("not a movie"));
    }
    let key = game_key(&st.game);
    let id32 = u32::try_from(e.id).map_err(|_| ApiError::new(500, "entry id out of range"))?;
    Ok((e, movie::load(&key, id32)))
}

fn entry_id32(e: &Entry) -> Result<u32, ApiError> {
    u32::try_from(e.id).map_err(|_| ApiError::new(500, "entry id out of range"))
}

/// The id of a running job of this kind, as the UI polls it.
fn running(ctx: &Ctx, kind: &str) -> Option<String> {
    ctx.jobs
        .find(kind)
        .filter(|j| j.running())
        .map(|j| j.id.clone())
}

pub fn get_movie(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let (e, m) = movie_of(st, p.str("id"))?;
    let mut out = Map::new();
    out.insert("ready".into(), json!(m.is_some()));
    // the decoder is built in, so there is no separate helper to find
    out.insert("helper".into(), json!(true));
    out.insert(
        "job".into(),
        json!(running(ctx, &format!("movie:{}", e.id))),
    );
    out.insert("ffmpeg".into(), json!(movie::ffmpeg_path().is_some()));
    let has_mp4 = m.as_ref().is_some_and(|m| m.has_mp4());
    out.insert("mp4".into(), json!(has_mp4));
    out.insert(
        "mp4_job".into(),
        json!(running(ctx, &format!("movie-mp4:{}", e.id))),
    );
    if let Some(m) = &m {
        if let Value::Object(info) = &m.info {
            for (k, v) in info {
                out.insert(k.clone(), v.clone());
            }
        }
        // Python reads "mp4" after the info merge, so the info can change it
        if out.get("mp4").and_then(Value::as_bool) == Some(true) {
            let size = std::fs::metadata(m.mp4_path()).map(|md| md.len())?;
            out.insert("mp4_size".into(), json!(size));
        }
    }
    Resp::json(&Value::Object(out))
}

pub fn post_prepare(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let (e, m) = movie_of(st, p.str("id"))?;
    if m.is_some() {
        return Resp::json(&json!({ "ready": true }));
    }
    let kind = format!("movie:{}", e.id);
    if let Some(job) = running(ctx, &kind) {
        return Resp::json(&json!({ "job": job }));
    }
    let key = game_key(&st.game);
    let id32 = entry_id32(e)?;
    let data = st.data(e)?.to_vec();
    let job = ctx.jobs.start(&kind, Map::new(), move |job| {
        let mut progress = |done: usize, total: usize| job.set_progress(done as u64, total as u64);
        movie::decode(&key, id32, &data, Some(&mut progress))?;
        Ok(json!({ "ready": true }))
    });
    Resp::json(&json!({ "job": job.id }))
}

pub fn get_frame(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let (_e, m) = movie_of(st, p.str("id"))?;
    let m = m.ok_or_else(|| ApiError::not_found("movie not decoded yet"))?;
    let i = digits_param(p, "n")?;
    if i >= m.index.len() {
        return Err(ApiError::not_found("no such frame"));
    }
    let jpeg = m.frame(i)?;
    Ok(Resp::bytes(jpeg, "image/jpeg", None, false).cache(CACHE_HOUR))
}

pub fn get_movie_audio(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let (_e, m) = movie_of(st, p.str("id"))?;
    let m = m.ok_or_else(|| ApiError::not_found("movie not decoded yet"))?;
    let wav = std::fs::read(m.audio_path()).map_err(anyhow::Error::from)?;
    Ok(Resp::bytes(wav, "audio/wav", None, false).cache(CACHE_HOUR))
}

pub fn post_mp4(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let (e, m) = movie_of(st, p.str("id"))?;
    let m = m.ok_or_else(|| ApiError::not_found("movie not decoded yet"))?;
    if m.has_mp4() {
        return Resp::json(&json!({ "ready": true }));
    }
    let kind = format!("movie-mp4:{}", e.id);
    if let Some(job) = running(ctx, &kind) {
        return Resp::json(&json!({ "job": job }));
    }
    let job = ctx.jobs.start(&kind, Map::new(), move |job| {
        let mut progress = |done: usize, total: usize| job.set_progress(done as u64, total as u64);
        m.make_mp4(Some(&mut progress))?;
        Ok(json!({ "ready": true }))
    });
    Resp::json(&json!({ "job": job.id }))
}

pub fn get_mp4(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let (e, m) = movie_of(st, p.str("id"))?;
    let m = match m {
        Some(m) if m.has_mp4() => m,
        _ => {
            return Err(ApiError::not_found(
                "no MP4 for this movie yet; POST movie/mp4 first",
            ))
        }
    };
    let body = std::fs::read(m.mp4_path()).map_err(anyhow::Error::from)?;
    let name = format!("{}.mp4", stem(&st.file_name(e, None)));
    Ok(Resp::stream(body, "video/mp4", Some(&name), false))
}

pub fn get_export(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let (e, m) = movie_of(st, p.str("id"))?;
    let m = m.ok_or_else(|| ApiError::not_found("movie not decoded yet"))?;
    let dest = extract_dir().join(format!("{}_movie", stem(&st.file_name(e, None))));
    let written = m.export(&dest)?;
    Resp::json(&json!({
        "written": written.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "dest": dest.display().to_string(),
    }))
}
