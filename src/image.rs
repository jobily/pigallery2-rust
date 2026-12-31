//! Pure-Rust image metadata (size / EXIF / XMP) and thumbnail generation
//! (JPEG / PNG / WebP decode, embedded RAW/HEIC preview decode, JPEG encode).
//! No external crates, no libvips, no ImageMagick required.

/// A face region parsed from XMP `mwg-rs:Regions` (MWG face regions, as
/// written by Picasa / Lightroom / exiftool). Coordinates are the raw
/// stArea ratios (centre-based): x/y centre, w/h extent.
#[derive(Clone, Debug)]
pub struct XmpFace {
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Clone, Debug, Default)]
pub struct ImageMeta {
    pub width: u32,
    pub height: u32,
    pub creation_date: Option<String>, // EXIF DateTimeOriginal / DateTime
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub iso: Option<u32>,
    pub f_stop: Option<f64>,
    pub exposure: Option<f64>,
    pub focal_length: Option<f64>,
    pub gps: Option<(f64, f64)>,
    pub title: Option<String>,
    pub caption: Option<String>,
    pub keywords: Vec<String>,
    pub rating: Option<u32>,
    pub orientation: Option<u32>,
    pub faces: Vec<XmpFace>,
}

pub fn image_size(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 12 {
        return None;
    }
    if data.starts_with(&[0xFF, 0xD8]) {
        return jpeg_size(data);
    }
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((be_u32(data, 16)?, be_u32(data, 20)?));
    }
    if data.starts_with(b"GIF8") {
        return Some((le_u16(data, 6)? as u32, le_u16(data, 8)? as u32));
    }
    if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        return webp_size(data);
    }
    if data.starts_with(b"BM") {
        return Some((le_u32(data, 18)?, le_u32(data, 22)?));
    }
    if data.starts_with(b"II*\x00") || data.starts_with(b"MM\x00*") {
        return tiff_size(data);
    }
    if data.len() >= 4 && data[0] == 0 && data[1] == 0 && data[2] == 0 && data[3] == 0x0c {
        return jp2_size(data);
    }
    let head = String::from_utf8_lossy(&data[..data.len().min(4096)]);
    if head.contains("<svg") {
        if let Some(vb) = extract_attr(&head, "viewBox") {
            let nums: Vec<f64> = vb.split(|c: char| c == ' ' || c == ',' || c == '\t')
                .filter_map(|s| s.trim().parse().ok()).collect();
            if nums.len() >= 4 && nums[2] > 0.0 && nums[3] > 0.0 {
                return Some((nums[2] as u32, nums[3] as u32));
            }
        }
        let w = extract_attr(&head, "width").and_then(|s| s.trim().trim_end_matches("px").parse::<f64>().ok());
        let h = extract_attr(&head, "height").and_then(|s| s.trim().trim_end_matches("px").parse::<f64>().ok());
        if let (Some(w), Some(h)) = (w, h) {
            return Some((w as u32, h as u32));
        }
    }
    None
}

pub fn read_meta(data: &[u8], name: &str) -> ImageMeta {
    let mut m = ImageMeta {
        width: image_size(data).unwrap_or((0, 0)).0,
        height: image_size(data).unwrap_or((0, 0)).1,
        ..Default::default()
    };
    if name.to_ascii_lowercase().ends_with(".svg") {
        if let Ok(s) = std::str::from_utf8(&data[..data.len().min(16384)]) {
            m.title = extract_attr(s, "title").map(|s| s.to_string());
        }
        return m;
    }
    if data.starts_with(&[0xFF, 0xD8]) {
        parse_jpeg_app(data, &mut m);
    } else if data.starts_with(b"\x89PNG") {
        parse_png_text(data, &mut m);
    }
    m
}

fn extract_attr<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{}=", name);
    let pos = s.find(&needle)? + needle.len();
    let rest = &s[pos..];
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let end = rest[1..].find(quote)? + 1;
    Some(&rest[1..end])
}

fn be_u16(d: &[u8], p: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(p..p + 2)?.try_into().ok()?))
}
fn le_u16(d: &[u8], p: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(p..p + 2)?.try_into().ok()?))
}
fn be_u32(d: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(p..p + 4)?.try_into().ok()?))
}
fn le_u32(d: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(p..p + 4)?.try_into().ok()?))
}

pub(crate) fn jpeg_size(data: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    while i + 4 < data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        while data.get(i) == Some(&0xFF) {
            i += 1;
        }
        let marker = *data.get(i)?;
        i += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        let len = be_u16(data, i)? as usize;
        if len < 2 || i + len > data.len() {
            break;
        }
        if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            return Some((be_u16(data, i + 5)? as u32, be_u16(data, i + 3)? as u32));
        }
        i += len;
    }
    None
}

fn webp_size(data: &[u8]) -> Option<(u32, u32)> {
    let chunk = &data[12..];
    if chunk.len() < 10 {
        return None;
    }
    match &chunk[..4] {
        b"VP8X" => Some((1 + le_u32(chunk, 24)?, 1 + le_u32(chunk, 27)?)),
        b"VP8 " => {
            let p = chunk.len().min(29);
            if p >= 29 {
                Some(((le_u16(chunk, 26)? & 0x3FFF) as u32, (le_u16(chunk, 28)? & 0x3FFF) as u32))
            } else { None }
        }
        b"VP8L" => {
            let b = *chunk.get(21)?;
            let w = 1 + (((chunk[22] as u32 & 0x3F) << 8) | chunk[21] as u32);
            let h = 1 + (((b as u32 & 0x0F) << 10) | (chunk[23] as u32) << 2 | (chunk[22] as u32 >> 6));
            Some((w, h))
        }
        _ => None,
    }
}

fn tiff_size(data: &[u8]) -> Option<(u32, u32)> {
    let le = data.starts_with(b"II");
    let ifd = if le { le_u32(data, 4)? } else { be_u32(data, 4)? } as usize;
    let mut w = None;
    let mut h = None;
    let n = if le { le_u16(data, ifd)? } else { be_u16(data, ifd)? } as usize;
    for k in 0..n {
        let p = ifd + 2 + k * 12;
        let tag = if le { le_u16(data, p)? } else { be_u16(data, p)? };
        let val = if le { le_u32(data, p + 8)? } else { be_u32(data, p + 8)? };
        if tag == 0x0100 { w = Some(val); }
        if tag == 0x0101 { h = Some(val); }
    }
    Some((w?, h?))
}

fn jp2_size(data: &[u8]) -> Option<(u32, u32)> {
    let mut i = 4;
    while i + 8 < data.len() {
        let len = be_u32(data, i)? as usize;
        let typ = &data[i + 4..i + 8];
        if typ == b"ihdr" {
            return Some((be_u32(data, i + 12)?, be_u32(data, i + 16)?));
        }
        i += 8 + len;
    }
    None
}

fn parse_jpeg_app(data: &[u8], m: &mut ImageMeta) {
    let mut i = 2;
    while i + 4 < data.len() {
        if data[i] != 0xFF { i += 1; continue; }
        while data.get(i) == Some(&0xFF) { i += 1; }
        let marker = match data.get(i) { Some(&b) => b, None => break };
        i += 1;
        if marker == 0xDA || marker == 0xD9 { break; }
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) { continue; }
        let len = match be_u16(data, i) { Some(l) if l >= 2 => l as usize, _ => break };
        if i + len > data.len() { break; }
        if marker == 0xE1 {
            let payload = &data[i + 2..i + len];
            if payload.starts_with(b"Exif\0\0") {
                parse_tiff_exif(&payload[6..], m);
            } else if payload.starts_with(b"http://ns.adobe.com/xap/1.0/\0") {
                parse_xmp(&payload[29..], m);
            } else {
                let s = String::from_utf8_lossy(payload);
                if s.contains("<x:xmpmeta") || s.contains("<rdf:RDF") {
                    parse_xmp(payload, m);
                }
            }
        }
        i += len;
    }
}

fn parse_png_text(data: &[u8], m: &mut ImageMeta) {
    let mut i = 8;
    while i + 12 <= data.len() {
        let len = match be_u32(data, i) { Some(l) => l as usize, None => break };
        if i + 12 + len > data.len() { break; }
        let typ = &data[i + 4..i + 8];
        let payload = &data[i + 8..i + 8 + len];
        if typ == b"tEXt" || typ == b"iTXt" {
            if let Some(pos) = payload.iter().position(|&b| b == 0) {
                let key = String::from_utf8_lossy(&payload[..pos]).to_string();
                let mut val = String::from_utf8_lossy(&payload[pos + 1..]).to_string();
                if typ == b"iTXt" {
                    let parts: Vec<&str> = val.splitn(3, '\0').collect();
                    val = parts.last().copied().unwrap_or("").to_string();
                }
                match key.to_ascii_lowercase().as_str() {
                    "title" => m.title = Some(val),
                    "description" | "caption" => m.caption = Some(val),
                    "keywords" => m.keywords = val.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
                    "creation time" | "date:create" => m.creation_date = Some(val),
                    _ => {}
                }
            }
        }
        i += 12 + len;
    }
}

struct TiffReader<'a> {
    d: &'a [u8],
    le: bool,
}

impl<'a> TiffReader<'a> {
    fn u16(&self, p: usize) -> Option<u16> { if self.le { le_u16(self.d, p) } else { be_u16(self.d, p) } }
    fn u32(&self, p: usize) -> Option<u32> { if self.le { le_u32(self.d, p) } else { be_u32(self.d, p) } }
    /// Read an EXIF RATIONAL value. `p` is the offset of the IFD entry's value field,
    /// which holds a 4-byte offset to the 8-byte numerator/denominator pair.
    fn rational(&self, p: usize) -> Option<f64> {
        let off = self.u32(p)? as usize;
        let n = self.u32(off)? as f64;
        let d = self.u32(off + 4)? as f64;
        if d == 0.0 { None } else { Some(n / d) }
    }
    fn srationals(&self, tag_type: u16, count: u32, p: usize) -> Option<Vec<f64>> {
        if count == 0 { return None; }
        let base = if tag_type == 5 { self.u32(p)? as usize } else { p };
        let mut out = Vec::new();
        for k in 0..count as usize {
            let off = base + k * 8;
            let n = self.u32(off)? as f64;
            let d = self.u32(off + 4)? as f64;
            out.push(if d == 0.0 { 0.0 } else { n / d });
        }
        Some(out)
    }
    fn string(&self, tag_type: u16, count: u32, p: usize) -> Option<String> {
        if tag_type != 2 || count == 0 { return None; }
        let off = if count > 4 { self.u32(p)? as usize } else { p };
        let bytes = self.d.get(off..off + count as usize)?;
        Some(String::from_utf8_lossy(bytes).trim_end_matches('\0').trim().to_string())
    }
}

fn visit_ifd(
    t: &TiffReader,
    ifd: usize,
    m: &mut ImageMeta,
    exif_ifd: &mut Option<usize>,
    gps_ifd: &mut Option<usize>,
    date_time: &mut Option<String>,
) {
    let n = match t.u16(ifd) { Some(n) if n < 512 => n as usize, _ => return };
    for k in 0..n {
        let p = ifd + 2 + k * 12;
        if p + 12 > t.d.len() { break; }
        let tag = t.u16(p).unwrap_or(0);
        let typ = t.u16(p + 2).unwrap_or(0);
        let cnt = t.u32(p + 4).unwrap_or(0);
        match tag {
            0x010F => m.make = t.string(typ, cnt, p + 8),
            0x0110 => m.model = t.string(typ, cnt, p + 8),
            0x0112 => m.orientation = t.u16(p + 8).map(|v| v as u32),
            0x0132 => *date_time = t.string(typ, cnt, p + 8),
            0x8769 => *exif_ifd = t.u32(p + 8).map(|v| v as usize),
            0x8825 => *gps_ifd = t.u32(p + 8).map(|v| v as usize),
            0x9003 | 0x9004 => m.creation_date = t.string(typ, cnt, p + 8),
            0x8827 => m.iso = t.u16(p + 8).map(|v| v as u32),
            0x829A => m.exposure = t.rational(p + 8),
            0x829D => m.f_stop = t.rational(p + 8),
            0x920A => m.focal_length = t.rational(p + 8),
            0xA434 => m.lens = t.string(typ, cnt, p + 8),
            _ => {}
        }
    }
}

fn parse_tiff_exif(d: &[u8], m: &mut ImageMeta) {
    if d.len() < 8 { return; }
    let le = d.starts_with(b"II");
    if !le && !d.starts_with(b"MM") { return; }
    let t = TiffReader { d, le };
    let ifd0 = match t.u32(4) { Some(v) => v as usize, None => return };
    let mut exif_ifd = None;
    let mut gps_ifd = None;
    let mut date_time = None;

    visit_ifd(&t, ifd0, m, &mut exif_ifd, &mut gps_ifd, &mut date_time);
    if let Some(ifd) = exif_ifd {
        let mut dummy_e = None;
        let mut dummy_g = None;
        let mut dummy_d = None;
        visit_ifd(&t, ifd, m, &mut dummy_e, &mut dummy_g, &mut dummy_d);
    }
    if m.creation_date.is_none() {
        m.creation_date = date_time;
    }
    if let Some(gps) = gps_ifd {
        let n = t.u16(gps).unwrap_or(0).min(64) as usize;
        let mut lat_ref = 1.0f64;
        let mut lon_ref = 1.0f64;
        let mut lat = None;
        let mut lon = None;
        for k in 0..n {
            let p = gps + 2 + k * 12;
            if p + 12 > d.len() { break; }
            let tag = t.u16(p).unwrap_or(0);
            let typ = t.u16(p + 2).unwrap_or(0);
            let cnt = t.u32(p + 4).unwrap_or(0);
            match tag {
                0x0001 => if t.string(typ, cnt, p + 8).map(|s| s.starts_with('S')).unwrap_or(false) { lat_ref = -1.0; },
                0x0002 => lat = t.srationals(typ, cnt, p + 8).map(|v| dms(&v)),
                0x0003 => if t.string(typ, cnt, p + 8).map(|s| s.starts_with('W')).unwrap_or(false) { lon_ref = -1.0; },
                0x0004 => lon = t.srationals(typ, cnt, p + 8).map(|v| dms(&v)),
                _ => {}
            }
        }
        if let (Some(a), Some(o)) = (lat, lon) {
            m.gps = Some((a * lat_ref, o * lon_ref));
        }
    }
}

fn dms(v: &[f64]) -> f64 {
    if v.len() < 3 { return 0.0; }
    v[0] + v[1] / 60.0 + v[2] / 3600.0
}

pub fn parse_xmp_pub(data: &[u8], m: &mut ImageMeta) {
    parse_xmp(data, m);
}

fn parse_xmp(data: &[u8], m: &mut ImageMeta) {
    let s = String::from_utf8_lossy(data);
    if s.len() > 256 * 1024 { return; }
    if let Some(v) = xmp_tag(&s, "dc:title") { m.title = Some(v); }
    if let Some(v) = xmp_tag(&s, "dc:description") { m.caption = Some(v); }
    if let Some(v) = xmp_tag(&s, "xmp:Rating") {
        m.rating = v.parse::<u32>().ok().map(|r| r.min(5));
    }
    if let Some(v) = xmp_tag(&s, "photoshop:Headline") {
        if m.title.is_none() { m.title = Some(v); }
    }
    if let Some(kw) = xmp_keywords(&s) {
        m.keywords = kw;
    }
    m.faces = xmp_faces(&s);
}

/// Parse MWG face regions (`mwg-rs:Regions/RegionList`) from an XMP packet.
/// Handles both the Lightroom structure (attributes on `rdf:Description`)
/// and the flat exiftool structure (attributes on `rdf:li` / child elements).
fn xmp_faces(s: &str) -> Vec<XmpFace> {
    let body = match xmp_body(s, "mwg-rs:Regions") {
        Some(b) => b,
        None => return Vec::new(),
    };
    let list = xmp_body(body, "mwg-rs:RegionList").unwrap_or(body);
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(rel) = list[pos..].find("<rdf:li") {
        let start = pos + rel;
        let tail = &list[start..];
        // End of this region entry: the next <rdf:li or the list close tag
        let end_rel = tail[1..].find("<rdf:li")
            .or_else(|| tail.find("</mwg-rs:RegionList>"))
            .map(|p| p + 1)
            .unwrap_or(tail.len());
        let block = &tail[..end_rel];
        pos = start + end_rel;

        let name = attr_val(block, "mwg-rs:Name").map(|s| s.to_string())
            .or_else(|| tag_text(block, "mwg-rs:Name"));
        let ty = attr_val(block, "mwg-rs:Type").map(|s| s.to_string())
            .or_else(|| tag_text(block, "mwg-rs:Type"));
        // Area can be attributes on mwg-rs:Area (stArea:w/h/x/y or w/h/x/y)
        let area = match block.find("mwg-rs:Area") {
            Some(p) => &block[p..],
            None => block,
        };
        let get = |names: &[&str]| -> Option<f64> {
            names.iter().find_map(|n| attr_val(area, n).and_then(|v| v.parse::<f64>().ok()))
        };
        if let (Some(name), w, h, x, y) = (
            name,
            get(&["stArea:w", "w"]),
            get(&["stArea:h", "h"]),
            get(&["stArea:x", "x"]),
            get(&["stArea:y", "y"]),
        ) {
            if w.is_some() && h.is_some() && x.is_some() && y.is_some()
                && ty.as_deref().map(|t| t.eq_ignore_ascii_case("Face")).unwrap_or(true)
            {
                out.push(XmpFace {
                    name: decode_xml_entities(name.trim()),
                    x: x.unwrap_or(0.0),
                    y: y.unwrap_or(0.0),
                    w: w.unwrap_or(0.0),
                    h: h.unwrap_or(0.0),
                });
            }
        }
    }
    out
}

/// Value of `prefix:attr="value"` anywhere in the block (any quote style).
fn attr_val<'a>(s: &'a str, full_name: &str) -> Option<&'a str> {
    let needle = format!("{}=", full_name);
    let mut search = 0;
    while let Some(rel) = s[search..].find(&needle) {
        let at = search + rel;
        // Ensure the attribute name is not a suffix of a longer name
        let before = s[..at].chars().next_back();
        if before.map(|c| c.is_alphanumeric() || c == ':' || c == '-').unwrap_or(false) {
            search = at + needle.len();
            continue;
        }
        let rest = &s[at + needle.len()..];
        let rest = rest.trim_start();
        let q = rest.chars().next()?;
        if q != '"' && q != '\'' { search = at + needle.len(); continue; }
        let val = &rest[1..];
        let end = val.find(q)?;
        return Some(&val[..end]);
    }
    None
}

/// Text content of a `<prefix:name>value</prefix:name>` element.
fn tag_text<'a>(s: &'a str, full_name: &str) -> Option<String> {
    let body = xmp_body(s, full_name)?;
    let val = strip_xml_tags(body);
    if val.is_empty() { None } else { Some(val) }
}

fn xmp_body<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{}", name);
    let start = s.find(&open)?;
    let after_open = &s[start + open.len()..];
    // Ensure the tag name ends here (avoid matching <dc:titleX> as <dc:title>)
    let first = after_open.chars().next()?;
    if first != '>' && first != ' ' && first != '\t' && first != '\n' && first != '\r' && first != '/' {
        return None;
    }
    let attrs_end = after_open.find('>')?;
    let body_start = start + open.len() + attrs_end + 1;
    let close = format!("</{}>", name);
    let body_end = s[body_start..].find(&close)?;
    Some(&s[body_start..body_start + body_end])
}

fn xmp_text_value(body: &str) -> String {
    let body = body.trim();
    if body.contains("<rdf:li") {
        // <rdf:Alt><rdf:li xml:lang="x-default">...</rdf:li></rdf:Alt>
        let mut pos = 0;
        while let Some(rel) = body[pos..].find("<rdf:li") {
            let start = pos + rel;
            let tail = &body[start..];
            let gt = match tail.find('>') { Some(g) => g, None => break };
            let after = &tail[gt + 1..];
            if let Some(end) = after.find("</rdf:li>") {
                let val = after[..end].trim();
                if !val.is_empty() {
                    return decode_xml_entities(&strip_xml_tags(val));
                }
                pos = start + gt + 1 + end + 9;
            } else {
                break;
            }
        }
    }
    decode_xml_entities(&strip_xml_tags(body))
}

fn strip_xml_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.trim().to_string()
}

fn xmp_keywords(s: &str) -> Option<Vec<String>> {
    let body = xmp_body(s, "dc:subject")?;
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(rel) = body[pos..].find("<rdf:li") {
        let start = pos + rel;
        let tail = &body[start..];
        let gt = match tail.find('>') { Some(g) => g, None => break };
        let tag = &tail[..gt];
        let after = &tail[gt + 1..];
        if let Some(end) = after.find("</rdf:li>") {
            let val = after[..end].trim();
            if !val.is_empty() {
                let kw = decode_xml_entities(&strip_xml_tags(val));
                if !kw.is_empty() { out.push(kw); }
            }
            pos = start + gt + 1 + end + 9;
        } else {
            // Self-closing <rdf:li rdf:resource="..."/> or attributes with value
            if let Some(v) = tag.find("rdf:resource=") {
                let q = tag.as_bytes().get(v + 13).copied().unwrap_or(b'"');
                let rest = &tag[v + 14..];
                if let Some(end) = rest.find(q as char) {
                    let val = rest[..end].trim();
                    if !val.is_empty() { out.push(decode_xml_entities(val)); }
                }
            }
            pos = start + gt + 1;
        }
    }
    if out.is_empty() {
        for part in strip_xml_tags(body).split(|c: char| c == ',' || c == ';') {
            let kw = part.trim();
            if !kw.is_empty() { out.push(kw.to_string()); }
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

fn xmp_tag(s: &str, name: &str) -> Option<String> {
    let body = xmp_body(s, name)?;
    let val = xmp_text_value(body);
    if val.is_empty() { None } else { Some(val) }
}

fn decode_xml_entities(s: &str) -> String {
    s.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">")
        .replace("&quot;", "\"").replace("&apos;", "'")
}

/// Parse EXIF date "YYYY:MM:DD HH:MM:SS" into milliseconds since epoch (UTC).
pub fn exif_date_to_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 { return None; }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: i64 = s.get(5..7)?.parse().ok()?;
    let day: i64 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let min: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    let days = days_from_civil(year, month, day)?;
    Some((days * 86400 + hour * 3600 + min * 60 + sec) * 1000)
}

pub fn days_from_civil(y: i64, m: i64, d: i64) -> Option<i64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) { return None; }
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146097 + doe as i64 - 719468)
}

// ---------------------------------------------------------------------------
// Thumbnail generation: decode (JPEG / PNG / WebP / RAW+HEIC preview)
// -> resize -> encode JPEG
// ---------------------------------------------------------------------------

/// Resize an already-decoded JPEG preview (e.g. from ffmpeg) to a thumbnail.
pub fn thumbnail_from_jpeg(jpg: &[u8], max_size: u32, quality: u8) -> Option<Vec<u8>> {
    let (w, h) = jpeg_size(jpg)?;
    if w == 0 || h == 0 { return None; }
    if w <= max_size && h <= max_size {
        return Some(jpg.to_vec());
    }
    let rgb = decode_jpeg_rgb(jpg)?;
    let (nw, nh) = fit(w, h, max_size);
    let resized = resize_rgb(&rgb, w as usize, h as usize, nw as usize, nh as usize);
    encode_jpeg(&resized, nw as usize, nh as usize, quality)
}

pub fn make_thumbnail(data: &[u8], max_size: u32, quality: u8) -> Option<Vec<u8>> {
    // Don't upscale JPEGs that are already small enough.
    if data.starts_with(&[0xFF, 0xD8]) {
        let (w, h) = jpeg_size(data)?;
        if w <= max_size && h <= max_size {
            return Some(data.to_vec());
        }
        let rgb = decode_jpeg_rgb(data)?;
        let (nw, nh) = fit(w, h, max_size);
        let resized = resize_rgb(&rgb, w as usize, h as usize, nw as usize, nh as usize);
        return encode_jpeg(&resized, nw as usize, nh as usize, quality);
    }
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        let (w, h) = image_size(data)?;
        let rgb = decode_png_rgb(data)?;
        let (nw, nh) = fit(w, h, max_size);
        let resized = resize_rgb(&rgb, w as usize, h as usize, nw as usize, nh as usize);
        return encode_jpeg(&resized, nw as usize, nh as usize, quality);
    }
    if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        let img = crate::webp::decode_webp(data)?;
        let (w, h) = (img.w, img.h);
        if w == 0 || h == 0 { return None; }
        let (nw, nh) = fit(w, h, max_size);
        let resized = resize_rgb(&img.rgb, w as usize, h as usize, nw as usize, nh as usize);
        return encode_jpeg(&resized, nw as usize, nh as usize, quality);
    }
    // RAW (DNG/ARW/...) and HEIC/AVIF with an embedded JPEG preview.
    if let Some(jpg) = crate::preview::extract_embedded_jpeg(data) {
        return thumbnail_from_jpeg(jpg, max_size, quality);
    }
    None
}

/// Square face thumbnail: decode the source image, crop a square region
/// around the face box (in original-image pixel coordinates), scale to
/// `size` and encode as JPEG. Used for the person thumbnail endpoint.
pub fn face_thumbnail(data: &[u8], box_px: [u32; 4], size: u32, quality: u8) -> Option<Vec<u8>> {
    let rgb = if data.starts_with(&[0xFF, 0xD8]) {
        decode_jpeg_rgb(data)?
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        decode_png_rgb(data)?
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        let img = crate::webp::decode_webp(data)?;
        img.rgb
    } else if let Some(jpg) = crate::preview::extract_embedded_jpeg(data) {
        decode_jpeg_rgb(&jpg)?
    } else {
        return None;
    };
    let (iw, ih) = image_size(data)?;
    if iw == 0 || ih == 0 || rgb.len() != iw as usize * ih as usize * 3 {
        return None;
    }
    let (left, top, bw, bh) = (box_px[0] as i64, box_px[1] as i64, box_px[2] as i64, box_px[3] as i64);
    if bw <= 0 || bh <= 0 { return None; }
    // Square crop centred on the face box.
    let side = bw.max(bh);
    let cx = left + bw / 2;
    let cy = top + bh / 2;
    let x0 = (cx - side / 2).max(0) as usize;
    let y0 = (cy - side / 2).max(0) as usize;
    let side = side.min(iw.min(ih) as i64).max(1) as usize;
    let (sw, sh) = if size > 0 { (size, size) } else { (side as u32, side as u32) };
    let mut crop = vec![0u8; side * side * 3];
    for y in 0..side {
        let sy = (y0 + y).min(ih as usize - 1);
        for x in 0..side {
            let sx = (x0 + x).min(iw as usize - 1);
            let dst = (y * side + x) * 3;
            let src = (sy * iw as usize + sx) * 3;
            crop[dst..dst + 3].copy_from_slice(&rgb[src..src + 3]);
        }
    }
    let resized = if sw == side as u32 {
        crop
    } else {
        resize_rgb(&crop, side, side, sw as usize, sh as usize)
    };
    encode_jpeg(&resized, sw as usize, sh as usize, quality)
}

fn fit(w: u32, h: u32, max: u32) -> (u32, u32) {    if w <= max && h <= max {
        return (w.max(1), h.max(1));
    }
    let scale = max as f64 / w.max(h) as f64;
    ((w as f64 * scale).round().max(1.0) as u32, (h as f64 * scale).round().max(1.0) as u32)
}

fn resize_rgb(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 { return Vec::new(); }
    let mut out = vec![0u8; dw * dh * 3];
    let sx = sw as f64 / dw as f64;
    let sy = sh as f64 / dh as f64;
    for y in 0..dh {
        let fy = ((y as f64 + 0.5) * sy - 0.5).max(0.0).min((sh - 1) as f64);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = fy - y0 as f64;
        for x in 0..dw {
            let fx = ((x as f64 + 0.5) * sx - 0.5).max(0.0).min((sw - 1) as f64);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let wx = fx - x0 as f64;
            for c in 0..3 {
                let p00 = src[(y0 * sw + x0) * 3 + c] as f64;
                let p10 = src[(y0 * sw + x1) * 3 + c] as f64;
                let p01 = src[(y1 * sw + x0) * 3 + c] as f64;
                let p11 = src[(y1 * sw + x1) * 3 + c] as f64;
                let top = p00 * (1.0 - wx) + p10 * wx;
                let bot = p01 * (1.0 - wx) + p11 * wx;
                out[(y * dw + x) * 3 + c] = (top * (1.0 - wy) + bot * wy).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

// ---- JPEG baseline decoder ----

#[derive(Clone)]
struct HuffTable {
    maxcode: [i32; 17],
    valptr: [i32; 17],
    symbols: Vec<u8>,
    mincode: [i32; 17],
}

impl HuffTable {
    fn from_counts(counts: &[u8; 16], symbols: &[u8]) -> Self {
        let mut code = 0i32;
        let mut mincode = [0i32; 17];
        let mut maxcode = [-1i32; 17];
        let mut valptr = [0i32; 17];
        let mut idx = 0usize;
        for len in 1..=16 {
            let cnt = counts[len - 1] as usize;
            if cnt > 0 {
                mincode[len] = code;
                valptr[len] = idx as i32;
                idx += cnt;
                code += cnt as i32;
                maxcode[len] = code - 1;
            }
            code <<= 1;
        }
        HuffTable { maxcode, valptr, symbols: symbols.to_vec(), mincode }
    }
    fn decode(&self, br: &mut JpegBitReader) -> Option<u8> {
        let mut code = 0i32;
        for len in 1..=16 {
            code = (code << 1) | br.bit()? as i32;
            if code <= self.maxcode[len] {
                let idx = self.valptr[len] + (code - self.mincode[len]);
                return self.symbols.get(idx as usize).copied();
            }
        }
        None
    }
}

struct JpegBitReader<'a> {
    d: &'a [u8],
    pos: usize,
    bitbuf: u32,
    bitcnt: u32,
}

impl<'a> JpegBitReader<'a> {
    fn new(d: &'a [u8], pos: usize) -> Self {
        JpegBitReader { d, pos, bitbuf: 0, bitcnt: 0 }
    }
    fn bit(&mut self) -> Option<u32> {
        while self.bitcnt == 0 {
            let b = *self.d.get(self.pos)?;
            self.pos += 1;
            if b == 0xFF {
                let next = *self.d.get(self.pos)?;
                self.pos += 1;
                if next == 0x00 {
                    // stuffed zero
                } else if (0xD0..=0xD7).contains(&next) {
                    self.bitbuf = 0;
                    self.bitcnt = 0;
                    return Some(0);
                } else {
                    return None;
                }
            }
            self.bitbuf = b as u32;
            self.bitcnt = 8;
        }
        self.bitcnt -= 1;
        Some((self.bitbuf >> self.bitcnt) & 1)
    }
    fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | self.bit()?;
        }
        Some(v)
    }
    fn reset(&mut self) {
        self.bitbuf = 0;
        self.bitcnt = 0;
    }
    fn align(&mut self) {
        self.bitcnt = 0;
    }
}

const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10,
    17, 24, 32, 25, 18, 11, 4, 5,
    12, 19, 26, 33, 40, 48, 41, 34,
    27, 20, 13, 6, 7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36,
    29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46,
    53, 60, 61, 54, 47, 55, 62, 63,
];

fn idct8x8(coef: &[f64; 64]) -> [f64; 64] {
    // Separable IDCT using precomputed cosine matrix
    let mut c = [[0.0f64; 8]; 8];
    for u in 0..8 {
        for x in 0..8 {
            c[u][x] = if u == 0 {
                0.3535533905932738
            } else {
                ((2 * x + 1) as f64 * u as f64 * std::f64::consts::PI / 16.0).cos() * 0.5
            };
        }
    }
    let mut tmp = [[0.0f64; 8]; 8];
    for y in 0..8 {
        for x in 0..8 {
            let mut s = 0.0;
            for v in 0..8 {
                s += c[v][y] * coef[v * 8 + x];
            }
            tmp[y][x] = s;
        }
    }
    let mut out = [0.0f64; 64];
    for y in 0..8 {
        for x in 0..8 {
            let mut s = 0.0;
            for u in 0..8 {
                s += c[u][x] * tmp[y][u];
            }
            out[y * 8 + x] = s + 128.0;
        }
    }
    out
}

fn fdct8x8(pix: &[f64; 64]) -> [f64; 64] {
    let mut c = [[0.0f64; 8]; 8];
    for u in 0..8 {
        for x in 0..8 {
            c[u][x] = if u == 0 {
                0.3535533905932738
            } else {
                ((2 * x + 1) as f64 * u as f64 * std::f64::consts::PI / 16.0).cos() * 0.5
            };
        }
    }
    let mut tmp = [[0.0f64; 8]; 8];
    for v in 0..8 {
        for x in 0..8 {
            let mut s = 0.0;
            for y in 0..8 {
                s += c[v][y] * pix[y * 8 + x];
            }
            tmp[v][x] = s;
        }
    }
    let mut out = [0.0f64; 64];
    for v in 0..8 {
        for u in 0..8 {
            let mut s = 0.0;
            for x in 0..8 {
                s += c[u][x] * tmp[v][x];
            }
            out[v * 8 + u] = s;
        }
    }
    out
}

fn extend_sign(v: u32, n: u32) -> i32 {
    if n == 0 { return 0; }
    let threshold = 1i32 << (n - 1);
    let val = v as i32;
    if val < threshold { val - (1i32 << n) + 1 } else { val }
}

fn decode_jpeg_rgb(data: &[u8]) -> Option<Vec<u8>> {
    let mut i = 2usize;
    let mut qt: [[u16; 64]; 4] = [[0; 64]; 4];
    let mut dc_tab: [Option<HuffTable>; 4] = [None, None, None, None];
    let mut ac_tab: [Option<HuffTable>; 4] = [None, None, None, None];
    let mut comps: Vec<(u8, u8, u8, u8)> = Vec::new(); // id, h, v, qt
    let mut width = 0usize;
    let mut height = 0usize;
    let mut restart = 0usize;
    let mut scan: Option<(Vec<usize>, Vec<(usize, usize, usize)>)> = None;
    let mut progressive = false;
    let mut sos_pos = 0;

    while i + 4 <= data.len() {
        if data[i] != 0xFF { i += 1; continue; }
        while data.get(i) == Some(&0xFF) { i += 1; }
        let marker = *data.get(i)?;
        i += 1;
        if marker == 0xD9 { break; }
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) { continue; }
        let len = be_u16(data, i)? as usize;
        if len < 2 || i + len > data.len() { break; }
        let p = i + 2;
        match marker {
            0xDB => { // DQT
                let mut q = p;
                while q < i + len {
                    let pq = data[q] >> 4;
                    let tq = (data[q] & 0x0F) as usize;
                    q += 1;
                    if tq >= 4 { break; }
                    for k in 0..64 {
                        if pq == 0 {
                            qt[tq][ZIGZAG[k]] = *data.get(q + k)? as u16;
                        } else {
                            qt[tq][ZIGZAG[k]] = be_u16(data, q + k * 2)?;
                        }
                    }
                    q += if pq == 0 { 64 } else { 128 };
                }
            }
            0xC4 => { // DHT
                let mut q = p;
                while q + 17 <= i + len {
                    let tc_th = data[q];
                    let tc = (tc_th >> 4) as usize;
                    let th = (tc_th & 0x0F) as usize;
                    if tc > 1 || th >= 4 { break; }
                    let counts: [u8; 16] = data[q + 1..q + 17].try_into().ok()?;
                    let total: usize = counts.iter().map(|&x| x as usize).sum();
                    q += 17;
                    let syms: Vec<u8> = data.get(q..q + total)?.to_vec();
                    q += total;
                    let tab = HuffTable::from_counts(&counts, &syms);
                    if tc == 0 { dc_tab[th] = Some(tab); } else { ac_tab[th] = Some(tab); }
                }
            }
            0xC0 | 0xC1 | 0xC2 => {
                progressive = marker == 0xC2;
                height = be_u16(data, p + 1)? as usize;
                width = be_u16(data, p + 3)? as usize;
                let nc = data[p + 5] as usize;
                comps.clear();
                for c in 0..nc {
                    let o = p + 6 + c * 3;
                    comps.push((data[o], data[o + 1] >> 4, data[o + 1] & 0x0F, data[o + 2]));
                }
            }
            0xDD => restart = be_u16(data, p)? as usize,
            0xDA => {
                let ns = data[p] as usize;
                let mut sc = Vec::new();
                for c in 0..ns {
                    let o = p + 1 + c * 2;
                    let id = data[o];
                    let td_ta = data[o + 1];
                    if let Some(idx) = comps.iter().position(|x| x.0 == id) {
                        sc.push((idx, (td_ta >> 4) as usize, (td_ta & 0x0F) as usize));
                    }
                }
                scan = Some((sc.iter().map(|x| x.0).collect(), sc));
                sos_pos = i + len;
                break;
            }
            _ => {}
        }
        i += len;
    }
    if progressive || width == 0 || height == 0 || comps.is_empty() {
        return None;
    }
    let (_scan, scan_tables) = scan?;
    let max_h = comps.iter().map(|c| c.1 as usize).max().unwrap_or(1);
    let max_v = comps.iter().map(|c| c.2 as usize).max().unwrap_or(1);
    let mcu_w = max_h * 8;
    let mcu_h = max_v * 8;
    let mcus_x = (width + mcu_w - 1) / mcu_w;
    let mcus_y = (height + mcu_h - 1) / mcu_h;
    let ncomp = comps.len();
    let mut components = vec![vec![0u8; width * height]; ncomp];
    let mut pred_dc = vec![0i32; ncomp];
    let mut br = JpegBitReader::new(data, sos_pos);
    let mut mcu_count = 0usize;

    for my in 0..mcus_y {
        for mx in 0..mcus_x {
            if restart > 0 && mcu_count > 0 && mcu_count % restart == 0 {
                br.align();
                // skip to next RST marker
                while br.pos + 1 < data.len() {
                    if data[br.pos] == 0xFF && (0xD0..=0xD7).contains(&data[br.pos + 1]) {
                        br.pos += 2;
                        break;
                    }
                    br.pos += 1;
                }
                br.reset();
                pred_dc.fill(0);
            }
            for &(ci, td, ta) in &scan_tables {
                let (_cid, hv, vv, qti) = comps[ci];
                let (h, v) = (hv as usize, vv as usize);
                let qt_idx = qti as usize;
                let dc = dc_tab[td].as_ref()?;
                let ac = ac_tab[ta].as_ref()?;
                for by in 0..v {
                    for bx in 0..h {
                        let t = dc.decode(&mut br)? as u32;
                        let diff = extend_sign(br.bits(t)?, t);
                        pred_dc[ci] += diff;
                        let mut coef = [0.0f64; 64];
                        coef[0] = pred_dc[ci] as f64 * qt[qt_idx][0] as f64;
                        let mut k = 1usize;
                        while k < 64 {
                            let rs = ac.decode(&mut br)?;
                            let r = (rs >> 4) as usize;
                            let s = (rs & 0x0F) as u32;
                            if s == 0 {
                                if r == 15 { k += 16; continue; }
                                break;
                            }
                            k += r;
                            if k >= 64 { break; }
                            let val = extend_sign(br.bits(s)?, s);
                            coef[ZIGZAG[k]] = val as f64 * qt[qt_idx][ZIGZAG[k]] as f64;
                            k += 1;
                        }
                        let block = idct8x8(&coef);
                        let ox = mx * mcu_w + bx * 8;
                        let oy = my * mcu_h + by * 8;
                        let scale_x = max_h / h;
                        let scale_y = max_v / v;
                        for y in 0..8 {
                            let dy = oy + y * scale_y;
                            if dy >= height { continue; }
                            for x in 0..8 {
                                let dx = ox + x * scale_x;
                                if dx >= width { continue; }
                                let val = block[y * 8 + x].round().clamp(0.0, 255.0) as u8;
                                components[ci][dy * width + dx] = val;
                                if scale_x > 1 && dx + 1 < width {
                                    components[ci][dy * width + dx + 1] = val;
                                }
                                if scale_y > 1 && dy + 1 < height {
                                    components[ci][(dy + 1) * width + dx] = val;
                                    if scale_x > 1 && dx + 1 < width {
                                        components[ci][(dy + 1) * width + dx + 1] = val;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            mcu_count += 1;
        }
    }

    let mut out = vec![0u8; width * height * 3];
    if ncomp == 1 {
        let y = &components[0];
        for i in 0..width * height {
            let v = y[i];
            out[i * 3] = v;
            out[i * 3 + 1] = v;
            out[i * 3 + 2] = v;
        }
    } else if ncomp >= 3 {
        let (y, cb, cr) = (&components[0], &components[1], &components[2]);
        for i in 0..width * height {
            let yy = y[i] as f64 - 128.0;
            let bb = cb[i] as f64 - 128.0;
            let rr = cr[i] as f64 - 128.0;
            out[i * 3] = (yy + 1.402 * rr + 128.0).round().clamp(0.0, 255.0) as u8;
            out[i * 3 + 1] = (yy - 0.344136 * bb - 0.714136 * rr + 128.0).round().clamp(0.0, 255.0) as u8;
            out[i * 3 + 2] = (yy + 1.772 * bb + 128.0).round().clamp(0.0, 255.0) as u8;
        }
    } else {
        return None;
    }
    Some(out)
}


// ---- JPEG baseline encoder (4:4:4, standard Annex K Huffman tables) ----

const STD_LUM_Q: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61,
    12, 12, 14, 19, 26, 58, 60, 55,
    14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62,
    18, 22, 37, 56, 68, 109, 103, 77,
    24, 35, 55, 64, 81, 104, 113, 92,
    49, 64, 78, 87, 103, 121, 120, 101,
    72, 92, 95, 98, 112, 100, 103, 99,
];
const STD_CHR_Q: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99,
    18, 21, 26, 66, 99, 99, 99, 99,
    24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
];
const DC_LUM_COUNT: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const DC_LUM_SYM: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const DC_CHR_COUNT: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const DC_CHR_SYM: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const AC_LUM_COUNT: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d];
const AC_LUM_SYM: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
    0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5,
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];
const AC_CHR_COUNT: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77];
const AC_CHR_SYM: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0,
    0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
    0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5,
    0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
    0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
    0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

struct EncHuff {
    code: [u16; 256],
    len: [u8; 256],
}

impl EncHuff {
    fn new(counts: &[u8; 16], syms: &[u8]) -> Self {
        let mut h = EncHuff { code: [0; 256], len: [0; 256] };
        let mut code = 0u32;
        let mut k = 0;
        for len in 1..=16 {
            for _ in 0..counts[len - 1] {
                let s = syms[k] as usize;
                h.code[s] = code as u16;
                h.len[s] = len as u8;
                code += 1;
                k += 1;
            }
            code <<= 1;
        }
        h
    }
}

struct JpegBitWriter {
    out: Vec<u8>,
    buf: u32,
    cnt: u32,
}

impl JpegBitWriter {
    fn new() -> Self { JpegBitWriter { out: Vec::new(), buf: 0, cnt: 0 } }
    fn put(&mut self, bits: u32, n: u8) {
        self.buf = (self.buf << n) | bits;
        self.cnt += n as u32;
        while self.cnt >= 8 {
            self.cnt -= 8;
            let b = ((self.buf >> self.cnt) & 0xFF) as u8;
            self.out.push(b);
            if b == 0xFF {
                self.out.push(0x00);
            }
        }
    }
    fn huff(&mut self, h: &EncHuff, sym: u8) {
        self.put(h.code[sym as usize] as u32, h.len[sym as usize]);
    }
    fn value(&mut self, v: i32) {
        let a = v.abs();
        let n = (32 - a.leading_zeros()) as u8;
        let bits = if v < 0 {
            (1u32 << n) - 1 - a as u32
        } else {
            v as u32
        };
        self.put(bits, n);
    }
    fn finish(mut self) -> Vec<u8> {
        if self.cnt > 0 {
            let b = ((self.buf << (8 - self.cnt)) & 0xFF) as u8;
            self.out.push(b);
            if b == 0xFF { self.out.push(0x00); }
        }
        self.out
    }
}

fn quant_table(base: &[u8; 64], quality: u8) -> [u16; 64] {
    let q = quality.clamp(1, 100) as i32;
    let scale = if q < 50 { 5000 / q } else { 200 - 2 * q };
    let mut out = [0u16; 64];
    for i in 0..64 {
        let v = (base[i] as i32 * scale + 50) / 100;
        out[i] = v.clamp(1, 255) as u16;
    }
    out
}

pub(crate) fn encode_jpeg(rgb: &[u8], w: usize, h: usize, quality: u8) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0xFF, 0xD8]); // SOI
    // APP0 JFIF
    out.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x10]);
    out.extend_from_slice(b"JFIF\0\x01\x01\x00\x00\x01\x00\x01\x00\x00");
    let qy = quant_table(&STD_LUM_Q, quality);
    let qc = quant_table(&STD_CHR_Q, quality);
    // DQT x2
    for (id, q) in [(0u8, &qy), (1u8, &qc)] {
        out.extend_from_slice(&[0xFF, 0xDB]);
        out.extend_from_slice(&((67u16).to_be_bytes()));
        out.push(id);
        for k in 0..64 {
            out.push(q[ZIGZAG[k]] as u8);
        }
    }
    // SOF0
    out.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
    out.extend_from_slice(&(h as u16).to_be_bytes());
    out.extend_from_slice(&(w as u16).to_be_bytes());
    out.extend_from_slice(&[0x03, 0x01, 0x11, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01]);
    // DHT: DC0, AC0, DC1, AC1
    for (cls, id, counts, syms) in [
        (0u8, 0u8, &DC_LUM_COUNT, &DC_LUM_SYM[..]),
        (1, 0, &AC_LUM_COUNT, &AC_LUM_SYM[..]),
        (0, 1, &DC_CHR_COUNT, &DC_CHR_SYM[..]),
        (1, 1, &AC_CHR_COUNT, &AC_CHR_SYM[..]),
    ] {
        out.extend_from_slice(&[0xFF, 0xC4]);
        let len = 2 + 1 + 16 + syms.len();
        out.extend_from_slice(&(len as u16).to_be_bytes());
        out.push((cls << 4) | id);
        out.extend_from_slice(counts);
        out.extend_from_slice(syms);
    }
    // SOS
    out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x0C, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3F, 0x00]);

    let dc_l = EncHuff::new(&DC_LUM_COUNT, &DC_LUM_SYM);
    let ac_l = EncHuff::new(&AC_LUM_COUNT, &AC_LUM_SYM);
    let dc_c = EncHuff::new(&DC_CHR_COUNT, &DC_CHR_SYM);
    let ac_c = EncHuff::new(&AC_CHR_COUNT, &AC_CHR_SYM);
    let mut bw = JpegBitWriter::new();
    let mut pred = [0i32; 3];

    for by in (0..h).step_by(8) {
        for bx in (0..w).step_by(8) {
            let mut planes: [[f64; 64]; 3] = [[0.0; 64]; 3];
            for y in 0..8 {
                for x in 0..8 {
                    let idx = ((by + y).min(h - 1) * w + (bx + x).min(w - 1)) * 3;
                    let r = rgb[idx] as f64;
                    let g = rgb[idx + 1] as f64;
                    let b = rgb[idx + 2] as f64;
                    planes[0][y * 8 + x] = 0.299 * r + 0.587 * g + 0.114 * b - 128.0;
                    planes[1][y * 8 + x] = -0.168736 * r - 0.331264 * g + 0.5 * b;
                    planes[2][y * 8 + x] = 0.5 * r - 0.418688 * g - 0.081312 * b;
                }
            }
            for ci in 0..3 {
                let dct = fdct8x8(&planes[ci]);
                let q = if ci == 0 { &qy } else { &qc };
                let (dctab, actab) = if ci == 0 { (&dc_l, &ac_l) } else { (&dc_c, &ac_c) };
                let mut coef = [0i32; 64];
                for k in 0..64 {
                    let z = ZIGZAG[k];
                    coef[k] = (dct[z] / q[z] as f64).round() as i32;
                }
                let diff = coef[0] - pred[ci];
                pred[ci] = coef[0];
                let n = diff.abs().min(32767);
                let nb = if n == 0 { 0 } else { (32 - n.leading_zeros()) as u8 };
                bw.huff(dctab, nb);
                bw.value(diff);
                let mut zero_run = 0usize;
                for k in 1..64 {
                    if coef[k] == 0 {
                        zero_run += 1;
                        continue;
                    }
                    while zero_run >= 16 {
                        bw.huff(actab, 0xF0);
                        zero_run -= 16;
                    }
                    let v = coef[k];
                    let a = v.abs().min(32767);
                    let s = if a == 0 { 0 } else { (32 - a.leading_zeros()) as u8 };
                    bw.huff(actab, (zero_run as u8) << 4 | s);
                    bw.value(v);
                    zero_run = 0;
                }
                if zero_run > 0 {
                    bw.huff(actab, 0x00);
                }
            }
        }
    }
    out.extend_from_slice(&bw.finish());
    out.extend_from_slice(&[0xFF, 0xD9]); // EOI
    Some(out)
}

// ---- PNG decoder (zlib inflate + unfilter) ----

fn inflate_zlib(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 6 || (data[0] & 0x0F) != 8 { return None; }
    let mut bits = BitStream { data, pos: 2, buf: 0, cnt: 0 };
    let mut out = Vec::new();
    loop {
        let bfinal = bits.read(1)?;
        let btype = bits.read(2)?;
        match btype {
            0 => {
                bits.cnt = 0;
                let len = bits.read(16)? as usize;
                let nlen = bits.read(16)? as usize;
                if (len ^ 0xFFFF) != nlen { return None; }
                for _ in 0..len {
                    out.push(*data.get(bits.pos)?);
                    bits.pos += 1;
                }
            }
            1 | 2 => {
                let (ll, dist) = if btype == 1 { fixed_tables()? } else { read_dynamic_tables(&mut bits)? };
                loop {
                    let sym = decode_huff(&mut bits, &ll)?;
                    match sym {
                        0..=255 => out.push(sym as u8),
                        256 => break,
                        257..=285 => {
                            let li = (sym - 257) as usize;
                            let length = LEN_BASE[li] + bits.read(LEN_EXTRA[li])? as usize;
                            let dsym = decode_huff(&mut bits, &dist)?;
                            if dsym > 29 { return None; }
                            let distance = DIST_BASE[dsym as usize] + bits.read(DIST_EXTRA[dsym as usize])? as usize;
                            if distance == 0 || distance > out.len() { return None; }
                            for _ in 0..length {
                                let b = out[out.len() - distance];
                                out.push(b);
                            }
                        }
                        _ => return None,
                    }
                }
            }
            _ => return None,
        }
        if bfinal == 1 { break; }
    }
    Some(out)
}

const LEN_BASE: [usize; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_EXTRA: [u32; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [usize; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DIST_EXTRA: [u32; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
const CODE_LEN_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

struct BitStream<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u32,
    cnt: u32,
}
impl<'a> BitStream<'a> {
    fn bit(&mut self) -> Option<u32> {
        while self.cnt == 0 {
            let b = *self.data.get(self.pos)?;
            self.pos += 1;
            self.buf = b as u32;
            self.cnt = 8;
        }
        self.cnt -= 1;
        let b = self.buf & 1;
        self.buf >>= 1;
        Some(b)
    }
    // DEFLATE packs all fields LSB-first; Huffman codes are accumulated
    // MSB-first by decode_huff() from these LSB-first bit reads.
    fn read(&mut self, n: u32) -> Option<u32> {
        let mut v = 0u32;
        for i in 0..n {
            v |= self.bit()? << i;
        }
        Some(v)
    }
}

struct InflateHuff {
    mincode: [i32; 16],
    maxcode: [i32; 16],
    valptr: [i32; 16],
    syms: Vec<u16>,
}
impl InflateHuff {
    fn build(lengths: &[u8]) -> Option<Self> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            if l as usize >= 16 { return None; }
            if l > 0 { counts[l as usize] += 1; }
        }
        // Canonical Huffman codes (DEFLATE / zlib): compute start code and
        // symbol-table offset per bit length, then place symbols at
        // valptr[len] + offset_in_len. Indexing by raw code would overflow
        // syms for code-length alphabets (len=19, codes up to 2^7).
        let mut mincode = [0i32; 16];
        let mut maxcode = [-1i32; 16];
        let mut valptr = [0i32; 16];
        let mut code = 0i32;
        let mut idx = 0i32;
        for bits in 1..=15 {
            code <<= 1;
            let cnt = counts[bits] as i32;
            if cnt > 0 {
                if code + cnt > (1 << bits) { return None; }
                mincode[bits] = code;
                valptr[bits] = idx;
                idx += cnt;
                code += cnt;
                maxcode[bits] = code - 1;
            } else {
                maxcode[bits] = -1;
            }
        }
        let mut syms = vec![0u16; idx as usize];
        let mut off = [0i32; 16];
        for (sym, &l) in lengths.iter().enumerate() {
            if l > 0 {
                let pos = valptr[l as usize] + off[l as usize];
                if pos as usize >= syms.len() { return None; }
                syms[pos as usize] = sym as u16;
                off[l as usize] += 1;
            }
        }
        Some(InflateHuff { mincode, maxcode, valptr, syms })
    }
}

fn decode_huff(bits: &mut BitStream, h: &InflateHuff) -> Option<u16> {
    let mut code = 0i32;
    for len in 1..=15 {
        code = (code << 1) | bits.bit()? as i32;
        if code <= h.maxcode[len] {
            return h.syms.get((h.valptr[len] + code - h.mincode[len]) as usize).copied();
        }
    }
    None
}

fn fixed_tables() -> Option<(InflateHuff, InflateHuff)> {
    let mut ll = vec![0u8; 288];
    for i in 0..=143 { ll[i] = 8; }
    for i in 144..=255 { ll[i] = 9; }
    for i in 256..=279 { ll[i] = 7; }
    for i in 280..=287 { ll[i] = 8; }
    let dist = vec![5u8; 32];
    Some((InflateHuff::build(&ll)?, InflateHuff::build(&dist)?))
}

fn read_dynamic_tables(bits: &mut BitStream) -> Option<(InflateHuff, InflateHuff)> {
    let hlit = bits.read(5)? as usize + 257;
    let hdist = bits.read(5)? as usize + 1;
    let hclen = bits.read(4)? as usize + 4;
    let mut cl = [0u8; 19];
    for i in 0..hclen {
        cl[CODE_LEN_ORDER[i]] = bits.read(3)? as u8;
    }
    let clh = InflateHuff::build(&cl)?;
    let mut lengths = Vec::with_capacity(hlit + hdist);
    while lengths.len() < hlit + hdist {
        let sym = decode_huff(bits, &clh)?;
        match sym {
            0..=15 => lengths.push(sym as u8),
            16 => {
                let prev = *lengths.last()?;
                let rep = 3 + bits.read(2)? as usize;
                for _ in 0..rep { lengths.push(prev); }
            }
            17 => {
                let rep = 3 + bits.read(3)? as usize;
                for _ in 0..rep { lengths.push(0); }
            }
            18 => {
                let rep = 11 + bits.read(7)? as usize;
                for _ in 0..rep { lengths.push(0); }
            }
            _ => return None,
        }
    }
    if lengths.len() != hlit + hdist { return None; }
    let ll = InflateHuff::build(&lengths[..hlit])?;
    let dd = InflateHuff::build(&lengths[hlit..])?;
    Some((ll, dd))
}

fn decode_png_rgb(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 33 { return None; }
    let w = be_u32(data, 16)? as usize;
    let h = be_u32(data, 20)? as usize;
    let depth = data[24];
    let ctype = data[25];
    let interlace = data[28];
    if depth != 8 || interlace != 0 || w == 0 || h == 0 || w > 20000 || h > 20000 {
        return None;
    }
    let channels = match ctype {
        0 => 1, 2 => 3, 3 => 1, 4 => 2, 6 => 4,
        _ => return None,
    };
    let mut idat = Vec::new();
    let mut palette: Option<Vec<[u8; 3]>> = None;
    let mut i = 8;
    while i + 12 <= data.len() {
        let len = be_u32(data, i)? as usize;
        if i + 12 + len > data.len() { break; }
        let typ = &data[i + 4..i + 8];
        let payload = &data[i + 8..i + 8 + len];
        if typ == b"IDAT" { idat.extend_from_slice(payload); }
        if typ == b"PLTE" {
            let mut p = Vec::new();
            for c in payload.chunks_exact(3) {
                p.push([c[0], c[1], c[2]]);
            }
            palette = Some(p);
        }
        i += 12 + len;
    }
    let raw = inflate_zlib(&idat)?;
    let stride = w * channels;
    if raw.len() < (stride + 1) * h { return None; }
    let mut img = vec![0u8; stride * h];
    for y in 0..h {
        let filter = raw[y * (stride + 1)];
        let row = &raw[y * (stride + 1) + 1..y * (stride + 1) + 1 + stride];
        let prev_start = (y.saturating_sub(1)) * stride;
        for x in 0..stride {
            let a = if x >= channels { img[y * stride + x - channels] as i32 } else { 0 };
            let b = if y > 0 { img[prev_start + x] as i32 } else { 0 };
            let c = if y > 0 && x >= channels { img[prev_start + x - channels] as i32 } else { 0 };
            let v = row[x] as i32;
            let recon = match filter {
                0 => v,
                1 => v + a,
                2 => v + b,
                3 => v + (a + b) / 2,
                4 => {
                    let p = a + b - c;
                    let pa = (p - a).abs();
                    let pb = (p - b).abs();
                    let pc = (p - c).abs();
                    let pr = if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c };
                    v + pr
                }
                _ => return None,
            };
            img[y * stride + x] = (recon & 0xFF) as u8;
        }
    }
    let mut rgb = vec![0u8; w * h * 3];
    for p in 0..w * h {
        let s = p * channels;
        let d = p * 3;
        match ctype {
            0 => { let v = img[s]; rgb[d..d + 3].copy_from_slice(&[v, v, v]); }
            2 => { rgb[d..d + 3].copy_from_slice(&img[s..s + 3]); }
            3 => {
                let idx = img[s] as usize;
                let col = palette.as_ref().and_then(|pl| pl.get(idx)).copied().unwrap_or([0, 0, 0]);
                rgb[d..d + 3].copy_from_slice(&col);
            }
            4 => { let v = img[s]; rgb[d..d + 3].copy_from_slice(&[v, v, v]); }
            6 => {
                // Alpha blend over white (JPEG has no alpha)
                let a = img[s + 3] as f64 / 255.0;
                for c in 0..3 {
                    rgb[d + c] = (img[s + c] as f64 * a + 255.0 * (1.0 - a)).round() as u8;
                }
            }
            _ => return None,
        }
    }
    Some(rgb)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn png_size_and_jpeg_size() {
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D, b'I', b'H', b'D', b'R', 0, 0, 1, 0x2C, 0, 0, 0, 0xB4];
        assert_eq!(image_size(&png), Some((300, 180)));
        let jpg = [0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x78, 0x00, 0x50, 0x01, 0x01, 0x11, 0x00, 0xFF, 0xD9];
        assert_eq!(image_size(&jpg), Some((80, 120)));
    }
    #[test]
    fn exif_date() {
        assert_eq!(exif_date_to_ms("2024:06:15 12:30:45"), Some(1718454645000));
    }
    #[test]
    fn xmp_face_regions() {
        // Lightroom style: attributes on rdf:Description + child Area element
        let lr = r#"<mwg-rs:Regions><mwg-rs:RegionList>
<rdf:li><rdf:Description mwg-rs:Name="Alice &amp; Bob" mwg-rs:Type="Face"><mwg-rs:Area stArea:w="0.2" stArea:h="0.3" stArea:x="0.5" stArea:y="0.4"/></rdf:Description></rdf:li>
<rdf:li><rdf:Description mwg-rs:Name="Carol" mwg-rs:Type="Pet"><mwg-rs:Area stArea:w="0.1" stArea:h="0.1" stArea:x="0.2" stArea:y="0.2"/></rdf:Description></rdf:li>
</mwg-rs:RegionList></mwg-rs:Regions>"#;
        let faces = xmp_faces(lr);
        assert_eq!(faces.len(), 1, "only Face type regions are kept");
        assert_eq!(faces[0].name, "Alice & Bob");
        assert!((faces[0].x - 0.5).abs() < 1e-9 && (faces[0].h - 0.3).abs() < 1e-9);
        // exiftool style: attributes directly on rdf:li
        let et = r#"<mwg-rs:Regions><mwg-rs:RegionList>
<rdf:li mwg-rs:Name="Dave" mwg-rs:Type="Face"><mwg-rs:Area stArea:w="0.4" stArea:h="0.5" stArea:x="0.6" stArea:y="0.7"/></rdf:li>
<rdf:li mwg-rs:Name="Erin" mwg-rs:Type="Face"><mwg-rs:Area stArea:w="0.4" stArea:h="0.5" stArea:x="0.1" stArea:y="0.1"/></rdf:li>
</mwg-rs:RegionList></mwg-rs:Regions>"#;
        let faces = xmp_faces(et);
        assert_eq!(faces.len(), 2);
        assert_eq!(faces[1].name, "Erin");
    }
    #[test]
    fn dct_roundtrip() {
        let mut pix = [0.0f64; 64];
        for i in 0..64 { pix[i] = (i * 7 % 200) as f64 - 100.0; }
        let d = fdct8x8(&pix);
        let r = idct8x8(&d);
        let mut err = 0.0;
        for i in 0..64 { err += (pix[i] - (r[i] - 128.0)).abs(); }
        assert!(err < 0.001, "dct err {}", err);
    }
    #[test]
    fn jpeg_encode_decode_roundtrip() {
        let w = 16usize;
        let h = 8usize;
        let mut rgb = vec![0u8; w * h * 3];
        for i in 0..w * h {
            rgb[i * 3] = (i * 13 % 256) as u8;
            rgb[i * 3 + 1] = (i * 7 % 256) as u8;
            rgb[i * 3 + 2] = (i * 3 % 256) as u8;
        }
        let jpg = encode_jpeg(&rgb, w, h, 90).unwrap();
        assert_eq!(image_size(&jpg), Some((w as u32, h as u32)));
        let dec = decode_jpeg_rgb(&jpg).unwrap();
        assert_eq!(dec.len(), rgb.len());
        let mut err = 0i32;
        for (a, b) in rgb.iter().zip(dec.iter()) {
            err += (*a as i32 - *b as i32).abs();
        }
        assert!(err / (rgb.len() as i32) < 12, "mean error {}", err / (rgb.len() as i32));
    }
    #[test]
    fn image_info_on_real_file() {
        let p = std::path::Path::new("../ref-pigallery2/demo/images/IMG_0716.jpg");
        if let Ok(data) = std::fs::read(p) {
            let m = read_meta(&data, "IMG_0716.jpg");
            assert!(m.width > 0 && m.height > 0);
            let thumb = make_thumbnail(&data, 320, 80).expect("thumbnail generated");
            assert!(thumb.starts_with(&[0xFF, 0xD8]));
            let (tw, th) = image_size(&thumb).unwrap();
            assert!(tw <= 320 && th <= 320 && tw > 0 && th > 0);
        }
    }
    #[test]
    fn inflate_dynamic_huffman_no_panic() {
        // zlib stream with BTYPE=2 (dynamic Huffman), 80 bytes of data
        let c: [u8; 75] = [
            120, 156, 5, 193, 129, 18, 128, 16, 12, 0, 208, 59, 219, 72, 194,
            101, 36, 67, 251, 255, 191, 236, 189, 234, 7, 160, 237, 16, 13, 77,
            193, 76, 19, 92, 130, 1, 201, 28, 69, 188, 227, 96, 175, 110, 17,
            162, 206, 186, 119, 231, 28, 50, 177, 182, 85, 208, 201, 217, 188,
            138, 193, 218, 30, 221, 72, 247, 135, 192, 171, 188, 63, 174, 135, 4, 186,
        ];
        let d: [u8; 80] = [
            20, 9, 25, 3, 4, 6, 23, 3, 13, 2, 5, 27, 26, 4, 15, 5, 27, 3, 7, 14,
            3, 25, 3, 14, 2, 8, 18, 26, 9, 7, 19, 11, 6, 12, 23, 6, 4, 3, 13, 31,
            27, 20, 29, 29, 23, 19, 15, 11, 15, 5, 19, 31, 21, 28, 18, 4, 7, 26,
            10, 21, 9, 31, 26, 2, 4, 20, 21, 22, 31, 29, 4, 5, 17, 30, 4, 3, 19,
            28, 18, 24,
        ];
        assert_eq!(inflate_zlib(&c), Some(d.to_vec()));
    }
    #[test]
    fn official_format_thumbnails() {
        let dir = std::path::Path::new("../ref-pigallery2/src/backend/model/diagnostics/image_formats");
        if !dir.join("test.jpg").exists() { return; }
        for name in ["test.jpg", "test.png", "test.webp", "test.gif", "test.tiff",
                     "test.dng", "test.arw", "test.heic", "test.avif", "test.jxl"] {
            let p = dir.join(name);
            let Ok(data) = std::fs::read(&p) else { continue };
            let thumb = make_thumbnail(&data, 320, 80);
            match thumb {
                Some(t) => {
                    assert!(t.starts_with(&[0xFF, 0xD8]), "{} not JPEG", name);
                    let (w, h) = jpeg_size(&t).unwrap();
                    assert!(w > 0 && h > 0 && w <= 320 && h <= 320, "{} {}x{}", name, w, h);
                    eprintln!("THUMB {:<12} -> {}x{} ({} bytes)", name, w, h, t.len());
                }
                None => eprintln!("THUMB {:<12} -> NONE", name),
            }
        }
    }
}
