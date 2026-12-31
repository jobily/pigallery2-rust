//! Embedded preview extraction (RAW/TIFF, HEIC/AVIF, MP4 cover), optional
//! external `ffmpeg` frame extraction, and placeholder thumbnail generation.
//! Pure-Rust core with zero mandatory third-party dependencies.

use crate::image;
use std::io::Write;
use std::process::{Command, Stdio};

/// Locate a valid embedded JPEG inside a slice starting at `pos`.
fn jpeg_at(data: &[u8], pos: usize) -> Option<&[u8]> {
    if pos + 4 > data.len() || data[pos] != 0xFF || data[pos + 1] != 0xD8 || data[pos + 2] != 0xFF {
        return None;
    }
    let (w, h) = image::jpeg_size(&data[pos..])?;
    if w < 16 || h < 16 || w > 32768 || h > 32768 {
        return None;
    }
    // Find EOI; reject tiny/corrupt streams.
    let limit = (pos + 32 * 1024 * 1024).min(data.len());
    let mut i = pos + 2;
    while i + 1 < limit {
        if data[i] == 0xFF && data[i + 1] == 0xD9 {
            return Some(&data[pos..i + 2]);
        }
        i += 1;
    }
    None
}

/// Scan a window of a container for an embedded JPEG (used when IFD/box
/// parsing cannot locate a preview, common in CR2/NEF/ORF/RAF files).
fn scan_embedded_jpeg(data: &[u8], limit: usize) -> Option<&[u8]> {
    let end = limit.min(data.len());
    let mut i = 0usize;
    while i + 4 < end {
        if data[i] == 0xFF && data[i + 1] == 0xD8 && data[i + 2] == 0xFF {
            if let Some(jpg) = jpeg_at(data, i) {
                if jpg.len() >= 256 {
                    return Some(jpg);
                }
            }
        }
        i += 1;
    }
    None
}

// ---------------------------------------------------------------------------
// TIFF / RAW (DNG, ARW, NEF, CR2, ORF, RW2, PEF, SRW, TIFF)
// ---------------------------------------------------------------------------

fn tiff_u16(data: &[u8], p: usize, le: bool) -> Option<u16> {
    let b = data.get(p..p + 2)?;
    Some(if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) })
}
fn tiff_u32(data: &[u8], p: usize, le: bool) -> Option<u32> {
    let b = data.get(p..p + 4)?;
    Some(if le { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) })
}
fn tag_value_u32(data: &[u8], p: usize, ty: u16, le: bool) -> Option<u32> {
    match ty {
        3 => tiff_u16(data, p, le).map(u32::from),
        4 => tiff_u32(data, p, le),
        _ => None,
    }
}

/// Visit IFD0 and all SubIFDs (tag 330), returning the first embedded JPEG.
fn tiff_preview(data: &[u8]) -> Option<&[u8]> {
    let le = match data.get(0..4)? {
        b"II*\x00" => true,
        b"MM\x00*" => false,
        _ => return None,
    };
    let root = tiff_u32(data, 4, le)? as usize;
    let mut queue = vec![root];
    let mut seen = 0usize;
    while let Some(ifd) = queue.pop() {
        seen += 1;
        if seen > 24 || ifd + 2 > data.len() {
            continue;
        }
        let n = tiff_u16(data, ifd, le)? as usize;
        if n > 512 || ifd + 2 + n * 12 > data.len() {
            continue;
        }
        let mut compression = 0u32;
        let mut jpeg_off = None;
        let mut jpeg_len = None;
        let mut strip_off = None;
        let mut strip_len = None;
        let mut sub_ifds = Vec::new();
        for i in 0..n {
            let e = ifd + 2 + i * 12;
            let tag = tiff_u16(data, e, le)?;
            let ty = tiff_u16(data, e + 2, le)?;
            let cnt = tiff_u32(data, e + 4, le)?;
            let vp = e + 8;
            match tag {
                259 => compression = tag_value_u32(data, vp, ty, le).unwrap_or(0),
                513 if cnt >= 1 => jpeg_off = tag_value_u32(data, vp, ty, le),
                514 if cnt >= 1 => jpeg_len = tag_value_u32(data, vp, ty, le),
                273 if cnt >= 1 => strip_off = tag_value_u32(data, vp, ty, le),
                279 if cnt >= 1 => strip_len = tag_value_u32(data, vp, ty, le),
                330 if cnt >= 1 => {
                    if let Some(base) = tag_value_u32(data, vp, ty, le) {
                        let count = cnt.min(32) as usize;
                        if ty == 4 && base as usize + count * 4 <= data.len() {
                            for k in 0..count {
                                if let Some(sub) = tiff_u32(data, base as usize + k * 4, le) {
                                    sub_ifds.push(sub as usize);
                                }
                            }
                        } else if ty == 13 && base as usize + count <= data.len() {
                            for k in 0..count {
                                sub_ifds.push(data[base as usize + k] as usize);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        // JPEGInterchangeFormat / FormatLength (ARW, many DNG/NEF)
        if let (Some(off), Some(len)) = (jpeg_off, jpeg_len) {
            if off as usize + 4 <= data.len() {
                let end = (off as usize + len as usize).min(data.len());
                if let Some(jpg) = jpeg_at(data, off as usize) {
                    if jpg.len() <= end - off as usize + 2 {
                        return Some(jpg);
                    }
                }
            }
        }
        // JPEG-compressed strip (DNG IFD0 Compression=7)
        if compression == 7 {
            if let (Some(off), Some(len)) = (strip_off, strip_len) {
                if off as usize + 4 <= data.len() {
                    let end = (off as usize + len as usize).min(data.len());
                    if let Some(jpg) = jpeg_at(&data[..end], off as usize) {
                        return Some(jpg);
                    }
                }
            }
        }
        queue.extend(sub_ifds);
    }
    None
}

// ---------------------------------------------------------------------------
// ISO BMFF (HEIC / HEIF / AVIF / MP4)
// ---------------------------------------------------------------------------

fn be_u32(data: &[u8], p: usize) -> Option<u32> {
    let b = data.get(p..p + 4)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}
fn be_u16(data: &[u8], p: usize) -> Option<u16> {
    let b = data.get(p..p + 2)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

/// Collect (type, payload) of every child box in a container range.
fn boxes(data: &[u8], mut p: usize, end: usize) -> Vec<(&[u8], usize, usize)> {
    let mut out = Vec::new();
    while p + 8 <= end {
        let sz = be_u32(data, p).unwrap_or(0) as usize;
        let typ = &data[p + 4..p + 8];
        let (hdr, size) = if sz == 1 {
            if p + 16 > end { break; }
            (16, be_u64(data, p + 8).unwrap_or(0) as usize)
        } else if sz == 0 {
            (8, end - p)
        } else {
            (8, sz)
        };
        if size < hdr || p + size > end {
            break;
        }
        out.push((typ, p + hdr, p + size));
        p += size;
    }
    out
}

fn be_u64(data: &[u8], p: usize) -> Option<u64> {
    let b = data.get(p..p + 8)?;
    Some(u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
}

/// Parse ISO `iloc` box into (item_id, offset, length) extents.
fn parse_iloc(data: &[u8], p: usize, end: usize) -> Vec<(u16, usize, usize)> {
    let mut out = Vec::new();
    if p + 8 > end { return out; }
    let ver = data[p];
    let flags = ((data[p + 1] as usize) << 16) | ((data[p + 2] as usize) << 8) | data[p + 3] as usize;
    let mut q = p + 4;
    let osz = (data.get(q).copied().unwrap_or(0) >> 4) as usize;
    let lsz = (data.get(q).copied().unwrap_or(0) & 0xf) as usize;
    q += 1;
    let bosz = (data.get(q).copied().unwrap_or(0) >> 4) as usize;
    let isz = (data.get(q).copied().unwrap_or(0) & 0xf) as usize;
    q += 1;
    let cnt = be_u16(data, q).unwrap_or(0) as usize;
    q += 2;
    for _ in 0..cnt.min(4096) {
        let iid = if ver < 2 {
            let v = be_u16(data, q); q += 2; v
        } else {
            let v = be_u32(data, q).map(|v| v as u16); q += 4; v
        };
        let Some(iid) = iid else { break };
        if ver >= 2 { q += 2; } // construction_method
        q += 2; // data_reference_index
        let base = if q + bosz <= end {
            let v = be_bytes(data, q, bosz);
            q += bosz;
            v
        } else { break };
        let ec = be_u16(data, q).unwrap_or(0) as usize;
        q += 2;
        for _ in 0..ec.min(64) {
            if (flags & 1) != 0 { q += isz; } // extent_index
            let off = be_bytes(data, q, osz); q += osz;
            let len = be_bytes(data, q, lsz); q += lsz;
            let abs = base.saturating_add(off);
            out.push((iid, abs, len));
            if q > end { return out; }
        }
    }
    out
}

fn be_bytes(data: &[u8], p: usize, n: usize) -> usize {
    let mut v = 0usize;
    for k in 0..n {
        v = (v << 8) | data.get(p + k).copied().unwrap_or(0) as usize;
    }
    v
}

/// Extract a JPEG thumbnail/preview from an ISO BMFF container:
///  * MP4 `moov/udta/meta/ilst/covr` embedded cover
///  * HEIC/AVIF `meta/iloc` items with `mime` = image/jpeg or `thmb` type
fn bmff_preview(data: &[u8]) -> Option<&[u8]> {
    let top = boxes(data, 0, data.len());
    // MP4 cover art
    for (typ, a, b) in &top {
        if *typ == b"moov" {
            for (t2, c, d) in boxes(data, *a, *b) {
                if t2 == b"udta" {
                    for (t3, e, f) in boxes(data, c, d) {
                        if t3 == b"meta" {
                            let start = if data.get(e..e + 4) == Some(&[0, 0, 0, 0]) { e + 4 } else { e };
                            for (t4, g, h) in boxes(data, start, f) {
                                if t4 == b"ilst" {
                                    for (t5, i, j) in boxes(data, g, h) {
                                        if t5 == b"covr" {
                                            if let Some(jpg) = covr_jpeg(data, i, j) {
                                                return Some(jpg);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    // HEIC / AVIF thumbnail item
    for (typ, a, b) in &top {
        if *typ != b"meta" { continue; }
        let start = if data.get(*a..*a + 4) == Some(&[0, 0, 0, 0]) { *a + 4 } else { *a };
        let children = boxes(data, start, *b);
        let mut item_types: Vec<(u16, [u8; 4])> = Vec::new();
        for (t, c, d) in &children {
            if *t == b"iinf" {
                // fullbox version + flags (4), then count (2 or 4)
                let ver = data.get(*c).copied().unwrap_or(0);
                let mut q = *c + 4;
                let cnt = if ver < 2 {
                    let v = be_u16(data, q).unwrap_or(0); q += 2; v as usize
                } else {
                    let v = be_u32(data, q).unwrap_or(0); q += 4; v as usize
                };
                for _ in 0..cnt.min(4096) {
                    if q + 8 > *d { break; }
                    let sz = be_u32(data, q).unwrap_or(0) as usize;
                    if sz < 8 || q + sz > *d { break; }
                    if &data[q + 4..q + 8] == b"infe" {
                        let iv = data[q + 8];
                        let mut r = q + 12;
                        let iid = if iv < 2 {
                            let v = be_u16(data, r); r += 2; v
                        } else {
                            let v = be_u32(data, r); r += 4; v.map(|x| x as u16)
                        };
                        r += 2; // item_protection_index
                        if let Some(iid) = iid {
                            if let Some(kind) = data.get(r..r + 4) {
                                let mut t = [0u8; 4];
                                t.copy_from_slice(kind);
                                item_types.push((iid, t));
                            }
                        }
                    }
                    q += sz;
                }
            }
        }
        for (t, c, d) in &children {
            if *t == b"iloc" {
                for (iid, off, len) in parse_iloc(data, *c, *d) {
                    if len < 64 || off + len > data.len() { continue; }
                    let is_jpeg_item = item_types.iter().any(|(id, kind)| {
                        *id == iid && (*kind == *b"thmb" || *kind == *b"mime")
                    });
                    if !is_jpeg_item { continue; }
                    if let Some(jpg) = jpeg_at(data, off) {
                        if jpg.len() <= len { return Some(jpg); }
                    }
                }
                // Some HEIC files store the JPEG thumbnail inside `mdat`
                // without an explicit `thmb` infe entry.
                for (t2, c2, d2) in &top {
                    if *t2 == b"mdat" {
                        if let Some(jpg) = scan_embedded_jpeg(&data[*c2..*d2], 8 * 1024 * 1024) {
                            let base = *c2;
                            return Some(&data[base + (jpg.as_ptr() as usize - data[*c2..*d2].as_ptr() as usize)
                                ..base + (jpg.as_ptr() as usize - data[*c2..*d2].as_ptr() as usize) + jpg.len()]);
                        }
                    }
                }
            }
        }
    }
    None
}

fn covr_jpeg(data: &[u8], p: usize, end: usize) -> Option<&[u8]> {
    let mut q = p;
    while q + 8 <= end {
        let sz = be_u32(data, q)? as usize;
        if sz < 8 || q + sz > end { break; }
        let typ = &data[q + 4..q + 8];
        let hdr = if sz == 1 { 16 } else { 8 };
        if typ == b"data" && q + hdr + 8 <= end {
            let body = q + hdr + 8; // skip 4 version/flags + 4 locale indicator
            if body < q + sz {
                let slice = &data[body..q + sz];
                if slice.starts_with(&[0xFF, 0xD8]) {
                    return jpeg_at(data, body);
                }
            }
        }
        q += sz;
    }
    None
}

/// Extract an embedded JPEG preview from a RAW / HEIC / AVIF / MP4 file.
pub fn extract_embedded_jpeg(data: &[u8]) -> Option<&[u8]> {
    if data.starts_with(b"II*\x00") || data.starts_with(b"MM\x00*") {
        if let Some(j) = tiff_preview(data) { return Some(j); }
        return scan_embedded_jpeg(data, 24 * 1024 * 1024);
    }
    if data.len() >= 12 && &data[4..8] == b"ftyp" {
        if let Some(j) = bmff_preview(data) { return Some(j); }
        // HEIC/AVIF/MP4 files with a raw JPEG preview appended or inside mdat
        return scan_embedded_jpeg(data, 24 * 1024 * 1024);
    }
    None
}

// ---------------------------------------------------------------------------
// Optional external ffmpeg extraction (only when installed on the host)
// ---------------------------------------------------------------------------

/// Try `ffmpeg` to decode a frame/preview of a video, HEIC, AVIF or RAW file.
/// Returns decoded JPEG bytes; never panics or requires ffmpeg to be present.
pub fn external_preview(data: &[u8], name: &str) -> Option<Vec<u8>> {
    let lower = name.to_ascii_lowercase();
    let is_video = [".mp4", ".mov", ".m4v", ".avi", ".mkv", ".webm", ".wmv", ".flv", ".mpeg", ".mpg", ".3gp", ".ts"]
        .iter().any(|e| lower.ends_with(e));
    let is_still = [".heic", ".heif", ".avif", ".dng", ".arw", ".nef", ".cr2", ".cr3", ".orf", ".rw2", ".raf", ".pef", ".srw", ".tiff", ".tif", ".jxl"]
        .iter().any(|e| lower.ends_with(e));
    if !is_video && !is_still {
        return None;
    }
    // Small inputs only: avoid spawning ffmpeg on huge multi-GB videos.
    if data.len() > 256 * 1024 * 1024 {
        return None;
    }
    let tmp = std::env::temp_dir().join(format!("pg2_prev_{}_{}", std::process::id(), crypto_short(name)));
    if fs_write(&tmp, data).is_err() {
        return None;
    }
    let mut cmd = Command::new("ffmpeg");
    cmd.arg("-hide_banner").arg("-loglevel").arg("error");
    if is_video {
        cmd.arg("-ss").arg("1");
    }
    cmd.arg("-i").arg(&tmp)
        .arg("-frames:v").arg("1")
        .arg("-f").arg("image2pipe")
        .arg("-vcodec").arg("mjpeg")
        .arg("pipe:1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let out = cmd.output().ok().and_then(|o| {
        if o.status.success() && o.stdout.starts_with(&[0xFF, 0xD8]) && o.stdout.len() > 64 {
            Some(o.stdout)
        } else {
            None
        }
    });
    let _ = std::fs::remove_file(&tmp);
    out
}

fn fs_write(p: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    let mut f = std::fs::File::create(p)?;
    f.write_all(data)
}

fn crypto_short(s: &str) -> String {
    let mut h = 2166136261u32;
    for b in s.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    format!("{:08x}", h)
}

// ---------------------------------------------------------------------------
// Placeholder JPEG (video / unsupported stills)
// ---------------------------------------------------------------------------

/// Generate a simple dark slate placeholder with a subtle diagonal gradient
/// and light border so unsupported formats still produce valid thumbnails.
pub fn placeholder_jpeg(w: usize, h: usize, quality: u8) -> Option<Vec<u8>> {
    let (w, h) = (w.clamp(16, 512), h.clamp(16, 512));
    let mut rgb = vec![0u8; w * h * 3];
    for y in 0..h {
        for x in 0..w {
            let t = (x + y) as f64 / (w + h) as f64;
            let border = x < 2 || y < 2 || x + 2 >= w || y + 2 >= h;
            let base = if border { 108.0 } else { 42.0 + 26.0 * t };
            let i = (y * w + x) * 3;
            rgb[i] = base as u8;
            rgb[i + 1] = (base + 4.0) as u8;
            rgb[i + 2] = (base + 12.0) as u8;
        }
    }
    // Small play triangle in the center to mark video placeholders.
    let cx = w / 2;
    let cy = h / 2;
    let r = (w.min(h) / 6).max(8);
    for y in cy.saturating_sub(r)..(cy + r).min(h) {
        for x in cx.saturating_sub(r)..(cx + r).min(w) {
            let dx = x as i32 - cx as i32 + r as i32 / 3;
            let dy = y as i32 - cy as i32;
            if dx >= 0 && dx <= r as i32 && dy.abs() * 2 <= (r as i32 - dx) {
                let i = (y * w + x) * 3;
                rgb[i] = 210;
                rgb[i + 1] = 216;
                rgb[i + 2] = 228;
            }
        }
    }
    image::encode_jpeg(&rgb, w, h, quality)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dng_embedded_jpeg() {
        let p = "../ref-pigallery2/src/backend/model/diagnostics/image_formats/test.dng";
        if let Ok(d) = std::fs::read(p) {
            let j = extract_embedded_jpeg(&d).expect("DNG should contain JPEG preview");
            assert_eq!(&j[0..2], &[0xFF, 0xD8]);
            let (w, h) = image::jpeg_size(j).unwrap();
            assert!(w > 100 && h > 100, "DNG preview {}x{}", w, h);
        }
    }

    #[test]
    fn arw_embedded_jpeg() {
        let p = "../ref-pigallery2/src/backend/model/diagnostics/image_formats/test.arw";
        if let Ok(d) = std::fs::read(p) {
            let j = extract_embedded_jpeg(&d).expect("ARW should contain JPEG preview");
            assert_eq!(&j[0..2], &[0xFF, 0xD8]);
            let (w, h) = image::jpeg_size(j).unwrap();
            assert!(w > 100 && h > 100, "ARW preview {}x{}", w, h);
        }
    }

    #[test]
    fn placeholder_is_jpeg() {
        let j = placeholder_jpeg(160, 120, 80).unwrap();
        assert_eq!(&j[0..2], &[0xFF, 0xD8]);
        assert_eq!(image::jpeg_size(&j), Some((160, 120)));
    }
}
