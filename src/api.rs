//! PiGallery 2 compatible /pgapi REST API.

use crate::auth::{self, Session, ADMIN, GUEST, LIMITED_GUEST, USER};
use crate::config::Config;
use crate::db::{AlbumEntry, Database, DirEntry, MediaEntry, SharingEntry, UserEntry};
use crate::http::{self, Request, Response};
use crate::json::{self, Value};
use crate::media;
use crate::pack;
use crate::search::{self, Query};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub struct AppState {
    pub cfg: Config,
    pub db: Mutex<Database>,
    pub frontend_dir: Option<PathBuf>,
}

impl AppState {
    pub fn new() -> Self {
        let cfg = Config::load();
        let mut db = Database::with_file(&cfg.db_folder(), &cfg.sqlite_db_filename());
        println!("Database: {}", cfg.sqlite_db_path().display());
        if let Some(enforced) = cfg.get("Users.enforcedUsers").and_then(|v| v.as_arr()) {
            db.enforce_users(enforced);
        }
        db.ensure_default_user();
        let frontend_dir = cfg.frontend_folder();
        if let Some(dir) = &frontend_dir {
            println!("Frontend: {}", dir.display());
        }
        AppState {
            cfg,
            db: Mutex::new(db),
            frontend_dir,
        }
    }
}

pub fn ok(result: Value) -> Response {
    let mut m = Value::obj();
    m.set("error", Value::Null);
    m.set("result", result);
    Response::json(200, &m)
}

pub fn fail(code: i64, message: &str) -> Response {
    let mut o = Value::obj();
    o.set("code", Value::from(code));
    o.set("message", Value::Str(message.to_string()));
    o.set("detailsStr", Value::Str(message.to_string()));
    let mut m = Value::obj();
    m.set("error", o);
    m.set("result", Value::Null);
    let status = match code {
        1 | 2 | 11 | 12 => 401,
        3 | 4 | 5 | 40 => 403,
        20 | 50 | 51 | 52 | 60 | 62 | 63 | 64 | 70 | 80 => 400,
        _ => 500,
    };
    Response::json(status, &m)
}

fn need_role(cfg: &Config, session: &Session, min: i64) -> Option<Response> {
    if !cfg.auth_required() && session.role == 0 {
        let effective = cfg.unauthenticated_role();
        if effective >= min { return None; }
        return Some(fail(3, "Not authorised"));
    }
    if session.role < min {
        return Some(fail(if session.role == 0 { 1 } else { 3 }, "Not authorised"));
    }
    None
}

fn root_name(cfg: &Config) -> String {
    cfg.media_folder().file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "photos".to_string())
}

/// PiGallery 2 DirectoryPathDTO parent path: ends with '/', root is "./".
fn parent_path_dto(rel: &str) -> String {
    if rel.is_empty() { "./".to_string() } else { format!("{}/", rel) }
}

fn dir_dto(db: &Database, d: &DirEntry) -> Value {
    let mut o = Value::obj();
    o.set("id", Value::from(d.id as i64));
    o.set("name", Value::Str(d.name.clone()));
    o.set("path", Value::Str(parent_path_dto(&d.path)));
    o.set("lastModified", Value::from(d.last_modified as i64));
    o.set("lastScanned", Value::from(db.indexed_at));
    let mut cache = Value::obj();
    cache.set("mediaCount", Value::from(d.media_count as i64));
    cache.set("recursiveMediaCount", Value::from(d.recursive_media_count as i64));
    cache.set("youngestMedia", d.youngest_media.map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
    cache.set("oldestMedia", d.oldest_media.map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
    if let Some(cover_id) = d.cover {
        if let Some(m) = db.media_by_id(cover_id) {
            let mut c = Value::obj();
            c.set("name", Value::Str(m.name.clone()));
            let (cp, cn) = match m.directory.rsplit_once('/') {
                Some((p, n)) => (p, n),
                None => ("", m.directory.as_str()),
            };
            let mut cd = Value::obj();
            cd.set("path", Value::Str(parent_path_dto(cp)));
            cd.set("name", Value::Str(cn.to_string()));
            c.set("directory", cd);
            cache.set("cover", c);
        }
    }
    o.set("cache", cache);
    o
}

fn directory_content(cfg: &Config, db: &Database, path: &str) -> Value {
    let path = http::normalize_virtual_path(path);
    let dir = db.dir_by_path(&path).cloned();
    let (dir_id, last_modified) = dir.as_ref()
        .map(|d| (d.id, d.last_modified))
        .unwrap_or((0, 0));
    let mut parent = Value::obj();
    parent.set("id", Value::from(dir_id as i64));
    parent.set("name", Value::Str(dir.as_ref().map(|d| d.name.clone()).unwrap_or_default()));
    parent.set("path", Value::Str(parent_path_dto(dir.as_ref().map(|d| d.path.as_str()).unwrap_or(""))));
    parent.set("lastModified", Value::from(last_modified as i64));
    parent.set("lastScanned", Value::from(db.indexed_at));

    let mut dirs = Vec::new();
    for d in &db.dirs {
        if d.path == path && !d.name.is_empty() {
            dirs.push(dir_dto(db, d));
        }
    }
    dirs.sort_by(|a, b| {
        let na = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let nb = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
        na.to_lowercase().cmp(&nb.to_lowercase())
    });
    let mut media_list: Vec<&MediaEntry> = db.media.iter().filter(|m| m.directory == path).collect();
    let sort_method = cfg.num("Gallery.NavBar.SortingGrouping.defaultPhotoSortingMethod.method", 20.0) as i64;
    let asc = cfg.boolean("Gallery.NavBar.SortingGrouping.defaultPhotoSortingMethod.ascending", true);
    search::sort_media(&mut media_list, sort_method, asc);
    let dir_map = db.dir_map();
    let media: Vec<Value> = media_list.iter()
        .map(|m| m.to_dto(dir_map.get(&m.directory).copied().unwrap_or(dir_id), "", media::missing_thumbnails(cfg, m)))
        .collect();
    let metafiles: Vec<Value> = db.metafiles.iter()
        .filter(|f| f.directory == path)
        .map(|f| f.to_dto(dir_id, &path.rsplit('/').next().unwrap_or("")))
        .collect();

    let mut cache = Value::obj();
    cache.set("mediaCount", Value::from(media.len() as i64));
    cache.set("recursiveMediaCount", Value::from(dir.as_ref().map(|d| d.recursive_media_count).unwrap_or(media.len() as u64) as i64));
    cache.set("youngestMedia", dir.as_ref().and_then(|d| d.youngest_media).map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
    cache.set("oldestMedia", dir.as_ref().and_then(|d| d.oldest_media).map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
    parent.set("cache", cache);
    if !dirs.is_empty() { parent.set("directories", Value::Arr(dirs)); }
    if !media.is_empty() { parent.set("media", Value::Arr(media)); }
    if !metafiles.is_empty() { parent.set("metaFile", Value::Arr(metafiles)); }

    let mut cw = Value::obj();
    cw.set("directory", parent);
    pack::Packer::new().pack(cw)
}

fn search_content(cfg: &Config, db: &Database, query: &Query, query_value: Value) -> Value {
    let mut items: Vec<&MediaEntry> = db.media.iter().filter(|m| query.matches(m, db)).collect();
    let sort_method = cfg.num("Gallery.NavBar.SortingGrouping.defaultSearchSortingMethod.method", 20.0) as i64;
    let asc = cfg.boolean("Gallery.NavBar.SortingGrouping.defaultSearchSortingMethod.ascending", false);
    search::sort_media(&mut items, sort_method, asc);
    let max = cfg.num("Search.maxMediaResult", 25000.0) as usize;
    let overflow = items.len() > max;
    items.truncate(max);

    let dir_index = db.dir_map();
    let media: Vec<Value> = items.iter().map(|m| {
        let did = dir_index.get(&m.directory).copied().unwrap_or(0);
        m.to_dto(did, "", media::missing_thumbnails(cfg, m))
    }).collect();
    let mut dirs = Vec::new();
    if cfg.boolean("Search.listDirectories", false) {
        for d in &db.dirs {
            if !d.name.is_empty() && search::text_match(&d_to_fake_media(d), db, search::Field::Directory, &query_summary(query), search::MatchType::Like) {
                dirs.push(dir_dto(db, d));
            }
        }
    }
    let mut sr = Value::obj();
    sr.set("searchQuery", query_value);
    sr.set("directories", Value::Arr(dirs));
    sr.set("media", Value::Arr(media));
    sr.set("metaFile", Value::Arr(Vec::new()));
    sr.set("resultOverflow", Value::Bool(overflow));
    let mut cw = Value::obj();
    cw.set("searchResult", sr);
    pack::Packer::new().pack(cw)
}

fn query_summary(q: &Query) -> String {
    match q {
        Query::Text { value, .. } => value.clone(),
        Query::And(l) | Query::Or(l) => l.first().map(query_summary).unwrap_or_default(),
        _ => String::new(),
    }
}
fn d_to_fake_media(d: &DirEntry) -> MediaEntry {
    MediaEntry {
        id: d.id, name: d.name.clone(), directory: d.path.clone(), is_video: false,
        width: 0, height: 0, file_size: 0, creation_date: d.last_modified,
        creation_date_offset: None, title: None, caption: None, keywords: Vec::new(), rating: 0,
        camera_make: None, camera_model: None, lens: None, iso: None, f_stop: None,
        exposure: None, focal_length: None, gps: None, duration: 0.0, bit_rate: None, mtime: 0,
    }
}

/// Main API dispatcher. `api_path` is e.g. `/pgapi`; request.path starts with it.
pub fn handle(state: &Arc<AppState>, req: &Request, api_path: &str) -> Response {
    let rest = &req.path[api_path.len()..];
    let rest = rest.trim_start_matches('/');
    let method = req.method.as_str();

    // Public endpoints
    if method == "GET" && (rest == "ping" || rest == "heartbeat") {
        return ok(Value::Str("pong".into()));
    }
    if method == "GET" && rest == "notifications" {
        return ok(Value::Arr(Vec::new()));
    }
    if method == "GET" && rest == "extensions/ui-config" {
        return ok(Value::Arr(Vec::new()));
    }
    if method == "POST" && rest == "user/login" {
        return login(state, req);
    }
    if method == "POST" && rest == "user/logout" {
        return ok(Value::Null).with_cookie(&auth::clear_cookie(&state.cfg));
    }

    let mut db = match state.db.lock() {
        Ok(g) => g,
        Err(_) => return fail(500, "database lock poisoned"),
    };
    let cfg = &state.cfg;
    let session = auth::session_from_request(cfg, &db, req)
        .unwrap_or_else(|| auth::anonymous_session(cfg, &db));

    // Sharing login via /share/<key>?password=...
    if method == "POST" && rest.starts_with("share/") && !cfg.sharing_enabled() {
        return fail(3, "Sharing disabled");
    }
    if method == "POST" && rest.starts_with("share/") {
        return handle_sharing(state, &mut db, req, &rest["share/".len()..]);
    }

    // Authorize
    if let Some(resp) = need_role(cfg, &session, LIMITED_GUEST) {
        return resp;
    }

    // Media content routes must be checked before generic directory listing
    if method == "GET" && rest.trim_end_matches('/') == "gallery/content" {
        return ok(directory_content(cfg, &db, ""));
    }
    if method == "GET" && rest.starts_with("gallery/content/") {
        let tail = rest["gallery/content/".len()..].trim_end_matches('/');
        if tail.is_empty() {
            return ok(directory_content(cfg, &db, ""));
        }
        return handle_content(cfg, &db, &session, req, tail);
    }
    if method == "GET" && rest.starts_with("gallery/random/") {
        let tail = &rest["gallery/random/".len()..];
        let q = search::from_param(Some(&url_tail(req, tail)));
        let mut candidates: Vec<&MediaEntry> = db.media.iter().filter(|m| !m.is_video && q.matches(m, &db)).collect();
        if candidates.is_empty() { return fail(52, "No media found"); }
        let idx = (crate::db::now_ms() as usize) % candidates.len();
        let m = candidates.swap_remove(idx);
        let path = match http::safe_join(&cfg.media_folder(), &m.full_rel()) {
            Some(p) => p, None => return fail(51, "Invalid path"),
        };
        return http::serve_file(req, &path, http::mime_for(&m.name), "no-store");
    }
    if method == "GET" && rest.starts_with("gallery/zip/") {
        if let Some(resp) = need_role(cfg, &session, GUEST) { return resp; }
        if !cfg.zip_enabled() { return fail(3, "Zip download disabled"); }
        let tail = &rest["gallery/zip/".len()..];
        let q = search::from_param(Some(&url_tail(req, tail)));
        let ids: Vec<u64> = db.media.iter().filter(|m| q.matches(m, &db)).map(|m| m.id).collect();
        let zip = media::zip_media(cfg, &db, &ids);
        return Response::bytes(200, "application/zip", zip)
            .with_header("Content-Disposition", "attachment; filename=\"pigallery2.zip\"");
    }
    if method == "GET" && (rest == "gallery" || rest == "gallery/") {
        return ok(directory_content(cfg, &db, ""));
    }
    if method == "GET" && rest.starts_with("search/") {
        let tail = &rest["search/".len()..];
        let raw = url_tail(req, tail);
        let qv = json::parse(&http::url_decode(&raw)).unwrap_or_else(|_| Value::obj());
        let q = search::Query::from_json(&qv).unwrap_or_else(|| search::from_param(Some(&raw)));
        return ok(search_content(cfg, &db, &q, qv));
    }
    if method == "GET" && rest.starts_with("autocomplete/") {
        if let Some(resp) = need_role(cfg, &session, GUEST) { return resp; }
        let val = &rest["autocomplete/".len()..];
        return ok(search::autocomplete(&db, &http::url_decode(val)));
    }
    if method == "GET" && rest == "suggest" {
        return ok(Value::Arr(Vec::new()));
    }
    if method == "GET" && rest == "user/me" {
        return ok(session.to_dto());
    }

    // User management (Admin)
    if rest == "user" || rest.starts_with("user/") {
        if let Some(resp) = need_role(cfg, &session, ADMIN) { return resp; }
        return handle_users(cfg, &mut db, req, &rest);
    }

    // Settings
    if method == "GET" && rest == "settings" {
        let mut c = cfg.client.clone();
        if session.role >= ADMIN {
            c.set("Environment", server_env(cfg));
        }
        if c.get("__state").is_none() {
            c.set("__state", Value::obj());
        }
        return ok(c);
    }
    if method == "PUT" && rest == "settings" {
        if let Some(resp) = need_role(cfg, &session, ADMIN) { return resp; }
        return handle_settings(state, req);
    }

    // Albums
    if rest == "albums" || rest.starts_with("albums/") {
        return handle_albums(cfg, &mut db, &session, req, &rest);
    }

    // Sharing
    if rest.starts_with("share/") || rest == "share" {
        if !cfg.sharing_enabled() { return fail(3, "Sharing disabled"); }
        let tail = rest.strip_prefix("share/").unwrap_or(&rest);
        return handle_sharing(state, &mut db, req, tail);
    }

    // Person / faces (no face-region detection in the Rust indexer yet)
    if method == "GET" && (rest == "person" || rest.starts_with("person/")) {
        return ok(Value::Arr(Vec::new()));
    }

    // Admin endpoints
    if rest.starts_with("admin/") || rest == "admin" {
        if let Some(resp) = need_role(cfg, &session, ADMIN) { return resp; }
        return handle_admin(cfg, &mut db, req, &rest);
    }

    // Upload
    if (method == "POST" || method == "PUT") && (rest == "upload" || rest == "upload/") {
        if let Some(resp) = need_role(cfg, &session, cfg.upload_min_role()) { return resp; }
        if !cfg.upload_enabled() { return fail(80, "Upload disabled"); }
        return handle_upload(cfg, req);
    }

    // Directory listing fallback
    if method == "GET" {
        return ok(directory_content(cfg, &db, &rest));
    }
    fail(404, "Not found")
}

fn url_tail(req: &Request, rest: &str) -> String {
    // Prefer query parameter if present (frontend often uses ?type=...&qs=... or JSON in path)
    if let Some(q) = req.q("searchQueryDTO") { return q.to_string(); }
    if let Some(qs) = req.q("qs") {
        let mut o = Value::obj();
        o.set("type", Value::from(100i64));
        o.set("value", Value::Str(qs.to_string()));
        return json::stringify(&o);
    }
    rest.to_string()
}

fn server_env(cfg: &Config) -> Value {
    let mut o = Value::obj();
    o.set("upTime", Value::Str(cfg.up_time.clone()));
    o.set("appVersion", Value::Str(crate::config::APP_VERSION.to_string()));
    o.set("buildTime", Value::Null);
    o.set("buildCommitHash", Value::Null);
    o.set("isDocker", Value::Bool(false));
    o
}

fn login(state: &Arc<AppState>, req: &Request) -> Response {
    let db = state.db.lock().unwrap();
    let body = req.json_body().unwrap_or_else(Value::obj);
    let cred = body.get("loginCredential")
        .or_else(|| body.get("credential"))
        .unwrap_or(&body);
    let login = cred.get("login").or_else(|| cred.get("username"))
        .and_then(|v| v.as_str()).unwrap_or("");
    let password = cred.get("password").and_then(|v| v.as_str()).unwrap_or("");
    let user = match db.user_by_name(login) {
        Some(u) if auth::verify_password(u, password) => u.clone(),
        _ => return fail(5, "Invalid credentials"),
    };
    let session = auth::session_for_user(&state.cfg, &user);
    ok(session.to_dto()).with_cookie(&auth::cookie_for(&state.cfg, &session))
}

fn handle_users(_cfg: &Config, db: &mut Database, req: &Request, rest: &str) -> Response {
    let method = req.method.as_str();
    if method == "GET" && rest == "user/list" {
        let arr: Vec<Value> = db.users.iter().map(|u| u.to_dto()).collect();
        return ok(Value::Arr(arr));
    }
    if method == "PUT" && rest == "user" {
        let body = req.json_body().unwrap_or_else(Value::obj);
        let u = body.get("newUser").unwrap_or(&body);
        let name = match u.get("name").and_then(|v| v.as_str()) {
            Some(n) if !n.trim().is_empty() => n,
            _ => return fail(20, "Missing user name"),
        };
        let password = u.get("password").and_then(|v| v.as_str()).unwrap_or("");
        if password.is_empty() { return fail(20, "Missing password"); }
        let role = u.get("role").and_then(|v| v.as_i64()).unwrap_or(USER);
        if db.user_by_name(name).is_some() { return fail(20, "User already exists"); }
        let id = db.alloc_id();
        db.users.push(UserEntry {
            id, name: name.to_string(), role,
            password_hash: auth::hash_password(password), oidc_subject: None,
        });
        let _ = db.save();
        return ok(Value::Null);
    }
    if let Some(id_str) = rest.strip_prefix("user/") {
        let id: u64 = match id_str.split('/').next().and_then(|s| s.parse().ok()) {
            Some(v) => v, None => return fail(50, "Invalid user id"),
        };
        if method == "DELETE" && id_str == id.to_string() {
            let idx = match db.users.iter().position(|u| u.id == id) { Some(i) => i, None => return fail(5, "User not found") };
            db.users.remove(idx);
            let _ = db.save();
            return ok(Value::Null);
        }
        if method == "POST" && id_str.ends_with("/role") {
            let body = req.json_body().unwrap_or_else(Value::obj);
            if let Some(role) = body.get("role").and_then(|v| v.as_i64()) {
                if let Some(u) = db.users.iter_mut().find(|u| u.id == id) { u.role = role; }
                let _ = db.save();
                return ok(Value::Null);
            }
        }
    }
    fail(404, "Not found")
}

fn handle_content(cfg: &Config, db: &Database, session: &Session, req: &Request, rest: &str) -> Response {
    let rest = rest.trim_end_matches('/');
    // Split optional trailing /icon or /<size> or /bestFit.
    // A path without a file extension is a directory listing (official route:
    // GET /pgapi/gallery/content/{*directory}), not a media file.
    let (media_rel, suffix) = match split_media_suffix(rest) {
        Some(x) => x,
        None => return ok(directory_content(cfg, db, rest)),
    };
    let m = match db.media_by_rel(media_rel) {
        Some(m) => m,
        None => {
            // Meta files (markdown, gpx, pg2conf) are stored separately from media.
            let mf_rel = media_rel.to_string();
            if let Some(mf) = db.metafiles.iter().find(|f| {
                let full = if f.directory.is_empty() { f.name.clone() } else { format!("{}/{}", f.directory, f.name) };
                full == mf_rel
            }) {
                let p = match http::safe_join(&cfg.media_folder(), &mf_rel) {
                    Some(p) => p, None => return fail(51, "Invalid path"),
                };
                if suffix == Some("bestFit") && mf_rel.to_ascii_lowercase().ends_with(".gpx") {
                    if let Ok(s) = fs::read_to_string(&p) {
                        let out = media::compress_gpx(&s, cfg.num("MetaFile.GPXCompressing.minDistance", 5.0));
                        return Response::bytes(200, "application/gpx+xml", out.into_bytes());
                    }
                }
                return http::serve_file(req, &p, http::mime_for(&mf.name), "private, max-age=3600");
            }
            return fail(52, "Media not found");
        }
    };
    // Check sharing restrictions
    if let Some(key) = &session.sharing_key {
        if let Some(sh) = db.sharing_by_key(key) {
            let q = Query::from_json(&sh.query).unwrap_or(Query::All);
            if !q.matches(m, db) { return fail(3, "Not authorised"); }
        }
    }
    let media_path = match http::safe_join(&cfg.media_folder(), &m.full_rel()) {
        Some(p) => p, None => return fail(51, "Invalid path"),
    };
    match suffix {
        Some("icon") => {
            if let Some((data, mime)) = media::thumbnail(cfg, m, cfg.icon_size()) {
                return Response::bytes(200, mime, data).with_cache("private, max-age=86400");
            }
            fail(32, "Thumbnail generation failed")
        }
        Some("bestFit") => {
            if media_rel.to_ascii_lowercase().ends_with(".gpx") {
                if let Ok(s) = fs::read_to_string(&media_path) {
                    let out = media::compress_gpx(&s, cfg.num("MetaFile.GPXCompressing.minDistance", 5.0));
                    return Response::bytes(200, "application/gpx+xml", out.into_bytes());
                }
            }
            http::serve_file(req, &media_path, http::mime_for(&m.name), "private, no-cache")
        }
        Some(size_str) => {
            if let Ok(size) = size_str.parse::<u64>() {
                if let Some((data, mime)) = media::thumbnail(cfg, m, size) {
                    return Response::bytes(200, mime, data).with_cache("private, max-age=86400");
                }
            }
            fail(32, "Thumbnail generation failed")
        }
        None => http::serve_file(req, &media_path, http::mime_for(&m.name), "private, max-age=86400"),
    }
}

/// Split `<mediaPath>` from an optional trailing `/icon`, `/bestFit` or `/<size>`.
fn split_media_suffix(rest: &str) -> Option<(&str, Option<&str>)> {
    let (base, suffix) = match rest.rfind('/') {
        Some(pos) => {
            let tail = &rest[pos + 1..];
            if tail == "icon" || tail == "bestFit" || (!tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit())) {
                (&rest[..pos], Some(tail))
            } else {
                (rest, None)
            }
        }
        None => (rest, None),
    };
    let last_slash = base.rfind('/').unwrap_or(0);
    if base[last_slash..].find('.').is_none() {
        return None;
    }
    Some((base, suffix))
}

fn handle_albums(cfg: &Config, db: &mut Database, session: &Session, req: &Request, rest: &str) -> Response {
    let method = req.method.as_str();
    if method == "GET" && rest == "albums" {
        if let Some(resp) = need_role(cfg, session, USER) { return resp; }
        let arr: Vec<Value> = db.albums.iter().map(|a| album_dto(db, a)).collect();
        return ok(Value::Arr(arr));
    }
    if method == "POST" && (rest == "albums" || rest == "albums/") {
        if let Some(resp) = need_role(cfg, session, cfg.num("Album.writeAccessMinRole", ADMIN as f64) as i64) { return resp; }
        let body = req.json_body().unwrap_or_else(Value::obj);
        let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("New Album");
        let id = db.alloc_id();
        db.albums.push(AlbumEntry { id, name: name.to_string(), media: Vec::new(), cover: None, created: crate::db::now_ms() });
        let _ = db.save();
        return ok(Value::from(id as i64));
    }
    if method == "DELETE" && rest.starts_with("albums/") {
        if let Some(resp) = need_role(cfg, session, cfg.num("Album.writeAccessMinRole", ADMIN as f64) as i64) { return resp; }
        if let Ok(id) = rest["albums/".len()..].parse::<u64>() {
            db.albums.retain(|a| a.id != id);
            let _ = db.save();
            return ok(Value::Null);
        }
    }
    if method == "GET" && rest == "albums/saved-searches" {
        return ok(Value::Arr(Vec::new()));
    }
    if method == "PUT" && rest == "albums/saved-searches" {
        if let Some(resp) = need_role(cfg, session, USER) { return resp; }
        return ok(Value::Null);
    }
    fail(404, "Not found")
}

fn album_dto(db: &Database, a: &AlbumEntry) -> Value {
    let mut o = Value::obj();
    o.set("id", Value::from(a.id as i64));
    o.set("name", Value::Str(a.name.clone()));
    let media: Vec<Value> = a.media.iter().filter_map(|id| db.media_by_id(*id))
        .map(|m| m.to_dto(0, "", 0)).collect();
    o.set("media", Value::Arr(media));
    o.set("cover", a.cover.and_then(|id| db.media_by_id(id))
        .map(|m| m.to_dto(0, "", 0)).unwrap_or(Value::Null));
    o
}

fn handle_sharing(state: &Arc<AppState>, db: &mut Database, req: &Request, rest: &str) -> Response {
    let cfg = &state.cfg;
    let method = req.method.as_str();
    if method == "GET" && (rest == "listAll" || rest.starts_with("list/")) {
        let sess = auth::session_from_request(cfg, db, req)
            .unwrap_or_else(|| auth::anonymous_session(cfg, db));
        if let Some(resp) = need_role(cfg, &sess, USER) { return resp; }
        let arr: Vec<Value> = db.sharings.iter().map(|s| sharing_dto(s)).collect();
        return ok(Value::Arr(arr));
    }
    if (method == "POST" || method == "PUT") && (rest.is_empty() || rest.starts_with('{')) {
        let sess = auth::session_from_request(cfg, db, req)
            .unwrap_or_else(|| auth::anonymous_session(cfg, db));
        if let Some(resp) = need_role(cfg, &sess, USER) { return resp; }
        let body = req.json_body().unwrap_or_else(Value::obj);
        let query = body.get("query").cloned().unwrap_or_else(Value::obj);
        let password = body.get("password").and_then(|v| v.as_str()).unwrap_or("");
        let id = db.alloc_id();
        let key = crate::db::random_key(cfg.num("Sharing.sharingKeyLength", 8.0) as usize);
        let sh = SharingEntry {
            id, key: key.clone(), query,
            password_hash: if password.is_empty() { None } else { Some(auth::hash_password(password)) },
            valid_until: None, prevent_download: false, created: crate::db::now_ms(),
        };
        let dto = sharing_dto(&sh);
        db.sharings.push(sh);
        let _ = db.save();
        return ok(dto);
    }
    if method == "DELETE" {
        if let Ok(id) = rest.parse::<u64>() {
            let sess = auth::session_from_request(cfg, db, req)
                .unwrap_or_else(|| auth::anonymous_session(cfg, db));
            if let Some(resp) = need_role(cfg, &sess, USER) { return resp; }
            db.sharings.retain(|s| s.id != id);
            let _ = db.save();
            return ok(Value::Null);
        }
    }
    // Access sharing by key
    if let Some(key) = rest.split('/').next().filter(|s| !s.is_empty()) {
        if let Some(sh) = db.sharing_by_key(key) {
            let body = req.json_body().unwrap_or_else(Value::obj);
            let pass = body.get("password").and_then(|v| v.as_str())
                .or_else(|| req.q("password")).unwrap_or("");
            let allowed = match &sh.password_hash {
                Some(hash) => auth::verify_password(&UserEntry {
                    id: 0, name: "".into(), role: LIMITED_GUEST,
                    password_hash: hash.clone(), oidc_subject: None,
                }, pass),
                None => true,
            };
            if !allowed { return fail(11, "Invalid sharing password"); }
            let sess = Session {
                user_id: 0, name: "guest".into(), role: LIMITED_GUEST,
                sharing_key: Some(key.to_string()), prevent_download: sh.prevent_download,
                exp: crate::db::now_ms() + cfg.session_timeout_ms() as i64,
            };
            let q = Query::from_json(&sh.query).unwrap_or(Query::All);
            return ok(search_content(cfg, db, &q, sh.query.clone()))
                .with_cookie(&auth::cookie_for(cfg, &sess));
        }
        return fail(12, "Sharing not found");
    }
    fail(404, "Not found")
}

fn sharing_dto(s: &SharingEntry) -> Value {
    let mut o = Value::obj();
    o.set("id", Value::from(s.id as i64));
    o.set("sharingKey", Value::Str(s.key.clone()));
    o.set("query", s.query.clone());
    o.set("created", Value::from(s.created as i64));
    o.set("preventDownload", Value::Bool(s.prevent_download));
    o
}

fn handle_settings(_state: &Arc<AppState>, req: &Request) -> Response {
    let body = req.json_body().unwrap_or_else(Value::obj);
    let patch = body.get("settings").unwrap_or(&body);
    let mut cfg = Config::load();
    cfg.root = json::merge(&cfg.root, patch);
    cfg.client = crate::config::client_config(&cfg.root);
    if let Err(e) = cfg.save() {
        return fail(60, &format!("Failed to save settings: {}", e));
    }
    ok(cfg.client)
}

fn handle_admin(cfg: &Config, db: &mut Database, req: &Request, rest: &str) -> Response {
    match (req.method.as_str(), rest) {
        ("GET", "admin/statistic") => {
            let photos = db.media.iter().filter(|m| !m.is_video).count() as i64;
            let videos = db.media.iter().filter(|m| m.is_video).count() as i64;
            let mut o = Value::obj();
            o.set("directories", Value::from(db.dirs.len() as i64));
            o.set("photos", Value::from(photos));
            o.set("videos", Value::from(videos));
            o.set("diskUsage", Value::from(db.media.iter().map(|m| m.file_size).sum::<u64>() as i64));
            o.set("persons", Value::from(0i64));
            o.set("photoCount", Value::from(photos));
            o.set("videoCount", Value::from(videos));
            o.set("directoryCount", Value::from(db.dirs.len() as i64));
            o.set("userCount", Value::from(db.users.len() as i64));
            o.set("totalFileSize", Value::from(db.media.iter().map(|m| m.file_size).sum::<u64>() as i64));
            o.set("indexedAt", Value::from(db.indexed_at as i64));
            o.set("appVersion", Value::Str(crate::config::APP_VERSION.to_string()));
            ok(o)
        }
        ("GET", "admin/jobs/available") => {
            let names = ["Indexing", "Gallery Reset", "Album Cover Filling", "Album Cover Reset",
                "Video Converting", "Photo Converting", "GPX Compression", "Temp Folder Cleaning", "Backup"];
            let arr: Vec<Value> = names.iter().map(|n| {
                let mut o = Value::obj();
                o.set("Name", Value::Str(n.to_string()));
                o.set("ConfigTemplate", Value::Arr(Vec::new()));
                o
            }).collect();
            ok(Value::Arr(arr))
        }
        ("GET", "admin/jobs/scheduled/progress") => ok(Value::obj()),
        ("GET", "admin/jobs/scheduled/") => ok(Value::Arr(Vec::new())),
        ("GET", "admin/messengers/available") => ok(Value::Arr(vec![Value::Str("Stdout".into())])),
        ("GET", "admin/release-notes") => {
            let mut build = Value::obj();
            build.set("appVersion", Value::Str(crate::config::APP_VERSION.to_string()));
            build.set("buildTime", Value::Null);
            build.set("buildCommitHash", Value::Null);
            build.set("upTime", Value::Str(cfg.up_time.clone()));
            build.set("isDocker", Value::Bool(false));
            let mut o = Value::obj();
            o.set("build", build);
            o.set("notes", Value::Str(String::new()));
            ok(o)
        }
        ("POST", "admin/release-notes/seen") => ok(Value::Null),
        ("GET", "admin/duplicates") => ok(Value::Arr(Vec::new())),
        ("GET", "admin/extensions/list") => ok(Value::Arr(Vec::new())),
        ("GET", "admin/extensions/reload") => ok(Value::Null),
        ("POST", "admin/jobs/run") | ("POST", "admin/index") => {
            match crate::indexer::index(cfg, db) {
                Ok(n) => ok(Value::from(n as i64)),
                Err(e) => fail(62, &e),
            }
        }
        _ => fail(404, "Not found"),
    }
}

fn handle_upload(cfg: &Config, req: &Request) -> Response {
    let parts = http::parse_multipart(&req.body, req.header("content-type").unwrap_or(""));
    let mut dest_dir = String::new();
    let mut files = Vec::new();
    for p in parts {
        if p.name == "directory" {
            dest_dir = String::from_utf8_lossy(&p.data).to_string();
        } else if let Some(name) = p.filename {
            if !name.is_empty() && !name.contains("..") && !name.contains('/') && !name.contains('\\') {
                files.push((name, p.data));
            }
        }
    }
    if files.is_empty() { return fail(80, "No files uploaded"); }
    let dir = match http::safe_join(&cfg.media_folder(), &dest_dir) {
        Some(d) => d, None => return fail(51, "Invalid directory"),
    };
    if let Err(e) = fs::create_dir_all(&dir) {
        return fail(80, &format!("Cannot create directory: {}", e));
    }
    for (name, data) in &files {
        if let Err(e) = fs::write(dir.join(name), data) {
            return fail(80, &format!("Cannot write {}: {}", name, e));
        }
    }
    let mut res = Value::obj();
    res.set("uploaded", Value::from(files.len() as i64));
    ok(res)
}

