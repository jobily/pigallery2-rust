//! PiGallery 2 (Rust) — zero-dependency Rust rewrite of the PiGallery 2 backend.
//! Single static binary for Linux ARM (HiNAS / Raspberry Pi) and Windows.
#![allow(dead_code)]

mod api;
mod auth;
mod bcrypt;
mod blowfish_tables;
mod config;
mod crypto;
mod db;
mod frontend;
mod frontend_assets;
mod http;
mod image;
mod indexer;
mod jobs;
mod json;
mod media;
mod pack;
mod preview;
mod search;
mod webp;
mod vp8_dec;
mod vp8_tables;
mod sqlite;

use config::Config;
use std::io::{self, BufWriter, Write};
use std::net::TcpListener;
use std::sync::Arc;

fn main() {
    let cfg = Config::load();
    if cfg.run_diagnostics {
        println!("PiGallery 2 (Rust) {} diagnostics", config::APP_VERSION);
        for w in cfg.diagnostics() {
            println!("  [WARN] {}", w);
        }
        println!("Config: {}", cfg.path.display());
        return;
    }

    let state = Arc::new(api::AppState::new());
    // Index in the background so the HTTP port is available immediately,
    // even on a large NAS library that takes minutes to scan on first run.
    // The db mutex is held for the whole scan: requests that need the DB
    // block until indexing finishes instead of seeing a snapshot that would
    // later be overwritten (which used to clobber concurrent changes).
    {
        let idx_state = Arc::clone(&state);
        std::thread::spawn(move || {
            let mut db = idx_state.db.lock().unwrap_or_else(|e| e.into_inner());
            match indexer::index(&idx_state.cfg, &mut db) {
                Ok(n) => println!("Indexed {} media items", n),
                Err(e) => eprintln!("[index] {}", e),
            }
        });
    }

    // Scheduled jobs (Jobs.scheduled config): tick every 10s and run any due
    // periodic / absolute-time job. `after` chains run inside the job runner.
    {
        let sch_state = Arc::clone(&state);
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(10));
            let mut db = sch_state.db.lock().unwrap_or_else(|e| e.into_inner());
            let mut jobs = sch_state.jobs.lock().unwrap_or_else(|e| e.into_inner());
            crate::jobs::scheduler_tick(&sch_state.cfg, &mut db, &mut jobs);
        });
    }

    let addr = format!("{}:{}", cfg.host(), cfg.port());
    let listener = match TcpListener::bind(&addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Failed to bind {}: {}", addr, e);
            std::process::exit(1);
        }
    };
    println!("PiGallery 2 (Rust) {} ready", config::APP_VERSION);
    println!("Media folder: {}", cfg.media_folder().display());
    println!("API: {}  Frontend: {}", cfg.api_path(), cfg.url_base());
    println!("Listen: {}", addr);

    for stream in listener.incoming() {
        match stream {
            Ok(mut stream) => {
                let _ = stream.set_nodelay(true);
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(30)));
                let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(60)));
                let state = Arc::clone(&state);
                std::thread::spawn(move || {
                    if let Some(req) = http::read_request(&mut stream) {
                        let resp = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dispatch(&state, &req)))
                            .unwrap_or_else(|_| http::Response::text(500, "Internal server error"));
                        let mut out = BufWriter::new(&mut stream);
                        if let Err(e) = out.write_all(&resp.serialize()) {
                            eprintln!("[http] write error from {}: {}", req.peer, e);
                        } else {
                            let _ = out.flush();
                        }
                    }
                });
            }
            Err(e) => eprintln!("[http] accept error: {}", e),
        }
    }
}

fn dispatch(state: &Arc<api::AppState>, req: &http::Request) -> http::Response {
    let base = state.cfg.url_base();
    let api_path = state.cfg.api_path();

    if !base.is_empty() && !req.path.starts_with(&base) && req.path != base {
        return http::Response::text(404, "Not found");
    }
    let local = if base.is_empty() { req.path.as_str() } else { &req.path[base.len()..] };

    if local == api_path || local.starts_with(&format!("{}/", api_path)) {
        return api::handle(state, req, &api_path);
    }

    // Static frontend (external Angular dist or built-in UI)
    let rel = local.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };

    // Browser translate plugins rewrite URLs to language-prefixed paths like
    // /da/gallery or /zh-cn/albums; redirect back to the unprefixed route so
    // the SPA router can match it instead of showing "page not found".
    let first = rel.split('/').next().unwrap_or("");
    if is_language_prefix(first) {
        let rest = &local[first.len() + 1..];
        let mut location = base.clone();
        if !location.ends_with('/') { location.push('/'); }
        location.push_str(rest.trim_start_matches('/'));
        return http::Response::text(302, "")
            .with_header("Location", &location);
    }

    if let Some(dir) = &state.frontend_dir {
        if let Some(p) = http::safe_join(dir, rel) {
            if p.is_file() {
                return http::serve_file(req, &p, http::mime_for(&p.to_string_lossy()), "public, max-age=3600");
            }
        }
        // SPA fallback for external Angular frontend
        if let Some(p) = http::safe_join(dir, "index.html") {
            if p.is_file() {
                return http::serve_file(req, &p, "text/html; charset=utf-8", "no-cache");
            }
        }
    }
    if rel == "health" {
        return http::Response::json(200, &crate::json::Value::Str("ok".into()));
    }
    if rel == "index.html" || !rel.contains('.') {
        let lang = language_of(req);
        let user_json = {
            let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
            let session = crate::auth::session_from_request(&state.cfg, &db, req)
                .unwrap_or_else(|| crate::auth::anonymous_session(&state.cfg, &db));
            if session.user_id == 0 {
                "null".to_string()
            } else {
                crate::json::stringify(&session.to_dto())
            }
        };
        let cfg_json = crate::json::stringify(&crate::config::client_config(&state.cfg.root));
        let html = crate::frontend_assets::index_html(&lang, &user_json, &cfg_json);
        let cookie = format!("pigallery2-lang={}; Path=/", lang);
        return http::Response::html(200, html)
            .with_header("Set-Cookie", &cookie)
            .with_header("PI-GALLERY2-APP-VERSION", crate::config::APP_VERSION);
    }
    if let Some(bytes) = crate::frontend_assets::asset(rel) {
        let mime = crate::frontend_assets::mime_for(rel);
        return http::Response::new(200, mime, bytes)
            .with_header("Cache-Control", "public, max-age=31536000, immutable");
    }
    if rel == "favicon.ico" {
        return http::Response::new(204, "image/x-icon", Vec::new());
    }
    let _ = io::ErrorKind::NotFound;
    http::Response::text(404, "Not found")
}

fn language_of(req: &http::Request) -> String {
    let lang = req.cookie("pigallery2-lang").unwrap_or_else(|| "en".to_string());
    let first = lang.split(',').next().unwrap_or("en").trim();
    if first.starts_with("zh") { "zh".to_string() } else { "en".to_string() }
}

/// Recognise BCP-47-ish language tags used as URL prefixes: "da", "de",
/// "zh-cn", "pt-br". Two/three lowercase letters plus an optional -XX/-XXX
/// suffix. Real app routes (gallery, faces, albums, share, ...) never match.
fn is_language_prefix(seg: &str) -> bool {
    let mut parts = seg.split('-');
    let first = parts.next().unwrap_or("");
    if !(2..=3).contains(&first.len()) || !first.chars().all(|c| c.is_ascii_lowercase()) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(p) => (2..=4).contains(&p.len())
            && p.chars().all(|c| c.is_ascii_alphanumeric())
            && parts.next().is_none(),
    }
}
