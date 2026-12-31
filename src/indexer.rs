//! Media folder indexing: recursive scan, EXIF/dimension extraction, directory caches.

use crate::config::Config;
use crate::db::{glob_match, Database, DirEntry, Face, MediaEntry, MetaFileEntry};
use crate::image;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub fn is_photo(ext: &str, cfg: &Config) -> bool {
    cfg.supported_photos().iter().any(|f| f.eq_ignore_ascii_case(ext))
}
pub fn is_video(ext: &str, cfg: &Config) -> bool {
    cfg.supported_videos().iter().any(|f| f.eq_ignore_ascii_case(ext))
}
pub fn is_metafile(ext: &str, cfg: &Config) -> bool {
    cfg.supported_metafiles().iter().any(|f| f.eq_ignore_ascii_case(ext))
}
pub fn is_media_name(name: &str, cfg: &Config) -> bool {
    match name.rsplit('.').next() {
        Some(ext) => is_photo(ext, cfg) || is_video(ext, cfg) || is_metafile(ext, cfg),
        None => false,
    }
}

fn file_mtime(p: &Path) -> i64 {
    fs::metadata(p).ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn excluded_dir(name: &str, rel: &str, abs: &Path, cfg: &Config) -> bool {
    for pattern in cfg.exclude_folders() {
        let p = pattern.trim();
        if p.is_empty() { continue; }
        if p.contains('/') {
            if p.starts_with('/') {
                if abs.to_string_lossy().eq_ignore_ascii_case(p) { return true; }
            } else if glob_match(p, rel) {
                return true;
            }
        } else if glob_match(p, name) {
            return true;
        }
    }
    false
}

fn excluded_file(name: &str, cfg: &Config) -> bool {
    cfg.exclude_files().iter().any(|p| glob_match(p, name))
}

/// Full (re)index of the media folder. Preserves IDs of previously indexed files.
pub fn index(cfg: &Config, db: &mut Database) -> Result<usize, String> {
    index_progress(cfg, db, &mut |_, _, _| true)
}

/// Same as `index`, reporting progress via `progress(seen, done, step)` and
/// aborting with Err("cancelled") when the callback returns false.
pub fn index_progress(
    cfg: &Config,
    db: &mut Database,
    progress: &mut dyn FnMut(u64, u64, &str) -> bool,
) -> Result<usize, String> {
    let root = cfg.media_folder();
    if !root.is_dir() {
        return Err(format!("Media folder does not exist: {}", root.display()));
    }

    let old_media: BTreeMap<(String, String), MediaEntry> = db.media.iter()
        .map(|m| ((m.directory.clone(), m.name.clone()), m.clone()))
        .collect();
    let old_dir_ids: BTreeMap<String, u64> = db.dirs.iter()
        .map(|d| (d.full_path(), d.id))
        .collect();
    let old_mf_ids: BTreeMap<(String, String), u64> = db.metafiles.iter()
        .map(|m| ((m.directory.clone(), m.name.clone()), m.id))
        .collect();

    let mut new_media: Vec<MediaEntry> = Vec::new();
    let mut new_mf: Vec<MetaFileEntry> = Vec::new();
    let mut dirs: Vec<DirEntry> = Vec::new();

    let mut stack: Vec<(PathBuf, String)> = vec![(root.clone(), String::new())];

    // Root directory entry
    dirs.push(DirEntry {
        id: old_dir_ids.get("").copied().unwrap_or_else(|| db.alloc_id()),
        path: String::new(),
        name: String::new(),
        last_modified: file_mtime(&root),
        media_count: 0,
        recursive_media_count: 0,
        youngest_media: None,
        oldest_media: None,
        cover: None,
    });

    while let Some((abs_dir, rel_dir)) = stack.pop() {
        let entries = match fs::read_dir(&abs_dir) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("[index] cannot read {}: {}", abs_dir.display(), e);
                continue;
            }
        };
        // Check exclusion marker files
        let mut skip = false;
        if let Ok(list) = fs::read_dir(&abs_dir) {
            for e in list.flatten() {
                let nm = e.file_name().to_string_lossy().to_string();
                if cfg.exclude_marker_files().iter().any(|m| m == &nm) {
                    skip = true;
                    break;
                }
            }
        }
        if skip {
            continue;
        }

        let mut subdirs: Vec<(PathBuf, String, String)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') && !cfg.exclude_files().is_empty() {
                // still allow hidden files unless explicitly excluded
            }
            if excluded_file(&name, cfg) {
                continue;
            }
            let path = entry.path();
            // Follow symlinks so symlinked photo/video folders on NAS are indexed.
            let meta = match fs::metadata(&path) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if meta.is_dir() {
                let rel_child = if rel_dir.is_empty() { name.clone() } else { format!("{}/{}", rel_dir, name) };
                if excluded_dir(&name, &rel_child, &path, cfg) {
                    continue;
                }
                subdirs.push((path, rel_child, name));
            } else if meta.is_file() {
                let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
                let mtime = file_mtime(&path);
                if is_photo(&ext, cfg) || is_video(&ext, cfg) {
                    let is_video = is_video(&ext, cfg);
                    let file_size = meta.len();
                    let key = (rel_dir.clone(), name.clone());
                    let entry = if let Some(old) = old_media.get(&key)
                        .filter(|m| m.mtime == mtime && m.file_size == file_size)
                    {
                        // Reuse metadata for unchanged file (O(1) lookup instead of O(N) scan)
                        let mut m = old.clone();
                        m.mtime = mtime;
                        m
                    } else {
                        build_media(cfg, db, &path, &rel_dir, &name, is_video, file_size, mtime, None)
                    };
                    new_media.push(entry);
                    if !progress(new_media.len() as u64, new_media.len() as u64, "Indexing") {
                        return Err("cancelled".to_string());
                    }
                } else if is_metafile(&ext, cfg) {
                    let id = old_mf_ids.get(&(rel_dir.clone(), name.clone())).copied()
                        .unwrap_or_else(|| db.alloc_id());
                    new_mf.push(MetaFileEntry { id, name, directory: rel_dir.clone() });
                }
            }
        }
        subdirs.sort_by(|a, b| a.2.cmp(&b.2));
        for (abs, rel, name) in subdirs {
            let id = old_dir_ids.get(&rel).copied().unwrap_or_else(|| db.alloc_id());
            dirs.push(DirEntry {
                id,
                path: rel_dir.clone(),
                name,
                last_modified: file_mtime(&abs),
                media_count: 0,
                recursive_media_count: 0,
                youngest_media: None,
                oldest_media: None,
                cover: None,
            });
            stack.push((abs, rel));
        }
    }

    // Compute directory caches (media count, youngest/oldest, cover, recursive counts)
    let mut dir_index: BTreeMap<String, usize> = BTreeMap::new();
    for (i, d) in dirs.iter().enumerate() {
        dir_index.insert(d.full_path(), i);
    }
    let mut by_dir: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, m) in new_media.iter().enumerate() {
        by_dir.entry(m.directory.clone()).or_default().push(i);
    }
    for (path, idxs) in &by_dir {
        if let Some(&di) = dir_index.get(path) {
            let dir = &mut dirs[di];
            dir.media_count = idxs.len() as u64;
            dir.youngest_media = idxs.iter().map(|&i| new_media[i].creation_date).max();
            dir.oldest_media = idxs.iter().map(|&i| new_media[i].creation_date).min();
            // Cover: highest rating, then newest date
            dir.cover = idxs.iter().copied()
                .max_by_key(|&i| (new_media[i].rating, new_media[i].creation_date))
                .map(|i| new_media[i].id);
        }
    }
    // Propagate recursive counts bottom-up, adding only direct children
    // (descendants are already included in their parent's recursive count).
    let mut recursive: BTreeMap<String, (u64, Option<i64>, Option<i64>)> = BTreeMap::new();
    for d in dirs.iter().rev() {
        let key = d.full_path();
        let prefix = if key.is_empty() { String::new() } else { format!("{}/", key) };
        let mut count = d.media_count;
        let mut youngest = d.youngest_media;
        let mut oldest = d.oldest_media;
        for (child_path, (cc, cy, co)) in &recursive {
            let is_direct = match child_path.strip_prefix(&prefix) {
                Some(rest) => !rest.contains('/'),
                None => false,
            };
            if is_direct {
                count += cc;
                youngest = max_opt(youngest, *cy);
                oldest = min_opt(oldest, *co);
            }
        }
        recursive.insert(key, (count, youngest, oldest));
    }
    for d in &mut dirs {
        let key = d.full_path();
        if let Some((c, y, o)) = recursive.get(&key) {
            d.recursive_media_count = *c;
            if d.youngest_media.is_none() { d.youngest_media = *y; }
            if d.oldest_media.is_none() { d.oldest_media = *o; }
        }
    }
    // Directories containing only subdirectories inherit the best cover from descendants.
    let mut recursive_cover: BTreeMap<String, (u32, i64, u64)> = BTreeMap::new();
    for (path, idxs) in &by_dir {
        if let Some(&i) = idxs.iter().max_by_key(|&&i| {
            (new_media[i].rating, new_media[i].creation_date, new_media[i].id)
        }) {
            let score = (new_media[i].rating, new_media[i].creation_date, new_media[i].id);
            let mut cur = path.as_str();
            loop {
                let e = recursive_cover.entry(cur.to_string()).or_insert(score);
                if *e < score { *e = score; }
                match cur.rfind('/') {
                    Some(pos) => cur = &cur[..pos],
                    None => break,
                }
            }
        }
    }
    for d in &mut dirs {
        if d.cover.is_none() {
            if let Some(&(_, _, id)) = recursive_cover.get(&d.full_path()) {
                d.cover = Some(id);
            }
        }
    }

    let count = new_media.len();
    db.media = new_media;
    db.dirs = dirs;
    db.metafiles = new_mf;
    db.indexed_at = crate::db::now_ms();
    db.rebuild_persons();
    let _ = db.save();
    Ok(count)
}

fn max_opt(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) { (Some(x), Some(y)) => Some(x.max(y)), (Some(x), None) => Some(x), (None, y) => y }
}
fn min_opt(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) { (Some(x), Some(y)) => Some(x.min(y)), (Some(x), None) => Some(x), (None, y) => y }
}

fn build_media(
    cfg: &Config,
    db: &mut Database,
    path: &Path,
    rel_dir: &str,
    name: &str,
    is_video: bool,
    file_size: u64,
    mtime: i64,
    _unused: Option<()>,
) -> MediaEntry {
    let id = db.alloc_id();
    let mut m = MediaEntry {
        id,
        name: name.to_string(),
        directory: rel_dir.to_string(),
        is_video,
        width: 0,
        height: 0,
        file_size,
        creation_date: mtime,
        creation_date_offset: None,
        title: None,
        caption: None,
        keywords: Vec::new(),
        faces: Vec::new(),
        rating: 0,
        camera_make: None,
        camera_model: None,
        lens: None,
        iso: None,
        f_stop: None,
        exposure: None,
        focal_length: None,
        gps: None,
        duration: 0.0,
        bit_rate: None,
        mtime,
    };
    // Read header for size + EXIF (64 KB covers APP1/EXIF and SOF for typical
    // photos). XMP packets with many face regions can exceed that window, so
    // keep reading (up to 256 KB) only when a MWG region list is truncated.
    let mut head = Vec::new();
    if let Ok(mut f) = fs::File::open(path) {
        use std::io::Read;
        let mut buf = [0u8; 65536];
        match f.read(&mut buf) {
            Ok(0) => {}
            Ok(n) => head.extend_from_slice(&buf[..n]),
            Err(_) => {}
        }
        let has_regions = head.windows(14).any(|w| w == b"mwg-rs:Regions");
        let regions_closed = head.windows(21).any(|w| w == b"</mwg-rs:RegionList>");
        if has_regions && !regions_closed {
            let mut rest = Vec::new();
            match f.take(196608).read_to_end(&mut rest) {
                Ok(_) => head.extend_from_slice(&rest),
                Err(_) => {}
            }
        }
    }
    let meta = image::read_meta(&head, name);
    m.width = meta.width;
    m.height = meta.height;
    m.title = meta.title;
    m.caption = meta.caption;
    m.keywords = meta.keywords;
    m.rating = meta.rating.unwrap_or(0);
    m.camera_make = meta.make;
    m.camera_model = meta.model;
    m.lens = meta.lens;
    m.iso = meta.iso;
    m.f_stop = meta.f_stop;
    m.exposure = meta.exposure;
    m.focal_length = meta.focal_length;
    m.gps = meta.gps;
    // Face regions from XMP mwg-rs: convert the stArea ratios (centre-based)
    // into a pixel box (corner-based), mirroring MetadataLoader.mapFaces.
    // No orientation swap: thumbnails/preview keep the raw pixel axes.
    if !meta.faces.is_empty() && m.width > 0 && m.height > 0 {
        let (w, h) = (m.width as f64, m.height as f64);
        m.faces = meta.faces.iter().map(|f| {
            let bw = (f.w * w).round() as i64;
            let bh = (f.h * h).round() as i64;
            let left = ((f.x * w).round() as i64 - bw / 2).max(0) as u32;
            let top = ((f.y * h).round() as i64 - bh / 2).max(0) as u32;
            Face { name: f.name.clone(), box_: Some([left, top, bw.max(0) as u32, bh.max(0) as u32]) }
        }).collect();
        // keywordsToPersons (default on): drop keywords equal to face names.
        let ktp = cfg.get("Faces.keywordsToPersons").and_then(|v| v.as_bool()).unwrap_or(true);
        if ktp {
            let names: Vec<String> = m.faces.iter().map(|f| f.name.clone()).collect();
            m.keywords.retain(|k| !names.iter().any(|n| n.eq_ignore_ascii_case(k)));
        }
    }
    if let Some(cd) = meta.creation_date.as_deref().and_then(image::exif_date_to_ms) {
        m.creation_date = cd;
    }
    if is_video {
        if let Some((dur, br)) = mp4_info(&head) {
            m.duration = dur;
            m.bit_rate = br;
        }
    }
    // Sibling .xmp file with same name (PiGallery 2 supports this)
    let xmp = path.with_extension(format!("{}.xmp", path.extension().and_then(|e| e.to_str()).unwrap_or("")));
    if xmp.exists() {
        if let Ok(s) = fs::read_to_string(&xmp) {
            let mut xm = image::ImageMeta::default();
            image::parse_xmp_pub(s.as_bytes(), &mut xm);
            if xm.title.is_some() { m.title = xm.title; }
            if xm.caption.is_some() { m.caption = xm.caption; }
            if !xm.keywords.is_empty() { m.keywords = xm.keywords; }
            if let Some(r) = xm.rating { m.rating = r; }
        }
    }
    let _ = cfg;
    m
}

/// Minimal MP4 `mvhd` atom parser for duration (seconds) and bitrate.
pub fn mp4_info(data: &[u8]) -> Option<(f64, Option<u64>)> {
    fn find(data: &[u8], tag: &[u8; 4], start: usize, depth: usize) -> Option<usize> {
        if depth > 6 { return None; }
        let mut i = start;
        while i + 8 <= data.len() {
            let size = u32::from_be_bytes(data[i..i + 4].try_into().ok()?) as usize;
            let typ = &data[i + 4..i + 8];
            if size < 8 { break; }
            if typ == tag { return Some(i); }
            if matches!(typ, b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl") {
                if let Some(p) = find(data, tag, i + 8, depth + 1) { return Some(p); }
            }
            i += size;
        }
        None
    }
    let p = find(data, b"mvhd", 0, 0)?;
    if p + 32 > data.len() { return None; }
    let version = data[p + 8];
    if version == 0 && p + 28 <= data.len() {
        let timescale = u32::from_be_bytes(data[p + 20..p + 24].try_into().ok()?) as f64;
        let duration = u32::from_be_bytes(data[p + 24..p + 28].try_into().ok()?) as f64;
        if timescale > 0.0 { return Some((duration / timescale, None)); }
    } else if version == 1 && p + 36 <= data.len() {
        let timescale = u32::from_be_bytes(data[p + 32..p + 36].try_into().ok()?) as f64;
        let duration = u64::from_be_bytes(data[p + 36..p + 44].try_into().ok()?) as f64;
        if timescale > 0.0 { return Some((duration / timescale, None)); }
    }
    None
}
