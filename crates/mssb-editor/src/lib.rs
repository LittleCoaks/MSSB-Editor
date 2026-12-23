//! MSSB Editor's routes and app state, without a window.
//!
//! The binary (`main.rs`) opens the window and serves the page; the routes
//! here answer every `/api/...` request. The window's handle reaches the
//! routes (for native dialogs) through `set_app_handle`, which the binary
//! calls at startup, so the routes can run with no window at all (the tests
//! do that).

pub mod ctx;
pub mod http;
pub mod routes;
pub mod undo;

use std::sync::OnceLock;

use tauri::AppHandle;

static CTX: OnceLock<ctx::Ctx> = OnceLock::new();
static APP: OnceLock<AppHandle> = OnceLock::new();

/// The app state, opened on first use.
pub fn app_ctx() -> &'static ctx::Ctx {
    CTX.get_or_init(ctx::Ctx::new)
}

/// Called by the binary once the window exists.
pub fn set_app_handle(app: AppHandle) {
    let _ = APP.set(app);
}

/// The running app, once the window exists (dialogs need it).
pub fn app_handle() -> Option<&'static AppHandle> {
    APP.get()
}
