//! Persistent gallery index, users, albums and sharings (SQLite-backed, PiGallery 2 DTO compatible).
//!
//! Stores data in `Database.dbFolder/<Database.sqlite.DBFileName>` (default `db/sqlite.db`)
//! using a standard SQLite 3 file written by `crate::sqlite` (zero third-party dependencies).
//! Table/column names follow PiGallery 2's TypeORM entities (`media`, `directory`, `user`, ...).

use crate::json::{self, Value};
use crate::sqlite::{self, Cell, Table};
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
    pub faces: Vec<Face>,
}

/// A named face on a media. `box_` is the pixel region (left, top, width,
/// height) in the original image, when the source metadata had a region
/// (MWG face regions). Keyword-derived persons have no box.
#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    pub name: String,
    pub box_: Option<[u32; 4]>,
}

/// A person seen in the gallery (official PersonEntry: name + isFavourite).
#[derive(Clone, Debug, PartialEq)]
pub struct PersonEntry {
    pub id: u64,
    pub name: String,
    pub is_favourite: bool,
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
        if !self.faces.is_empty() {
            m.set("faces", Value::Arr(self.faces.iter().map(|f| {
                let mut fo = Value::obj();
                fo.set("name", Value::Str(f.name.clone()));
                if let Some([l, t, w, h]) = f.box_ {
                    let mut b = Value::obj();
                    b.set("left", Value::from(l as i64));
                    b.set("top", Value::from(t as i64));
                    b.set("width", Value::from(w as i64));
                    b.set("height", Value::from(h as i64));
                    fo.set("box", b);
                }
                fo
            }).collect()));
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
    /// Saved search album: PiGallery 2 SearchQueryDTO. None = manual album.
    pub query: Option<Value>,
    pub locked: bool,
}

#[derive(Clone, Debug)]
pub struct SharingEntry {
    pub id: u64,
    pub key: String,
    /// searchQuery: allow-list of photos (JSON SearchQueryDTO).
    pub query: Value,
    /// directoryQuery: allow-list of directories (JSON DirectorySearch).
    pub directory_query: Option<Value>,
    /// Bcrypt hash of the sharing password (None = no password).
    pub password_hash: Option<String>,
    /// Expires timestamp in ms (None = never).
    pub valid_until: Option<i64>,
    pub prevent_download: bool,
    pub default_search_view: Option<Value>,
    pub default_directory_view: Option<String>,
    pub creator_id: u64,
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
    pub persons: Vec<PersonEntry>,
    pub next_id: u64,
    pub indexed_at: i64,
    pub index_dir: PathBuf,
    pub index_file: String,
}

impl Database {
    pub fn new(index_dir: &Path) -> Self {
        Self::with_file(index_dir, "sqlite.db")
    }

    pub fn with_file(index_dir: &Path, file_name: &str) -> Self {
        let mut db = Database {
            next_id: 1,
            index_dir: index_dir.to_path_buf(),
            index_file: file_name.to_string(),
            ..Default::default()
        };
        let _ = fs::create_dir_all(index_dir);
        let path = db.file_path();
        if path.exists() {
            if let Ok(Some(tables)) = sqlite::read_tables(&path) {
                db.from_sqlite_tables(&tables);
                return db;
            }
            eprintln!("[db] {} is not a readable SQLite database; rebuilding", path.display());
        }
        // Migrate legacy index.json if present.
        let legacy = db.index_dir.join("index.json");
        if legacy.exists() {
            if let Ok(s) = fs::read_to_string(&legacy) {
                if let Ok(v) = json::parse(&s) {
                    db.from_json(&v);
                    if let Err(e) = db.save() {
                        eprintln!("[db] sqlite migration failed: {}", e);
                    } else {
                        println!("[db] migrated index.json -> {}", path.display());
                    }
                }
            }
        }
        db
    }

    pub fn file_path(&self) -> PathBuf {
        self.index_dir.join(&self.index_file)
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn save(&self) -> std::io::Result<()> {
        sqlite::write_tables(&self.to_sqlite_tables(), &self.file_path())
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

    /// Rebuild the persons table from the face regions on media entries.
    /// Keeps the isFavourite flag of existing persons; names are sorted.
    pub fn rebuild_persons(&mut self) {
        use std::collections::BTreeMap;
        let mut names: BTreeMap<String, ()> = BTreeMap::new();
        for m in &self.media {
            for f in &m.faces {
                if !f.name.is_empty() {
                    names.insert(f.name.clone(), ());
                }
            }
        }
        self.persons.retain(|p| names.contains_key(&p.name));
        let mut next_pid = self.persons.iter().map(|p| p.id).max().unwrap_or(0);
        for name in names.keys() {
            if !self.persons.iter().any(|p| &p.name == name) {
                next_pid += 1;
                self.persons.push(PersonEntry { id: next_pid, name: name.clone(), is_favourite: false });
            }
        }
        self.persons.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    }

    pub fn person_by_name(&self, name: &str) -> Option<&PersonEntry> {
        self.persons.iter().find(|p| p.name == name)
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
            if !m.faces.is_empty() {
                o.set("faces", Value::Arr(m.faces.iter().map(|f| {
                    let mut fo = Value::obj();
                    fo.set("name", Value::Str(f.name.clone()));
                    match f.box_ {
                        Some(b) => fo.set("box", Value::Arr(b.iter().map(|v| Value::from(*v as i64)).collect())),
                        None => fo.set("box", Value::Null),
                    }
                    fo
                }).collect()));
            }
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
            match &a.query {
                Some(q) => { o.set("query", q.clone()); o.set("locked", Value::Bool(a.locked)); }
                None => {}
            }
            albums.push(o);
        }
        root.set("albums", albums);
        let mut sharings = Value::arr();
        for s in &self.sharings {
            let mut o = Value::obj();
            o.set("id", Value::from(s.id as i64));
            o.set("key", Value::Str(s.key.clone()));
            o.set("query", s.query.clone());
            match &s.directory_query {
                Some(q) => { o.set("directoryQuery", q.clone()); }
                None => {}
            }
            set_opt(&mut o, "passwordHash", &s.password_hash);
            o.set("validUntil", s.valid_until.map(|v| Value::from(v as i64)).unwrap_or(Value::Null));
            o.set("preventDownload", Value::Bool(s.prevent_download));
            match &s.default_search_view {
                Some(v) => { o.set("defaultSearchView", v.clone()); }
                None => {}
            }
            match &s.default_directory_view {
                Some(v) => { o.set("defaultDirectoryView", Value::Str(v.clone())); }
                None => {}
            }
            o.set("creator", Value::from(s.creator_id as i64));
            o.set("created", Value::from(s.created as i64));
            sharings.push(o);
        }
        root.set("sharings", sharings);
        let mut persons = Value::arr();
        for p in &self.persons {
            let mut o = Value::obj();
            o.set("id", Value::from(p.id as i64));
            o.set("name", Value::Str(p.name.clone()));
            o.set("isFavourite", Value::Bool(p.is_favourite));
            persons.push(o);
        }
        root.set("persons", persons);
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
                    faces: g("faces").and_then(|v| v.as_arr()).map(|arr| {
                        arr.iter().filter_map(|f| {
                            let name = f.get("name").and_then(|v| v.as_str())?.to_string();
                            let box_ = f.get("box").and_then(|b| b.as_arr()).and_then(|a| {
                                if a.len() == 4 {
                                    Some([a[0].as_u64()? as u32, a[1].as_u64()? as u32, a[2].as_u64()? as u32, a[3].as_u64()? as u32])
                                } else { None }
                            });
                            Some(Face { name, box_ })
                        }).collect()
                    }).unwrap_or_default(),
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
                    query: x.get("query").cloned(),
                    locked: x.get("locked").and_then(|v| v.as_bool()).unwrap_or(false),
                });
            }
        }
        if let Some(arr) = root.get("sharings").and_then(|v| v.as_arr()) {
            for x in arr {
                self.sharings.push(SharingEntry {
                    id: gu(x, "id"),
                    key: gs(x, "key"),
                    query: x.get("query").cloned().unwrap_or_else(Value::obj),
                    directory_query: x.get("directoryQuery").cloned(),
                    password_hash: gopt(x, "passwordHash"),
                    valid_until: x.get("validUntil").and_then(|v| v.as_i64()),
                    prevent_download: x.get("preventDownload").and_then(|v| v.as_bool()).unwrap_or(false),
                    default_search_view: x.get("defaultSearchView").cloned(),
                    default_directory_view: gopt(x, "defaultDirectoryView"),
                    creator_id: x.get("creator").and_then(|v| v.as_u64()).unwrap_or(0),
                    created: gi(x, "created"),
                });
            }
        }
        if let Some(arr) = root.get("persons").and_then(|v| v.as_arr()) {
            for x in arr {
                self.persons.push(PersonEntry {
                    id: gu(x, "id"),
                    name: gs(x, "name"),
                    is_favourite: x.get("isFavourite").and_then(|v| v.as_bool()).unwrap_or(false),
                });
            }
        }
    }

    /// Serialize the whole database into PiGallery 2 style SQLite tables.
    pub fn to_sqlite_tables(&self) -> Vec<sqlite::Table> {
        let dir_ids = self.dir_map();
        let mut media = Table::new("media", &[
            "id", "name", "directory", "type", "metadataCaption", "metadataTitle",
            "metadataSizeWidth", "metadataSizeHeight", "metadataCreationDate",
            "metadataCreationDateOffset", "metadataFileSize", "metadataKeywords",
            "metadataRating", "metadataCameraDataMake", "metadataCameraDataModel",
            "metadataCameraDataLens", "metadataCameraDataISO", "metadataCameraDataFStop",
            "metadataCameraDataExposure", "metadataCameraDataFocalLength",
            "metadataPositionDataGPSDataLatitude", "metadataPositionDataGPSDataLongitude",
            "metadataDuration", "metadataBitRate", "metadataFaces", "mtime",
        ]);
        for m in &self.media {
            let (lat, lon) = m.gps.unwrap_or((0.0, 0.0));
            media.push(vec![
                Cell::Int(m.id as i64),
                c_str(&m.name),
                Cell::Int(*dir_ids.get(&m.directory).unwrap_or(&0) as i64),
                c_str(if m.is_video { "VideoEntity" } else { "PhotoEntity" }),
                c_opt(&m.caption),
                c_opt(&m.title),
                Cell::Int(m.width as i64),
                Cell::Int(m.height as i64),
                Cell::Int(m.creation_date),
                c_opt(&m.creation_date_offset),
                Cell::Int(m.file_size as i64),
                c_str(&json::stringify(&Value::Arr(m.keywords.iter().map(|k| Value::Str(k.clone())).collect()))),
                Cell::Int(m.rating as i64),
                c_opt(&m.camera_make),
                c_opt(&m.camera_model),
                c_opt(&m.lens),
                c_i64_opt(m.iso.map(|v| v as i64)),
                c_f64_opt(m.f_stop),
                c_f64_opt(m.exposure),
                c_f64_opt(m.focal_length),
                if m.gps.is_some() { Cell::Real(lat) } else { Cell::Null },
                if m.gps.is_some() { Cell::Real(lon) } else { Cell::Null },
                Cell::Real(m.duration),
                c_i64_opt(m.bit_rate.map(|v| v as i64)),
                if m.faces.is_empty() {
                    Cell::Null
                } else {
                    Cell::Text(json::stringify(&Value::Arr(m.faces.iter().map(|f| {
                        let mut fo = Value::obj();
                        fo.set("name", Value::Str(f.name.clone()));
                        match f.box_ {
                            Some(b) => fo.set("box", Value::Arr(b.iter().map(|v| Value::from(*v as i64)).collect())),
                            None => fo.set("box", Value::Null),
                        }
                        fo
                    }).collect())))
                },
                Cell::Int(m.mtime),
            ]);
        }

        let mut persons = Table::new("person", &["id", "name", "isFavourite"]);
        for p in &self.persons {
            persons.push(vec![
                Cell::Int(p.id as i64),
                c_str(&p.name),
                Cell::Int(p.is_favourite as i64),
            ]);
        }

        let mut dirs = Table::new("directory", &[
            "id", "name", "path", "lastModified", "mediaCount", "recursiveMediaCount",
            "youngestMedia", "oldestMedia", "cover",
        ]);
        for d in &self.dirs {
            dirs.push(vec![
                Cell::Int(d.id as i64),
                c_str(&d.name),
                c_str(&d.path),
                Cell::Int(d.last_modified),
                Cell::Int(d.media_count as i64),
                Cell::Int(d.recursive_media_count as i64),
                c_i64_opt(d.youngest_media),
                c_i64_opt(d.oldest_media),
                c_i64_opt(d.cover.map(|v| v as i64)),
            ]);
        }

        let mut users = Table::new("user", &["id", "name", "password", "role", "oidcSubject"]);
        for u in &self.users {
            users.push(vec![
                Cell::Int(u.id as i64),
                c_str(&u.name),
                c_str(&u.password_hash),
                Cell::Int(u.role),
                c_opt(&u.oidc_subject),
            ]);
        }

        let mut albums = Table::new("album", &["id", "name", "media", "cover", "created", "query", "locked"]);
        for a in &self.albums {
            albums.push(vec![
                Cell::Int(a.id as i64),
                c_str(&a.name),
                c_str(&json::stringify(&Value::Arr(a.media.iter().map(|v| Value::from(*v as i64)).collect()))),
                c_i64_opt(a.cover.map(|v| v as i64)),
                Cell::Int(a.created),
                a.query.as_ref().map(|q| c_str(&json::stringify(q))).unwrap_or(Cell::Null),
                Cell::Int(if a.locked { 1 } else { 0 }),
            ]);
        }

        let mut sharings = Table::new("sharing", &[
            "id", "sharingKey", "searchQuery", "password", "validUntil", "preventDownload", "created",
            "directoryQuery", "defaultSearchView", "defaultDirectoryView", "creator",
        ]);
        for s in &self.sharings {
            sharings.push(vec![
                Cell::Int(s.id as i64),
                c_str(&s.key),
                c_str(&json::stringify(&s.query)),
                c_opt(&s.password_hash),
                c_i64_opt(s.valid_until),
                Cell::Int(if s.prevent_download { 1 } else { 0 }),
                Cell::Int(s.created),
                s.directory_query.as_ref().map(|q| c_str(&json::stringify(q))).unwrap_or(Cell::Null),
                s.default_search_view.as_ref().map(|q| c_str(&json::stringify(q))).unwrap_or(Cell::Null),
                s.default_directory_view.as_ref().map(|v| c_str(v)).unwrap_or(Cell::Null),
                Cell::Int(s.creator_id as i64),
            ]);
        }

        let mut metafiles = Table::new("file", &["id", "name", "directory", "date"]);
        for f in &self.metafiles {
            metafiles.push(vec![
                Cell::Int(f.id as i64),
                c_str(&f.name),
                c_str(&f.directory),
                Cell::Int(0),
            ]);
        }

        let mut meta = Table::new("meta", &["key", "value"]);
        meta.push(vec![c_str("nextId"), Cell::Int(self.next_id as i64)]);
        meta.push(vec![c_str("indexedAt"), Cell::Int(self.indexed_at)]);
        meta.push(vec![c_str("schemaVersion"), Cell::Int(1)]);

        vec![media, dirs, users, albums, sharings, metafiles, persons, meta]
    }

    /// Load the database from SQLite tables written by `to_sqlite_tables`.
    pub fn from_sqlite_tables(&mut self, tables: &std::collections::BTreeMap<String, Table>) {
        if let Some(t) = tables.get("meta") {
            for row in &t.rows {
                if row.len() < 2 { continue; }
                match s_cell(&row[0]).as_str() {
                    "nextId" => self.next_id = i_cell(&row[1]).max(0) as u64,
                    "indexedAt" => self.indexed_at = i_cell(&row[1]),
                    _ => {}
                }
            }
        }
        let dir_paths: std::collections::BTreeMap<i64, String> = tables.get("directory")
            .map(|t| t.rows.iter().map(|r| {
                let name = if r.len() > 1 { s_cell(&r[1]) } else { String::new() };
                let path = if r.len() > 2 { s_cell(&r[2]) } else { String::new() };
                let full = if path.is_empty() { name } else if name.is_empty() { path } else { format!("{}/{}", path, name) };
                (i_cell(&r[0]), full)
            }).collect()).unwrap_or_default();
        if let Some(t) = tables.get("directory") {
            for r in &t.rows {
                self.dirs.push(DirEntry {
                    id: i_cell(r.get(0).unwrap_or(&Cell::Null)).max(0) as u64,
                    name: s_cell(r.get(1).unwrap_or(&Cell::Null)),
                    path: s_cell(r.get(2).unwrap_or(&Cell::Null)),
                    last_modified: i_cell(r.get(3).unwrap_or(&Cell::Null)),
                    media_count: i_cell(r.get(4).unwrap_or(&Cell::Null)).max(0) as u64,
                    recursive_media_count: i_cell(r.get(5).unwrap_or(&Cell::Null)).max(0) as u64,
                    youngest_media: c_opt_i64(r.get(6).unwrap_or(&Cell::Null)),
                    oldest_media: c_opt_i64(r.get(7).unwrap_or(&Cell::Null)),
                    cover: c_opt_i64(r.get(8).unwrap_or(&Cell::Null)).map(|v| v.max(0) as u64),
                });
            }
        }
        if let Some(t) = tables.get("media") {
            for r in &t.rows {
                let g = |i: usize| r.get(i).unwrap_or(&Cell::Null);
                let dir_id = i_cell(g(2));
                let lat = c_opt_f64(g(20));
                let lon = c_opt_f64(g(21));
                self.media.push(MediaEntry {
                    id: i_cell(g(0)).max(0) as u64,
                    name: s_cell(g(1)),
                    directory: dir_paths.get(&dir_id).cloned().unwrap_or_default(),
                    is_video: s_cell(g(3)) == "VideoEntity",
                    caption: c_opt_str(g(4)),
                    title: c_opt_str(g(5)),
                    width: i_cell(g(6)).max(0) as u32,
                    height: i_cell(g(7)).max(0) as u32,
                    creation_date: i_cell(g(8)),
                    creation_date_offset: c_opt_str(g(9)),
                    file_size: i_cell(g(10)).max(0) as u64,
                    keywords: parse_keywords(&s_cell(g(11))),
                    rating: i_cell(g(12)).max(0) as u32,
                    camera_make: c_opt_str(g(13)),
                    camera_model: c_opt_str(g(14)),
                    lens: c_opt_str(g(15)),
                    iso: c_opt_i64(g(16)).map(|v| v.max(0) as u32),
                    f_stop: c_opt_f64(g(17)),
                    exposure: c_opt_f64(g(18)),
                    focal_length: c_opt_f64(g(19)),
                    gps: match (lat, lon) { (Some(a), Some(b)) => Some((a, b)), _ => None },
                    duration: match g(22) { Cell::Real(f) => *f, Cell::Int(i) => *i as f64, _ => 0.0 },
                    bit_rate: c_opt_i64(g(23)).map(|v| v.max(0) as u64),
                    faces: parse_faces(&s_cell(g(24))),
                    mtime: i_cell(g(25)),
                });
            }
        }
        if let Some(t) = tables.get("user") {
            for r in &t.rows {
                let g = |i: usize| r.get(i).unwrap_or(&Cell::Null);
                self.users.push(UserEntry {
                    id: i_cell(g(0)).max(0) as u64,
                    name: s_cell(g(1)),
                    password_hash: s_cell(g(2)),
                    role: i_cell(g(3)),
                    oidc_subject: c_opt_str(g(4)),
                });
            }
        }
        if let Some(t) = tables.get("album") {
            for r in &t.rows {
                let g = |i: usize| r.get(i).unwrap_or(&Cell::Null);
                self.albums.push(AlbumEntry {
                    id: i_cell(g(0)).max(0) as u64,
                    name: s_cell(g(1)),
                    media: parse_id_array(&s_cell(g(2))),
                    cover: c_opt_i64(g(3)).map(|v| v.max(0) as u64),
                    created: i_cell(g(4)),
                    query: if let Cell::Text(s) = g(5) { json::parse(s).ok() } else { None },
                    locked: i_cell(g(6)) != 0,
                });
            }
        }
        if let Some(t) = tables.get("sharing") {
            for r in &t.rows {
                let g = |i: usize| r.get(i).unwrap_or(&Cell::Null);
                self.sharings.push(SharingEntry {
                    id: i_cell(g(0)).max(0) as u64,
                    key: s_cell(g(1)),
                    query: json::parse(&s_cell(g(2))).unwrap_or_else(|_| Value::obj()),
                    password_hash: c_opt_str(g(3)),
                    valid_until: c_opt_i64(g(4)),
                    prevent_download: i_cell(g(5)) != 0,
                    created: i_cell(g(6)),
                    directory_query: if let Cell::Text(s) = g(7) { json::parse(s).ok() } else { None },
                    default_search_view: if let Cell::Text(s) = g(8) { json::parse(s).ok() } else { None },
                    default_directory_view: c_opt_str(g(9)),
                    creator_id: i_cell(g(10)).max(0) as u64,
                });
            }
        }
        if let Some(t) = tables.get("file") {
            for r in &t.rows {
                let g = |i: usize| r.get(i).unwrap_or(&Cell::Null);
                self.metafiles.push(MetaFileEntry {
                    id: i_cell(g(0)).max(0) as u64,
                    name: s_cell(g(1)),
                    directory: s_cell(g(2)),
                });
            }
        }
        if let Some(t) = tables.get("person") {
            for r in &t.rows {
                let g = |i: usize| r.get(i).unwrap_or(&Cell::Null);
                self.persons.push(PersonEntry {
                    id: i_cell(g(0)).max(0) as u64,
                    name: s_cell(g(1)),
                    is_favourite: i_cell(g(2)) != 0,
                });
            }
        }
        // Safety net: keep next_id above every loaded id.
        let max_id = self.media.iter().map(|m| m.id)
            .chain(self.dirs.iter().map(|d| d.id))
            .chain(self.metafiles.iter().map(|f| f.id))
            .chain(self.users.iter().map(|u| u.id))
            .chain(self.albums.iter().map(|a| a.id))
            .chain(self.sharings.iter().map(|s| s.id))
            .chain(self.persons.iter().map(|p| p.id))
            .max().unwrap_or(0);
        if self.next_id <= max_id {
            self.next_id = max_id + 1;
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

fn c_str(s: &str) -> Cell { Cell::Text(s.to_string()) }
fn c_opt(s: &Option<String>) -> Cell {
    s.as_ref().map(|v| Cell::Text(v.clone())).unwrap_or(Cell::Null)
}
fn c_i64_opt(v: Option<i64>) -> Cell { v.map(Cell::Int).unwrap_or(Cell::Null) }
fn c_f64_opt(v: Option<f64>) -> Cell { v.map(Cell::Real).unwrap_or(Cell::Null) }
fn s_cell(c: &Cell) -> String {
    match c { Cell::Text(s) => s.clone(), Cell::Int(i) => i.to_string(), Cell::Real(f) => f.to_string(), Cell::Null => String::new() }
}
fn c_opt_str(c: &Cell) -> Option<String> {
    match c { Cell::Text(s) if !s.is_empty() => Some(s.clone()), _ => None }
}
fn c_opt_i64(c: &Cell) -> Option<i64> {
    match c { Cell::Int(i) => Some(*i), Cell::Real(f) => Some(*f as i64), _ => None }
}
fn c_opt_f64(c: &Cell) -> Option<f64> {
    match c { Cell::Real(f) => Some(*f), Cell::Int(i) => Some(*i as f64), _ => None }
}
fn i_cell(c: &Cell) -> i64 {
    match c { Cell::Int(i) => *i, Cell::Real(f) => *f as i64, Cell::Text(s) => s.parse().unwrap_or(0), Cell::Null => 0 }
}
fn parse_keywords(s: &str) -> Vec<String> {
    if s.starts_with('[') {
        if let Ok(Value::Arr(a)) = json::parse(s) {
            return a.iter().filter_map(|v| v.as_str().map(|x| x.to_string())).collect();
        }
    }
    s.split(',').map(|x| x.trim()).filter(|x| !x.is_empty()).map(|x| x.to_string()).collect()
}
fn parse_faces(s: &str) -> Vec<Face> {
    if !s.starts_with('[') { return Vec::new(); }
    if let Ok(Value::Arr(a)) = json::parse(s) {
        return a.iter().filter_map(|f| {
            let name = f.get("name").and_then(|v| v.as_str())?.to_string();
            let box_ = f.get("box").and_then(|b| b.as_arr()).and_then(|arr| {
                if arr.len() == 4 {
                    Some([arr[0].as_u64()? as u32, arr[1].as_u64()? as u32, arr[2].as_u64()? as u32, arr[3].as_u64()? as u32])
                } else { None }
            });
            Some(Face { name, box_ })
        }).collect();
    }
    Vec::new()
}
fn parse_id_array(s: &str) -> Vec<u64> {
    if s.starts_with('[') {
        if let Ok(Value::Arr(a)) = json::parse(s) {
            return a.iter().filter_map(|v| v.as_u64()).collect();
        }
    }
    Vec::new()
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
            gps: Some((30.5, 104.0)), duration: 0.0, bit_rate: None, mtime: 0, faces: Vec::new(),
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

    #[test]
    fn sqlite_roundtrip() {
        let dir = std::path::Path::new("target_test_sqlite_db");
        let _ = std::fs::remove_dir_all(dir);
        let mut db = Database::new(dir);
        db.ensure_default_user();
        let dir_id = db.alloc_id();
        db.dirs.push(DirEntry {
            id: dir_id, path: "2024".into(), name: "06".into(), last_modified: 1000,
            media_count: 1, recursive_media_count: 1, youngest_media: Some(1718454645000),
            oldest_media: Some(1718454645000), cover: Some(2),
        });
        let m = MediaEntry {
            id: db.alloc_id(), name: "a.jpg".into(), directory: "2024/06".into(),
            is_video: false, width: 800, height: 600, file_size: 12345,
            creation_date: 1718454645000, creation_date_offset: Some("+08:00".into()),
            title: Some("Sunset".into()), caption: Some("Beach".into()),
            keywords: vec!["beach".into(), "summer".into()], rating: 4,
            camera_make: Some("Canon".into()), camera_model: Some("EOS R6".into()), lens: Some("50mm".into()),
            iso: Some(100), f_stop: Some(2.8), exposure: Some(0.01), focal_length: Some(35.0),
            gps: Some((30.5, 104.0)), duration: 0.0, bit_rate: None, mtime: 1718454000,
            faces: Vec::new(),
        };
        let media_id = m.id;
        db.media.push(m);
        let album_id = db.alloc_id();
        db.albums.push(AlbumEntry {
            id: album_id, name: "Trip".into(), media: vec![media_id],
            cover: Some(media_id), created: 1234, query: None, locked: false,
        });
        let sharing_id = db.alloc_id();
        db.sharings.push(SharingEntry {
            id: sharing_id, key: "abc".into(), query: Value::obj(),
            directory_query: None, password_hash: None, valid_until: Some(9999),
            prevent_download: true, default_search_view: None,
            default_directory_view: None, creator_id: 0, created: 1234,
        });
        let mf_id = db.alloc_id();
        db.metafiles.push(MetaFileEntry { id: mf_id, name: "info.md".into(), directory: "2024/06".into() });
        db.indexed_at = 4242;
        db.save().unwrap();
        assert!(db.file_path().exists());

        let db2 = Database::new(dir);
        assert_eq!(db2.media.len(), 1);
        assert_eq!(db2.media[0].id, media_id);
        assert_eq!(db2.media[0].directory, "2024/06");
        assert_eq!(db2.media[0].title.as_deref(), Some("Sunset"));
        assert_eq!(db2.media[0].keywords, vec!["beach", "summer"]);
        assert_eq!(db2.media[0].gps, Some((30.5, 104.0)));
        assert_eq!(db2.dirs.len(), 1);
        assert_eq!(db2.users.len(), 1);
        assert_eq!(db2.albums[0].media, vec![media_id]);
        assert_eq!(db2.sharings[0].key, "abc");
        assert!(db2.sharings[0].prevent_download);
        assert_eq!(db2.metafiles.len(), 1);
        assert_eq!(db2.indexed_at, 4242);
        assert!(db2.next_id > db2.media[0].id);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn migrate_legacy_json() {
        let dir = std::path::Path::new("target_test_migrate_db");
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("index.json"), r#"{
            "nextId": 5, "indexedAt": 1234,
            "media": [{"id": 2, "name": "old.jpg", "directory": "2023", "width": 640, "height": 480,
                       "creationDate": 1670000000000, "fileSize": 999, "keywords": ["legacy"], "rating": 3}],
            "dirs": [{"id": 1, "path": "", "name": "2023", "lastModified": 1, "mediaCount": 1, "recursiveMediaCount": 1}],
            "users": [{"id": 3, "name": "admin", "role": 4, "passwordHash": "hash"}]
        }"#).unwrap();
        let db = Database::new(dir);
        assert!(db.file_path().exists());
        assert_eq!(db.file_path().file_name().unwrap(), "sqlite.db");
        assert_eq!(db.media.len(), 1);
        assert_eq!(db.media[0].name, "old.jpg");
        assert_eq!(db.media[0].directory, "2023");
        assert_eq!(db.media[0].keywords, vec!["legacy"]);
        assert_eq!(db.users.len(), 1);
        assert_eq!(db.indexed_at, 1234);
        let db2 = Database::new(dir);
        assert_eq!(db2.media.len(), 1);
        assert_eq!(db2.media[0].name, "old.jpg");
        let _ = std::fs::remove_dir_all(dir);
    }
}
