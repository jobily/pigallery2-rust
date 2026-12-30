//! PiGallery 2 compatible configuration (config.json + CLI overrides).

use crate::crypto;
use crate::json::{self, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub const APP_VERSION: &str = "4.0.1-edge-rust";

pub struct Config {
    pub root: Value,
    pub path: PathBuf,
    pub client: Value,
    pub run_diagnostics: bool,
    pub up_time: String,
}

fn default_config() -> Value {
    json::parse(DEFAULT_CONFIG_JSON).expect("valid default config")
}

impl Config {
    pub fn load() -> Self {
        let mut path = PathBuf::from("config.json");
        let mut cli: Vec<(String, String)> = Vec::new();
        let mut run_diagnostics = false;

        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            if arg == "--config-path" {
                if let Some(v) = args.next() {
                    path = PathBuf::from(v);
                }
            } else if arg.starts_with("--config-path=") {
                path = PathBuf::from(&arg["--config-path=".len()..]);
            } else if arg == "--run-diagnostics" {
                run_diagnostics = true;
            } else if arg == "-h" || arg == "--help" {
                print_help();
                std::process::exit(0);
            } else if let Some(rest) = arg.strip_prefix("--") {
                let (k, v) = match rest.split_once('=') {
                    Some((k, v)) => (k.to_string(), v.to_string()),
                    None => {
                        if let Some(v) = args.next() {
                            (rest.to_string(), v)
                        } else {
                            (rest.to_string(), "true".to_string())
                        }
                    }
                };
                cli.push((k, v));
            }
        }

        let mut root = default_config();
        if path.exists() {
            match fs::read_to_string(&path) {
                Ok(s) => match json::parse(&s) {
                    Ok(v) => {
                        // Only override keys present in the default config (typeconfig behaviour)
                        root = merge_known(&root, &v);
                    }
                    Err(e) => eprintln!("[config] failed to parse {}: {}", path.display(), e),
                },
                Err(e) => eprintln!("[config] failed to read {}: {}", path.display(), e),
            }
        } else if !run_diagnostics {
            let _ = Self::write_file(&path, &root);
        }

        // CLI overrides: --Server-port=1234 -> Server.port, --Media-folder=/p -> Media.folder
        for (k, v) in cli {
            let dotted = cli_key_to_path(&root, &k);
            let existing = json::get_path(&root, &dotted).cloned();
            let parsed = match existing {
                Some(Value::Bool(_)) => Some(Value::Bool(v == "true" || v == "1")),
                Some(Value::Num(_)) => v.parse::<f64>().ok().map(Value::Num),
                Some(Value::Arr(_)) => Some(Value::Arr(v.split(';').map(|s| Value::Str(s.to_string())).collect())),
                _ => Some(Value::Str(v.clone())),
            };
            if let Some(pv) = parsed {
                json::set_path(&mut root, &dotted, pv);
            }
        }

        // Generate session secret if missing
        let sec = root.get("Server").and_then(|s| s.get("sessionSecret"));
        let has_secret = sec.and_then(|v| v.as_arr()).map(|a| !a.is_empty()).unwrap_or(false);
        if !has_secret {
            let secrets = vec![
                Value::Str(hex_random(64)),
                Value::Str(hex_random(64)),
                Value::Str(hex_random(64)),
            ];
            root.get_mut("Server").unwrap().set("sessionSecret", Value::Arr(secrets));
            if !run_diagnostics {
                let _ = Self::write_file(&path, &root);
            }
        }

        let client = client_config(&root);
        Config {
            root,
            path,
            client,
            run_diagnostics,
            up_time: now_iso(),
        }
    }

    pub fn write_file(path: &Path, root: &Value) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        fs::write(path, json::stringify_pretty(root))
    }

    pub fn save(&self) -> std::io::Result<()> {
        Self::write_file(&self.path, &self.root)
    }

    pub fn get(&self, path: &str) -> Option<&Value> {
        json::get_path(&self.root, &json::parse_path(path))
    }
    pub fn str(&self, path: &str, default: &str) -> String {
        self.get(path).and_then(|v| v.as_str()).unwrap_or(default).to_string()
    }
    pub fn num(&self, path: &str, default: f64) -> f64 {
        self.get(path).and_then(|v| v.as_f64()).unwrap_or(default)
    }
    pub fn boolean(&self, path: &str, default: bool) -> bool {
        self.get(path).and_then(|v| v.as_bool()).unwrap_or(default)
    }
    pub fn strings(&self, path: &str) -> Vec<String> {
        self.get(path).map(json::str_array).unwrap_or_default()
    }

    pub fn port(&self) -> u16 {
        self.num("Server.port", 80.0) as u16
    }
    pub fn host(&self) -> String {
        self.str("Server.host", "0.0.0.0")
    }
    pub fn api_path(&self) -> String {
        let p = self.str("Server.apiPath", "/pgapi");
        if p.starts_with('/') { p } else { format!("/{}", p) }
    }
    pub fn url_base(&self) -> String {
        let b = self.str("Server.urlBase", "").trim().trim_matches('/').to_string();
        if b.is_empty() { String::new() } else { format!("/{}", b) }
    }
    pub fn app_url(&self) -> String {
        let b = self.url_base();
        if b.is_empty() { "/".into() } else { format!("{}/", b) }
    }
    pub fn api_url(&self, parts: &[&str]) -> String {
        let mut s = format!("{}{}", self.url_base(), self.api_path());
        for p in parts {
            s.push('/');
            s.push_str(p.trim_matches('/'));
        }
        s
    }
    pub fn frontend_folder(&self) -> Option<PathBuf> {
        if !self.boolean("Frontend.enabled", true) { return None; }
        let f = self.str("Frontend.folder", "");
        if !f.trim().is_empty() {
            let p = resolve_path(f.trim());
            if p.join("index.html").is_file() { return Some(p); }
        }
        // Auto-detect an external Angular dist build next to cwd or the binary
        for cand in ["dist", "frontend/dist", "www"] {
            let p = resolve_path(cand);
            if p.join("index.html").is_file() { return Some(p); }
        }
        None
    }
    pub fn media_folder(&self) -> PathBuf {
        resolve_path(&self.str("Media.folder", "demo/images"))
    }
    pub fn temp_folder(&self) -> PathBuf {
        resolve_path(&self.str("Media.tempFolder", "demo/tmp"))
    }
    pub fn db_folder(&self) -> PathBuf {
        resolve_path(&self.str("Database.dbFolder", "db"))
    }
    pub fn sqlite_db_filename(&self) -> String {
        let name = self.str("Database.sqlite.DBFileName", "sqlite.db");
        if name.is_empty() { "sqlite.db".to_string() } else { name }
    }
    pub fn sqlite_db_path(&self) -> PathBuf {
        self.db_folder().join(self.sqlite_db_filename())
    }
    pub fn thumbnail_sizes(&self) -> Vec<u64> {
        self.get("Media.Photo.thumbnailSizes")
            .and_then(|v| v.as_arr())
            .map(|a| a.iter().filter_map(|x| x.as_u64()).collect())
            .unwrap_or_else(|| vec![320, 540, 1080, 2160])
    }
    pub fn icon_size(&self) -> u64 {
        self.num("Media.Photo.iconSize", 45.0) as u64
    }
    pub fn supported_photos(&self) -> Vec<String> {
        self.strings("Media.Photo.supportedFormats")
    }
    pub fn supported_videos(&self) -> Vec<String> {
        let mut v = self.strings("Media.Video.supportedFormats");
        if self.boolean("Media.Video.enabled", true) {
            v.extend(self.strings("Media.Video.supportedFormatsWithTranscoding"));
        }
        v
    }
    pub fn supported_metafiles(&self) -> Vec<String> {
        self.strings("MetaFile.supportedFormats")
    }
    pub fn session_secret(&self) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(secrets) = self.get("Server.sessionSecret").and_then(|v| v.as_arr()) {
            for s in secrets {
                if let Some(s) = s.as_str() {
                    out.extend_from_slice(s.as_bytes());
                }
            }
        }
        if out.is_empty() {
            out.extend_from_slice(APP_VERSION.as_bytes());
        }
        out
    }
    pub fn session_timeout_ms(&self) -> u64 {
        self.num("Server.sessionTimeout", 1000.0 * 60.0 * 60.0 * 24.0 * 7.0) as u64
    }
    pub fn languages(&self) -> Vec<String> {
        self.strings("Server.languages")
    }
    pub fn auth_required(&self) -> bool {
        self.boolean("Users.authenticationRequired", true)
    }
    pub fn unauthenticated_role(&self) -> i64 {
        self.num("Users.unAuthenticatedUserRole", 4.0) as i64
    }
    pub fn upload_enabled(&self) -> bool {
        self.boolean("Upload.enabled", false)
    }
    pub fn upload_min_role(&self) -> i64 {
        self.num("Upload.minimumRole", 4.0) as i64
    }
    pub fn sharing_enabled(&self) -> bool {
        self.boolean("Sharing.enabled", true) && self.auth_required()
    }
    pub fn sharing_password_required(&self) -> bool {
        self.boolean("Sharing.passwordRequired", false)
    }
    pub fn zip_enabled(&self) -> bool {
        self.boolean("Gallery.NavBar.enableDownloadZip", true)
    }
    pub fn exclude_folders(&self) -> Vec<String> {
        self.strings("Indexing.excludeFolderList")
    }
    pub fn exclude_files(&self) -> Vec<String> {
        self.strings("Indexing.excludeFilenameList")
    }
    pub fn exclude_marker_files(&self) -> Vec<String> {
        self.strings("Indexing.excludeFileList")
    }
    pub fn theme_css(&self) -> String {
        let selected = self.str("Gallery.Themes.selectedTheme", "modern");
        let themes = self.get("Gallery.Themes.availableThemes").and_then(|v| v.as_arr());
        let mut css = String::new();
        if let Some(themes) = themes {
            for t in themes {
                if t.get("name").and_then(|v| v.as_str()) == Some(selected.as_str()) {
                    css = t.get("theme").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    break;
                }
            }
        }
        css
    }
    pub fn diagnostics(&self) -> Vec<String> {
        let mut out = Vec::new();
        let media = self.media_folder();
        if !media.exists() {
            out.push(format!("Media folder does not exist: {}", media.display()));
        } else if !media.is_dir() {
            out.push(format!("Media folder is not a directory: {}", media.display()));
        }
        let temp = self.temp_folder();
        if let Err(e) = fs::create_dir_all(&temp) {
            out.push(format!("Temp folder not writable ({}): {}", temp.display(), e));
        }
        let db = self.db_folder();
        if let Err(e) = fs::create_dir_all(&db) {
            out.push(format!("DB folder not writable ({}): {}", db.display(), e));
        }
        if !self.auth_required() {
            out.push("Password protection is disabled; anyone can access the gallery".into());
        }
        out
    }
}

fn hex_random(n: usize) -> String {
    crypto::hex(&crypto::random_bytes(n))
}

fn now_iso() -> String {
    // Unix epoch seconds -> UTC date/time (civil_from_days algorithm)
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let days = secs.div_euclid(86400);
    let sod = secs.rem_euclid(86400);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z", y, m, d, sod / 3600, (sod % 3600) / 60, sod % 60)
}

fn resolve_path(p: &str) -> PathBuf {
    let path = PathBuf::from(p);
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(path)
    }
}

fn cli_key_to_path(root: &Value, k: &str) -> Vec<String> {
    // PiGallery 2 style: --Server-port=8080, --Media-tempFolder=/p, --Server-Log-level=silly
    if k.contains('.') {
        return json::parse_path(k);
    }
    let parts: Vec<&str> = k.split('-').collect();
    if parts.len() < 2 {
        return vec![k.to_string()];
    }
    let mut out = Vec::new();
    let mut cur = root;
    let mut buf = parts[0].to_string();
    for part in &parts[1..] {
        let candidate = format!("{}-{}", buf, part);
        if matches!(cur.get(&candidate), Some(Value::Obj(_))) {
            out.push(candidate.clone());
            cur = cur.get(&candidate).unwrap();
            buf = (*part).to_string();
        } else if matches!(cur.get(&buf), Some(Value::Obj(_))) {
            let child = cur.get(&buf).unwrap();
            if child.get(part).is_some() {
                out.push(std::mem::take(&mut buf));
                cur = child;
                buf = (*part).to_string();
            } else {
                buf.push('-');
                buf.push_str(part);
            }
        } else {
            buf.push('-');
            buf.push_str(part);
        }
    }
    out.push(buf);
    out
}

fn merge_known(default: &Value, user: &Value) -> Value {
    match (default, user) {
        (Value::Obj(d), Value::Obj(u)) => {
            let mut out = d.clone();
            for (k, v) in u {
                if let Some((_, existing)) = out.iter_mut().find(|(dk, _)| dk == k) {
                    *existing = merge_known(existing, v);
                }
            }
            Value::Obj(out)
        }
        _ => user.clone(),
    }
}

/// Build the client-visible config (skip secret-tagged fields).
pub fn client_config(root: &Value) -> Value {
    let mut c = root.clone();
    if let Some(server) = c.get_mut("Server") {
        server.set("sessionSecret", Value::Arr(Vec::new()));
    }
    if let Some(fe) = c.get_mut("Frontend") {
        fe.set("folder", Value::Str(String::new()));
    }
    if let Some(db) = c.get_mut("Database") {
        if let Some(mysql) = db.get_mut("mysql") {
            mysql.set("password", Value::Str(String::new()));
        }
    }
    if let Some(users) = c.get_mut("Users") {
        if let Some(oidc) = users.get_mut("oidc") {
            oidc.set("clientSecret", Value::Str(String::new()));
        }
        if let Some(enforced) = users.get_mut("enforcedUsers") {
            if let Some(arr) = enforced.as_arr() {
                let mut cleaned = Vec::new();
                for u in arr {
                    let mut u = u.clone();
                    u.set("password", Value::Str(String::new()));
                    if let Some(s) = u.get("encryptedPassword").and_then(|v| v.as_str()) {
                        if !s.is_empty() {
                            u.set("encryptedPassword", Value::Str("********".into()));
                        }
                    }
                    cleaned.push(u);
                }
                *enforced = Value::Arr(cleaned);
            }
        }
    }
    c.set("Environment", Value::Null);
    c
}

fn print_help() {
    println!("PiGallery 2 (Rust) - zero-dependency Rust rewrite of PiGallery 2 backend");
    println!();
    println!("Usage: pigallery2-rust [options]");
    println!();
    println!("  --config-path=<path>          config.json location (default: ./config.json)");
    println!("  --Server-port=<port>          HTTP port (default: 80)");
    println!("  --Server-host=<host>          Bind address (default: 0.0.0.0)");
    println!("  --Media-folder=<path>         Photos/videos folder (default: demo/images)");
    println!("  --Media-tempFolder=<path>     Thumbnail cache folder (default: demo/tmp)");
    println!("  --Database-dbFolder=<path>    SQLite index folder (default: db)");
    println!("  --Database-sqlite-DBFileName=<name> SQLite file name (default: sqlite.db)");
    println!("  --Users-suppressDefUserWarn=true");
    println!("  --run-diagnostics             Check configuration and exit");
    println!("  -h, --help                    Show this help");
}

pub const DEFAULT_CONFIG_JSON: &str = r#"{
  "Server": {
    "port": 8080,
    "host": "0.0.0.0",
    "apiPath": "/pgapi",
    "urlBase": "",
    "publicUrl": "",
    "applicationTitle": "PiGallery 2",
    "sessionSecret": [],
    "sessionTimeout": 604800000,
    "trustProxy": "false",
    "languages": ["en", "zh-CN", "zh-TW", "de", "fr", "es", "it", "ja", "ko", "pt", "ru", "nl", "pl", "sv", "tr", "uk", "cs", "da", "fi", "no", "hu", "ro", "el", "bg", "hr", "sk", "sl", "sr", "vi", "th", "id", "ar", "he", "fa", "hi"],
    "customHTMLHead": "",
    "svgIcon": {
      "viewBox": "0 0 512 512",
      "items": "<path d=\"M185.92 0.042c-3.1 0.2-6.27 1.09-9.15 3.16-16.09-8.06-25.57 1.69-23.5 14.76-5.3 4.01-10.77 7.85-6.32 20.69-4.83 4.51-5.27 11.17-1.22 20.89-4.57 7.13-3.09 13.94 1.47 20.45-5.05 10.26 3.75 20.51 6.24 23.94-1 6.68-0.5 13.46 11.02 21.39-1.22 10.01 5.75 14.42 12.42 19.05 12.57 8.18 17.21 7.24 27.09 10.33v55.1c-32.97 0-59.7 26.75-59.7 59.75v179.24c0 33 26.73 59.75 59.7 59.75h358.21c32.97 0 59.7-26.75 59.7-59.75V266.5c0-33-26.73-59.75-59.7-59.75H326.06c-15.83 0-31.02 6.3-42.21 17.51l-24.72 24.74c-11.19 11.2-26.38 17.5-42.21 17.5z\"/>"
    },
    "reloadClientOnServerUpdate": true,
    "hideSponsorLinks": false,
    "Log": { "level": "info", "sqlLevel": "error", "file": "", "logServerTiming": false }
  },
  "Frontend": {
    "folder": "",
    "enabled": true
  },
  "Database": {
    "type": "sqlite",
    "dbFolder": "db",
    "sqlite": { "DBFileName": "sqlite.db", "accentInsensitiveSearch": false },
    "mysql": { "host": "localhost", "port": 3306, "database": "pigallery2", "username": "", "password": "" }
  },
  "Users": {
    "authenticationRequired": true,
    "unAuthenticatedUserRole": 4,
    "suppressDefUserWarn": false,
    "enforcedUsers": [],
    "allowQuery": { "type": 100, "value": "" },
    "blockQuery": { "type": 100, "value": "" },
    "allowDirectoryList": [],
    "blockDirectoryList": [],
    "oidc": {
      "enabled": false, "displayName": "", "issuerUrl": "", "clientId": "",
      "clientSecret": "", "redirectUri": "", "scopes": ["openid", "profile", "email"],
      "usernameClaim": "preferred_username", "emailClaim": "email",
      "allowedDomains": [], "autoCreateUser": false, "autoCreateUserRole": 2,
      "strictSecurity": false, "strictLinkMaxRole": 3
    }
  },
  "Indexing": {
    "cachedFolderTimeout": 3600000,
    "reIndexingSensitivity": 0,
    "excludeFolderList": [".Trash-1000", ".dtrash", "$RECYCLE.BIN"],
    "excludeFileList": [],
    "excludeFilenameList": []
  },
  "Media": {
    "folder": "demo/images",
    "tempFolder": "demo/tmp",
    "Photo": {
      "supportedFormats": ["gif", "jpeg", "jpg", "jpe", "png", "webp", "svg", "avif", "heic", "dng", "arw", "tiff", "jxl"],
      "thumbnailSizes": [320, 540, 1080, 2160],
      "iconSize": 45,
      "personThumbnailSize": 200,
      "concurrentThumbnailGenerations": 1,
      "concurrentThumbnailGenerationsLimit": 0
    },
    "Video": {
      "enabled": true,
      "supportedFormats": ["mp4", "webm", "ogv", "ogg"],
      "supportedFormatsWithTranscoding": ["avi", "mkv", "mov", "wmv", "flv", "mts", "m2ts", "mpg", "3gp", "m4v", "mpeg", "vob", "divx", "xvid", "ts"],
      "transcoding": { "bitRate": 5242880, "resolution": 720, "fps": 25, "format": "mp4", "mp4Codec": "libx264", "webmCodec": "libvpx", "crf": 23, "preset": "medium", "customOutputOptions": [], "customInputOptions": [] }
    },
    "LivePhoto": { "enabled": true }
  },
  "MetaFile": {
    "gpx": true,
    "markdown": true,
    "pg2conf": true,
    "supportedFormats": ["gpx", "pg2conf", "md"],
    "GPXCompressing": { "enabled": true, "onTheFly": true, "minDistance": 5, "maxMiddleDeviance": 5, "minTimeDistance": 5000 }
  },
  "Gallery": {
    "enableCache": true,
    "enableDirectorySortingByDate": false,
    "ignoreTimestampOffset": true,
    "enableOnScrollThumbnailPrioritising": true,
    "captionFirstNaming": false,
    "InlineBlogStartsOpen": false,
    "TopBlogStartsOpen": false,
    "NavBar": {
      "enableDownloadZip": true,
      "enableDirectoryFlattening": false,
      "defaultGidSize": 2,
      "showItemCount": true,
      "links": [
        { "type": "gallery" },
        { "type": "albums" },
        { "type": "faces" }
      ],
      "SortingGrouping": {
        "defaultPhotoSortingMethod": { "method": 20, "ascending": true },
        "defaultSearchSortingMethod": { "method": 20, "ascending": false },
        "defaultPhotoGroupingMethod": { "method": 20, "ascending": true },
        "defaultSearchGroupingMethod": { "method": 20, "ascending": false }
      }
    },
    "Lightbox": {
      "slideshowSpeed": 5, "captionAlwaysOn": false, "facesAlwaysOn": false,
      "loopVideos": false, "loopSlideshow": true, "loadFullImageOnZoom": true,
      "loadFullImageIfPreviewTooSmall": true
    },
    "Themes": {
      "enabled": true, "defaultMode": "auto", "selectedTheme": "modern",
      "availableThemes": [
        { "name": "classic", "theme": "nav.navbar{background-color:rgba(var(--bs-dark-rgb),1)!important;}" },
        { "name": "modern", "theme": ":root{--item-radius:.5rem;--item-border:0;}" }
      ]
    },
    "AutoUpdate": { "enable": false, "interval": 60 }
  },
  "Search": {
    "enabled": true,
    "searchCacheTimeout": 3600000,
    "maxMediaResult": 25000,
    "maxDirectoryResult": 200,
    "listDirectories": false,
    "listMetafiles": true,
    "AutoComplete": {
      "enabled": true,
      "cacheTimeout": 3600000,
      "ItemsPerCategory": { "maxItems": 20, "fileName": 2, "directory": 2, "caption": 3, "position": 3, "person": 5, "keyword": 5, "title": 3 }
    }
  },
  "AlbumCover": {
    "SearchQuery": { "type": 100, "value": "" },
    "Sorting": [ { "method": 5, "ascending": false }, { "method": 2, "ascending": false } ]
  },
  "Sharing": { "enabled": true, "passwordRequired": false, "sharingKeyLength": 8, "updateTimeout": 300000 },
  "Faces": { "enabled": true, "keywordsToPersons": true, "writeAccessMinRole": 4, "readAccessMinRole": 3 },
  "RandomPhoto": { "enabled": true },
  "Map": { "enabled": true, "useImageMarkers": true, "mapProvider": 0, "maxPreviewMarkers": 50 },
  "Duplicates": { "listingLimit": 1000 },
  "Extensions": { "enabled": false },
  "Upload": { "enabled": false, "minimumRole": 4, "enforcedDirectoryConfig": false, "maxFileSize": 104857600 },
  "Jobs": { "maxSavedProgress": 20, "mediaProcessingBatchSize": 1000, "scheduled": [] }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_is_valid() {
        let c = default_config();
        assert_eq!(json::get_path(&c, &json::parse_path("Server.apiPath")).unwrap().as_str(), Some("/pgapi"));
        assert_eq!(json::get_path(&c, &json::parse_path("Media.Photo.thumbnailSizes")).unwrap().as_arr().unwrap().len(), 4);
    }
    #[test]
    fn cli_paths() {
        let c = default_config();
        assert_eq!(cli_key_to_path(&c, "Server-port"), vec!["Server", "port"]);
        assert_eq!(cli_key_to_path(&c, "Media-tempFolder"), vec!["Media", "tempFolder"]);
        assert_eq!(cli_key_to_path(&c, "Server-Log-level"), vec!["Server", "Log", "level"]);
    }
}
