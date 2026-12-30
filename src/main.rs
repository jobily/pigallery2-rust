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
mod http;
mod image;
mod indexer;
mod json;
mod media;
mod search;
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
    {
        let mut db = state.db.lock().unwrap();
        match indexer::index(&state.cfg, &mut db) {
            Ok(n) => println!("Indexed {} media items", n),
            Err(e) => eprintln!("[index] {}", e),
        }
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
                        let resp = dispatch(&state, &req);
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
        return http::Response::html(200, crate::frontend::index_html(state));
    }
    if rel == "app.js" {
        return http::Response::new(200, "application/javascript; charset=utf-8", crate::frontend::APP_JS.as_bytes().to_vec());
    }
    if rel == "app.css" {
        return http::Response::new(200, "text/css; charset=utf-8", crate::frontend::APP_CSS.as_bytes().to_vec());
    }
    if rel == "favicon.ico" {
        return http::Response::new(204, "image/x-icon", Vec::new());
    }
    let _ = io::ErrorKind::NotFound;
    http::Response::text(404, "Not found")
}
