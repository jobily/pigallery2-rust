//! Persistent gallery index, users, albums and sharings (JSON-backed, PiGallery 2 DTO compatible).

use crate::json::{self, Value};
use crate::crypto;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct MediaEntry {
    pub id: u64,
    pub name: String,
    pub directory: String, // relative directory path, "" for root
    pub is_video: bool,
    pub width: u32,
    pub height: u32,
    pub file_size: u64,
    pub creation_date: i64, // ms since epoch
    pub creation_date_offset: Option<String>,
    pub title: Option<String>,
    pub caption: Option<String>,
    pub keywords: Vec<String>,
    pub rating: u32,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub lens: Option<String>,
    pub iso: Option<u32>,
    pub f_stop: Option<f64>,
    pub exposure: Option<f64>,
    pub focal_length: Option<f64>,
    pub gps: Option<(f64, f64)>,
    pub duration: f64,
    pub bit_rate: Option<u64>,
    pub mtime: i64,
}

impl MediaEntry {
    pub fn full_rel(&self) -> String {
        if self.directory.is_empty() {
            self.name.clone()
        } else {
            format!("{}/{}", self.directory, self.name)
        }
    }
    pub fn to_dto(&self, dir_id: u64, _dir_name: &str, missing_thumbnails: u32) -> Value {
        let mut o = Value::obj();
        o.set("id", Value::from(self.id as i64));
        o.set("name", Value::Str(self.name.clone()));
        // PiGallery 2 FileDTO.directory is a DirectoryPathDTO:
        // path = parent of the containing directory, name = containing directory name.
        let (parent, dir_name) = match self.directory.rsplit_once('/') {
            Some((p, n)) => (p, n),
            None => ("", self.directory.as_str()),
        };
        let mut d = Value::obj();
        d.set("id", Value::from(dir_id as i64));
        d.set("name", Value::Str(dir_name.to_string()));
        d.set("path", Value::Str(parent.to_string()));
        o.set("directory", d);
        o.set("missingThumbnails", Value::from(missing_thumbnails as i64));
        let mut m = Value::obj();
        let mut sz = Value::obj();
        sz.set("width", Value::from(self.width as i64));
        sz.set("height", Value::from(self.height as i64));
        m.set("size", sz);
        m.set("creationDate", Value::from(self.creation_date as i64));
        m.set("fileSize", Value::from(self.file_size as i64));
        if let Some(off) = &self.creation_date_offset {
            m.set("creationDateOffset", Value::Str(off.clone()));
        }
        if let Some(t) = &self.title { m.set("title", Value::Str(t.clone())); }
        if let Some(c) = &self.caption { m.set("caption", Value::Str(c.clone())); }
        if !self.keywords.is_empty() {
            m.set("keywords", Value::Arr(self.keywords.iter().map(|k| Value::Str(k.clone())).collect()));
        }
        if self.rating > 0 { m.set("rating", Value::from(self.rating as i64)); }
        if !self.is_video {
            if let (Some(make), Some(model)) = (&self.camera_make, &self.camera_model) {
                let mut cam = Value::obj();
                cam.set("make", Value::Str(make.clone()));
                cam.set("model", Value::Str(model.clone()));
                if let Some(l) = &self.lens { cam.set("lens", Value::Str(l.clone())); }
                if let Some(iso) = self.iso { cam.set("ISO", Value::from(iso as i64)); }
                if let Some(f) = self.f_stop { cam.set("fStop", Value::from(f)); }
                if let Some(e) = self.exposure { cam.set("exposure", Value::from(e)); }
                if let Some(fl) = self.focal_length { cam.set("focalLength", Value::from(fl)); }
                m.set("cameraData", cam);
            }
        } else {
            m.set("duration", Value::from(self.duration));
            m.set("bitRate", self.bit_rate.map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
        }
        if let Some((lat, lon)) = self.gps {
            let mut p = Value::obj();
            let mut g = Value::obj();
            g.set("latitude", Value::from(lat));
            g.set("longitude", Value::from(lon));
            p.set("GPSData", g);
            m.set("positionData", p);
        }
        o.set("metadata", m);
        o
    }
}

#[derive(Clone, Debug)]
pub struct DirEntry {
    pub id: u64,
    pub path: String, // parent path
    pub name: String, // "" for root
    pub last_modified: i64,
    pub media_count: u64,
    pub recursive_media_count: u64,
    pub youngest_media: Option<i64>,
    pub oldest_media: Option<i64>,
    pub cover: Option<u64>,
}

impl DirEntry {
    pub fn full_path(&self) -> String {
        if self.path.is_empty() {
            self.name.clone()
        } else if self.name.is_empty() {
            self.path.clone()
        } else {
            format!("{}/{}", self.path, self.name)
        }
    }
}

#[derive(Clone, Debug)]
pub struct MetaFileEntry {
    pub id: u64,
    pub name: String,
    pub directory: String,
}

impl MetaFileEntry {
    pub fn to_dto(&self, dir_id: u64, dir_name: &str) -> Value {
        let mut o = Value::obj();
        o.set("id", Value::from(self.id as i64));
        o.set("name", Value::Str(self.name.clone()));
        let mut d = Value::obj();
        d.set("id", Value::from(dir_id as i64));
        d.set("name", Value::Str(dir_name.to_string()));
        d.set("path", Value::Str(self.directory.clone()));
        o.set("directory", d);
        o
    }
}

#[derive(Clone, Debug)]
pub struct UserEntry {
    pub id: u64,
    pub name: String,
    pub role: i64, // LimitedGuest=1, Guest=2, User=3, Admin=4, Developer=5
    pub password_hash: String,
    pub oidc_subject: Option<String>,
}

impl UserEntry {
    pub fn to_dto(&self) -> Value {
        let mut o = Value::obj();
        o.set("id", Value::from(self.id as i64));
        o.set("name", Value::Str(self.name.clone()));
        o.set("role", Value::from(self.role as i64));
        if let Some(s) = &self.oidc_subject {
            o.set("oidcSubject", Value::Str(s.clone()));
        }
        o
    }
}

#[derive(Clone, Debug)]
pub struct AlbumEntry {
    pub id: u64,
    pub name: String,
    pub media: Vec<u64>,
    pub cover: Option<u64>,
    pub created: i64,
}

#[derive(Clone, Debug)]
pub struct SharingEntry {
    pub id: u64,
    pub key: String,
    pub query: Value,
    pub password_hash: Option<String>,
    pub valid_until: Option<i64>,
    pub prevent_download: bool,
    pub created: i64,
}

#[derive(Clone, Debug, Default)]
pub struct Database {
    pub media: Vec<MediaEntry>,
    pub dirs: Vec<DirEntry>,
    pub metafiles: Vec<MetaFileEntry>,
    pub users: Vec<UserEntry>,
    pub albums: Vec<AlbumEntry>,
    pub sharings: Vec<SharingEntry>,
    pub next_id: u64,
    pub indexed_at: i64,
    pub index_dir: PathBuf,
}

impl Database {
    pub fn new(index_dir: &Path) -> Self {
        let mut db = Database {
            next_id: 1,
            index_dir: index_dir.to_path_buf(),
            ..Default::default()
        };
        let _ = fs::create_dir_all(index_dir);
        let path = db.file_path();
        if path.exists() {
            if let Ok(s) = fs::read_to_string(&path) {
                if let Ok(v) = json::parse(&s) {
                    db.from_json(&v);
                }
            }
        }
        db
    }

    pub fn file_path(&self) -> PathBuf {
        self.index_dir.join("index.json")
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn save(&self) -> std::io::Result<()> {
        let tmp = self.index_dir.join("index.json.tmp");
        fs::write(&tmp, json::stringify(&self.to_json()))?;
        fs::rename(&tmp, self.file_path())
    }

    pub fn media_by_id(&self, id: u64) -> Option<&MediaEntry> {
        self.media.iter().find(|m| m.id == id)
    }
    pub fn media_by_rel(&self, rel: &str) -> Option<&MediaEntry> {
        self.media.iter().find(|m| m.full_rel() == rel)
    }
    pub fn dir_by_path(&self, path: &str) -> Option<&DirEntry> {
        let p = path.trim_matches('/');
        self.dirs.iter().find(|d| d.full_path() == p)
    }
    pub fn dir_by_id(&self, id: u64) -> Option<&DirEntry> {
        self.dirs.iter().find(|d| d.id == id)
    }
    pub fn user_by_name(&self, name: &str) -> Option<&UserEntry> {
        self.users.iter().find(|u| u.name.eq_ignore_ascii_case(name))
    }
    pub fn user_by_id(&self, id: u64) -> Option<&UserEntry> {
        self.users.iter().find(|u| u.id == id)
    }
    pub fn sharing_by_key(&self, key: &str) -> Option<&SharingEntry> {
        self.sharings.iter().find(|s| s.key == key)
    }

    pub fn to_json(&self) -> Value {
        let mut root = Value::obj();
        root.set("nextId", Value::from(self.next_id as i64));
        root.set("indexedAt", Value::from(self.indexed_at as i64));
        let mut media = Value::arr();
        for m in &self.media {
            let mut o = Value::obj();
            o.set("id", Value::from(m.id as i64));
            o.set("name", Value::Str(m.name.clone()));
            o.set("directory", Value::Str(m.directory.clone()));
            o.set("isVideo", Value::Bool(m.is_video));
            o.set("width", Value::from(m.width as i64));
            o.set("height", Value::from(m.height as i64));
            o.set("fileSize", Value::from(m.file_size as i64));
            o.set("creationDate", Value::from(m.creation_date as i64));
            set_opt(&mut o, "creationDateOffset", &m.creation_date_offset);
            set_opt(&mut o, "title", &m.title);
            set_opt(&mut o, "caption", &m.caption);
            o.set("keywords", Value::Arr(m.keywords.iter().map(|k| Value::Str(k.clone())).collect()));
            o.set("rating", Value::from(m.rating as i64));
            set_opt(&mut o, "cameraMake", &m.camera_make);
            set_opt(&mut o, "cameraModel", &m.camera_model);
            set_opt(&mut o, "lens", &m.lens);
            o.set("iso", m.iso.map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
            o.set("fStop", m.f_stop.map(Value::from).unwrap_or(Value::Null));
            o.set("exposure", m.exposure.map(Value::from).unwrap_or(Value::Null));
            o.set("focalLength", m.focal_length.map(Value::from).unwrap_or(Value::Null));
            if let Some((a, b)) = m.gps {
                o.set("gps", Value::Arr(vec![Value::from(a), Value::from(b)]));
            }
            o.set("duration", Value::from(m.duration));
            o.set("bitRate", m.bit_rate.map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
            o.set("mtime", Value::from(m.mtime as i64));
            media.push(o);
        }
        root.set("media", media);
        let mut dirs = Value::arr();
        for d in &self.dirs {
            let mut o = Value::obj();
            o.set("id", Value::from(d.id as i64));
            o.set("path", Value::Str(d.path.clone()));
            o.set("name", Value::Str(d.name.clone()));
            o.set("lastModified", Value::from(d.last_modified as i64));
            o.set("mediaCount", Value::from(d.media_count as i64));
            o.set("recursiveMediaCount", Value::from(d.recursive_media_count as i64));
            o.set("youngestMedia", d.youngest_media.map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
            o.set("oldestMedia", d.oldest_media.map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
            o.set("cover", d.cover.map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
            dirs.push(o);
        }
        root.set("dirs", dirs);
        let mut mf = Value::arr();
        for f in &self.metafiles {
            let mut o = Value::obj();
            o.set("id", Value::from(f.id as i64));
            o.set("name", Value::Str(f.name.clone()));
            o.set("directory", Value::Str(f.directory.clone()));
            mf.push(o);
        }
        root.set("metafiles", mf);
        let mut users = Value::arr();
        for u in &self.users {
            let mut o = Value::obj();
            o.set("id", Value::from(u.id as i64));
            o.set("name", Value::Str(u.name.clone()));
            o.set("role", Value::from(u.role as i64));
            o.set("passwordHash", Value::Str(u.password_hash.clone()));
            set_opt(&mut o, "oidcSubject", &u.oidc_subject);
            users.push(o);
        }
        root.set("users", users);
        let mut albums = Value::arr();
        for a in &self.albums {
            let mut o = Value::obj();
            o.set("id", Value::from(a.id as i64));
            o.set("name", Value::Str(a.name.clone()));
            o.set("media", Value::Arr(a.media.iter().map(|v| Value::from(*v as i64)).collect()));
            o.set("cover", a.cover.map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
            o.set("created", Value::from(a.created as i64));
            albums.push(o);
        }
        root.set("albums", albums);
        let mut sharings = Value::arr();
        for s in &self.sharings {
            let mut o = Value::obj();
            o.set("id", Value::from(s.id as i64));
            o.set("key", Value::Str(s.key.clone()));
            o.set("query", s.query.clone());
            set_opt(&mut o, "passwordHash", &s.password_hash);
            o.set("validUntil", s.valid_until.map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
            o.set("preventDownload", Value::Bool(s.prevent_download));
            o.set("created", Value::from(s.created as i64));
            sharings.push(o);
        }
        root.set("sharings", sharings);
        root
    }

    pub fn from_json(&mut self, root: &Value) {
        self.next_id = root.get("nextId").and_then(|v| v.as_u64()).unwrap_or(1);
        self.indexed_at = root.get("indexedAt").and_then(|v| v.as_i64()).unwrap_or(0);
        if let Some(arr) = root.get("media").and_then(|v| v.as_arr()) {
            for x in arr {
                let g = |k: &str| x.get(k);
                let gps = g("gps").and_then(|v| v.as_arr()).and_then(|a| {
                    Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?))
                });
                self.media.push(MediaEntry {
                    id: gu(x, "id"),
                    name: gs(x, "name"),
                    directory: gs(x, "directory"),
                    is_video: x.get("isVideo").and_then(|v| v.as_bool()).unwrap_or(false),
                    width: gi(x, "width") as u32,
                    height: gi(x, "height") as u32,
                    file_size: gi(x, "fileSize") as u64,
                    creation_date: gi(x, "creationDate"),
                    creation_date_offset: gopt(x, "creationDateOffset"),
                    title: gopt(x, "title"),
                    caption: gopt(x, "caption"),
                    keywords: g("keywords").map(json::str_array).unwrap_or_default(),
                    rating: gi(x, "rating") as u32,
                    camera_make: gopt(x, "cameraMake"),
                    camera_model: gopt(x, "cameraModel"),
                    lens: gopt(x, "lens"),
                    iso: g("iso").and_then(|v| v.as_u64()).map(|v| v as u32),
                    f_stop: g("fStop").and_then(|v| v.as_f64()),
                    exposure: g("exposure").and_then(|v| v.as_f64()),
                    focal_length: g("focalLength").and_then(|v| v.as_f64()),
                    gps,
                    duration: g("duration").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    bit_rate: g("bitRate").and_then(|v| v.as_u64()),
                    mtime: gi(x, "mtime"),
                });
            }
        }
        if let Some(arr) = root.get("dirs").and_then(|v| v.as_arr()) {
            for x in arr {
                self.dirs.push(DirEntry {
                    id: gu(x, "id"),
                    path: gs(x, "path"),
                    name: gs(x, "name"),
                    last_modified: gi(x, "lastModified"),
                    media_count: gi(x, "mediaCount") as u64,
                    recursive_media_count: gi(x, "recursiveMediaCount") as u64,
                    youngest_media: x.get("youngestMedia").and_then(|v| v.as_i64()),
                    oldest_media: x.get("oldestMedia").and_then(|v| v.as_i64()),
                    cover: x.get("cover").and_then(|v| v.as_u64()),
                });
            }
        }
        if let Some(arr) = root.get("metafiles").and_then(|v| v.as_arr()) {
            for x in arr {
                self.metafiles.push(MetaFileEntry {
                    id: gu(x, "id"),
                    name: gs(x, "name"),
                    directory: gs(x, "directory"),
                });
            }
        }
        if let Some(arr) = root.get("users").and_then(|v| v.as_arr()) {
            for x in arr {
                self.users.push(UserEntry {
                    id: gu(x, "id"),
                    name: gs(x, "name"),
                    role: gi(x, "role"),
                    password_hash: gs(x, "passwordHash"),
                    oidc_subject: gopt(x, "oidcSubject"),
                });
            }
        }
        if let Some(arr) = root.get("albums").and_then(|v| v.as_arr()) {
            for x in arr {
                self.albums.push(AlbumEntry {
                    id: gu(x, "id"),
                    name: gs(x, "name"),
                    media: x.get("media").and_then(|v| v.as_arr()).map(|a| a.iter().filter_map(|v| v.as_u64()).collect()).unwrap_or_default(),
                    cover: x.get("cover").and_then(|v| v.as_u64()),
                    created: gi(x, "created"),
                });
            }
        }
        if let Some(arr) = root.get("sharings").and_then(|v| v.as_arr()) {
            for x in arr {
                self.sharings.push(SharingEntry {
                    id: gu(x, "id"),
                    key: gs(x, "key"),
                    query: x.get("query").cloned().unwrap_or_else(Value::obj),
                    password_hash: gopt(x, "passwordHash"),
                    valid_until: x.get("validUntil").and_then(|v| v.as_i64()),
                    prevent_download: x.get("preventDownload").and_then(|v| v.as_bool()).unwrap_or(false),
                    created: gi(x, "created"),
                });
            }
        }
    }

    /// Ensure the default admin user exists (matching PiGallery 2's `admin`/`admin` default).
    pub fn ensure_default_user(&mut self) {
        if self.users.is_empty() {
            let hash = crate::bcrypt::hash_password("admin", 10).unwrap_or_default();
            let id = self.alloc_id();
            self.users.push(UserEntry {
                id,
                name: "admin".into(),
                role: 4,
                password_hash: hash,
                oidc_subject: None,
            });
        }
    }

    /// Import enforced users from config (password encrypted with bcrypt on first load).
    pub fn enforce_users(&mut self, enforced: &[Value]) {
        for u in enforced {
            let name = match u.get("name").and_then(|v| v.as_str()) { Some(n) => n, None => continue };
            if self.user_by_name(name).is_some() {
                continue;
            }
            let role = u.get("role").and_then(|v| v.as_i64()).unwrap_or(3);
            let hash = u.get("encryptedPassword").and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .or_else(|| u.get("password").and_then(|v| v.as_str()).filter(|s| !s.is_empty())
                    .and_then(|p| crate::bcrypt::hash_password(p, 10).ok()))
                .unwrap_or_default();
            if hash.is_empty() {
                eprintln!("[users] enforced user '{}' has no password", name);
                continue;
            }
            let id = self.alloc_id();
            self.users.push(UserEntry {
                id,
                name: name.to_string(),
                role,
                password_hash: hash,
                oidc_subject: None,
            });
        }
    }

    pub fn dir_map(&self) -> BTreeMap<String, u64> {
        self.dirs.iter().map(|d| (d.full_path(), d.id)).collect()
    }
}

fn set_opt(o: &mut Value, k: &str, v: &Option<String>) {
    o.set(k, v.as_ref().map(|s| Value::Str(s.clone())).unwrap_or(Value::Null));
}
fn gs(o: &Value, k: &str) -> String {
    o.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string()
}
fn gi(o: &Value, k: &str) -> i64 {
    o.get(k).and_then(|v| v.as_i64()).unwrap_or(0)
}
fn gu(o: &Value, k: &str) -> u64 {
    o.get(k).and_then(|v| v.as_u64()).unwrap_or(0)
}
fn gopt(o: &Value, k: &str) -> Option<String> {
    o.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string())
}

/// Case-sensitive glob match supporting `*` (any chars including '/') and `?` (one char).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut match_t = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            match_t = ti;
            pi += 1;
        } else if let Some(sp) = star {
            pi = sp + 1;
            match_t += 1;
            ti = match_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub fn random_key(len: usize) -> String {
    const ALPHA: &[u8; 62] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let bytes = crypto::random_bytes(len);
    bytes.iter().map(|b| ALPHA[(*b as usize) % ALPHA.len()] as char).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn globs() {
        assert!(glob_match("temp*", "temp123"));
        assert!(glob_match("/photos/private/*", "/photos/private/2024/a.jpg"));
        assert!(glob_match("a?c", "abc"));
        assert!(!glob_match("a?c", "ac"));
    }
    #[test]
    fn json_roundtrip() {
        let mut db = Database::new(std::path::Path::new("target_test_db"));
        db.ensure_default_user();
        let m = MediaEntry {
            id: db.alloc_id(), name: "a.jpg".into(), directory: "2024/06".into(),
            is_video: false, width: 800, height: 600, file_size: 12345,
            creation_date: 1718454645000, creation_date_offset: None,
            title: Some("Sunset".into()), caption: None,
            keywords: vec!["beach".into()], rating: 4,
            camera_make: Some("Canon".into()), camera_model: Some("EOS R6".into()), lens: None,
            iso: Some(100), f_stop: Some(2.8), exposure: Some(0.01), focal_length: Some(35.0),
            gps: Some((30.5, 104.0)), duration: 0.0, bit_rate: None, mtime: 0,
        };
        db.media.push(m);
        let s = json::stringify(&db.to_json());
        let mut db2 = Database::new(std::path::Path::new("target_test_db"));
        db2.from_json(&json::parse(&s).unwrap());
        assert_eq!(db2.media.len(), 1);
        assert_eq!(db2.media[0].title.as_deref(), Some("Sunset"));
        assert_eq!(db2.users.len(), 1);
        let _ = std::fs::remove_dir_all("target_test_db");
    }
}
