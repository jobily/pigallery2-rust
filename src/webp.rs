//! Pure-Rust WebP decoder (VP8L lossless + VP8 lossy) for thumbnail generation.
//! No external crates, no libwebp. Implements the RIFF container, VP8L
//! (RFC 9649) and VP8 (RFC 6386) keyframe bitstreams.

#[derive(Clone, Debug)]
pub struct RgbImage {
    pub w: u32,
    pub h: u32,
    pub rgb: Vec<u8>, // w * h * 3
}

impl RgbImage {
    fn from_argb(w: u32, h: u32, argb: &[u32]) -> Self {
        let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
        for &p in argb.iter().take((w as usize) * (h as usize)) {
            let a = (p >> 24) & 0xff;
            let r = (p >> 16) & 0xff;
            let g = (p >> 8) & 0xff;
            let b = p & 0xff;
            if a == 255 {
                rgb.extend_from_slice(&[r as u8, g as u8, b as u8]);
            } else if a == 0 {
                rgb.extend_from_slice(&[255, 255, 255]);
            } else {
                let ia = 255 - a;
                rgb.push(((r * a + 255 * ia + 127) / 255) as u8);
                rgb.push(((g * a + 255 * ia + 127) / 255) as u8);
                rgb.push(((b * a + 255 * ia + 127) / 255) as u8);
            }
        }
        RgbImage { w, h, rgb }
    }

    fn from_yuv(w: u32, h: u32, y: &[u8], u: &[u8], v: &[u8]) -> Self {
        let cw = (w + 1) / 2;
        let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
        for j in 0..h as usize {
            for i in 0..w as usize {
                let yy = y[j * w as usize + i] as f64;
                let uu = u[(j / 2) * cw as usize + (i / 2)] as f64 - 128.0;
                let vv = v[(j / 2) * cw as usize + (i / 2)] as f64 - 128.0;
                let r = (yy + 1.402 * vv).clamp(0.0, 255.0) as u8;
                let g = (yy - 0.344136 * uu - 0.714136 * vv).clamp(0.0, 255.0) as u8;
                let b = (yy + 1.772 * uu).clamp(0.0, 255.0) as u8;
                rgb.extend_from_slice(&[r, g, b]);
            }
        }
        RgbImage { w, h, rgb }
    }
}

fn le16(d: &[u8], p: usize) -> Option<u16> {
    let s = d.get(p..p + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}
fn le24(d: &[u8], p: usize) -> Option<u32> {
    Some(u32::from(*d.get(p)?)
        | (u32::from(*d.get(p + 1)?) << 8)
        | (u32::from(*d.get(p + 2)?) << 16))
}
fn le32(d: &[u8], p: usize) -> Option<u32> {
    let s = d.get(p..p + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Decode a WebP file (still or animated first frame) to RGB.
pub fn decode_webp(data: &[u8]) -> Option<RgbImage> {
    if data.len() < 20 || &data[0..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        return None;
    }
    let end = (12 + le32(data, 4)? as usize).min(data.len());
    let mut p = 12usize;
    let mut canvas: Option<(u32, u32)> = None;
    let mut first_frame: Option<&[u8]> = None; // (fourcc, payload)
    let mut first_alpha: Option<&[u8]> = None;
    let mut animated = false;

    while p + 8 <= end {
        let fourcc = &data[p..p + 4];
        let sz = le32(data, p + 4)? as usize;
        let body_start = p + 8;
        let body_end = body_start + sz;
        if body_end > end {
            return None;
        }
        let body = &data[body_start..body_end];
        match fourcc {
            b"VP8X" => {
                if body.len() < 10 {
                    return None;
                }
                canvas = Some((le24(body, 4)? + 1, le24(body, 7)? + 1));
                if body[0] & 0x10 != 0 {
                    animated = true;
                }
            }
            b"VP8 " | b"VP8L" => {
                if first_frame.is_none() {
                    first_frame = Some(body);
                }
            }
            b"ANMF" => {
                if animated && first_frame.is_none() && body.len() >= 16 {
                    let fw = le24(body, 8)? + 1;
                    let fh = le24(body, 11)? + 1;
                    let mut fp = 16usize;
                    let mut alpha = None;
                    let mut frame = None;
                    while fp + 8 <= body.len() {
                        let t = &body[fp..fp + 4];
                        let n = le32(body, fp + 4)? as usize;
                        let s = fp + 8;
                        if s + n > body.len() {
                            return None;
                        }
                        if t == b"ALPH" {
                            if alpha.is_none() {
                                alpha = Some(&body[s..s + n]);
                            }
                        } else if t == b"VP8 " || t == b"VP8L" {
                            if frame.is_none() {
                                frame = Some(&body[s..s + n]);
                            }
                        }
                        fp = s + n + (n & 1);
                    }
                    if let Some(f) = frame {
                        first_frame = Some(f);
                        first_alpha = alpha;
                        canvas = Some((fw, fh));
                    }
                }
            }
            _ => {}
        }
        p = body_end + (sz & 1);
    }
    let frame = first_frame?;
    let mut img = if frame.len() >= 5 && frame[0] == 0x2f {
        decode_vp8l(frame)?
    } else {
        decode_vp8(frame)?
    };
    if let Some(alpha) = first_alpha {
        if let Some(a) = decode_alpha(alpha, img.w, img.h) {
            for i in 0..img.rgb.len() / 3 {
                let av = a[i];
                if av < 255 {
                    let ia = 255 - av;
                    for c in 0..3 {
                        img.rgb[i * 3 + c] =
                            ((img.rgb[i * 3 + c] as u16 * av as u16 + 255 * ia as u16 + 127) / 255) as u8;
                    }
                }
            }
        }
    }
    Some(img)
}

// ---- ALPH chunk (lossy WebP alpha) ----

fn decode_alpha(data: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    if data.is_empty() {
        return None;
    }
    let hdr = data[0];
    let method = hdr & 0x03;
    let filter = (hdr >> 2) & 0x0f;
    let off = match method {
        0 => 1usize,
        1 => {
            if data.len() < 2 {
                return None;
            }
            2 + le24(data, 1)? as usize
        }
        _ => return None,
    };
    let raw = data.get(off..)?;
    let mut a: Vec<u8> = if method == 0 {
        let mut out = vec![0u8; (w as usize) * (h as usize)];
        let mut br = LsbBits::new(raw);
        for v in out.iter_mut() {
            *v = br.read(8)? as u8;
        }
        out
    } else {
        decode_vp8l(&data[1..off])?
            .rgb
            .chunks_exact(3)
            .map(|c| c[0])
            .collect()
    };
    let ww = w as usize;
    let hh = h as usize;
    if filter != 0 {
        for y in 1..hh {
            for x in 0..ww {
                let i = y * ww + x;
                let p = a[i - ww];
                a[i] = a[i].wrapping_add(match filter {
                    1 => p,
                    2 => a[i - 1],
                    3 => ((p as u16 + a[i - 1] as u16) / 2) as u8,
                    4 => {
                        let tl = if x > 0 { a[i - ww - 1] } else { 0 };
                        let tr = if x + 1 < ww { a[i - ww + 1] } else { 0 };
                        average_predictor(p, a[i - 1], tl, tr)
                    }
                    _ => return None,
                });
            }
        }
    }
    Some(a)
}

fn average_predictor(l: u8, t: u8, tl: u8, _tr: u8) -> u8 {
    let p = l as i32 + t as i32 - tl as i32;
    let pl = (p - l as i32).abs();
    let pt = (p - t as i32).abs();
    let ptl = (p - tl as i32).abs();
    if pl <= pt && pl <= ptl {
        l
    } else if pt <= ptl {
        t
    } else {
        tl
    }
}

// ===========================================================================
// VP8L (lossless)
// ===========================================================================

struct LsbBits<'a> {
    d: &'a [u8],
    pos: usize,
    cur: u32,
    bit: u8,
}

impl<'a> LsbBits<'a> {
    fn new(d: &'a [u8]) -> Self {
        LsbBits { d, pos: 0, cur: 0, bit: 0 }
    }
    fn read(&mut self, n: u32) -> Option<u32> {
        let mut v = 0u32;
        for i in 0..n {
            if self.bit == 0 {
                self.cur = *self.d.get(self.pos)? as u32;
                self.pos += 1;
                self.bit = 8;
            }
            v |= (self.cur & 1) << i;
            self.cur >>= 1;
            self.bit -= 1;
        }
        Some(v)
    }
    fn read_bool(&mut self) -> Option<bool> {
        self.read(1).map(|v| v != 0)
    }
}

struct Huff {
    single: Option<u16>,
    offset: [usize; 16],
    sym: Vec<u16>,
    len: Vec<u8>,
}

impl Huff {
    fn build(lengths: &[u8]) -> Option<Self> {
        let max_bits = 15usize;
        let mut bl_count = [0usize; 16];
        let mut only_len1 = false;
        let mut only_sym = 0u16;
        let mut nz_syms = 0usize;
        for (s, &l) in lengths.iter().enumerate() {
            if l > 0 {
                if l as usize > max_bits {
                    return None;
                }
                bl_count[l as usize] += 1;
                nz_syms += 1;
                only_sym = s as u16;
                only_len1 = l == 1;
            }
        }
        if nz_syms == 0 {
            return None;
        }
        if nz_syms == 1 && only_len1 {
            return Some(Huff {
                single: Some(only_sym),
                offset: [0; 16],
                sym: Vec::new(),
                len: Vec::new(),
            });
        }
        let mut next_code = [0usize; 16];
        let mut code = 0usize;
        for bits in 1..=max_bits {
            code = (code + bl_count[bits - 1]) << 1;
            next_code[bits] = code;
        }
        let mut offset = [0usize; 16];
        let mut total = 0usize;
        for bits in 1..=max_bits {
            offset[bits] = total;
            if bl_count[bits] > 0 {
                total += 1usize << bits;
            }
        }
        let mut sym = vec![0u16; total];
        let mut len = vec![0u8; total];
        for (s, &l) in lengths.iter().enumerate() {
            if l == 0 {
                continue;
            }
            let c = next_code[l as usize];
            next_code[l as usize] += 1;
            let rev = reverse_bits(c, l as usize);
            let idx = offset[l as usize] + rev;
            sym[idx] = s as u16;
            len[idx] = l;
        }
        Some(Huff { single: None, offset, sym, len })
    }

    fn decode(&self, br: &mut LsbBits) -> Option<u16> {
        if let Some(s) = self.single {
            return Some(s);
        }
        let mut code = 0usize;
        for bits in 1..=15 {
            code |= (br.read(1)? as usize) << (bits - 1);
            let idx = self.offset[bits] + code;
            if idx < self.len.len() && self.len[idx] == bits as u8 {
                return Some(self.sym[idx]);
            }
        }
        None
    }
}

fn reverse_bits(v: usize, n: usize) -> usize {
    let mut r = 0usize;
    for i in 0..n {
        r = (r << 1) | ((v >> i) & 1);
    }
    r
}

fn read_huff(br: &mut LsbBits, alphabet: usize) -> Option<Huff> {
    let mut lengths = vec![0u8; alphabet.max(1)];
    let simple = br.read_bool()?;
    if simple {
        // simple code length code
        let num_symbols = br.read(1)? as usize + 1;
        let first_8 = br.read_bool()?;
        let s0 = br.read(1 + 7 * first_8 as u32)? as usize;
        if s0 >= alphabet {
            return None;
        }
        lengths[s0] = 1;
        if num_symbols == 2 {
            let s1 = br.read(8)? as usize;
            if s1 >= alphabet {
                return None;
            }
            lengths[s1] = 1;
        }
    } else {
        const ORDER: [usize; 19] = [17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        let num_cl = 4 + br.read(4)? as usize;
        let mut cl_lengths = [0u8; 19];
        for i in 0..num_cl {
            cl_lengths[ORDER[i]] = br.read(3)? as u8;
        }
        let cl_huff = match Huff::build(&cl_lengths) {
            Some(h) => h,
            None => { eprintln!("DBG cl_huff build failed pos={}", br.pos); return None; }
        };
        let use_max = br.read_bool()?;
        let max_symbol = if use_max {
            let nbits = 2 + 2 * br.read(3)? as usize;
            let mx = 2 + br.read(nbits as u32)? as usize;
            if mx > alphabet {
                return None;
            }
            mx
        } else {
            alphabet
        };
        let mut i = 0usize;
        let mut prev_nonzero = 8u8;
        while i < max_symbol {
            let s = match cl_huff.decode(br) {
                Some(s) => s as usize,
                None => { eprintln!("DBG cl decode failed at i={} pos={} bit={}", i, br.pos, br.bit); return None; }
            };
                        match s {
                0..=15 => {
                    lengths[i] = s as u8;
                    if s > 0 {
                        prev_nonzero = s as u8;
                    }
                    i += 1;
                }
                16 => {
                    let rep = 3 + br.read(2)? as usize;
                    for _ in 0..rep {
                        if i >= max_symbol {
                            break;
                        }
                        lengths[i] = prev_nonzero;
                        i += 1;
                    }
                }
                17 => {
                    let rep = 3 + br.read(3)? as usize;
                    for _ in 0..rep {
                        if i >= max_symbol {
                            break;
                        }
                        lengths[i] = 0;
                        i += 1;
                    }
                }
                18 => {
                    let rep = 11 + br.read(7)? as usize;
                    for _ in 0..rep {
                        if i >= max_symbol {
                            break;
                        }
                        lengths[i] = 0;
                        i += 1;
                    }
                }
                _ => return None,
            }
        }
    }
    Huff::build(&lengths)
}

struct Group {
    h: [Huff; 5],
}

fn read_groups(br: &mut LsbBits, n: usize, cache_size: usize) -> Option<Vec<Group>> {
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let g = read_huff(br, 256 + 24 + cache_size)?;
        let r = read_huff(br, 256)?;
        let b = read_huff(br, 256)?;
        let a = read_huff(br, 256)?;
        let d = read_huff(br, 40)?;
        out.push(Group { h: [g, r, b, a, d] });
    }
    Some(out)
}

fn lz77_prefix(code: usize, br: &mut LsbBits) -> Option<usize> {
    if code < 4 {
        return Some(code + 1);
    }
    let extra = (code - 2) >> 1;
    let offset = (2 + (code & 1)) << extra;
    Some(offset + br.read(extra as u32)? as usize + 1)
}

const DIST_MAP: [(i32, i32); 120] = [
    (0, 1), (1, 0), (1, 1), (-1, 1), (0, 2), (2, 0), (1, 2), (-1, 2), (2, 1), (-2, 1),
    (2, 2), (-2, 2), (0, 3), (3, 0), (1, 3), (-1, 3), (3, 1), (-3, 1), (2, 3), (-2, 3),
    (3, 2), (-3, 2), (0, 4), (4, 0), (1, 4), (-1, 4), (4, 1), (-4, 1), (3, 3), (-3, 3),
    (2, 4), (-2, 4), (4, 2), (-4, 2), (0, 5), (3, 4), (-3, 4), (4, 3), (-4, 3), (5, 0),
    (1, 5), (-1, 5), (5, 1), (-5, 1), (2, 5), (-2, 5), (5, 2), (-5, 2), (4, 4), (-4, 4),
    (3, 5), (-3, 5), (5, 3), (-5, 3), (0, 6), (6, 0), (1, 6), (-1, 6), (6, 1), (-6, 1),
    (2, 6), (-2, 6), (6, 2), (-6, 2), (4, 5), (-4, 5), (5, 4), (-5, 4), (3, 6), (-3, 6),
    (6, 3), (-6, 3), (0, 7), (7, 0), (1, 7), (-1, 7), (5, 5), (-5, 5), (7, 1), (-7, 1),
    (4, 6), (-4, 6), (6, 4), (-6, 4), (2, 7), (-2, 7), (7, 2), (-7, 2), (3, 7), (-3, 7),
    (7, 3), (-7, 3), (5, 6), (-5, 6), (6, 5), (-6, 5), (8, 0), (4, 7), (-4, 7), (7, 4),
    (-7, 4), (8, 1), (8, 2), (6, 6), (-6, 6), (8, 3), (5, 7), (-5, 7), (7, 5), (-7, 5),
    (8, 4), (6, 7), (-6, 7), (7, 6), (-7, 6), (8, 5), (7, 7), (-7, 7), (8, 6), (8, 7),
];

fn decode_vp8l_pixels(
    br: &mut LsbBits,
    w: usize,
    h: usize,
    cache_bits: u32,
    meta: Option<(&[u32], usize, usize)>,
    groups: &[Group],
    cache: &mut Vec<u32>,
) -> Option<Vec<u32>> {
    let n = w * h;
    if n == 0 || n > 64_000_000 {
        return None;
    }
    let mut out = vec![0u32; n];
    let mut pos = 0usize;
    while pos < n {
        let g = match meta {
            Some((img, mw, bits)) => {
                let x = pos % w;
                let y = pos / w;
                let k = (y >> bits) * mw + (x >> bits);
                let idx = ((img.get(k)? >> 8) & 0xffff) as usize;
                groups.get(idx)?
            }
            None => groups.first()?,
        };
        let s = g.h[0].decode(br)? as usize;
        let color;
        let length;
        if s < 256 {
            let g8 = s as u32;
            let r8 = g.h[1].decode(br)? as u32;
            let b8 = g.h[2].decode(br)? as u32;
            let a8 = g.h[3].decode(br)? as u32;
            color = (a8 << 24) | (r8 << 16) | (g8 << 8) | b8;
            length = 1;
        } else if s < 280 {
            length = lz77_prefix(s - 256, br)?;
            let dcode = g.h[4].decode(br)? as usize;
            if dcode >= 40 {
                return None;
            }
            let dc = lz77_prefix(dcode, br)?;
            let dist = if dc <= 120 {
                let (xi, yi) = DIST_MAP[dc - 1];
                (xi + yi * w as i32).max(1) as usize
            } else {
                dc - 120
            };
            if dist > pos {
                return None;
            }
            for k in 0..length {
                if pos + k >= n {
                    return None;
                }
                let c = out[pos + k - dist];
                out[pos + k] = c;
                if cache_bits > 0 {
                    let idx = ((0x1e35a7bd_u32.wrapping_mul(c)) >> (32 - cache_bits)) as usize;
                    cache[idx] = c;
                }
            }
            pos += length;
            continue;
        } else {
            let ci = s - (256 + 24);
            if ci >= cache.len() {
                return None;
            }
            color = cache[ci];
            length = 1;
        }
        out[pos] = color;
        if cache_bits > 0 {
            let idx = ((0x1e35a7bd_u32.wrapping_mul(color)) >> (32 - cache_bits)) as usize;
            cache[idx] = color;
        }
        pos += length;
        let _ = (length, h);
    }
    Some(out)
}

fn decode_entropy_image(br: &mut LsbBits, w: usize, h: usize) -> Option<Vec<u32>> {
    let cache_bits = if br.read_bool()? { br.read(4)? } else { 0 };
    if cache_bits > 11 {
        return None;
    }
    let cache_size = if cache_bits > 0 { 1usize << cache_bits } else { 0 };
    let groups = match read_groups(br, 1, cache_size) {
        Some(g) => g,
        None => { eprintln!("DBG read_groups failed pos={}", br.pos); return None; }
    };
    let mut cache = vec![0u32; cache_size];
    decode_vp8l_pixels(br, w, h, cache_bits, None, &groups, &mut cache)
}

fn div_round_up(a: usize, b: usize) -> usize {
    (a + b - 1) / b
}

enum Transform {
    Predictor { size_bits: u32, image: Vec<u32> },
    Color { size_bits: u32, image: Vec<u32> },
    SubtractGreen,
    ColorIndexing { palette: Vec<u32>, width_bits: u32 },
}

fn avg2(a: u8, b: u8) -> u8 {
    ((a as u16 + b as u16) / 2) as u8
}

fn clamp_i32(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

fn predictor_for(mode: u8, l: u32, t: u32, tr: u32, tl: u32) -> u32 {
    if mode == 11 {
        // Select(T, L, TL): whole-pixel decision over all 4 channels
        let sub3 = |a: u8, b: u8, c: u8| -> i32 {
            (b as i32 - c as i32).abs() - (a as i32 - c as i32).abs()
        };
        let score = (0..4).map(|k| {
            let s = 24 - 8 * k;
            sub3(((t >> s) & 0xff) as u8, ((l >> s) & 0xff) as u8, ((tl >> s) & 0xff) as u8)
        }).sum::<i32>();
        return if score <= 0 { t } else { l };
    }
    let chan = |c: usize| -> u8 {
        let lv = ((l >> (24 - 8 * c)) & 0xff) as u8;
        let tv = ((t >> (24 - 8 * c)) & 0xff) as u8;
        let trv = ((tr >> (24 - 8 * c)) & 0xff) as u8;
        let tlv = ((tl >> (24 - 8 * c)) & 0xff) as u8;
        match mode {
            0 => if c == 0 { 255 } else { 0 },
            1 => lv,
            2 => tv,
            3 => trv,
            4 => tlv,
            5 => avg2(avg2(lv, trv), tv),
            6 => avg2(lv, tlv),
            7 => avg2(lv, tv),
            8 => avg2(tlv, tv),
            9 => avg2(tv, trv),
            10 => avg2(avg2(lv, tlv), avg2(tv, trv)),
            12 => clamp_i32(lv as i32 + tv as i32 - tlv as i32),
            13 => clamp_i32(avg2(lv, tv) as i32 + (avg2(lv, tv) as i32 - tlv as i32) / 2),
            _ => 0,
        }
    };
    ((chan(0) as u32) << 24)
        | ((chan(1) as u32) << 16)
        | ((chan(2) as u32) << 8)
        | chan(3) as u32
}

fn add_u8_mod(a: u32, b: u32) -> u32 {
    let c = |s: u32| (((a >> s) & 0xff) + ((b >> s) & 0xff)) & 0xff;
    (c(24) << 24) | (c(16) << 16) | (c(8) << 8) | c(0)
}

fn apply_inverse_transform(t: &Transform, img: &mut Vec<u32>, w: usize, h: usize, orig_w: usize) {
    match t {
        Transform::SubtractGreen => {
            for p in img.iter_mut() {
                let g = (*p >> 8) & 0xff;
                let r = ((*p >> 16) & 0xff) + g;
                let b = (*p & 0xff) + g;
                *p = (*p & 0xff00ff00) | ((r & 0xff) << 16) | (b & 0xff);
            }
        }
        Transform::Color { size_bits, image } => {
            let block = 1usize << size_bits;
            let tw = div_round_up(w, block);
            for y in 0..h {
                for x in 0..w {
                    let cte = image[(y >> size_bits) * tw + (x >> size_bits)];
                    let g2r = (cte & 0xff) as i8;
                    let g2b = ((cte >> 8) & 0xff) as i8;
                    let r2b = ((cte >> 16) & 0xff) as i8;
                    let p = img[y * w + x];
                    let g = ((p >> 8) & 0xff) as i8;
                    let r = ((p >> 16) & 0xff) as i8;
                    let b = (p & 0xff) as i8;
                    let delta = |t: i8, c: i8| ((t as i16 * c as i16) >> 5) as i16;
                    let nr = (r as i16 + delta(g2r, g)) & 0xff;
                    let nb = (b as i16 + delta(g2b, g) + delta(r2b, nr as i8)) & 0xff;
                    img[y * w + x] = (p & 0xff00ff00) | ((nr as u32) << 16) | (nb as u32);
                }
            }
        }
        Transform::Predictor { size_bits, image } => {
            let block = 1usize << size_bits;
            let tw = div_round_up(w, block);
            for y in 0..h {
                for x in 0..w {
                    let mode = ((image[(y >> size_bits) * tw + (x >> size_bits)] >> 8) & 0xf) as u8;
                    let l = if x > 0 { img[y * w + x - 1] } else { 0xff000000 };
                    let t = if y > 0 { img[(y - 1) * w + x] } else { 0xff000000 };
                    let tl = if x > 0 && y > 0 { img[(y - 1) * w + x - 1] } else { 0xff000000 };
                    let tr = if y > 0 {
                        if x + 1 < w { img[(y - 1) * w + x + 1] } else { img[(y - 1) * w] }
                    } else {
                        l
                    };
                    let pred = if x == 0 && y == 0 { 0xff000000 } else if y == 0 { l } else if x == 0 { t } else { predictor_for(mode, l, t, tr, tl) };
                    img[y * w + x] = add_u8_mod(img[y * w + x], pred);
                }
            }
        }
        Transform::ColorIndexing { palette, width_bits } => {
            let unpack = 1usize << width_bits;
            let bits = 8 / unpack;
            let mut expanded = vec![0u32; orig_w * h];
            for y in 0..h {
                for x in 0..w {
                    let g = ((img[y * w + x] >> 8) & 0xff) as usize;
                    for k in 0..unpack {
                        let idx = (g >> (k * bits)) & ((1 << bits) - 1);
                        let xx = x * unpack + k;
                        if xx < orig_w {
                            expanded[y * orig_w + xx] = *palette.get(idx).unwrap_or(&0);
                        }
                    }
                }
            }
            *img = expanded;
        }
    }
}

fn decode_vp8l(data: &[u8]) -> Option<RgbImage> {
    if data.is_empty() || data[0] != 0x2f {
        return None;
    }
    let mut br = LsbBits::new(&data[1..]);
    let w = (br.read(14)? + 1) as usize;
    let h = (br.read(14)? + 1) as usize;
    let _alpha_used = br.read(1)?;
    let version = br.read(3)?;
    if version != 0 || w > 16384 || h > 16384 || w == 0 || h == 0 {
        return None;
    }
    // Transforms
    let mut transforms = Vec::new();
    let mut cur_w = w;
    let cur_h = h;
    while br.read_bool()? {
        match br.read(2)? {
            0 => {
                let size_bits = br.read(3)? + 2;
                let tw = div_round_up(cur_w, 1usize << size_bits);
                let th = div_round_up(cur_h, 1usize << size_bits);
                let image = decode_entropy_image(&mut br, tw, th)?;
                transforms.push(Transform::Predictor { size_bits, image });
            }
            1 => {
                let size_bits = br.read(3)? + 2;
                let tw = div_round_up(cur_w, 1usize << size_bits);
                let th = div_round_up(cur_h, 1usize << size_bits);
                let image = decode_entropy_image(&mut br, tw, th)?;
                transforms.push(Transform::Color { size_bits, image });
            }
            2 => transforms.push(Transform::SubtractGreen),
            3 => {
                let table_size = br.read(8)? as usize + 1;
                let mut palette = decode_entropy_image(&mut br, table_size, 1)?;
                // Palette is subtraction-coded per channel (ARGB)
                let mut prev = 0u32;
                for p in palette.iter_mut() {
                    let r = ((*p >> 16) & 0xff) + ((prev >> 16) & 0xff);
                    let g = ((*p >> 8) & 0xff) + ((prev >> 8) & 0xff);
                    let b = (*p & 0xff) + (prev & 0xff);
                    let a = ((*p >> 24) & 0xff) + ((prev >> 24) & 0xff);
                    *p = ((a & 0xff) << 24) | ((r & 0xff) << 16) | ((g & 0xff) << 8) | (b & 0xff);
                    prev = *p;
                }
                let width_bits = match table_size {
                    0..=2 => 3u32,
                    3..=4 => 2,
                    5..=16 => 1,
                    _ => 0,
                };
                cur_w = div_round_up(cur_w, 1usize << width_bits);
                transforms.push(Transform::ColorIndexing { palette, width_bits });
            }
            _ => return None,
        }
    }
    // Color cache
    let cache_bits = if br.read_bool()? { br.read(4)? } else { 0 };
    if cache_bits > 11 {
        return None;
    }
    let cache_size = if cache_bits > 0 { 1usize << cache_bits } else { 0 };
    // Meta prefix codes
    let mut meta = None;
    let mut num_groups = 1usize;
    if br.read_bool()? {
        let prefix_bits = br.read(3)? + 2;
        let mw = div_round_up(cur_w, 1usize << prefix_bits);
        let mh = div_round_up(cur_h, 1usize << prefix_bits);
        let image = decode_entropy_image(&mut br, mw, mh)?;
        let mut max_group = 0usize;
        for &p in &image {
            max_group = max_group.max(((p >> 8) & 0xffff) as usize);
        }
        num_groups = max_group + 1;
        meta = Some((image, mw, prefix_bits as usize));
    }
    let groups = read_groups(&mut br, num_groups, cache_size)?;
    let mut cache = vec![0u32; cache_size];
    let mut argb = match decode_vp8l_pixels(&mut br, cur_w, cur_h, cache_bits, meta.as_ref().map(|(i, mw, b)| (&i[..], *mw, *b)), &groups, &mut cache) {
        Some(a) => a,
        None => { eprintln!("DBG pixels failed pos={}/{}", br.pos, br.d.len()); return None; }
    };
    let mut cw = cur_w;
    for t in transforms.iter().rev() {
        apply_inverse_transform(t, &mut argb, cw, cur_h, w);
        if matches!(t, Transform::ColorIndexing { .. }) {
            cw = w;
        }
    }
    Some(RgbImage::from_argb(w as u32, h as u32, &argb))
}

// ===========================================================================
// VP8 (lossy keyframe)
// ===========================================================================

pub fn decode_vp8(data: &[u8]) -> Option<RgbImage> {
    crate::vp8_dec::decode_vp8_keyframe(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn check(data: &[u8], w: u32, h: u32, samples: &[(usize, usize, [u8; 3])]) {
        let img = decode_webp(data).expect("webp should decode");
        assert_eq!((img.w, img.h), (w, h));
        assert_eq!(img.rgb.len(), (w as usize) * (h as usize) * 3);
        for &(x, y, expect) in samples {
            let i = (y * img.w as usize + x) * 3;
            assert_eq!([img.rgb[i], img.rgb[i + 1], img.rgb[i + 2]], expect,
                "pixel ({},{}) mismatch", x, y);
        }
    }
    #[test]
    fn vp8l_samples() {
        check(include_bytes!("../demo/webp_test/lossless.webp"), 320, 200, &[
            (0, 0, [0, 0, 0]), (160, 100, [68, 244, 196]),
            (319, 199, [132, 227, 248]), (1, 1, [4, 5, 0]),
        ]);
        check(include_bytes!("../demo/webp_test/lossless_alpha.webp"), 100, 80, &[
            (0, 0, [255, 255, 255]), (50, 40, [174, 184, 184]),
            (99, 79, [254, 255, 253]), (1, 1, [247, 247, 251]),
            (33, 20, [69, 63, 122]),
        ]);
        check(include_bytes!("../demo/webp_test/palette.webp"), 400, 300, &[
            (0, 0, [255, 0, 0]), (200, 150, [255, 0, 0]),
            (399, 299, [255, 255, 0]), (1, 1, [255, 0, 0]),
            (133, 75, [255, 0, 0]),
        ]);
        check(include_bytes!("../demo/webp_test/noise.webp"), 640, 480, &[
            (0, 0, [165, 77, 202]), (320, 240, [233, 95, 209]),
            (639, 479, [237, 63, 81]), (1, 1, [70, 92, 117]),
            (213, 120, [162, 44, 154]),
        ]);
        check(include_bytes!("../demo/webp_test/photo_lossless.webp"), 657, 438, &[
            (0, 0, [1, 39, 112]), (328, 219, [0, 44, 115]),
            (656, 437, [1, 41, 111]), (1, 1, [1, 39, 112]),
            (219, 109, [0, 43, 112]),
        ]);
    }
    #[test]
    fn vp8_lossy_diag() {
        for (name, raw_name) in [
            ("tiny_solid.webp", "tiny_solid.webp.raw"),
            ("tiny_grad.webp", "tiny_grad.webp.raw"),
            ("tiny_4q.webp", "tiny_4q.webp.raw"),
            ("lossy.webp", "lossy.webp.raw"),
            ("lossy_alpha.webp", "lossy_alpha.webp.raw"),
            ("test_official.webp", "test_official.webp.raw"),
        ] {
            let path = format!("demo/webp_test/{}", name);
            let rpath = format!("demo/webp_test/{}", raw_name);
            let (Ok(d), Ok(r)) = (std::fs::read(&path), std::fs::read(&rpath)) else { continue };
            let img = match decode_webp(&d) {
                Some(i) => i,
                None => { eprintln!("{}: DECODE FAILED", name); continue; }
            };
            let mut sum = 0u64;
            let mut maxd = 0i32;
            let mut exact = 0usize;
            let n = img.rgb.len().min(r.len());
            for i in 0..n {
                let diff = (img.rgb[i] as i32 - r[i] as i32).abs();
                sum += diff as u64;
                if diff > maxd { maxd = diff; }
                if diff == 0 { exact += 1; }
            }
            eprintln!("{}: {}x{} MAE={:.3} max={} exact={}/{}",
                name, img.w, img.h, sum as f64 / n as f64, maxd, exact, n);
        }
    }
    #[test]
    fn vp8l_photo_diag() {
        let d = include_bytes!("../demo/webp_test/photo_lossless.webp");
        let r = include_bytes!("../demo/webp_test/photo_lossless.raw");
        let img = decode_webp(d).expect("photo");
        let mut bad = 0usize;
        let mut first = Vec::new();
        for y in 0..(img.h as usize) {
            for x in 0..(img.w as usize) {
                let i = (y * img.w as usize + x) * 3;
                let got = [img.rgb[i], img.rgb[i + 1], img.rgb[i + 2]];
                let exp = [r[i], r[i + 1], r[i + 2]];
                if got != exp {
                    bad += 1;
                    if first.len() < 20 { first.push((x, y, got, exp)); }
                }
            }
        }
        eprintln!("BAD {}/{} first={:?}", bad, img.w as usize * img.h as usize, first);
    }
}
