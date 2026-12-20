//! The 32 characters: models, variants, equipment, animations, sounds, files
//! (Python routes/roster.py).
//!
//! The roster module is not ported yet: mssb-core's `roster.rs` is a stub.
//! Until it is, these routes answer 501 instead of the Python answers.

use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Params, Req};

const NOT_PORTED: &str = "the character roster is not ported to the Rust backend yet";

pub fn get_roster(_ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    Err(ApiError::new(501, NOT_PORTED))
}

pub fn get_character(_ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    Err(ApiError::new(501, NOT_PORTED))
}

pub fn get_export(_ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    Err(ApiError::new(501, NOT_PORTED))
}
