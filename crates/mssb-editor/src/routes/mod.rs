//! The `/api/...` routes (Python server/routes/), and the UI's own files.

use crate::ctx::Ctx;
use crate::http::{matches, ApiError, ApiResult, Params, Req};

pub mod game;
pub mod native;
pub mod play;
pub mod update;

type Handler = fn(&Ctx, &Req, &Params) -> ApiResult;

/// Every route: method, pattern, handler. The first match wins.
const ROUTES: &[(&str, &str, Handler)] = &[
    ("GET", "/api/game", game::get_game),
    ("POST", "/api/game", game::post_game),
    ("POST", "/api/game/index", game::post_index),
    ("POST", "/api/game/dump", game::post_dump),
    ("GET", "/api/fs", game::get_fs),
    ("GET", "/api/job/{id}", game::get_job),
    ("GET", "/api/update", update::get_update),
    ("POST", "/api/update/settings", update::post_settings),
    ("POST", "/api/update/install", update::post_install),
    ("GET", "/api/emulator", play::get_emulator),
    ("POST", "/api/emulator", play::post_emulator),
    ("POST", "/api/play", play::post_play),
    ("POST", "/api/build", play::post_build),
    ("POST", "/api/native/{what}", native::post_pick),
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
