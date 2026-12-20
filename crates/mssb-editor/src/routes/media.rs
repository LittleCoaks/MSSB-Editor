//! Decoded media: textures, thumbnails, models, audio (Python routes/media.py).

use mssb_core::gltf;
use mssb_core::store::models::ModelOpts;

use super::{arg, digits_param, entry, int_arg, is_digits, open, stem};
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Params, Req, Resp};

const CACHE_HOUR: &str = "max-age=3600";

/// Python `HttpError(501, ...)` for the RuntimeErrors the store raises when
/// a song cannot be rendered (no instrument bank, or no decoder).
fn runtime(e: anyhow::Error) -> ApiError {
    let msg = format!("{e:#}");
    if msg.contains("instrument bank") {
        ApiError::new(501, msg)
    } else {
        ApiError::from(e)
    }
}

/// Python's streaming routes read a missing stream or song as an IndexError,
/// which the server answers 500 (the download routes raise KeyError, a 404).
fn index_error(e: anyhow::Error) -> ApiError {
    if crate::http::is_missing(&format!("{e:#}")) {
        ApiError::new(500, "IndexError: list index out of range")
    } else {
        ApiError::from(e)
    }
}

/// A song the route renders: the 501 and 500 cases of the Python, then `index_error`.
fn song_error(e: anyhow::Error) -> ApiError {
    if crate::http::is_missing(&format!("{e:#}")) {
        index_error(e)
    } else {
        runtime(e)
    }
}

/// The model options the query asks for (`anim`, `parts`, `variant`, `pose`, `rig`).
fn model_opts(req: &Req) -> ModelOpts {
    let bank_keys: Vec<String> = arg(req, "anim")
        .unwrap_or("")
        .split(',')
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .collect();
    let parts = arg(req, "parts").unwrap_or("").to_string();
    let number = |key: &str| {
        arg(req, key)
            .filter(|s| is_digits(s))
            .and_then(|s| s.parse::<usize>().ok())
    };
    let rig = !bank_keys.is_empty() || !parts.is_empty() || req.flag("rig");
    ModelOpts {
        rig,
        bank_keys,
        parts,
        variant: number("variant"),
        pose: number("pose"),
    }
}

pub fn get_thumb(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    // built on demand and cached, as the Python does
    match st.thumb_png(e, true)? {
        Some(png) => Ok(Resp::bytes(png, "image/png", None, false).cache(CACHE_HOUR)),
        None => Err(ApiError::not_found(
            "this entry has no texture to make one from",
        )),
    }
}

pub fn get_texture(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let n = digits_param(p, "n")?;
    let png = st.texture_png(e, n)?;
    Ok(Resp::bytes(png, "image/png", None, false).cache(CACHE_HOUR))
}

pub fn get_collision(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    Resp::json(&st.collision_mesh(e)?)
}

pub fn get_scene(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let body = st.scene_glb(e)?.to_vec();
    let name = format!("{}_scene.glb", stem(&st.file_name(e, None)));
    Ok(Resp::bytes(body, "model/gltf-binary", Some(&name), false))
}

pub fn get_scene_dae(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let stem_name = format!("{}_scene", stem(&st.file_name(e, None)));
    let (xml, _pngs) = st.scene_collada(e, &stem_name)?;
    Ok(Resp::bytes(
        xml.into_bytes(),
        "model/vnd.collada+xml",
        Some(&format!("{stem_name}.dae")),
        false,
    ))
}

pub fn get_scene_dae_zip(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let stem_name = format!("{}_scene", stem(&st.file_name(e, None)));
    let body = st.scene_collada_zip(e, &stem_name)?;
    Ok(Resp::bytes(
        body,
        "application/zip",
        Some(&format!("{stem_name}_dae.zip")),
        false,
    ))
}

/// `/model/{file}`: `<section>.glb`, `.obj`, `.dae` or `.dae.zip`.
pub fn get_model_file(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let file = p.str("file");
    let (sec, ext) = if let Some(s) = file.strip_suffix(".dae.zip") {
        (s, "dae.zip")
    } else if let Some(s) = file.strip_suffix(".glb") {
        (s, "glb")
    } else if let Some(s) = file.strip_suffix(".obj") {
        (s, "obj")
    } else if let Some(s) = file.strip_suffix(".dae") {
        (s, "dae")
    } else {
        return Err(ApiError::not_found("not found"));
    };
    if !is_digits(sec) {
        return Err(ApiError::not_found("not found"));
    }
    let section: usize = sec.parse().map_err(|_| ApiError::not_found("not found"))?;
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let stem_name = format!("{}_s{sec}", stem(&st.file_name(e, None)));
    match ext {
        "glb" => {
            let opts = model_opts(req);
            let body = st.glb(e, section, &opts)?.to_vec();
            Ok(Resp::bytes(
                body,
                "model/gltf-binary",
                Some(&format!("{stem_name}.glb")),
                false,
            ))
        }
        "dae" => {
            let opts = model_opts(req);
            let (xml, _pngs) = st.collada(e, section, &stem_name, &opts)?;
            Ok(Resp::bytes(
                xml.into_bytes(),
                "model/vnd.collada+xml",
                Some(&format!("{stem_name}.dae")),
                false,
            ))
        }
        "dae.zip" => {
            let opts = model_opts(req);
            let body = st.collada_zip(e, section, &stem_name, &opts)?;
            Ok(Resp::bytes(
                body,
                "application/zip",
                Some(&format!("{stem_name}_dae.zip")),
                false,
            ))
        }
        _ => {
            let pose = arg(req, "pose")
                .filter(|s| is_digits(s))
                .and_then(|s| s.parse::<usize>().ok());
            let m = st.model(e, section, true, pose)?;
            let text = gltf::to_obj(&m, None);
            Ok(Resp::bytes(
                text.into_bytes(),
                "text/plain",
                Some(&format!("{stem_name}.obj")),
                false,
            ))
        }
    }
}

pub fn get_soundfont(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let body = st.soundfont(e)?.to_vec();
    let name = format!("{}.sf2", stem(&st.file_name(e, None)));
    Ok(Resp::bytes(body, "audio/x-soundfont", Some(&name), false))
}

/// The song numbers of `songs=0,2,...`: sorted, without repeats; anything that is not digits is skipped.
pub fn song_numbers(songs: Option<&str>) -> Vec<usize> {
    let mut ns: Vec<usize> = songs
        .unwrap_or("")
        .split(',')
        .filter(|x| is_digits(x.trim()))
        .filter_map(|x| x.trim().parse().ok())
        .collect();
    ns.sort_unstable();
    ns.dedup();
    ns
}

pub fn get_song_mix(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let ns = song_numbers(arg(req, "songs"));
    if ns.is_empty() {
        return Err(ApiError::bad("songs=0,1,... is required"));
    }
    let loops = int_arg(req, "loops", "1", 10)?.clamp(1, 8);
    let wav = st.song_mix_wav(e, &ns, loops).map_err(runtime)?;
    let names: Vec<String> = ns.iter().map(|n| (n + 1).to_string()).collect();
    let name = format!(
        "{}_songs{}.wav",
        stem(&st.file_name(e, None)),
        names.join("+")
    );
    Ok(Resp::bytes(
        wav.to_vec(),
        "audio/wav",
        Some(&name),
        !req.flag("download"),
    ))
}

pub fn get_song_wav(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let n = digits_param(p, "n")?;
    let wav = st.song_wav(e, n).map_err(song_error)?;
    let name = format!("{}_song{}.wav", stem(&st.file_name(e, None)), n + 1);
    Ok(Resp::bytes(
        wav.to_vec(),
        "audio/wav",
        Some(&name),
        !req.flag("download"),
    ))
}

pub fn get_midi(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let n = digits_param(p, "n")?;
    let body = st.midi(e, n)?;
    let name = format!("{}_song{}.mid", stem(&st.file_name(e, None)), n + 1);
    Ok(Resp::bytes(body, "audio/midi", Some(&name), false))
}

pub fn get_audio_stereo(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let raw = p.str("n");
    let n = digits_param(p, "n")?;
    let body = st.stereo_wav(e, n)?;
    let name = format!(
        "{}_{raw}+{}_stereo.wav",
        stem(&st.file_name(e, None)),
        n + 1
    );
    Ok(Resp::bytes(
        body,
        "audio/wav",
        Some(&name),
        !req.flag("download"),
    ))
}

pub fn get_audio(ctx: &Ctx, req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let e = entry(st, p.str("id"))?;
    let raw = p.str("n");
    let n = digits_param(p, "n")?;
    let secs: Option<f64> = match arg(req, "seconds") {
        Some(s) => Some(s.trim().parse().map_err(|_| {
            ApiError::new(
                500,
                format!("ValueError: could not convert string to float: '{s}'"),
            )
        })?),
        None => None,
    };
    let name = format!("{}_{raw}.wav", stem(&st.file_name(e, None)));
    if req.flag("download") {
        let wav = st.wav(e, n, secs)?.to_vec();
        Ok(Resp::bytes(wav, "audio/wav", Some(&name), false))
    } else {
        // named even when it plays inline, so the player's download menu saves "<file>_3.wav"
        let wav = st.wav(e, n, secs).map_err(index_error)?.to_vec();
        Ok(Resp::stream(wav, "audio/wav", Some(&name), true))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn req_with(query: &[(&str, &str)]) -> Req {
        Req {
            method: "GET".into(),
            path: "/".into(),
            query: query
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            headers: HashMap::new(),
            body: Vec::new(),
        }
    }

    #[test]
    fn song_lists_are_sorted_and_unique() {
        assert_eq!(song_numbers(Some("2,0,2,x, 1 ,")), vec![0, 1, 2]);
        assert_eq!(song_numbers(Some("-1,a")), Vec::<usize>::new());
        assert_eq!(song_numbers(None), Vec::<usize>::new());
    }

    #[test]
    fn model_options_follow_the_query() {
        let o = model_opts(&req_with(&[
            ("anim", "a,,b"),
            ("parts", "p"),
            ("variant", "3"),
            ("pose", "x"),
        ]));
        assert!(o.rig);
        assert_eq!(o.bank_keys, vec!["a", "b"]);
        assert_eq!(o.parts, "p");
        assert_eq!(o.variant, Some(3));
        assert_eq!(o.pose, None);

        let plain = model_opts(&req_with(&[]));
        assert!(!plain.rig);
        assert!(plain.bank_keys.is_empty());
        assert!(model_opts(&req_with(&[("rig", "1")])).rig);
        assert!(!model_opts(&req_with(&[("rig", "0")])).rig);
    }

    #[test]
    fn runtime_errors_map_to_501_only_for_the_instrument_bank() {
        let bank = runtime(anyhow::anyhow!(
            "the instrument bank (MusyX song group) was not found"
        ));
        assert_eq!(bank.status, 501);
        assert_eq!(runtime(anyhow::anyhow!("something else")).status, 500);
    }
}
