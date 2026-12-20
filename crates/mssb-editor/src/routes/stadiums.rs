//! The seven stadiums: files, models and props (Python routes/stadiums.py).

use mssb_core::stadiums;

use super::{digits_param, open};
use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Params, Req, Resp};

pub fn get_stadiums(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    Resp::json(&serde_json::json!({ "stadiums": stadiums::summary(&st.entries) }))
}

pub fn get_stadium(ctx: &Ctx, _req: &Req, p: &Params) -> ApiResult {
    let r = ctx.read();
    let st = open(ctx, &r)?;
    let sid = digits_param(p, "sid")?;
    if sid >= stadiums::NAMES.len() {
        // Python's KeyError, whose text is the message in quotes
        return Err(ApiError::not_found(format!("'no stadium {sid}'")));
    }
    let d = stadiums::detail(st, sid)?;
    Resp::json(&*d)
}
