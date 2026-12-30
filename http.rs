//! Minimal HTTP/1.1 request parsing and response building (zero dependencies).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;

pub struct Request {
    pub method: String,
    pub path: String,        // percent-decoded path
    pub raw_path: String,    // original path (before '?')
    pub query: Vec<(String, String)>,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    pub peer: String,
}

impl Request {
    pub fn header(&self, key: &str) -> Option<&str> {
        self.headers.get(&key.to_ascii_lowercase()).map(|s| s.as_str())
    }
    pub fn q(&self, key: &str) -> Option<&str> {
        self.query.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
    pub fn has_q(&self, key: &str) -> bool {
        self.query.iter().any(|(k, _)| k == key)
    }
    pub fn cookie(&self, name: &str) -> Option<String> {
        let raw = self.header("cookie")?;
        for part in raw.split(';') {
            let part = part.trim();
            if let Some((k, v)) = part.split_once('=') {
                if k.trim() == name {
                    return Some(url_decode(v.trim()));
                }
            }
        }
        None
    }
    pub fn json_body(&self) -> Option<crate::json::Value> {
        crate::json::parse(&String::from_utf8_lossy(&self.body)).ok()
    }
    pub fn form_body(&self) -> BTreeMap<String, String> {
        parse_form(&String::from_utf8_lossy(&self.body))
    }
}

const MAX_HEADERS: usize = 128 * 1024;
const MAX_BODY: usize = 256 * 1024 * 1024;

pub fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let peer = stream.peer_addr().map(|a| a.to_string()).unwrap_or_default();
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 8192];
    let header_end = loop {
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > MAX_HEADERS {
            return None;
        }
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
    };

    let head = std::str::from_utf8(&buf[..header_end]).ok()?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_ascii_uppercase();
    let target = parts.next()?;
    let _version = parts.next().unwrap_or("HTTP/1.1");

    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let (raw_path, query_str) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q),
        None => (target.to_string(), ""),
    };
    let path = url_decode(&raw_path);
    let query = parse_query(query_str);

    let body_start = header_end + 4;
    let mut body = buf[body_start..].to_vec();
    let chunked = headers.get("transfer-encoding").map(|s| s.to_ascii_lowercase().contains("chunked")).unwrap_or(false);
    if chunked {
        body = read_chunked(stream, &body)?;
    } else {
        let len: usize = headers.get("content-length").and_then(|s| s.parse().ok()).unwrap_or(0);
        if len > MAX_BODY {
            return None;
        }
        while body.len() < len {
            let n = stream.read(&mut tmp).ok()?;
            if n == 0 {
                return None;
            }
            body.extend_from_slice(&tmp[..n]);
        }
        body.truncate(len);
    }

    Some(Request { method, path, raw_path, query, headers, body, peer })
}

fn read_chunked(stream: &mut TcpStream, initial: &[u8]) -> Option<Vec<u8>> {
    let mut buf = initial.to_vec();
    let mut out = Vec::new();
    loop {
        let crlf = loop {
            if let Some(p) = find_subslice(&buf, b"\r\n") {
                break p;
            }
            let mut tmp = [0u8; 4096];
            let n = stream.read(&mut tmp).ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
        };
        let size_line = std::str::from_utf8(&buf[..crlf]).ok()?;
        let size = usize::from_str_radix(size_line.split(';').next()?.trim(), 16).ok()?;
        buf.drain(..crlf + 2);
        if size == 0 {
            return Some(out);
        }
        while buf.len() < size + 2 {
            let mut tmp = [0u8; 8192];
            let n = stream.read(&mut tmp).ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        out.extend_from_slice(&buf[..size]);
        buf.drain(..size + 2);
        if out.len() > MAX_BODY {
            return None;
        }
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn new(status: u16, content_type: &str, body: Vec<u8>) -> Self {
        Response {
            status,
            headers: vec![
                ("Content-Type".into(), content_type.into()),
                ("Content-Length".into(), body.len().to_string()),
                ("X-Content-Type-Options".into(), "nosniff".into()),
                ("Connection".into(), "close".into()),
            ],
            body,
        }
    }
    pub fn text(status: u16, s: impl Into<String>) -> Self {
        Self::new(status, "text/plain; charset=utf-8", s.into().into_bytes())
    }
    pub fn html(status: u16, s: impl Into<String>) -> Self {
        Self::new(status, "text/html; charset=utf-8", s.into().into_bytes())
    }
    pub fn json(status: u16, v: &crate::json::Value) -> Self {
        Self::new(status, "application/json; charset=utf-8", crate::json::stringify(v).into_bytes())
    }
    pub fn bytes(status: u16, content_type: &str, body: Vec<u8>) -> Self {
        Self::new(status, content_type, body)
    }
    pub fn redirect(location: &str) -> Self {
        let mut r = Self::new(302, "text/plain; charset=utf-8", b"Redirecting...".to_vec());
        r.headers.push(("Location".into(), location.into()));
        r
    }
    pub fn with_header(mut self, k: &str, v: &str) -> Self {
        self.headers.retain(|(hk, _)| !hk.eq_ignore_ascii_case(k));
        self.headers.push((k.into(), v.into()));
        self
    }
    pub fn with_cache(self, cache: &str) -> Self {
        self.with_header("Cache-Control", cache)
    }
    pub fn with_cookie(self, cookie: &str) -> Self {
        self.with_header("Set-Cookie", cookie)
    }
    pub fn error(code: i64, message: &str) -> Self {
        let mut obj = crate::json::Value::obj();
        obj.set("code", crate::json::Value::from(code));
        obj.set("message", crate::json::Value::str(message));
        obj.set("detailsStr", crate::json::Value::str(message));
        obj.set("request", crate::json::Value::obj());
        let status = match code {
            1 | 2 | 11 | 12 => 401,
            3 | 4 | 5 | 40 => 403,
            20 | 50 | 51 | 52 | 60 | 62 | 63 | 64 | 70 | 80 => 400,
            _ => 500,
        };
        Response::json(status, &obj)
    }
    pub fn serialize(&self) -> Vec<u8> {
        let reason = reason_phrase(self.status);
        let mut out = format!("HTTP/1.1 {} {}\r\n", self.status, reason).into_bytes();
        for (k, v) in &self.headers {
            out.extend_from_slice(k.as_bytes());
            out.extend_from_slice(b": ");
            out.extend_from_slice(v.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"\r\n");
        if self.status != 304 && self.status != 204 {
            out.extend_from_slice(&self.body);
        }
        out
    }
    pub fn write_to(&self, stream: &mut TcpStream) -> std::io::Result<()> {
        stream.write_all(&self.serialize())?;
        stream.flush()
    }
}

fn reason_phrase(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        206 => "Partial Content",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        416 => "Range Not Satisfiable",
        500 => "Internal Server Error",
        _ => "Unknown",
    }
}

/// Serve a file with ETag, Last-Modified and Range support.
pub fn serve_file(req: &Request, path: &Path, content_type: &str, cache: &str) -> Response {
    let meta = match std::fs::metadata(path) {
        Ok(m) if m.is_file() => m,
        _ => return Response::text(404, "Not found"),
    };
    let mtime = meta.modified().ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let size = meta.len();
    let etag = format!("\"{:x}-{:x}\"", size, mtime);
    if req.header("if-none-match") == Some(etag.as_str()) {
        return Response::new(304, content_type, Vec::new()).with_header("ETag", &etag);
    }
    let mut r = if let Some(range) = req.header("range") {
        if let Some(rest) = range.strip_prefix("bytes=") {
            let (s, e) = match rest.split_once('-') {
                Some((s, e)) => (s.trim(), e.trim()),
                None => (rest.trim(), ""),
            };
            let start: u64 = s.parse().unwrap_or(0);
            let end: u64 = if e.is_empty() {
                size.saturating_sub(1)
            } else {
                e.parse::<u64>().unwrap_or(size.saturating_sub(1)).min(size.saturating_sub(1))
            };
            if start >= size || end < start {
                return Response::text(416, "Range Not Satisfiable")
                    .with_header("Content-Range", &format!("bytes */{}", size));
            }
            let data = read_range(path, start, end);
            let mut resp = Response::new(206, content_type, data);
            resp.headers.push(("Content-Range".into(), format!("bytes {}-{}/{}", start, end, size)));
            resp.headers.push(("Accept-Ranges".into(), "bytes".into()));
            resp
        } else {
            match std::fs::read(path) {
                Ok(d) => Response::bytes(200, content_type, d),
                Err(_) => Response::text(404, "Not found"),
            }
        }
    } else {
        match std::fs::read(path) {
            Ok(d) => Response::bytes(200, content_type, d),
            Err(_) => Response::text(404, "Not found"),
        }
    };
    r.headers.push(("ETag".into(), etag));
    r.headers.push(("Cache-Control".into(), cache.into()));
    r.headers.push(("Accept-Ranges".into(), "bytes".into()));
    r
}

fn read_range(path: &Path, start: u64, end: u64) -> Vec<u8> {
    use std::io::{Read, Seek, SeekFrom};
    match std::fs::File::open(path) {
        Ok(mut f) => {
            if f.seek(SeekFrom::Start(start)).is_err() {
                return Vec::new();
            }
            let len = (end - start + 1).min(16 * 1024 * 1024) as usize;
            let mut buf = vec![0u8; len];
            match f.read(&mut buf) {
                Ok(n) => { buf.truncate(n); buf }
                Err(_) => Vec::new(),
            }
        }
        Err(_) => Vec::new(),
    }
}

pub fn parse_query(s: &str) -> Vec<(String, String)> {
    s.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = match p.split_once('=') {
                Some((k, v)) => (url_decode(k), url_decode(v)),
                None => (url_decode(p), String::new()),
            };
            (k, v)
        })
        .collect()
}

pub fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => { out.push(b' '); i += 1; }
            b'%' if i + 2 < b.len() => {
                if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    out.push(v);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            c => { out.push(c); i += 1; }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => out.push(*b as char),
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

pub fn parse_form(body: &str) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    for (k, v) in parse_query(body) {
        m.insert(k, v);
    }
    m
}

pub struct MultipartPart {
    pub name: String,
    pub filename: Option<String>,
    pub data: Vec<u8>,
}

pub fn parse_multipart(body: &[u8], content_type: &str) -> Vec<MultipartPart> {
    let boundary = match content_type.split(';').find_map(|p| p.trim().strip_prefix("boundary=")) {
        Some(b) => b.trim().trim_matches('"').as_bytes().to_vec(),
        None => return Vec::new(),
    };
    let delim = [b"\r\n--".as_slice(), &boundary, b"\r\n"].concat();
    let end_delim = [b"\r\n--".as_slice(), &boundary, b"--"].concat();
    let mut parts = Vec::new();
    let mut pos = 0;
    while pos < body.len() {
        let start = match find_subslice(&body[pos..], &delim) {
            Some(p) => pos + p + delim.len(),
            None => {
                // first boundary may be at start without leading CRLF
                if pos == 0 {
                    let first = [b"--".as_slice(), &boundary, b"\r\n"].concat();
                    if body.starts_with(&first) {
                        pos = first.len();
                        continue;
                    }
                }
                break;
            }
        };
        let stop = match find_subslice(&body[start..], &end_delim) {
            Some(p) => start + p,
            None => break,
        };
        let part = &body[start..stop];
        let sep = match find_subslice(part, b"\r\n\r\n") {
            Some(p) => p,
            None => { pos = stop; continue; }
        };
        let headers = String::from_utf8_lossy(&part[..sep]);
        let mut name = String::new();
        let mut filename = None;
        for line in headers.lines() {
            if let Some((k, v)) = line.split_once(':') {
                let k = k.trim().to_ascii_lowercase();
                let v = v.trim();
                if k == "content-disposition" {
                    for param in v.split(';').skip(1) {
                        let param = param.trim();
                        if let Some((pk, pv)) = param.split_once('=') {
                            let pv = pv.trim().trim_matches('"');
                            if pk.trim() == "name" { name = pv.to_string(); }
                            if pk.trim() == "filename" { filename = Some(pv.to_string()); }
                        }
                    }
                }
            }
        }
        parts.push(MultipartPart { name, filename, data: part[sep + 4..].to_vec() });
        pos = stop;
    }
    parts
}

pub fn mime_for(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    match ext {
        "jpg" | "jpeg" | "jpe" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        "heic" | "heif" => "image/heic",
        "tif" | "tiff" => "image/tiff",
        "bmp" => "image/bmp",
        "jxl" => "image/jxl",
        "dng" | "arw" => "image/x-raw",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "ogv" | "ogg" => "video/ogg",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "mkv" => "video/x-matroska",
        "wmv" => "video/x-ms-wmv",
        "flv" => "video/x-flv",
        "mpg" | "mpeg" => "video/mpeg",
        "3gp" => "video/3gpp",
        "ts" | "m2ts" | "mts" => "video/mp2t",
        "vob" => "video/x-ms-vob",
        "gpx" => "application/gpx+xml",
        "md" => "text/markdown; charset=utf-8",
        "pg2conf" => "application/json; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "txt" => "text/plain; charset=utf-8",
        "zip" => "application/zip",
        "xml" => "application/xml",
        "map" => "application/json",
        _ => "application/octet-stream",
    }
}

/// Normalize a virtual path: collapse '.' and '..', strip leading/trailing slashes.
pub fn normalize_virtual_path(p: &str) -> String {
    let mut stack: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => { stack.pop(); }
            s => stack.push(s),
        }
    }
    stack.join("/")
}

pub fn safe_join(root: &Path, rel: &str) -> Option<std::path::PathBuf> {
    let rel = normalize_virtual_path(rel);
    if rel.is_empty() {
        return Some(root.to_path_buf());
    }
    let mut p = root.to_path_buf();
    for seg in rel.split('/') {
        if seg == ".." || seg.contains('\\') || seg.contains('/') || seg == "." {
            return None;
        }
        p.push(seg);
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn url_decoding() {
        assert_eq!(url_decode("a%2Fb+c%20d"), "a/b c d");
        assert_eq!(url_encode("a b/c"), "a%20b/c");
    }
    #[test]
    fn path_normalization() {
        assert_eq!(normalize_virtual_path("/a/b/../c/"), "a/c");
        assert_eq!(normalize_virtual_path("/../../etc"), "etc");
    }
    #[test]
    fn query() {
        let q = parse_query("a=1&b=hello%20world&c");
        assert_eq!(q[0], ("a".into(), "1".into()));
        assert_eq!(q[1], ("b".into(), "hello world".into()));
        assert_eq!(q[2], ("c".into(), "".into()));
    }
}
