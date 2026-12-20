//! The MSSB Editor desktop app: a Tauri window around the Svelte UI.
//!
//! The UI loads everything by URL under `/api/...`. Those requests are served
//! in-process through the `mssb` URI scheme (no HTTP server, no port): see
//! `api.rs`. Long jobs report progress as Tauri events; native dialogs are
//! Tauri commands.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .register_asynchronous_uri_scheme_protocol("mssb", |_ctx, request, responder| {
            std::thread::spawn(move || responder.respond(api::handle(&request)));
        })
        .run(tauri::generate_context!())
        .expect("error while running MSSB Editor");
}
