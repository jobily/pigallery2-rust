//! Packs a ContentWrapper into PiGallery 2's compact PackedContentWrapper format.
//! The official Angular frontend calls `ContentWrapperUtils.unpack()` on every
//! `gallery/content` / `search` response, so field names and string tables must
//! match `src/common/entities/ContentWrapper.ts` exactly.

use crate::json::Value;

pub struct Packer {
    faces: Vec<String>,
    keywords: Vec<String>,
    lens: Vec<String>,
    camera: Vec<String>,
    directories: Vec<String>,
    rev_faces: Vec<(String, usize)>,
    rev_keywords: Vec<(String, usize)>,
    rev_lens: Vec<(String, usize)>,
    rev_camera: Vec<(String, usize)>,
    rev_directories: Vec<(String, usize)>,
}

impl Packer {
    pub fn new() -> Self {
        Self {
            faces: Vec::new(), keywords: Vec::new(), lens: Vec::new(),
            camera: Vec::new(), directories: Vec::new(),
            rev_faces: Vec::new(), rev_keywords: Vec::new(), rev_lens: Vec::new(),
            rev_camera: Vec::new(), rev_directories: Vec::new(),
        }
    }

    fn index(list: &mut Vec<String>, rev: &mut Vec<(String, usize)>, value: &str) -> i64 {
        if let Some((_, i)) = rev.iter().find(|(s, _)| s == value) {
            return *i as i64;
        }
        let i = list.len();
        list.push(value.to_string());
        rev.push((value.to_string(), i));
        i as i64
    }

    fn kw(&mut self, s: &str) -> i64 {
        Self::index(&mut self.keywords, &mut self.rev_keywords, s)
    }
    fn cam(&mut self, s: &str) -> i64 {
        Self::index(&mut self.camera, &mut self.rev_camera, s)
    }
    fn lens(&mut self, s: &str) -> i64 {
        Self::index(&mut self.lens, &mut self.rev_lens, s)
    }
    fn face(&mut self, s: &str) -> i64 {
        Self::index(&mut self.faces, &mut self.rev_faces, s)
    }
    fn dir(&mut self, d: &Value) -> i64 {
        let path = d.get("path").and_then(|v| v.as_str()).unwrap_or("");
        let name = d.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let key = format!("{}/{}", path, name);
        Self::index(&mut self.directories, &mut self.rev_directories, &key)
    }

    pub fn pack(mut self, mut cw: Value) -> Value {
        if let Some(dir) = cw.get("directory") {
            let packed = self.pack_dir(dir, false);
            cw.set("directory", packed);
        } else if let Some(sr) = cw.get("searchResult") {
            let packed = self.pack_dir(sr, true);
            cw.set("searchResult", packed);
        }
        let mut map = Value::obj();
        if !self.faces.is_empty() {
            map.set("faces", Value::Arr(self.faces.iter().map(|s| Value::Str(s.clone())).collect()));
        }
        if !self.keywords.is_empty() {
            map.set("keywords", Value::Arr(self.keywords.iter().map(|s| Value::Str(s.clone())).collect()));
        }
        if !self.lens.is_empty() {
            map.set("lens", Value::Arr(self.lens.iter().map(|s| Value::Str(s.clone())).collect()));
        }
        if !self.camera.is_empty() {
            map.set("camera", Value::Arr(self.camera.iter().map(|s| Value::Str(s.clone())).collect()));
        }
        if !self.directories.is_empty() {
            let dirs: Vec<Value> = self.directories.iter().map(|s| {
                let (path, name) = match s.rsplit_once('/') {
                    Some((p, n)) => (p, n),
                    None => ("", s.as_str()),
                };
                let mut o = Value::obj();
                o.set("path", Value::Str(path.to_string()));
                o.set("name", Value::Str(name.to_string()));
                o
            }).collect();
            map.set("directories", Value::Arr(dirs));
        }
        cw.set("map", map);
        cw
    }

    fn pack_dir(&mut self, dir_in: &Value, is_search_result: bool) -> Value {
        let mut dir = dir_in.clone();

        // Clean cache fields not sent to the client.
        if let Some(cache) = dir.get_mut("cache") {
            if let Some(cover) = cache.get("cover") {
                if let Some(cd) = cover.get("directory") {
                    let mut c = cover.clone();
                    let mut d = Value::obj();
                    d.set("path", Value::Str(cd.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string()));
                    d.set("name", Value::Str(cd.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string()));
                    c.set("directory", d);
                    cache.set("cover", c);
                }
            }
        }

        let media_packed: Option<Vec<Value>> = dir.get("media").and_then(|v| v.as_arr()).map(|items| {
            items.iter().map(|m| self.pack_file(m, is_search_result)).collect()
        });
        dir.del("media");

        if let Some(items) = dir.get("metaFile").and_then(|v| v.as_arr()) {
            let packed: Vec<Value> = items.iter().map(|m| self.pack_file(m, is_search_result)).collect();
            dir.set("metaFile", Value::Arr(packed));
        }
        if let Some(items) = dir.get("directories").and_then(|v| v.as_arr()) {
            let packed: Vec<Value> = items.iter().map(|d| {
                let mut sub = self.pack_dir(d, false);
                sub.del("parent");
                sub
            }).collect();
            dir.set("directories", Value::Arr(packed));
        }
        if let Some(cache) = dir.get_mut("cache") {
            cache.del("id");
            cache.del("directory");
            cache.del("valid");
            cache.del("projectionKey");
            if let Some(cover) = cache.get_mut("cover") {
                cover.del("id");
            }
        }
        if let Some(media) = media_packed {
            if !media.is_empty() {
                dir.set("media", Value::Arr(media));
            }
        }
        dir
    }

    fn pack_file(&mut self, file: &Value, is_search_result: bool) -> Value {
        let mut out = Value::obj();
        if is_search_result {
            if let Some(d) = file.get("directory") {
                let idx = self.dir(d);
                out.set("d", Value::from(idx));
            }
        }
        if let Some(n) = file.get("name") { out.set("n", n.clone()); }
        if let Some(t) = file.get("missingThumbnails") {
            if !is_false_or_zero(t) { out.set("t", t.clone()); }
        }
        if let Some(l) = file.get("liveVideoPath") { out.set("l", l.clone()); }
        if let Some(li) = file.get("liveVideoInfo") { out.set("li", li.clone()); }
        if let Some(rel) = file.get("relevance") { out.set("relevance", rel.clone()); }
        if let Some(m) = file.get("metadata") {
            out.set("m", self.pack_metadata(m, file.get("name").and_then(|v| v.as_str()).unwrap_or("")));
        }
        out
    }

    fn pack_metadata(&mut self, m: &Value, name: &str) -> Value {
        let mut out = Value::obj();
        let size = m.get("size");
        let w = size.and_then(|s| s.get("width")).and_then(|v| v.as_i64()).unwrap_or(0);
        let h = size.and_then(|s| s.get("height")).and_then(|v| v.as_i64()).unwrap_or(0);
        out.set("d", Value::Arr(vec![Value::from(w), Value::from(h)]));

        if let Some(s) = m.get("fileSize") { out.set("s", s.clone()); }
        if let Some(t) = m.get("creationDate").and_then(|v| v.as_i64()) {
            out.set("t", Value::from(t / 1000));
        } else {
            out.set("t", Value::from(0i64));
        }
        if let Some(off) = m.get("creationDateOffset").and_then(|v| v.as_str()) {
            if let Some(minutes) = offset_minutes(off) {
                out.set("o", Value::from(minutes));
            }
        }
        if let Some(r) = m.get("rating") {
            if !is_false_or_zero(r) { out.set("r", r.clone()); }
        }
        if let Some(h) = m.get("title") {
            if h.as_str().map(|s| !s.is_empty()).unwrap_or(false) { out.set("h", h.clone()); }
        }
        if let Some(a) = m.get("caption") {
            if a.as_str().map(|s| !s.is_empty()).unwrap_or(false) { out.set("a", a.clone()); }
        }
        if let Some(keys) = m.get("keywords").and_then(|v| v.as_arr()) {
            let idx: Vec<Value> = keys.iter().filter_map(|v| v.as_str())
                .map(|s| Value::from(self.kw(s))).collect();
            if !idx.is_empty() { out.set("k", Value::Arr(idx)); }
        }
        if let Some(faces) = m.get("faces").and_then(|v| v.as_arr()) {
            let f: Vec<Value> = faces.iter().filter_map(|f| {
                let nm = f.get("name")?.as_str()?;
                let idx = self.face(nm);
                if let Some(b) = f.get("box") {
                    Some(Value::Arr(vec![
                        b.get("top").cloned().unwrap_or(Value::from(0i64)),
                        b.get("left").cloned().unwrap_or(Value::from(0i64)),
                        b.get("height").cloned().unwrap_or(Value::from(0i64)),
                        b.get("width").cloned().unwrap_or(Value::from(0i64)),
                        Value::from(idx),
                    ]))
                } else {
                    Some(Value::Arr(vec![Value::from(idx)]))
                }
            }).collect();
            if !f.is_empty() { out.set("f", Value::Arr(f)); }
        }
        if let Some(p) = m.get("positionData") {
            let mut po = Value::obj();
            for (long, short) in [("country", "c"), ("city", "cy"), ("state", "s")] {
                if let Some(v) = p.get(long).and_then(|v| v.as_str()) {
                    if !v.is_empty() {
                        let idx = self.kw(v);
                        po.set(short, Value::from(idx));
                    }
                }
            }
            if let Some(g) = p.get("GPSData") {
                let lat = g.get("latitude").and_then(|v| v.as_f64());
                let lon = g.get("longitude").and_then(|v| v.as_f64());
                if lat.is_some() || lon.is_some() {
                    po.set("g", Value::Arr(vec![
                        lat.map(Value::from).unwrap_or(Value::Null),
                        lon.map(Value::from).unwrap_or(Value::Null),
                    ]));
                }
            }
            if po.get("c").is_some() || po.get("cy").is_some() || po.get("s").is_some() || po.get("g").is_some() {
                out.set("p", po);
            }
        }
        let is_video = name.to_ascii_lowercase().ends_with(".mp4")
            || name.to_ascii_lowercase().ends_with(".webm")
            || name.to_ascii_lowercase().ends_with(".mov")
            || name.to_ascii_lowercase().ends_with(".avi")
            || name.to_ascii_lowercase().ends_with(".mkv")
            || name.to_ascii_lowercase().ends_with(".ogv")
            || name.to_ascii_lowercase().ends_with(".ogg");
        if is_video {
            if let Some(br) = m.get("bitRate") { out.set("bitRate", br.clone()); }
            if let Some(dur) = m.get("duration") { out.set("duration", dur.clone()); }
            return out;
        }
        if let Some(c) = m.get("cameraData") {
            let mut co = Value::obj();
            if let Some(v) = c.get("lens").and_then(|v| v.as_str()) {
                if !v.is_empty() { let idx = self.lens(v); co.set("l", Value::from(idx)); }
            }
            if let Some(v) = c.get("make").and_then(|v| v.as_str()) {
                if !v.is_empty() { let idx = self.cam(v); co.set("m", Value::from(idx)); }
            }
            if let Some(v) = c.get("model").and_then(|v| v.as_str()) {
                if !v.is_empty() { let idx = self.cam(v); co.set("o", Value::from(idx)); }
            }
            for (long, short) in [("ISO", "i"), ("fStop", "s"), ("exposure", "e"), ("focalLength", "a")] {
                if let Some(v) = c.get(long) {
                    if !is_false_or_zero(v) { co.set(short, v.clone()); }
                }
            }
            if co.get("l").is_some() || co.get("m").is_some() || co.get("o").is_some()
                || co.get("i").is_some() || co.get("s").is_some() || co.get("e").is_some() || co.get("a").is_some() {
                out.set("c", co);
            }
        }
        out
    }
}

fn is_false_or_zero(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Bool(false) => true,
        Value::Num(f) => *f == 0.0,
        _ => false,
    }
}

fn offset_minutes(off: &str) -> Option<i64> {
    // Formats: "+08:00", "-05:30", "Z"
    let s = off.trim();
    if s == "Z" || s == "z" { return Some(0); }
    let (sign, rest) = if let Some(r) = s.strip_prefix('+') { (1, r) }
        else if let Some(r) = s.strip_prefix('-') { (-1, r) }
        else { return None; };
    let mut parts = rest.split(':');
    let h: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    Some(sign * (h * 60 + m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_media_short_fields() {
        let mut m = Value::obj();
        m.set("name", Value::Str("IMG_001.jpg".into()));
        let mut d = Value::obj();
        d.set("path", Value::Str("photos/2020/".into()));
        d.set("name", Value::Str("01".into()));
        m.set("directory", d);
        let mut md = Value::obj();
        let mut sz = Value::obj();
        sz.set("width", Value::from(4000i64));
        sz.set("height", Value::from(3000i64));
        md.set("size", sz);
        md.set("creationDate", Value::from(1600000000000i64));
        md.set("fileSize", Value::from(123456i64));
        md.set("keywords", Value::Arr(vec![Value::Str("beach".into())]));
        m.set("metadata", md);
        let mut cw = Value::obj();
        let mut dir = Value::obj();
        dir.set("media", Value::Arr(vec![m]));
        cw.set("directory", dir);

        let packed = Packer::new().pack(cw);
        let files = packed.get("directory").unwrap().get("media").unwrap().as_arr().unwrap();
        assert_eq!(files[0].get("n").unwrap().as_str(), Some("IMG_001.jpg"));
        assert_eq!(files[0].get("m").unwrap().get("d").unwrap().as_arr().unwrap()[0].as_i64(), Some(4000));
        assert_eq!(files[0].get("m").unwrap().get("t").unwrap().as_i64(), Some(1600000000));
        assert_eq!(packed.get("map").unwrap().get("keywords").unwrap().as_arr().unwrap()[0].as_str(), Some("beach"));
    }
}
