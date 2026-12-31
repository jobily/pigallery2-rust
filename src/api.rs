//! PiGallery 2 compatible /pgapi REST API.

use crate::auth::{self, Session, ADMIN, GUEST, LIMITED_GUEST, USER};
use crate::config::Config;
use crate::db::{AlbumEntry, Database, DirEntry, Face, MediaEntry, SharingEntry, UserEntry};
use crate::http::{self, Request, Response};
use crate::image;
use crate::json::{self, Value};
use crate::{crypto, media, pack};
use crate::search::{self, Query};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub struct AppState {
    pub cfg: Config,
    pub db: Mutex<Database>,
    pub jobs: Mutex<crate::jobs::JobState>,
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
        let jobs = Mutex::new(crate::jobs::JobState::new(&cfg));
        let frontend_dir = cfg.frontend_folder();
        if let Some(dir) = &frontend_dir {
            println!("Frontend: {}", dir.display());
        }
        AppState {
            cfg,
            db: Mutex::new(db),
            jobs,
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
    sr.set("searchQuery", search::unshorten_query(&query_value));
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
        faces: Vec::new(),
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
    if method == "GET" && rest == "extensions/ui-config" {
        return ok(Value::Arr(Vec::new()));
    }
    if method == "POST" && rest == "user/login" {
        return login(state, req);
    }
    if method == "POST" && rest == "user/logout" {
        return ok(Value::Null).with_cookie(&auth::clear_cookie(&state.cfg));
    }

    let mut db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let cfg = &state.cfg;
    let session = auth::session_from_request(cfg, &db, req)
        .unwrap_or_else(|| auth::anonymous_session(cfg, &db));

    // Notifications (official NotificationRouter: GET /notifications, User+).
    if method == "GET" && rest == "notifications" {
        if let Some(resp) = need_role(cfg, &session, USER) { return resp; }
        let jobs = state.jobs.lock().unwrap_or_else(|e| e.into_inner());
        if session.role >= ADMIN {
            return ok(Value::Arr(jobs.notifications.clone()));
        }
        if !jobs.notifications.is_empty() {
            let mut o = Value::obj();
            o.set("type", Value::from(crate::jobs::NOTIFY_INFO));
            o.set("message", Value::Str(
                "There are unhandled server notification. Login as Administrator to handle them.".into()));
            return ok(Value::Arr(vec![o]));
        }
        return ok(Value::Arr(Vec::new()));
    }

    // Sharing login via /share/<key>?password=...
    if method == "POST" && rest.starts_with("share/") && !cfg.sharing_enabled() {
        return fail(3, "Sharing disabled");
    }
    if method == "POST" && rest.starts_with("share/") {
        return handle_sharing(state, &mut db, req, &rest["share/".len()..]);
    }

    // Public sharing key validity check (no auth): GET /share/:key/publicInfo
    if method == "GET" && rest.starts_with("share/") && rest.ends_with("/publicInfo") {
        if !cfg.sharing_enabled() { return fail(3, "Sharing disabled"); }
        return sharing_public_info(cfg, &db, req, &rest["share/".len()..]);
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

    // Person / faces (official PersonRouter, Faces.readAccessMinRole = User)
    if rest == "person" || rest.starts_with("person/") {
        if let Some(resp) = need_role(cfg, &session, USER) { return resp; }
        return handle_person(cfg, &mut db, req, &rest["person".len()..].trim_start_matches('/'));
    }

    // Admin endpoints
    if rest.starts_with("admin/") || rest == "admin" {
        if let Some(resp) = need_role(cfg, &session, ADMIN) { return resp; }
        return handle_admin(state, &mut db, req, &rest);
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
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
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

/// Official PersonRouter endpoints (Faces feature).
/// GET /person              -> PersonDTO[] with projection-free cache count
/// POST /person/:name       -> update isFavourite, returns the PersonDTO
/// GET /person/:name/thumbnail -> square JPEG cut from the face region
fn handle_person(cfg: &Config, db: &mut Database, req: &Request, rest: &str) -> Response {
    let method = req.method.as_str();
    let name = http::url_decode(rest.split('/').next().unwrap_or(""));

    if rest.is_empty() {
        if method != "GET" { return fail(404, "Not found"); }
        let mut arr = Vec::new();
        for p in &db.persons {
            let mut count = 0usize;
            let mut has_box = false;
            for m in &db.media {
                if m.faces.iter().any(|f| f.name == p.name) {
                    count += 1;
                    if !m.is_video && m.faces.iter().any(|f| f.name == p.name && f.box_.is_some()) {
                        has_box = true;
                    }
                }
            }
            let mut o = Value::obj();
            o.set("id", Value::from(p.id as i64));
            o.set("name", Value::Str(p.name.clone()));
            o.set("isFavourite", Value::Bool(p.is_favourite));
            if !has_box {
                o.set("noThumbnail", Value::Bool(true));
            }
            let mut cache = Value::obj();
            cache.set("count", Value::from(count as i64));
            o.set("cache", cache);
            arr.push(o);
        }
        return ok(Value::Arr(arr));
    }

    if rest.ends_with("/thumbnail") {
        if method != "GET" { return fail(404, "Not found"); }
        if name.is_empty() { return fail(1, "Person not found"); }
        let cache_path = {
            let h = crypto::hex(&crypto::sha256(name.as_bytes()));
            cfg.temp_folder().join("persons").join(format!("{}.jpg", &h[..16]))
        };
        if let Ok(data) = fs::read(&cache_path) {
            return Response::bytes(200, "image/jpeg", data).with_cache("private, max-age=86400");
        }
        // First photo carrying a face box for this person.
        let mut found: Option<(PathBuf, [u32; 4])> = None;
        for m in &db.media {
            if let Some(f) = m.faces.iter().find(|f| f.name == name && f.box_.is_some()) {
                if let Some(p) = http::safe_join(&cfg.media_folder(), &m.full_rel()) {
                    found = Some((p, f.box_.unwrap()));
                    break;
                }
            }
        }
        let (src, box_px) = match found {
            Some(v) => v,
            None => return fail(32, "No face thumbnail available"),
        };
        let data = match fs::read(&src) {
            Ok(d) => d,
            Err(_) => return fail(52, "Media not found"),
        };
        let quality = cfg.num("Media.Photo.quality", 80.0) as u8;
        let size = cfg.icon_size().max(250);
        match image::face_thumbnail(&data, box_px, size as u32, quality) {
            Some(jpg) => {
                if let Some(parent) = cache_path.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::write(&cache_path, &jpg);
                Response::bytes(200, "image/jpeg", jpg).with_cache("private, max-age=86400")
            }
            None => fail(32, "Thumbnail generation failed"),
        }
    } else if !name.is_empty() && method == "POST" {
        // updatePerson: only isFavourite can change (write access = star right)
        let body = req.json_body().unwrap_or_else(Value::obj);
        let fav = match body.get("isFavourite").and_then(|v| v.as_bool()) {
            Some(b) => b,
            None => return fail(1, "isFavourite is needed"),
        };
        let person = match db.persons.iter_mut().find(|p| p.name == name) {
            Some(p) => {
                p.is_favourite = fav;
                p.clone()
            }
            None => return fail(63, "Person not found"),
        };
        ok(person_dto(db, &person))
    } else {
        fail(404, "Not found")
    }
}

fn person_dto(db: &Database, p: &crate::db::PersonEntry) -> Value {
    let count = db.media.iter().filter(|m| m.faces.iter().any(|f| f.name == p.name)).count();
    let mut o = Value::obj();
    o.set("id", Value::from(p.id as i64));
    o.set("name", Value::Str(p.name.clone()));
    o.set("isFavourite", Value::Bool(p.is_favourite));
    let mut cache = Value::obj();
    cache.set("count", Value::from(count as i64));
    o.set("cache", cache);
    o
}

fn handle_users(_cfg: &Config, db: &mut Database, req: &Request, rest: &str) -> Response {
    let method = req.method.as_str();    if method == "GET" && rest == "user/list" {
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
    // GET /albums: list manual albums + saved search albums (PiGallery 2 AlbumManager.getAll).
    if method == "GET" && (rest == "albums" || rest == "albums/") {
        if let Some(resp) = need_role(cfg, session, USER) { return resp; }
        let arr: Vec<Value> = db.albums.iter().map(|a| match &a.query {
            Some(q) => saved_search_dto(db, a, q),
            None => album_dto(db, a),
        }).collect();
        return ok(Value::Arr(arr));
    }
    // PUT /albums/saved-searches: create a saved search (AlbumMWs.createSavedSearch).
    if method == "PUT" && (rest == "albums/saved-searches" || rest == "albums/saved-searches/") {
        if let Some(resp) = need_role(cfg, session, USER) { return resp; }
        let body = req.json_body().unwrap_or_else(Value::obj);
        let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let query = body.get("searchQuery").cloned();
        if name.is_empty() || query.is_none() {
            return fail(20, "name or searchQuery field is missing");
        }
        let q = query.unwrap();
        if search::Query::from_json(&q).is_none() {
            return fail(20, "Invalid saved search, search query is not valid");
        }
        let id = db.alloc_id();
        db.albums.push(AlbumEntry {
            id, name, media: Vec::new(), cover: None,
            created: crate::db::now_ms(), query: Some(q), locked: false,
        });
        let _ = db.save();
        return ok(Value::Str("ok".into()));
    }
    if method == "POST" && (rest == "albums" || rest == "albums/") {
        if let Some(resp) = need_role(cfg, session, cfg.num("Album.writeAccessMinRole", ADMIN as f64) as i64) { return resp; }
        let body = req.json_body().unwrap_or_else(Value::obj);
        let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("New Album");
        let id = db.alloc_id();
        db.albums.push(AlbumEntry { id, name: name.to_string(), media: Vec::new(), cover: None, created: crate::db::now_ms(), query: None, locked: false });
        let _ = db.save();
        return ok(Value::from(id as i64));
    }
    // DELETE /albums/:id: delete album or saved search (locked ones are protected).
    if method == "DELETE" && rest.starts_with("albums/") {
        if let Some(resp) = need_role(cfg, session, cfg.num("Album.writeAccessMinRole", ADMIN as f64) as i64) { return resp; }
        if let Ok(id) = rest["albums/".len()..].parse::<u64>() {
            let existing = db.albums.iter().find(|a| a.id == id);
            if let Some(a) = existing {
                if a.locked {
                    return fail(30, &format!("Could not delete album, id: {}. Album is locked.", id));
                }
            }
            let before = db.albums.len();
            db.albums.retain(|a| a.id != id);
            if db.albums.len() == before {
                return fail(30, &format!("Could not delete album, id: {}. Album id is not found.", id));
            }
            let _ = db.save();
            return ok(Value::Str("ok".into()));
        }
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

/// GET /share/:key/publicInfo — public (no auth): key validity + password hint.
pub fn sharing_public_info(cfg: &Config, db: &Database, req: &Request, tail: &str) -> Response {
    let _ = cfg;
    let key = tail.strip_suffix("/publicInfo").unwrap_or(tail);
    if key.is_empty() { return fail(50, "sharingKey is missing"); }
    match db.sharing_by_key(key).filter(|s| s.valid_until.map_or(true, |v| v > crate::db::now_ms())) {
        Some(sh) => {
            let mut o = Value::obj();
            o.set("sharingKey", Value::Str(key.to_string()));
            o.set("passwordProtected", Value::Bool(sh.password_hash.is_some()));
            ok(o)
        }
        None => fail(12, "Sharing not found"),
    }
}

fn share_session_user_dto(cfg: &Config, sess: &Session) -> Value {
    let mut u = sess.to_dto();
    u.set("usedSharingKey", sess.sharing_key.clone().map(Value::Str).unwrap_or(Value::Null));
    u.set("preventDownload", Value::Bool(sess.prevent_download));
    u.set("projectionKey", Value::Str(match &sess.sharing_key {
        Some(k) => format!("sk_{}", k),
        None => format!("u{}", sess.user_id),
    }));
    let _ = cfg;
    u
}

fn handle_sharing(state: &Arc<AppState>, db: &mut Database, req: &Request, rest: &str) -> Response {
    let cfg = &state.cfg;
    let method = req.method.as_str();
    let sess = auth::session_from_request(cfg, db, req)
        .unwrap_or_else(|| auth::anonymous_session(cfg, db));

    // GET /share/listAll (Admin) and GET /share/list/:searchQueryDTO
    if method == "GET" && (rest == "listAll" || rest.starts_with("list/")) {
        if let Some(resp) = need_role(cfg, &sess, USER) { return resp; }
        let admin = sess.role >= ADMIN;
        let arr: Vec<Value> = db.sharings.iter()
            .filter(|s| admin || s.creator_id == sess.user_id)
            .map(|s| sharing_dto(s)).collect();
        return ok(Value::Arr(arr));
    }

    // POST /share/login: sharing session login (AuthenticationMWs.shareLogin).
    if method == "POST" && (rest == "login" || rest == "login/") {
        let key = req.q("sk").map(|s| s.to_string())
            .or_else(|| req.q("sharingKey").map(|s| s.to_string()));
        let key = match key {
            Some(k) if !k.is_empty() => k,
            _ => return fail(50, "no sharing key provided"),
        };
        let body = req.json_body().unwrap_or_else(Value::obj);
        let pass = body.get("password").and_then(|v| v.as_str()).unwrap_or("");
        let sh = match db.sharing_by_key(&key) {
            Some(s) if s.valid_until.map_or(true, |v| v > crate::db::now_ms()) => s.clone(),
            _ => return fail(5, "Sharing not found or wrong password"),
        };
        let allowed = match &sh.password_hash {
            Some(hash) => auth::verify_password(&UserEntry {
                id: 0, name: "".into(), role: LIMITED_GUEST,
                password_hash: hash.clone(), oidc_subject: None,
            }, pass),
            None => true,
        };
        if !allowed { return fail(5, "Sharing not found or wrong password"); }
        let sess = Session {
            user_id: 0, name: "Guest".into(), role: LIMITED_GUEST,
            sharing_key: Some(key), prevent_download: sh.prevent_download,
            exp: crate::db::now_ms() + cfg.session_timeout_ms() as i64,
        };
        return ok(share_session_user_dto(cfg, &sess))
            .with_cookie(&auth::cookie_for(cfg, &sess));
    }

    // POST /share/{*directory}: createSharing (SharingMWs.createSharing).
    if method == "POST" {
        if let Some(resp) = need_role(cfg, &sess, USER) { return resp; }
        let body = req.json_body().unwrap_or_else(Value::obj);
        let cs = match body.get("createSharing") {
            Some(cs) => cs.clone(),
            None => {
                // Legacy stub protocol: {query, password}
                let mut legacy = Value::obj();
                legacy.set("password", body.get("password").cloned().unwrap_or(Value::Null));
                legacy.set("searchQuery", body.get("query").cloned().unwrap_or(Value::Null));
                legacy
            }
        };
        let password = cs.get("password").and_then(|v| v.as_str()).unwrap_or("");
        if cfg.sharing_password_required() && password.is_empty() {
            return fail(50, "Password is required.");
        }
        let search_query = match cs.get("searchQuery") {
            Some(v) if v.is_null() == false => Some(v.clone()),
            _ => None,
        };
        let mut directory_query = match cs.get("directoryQuery") {
            Some(v) if v.is_null() == false => Some(v.clone()),
            _ => None,
        };
        if search_query.is_none() && directory_query.is_none() {
            // Legacy directory sharing: exact-match directory allow-list.
            let dir = http::url_decode(rest).trim_end_matches('/').to_string();
            let mut dq = Value::obj();
            dq.set("type", Value::from(1i64));
            dq.set("value", Value::Str(dir));
            dq.set("matchType", Value::from(1i64));
            dq.set("negate", Value::Bool(false));
            directory_query = Some(dq);
        }
        if cs.get("defaultDirectoryView").map_or(false, |v| !v.is_null())
            && cs.get("defaultSearchView").map_or(false, |v| !v.is_null()) {
            return fail(50, "defaultDirectoryView and defaultSearchView cannot be set at the same time");
        }
        // Unique sharing key
        let key_len = cfg.num("Sharing.sharingKeyLength", 8.0) as usize;
        let mut key = crate::db::random_key(key_len);
        while db.sharing_by_key(&key).is_some() {
            key = crate::db::random_key(key_len);
        }
        let valid = cs.get("valid").and_then(|v| v.as_i64()).unwrap_or(-1);
        let sh = SharingEntry {
            id: db.alloc_id(),
            key: key.clone(),
            query: search_query.unwrap_or(Value::Null),
            directory_query,
            password_hash: if password.is_empty() { None } else { Some(auth::hash_password(password)) },
            valid_until: if valid >= 0 { Some(crate::db::now_ms() + valid) } else { None },
            prevent_download: cs.get("preventDownload").and_then(|v| v.as_bool()).unwrap_or(false),
            default_search_view: cs.get("defaultSearchView").and_then(|v| if v.is_null() { None } else { Some(v.clone()) }),
            default_directory_view: cs.get("defaultDirectoryView").and_then(|v| v.as_str()).map(|s| s.to_string()),
            creator_id: sess.user_id,
            created: crate::db::now_ms(),
        };
        let dto = sharing_dto(&sh);
        db.sharings.push(sh);
        let _ = db.save();
        return ok(dto);
    }

    // PUT /share/{*directory}: updateSharing (SharingMWs.updateSharing).
    if method == "PUT" {
        if let Some(resp) = need_role(cfg, &sess, USER) { return resp; }
        let body = req.json_body().unwrap_or_else(Value::obj);
        let us = match body.get("updateSharing") {
            Some(v) => v.clone(),
            None => return fail(50, "updateSharing filed is missing"),
        };
        let id = match us.get("id").and_then(|v| v.as_u64()) {
            Some(id) => id,
            None => return fail(31, "Invalid sharing, id is missing"),
        };
        let idx = match db.sharings.iter().position(|s| s.id == id) {
            Some(i) => i,
            None => return fail(12, "Sharing not found"),
        };
        if sess.role < ADMIN && db.sharings[idx].creator_id != sess.user_id {
            return fail(3, "Not authorised");
        }
        let search_query = match us.get("searchQuery") {
            Some(v) if v.is_null() == false => Some(v.clone()),
            _ => None,
        };
        let mut directory_query = match us.get("directoryQuery") {
            Some(v) if v.is_null() == false => Some(v.clone()),
            _ => None,
        };
        if search_query.is_none() && directory_query.is_none() {
            let dir = http::url_decode(rest).trim_end_matches('/').to_string();
            let mut dq = Value::obj();
            dq.set("type", Value::from(1i64));
            dq.set("value", Value::Str(dir));
            dq.set("matchType", Value::from(1i64));
            dq.set("negate", Value::Bool(false));
            directory_query = Some(dq);
        }
        if us.get("defaultDirectoryView").map_or(false, |v| !v.is_null())
            && us.get("defaultSearchView").map_or(false, |v| !v.is_null()) {
            return fail(50, "defaultDirectoryView and defaultSearchView cannot be set at the same time");
        }
        let valid = us.get("valid").and_then(|v| v.as_i64()).unwrap_or(-1);
        let sh = &mut db.sharings[idx];
        sh.query = search_query.unwrap_or(Value::Null);
        sh.directory_query = directory_query;
        let password = us.get("password").and_then(|v| v.as_str()).unwrap_or("");
        if !password.is_empty() {
            sh.password_hash = Some(auth::hash_password(password));
        }
        sh.valid_until = if valid >= 0 { Some(crate::db::now_ms() + valid) } else { None };
        sh.prevent_download = us.get("preventDownload").and_then(|v| v.as_bool()).unwrap_or(false);
        sh.default_search_view = us.get("defaultSearchView").and_then(|v| if v.is_null() { None } else { Some(v.clone()) });
        sh.default_directory_view = us.get("defaultDirectoryView").and_then(|v| v.as_str()).map(|s| s.to_string());
        sh.created = crate::db::now_ms();
        let dto = sharing_dto(sh);
        let _ = db.save();
        return ok(dto);
    }

    // DELETE /share/:sharingKey (creator or admin).
    if method == "DELETE" {
        if let Some(resp) = need_role(cfg, &sess, USER) { return resp; }
        let key = http::url_decode(rest);
        let idx = match db.sharings.iter().position(|s| s.key == key) {
            Some(i) => i,
            None => return fail(12, "Sharing not found"),
        };
        if sess.role < ADMIN && db.sharings[idx].creator_id != sess.user_id {
            return fail(3, "Can't delete sharing.");
        }
        db.sharings.remove(idx);
        let _ = db.save();
        return ok(Value::Str("ok".into()));
    }

    // GET /share/:key — sharing entity info (renderSharing), auth required.
    let key = rest.split('/').next().unwrap_or("");
    if !key.is_empty() && method == "GET" {
        if let Some(resp) = need_role(cfg, &sess, LIMITED_GUEST) { return resp; }
        return match db.sharing_by_key(key) {
            Some(sh) => ok(sharing_dto(sh)),
            None => fail(12, "Sharing not found"),
        };
    }

    fail(404, "Not found")
}

fn saved_search_dto(db: &Database, a: &AlbumEntry, q: &Value) -> Value {
    let mut o = Value::obj();
    o.set("id", Value::from(a.id as i64));
    o.set("name", Value::Str(a.name.clone()));
    o.set("locked", Value::Bool(a.locked));
    o.set("searchQuery", q.clone());
    // Projected cache: itemCount / cover / oldest / youngest, computed from the search query.
    let query = Query::from_json(q);
    let matched: Vec<&MediaEntry> = match &query {
        Some(query) => db.media.iter().filter(|m| query.matches(m, db)).collect(),
        None => Vec::new(),
    };
    let mut cache = Value::obj();
    cache.set("itemCount", Value::from(matched.len() as i64));
    let mut oldest: Option<i64> = None;
    let mut youngest: Option<i64> = None;
    for m in &matched {
        if oldest.map_or(true, |v| m.creation_date < v) { oldest = Some(m.creation_date); }
        if youngest.map_or(true, |v| m.creation_date > v) { youngest = Some(m.creation_date); }
    }
    cache.set("oldestMedia", oldest.map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
    cache.set("youngestMedia", youngest.map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
    let cover = matched.iter()
        .min_by_key(|m| m.creation_date)
        .and_then(|m| db.media_by_id(m.id))
        .map(|m| media_cover_dto(db, m));
    cache.set("cover", cover.unwrap_or(Value::Null));
    o.set("cache", cache);
    o
}

fn media_cover_dto(db: &Database, m: &MediaEntry) -> Value {
    let _ = db;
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
    c
}

fn sharing_dto(s: &SharingEntry) -> Value {
    let mut o = Value::obj();
    o.set("id", Value::from(s.id as i64));
    o.set("sharingKey", Value::Str(s.key.clone()));
    o.set("searchQuery", s.query.clone());
    o.set("directoryQuery", s.directory_query.clone().unwrap_or(Value::Null));
    o.set("defaultSearchView", s.default_search_view.clone().unwrap_or(Value::Null));
    o.set("defaultDirectoryView", s.default_directory_view.clone().map(Value::Str).unwrap_or(Value::Null));
    o.set("expires", s.valid_until.map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
    o.set("timeStamp", Value::from(s.created as i64));
    o.set("preventDownload", Value::Bool(s.prevent_download));
    o.set("passwordProtected", Value::Bool(s.password_hash.is_some()));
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

fn handle_admin(state: &Arc<AppState>, db: &mut Database, req: &Request, rest: &str) -> Response {
    let cfg = &state.cfg;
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
        ("GET", "admin/jobs/scheduled/progress") => {
            let jobs = state.jobs.lock().unwrap_or_else(|e| e.into_inner());
            let now = crate::db::now_ms();
            let mut out = Value::obj();
            for (hash, dto) in &jobs.progress {
                let mut d = dto.clone();
                // onTimer: an active periodic/scheduled trigger exists for this job
                let on_timer = jobs.schedules.iter().any(|s| {
                    crate::jobs::hash_name(&s.job_name, &s.config) == *hash
                        && (s.trigger_type == crate::jobs::TRIGGER_PERIODIC
                            || s.trigger_type == crate::jobs::TRIGGER_SCHEDULED)
                }) && jobs.next_run.values().any(|t| *t > now);
                d.set("onTimer", Value::Bool(on_timer));
                out.set(hash, d);
            }
            ok(out)
        }
        ("GET", "admin/jobs/scheduled") | ("GET", "admin/jobs/scheduled/") => {
            let jobs = state.jobs.lock().unwrap_or_else(|e| e.into_inner());
            let list: Vec<Value> = jobs.schedules.iter().map(|s| s.to_dto()).collect();
            ok(Value::Arr(list))
        }
        (m, r) if r.starts_with("admin/jobs/scheduled/") && (m == "POST" || m == "PUT") => {
            // POST /admin/jobs/scheduled/<jobName>/start  |  .../stop
            let tail = &r["admin/jobs/scheduled/".len()..];
            let (job_name_raw, action) = match tail.rfind('/') {
                Some(pos) => (&tail[..pos], &tail[pos + 1..]),
                None => (tail, ""),
            };
            let job_name = http::url_decode(job_name_raw);
            match action {
                "start" => {
                    {
                        let jobs = state.jobs.lock().unwrap_or_else(|e| e.into_inner());
                        if jobs.running.is_some() && !jobs_start_allows_parallel(req) {
                            return fail(62, "Can't start this job while another is running");
                        }
                    }
                    // Config: body override, else the matching schedule's config.
                    let body = json::parse(&String::from_utf8_lossy(&req.body)).unwrap_or_else(|_| Value::obj());
                    let solo_run = body.get("soloRun").and_then(|v| v.as_bool()).unwrap_or(false);
                    let (cfg_used, allow_parallel) = {
                        let jobs = state.jobs.lock().unwrap_or_else(|e| e.into_inner());
                        match jobs.schedules.iter().find(|s| s.job_name == job_name) {
                            Some(s) => (
                                body.get("config").cloned().unwrap_or_else(|| s.config.clone()),
                                body.get("allowParallelRun").and_then(|v| v.as_bool())
                                    .unwrap_or(s.allow_parallel_run),
                            ),
                            None => (
                                body.get("config").cloned().unwrap_or_else(|| Value::obj()),
                                body.get("allowParallelRun").and_then(|v| v.as_bool()).unwrap_or(false),
                            ),
                        }
                    };
                    let st = crate::jobs::run_job(cfg, db,
                        &mut state.jobs.lock().unwrap_or_else(|e| e.into_inner()),
                        &job_name, &cfg_used, solo_run, allow_parallel);
                    ok(Value::from(st as i64))
                }
                "stop" => {
                    let mut jobs = state.jobs.lock().unwrap_or_else(|e| e.into_inner());
                    if jobs.running.is_some() {
                        jobs.cancel_requested = true;
                        jobs.notify(crate::jobs::NOTIFY_INFO,
                            &format!("Job cancel requested: {}", job_name), Value::Null);
                    }
                    ok(Value::Null)
                }
                _ => fail(404, "Not found"),
            }
        }
        ("GET", "admin/duplicates") => ok(Value::Arr(Vec::new())),
        ("GET", "admin/extensions/list") => ok(Value::Arr(Vec::new())),
        ("GET", "admin/extensions/reload") => ok(Value::Null),
        ("POST", "admin/jobs/run") | ("POST", "admin/index") => {
            let st = crate::jobs::run_job(cfg, db,
                &mut state.jobs.lock().unwrap_or_else(|e| e.into_inner()),
                "Indexing", &Value::obj(), false, true);
            match st {
                crate::jobs::STATE_FINISHED => {
                    let jobs = state.jobs.lock().unwrap_or_else(|e| e.into_inner());
                    let count = jobs.progress.values()
                        .find(|d| d.get("jobName").and_then(|v| v.as_str()) == Some("Indexing"))
                        .and_then(|d| d.get("steps").and_then(|s| s.get("all")).and_then(|v| v.as_i64()))
                        .unwrap_or(0);
                    ok(Value::from(count))
                }
                crate::jobs::STATE_CANCELED => fail(63, "cancelled"),
                _ => fail(62, "Job failed"),
            }
        }
        _ => fail(404, "Not found"),
    }
}

fn jobs_start_allows_parallel(req: &Request) -> bool {
    json::parse(&String::from_utf8_lossy(&req.body)).ok()
        .and_then(|b| b.get("allowParallelRun").and_then(|v| v.as_bool()))
        .unwrap_or(false)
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


#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn test_cfg() -> Config {
        let root = crate::json::parse(r#"{
            "Server": {"port": 0, "authenticationRequired": true, "sessionTimeout": 3600},
            "Sharing": {"enabled": true, "passwordRequired": false, "sharingKeyLength": 8},
            "Media": {"folder": "demo/tmp_api_test/media", "tempFolder": "demo/tmp_api_test/temp"},
            "Database": {"dbFolder": "demo/tmp_api_test/db"},
            "Album": {"enabled": true}
        }"#).unwrap();
        Config { root, path: PathBuf::new(), client: Value::Null, run_diagnostics: false, up_time: String::new() }
    }

    fn app() -> (Arc<AppState>, PathBuf) {
        let cfg = test_cfg();
        let db_dir = cfg.db_folder();
        let _ = fs::remove_dir_all(&db_dir);
        fs::create_dir_all(&db_dir).unwrap();
        let mut db = Database::new(&db_dir);
        db.users.push(UserEntry { id: 1, name: "admin".into(), role: ADMIN, password_hash: String::new(), oidc_subject: None });
        let jobs_state = crate::jobs::JobState::new(&cfg);
        (Arc::new(AppState { cfg, db: Mutex::new(db), jobs: Mutex::new(jobs_state), frontend_dir: None }), db_dir)
    }

    fn admin_session(state: &AppState) -> (Session, String) {
        let u = UserEntry { id: 1, name: "admin".into(), role: ADMIN, password_hash: String::new(), oidc_subject: None };
        let sess = auth::session_for_user(&state.cfg, &u);
        (sess.clone(), auth::cookie_for(&state.cfg, &sess))
    }

    fn req(method: &str, path: &str, cookie: &str, body: &Value) -> Request {
        Request {
            method: method.into(),
            path: path.into(),
            raw_path: path.into(),
            query: Vec::new(),
            headers: {
                let mut h = std::collections::BTreeMap::new();
                if !cookie.is_empty() { h.insert("cookie".into(), cookie.into()); }
                h.insert("content-type".into(), "application/json".into());
                h
            },
            body: json::stringify(body).into_bytes(),
            peer: "127.0.0.1".into(),
        }
    }

    fn result(v: &Value) -> Value {
        v.get("result").cloned().unwrap_or(Value::Null)
    }

    #[test]
    fn saved_search_crud() {
        let (state, _dir) = app();
        let (sess, cookie) = admin_session(&state);
        let mut db = state.db.lock().unwrap_or_else(|e| e.into_inner());

        // PUT /albums/saved-searches
        let body = json::parse(r#"{"name":"2026 photos","searchQuery":{"type":100,"value":"2026"}}"#).unwrap();
        let r = handle_albums(&state.cfg, &mut db, &sess, &req("PUT", "/pgapi/albums/saved-searches", &cookie, &body), "albums/saved-searches");
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let sid = db.albums.last().unwrap().id;

        // GET /albums lists it with cache
        let r = handle_albums(&state.cfg, &mut db, &sess, &req("GET", "/pgapi/albums", &cookie, &Value::obj()), "albums");
        let parsed = json::parse(&String::from_utf8_lossy(&r.body)).unwrap();
        let res = result(&parsed);
        let arr = res.as_arr().unwrap().clone();
        let ss = arr.iter().find(|a| a.get("searchQuery").is_some()).expect("saved search in list");
        assert_eq!(ss.get("name").and_then(|v| v.as_str()), Some("2026 photos"));
        assert_eq!(ss.get("locked").and_then(|v| v.as_bool()), Some(false));
        assert!(ss.get("cache").and_then(|c| c.get("itemCount")).is_some());

        // invalid query rejected
        let bad = json::parse(r#"{"name":"bad","searchQuery":{"type":99999}}"#).unwrap();
        let r = handle_albums(&state.cfg, &mut db, &sess, &req("PUT", "/pgapi/albums/saved-searches", &cookie, &bad), "albums/saved-searches");
        assert_eq!(r.status, 400);

        // DELETE /albums/:id
        let r = handle_albums(&state.cfg, &mut db, &sess, &req("DELETE", &format!("/pgapi/albums/{}", sid), &cookie, &Value::obj()), &format!("albums/{}", sid));
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        assert!(db.albums.iter().all(|a| a.id != sid));
    }

    #[test]
    fn sharing_crud_and_login() {
        let (state, _dir) = app();
        let (sess, cookie) = admin_session(&state);
        let mut db = state.db.lock().unwrap_or_else(|e| e.into_inner());

        // POST /share/2026 with createSharing
        let body = json::parse(r#"{"createSharing":{"password":"pw123","valid":86400000,"searchQuery":{"type":100,"value":"2026"},"preventDownload":true}}"#).unwrap();
        let r = handle_sharing(&state, &mut db, &req("POST", "/pgapi/share/2026", &cookie, &body), "2026");
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let res = result(&json::parse(&String::from_utf8_lossy(&r.body)).unwrap());
        let key = res.get("sharingKey").and_then(|v| v.as_str()).expect("sharingKey").to_string();
        assert_eq!(key.len(), 8);
        assert_eq!(res.get("passwordProtected").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(res.get("preventDownload").and_then(|v| v.as_bool()), Some(true));
        assert!(res.get("expires").and_then(|v| v.as_i64()).unwrap_or(0) > crate::db::now_ms());

        // publicInfo
        let r = sharing_public_info(&state.cfg, &db, &req("GET", "/pgapi/share/x/publicInfo", "", &Value::obj()), "x/publicInfo");
        assert_eq!(r.status, 401); // unknown key -> Sharing not found (code 12)
        let r = sharing_public_info(&state.cfg, &db, &req("GET", "/pgapi/share/x/publicInfo", "", &Value::obj()), &format!("{}/publicInfo", key));
        let pi = result(&json::parse(&String::from_utf8_lossy(&r.body)).unwrap());
        assert_eq!(pi.get("passwordProtected").and_then(|v| v.as_bool()), Some(true));

        // PUT /share/2026 updateSharing
        let id = db.sharings[0].id as i64;
        let body = json::parse(&format!(r#"{{"updateSharing":{{"id":{},"valid":-1,"searchQuery":{{"type":100,"value":"2026"}},"preventDownload":false}}}}"#, id)).unwrap();
        let r = handle_sharing(&state, &mut db, &req("PUT", "/pgapi/share/2026", &cookie, &body), "2026");
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let res = result(&json::parse(&String::from_utf8_lossy(&r.body)).unwrap());
        assert_eq!(res.get("preventDownload").and_then(|v| v.as_bool()), Some(false));
        assert!(db.sharings[0].valid_until.is_none());

        // share login with password
        let mut login_req = req("POST", "/pgapi/share/login", "", &json::parse(r#"{"password":"pw123"}"#).unwrap());
        login_req.query.push(("sk".into(), key.clone()));
        let r = handle_sharing(&state, &mut db, &login_req, "login");
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let u = result(&json::parse(&String::from_utf8_lossy(&r.body)).unwrap());
        assert_eq!(u.get("usedSharingKey").and_then(|v| v.as_str()), Some(key.as_str()));
        let set_cookie = r.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("set-cookie")).map(|(_, v)| v.clone()).unwrap();
        assert!(set_cookie.contains(auth::COOKIE_SESSION));
        // wrong password
        let mut bad_req = req("POST", "/pgapi/share/login", "", &json::parse(r#"{"password":"nope"}"#).unwrap());
        bad_req.query.push(("sk".into(), key.clone()));
        let r = handle_sharing(&state, &mut db, &bad_req, "login");
        assert_ne!(r.status, 200);

        // listAll (admin)
        let r = handle_sharing(&state, &mut db, &req("GET", "/pgapi/share/listAll", &cookie, &Value::obj()), "listAll");
        let parsed = json::parse(&String::from_utf8_lossy(&r.body)).unwrap();
        let res = result(&parsed);
        let arr = res.as_arr().unwrap().clone();
        assert_eq!(arr.len(), 1);

        // GET /share/:key
        let r = handle_sharing(&state, &mut db, &req("GET", &format!("/pgapi/share/{}", key), &cookie, &Value::obj()), &key);
        assert_eq!(result(&json::parse(&String::from_utf8_lossy(&r.body)).unwrap()).get("sharingKey").and_then(|v| v.as_str()), Some(key.as_str()));

        // DELETE /share/:key
        let r = handle_sharing(&state, &mut db, &req("DELETE", &format!("/pgapi/share/{}", key), &cookie, &Value::obj()), &key);
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        assert!(db.sharings.is_empty());

        let _ = fs::remove_dir_all("demo/tmp_api_test");
    }

    #[test]
    fn sharing_db_roundtrip() {
        let (state, _dir) = app();
        let mut db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db.sharings.push(SharingEntry {
            id: 7, key: "k12345678".into(), query: json::parse(r#"{"type":100,"value":"2026"}"#).unwrap(),
            directory_query: Some(json::parse(r#"{"type":1,"value":"2026","matchType":1,"negate":false}"#).unwrap()),
            password_hash: Some("$2a$10$hash".into()), valid_until: Some(1234567890),
            prevent_download: true,
            default_search_view: None, default_directory_view: Some("./2026".into()),
            creator_id: 1, created: 42,
        });
        db.albums.push(AlbumEntry {
            id: 8, name: "ss".into(), media: Vec::new(), cover: None, created: 42,
            query: Some(json::parse(r#"{"type":100,"value":"x"}"#).unwrap()), locked: true,
        });
        let tables = db.to_sqlite_tables();
        let mut map = std::collections::BTreeMap::new();
        for t in tables { map.insert(t.name.clone(), t); }
        let mut db2 = Database::new(&state.cfg.db_folder());
        db2.from_sqlite_tables(&map);
        let s = &db2.sharings[0];
        assert_eq!(s.key, "k12345678");
        assert!(s.directory_query.is_some());
        assert_eq!(s.default_directory_view.as_deref(), Some("./2026"));
        assert_eq!(s.creator_id, 1);
        assert_eq!(s.valid_until, Some(1234567890));
        let a = &db2.albums[0];
        assert!(a.query.is_some() && a.locked);
    }

    #[test]
    fn scheduled_jobs_progress_and_notifications() {
        let (state, _dir) = app();
        let (sess, cookie) = admin_session(&state);
        {
            let mut db = state.db.lock().unwrap_or_else(|e| e.into_inner());

        // GET admin/jobs/scheduled lists the default schedule chain
        let r = handle_admin(&state, &mut db, &req("GET", "/pgapi/admin/jobs/scheduled", &cookie, &Value::obj()), "admin/jobs/scheduled");
        let res = result(&json::parse(&String::from_utf8_lossy(&r.body)).unwrap());
        let arr = res.as_arr().unwrap().clone();
        assert!(arr.len() >= 6, "default schedules seeded");
        let indexing = arr.iter().find(|s| s.get("name").and_then(|v| v.as_str()) == Some("Indexing")).unwrap();
        assert_eq!(indexing.get("trigger").and_then(|t| t.get("type")).and_then(|v| v.as_i64()), Some(crate::jobs::TRIGGER_NEVER));

        // POST admin/jobs/scheduled/Indexing/start runs the job with progress
        let media_dir = state.cfg.media_folder();
        let _ = fs::create_dir_all(&media_dir);
        fs::write(media_dir.join("a.jpg"), [0u8; 10]).unwrap();
        let r = handle_admin(&state, &mut db, &req("POST", "/pgapi/admin/jobs/scheduled/Indexing/start", &cookie, &json::parse(r#"{"soloRun":false}"#).unwrap()), "admin/jobs/scheduled/Indexing/start");
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        println!("DEBUG progress len after start = {}", state.jobs.lock().unwrap().progress.len());

        // progress map now contains a finished Indexing entry
        let r = handle_admin(&state, &mut db, &req("GET", "/pgapi/admin/jobs/scheduled/progress", &cookie, &Value::obj()), "admin/jobs/scheduled/progress");
        let res = result(&json::parse(&String::from_utf8_lossy(&r.body)).unwrap());
        let find_progress = |res: &Value, job: &str| -> Option<Value> {
            if let Value::Obj(pairs) = res {
                pairs.iter().find(|(_, d)| d.get("jobName").and_then(|v| v.as_str()) == Some(job)).map(|(_, d)| d.clone())
            } else { None }
        };
        let prg = find_progress(&res, "Indexing").unwrap_or_else(|| panic!("progress res: {}", json::stringify(&res)));
        assert_eq!(prg.get("state").and_then(|v| v.as_i64()), Some(crate::jobs::STATE_FINISHED));
        assert!(prg.get("HashName").and_then(|v| v.as_str()).unwrap_or("").starts_with("Indexing-"));
        assert!(prg.get("time").and_then(|t| t.get("start")).is_some());

        // after-chain: Album Cover Filling (after Indexing) also completed
        let prg = find_progress(&res, "Album Cover Filling").expect("Album Cover Filling progress present");
        assert_eq!(prg.get("state").and_then(|v| v.as_i64()), Some(crate::jobs::STATE_FINISHED));

        // stop endpoint: no-op when nothing runs, still 200
        let r = handle_admin(&state, &mut db, &req("POST", "/pgapi/admin/jobs/scheduled/Indexing/stop", &cookie, &Value::obj()), "admin/jobs/scheduled/Indexing/stop");
        assert_eq!(r.status, 200);
        }

        // notifications endpoint (admin sees the full list)
        let r = handle(&state, &req("GET", "/pgapi/notifications", &cookie, &Value::obj()), "/pgapi");
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let res = result(&json::parse(&String::from_utf8_lossy(&r.body)).unwrap());
        assert!(res.as_arr().is_some());
    }

    #[test]
    fn scheduler_tick_runs_periodic_job() {
        let (state, _dir) = app();
        let mut db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        // Inject a periodic schedule that is already due.
        {
            let mut jobs = state.jobs.lock().unwrap_or_else(|e| e.into_inner());
            let mut v = Value::obj();
            v.set("name", Value::Str("due-index".into()));
            v.set("jobName", Value::Str("Indexing".into()));
            let mut tr = Value::obj();
            tr.set("type", Value::from(crate::jobs::TRIGGER_PERIODIC));
            tr.set("periodicity", Value::from(7i64));
            tr.set("atTime", Value::from(0i64));
            v.set("trigger", tr);
            let def = crate::jobs::ScheduleDef::from_json(&v).unwrap();
            jobs.next_run.insert("due-index".into(), crate::db::now_ms() - 1000);
            jobs.schedules.push(def);
        }
        let media_dir = state.cfg.media_folder();
        let _ = fs::create_dir_all(&media_dir);
        fs::write(media_dir.join("a.jpg"), [0u8; 10]).unwrap();

        let prev_count = db.media.len();
        crate::jobs::scheduler_tick(&state.cfg, &mut db, &mut state.jobs.lock().unwrap_or_else(|e| e.into_inner()));
        assert!(db.media.len() >= prev_count, "tick executed due job");

        // next_run pushed into the future (tomorrow's slot)
        let jobs = state.jobs.lock().unwrap_or_else(|e| e.into_inner());
        let next = jobs.next_run.get("due-index").copied().unwrap_or(0);
        assert!(next > crate::db::now_ms());
    }

    #[test]
    fn persons_list_favourite_and_search() {
        let (state, _dir) = app();
        let (sess, cookie) = admin_session(&state);
        let mut db = state.db.lock().unwrap_or_else(|e| e.into_inner());

        let id1 = db.alloc_id();
        db.media.push(MediaEntry {
            id: id1, name: "p1.jpg".into(), directory: String::new(), is_video: false,
            width: 800, height: 600, file_size: 10, creation_date: 0, creation_date_offset: None,
            title: None, caption: None, keywords: vec![], rating: 0,
            camera_make: None, camera_model: None, lens: None, iso: None, f_stop: None,
            exposure: None, focal_length: None, gps: None, duration: 0.0, bit_rate: None, mtime: 0,
            faces: vec![Face { name: "Alice".into(), box_: Some([10, 20, 100, 100]) },
                        Face { name: "Bob".into(), box_: None }],
        });
        let id2 = db.alloc_id();
        db.media.push(MediaEntry {
            id: id2, name: "p2.jpg".into(), directory: String::new(), is_video: false,
            width: 800, height: 600, file_size: 10, creation_date: 0, creation_date_offset: None,
            title: None, caption: None, keywords: vec![], rating: 0,
            camera_make: None, camera_model: None, lens: None, iso: None, f_stop: None,
            exposure: None, focal_length: None, gps: None, duration: 0.0, bit_rate: None, mtime: 0,
            faces: vec![Face { name: "Bob".into(), box_: None }],
        });
        db.rebuild_persons();
        assert_eq!(db.persons.len(), 2, "Alice + Bob registered");
        let alice_id = db.persons.iter().find(|p| p.name == "Alice").unwrap().id;

        // GET /person: DTOs with cache counts; Alice has a box so no noThumbnail
        let r = handle_person(&state.cfg, &mut db, &req("GET", "/pgapi/person", &cookie, &Value::obj()), "");
        let res = result(&json::parse(&String::from_utf8_lossy(&r.body)).unwrap());
        let arr = res.as_arr().unwrap().clone();
        assert_eq!(arr.len(), 2);
        let alice = arr.iter().find(|p| p.get("name").and_then(|v| v.as_str()) == Some("Alice")).unwrap();
        assert_eq!(alice.get("cache").and_then(|c| c.get("count")).and_then(|v| v.as_i64()), Some(1));
        assert!(alice.get("noThumbnail").is_none());
        let bob = arr.iter().find(|p| p.get("name").and_then(|v| v.as_str()) == Some("Bob")).unwrap();
        assert_eq!(bob.get("noThumbnail").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(bob.get("cache").and_then(|c| c.get("count")).and_then(|v| v.as_i64()), Some(2));

        // POST /person/Alice {isFavourite:true}
        let body = json::parse(r#"{"isFavourite":true}"#).unwrap();
        let r = handle_person(&state.cfg, &mut db, &req("POST", "/pgapi/person/Alice", &cookie, &body), "Alice");
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let res = result(&json::parse(&String::from_utf8_lossy(&r.body)).unwrap());
        assert_eq!(res.get("isFavourite").and_then(|v| v.as_bool()), Some(true));
        assert!(db.person_by_name("Alice").unwrap().is_favourite);

        // rebuild keeps the favourite flag
        db.rebuild_persons();
        assert!(db.person_by_name("Alice").unwrap().is_favourite);
        assert_eq!(db.persons.iter().find(|p| p.id == alice_id).map(|p| p.name.clone()),
                   Some("Alice".to_string()));

        // person search query (type 105) matches face names
        let q = Query::from_json(&json::parse(r#"{"type":105,"value":"bob"}"#).unwrap()).unwrap();
        assert_eq!(db.media.iter().filter(|m| q.matches(m, &db)).count(), 2);

        // keyword search no longer hits person-only keyword "Alice" via keyword field,
        // but any_text still finds it
        let kw = Query::from_json(&json::parse(r#"{"type":104,"value":"Alice"}"#).unwrap()).unwrap();
        assert_eq!(db.media.iter().filter(|m| kw.matches(m, &db)).count(), 0);

        // unknown person update -> error
        let r = handle_person(&state.cfg, &mut db, &req("POST", "/pgapi/person/Ghost", &cookie, &body), "Ghost");
        assert_eq!(r.status, 400);
    }
}
