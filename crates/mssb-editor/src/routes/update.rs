//! Version and updates (Python routes/update.py).

use std::time::Duration;

use mssb_core::config::{load_config, save_config};
use mssb_core::update::{self, RELEASES_URL, REPO, VERSION};
use serde_json::{json, Map, Value};

use crate::ctx::Ctx;
use crate::http::{ApiError, ApiResult, Params, Req, Resp};

const TIMEOUT: Duration = Duration::from_secs(8);

fn settings() -> (bool, String) {
    let cfg = load_config();
    let check = cfg
        .get("check_updates")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let repo = cfg
        .get("update_repo")
        .and_then(Value::as_str)
        .unwrap_or(REPO)
        .to_string();
    (check, repo)
}

pub fn get_update(_ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let (check, repo) = settings();
    let status = if req.flag("check") || req.flag("force") {
        serde_json::to_value(update::check(&repo, req.flag("force"), TIMEOUT))
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    Resp::json(&json!({
        "version": VERSION,
        "releases": RELEASES_URL,
        "check_updates": check,
        "repo": repo,
        "status": status,
    }))
}

pub fn post_settings(_ctx: &Ctx, req: &Req, _p: &Params) -> ApiResult {
    let mut cfg = load_config();
    if let Some(v) = req.q("check_updates") {
        cfg.insert("check_updates".into(), json!(!matches!(v, "0" | "false")));
    }
    save_config(&cfg)?;
    let (check, repo) = settings();
    Resp::json(&json!({ "check_updates": check, "repo": repo }))
}

static INSTALL: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Downloads the release asset for this platform on a job, then launches it.
pub fn post_install(ctx: &Ctx, _req: &Req, _p: &Params) -> ApiResult {
    let (_, repo) = settings();
    let st = update::check(&repo, false, TIMEOUT);
    let asset = match (&st.asset, st.available) {
        (Some(a), true) => a.clone(),
        _ => {
            return Err(ApiError::bad(
                st.error
                    .clone()
                    .unwrap_or_else(|| "no update available for this platform".into()),
            ))
        }
    };
    // two downloads would write the same file
    let _one = INSTALL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(job) = ctx.jobs.find("update").filter(|j| j.running()) {
        return Resp::json(&json!({ "job": job.id }));
    }
    let mut fields = Map::new();
    fields.insert("asset".into(), json!(asset.name));
    let job = ctx.jobs.start("update", fields, move |job| {
        let path = update::download(&asset, |done, total| job.set_progress(done, total))?;
        let message = update::launch(&path)?;
        Ok(json!({ "path": path.display().to_string(), "message": message }))
    });
    Resp::json(&json!({ "job": job.id }))
}
