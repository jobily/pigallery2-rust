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
    "applicationTitle": "相册视频",
    "publicUrl": "",
    "urlBase": "",
    "apiPath": "/pgapi",
    "languages": [
      "cs",
      "da",
      "de",
      "en",
      "es",
      "fr",
      "hu",
      "id",
      "it",
      "nl",
      "pl",
      "pt-br",
      "ro",
      "ru",
      "sk",
      "sv",
      "zh"
    ],
    "customHTMLHead": "",
    "svgIcon": {
      "viewBox": "0 0 512 512",
      "items": "<path d=\"m185.92 0.042372c-3.1045 0.19567-6.2676 1.0899-9.1546 3.163-16.085-8.0588-25.565 1.6894-23.504 14.76-5.3047 4.0078-10.768 7.8463-6.3153 20.688-4.8283 4.5113-5.2702 11.17-1.2227 20.894-4.5731 7.1343-3.0927 13.944 1.4676 20.445-5.0506 10.26 3.7514 20.507 6.2389 23.943-0.99909 6.6761-0.49742 13.458 11.016 21.392-1.2207 10.005 5.7492 14.415 12.419 19.045 12.567 8.1824 17.213 7.2406 27.088 10.328l-0.13366-1.1862c-15.833 3e-3 -31.017 6.2997-42.211 17.506l-24.715 24.736c-11.194 11.206-26.378 17.503-42.211 17.506h-34.984c-32.972 3.6e-4 -59.702 26.751-59.701 59.749v179.24c3.6312e-4 32.997 26.729 59.746 59.701 59.747h358.21c32.972-3.6e-4 59.7-26.75 59.701-59.747v-179.24c-0.0162-23.02-13.245-43.983-34.008-53.889 3.0728-1.7781 5.0617-4.3071 6.7327-7.0379 4.1124-1.032 17.438-3.2179 20.159-14.327 7.7661-2.0112 13.273-6.2767 14.255-14.719 9.3465-4.8456 13.285-10.23 12.484-16.792 11.694-7.0704 9.9759-13.526 8.4511-19.912 9.9742-8.687 8.874-22.288-8.6236-26.461-3.1292-12.25-18.501-15.32-20.733-16.133-1.3931-4.0275-3.7026-7.9496-14.353-10.399-4.4451-8.3291-12.211-9.9464-20.904-9.9225-6.4476-10.379-14.548-6.8393-22.216-7.2124-9.6958-7.4917-13.951-3.6525-20.032-3.5572-11.02-6.8739-16.687-2.7782-24.497 0.86675l-6.6602-2.5355c-21.868 3.9146-38.57 22.031-45.765 31.84 0.78895-12.143-0.36806-36.764-14.606-53.831l-6.7327-2.3414c-3.6422-7.8167-5.3526-14.6-18.209-16.423-4.7287-3.9225-5.388-9.6636-17.627-10.162-3.9701-2.9861-7.0841-7.4205-11.972-9.091-2.5588-0.82206-5.6927-0.97346-9.6817 0.32356-6.6078-5.7069-13.63-9.3648-22.385-5.8437-9.7319-4.9749-14.082-3.5883-17.674-1.2668-1.3952-0.50821-7.2885-3.6439-14.018-4.1239-1.0094-0.071996-2.0376-0.084841-3.0724-0.019609zm1.017 13.578c10.104 0.93027 18.591 7.2129 24.705 11.86 3.989-1.297 1.8817-5.4748-0.67601-9.9264 7.4731 3.9321 13.922 8.2611 19.542 13.058 4.4921-1.7738-6e-3 -6.9333-1.6283-10.934 11.32 6.6532 15.299 11.732 19.277 16.811 4.96-2.1534 2.5609-6.4373 1.1326-10.368 7.9224 6.6257 11.087 12.731 14.482 18.808 2.4625-1.6331 5.6853-2.3301 4.5577-8.9008 5.1605 6.0597 8.5191 12.233 10.344 18.398 4.8979-1.076 4.6167-5.1376 5.7471-8.2459 4.8158 7.9142 7.0028 15.201 10.195 22.743 1.3502-0.38818 3.143-2.596 5.5002-6.3575 10.495 21.313 19.172 68.475-19.542 71.864-19.845-33.079-47.35-62.019-80.099-88.028 39.018 41.712 59.701 71.578 68.828 93.932-5.6123 8.2892-13.186 12.888-21.423 15.182h-31.496c-9.0855-1.8937-17.047-4.8048-21.968-6.9301 3.5034-0.26396 6.761-1.0578 8.553-3.265-2.8932-4.1339-16.942-6.6095-24.423-15.054 3.8384 0.62815 5.771 0.45179 8.3395-1.4727-7.7461-5.9015-16.277-11.759-20.149-18.339 3.0088 1.096 5.5764 2.7998 10.448 1.4943-6.3427-7.0404-13.489-13.382-17.696-22.065 4.1118 1.3877 8.4445 3.0751 10.271 1.9806-5.5926-6.9871-9.844-14.035-12.948-21.216 5.3821 2.7304 8.0206 3.0315 9.7326 2.5551-3.457-7.4192-8.6517-14.592-9.4172-22.461 3.6436 2.9772 7.3478 4.8776 10.904 3.8631-0.36036-4.7513-7.3377-10.044-8.4022-21.322 4.3234 2.0148 8.7693 4.2946 10.093 3.6768 0.9645-8.9987-0.93024-14.97-2.5963-20.967 9.547 3.3675 23.877 8.6978 23.48 7.6733zm202.89 68.954c-1.1657 3.2054-4.0535 6.0044-0.89552 10.015 5.3574-3.5486 11.898-6.1175 19.744-7.4399-5.0841 4.3081-3.1624 6.8795-2.228 9.7499 6.5043-2.4708 12.815-5.0123 23.175-5.0887-3.6187 2.0919-8.2066 3.8292-5.7902 8.6694 6.3098-1.3316 12.62-2.6636 25.565-0.47848-3.8128 2.0212-10.67 3.0443-8.2709 7.3281 7.289-0.095 15.142 0.67658 23.357 2.5689-4.9157 1.7295-9.1161 3.6077-6.8934 7.1673 7.6683 0.37321 18.204 1.0216 26.541 6.8085l-7.9768 3.8043c-0.96209 0.52956 13.473 5.5674 22.914 9.2263-5.2605 3.5839-10.415 6.8757-15.456 14.39 0.61731 1.3249 5.4871 2.4391 10.093 3.6768-8.059 7.9545-16.768 7.4235-20.131 10.928 2.0376 3.1622 6.0354 3.9567 10.836 4.0553-5.7375 5.5002-14.227 7.6885-21.64 11.148 1.0057 1.4663 3.2192 2.9338 9.0958 4.3043-6.9901 3.5039-14.773 6.1675-23.545 7.9223 0.73194 1.9166 5.0978 3.5087 9.1389 5.0907-8.7991 3.945-18.346 4.207-27.726 5.5201 2.9287 4.0367 5.9538 4.4791 8.9626 5.575-7.1926 2.5501-17.455 1.4514-27.215 1.0864 0.46776 2.1663 1.3155 3.4454 2.7961 4.6612h-13.75c-5.1274-1.4192-9.4503-2.9189-11.788-2.2747-0.0214 0.78201 0.12538 1.5366 0.37044 2.2747h-6.1841c-2.2143-0.16717-4.4175-0.45785-6.5995-0.87068-17.23-8.2945-37.615-23.515-35.198-47.897 21.35-11.254 56.342-20.728 113.06-27.679-41.792-1.1427-81.452 3.3317-117.9 15.905-27.674-27.57 9.2662-58.115 30.995-67.691-0.70716 4.3624-0.65582 7.2407 0.12836 8.4067 7.2901-3.7246 13.646-7.8991 22.418-10.864zm-186.04 100.82h69.97c7.9167 2e-3 15.508 3.1505 21.105 8.7538l24.717 24.736c16.798 16.816 39.584 26.262 63.343 26.259h34.984c16.486 1.9e-4 29.85 13.375 29.85 29.873v179.24c-1.9e-4 16.499-13.365 29.873-29.85 29.873h-358.21c-16.486-1.8e-4 -29.85-13.375-29.85-29.873v-179.24c1.88e-4 -16.499 13.365-29.873 29.85-29.873h34.984c23.739-0.0128 46.501-9.4579 63.285-26.259l24.775-24.736c5.582-5.5884 13.149-8.736 21.045-8.7538zm35.016 59.749c-57.625 0.10848-104.28 46.889-104.28 104.56 0 57.669 46.656 104.45 104.28 104.56 57.625-0.10848 104.28-46.889 104.28-104.56 0-57.669-46.656-104.45-104.28-104.56zm-164.18 29.873c-8.2429 9e-5 -14.925 6.6874-14.925 14.937 0.03875 8.2218 6.7096 14.866 14.925 14.866s14.886-6.6446 14.925-14.866c-9.1e-5 -8.2493-6.6823-14.937-14.925-14.937zm164.18 0c41.206 0.0135 74.603 33.447 74.603 74.684 0 41.238-33.397 74.671-74.603 74.684-41.206-0.0135-74.603-33.447-74.603-74.684 0-41.238 33.397-74.671 74.603-74.684z\"/>"
    },
    "reloadClientOnServerUpdate": true,
    "hideSponsorLinks": false,
    "sessionSecret": [],
    "port": 8080,
    "host": "0.0.0.0",
    "sessionTimeout": 604800000,
    "Log": {
      "level": "info",
      "sqlLevel": "error",
      "file": "",
      "logServerTiming": false
    }
  },
  "Frontend": {
    "folder": "",
    "enabled": true
  },
  "Database": {
    "type": "sqlite",
    "dbFolder": "db",
    "sqlite": {
      "DBFileName": "sqlite.db",
      "accentInsensitiveSearch": false
    },
    "mysql": {
      "host": "localhost",
      "port": 3306,
      "database": "pigallery2",
      "username": "",
      "password": ""
    }
  },
  "Users": {
    "authenticationRequired": true,
    "unAuthenticatedUserRole": 4,
    "enforcedUsers": [],
    "allowQuery": {
      "type": 100,
      "value": ""
    },
    "blockQuery": {
      "type": 100,
      "value": ""
    },
    "suppressDefUserWarn": false,
    "oidc": {
      "enabled": false,
      "displayName": ""
    }
  },
  "Indexing": {
    "cachedFolderTimeout": 3600000,
    "reIndexingSensitivity": 20,
    "excludeFolderList": [
      ".Trash-1000",
      ".dtrash",
      "$RECYCLE.BIN"
    ],
    "excludeFileList": [],
    "excludeFilenameList": []
  },
  "Media": {
    "Video": {
      "enabled": true,
      "supportedFormatsWithTranscoding": [
        "avi",
        "mkv",
        "mov",
        "wmv",
        "flv",
        "mts",
        "m2ts",
        "mpg",
        "3gp",
        "m4v",
        "mpeg",
        "vob",
        "divx",
        "xvid",
        "ts"
      ],
      "supportedFormats": [
        "mp4",
        "webm",
        "ogv",
        "ogg"
      ]
    },
    "Photo": {
      "iconSize": 45,
      "personThumbnailSize": 200,
      "thumbnailSizes": [
        320,
        1080
      ],
      "concurrentThumbnailGenerations": 1,
      "concurrentThumbnailGenerationsLimit": 1,
      "supportedFormats": [
        "gif",
        "jpeg",
        "jpg",
        "jpe",
        "png",
        "webp",
        "svg",
        "avif",
        "heic",
        "dng",
        "arw",
        "tiff"
      ]
    },
    "LivePhoto": {
      "enabled": true
    },
    "folder": "demo/images",
    "tempFolder": "demo/tmp"
  },
  "MetaFile": {
    "gpx": true,
    "GPXCompressing": {
      "enabled": true
    },
    "markdown": true,
    "pg2conf": true,
    "supportedFormats": [
      "gpx",
      "pg2conf",
      "md"
    ]
  },
  "Gallery": {
    "enableCache": true,
    "enableDirectorySortingByDate": true,
    "ignoreTimestampOffset": true,
    "enableOnScrollThumbnailPrioritising": true,
    "NavBar": {
      "enableDownloadZip": true,
      "enableDirectoryFlattening": false,
      "defaultGidSize": 30,
      "showItemCount": true,
      "links": [
        {
          "type": 1
        },
        {
          "type": 3
        },
        {
          "type": 2
        }
      ],
      "NavbarShowDelay": 0.3,
      "NavbarHideDelay": 0.15,
      "showScrollUpButton": 2,
      "showScrollLabel": 3,
      "SortingGrouping": {
        "defaultPhotoSortingMethod": {
          "method": 20,
          "ascending": false
        },
        "defaultSearchSortingMethod": {
          "method": 20,
          "ascending": false
        },
        "defaultPhotoGroupingMethod": {
          "method": 20,
          "ascending": false
        },
        "defaultSearchGroupingMethod": {
          "method": 20,
          "ascending": false
        }
      }
    },
    "captionFirstNaming": true,
    "Lightbox": {
      "slideshowSpeed": 5,
      "captionAlwaysOn": false,
      "facesAlwaysOn": false,
      "loopVideos": false,
      "loopSlideshow": false,
      "loadFullImageOnZoom": true,
      "loadFullImageIfPreviewTooSmall": true,
      "Titles": {
        "topLeftTitle": [
          6
        ],
        "topLeftSubtitle": [
          5
        ],
        "bottomLeftTitle": [
          10,
          9
        ],
        "bottomLeftSubtitle": [
          8
        ]
      }
    },
    "Themes": {
      "enabled": true,
      "defaultMode": 3,
      "selectedTheme": "classic",
      "availableThemes": [
        {
          "name": "classic",
          "theme": ":root nav.navbar {\n--bs-navbar-color: rgba(255, 255, 255, 0.55);\n--bs-navbar-hover-color: rgba(255, 255, 255, 0.75);\n--bs-navbar-disabled-color: rgba(255, 255, 255, 0.25);\n--bs-navbar-active-color: #fff;\n--bs-navbar-brand-color: #fff;\n--bs-navbar-brand-hover-color: #fff;\n--bs-bg-opacity: 1;\nbackground-color: rgba(var(--bs-dark-rgb), var(--bs-bg-opacity)) !important;\n}"
        },
        {
          "name": "modern",
          "theme": "/* light: a white page; darker borders and loading tiles than in Bootstrap */\nhtml:not([data-bs-theme=dark]) {\n  --bs-border-color: #d4d4d8;\n  --item-background: #e4e4e7;\n}\n/* a switch that is off: a darker knob and border than in Bootstrap */\nhtml:not([data-bs-theme=dark]) .form-switch .form-check-input:not(:checked):not(:focus) {\n  border-color: #a1a1aa;\n  --bs-form-switch-bg: url(\"data:image/svg+xml,%3csvg xmlns='http://www.w3.org/2000/svg' viewBox='-4 -4 8 8'%3e%3ccircle r='3' fill='rgba%280, 0, 0, 0.55%29'/%3e%3c/svg%3e\");\n}\n[data-bs-theme=dark] .form-switch .form-check-input:not(:checked):not(:focus) {\n  border-color: #71717a;\n  --bs-form-switch-bg: url(\"data:image/svg+xml,%3csvg xmlns='http://www.w3.org/2000/svg' viewBox='-4 -4 8 8'%3e%3ccircle r='3' fill='rgba%28255, 255, 255, 0.6%29'/%3e%3c/svg%3e\");\n}\n/* navbar links (e.g. Share): darker than the 65% of Bootstrap */\n.navbar {\n  --bs-navbar-color: rgba(var(--bs-emphasis-color-rgb), .8);\n}\n[data-bs-theme=dark] {\n  --bs-body-bg: #18181b;\n  --bs-body-bg-rgb: 24, 24, 27;\n  --bs-secondary-bg: #27272a;\n  --bs-secondary-bg-rgb: 39, 39, 42;\n  --bs-tertiary-bg: #1f1f23;\n  --bs-tertiary-bg-rgb: 31, 31, 35;\n  --item-background: #2a2a2e;\n}\n:root {\n  accent-color: var(--bs-primary);\n  --item-border: 0;\n  --item-radius: .5rem;\n  --item-hover-scale: 100%;\n  --overlay-background: linear-gradient(transparent, rgba(0, 0, 0, .65));\n  --overlay-hover-background: linear-gradient(transparent, rgba(0, 0, 0, .85));\n  --overlay-text-shadow: 0 1px 2px rgba(0, 0, 0, .6);\n  --overlay-font-size: .875rem;\n  --overlay-button-background: rgba(0, 0, 0, .35);\n  --overlay-button-hover-background: rgba(0, 0, 0, .6);\n  --lightbox-title-background: transparent;\n  --lightbox-title-opacity: .9;\n  --lightbox-title-text-shadow: 0 1px 3px rgba(0, 0, 0, .8);\n  --popover-border: 1px solid var(--bs-border-color);\n  --popover-shadow: 0 1px 2px rgba(0, 0, 0, .12), 0 8px 24px rgba(0, 0, 0, .18);\n  --separator-color: var(--bs-border-color);\n  --transition-easing: cubic-bezier(.2, .8, .2, 1);\n}\n@media (prefers-reduced-motion: no-preference) {\n  :root {\n    --item-hover-image-scale: 104%;\n    --fade-in-duration: .3s;\n  }\n}"
        }
      ]
    },
    "InlineBlogStartsOpen": false,
    "TopBlogStartsOpen": false,
    "AutoUpdate": {
      "enable": false,
      "interval": 60
    }
  },
  "Search": {
    "enabled": true,
    "searchCacheTimeout": 3600000,
    "AutoComplete": {
      "enabled": true,
      "ItemsPerCategory": {
        "maxItems": 20,
        "fileName": 2,
        "directory": 2,
        "caption": 3,
        "position": 3,
        "person": 5,
        "keyword": 5,
        "title": 3
      },
      "cacheTimeout": 3600000
    },
    "maxMediaResult": 10000,
    "maxDirectoryResult": 200,
    "listDirectories": false,
    "listMetafiles": true
  },
  "AlbumCover": {
    "SearchQuery": {
      "type": 100,
      "value": ""
    },
    "Sorting": [
      {
        "method": 30,
        "ascending": false
      },
      {
        "method": 20,
        "ascending": false
      },
      {
        "method": 40,
        "ascending": false
      }
    ]
  },
  "Sharing": {
    "enabled": true,
    "passwordRequired": false,
    "sharingKeyLength": 8
  },
  "Faces": {
    "enabled": true,
    "sorting": {
      "method": 40,
      "ascending": true
    },
    "keywordsToPersons": true,
    "writeAccessMinRole": 4,
    "readAccessMinRole": 3
  },
  "RandomPhoto": {
    "enabled": true
  },
  "Map": {
    "enabled": true,
    "useImageMarkers": true,
    "mapProvider": 1,
    "mapboxAccessToken": "",
    "customLayers": [
      {
        "name": "street",
        "url": "",
        "darkLayer": false
      }
    ],
    "maxPreviewMarkers": 50,
    "MapPathGroupConfig": [
      {
        "name": "Transportation",
        "matchers": [
          {
            "matchers": [
              "flight",
              "flying"
            ],
            "theme": {
              "color": "var(--bs-orange)",
              "dashArray": "4 8",
              "svgIcon": {
                "viewBox": "0 0 567 512",
                "items": "<path d=\"M482.3 192c34.2 0 93.7 29 93.7 64c0 36-59.5 64-93.7 64l-116.6 0L265.2 495.9c-5.7 10-16.3 16.1-27.8 16.1l-56.2 0c-10.6 0-18.3-10.2-15.4-20.4l49-171.6L112 320 68.8 377.6c-3 4-7.8 6.4-12.8 6.4l-42 0c-7.8 0-14-6.3-14-14c0-1.3 .2-2.6 .5-3.9L32 256 .5 145.9c-.4-1.3-.5-2.6-.5-3.9c0-7.8 6.3-14 14-14l42 0c5 0 9.8 2.4 12.8 6.4L112 192l102.9 0-49-171.6C162.9 10.2 170.6 0 181.2 0l56.2 0c11.5 0 22.1 6.2 27.8 16.1L365.7 192l116.6 0z\"/>"
              }
            }
          },
          {
            "matchers": [
              "drive",
              "driving"
            ],
            "theme": {
              "color": "var(--bs-orange)",
              "dashArray": "4 8",
              "svgIcon": {
                "viewBox": "0 0 640 512",
                "items": "<path d=\"M171.3 96H224v96H111.3l30.4-75.9C146.5 104 158.2 96 171.3 96zM272 192V96h81.2c9.7 0 18.9 4.4 25 12l67.2 84H272zm256.2 1L428.2 68c-18.2-22.8-45.8-36-75-36H171.3c-39.3 0-74.6 23.9-89.1 60.3L40.6 196.4C16.8 205.8 0 228.9 0 256V368c0 17.7 14.3 32 32 32H65.3c7.6 45.4 47.1 80 94.7 80s87.1-34.6 94.7-80H385.3c7.6 45.4 47.1 80 94.7 80s87.1-34.6 94.7-80H608c17.7 0 32-14.3 32-32V320c0-65.2-48.8-119-111.8-127zM434.7 368a48 48 0 1 1 90.5 32 48 48 0 1 1 -90.5-32zM160 336a48 48 0 1 1 0 96 48 48 0 1 1 0-96z\"/>"
              }
            }
          },
          {
            "matchers": [
              "ship",
              "sailing",
              "cruise"
            ],
            "theme": {
              "color": "var(--bs-orange)",
              "dashArray": "4 8",
              "svgIcon": {
                "viewBox": "0 0 576 512",
                "items": "<path d=\"M256 16c0-7 4.5-13.2 11.2-15.3s13.9 .4 17.9 6.1l224 320c3.4 4.9 3.8 11.3 1.1 16.6s-8.2 8.6-14.2 8.6H272c-8.8 0-16-7.2-16-16V16zM212.1 96.5c7 1.9 11.9 8.2 11.9 15.5V336c0 8.8-7.2 16-16 16H80c-5.7 0-11-3-13.8-8s-2.9-11-.1-16l128-224c3.6-6.3 11-9.4 18-7.5zM5.7 404.3C2.8 394.1 10.5 384 21.1 384H554.9c10.6 0 18.3 10.1 15.4 20.3l-4 14.3C550.7 473.9 500.4 512 443 512H133C75.6 512 25.3 473.9 9.7 418.7l-4-14.3z\"/>"
              }
            }
          }
        ]
      },
      {
        "name": "Sport",
        "matchers": [
          {
            "matchers": [
              "(\b|_|-)run"
            ],
            "theme": {
              "color": "var(--bs-primary)",
              "dashArray": "",
              "svgIcon": {
                "viewBox": "0 0 417 512",
                "items": "<path d=\"M320 48a48 48 0 1 0 -96 0 48 48 0 1 0 96 0zM125.7 175.5c9.9-9.9 23.4-15.5 37.5-15.5c1.9 0 3.8 .1 5.6 .3L137.6 254c-9.3 28 1.7 58.8 26.8 74.5l86.2 53.9-25.4 88.8c-4.9 17 5 34.7 22 39.6s34.7-5 39.6-22l28.7-100.4c5.9-20.6-2.6-42.6-20.7-53.9L238 299l30.9-82.4 5.1 12.3C289 264.7 323.9 288 362.7 288H384c17.7 0 32-14.3 32-32s-14.3-32-32-32H362.7c-12.9 0-24.6-7.8-29.5-19.7l-6.3-15c-14.6-35.1-44.1-61.9-80.5-73.1l-48.7-15c-11.1-3.4-22.7-5.2-34.4-5.2c-31 0-60.8 12.3-82.7 34.3L57.4 153.4c-12.5 12.5-12.5 32.8 0 45.3s32.8 12.5 45.3 0l23.1-23.1zM91.2 352H32c-17.7 0-32 14.3-32 32s14.3 32 32 32h69.6c19 0 36.2-11.2 43.9-28.5L157 361.6l-9.5-6c-17.5-10.9-30.5-26.8-37.9-44.9L91.2 352z\"/>"
              }
            }
          },
          {
            "matchers": [
              "(\b|_|-)walk"
            ],
            "theme": {
              "color": "var(--bs-primary)",
              "dashArray": "",
              "svgIcon": {
                "viewBox": "0 0 320 512",
                "items": "<path d=\"M160 48a48 48 0 1 1 96 0 48 48 0 1 1 -96 0zM126.5 199.3c-1 .4-1.9 .8-2.9 1.2l-8 3.5c-16.4 7.3-29 21.2-34.7 38.2l-2.6 7.8c-5.6 16.8-23.7 25.8-40.5 20.2s-25.8-23.7-20.2-40.5l2.6-7.8c11.4-34.1 36.6-61.9 69.4-76.5l8-3.5c20.8-9.2 43.3-14 66.1-14c44.6 0 84.8 26.8 101.9 67.9L281 232.7l21.4 10.7c15.8 7.9 22.2 27.1 14.3 42.9s-27.1 22.2-42.9 14.3L247 287.3c-10.3-5.2-18.4-13.8-22.8-24.5l-9.6-23-19.3 65.5 49.5 54c5.4 5.9 9.2 13 11.2 20.8l23 92.1c4.3 17.1-6.1 34.5-23.3 38.8s-34.5-6.1-38.8-23.3l-22-88.1-70.7-77.1c-14.8-16.1-20.3-38.6-14.7-59.7l16.9-63.5zM68.7 398l25-62.4c2.1 3 4.5 5.8 7 8.6l40.7 44.4-14.5 36.2c-2.4 6-6 11.5-10.6 16.1L54.6 502.6c-12.5 12.5-32.8 12.5-45.3 0s-12.5-32.8 0-45.3L68.7 398z\"/>"
              }
            }
          },
          {
            "matchers": [
              "(\b|_|-)hike",
              "(\b|_|-)hiking"
            ],
            "theme": {
              "color": "var(--bs-primary)",
              "dashArray": "",
              "svgIcon": {
                "viewBox": "0 0 384 512",
                "items": "<path d=\"M192 48a48 48 0 1 1 96 0 48 48 0 1 1 -96 0zm51.3 182.7L224.2 307l49.7 49.7c9 9 14.1 21.2 14.1 33.9V480c0 17.7-14.3 32-32 32s-32-14.3-32-32V397.3l-73.9-73.9c-15.8-15.8-22.2-38.6-16.9-60.3l20.4-84c8.3-34.1 42.7-54.9 76.7-46.4c19 4.8 35.6 16.4 46.4 32.7L305.1 208H336V184c0-13.3 10.7-24 24-24s24 10.7 24 24v55.8c0 .1 0 .2 0 .2s0 .2 0 .2V488c0 13.3-10.7 24-24 24s-24-10.7-24-24V272H296.6c-16 0-31-8-39.9-21.4l-13.3-20zM81.1 471.9L117.3 334c3 4.2 6.4 8.2 10.1 11.9l41.9 41.9L142.9 488.1c-4.5 17.1-22 27.3-39.1 22.8s-27.3-22-22.8-39.1zm55.5-346L101.4 266.5c-3 12.1-14.9 19.9-27.2 17.9l-47.9-8c-14-2.3-22.9-16.3-19.2-30L31.9 155c9.5-34.8 41.1-59 77.2-59h4.2c15.6 0 27.1 14.7 23.3 29.8z\"/>"
              }
            }
          },
          {
            "matchers": [
              "(\b|_|-)bike",
              "(\b|_|-)biking",
              "(\b|_|-)cycling"
            ],
            "theme": {
              "color": "var(--bs-primary)",
              "dashArray": "",
              "svgIcon": {
                "viewBox": "0 0 640 512",
                "items": "<path d=\"M400 96a48 48 0 1 0 0-96 48 48 0 1 0 0 96zm27.2 64l-61.8-48.8c-17.3-13.6-41.7-13.8-59.1-.3l-83.1 64.2c-30.7 23.8-28.5 70.8 4.3 91.6L288 305.1V416c0 17.7 14.3 32 32 32s32-14.3 32-32V288c0-10.7-5.3-20.7-14.2-26.6L295 232.9l60.3-48.5L396 217c5.7 4.5 12.7 7 20 7h64c17.7 0 32-14.3 32-32s-14.3-32-32-32H427.2zM56 384a72 72 0 1 1 144 0A72 72 0 1 1 56 384zm200 0A128 128 0 1 0 0 384a128 128 0 1 0 256 0zm184 0a72 72 0 1 1 144 0 72 72 0 1 1 -144 0zm200 0a128 128 0 1 0 -256 0 128 128 0 1 0 256 0z\"/>"
              }
            }
          },
          {
            "matchers": [
              "(\b|_|-)skiing",
              "(\b|_|-)ski"
            ],
            "theme": {
              "color": "var(--bs-primary)",
              "dashArray": "",
              "svgIcon": {
                "viewBox": "0 0 512 512",
                "items": "<path d=\"M380.7 48a48 48 0 1 1 96 0 48 48 0 1 1 -96 0zM2.7 268.9c6.1-11.8 20.6-16.3 32.4-10.2L232.7 361.3l46.2-69.2-75.1-75.1c-14.6-14.6-20.4-33.9-18.4-52.1l108.8 52 39.3 39.3c16.2 16.2 18.7 41.5 6 60.6L289.8 391l128.7 66.8c13.6 7.1 29.8 7.2 43.6 .3l15.2-7.6c11.9-5.9 26.3-1.1 32.2 10.7s1.1 26.3-10.7 32.2l-15.2 7.6c-27.5 13.7-59.9 13.5-87.2-.7L12.9 301.3C1.2 295.2-3.4 280.7 2.7 268.9zM118.9 65.6L137 74.2l8.7-17.4c4-7.9 13.6-11.1 21.5-7.2s11.1 13.6 7.2 21.5l-8.5 16.9 54.7 26.2c1.5-.7 3.1-1.4 4.7-2.1l83.4-33.4c34.2-13.7 72.8 4.2 84.5 39.2l17.1 51.2 52.1 26.1c15.8 7.9 22.2 27.1 14.3 42.9s-27.1 22.2-42.9 14.3l-58.1-29c-11.4-5.7-20-15.7-24.1-27.8l-5.8-17.3-27.3 12.1-6.8 3-6.7-3.2L151.5 116.7l-9.2 18.4c-4 7.9-13.6 11.1-21.5 7.2s-11.1-13.6-7.2-21.5l9-18-17.6-8.4c-8-3.8-11.3-13.4-7.5-21.3s13.4-11.3 21.3-7.5z\"/>"
              }
            }
          }
        ]
      },
      {
        "name": "Other paths",
        "matchers": [
          {
            "matchers": [],
            "theme": {
              "color": "var(--bs-secondary)",
              "dashArray": "",
              "svgIcon": {
                "viewBox": "",
                "items": ""
              }
            }
          }
        ]
      }
    ],
    "bendLongPathsTrigger": 0.5
  },
  "Duplicates": {
    "listingLimit": 1000
  },
  "Extensions": {
    "enabled": true
  },
  "Upload": {
    "enabled": false,
    "minimumRole": 4,
    "enforcedDirectoryConfig": false,
    "maxFileSizeMB": 500,
    "blockedExtensions": [
      "pg2conf",
      "svg"
    ]
  },
  "Jobs": {
    "maxSavedProgress": 20,
    "mediaProcessingBatchSize": 1000,
    "scheduled": []
  },
  "Album": {
    "enabled": true,
    "readAccessMinRole": 3,
    "writeAccessMinRole": 4
  }
}"#;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_is_valid() {
        let c = default_config();
        assert_eq!(json::get_path(&c, &json::parse_path("Server.apiPath")).unwrap().as_str(), Some("/pgapi"));
        assert_eq!(json::get_path(&c, &json::parse_path("Media.Photo.thumbnailSizes")).unwrap().as_arr().unwrap().len(), 2);
    }
    #[test]
    fn cli_paths() {
        let c = default_config();
        assert_eq!(cli_key_to_path(&c, "Server-port"), vec!["Server", "port"]);
        assert_eq!(cli_key_to_path(&c, "Media-tempFolder"), vec!["Media", "tempFolder"]);
        assert_eq!(cli_key_to_path(&c, "Media-folder"), vec!["Media", "folder"]);
        assert_eq!(cli_key_to_path(&c, "Server-Log-level"), vec!["Server", "Log", "level"]);
    }
    #[test]
    fn merge_keeps_enforced_users() {
        let user = json::parse(r#"{"Users":{"enforcedUsers":[{"name":"admin","encryptedPassword":"$2b$09$abc","role":4}]}}"#).unwrap();
        let merged = merge_known(&default_config(), &user);
        let arr = json::get_path(&merged, &json::parse_path("Users.enforcedUsers"))
            .unwrap().as_arr().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0].get("name").unwrap().as_str(), Some("admin"));
    }
}
