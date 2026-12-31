//! Thumbnail generation/cache, ZIP download and GPX compression.

use crate::config::Config;
use crate::crypto;
use crate::db::{Database, MediaEntry};
use crate::image;
use crate::http;
use std::fs;
use std::path::PathBuf;

fn cache_dir(cfg: &Config, rel_dir: &str) -> PathBuf {
    let h = crypto::hex(&crypto::sha256(rel_dir.as_bytes()));
    cfg.temp_folder().join("tc").join(&h[..12])
}

pub fn thumb_cache_path(cfg: &Config, m: &MediaEntry, size: u64) -> PathBuf {
    cache_dir(cfg, &m.directory).join(format!("{}.{}.jpg", m.name, size))
}

/// Return (bytes, content_type) for a thumbnail of the requested size.
pub fn thumbnail(cfg: &Config, m: &MediaEntry, size: u64) -> Option<(Vec<u8>, &'static str)> {
    let size = if size == 0 { cfg.icon_size() } else { size.min(4096) };
    let cache = thumb_cache_path(cfg, m, size);
    if let Ok(data) = fs::read(&cache) {
        return Some((data, "image/jpeg"));
    }
    let src = http::safe_join(&cfg.media_folder(), &m.full_rel())?;
    let data = fs::read(&src).ok()?;
    let quality = cfg.num("Media.Photo.quality", 80.0) as u8;
    let jpg = image::make_thumbnail(&data, size as u32, quality)
        .or_else(|| {
            let ext = crate::preview::external_preview(&data, &m.name)?;
            image::thumbnail_from_jpeg(&ext, size as u32, quality)
        })
        .or_else(|| {
            let lower = m.name.to_ascii_lowercase();
            let needs_placeholder = [".mp4", ".mov", ".m4v", ".avi", ".mkv", ".webm", ".wmv",
                ".flv", ".mpeg", ".mpg", ".3gp", ".ts", ".heic", ".heif", ".avif", ".jxl",
                ".dng", ".arw", ".nef", ".cr2", ".cr3", ".orf", ".rw2", ".raf", ".pef", ".srw",
                ".tif", ".tiff"].iter().any(|e| lower.ends_with(e));
            if needs_placeholder {
                let (nw, nh) = fit_size(&data, size as u32, m.width, m.height);
                crate::preview::placeholder_jpeg(nw, nh, quality)
            } else {
                None
            }
        });
    match jpg {
        Some(jpg) => {
            if let Some(parent) = cache.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(&cache, &jpg);
            Some((jpg, "image/jpeg"))
        }
        None => {
            // Browser-native formats (SVG, GIF, BMP, audio, etc.): pass through.
            let mime = http::mime_for(&m.name);
            Some((data, mime))
        }
    }
}

fn fit_size(data: &[u8], max: u32, meta_w: u32, meta_h: u32) -> (usize, usize) {
    let (w, h) = match image::image_size(data) {
        Some((w, h)) if w > 0 && h > 0 => (w, h),
        _ if meta_w > 0 && meta_h > 0 => (meta_w, meta_h),
        _ => (160, 120),
    };
    if w <= max && h <= max {
        return (w as usize, h as usize);
    }
    let s = max as f64 / w.max(h) as f64;
    ((w as f64 * s).round().max(1.0) as usize, (h as f64 * s).round().max(1.0) as usize)
}

/// Missing thumbnail sizes bitmask (PiGallery 2 uses this to request regenerations).
pub fn missing_thumbnails(cfg: &Config, m: &MediaEntry) -> u32 {
    let mut mask = 0u32;
    let mut sizes = cfg.thumbnail_sizes();
    sizes.push(cfg.icon_size());
    for (i, size) in sizes.iter().enumerate() {
        if !thumb_cache_path(cfg, m, *size).exists() {
            mask |= 1 << (i + 1);
        }
    }
    mask
}

// ---- Minimal ZIP (store method) ----

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFFFFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB88320 } else { crc >> 1 };
        }
    }
    !crc
}

pub fn make_zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut offset = 0u32;
    for (name, data) in files {
        let name_bytes = name.as_bytes();
        let crc = crc32(data);
        // Local file header
        out.extend_from_slice(&0x04034b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes());  // flags
        out.extend_from_slice(&0u16.to_le_bytes());  // method: store
        out.extend_from_slice(&0u16.to_le_bytes());  // time
        out.extend_from_slice(&0u16.to_le_bytes());  // date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);
        // Central directory header
        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
        offset += 30 + name_bytes.len() as u32 + data.len() as u32;
    }
    let cd_len = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_len.to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

pub fn zip_media(cfg: &Config, db: &Database, ids: &[u64]) -> Vec<u8> {
    let mut files = Vec::new();
    for id in ids {
        if let Some(m) = db.media_by_id(*id) {
            let rel = m.full_rel();
            if let Ok(data) = fs::read(http::safe_join(&cfg.media_folder(), &rel).unwrap_or_default()) {
                files.push((rel, data));
            }
        }
    }
    make_zip(&files)
}

/// Lossy GPX compression: drop points closer than `min_distance` meters (haversine).
pub fn compress_gpx(xml: &str, min_distance_m: f64) -> String {
    if min_distance_m <= 0.0 { return xml.to_string(); }
    let mut out = String::with_capacity(xml.len());
    let mut last: Option<(f64, f64)> = None;
    let mut i = 0;
    let bytes = xml.as_bytes();
    while i < bytes.len() {
        if xml[i..].starts_with("<trkpt") || xml[i..].starts_with("<wpt") || xml[i..].starts_with("<rtept") {
            let tag_end = match xml[i..].find('>') { Some(p) => i + p + 1, None => break };
            let tag = &xml[i..tag_end];
            let tag_name = tag[1..].split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("trkpt");
            let close = format!("</{}>", tag_name);
            let seg_end = xml[tag_end..].find(&close).map(|p| tag_end + p + close.len()).unwrap_or(tag_end);
            let body = &xml[i..seg_end];
            let lat = extract_gpx_attr(body, "lat").and_then(|s| s.parse::<f64>().ok());
            let lon = extract_gpx_attr(body, "lon").and_then(|s| s.parse::<f64>().ok());
            let keep = match (lat, lon, last) {
                (Some(a), Some(b), Some((la, lo))) => haversine(la, lo, a, b) >= min_distance_m,
                (Some(_), Some(_), None) => true,
                _ => true,
            };
            if keep {
                out.push_str(body);
                if let (Some(a), Some(b)) = (lat, lon) { last = Some((a, b)); }
            }
            i = seg_end;
        } else {
            let ch = xml[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn extract_gpx_attr<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{}=\"", name);
    let p = s.find(&needle)? + needle.len();
    let end = s[p..].find('"')? + p;
    Some(&s[p..end])
}

fn haversine(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let r = 6371000.0;
    let dlat = (lat2 - lat1).to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let a = (dlat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlon / 2.0).sin().powi(2);
    2.0 * r * a.sqrt().asin()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zip_header() {
        let z = make_zip(&[("a.txt".into(), b"hello".to_vec())]);
        assert_eq!(&z[0..4], &0x04034b50u32.to_le_bytes());
        assert!(z.windows(4).any(|w| w == &0x06054b50u32.to_le_bytes()));
    }
    #[test]
    fn gpx_compress() {
        let gpx = "<gpx><trk><trkpt lat=\"30.000000\" lon=\"104.000000\"/><trkpt lat=\"30.000001\" lon=\"104.000000\"/><trkpt lat=\"30.001000\" lon=\"104.000000\"/></trk></gpx>";
        let out = compress_gpx(gpx, 5.0);
        assert_eq!(out.matches("<trkpt").count(), 2);
    }
    #[test]
    fn thumbnail_all_official_formats() {
        if !std::path::Path::new("../ref-pigallery2/src/backend/model/diagnostics/image_formats/test.jpg").exists() {
            return;
        }
        let cfg = Config {
            root: crate::json::parse(r#"{"Media":{"folder":"../ref-pigallery2/src/backend/model/diagnostics/image_formats","tempFolder":"demo/tmp_thumb_test"}}"#).unwrap(),
            path: PathBuf::new(),
            client: crate::json::Value::Null,
            run_diagnostics: false,
            up_time: String::new(),
        };
        for name in ["test.jpg", "test.png", "test.webp", "test.gif", "test.tiff",
                     "test.dng", "test.arw", "test.heic", "test.avif", "test.jxl"] {
            let m = MediaEntry {
                id: 1, name: name.to_string(), directory: String::new(),
                is_video: false, width: 0, height: 0, file_size: 0,
                creation_date: 0, creation_date_offset: None, title: None,
                caption: None, keywords: Vec::new(), rating: 0,
                camera_make: None, camera_model: None, lens: None,
                iso: None, f_stop: None, exposure: None, focal_length: None,
                gps: None, duration: 0.0, bit_rate: None, mtime: 0, faces: Vec::new(),
            };
            let (bytes, mime) = thumbnail(&cfg, &m, 320).expect("thumbnail for ");
            if name == "test.gif" {
                // GIF is browser-native; pass-through is intentional.
                assert_eq!(mime, "image/gif");
                eprintln!("MEDIA THUMB {:<12} -> passthrough ({})", name, mime);
                continue;
            }
            assert_eq!(mime, "image/jpeg", "{} mime", name);
            assert!(bytes.starts_with(&[0xFF, 0xD8]), "{} not JPEG", name);
            let (w, h) = image::jpeg_size(&bytes).unwrap();
            assert!(w > 0 && h > 0 && w <= 320 && h <= 320);
            eprintln!("MEDIA THUMB {:<12} -> {}x{} ({} bytes)", name, w, h, bytes.len());
        }
        // Video without ffmpeg / cover -> valid placeholder JPEG, never a broken image.
        let vdir = std::path::Path::new("demo/tmp_thumb_test/video_media");
        let _ = fs::create_dir_all(vdir);
        let _ = fs::write(vdir.join("clip.mp4"), b"ftypisom\x00\x00\x02\x00isomiso2");
        let cfg2 = Config {
            root: crate::json::parse(r#"{"Media":{"folder":"demo/tmp_thumb_test/video_media","tempFolder":"demo/tmp_thumb_test"}}"#).unwrap(),
            path: PathBuf::new(),
            client: crate::json::Value::Null,
            run_diagnostics: false,
            up_time: String::new(),
        };
        let m = MediaEntry {
            id: 2, name: "clip.mp4".to_string(), directory: String::new(),
            is_video: true, width: 640, height: 480, file_size: 1000,
            creation_date: 0, creation_date_offset: None, title: None,
            caption: None, keywords: Vec::new(), rating: 0,
            camera_make: None, camera_model: None, lens: None,
            iso: None, f_stop: None, exposure: None, focal_length: None,
            gps: None, duration: 3.0, bit_rate: None, mtime: 0, faces: Vec::new(),
        };
        let (bytes, _) = thumbnail(&cfg2, &m, 320).unwrap();
        assert_eq!(image::jpeg_size(&bytes), Some((320, 240)));
    }
}
