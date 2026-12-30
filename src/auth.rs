//! Sessions (HMAC-signed cookie), authentication and role-based authorization.

use crate::config::Config;
use crate::crypto;
use crate::db::{Database, UserEntry};
use crate::http::Request;
use crate::json::{self, Value};

pub const COOKIE_SESSION: &str = "pigallery2-session";
pub const COOKIE_LANG: &str = "pigallery2-lang";

pub const LIMITED_GUEST: i64 = 1;
pub const GUEST: i64 = 2;
pub const USER: i64 = 3;
pub const ADMIN: i64 = 4;
pub const DEVELOPER: i64 = 5;

#[derive(Clone, Debug)]
pub struct Session {
    pub user_id: u64,
    pub name: String,
    pub role: i64,
    pub sharing_key: Option<String>,
    pub prevent_download: bool,
    pub exp: i64,
}

impl Session {
    pub fn to_dto(&self) -> Value {
        let mut o = Value::obj();
        o.set("id", Value::from(self.user_id as i64));
        o.set("name", Value::Str(self.name.clone()));
        o.set("role", Value::from(self.role as i64));
        let pk = crate::crypto::hex(&crate::crypto::sha256(format!("{}:{}", self.user_id, self.name).as_bytes()));
        o.set("projectionKey", Value::Str(pk[..32].to_string()));
        if let Some(k) = &self.sharing_key {
            o.set("usedSharingKey", Value::Str(k.clone()));
        }
        o.set("preventDownload", Value::Bool(self.prevent_download));
        o
    }
}

pub fn make_token(cfg: &Config, s: &Session) -> String {
    let mut o = Value::obj();
    o.set("uid", Value::from(s.user_id as i64));
    o.set("name", Value::Str(s.name.clone()));
    o.set("role", Value::from(s.role as i64));
    o.set("exp", Value::from(s.exp as i64));
    if let Some(k) = &s.sharing_key { o.set("sk", Value::Str(k.clone())); }
    if s.prevent_download { o.set("nd", Value::Bool(true)); }
    let payload = crypto::base64url_encode(json::stringify(&o).as_bytes());
    let sig = crypto::base64url_encode(&crypto::hmac_sha256(&cfg.session_secret(), payload.as_bytes()));
    format!("{}.{}", payload, sig)
}

pub fn parse_token(cfg: &Config, token: &str, db: &Database) -> Option<Session> {
    let (payload, sig) = token.split_once('.')?;
    let expected = crypto::base64url_encode(&crypto::hmac_sha256(&cfg.session_secret(), payload.as_bytes()));
    if !crypto::constant_time_eq(sig.as_bytes(), expected.as_bytes()) {
        return None;
    }
    let bytes = crypto::base64url_decode(payload)?;
    let v = json::parse(&String::from_utf8_lossy(&bytes)).ok()?;
    let exp = v.get("exp")?.as_i64()?;
    if exp < crate::db::now_ms() { return None; }
    let uid = v.get("uid")?.as_u64()?;
    let sharing_key = v.get("sk").and_then(|x| x.as_str()).map(|s| s.to_string());
    let prevent_download = v.get("nd").and_then(|x| x.as_bool()).unwrap_or(false);
    // Sharing sessions have uid=0 and no DB user; regular sessions refresh role from DB
    // so role changes take effect immediately.
    let (name, role) = if uid == 0 && sharing_key.is_some() {
        ("guest".to_string(), LIMITED_GUEST)
    } else {
        let user = db.user_by_id(uid)?;
        (user.name.clone(), user.role)
    };
    Some(Session {
        user_id: uid,
        name,
        role,
        sharing_key,
        prevent_download,
        exp,
    })
}

pub fn session_from_request(cfg: &Config, db: &Database, req: &Request) -> Option<Session> {
    let token = req.cookie(COOKIE_SESSION)?;
    parse_token(cfg, &token, db)
}

pub fn session_for_user(cfg: &Config, user: &UserEntry) -> Session {
    Session {
        user_id: user.id,
        name: user.name.clone(),
        role: user.role,
        sharing_key: None,
        prevent_download: false,
        exp: crate::db::now_ms() + cfg.session_timeout_ms() as i64,
    }
}

pub fn anonymous_session(cfg: &Config, _db: &Database) -> Session {
    let role = if cfg.auth_required() { 0 } else { cfg.unauthenticated_role() };
    Session {
        user_id: 0,
        name: "".into(),
        role,
        sharing_key: None,
        prevent_download: false,
        exp: crate::db::now_ms() + cfg.session_timeout_ms() as i64,
    }
}

pub fn cookie_for(cfg: &Config, s: &Session) -> String {
    let token = make_token(cfg, s);
    format!("{}={}; Path={}; HttpOnly; SameSite=Lax; Max-Age={}",
        COOKIE_SESSION, token, cfg.app_url(), cfg.session_timeout_ms() / 1000)
}

pub fn clear_cookie(cfg: &Config) -> String {
    format!("{}=; Path={}; HttpOnly; SameSite=Lax; Max-Age=0", COOKIE_SESSION, cfg.app_url())
}

pub fn verify_password(user: &UserEntry, password: &str) -> bool {
    if user.password_hash.is_empty() { return false; }
    if crate::bcrypt::verify(password, &user.password_hash) {
        return true;
    }
    // PiGallery 2 also supports bcrypt($2a$) and legacy SHA-256 hashes
    let sha = crypto::hex(&crypto::sha256(password.as_bytes()));
    crypto::constant_time_eq(sha.as_bytes(), user.password_hash.as_bytes())
}

pub fn hash_password(password: &str) -> String {
    crate::bcrypt::hash_password(password, 10).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_token_roundtrip() {
        let cfg = Config {
            root: json::parse(crate::config::DEFAULT_CONFIG_JSON).unwrap(),
            path: std::path::PathBuf::from("config.json"),
            client: Value::obj(),
            run_diagnostics: true,
            up_time: String::new(),
        };
        let user = UserEntry {
            id: 1,
            name: "admin".into(),
            role: ADMIN,
            password_hash: hash_password("admin"),
            oidc_subject: None,
        };
        let mut db = Database::new(std::path::Path::new("nonexistent"));
        db.users.push(user.clone());

        let sess = session_for_user(&cfg, &user);
        let token = make_token(&cfg, &sess);
        let parsed = parse_token(&cfg, &token, &db).expect("valid session token");
        assert_eq!(parsed.user_id, 1);
        assert_eq!(parsed.role, ADMIN);
        assert_eq!(parsed.name, "admin");

        let share = Session {
            user_id: 0,
            name: "guest".into(),
            role: LIMITED_GUEST,
            sharing_key: Some("abc123".into()),
            prevent_download: true,
            exp: crate::db::now_ms() + 60_000,
        };
        let parsed = parse_token(&cfg, &make_token(&cfg, &share), &db).expect("valid sharing token");
        assert_eq!(parsed.sharing_key.as_deref(), Some("abc123"));
        assert_eq!(parsed.role, LIMITED_GUEST);
        assert!(parsed.prevent_download);
    }
}
