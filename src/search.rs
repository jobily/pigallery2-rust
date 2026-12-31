//! Search query parsing (PiGallery 2 text syntax + JSON SearchQueryDTO) and evaluation.

use crate::db::{glob_match, Database, MediaEntry};
use crate::json::{self, Value};
use std::collections::BTreeSet;

#[derive(Clone, Debug)]
pub enum Query {
    All,
    None,
    And(Vec<Query>),
    Or(Vec<Query>),
    SomeOf(Vec<Query>, usize),
    Not(Box<Query>),
    Text { field: Field, value: String, match_type: MatchType },
    Date { min: Option<i64>, max: Option<i64> },
    Rating { min: Option<i64>, max: Option<i64> },
    MediaType { video: bool },
    Orientation { landscape: bool },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Field {
    AnyText,
    Caption,
    Directory,
    FileName,
    Keyword,
    Person,
    Position,
    Title,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MatchType {
    Like,
    Exact,
    Glob,
}

impl Query {
    pub fn matches(&self, m: &MediaEntry, db: &Database) -> bool {
        match self {
            Query::All => true,
            Query::None => false,
            Query::And(list) => list.iter().all(|q| q.matches(m, db)),
            Query::Or(list) => list.is_empty() || list.iter().any(|q| q.matches(m, db)),
            Query::SomeOf(list, min) => {
                let hit = list.iter().filter(|q| q.matches(m, db)).count();
                hit >= *min
            }
            Query::Not(q) => !q.matches(m, db),
            Query::Text { field, value, match_type } => text_match(m, db, *field, value, *match_type),
            Query::Date { min, max } => {
                let d = m.creation_date;
                min.map(|v| d >= v).unwrap_or(true) && max.map(|v| d <= v).unwrap_or(true)
            }
            Query::Rating { min, max } => {
                let r = m.rating as i64;
                min.map(|v| r >= v).unwrap_or(true) && max.map(|v| r <= v).unwrap_or(true)
            }
            Query::MediaType { video } => m.is_video == *video,
            Query::Orientation { landscape } => {
                if m.width == 0 || m.height == 0 { return false; }
                (m.width > m.height) == *landscape
            }
        }
    }

    /// Parse an official PiGallery 2 SearchQueryDTO (both full field names
    /// and URL-shortened keys emitted by SearchQueryUtils.urlify).
    pub fn from_json(v: &Value) -> Option<Self> {
        fn jget<'a>(v: &'a Value, long: &str, short: &str) -> Option<&'a Value> {
            v.get(long).or_else(|| v.get(short))
        }
        let t = jget(v, "type", "t")?.as_i64()?;
        let neg = jget(v, "negate", "n").and_then(|x| x.as_bool()).unwrap_or(false);
        let list = || jget(v, "list", "l")?.as_arr();
        let min = || jget(v, "min", "m").and_then(|x| x.as_i64());
        let max = || jget(v, "max", "x").and_then(|x| x.as_i64());
        let val = || jget(v, "value", "v")?.as_str().map(|s| s.to_string());
        let q = match t {
            1 => Query::And(list()?.iter().filter_map(Query::from_json).collect()),
            2 => Query::Or(list()?.iter().filter_map(Query::from_json).collect()),
            3 => {
                let items: Vec<Query> = list()?.iter().filter_map(Query::from_json).collect();
                Query::SomeOf(items, min().unwrap_or(1) as usize)
            }
            10 => Query::Date { min: min(), max: max() },
            12 => Query::Rating { min: min(), max: max() },
            33 => Query::MediaType { video: false },
            34 => Query::MediaType { video: true },
            35 | 51 => Query::Orientation { landscape: jget(v, "landscape", "ls")?.as_bool()? },
            52 => {
                let mt = jget(v, "mediaType", "ty").and_then(|x| x.as_str()).unwrap_or("");
                Query::MediaType { video: mt.eq_ignore_ascii_case("video") }
            }
            100 => Query::Text { field: Field::AnyText, value: val()?, match_type: mt(v) },
            101 => Query::Text { field: Field::Caption, value: val()?, match_type: mt(v) },
            102 => Query::Text { field: Field::Directory, value: val()?, match_type: mt(v) },
            103 => Query::Text { field: Field::FileName, value: val()?, match_type: mt(v) },
            104 => Query::Text { field: Field::Keyword, value: val()?, match_type: mt(v) },
            105 => Query::Text { field: Field::Person, value: val()?, match_type: mt(v) },
            106 => Query::Text { field: Field::Position, value: val()?, match_type: mt(v) },
            107 => Query::Text { field: Field::Title, value: val()?, match_type: mt(v) },
            _ => return None,
        };
        Some(if neg { Query::Not(Box::new(q)) } else { q })
    }
}

fn mt(v: &Value) -> MatchType {
    match v.get("matchType").or_else(|| v.get("mt")).and_then(|x| x.as_i64()) {
        Some(1) => MatchType::Exact,
        Some(3) => MatchType::Glob,
        _ => MatchType::Like,
    }
}

/// Expand URL-shortened SearchQueryDTO keys back to their official field names
/// (mirrors SearchQueryUtils.unshorten in the Angular frontend).
pub fn unshorten_query(v: &Value) -> Value {
    const KEYS: [(&str, &str); 16] = [
        ("t", "type"), ("l", "list"), ("n", "negate"), ("mt", "matchType"),
        ("v", "value"), ("m", "min"), ("x", "max"), ("ls", "landscape"),
        ("ty", "mediaType"), ("d", "distance"), ("f", "from"), ("g", "GPSData"),
        ("lat", "latitude"), ("lng", "longitude"), ("dl", "daysLength"), ("fq", "frequency"),
    ];
    match v {
        Value::Obj(o) => {
            let mut out = Value::obj();
            for (k, val) in o {
                let key = KEYS.iter().find(|(s, _)| *s == k).map(|(_, l)| *l).unwrap_or(k.as_str());
                let nv = if key == "value" || key == "text" { val.clone() } else { unshorten_query(val) };
                out.set(key, nv);
            }
            out
        }
        Value::Arr(a) => Value::Arr(a.iter().map(unshorten_query).collect()),
        _ => v.clone(),
    }
}

pub fn text_match(m: &MediaEntry, db: &Database, field: Field, value: &str, mt: MatchType) -> bool {
    if value.is_empty() { return true; }
    let v = value.to_ascii_lowercase();
    let cmp = |candidate: &str| -> bool {
        let c = candidate.to_ascii_lowercase();
        match mt {
            MatchType::Exact => c == v,
            MatchType::Like => c.contains(&v),
            MatchType::Glob => glob_match(&v, &c),
        }
    };
    match field {
        Field::AnyText => {
            if cmp(&m.name) { return true; }
            if cmp(&m.directory) { return true; }
            if m.title.as_deref().map(cmp).unwrap_or(false) { return true; }
            if m.caption.as_deref().map(cmp).unwrap_or(false) { return true; }
            if m.keywords.iter().any(|k| cmp(k)) { return true; }
            if let Some(dir) = db.dir_by_path(&m.directory) {
                if cmp(&dir.name) { return true; }
            }
            false
        }
        Field::Caption => m.caption.as_deref().map(cmp).unwrap_or(false),
        Field::Directory => cmp(&m.directory) || db.dir_by_path(&m.directory).map(|d| cmp(&d.name)).unwrap_or(false),
        Field::FileName => cmp(&m.name) || cmp(&m.full_rel()),
        Field::Keyword => m.keywords.iter().any(|k| cmp(k)),
        Field::Person => m.faces.iter().any(|f| cmp(&f.name)) || m.keywords.iter().any(|k| cmp(k)),
        Field::Position => cmp(&m.directory),
        Field::Title => m.title.as_deref().map(cmp).unwrap_or(false),
    }
}

/// Parse a PiGallery 2 text search query like `keyword:"summer" AND rating:>=4`.
pub fn parse_text(s: &str) -> Query {
    let tokens = tokenize(s);
    if tokens.is_empty() { return Query::All; }
    let mut pos = 0;
    let mut or_list = Vec::new();
    while pos < tokens.len() {
        let mut and_list = Vec::new();
        while pos < tokens.len() {
            let t = &tokens[pos];
            if t.eq_ignore_ascii_case("OR") {
                pos += 1;
                break;
            }
            if t.eq_ignore_ascii_case("AND") {
                pos += 1;
                continue;
            }
            if let Some(q) = parse_term(&tokens, &mut pos) {
                and_list.push(q);
            } else {
                pos += 1;
            }
        }
        if !and_list.is_empty() {
            or_list.push(if and_list.len() == 1 {
                and_list.remove(0)
            } else {
                Query::And(and_list)
            });
        }
    }
    match or_list.len() {
        0 => Query::All,
        1 => or_list.remove(0),
        _ => Query::Or(or_list),
    }
}

fn tokenize(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' || c == '\'' {
            i += 1;
            let mut quoted = String::new();
            while i < chars.len() && chars[i] != c {
                quoted.push(chars[i]);
                i += 1;
            }
            if i < chars.len() { i += 1; }
            out.push(format!("\"{}\"", quoted));
            continue;
        }
        if c == '=' && out.last().map(|x| x.ends_with('>') || x.ends_with('<')).unwrap_or(false) {
            if let Some(last) = out.last_mut() { last.push('='); }
            i += 1;
            continue;
        }
        if c.is_whitespace() || c == ':' || c == '=' {
            i += 1;
            if c == ':' || c == '=' {
                out.push(c.to_string());
            }
            continue;
        }
        let mut word = String::new();
        while i < chars.len() && !chars[i].is_whitespace() && !matches!(chars[i], ':' | '=' | '"' | '\'') {
            word.push(chars[i]);
            i += 1;
        }
        out.push(word);
    }
    out
}

fn parse_term(tokens: &[String], pos: &mut usize) -> Option<Query> {
    let tok = tokens.get(*pos)?.clone();
    let neg = tok.starts_with('!') || tok.starts_with('-');
    let tok = tok.trim_start_matches(['!', '-']).to_string();
    *pos += 1;
    if tok.is_empty() { return None; }
    // field:value or field:>=value
    if tokens.get(*pos).map(|s| s.as_str()) == Some(":") {
        *pos += 1;
        let op = match tokens.get(*pos).map(|s| s.as_str()) {
            Some(">=") => { *pos += 1; ">=" }
            Some("<=") => { *pos += 1; "<=" }
            Some(">") => { *pos += 1; ">" }
            Some("<") => { *pos += 1; "<" }
            Some("~:") => { *pos += 1; "~:" }
            _ => "",
        };
        let val = tokens.get(*pos).cloned().unwrap_or_default().trim_matches('"').to_string();
        *pos += 1;
        let q = match tok.to_ascii_lowercase().as_str() {
            "date" | "creationdate" => {
                let n = parse_date_value(&val);
                match op {
                    ">=" => Query::Date { min: n, max: None },
                    "<=" => Query::Date { min: None, max: n },
                    _ => Query::Date { min: n, max: n.map(|x| x + 86399999) },
                }
            }
            "rating" => {
                let n = val.parse::<i64>().ok();
                match op {
                    ">=" => Query::Rating { min: n, max: None },
                    "<=" => Query::Rating { min: None, max: n },
                    _ => Query::Rating { min: n, max: n },
                }
            }
            "type" | "media_type" => Query::MediaType { video: val.eq_ignore_ascii_case("video") },
            "orientation" => Query::Orientation { landscape: val.eq_ignore_ascii_case("landscape") },
            "keyword" | "keywords" => Query::Text { field: Field::Keyword, value: val, match_type: MatchType::Like },
            "person" | "face" => Query::Text { field: Field::Person, value: val, match_type: MatchType::Like },
            "caption" | "description" => Query::Text { field: Field::Caption, value: val, match_type: MatchType::Like },
            "title" => Query::Text { field: Field::Title, value: val, match_type: MatchType::Like },
            "directory" | "folder" => Query::Text {
                field: Field::Directory, value: val.trim_matches('"').to_string(),
                match_type: if op == "~:" { MatchType::Glob } else { MatchType::Like },
            },
            "file" | "filename" | "file_name" => Query::Text { field: Field::FileName, value: val, match_type: MatchType::Like },
            "position" | "location" => Query::Text { field: Field::Position, value: val, match_type: MatchType::Like },
            _ => Query::Text { field: Field::AnyText, value: format!("{} {}", tok, val), match_type: MatchType::Like },
        };
        return Some(if neg { Query::Not(Box::new(q)) } else { q });
    }
    let q = Query::Text {
        field: Field::AnyText,
        value: tok.trim_matches('"').to_string(),
        match_type: MatchType::Like,
    };
    Some(if neg { Query::Not(Box::new(q)) } else { q })
}

fn parse_date_value(s: &str) -> Option<i64> {
    let s = s.trim_matches('"');
    if let Ok(y) = s.parse::<i64>() {
        if (1900..=2200).contains(&y) {
            let start = crate::image::days_from_civil(y, 1, 1)? * 86400000;
            let end = crate::image::days_from_civil(y + 1, 1, 1)? * 86400000 - 1;
            return Some(if s.len() == 4 { start } else { end });
        }
    }
    // YYYY-MM-DD or YYYY/MM/DD
    let parts: Vec<&str> = s.split(|c| c == '-' || c == '/').collect();
    if parts.len() >= 3 {
        let y: i64 = parts[0].parse().ok()?;
        let mo: i64 = parts[1].parse().ok()?;
        let d: i64 = parts[2].parse().ok()?;
        return crate::image::days_from_civil(y, mo, d).map(|days| days * 86400000);
    }
    None
}

pub fn from_param(s: Option<&str>) -> Query {
    match s {
        Some(raw) => {
            let decoded = crate::http::url_decode(raw);
            let trimmed = decoded.trim();
            if trimmed.starts_with('{') {
                json::parse(trimmed).ok().and_then(|v| Query::from_json(&v)).unwrap_or(Query::All)
            } else {
                parse_text(trimmed)
            }
        }
        None => Query::All,
    }
}

pub fn sort_media<T: std::borrow::Borrow<MediaEntry>>(media: &mut [T], method: i64, ascending: bool) {
    media.sort_by(|a, b| {
        let a = a.borrow();
        let b = b.borrow();
        let ord = match method {
            10 => a.name.to_lowercase().cmp(&b.name.to_lowercase()), // Name
            20 => a.creation_date.cmp(&b.creation_date),             // Date
            30 => (a.rating, a.creation_date).cmp(&(b.rating, b.creation_date)), // Rating
            50 => a.file_size.cmp(&b.file_size),                     // FileSize
            60 => a.directory.cmp(&b.directory),                     // Directory
            _ => a.creation_date.cmp(&b.creation_date),
        };
        if ascending { ord } else { ord.reverse() }
    });
}

pub fn autocomplete(db: &Database, value: &str) -> Value {
    let needle = value.trim().to_ascii_lowercase();
    let mut keywords = BTreeSet::new();
    let mut persons = BTreeSet::new();
    let mut dirs = BTreeSet::new();
    let mut titles = BTreeSet::new();
    let mut files = BTreeSet::new();
    for m in &db.media {
        for k in &m.keywords {
            if needle.is_empty() || k.to_ascii_lowercase().contains(&needle) { keywords.insert(k.clone()); }
        }
        for f in &m.faces {
            if needle.is_empty() || f.name.to_ascii_lowercase().contains(&needle) { persons.insert(f.name.clone()); }
        }
        if needle.is_empty() || m.directory.to_ascii_lowercase().contains(&needle) { dirs.insert(m.directory.clone()); }
        if let Some(t) = &m.title {
            if needle.is_empty() || t.to_ascii_lowercase().contains(&needle) { titles.insert(t.clone()); }
        }
        if needle.is_empty() || m.name.to_ascii_lowercase().contains(&needle) { files.insert(m.name.clone()); }
    }
    let arr = |set: &BTreeSet<String>, limit: usize| -> Value {
        Value::Arr(set.iter().take(limit).map(|s| {
            let mut o = Value::obj();
            o.set("value", Value::Str(s.clone()));
            o.set("text", Value::Str(s.clone()));
            o
        }).collect())
    };
    let mut out = Value::obj();
    out.set("keywords", arr(&keywords, 20));
    out.set("persons", arr(&persons, 20));
    out.set("directories", arr(&dirs, 20));
    out.set("titles", arr(&titles, 20));
    out.set("fileNames", arr(&files, 20));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_query() {
        let q = parse_text("keyword:\"summer\" AND rating:>=4");
        let m = MediaEntry {
            id: 1, name: "a.jpg".into(), directory: "2024".into(), is_video: false,
            width: 100, height: 100, file_size: 1, creation_date: 0, creation_date_offset: None,
            title: None, caption: None, keywords: vec!["summer".into()], rating: 5,
            camera_make: None, camera_model: None, lens: None, iso: None, f_stop: None,
            exposure: None, focal_length: None, gps: None, duration: 0.0, bit_rate: None, mtime: 0, faces: Vec::new(),
        };
        let db = Database::new(std::path::Path::new("target_test_search_db"));
        assert!(q.matches(&m, &db));
        assert!(!parse_text("keyword:winter").matches(&m, &db));
        let _ = std::fs::remove_dir_all("target_test_search_db");
    }
    #[test]
    fn urlified_dto_query() {
        let v = crate::json::parse(r#"{"t":100,"v":"2026"}"#).unwrap();
        let q = Query::from_json(&v).expect("short-key DTO parsed");
        let m = MediaEntry {
            id: 1, name: "IMG_20260101_125320.jpg".into(), directory: "2026/01".into(), is_video: false,
            width: 100, height: 100, file_size: 1, creation_date: 0, creation_date_offset: None,
            title: None, caption: None, keywords: vec![], rating: 0,
            camera_make: None, camera_model: None, lens: None, iso: None, f_stop: None,
            exposure: None, focal_length: None, gps: None, duration: 0.0, bit_rate: None, mtime: 0, faces: Vec::new(),
        };
        let db = Database::new(std::path::Path::new("target_test_search_db2"));
        assert!(q.matches(&m, &db));
        let other = MediaEntry { name: "IMG_20240101.jpg".into(), directory: "2024/01".into(), ..m.clone() };
        assert!(!q.matches(&other, &db));
        let full = crate::json::parse(r#"{"type":104,"value":"summer","matchType":3}"#).unwrap();
        assert!(Query::from_json(&full).is_some());
        let _ = std::fs::remove_dir_all("target_test_search_db2");
    }
}
