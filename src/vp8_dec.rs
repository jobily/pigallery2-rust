//! Pure-Rust VP8 keyframe decoder (RFC 6386 / libwebp) for lossy WebP thumbnails.
//! No external crates, no libwebp. Standard probability/quantization tables live in
//! `vp8_tables.rs` (extracted from libwebp / RFC 6386).

use crate::vp8_tables::*;
use crate::webp::RgbImage;

// ---------------------------------------------------------------------------
// Boolean arithmetic decoder (RFC 6386 sec 7.3, bit-exact)
// ---------------------------------------------------------------------------

struct BoolReader<'a> {
    d: &'a [u8],
    input: usize,
    range: u32, // 128..255
    value: u32, // >= 8 significant bits
    bit_count: u8,
}

impl<'a> BoolReader<'a> {
    fn new(d: &'a [u8]) -> Option<Self> {
        if d.len() < 2 {
            return None;
        }
        let value = ((d[0] as u32) << 8) | d[1] as u32;
        Some(BoolReader { d, input: 2, range: 255, value, bit_count: 0 })
    }
    fn get_bit(&mut self, prob: u8) -> Option<u32> {
        let split = 1 + (((self.range - 1) * prob as u32) >> 8);
        let split8 = split << 8;
        let bit = if self.value >= split8 {
            self.range -= split;
            self.value -= split8;
            1
        } else {
            self.range = split;
            0
        };
        while self.range < 128 {
            self.value <<= 1;
            self.range <<= 1;
            self.bit_count += 1;
            if self.bit_count == 8 {
                self.bit_count = 0;
                let b = *self.d.get(self.input).unwrap_or(&0) as u32;
                self.input = self.input.saturating_add(1);
                self.value |= b;
            }
            // Keep the invariant value < range << 8 <= 0xff00 (RFC 6386 7.3).
            self.value &= 0xffff;
        }
        Some(bit)
    }
    fn get(&mut self) -> Option<u32> {
        self.get_bit(128)
    }
    fn get_value(&mut self, n: u32) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            v = (v << 1) | self.get()?;
        }
        Some(v)
    }
    fn get_signed_value(&mut self, n: u32) -> Option<i32> {
        let v = self.get_value(n)? as i32;
        if self.get()? == 1 { Some(-v) } else { Some(v) }
    }
}

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

const DC_PRED: u8 = 0;
const TM_PRED: u8 = 1;
const VE_PRED: u8 = 2;
const HE_PRED: u8 = 3;
const B_DC: u8 = 0;
const B_TM: u8 = 1;
const B_VE: u8 = 2;
const B_HE: u8 = 3;
const B_RD: u8 = 4;
const B_VR: u8 = 5;
const B_LD: u8 = 6;
const B_VL: u8 = 7;
const B_HD: u8 = 8;
const B_HU: u8 = 9;

fn cat_probs(cat: usize) -> &'static [u8] {
    match cat {
        0 => &K_CAT3[..3],
        1 => &K_CAT4[..4],
        2 => &K_CAT5[..5],
        _ => &K_CAT6[..11],
    }
}

fn clip_q(v: i32, max: i32) -> usize {
    v.clamp(0, max) as usize
}

#[derive(Clone, Copy, Debug)]
struct QuantMatrix {
    y1: [i32; 2],
    y2: [i32; 2],
    uv: [i32; 2],
}

// ---------------------------------------------------------------------------
// Coefficient token decoding (RFC 6386 sec 13.2 / libwebp GetCoeffsFast)
// ---------------------------------------------------------------------------

fn get_large_value(br: &mut BoolReader, p: &[u8]) -> Option<usize> {
    if br.get_bit(p[3])? == 0 {
        if br.get_bit(p[4])? == 0 {
            Some(2)
        } else {
            Some(3 + br.get_bit(p[5])? as usize)
        }
    } else if br.get_bit(p[6])? == 0 {
        if br.get_bit(p[7])? == 0 {
            Some(5 + br.get_bit(159)? as usize)
        } else {
            Some(7 + 2 * br.get_bit(165)? as usize + br.get_bit(145)? as usize)
        }
    } else {
        let bit1 = br.get_bit(p[8])? as usize;
        let bit0 = br.get_bit(p[9 + bit1])? as usize;
        let cat = 2 * bit1 + bit0;
        let mut v = 0usize;
        for &prob in cat_probs(cat) {
            v = (v << 1) | br.get_bit(prob)? as usize;
        }
        Some(v + 3 + (8 << cat))
    }
}

/// Returns the position of the last non-zero coeff plus one.
/// `proba` is indexed as `[band][ctx][prob_index]` where band = BANDS[n].
fn get_coeffs(
    br: &mut BoolReader,
    proba: &[[[u8; 11]; 3]; 8],
    ctx: usize,
    dq: [i32; 2],
    start: usize,
    out: &mut [i32],
) -> Option<usize> {
    let mut n = start;
    if n >= 16 {
        return Some(16);
    }
    let mut p = &proba[BANDS[n] as usize][ctx];
    while n < 16 {
        if br.get_bit(p[0])? == 0 {
            return Some(n);
        }
        loop {
            if br.get_bit(p[1])? == 1 {
                break;
            }
            n += 1;
            if n == 16 {
                return Some(16);
            }
            p = &proba[BANDS[n] as usize][0];
        }
        let v = if br.get_bit(p[2])? == 0 { 1 } else { get_large_value(br, p)? };
        let sign = br.get_bit(128)?;
        let val = (if sign == 1 { -(v as i32) } else { v as i32 }) * dq[usize::from(n > 0)];
        out[ZIGZAG[n] as usize] = val;
        if n + 1 < 16 {
            p = &proba[BANDS[n + 1] as usize][if v == 1 { 1 } else { 2 }];
        }
        n += 1;
    }
    Some(16)
}

fn nz_code_bits(nz_coeffs: u32, nz: usize, dc_nz: bool) -> u32 {
    (nz_coeffs << 2) | if nz > 3 { 3 } else if nz > 1 { 2 } else { u32::from(dc_nz) }
}

// ---------------------------------------------------------------------------
// Transforms (RFC 6386 sec 14.3 / 14.4)
// ---------------------------------------------------------------------------

/// Inverse WHT for Y2 (16x16 DC), writes 4x4 DC values into a 16x16 coeff grid.
fn transform_wht(dc: &[i32; 16], dst: &mut [i32]) {
    let mut tmp = [0i32; 16];
    for i in 0..4 {
        let a0 = dc[0 + i] + dc[12 + i];
        let a1 = dc[4 + i] + dc[8 + i];
        let a2 = dc[4 + i] - dc[8 + i];
        let a3 = dc[0 + i] - dc[12 + i];
        tmp[0 + i] = a0 + a1;
        tmp[8 + i] = a0 - a1;
        tmp[4 + i] = a3 + a2;
        tmp[12 + i] = a3 - a2;
    }
    for i in 0..4 {
        let dc0 = tmp[0 + i * 4] + 3;
        let a0 = dc0 + tmp[3 + i * 4];
        let a1 = tmp[1 + i * 4] + tmp[2 + i * 4];
        let a2 = tmp[1 + i * 4] - tmp[2 + i * 4];
        let a3 = dc0 - tmp[3 + i * 4];
        dst[i * 64 + 0] = (a0 + a1) >> 3;
        dst[i * 64 + 16] = (a3 + a2) >> 3;
        dst[i * 64 + 32] = (a0 - a1) >> 3;
        dst[i * 64 + 48] = (a3 - a2) >> 3;
    }
}

fn clip8(v: i64) -> u8 {
    v.clamp(0, 255) as u8
}

/// Inverse 4x4 DCT, adds residual to a 4x4 block in `plane` (stride, bx, by).
fn mul1(a: i64) -> i64 {
    ((a * 20091) >> 16) + a
}
fn mul2(a: i64) -> i64 {
    (a * 35468) >> 16
}

fn transform_one(inp: &[i32], plane: &mut [u8], stride: usize, bx: usize, by: usize) {
    let mut c = [0i64; 16];
    for i in 0..4 {
        let a = inp[0 + i] as i64 + inp[8 + i] as i64;
        let b = inp[0 + i] as i64 - inp[8 + i] as i64;
        let cc = mul2(inp[4 + i] as i64) - mul1(inp[12 + i] as i64);
        let d = mul1(inp[4 + i] as i64) + mul2(inp[12 + i] as i64);
        c[i * 4 + 0] = a + d;
        c[i * 4 + 1] = b + cc;
        c[i * 4 + 2] = b - cc;
        c[i * 4 + 3] = a - d;
    }
    for i in 0..4 {
        let dc = c[i + 0] + 4;
        let a = dc + c[i + 8];
        let b = dc - c[i + 8];
        let cc = mul2(c[i + 4]) - mul1(c[i + 12]);
        let d = mul1(c[i + 4]) + mul2(c[i + 12]);
        let vals = [(a + d) >> 3, (b + cc) >> 3, (b - cc) >> 3, (a - d) >> 3];
        for j in 0..4 {
            let idx = (by + i) * stride + bx + j;
            plane[idx] = clip8(plane[idx] as i64 + vals[j]);
        }
    }
}

fn transform_dc(inp: &[i32], plane: &mut [u8], stride: usize, bx: usize, by: usize) {
    let dc = inp[0] as i64 + 4;
    for i in 0..4 {
        for j in 0..4 {
            let idx = (by + i) * stride + bx + j;
            plane[idx] = clip8(plane[idx] as i64 + (dc >> 3));
        }
    }
}

// ---------------------------------------------------------------------------
// Padded plane (1 top row + 1 left column + 8 right margin samples)
// ---------------------------------------------------------------------------

struct Plane {
    w: usize,
    h: usize,
    alloc_h: usize,
    stride: usize,
    buf: Vec<u8>, // (x,y) at (y+1)*stride + (x+1)
    top_row: Vec<u8>, // unfiltered last reconstructed row (w + 8)
    has_top: bool,
    tl: u8, // top-left corner sample for the current MB
}

impl Plane {
    fn new(w: usize, h: usize, align: usize) -> Self {
        let alloc_h = (h + align - 1) / align * align;
        // 1 left pad + w samples + up to 16 right-margin samples (last MB
        // writes x = w..w+15) + spare, so no row can wrap into the next one.
        let stride = w + 25;
        let mut buf = vec![0u8; (alloc_h + 2) * stride];
        for x in 0..stride {
            buf[x] = 127; // top row
        }
        for y in 0..(alloc_h + 2) {
            buf[y * stride] = 129; // left column
        }
        Plane { w, h, alloc_h, stride, buf, top_row: vec![127u8; w + 8], has_top: false, tl: 127 }
    }
    fn at(&self, x: isize, y: isize) -> u8 {
        if y == -1 {
            if x == -1 {
                return self.tl;
            }
            let xx = x.clamp(0, self.w as isize - 1) as usize;
            return self.top_row[xx];
        }
        let xx = x.clamp(-1, self.w as isize + 7);
        let yy = y.clamp(-1, self.alloc_h as isize - 1);
        self.buf[((yy + 1) as usize) * self.stride + (xx + 1) as usize]
    }
    fn put(&mut self, x: usize, y: usize, v: u8) {
        self.buf[(y + 1) * self.stride + (x + 1)] = v;
    }
    /// Replicate libwebp's `top_right` scratch margin for one reconstructed MB.
    /// For i4x4 MBs the first 4 rows use the top-row samples (127 on row 0);
    /// all other margin rows are zero-initialized scratch bytes.
    fn fill_right_margin(
        &mut self, mb_y: usize, x_right: usize, y0: usize, align: usize, is_i4x4: bool,
    ) {
        let top = if mb_y == 0 {
            [127u8; 4]
        } else {
            let mut t = [0u8; 4];
            for (k, v) in t.iter_mut().enumerate() {
                *v = self.at((x_right + 1 + k) as isize, y0 as isize - 1);
            }
            t
        };
        if !is_i4x4 {
            return;
        }
        // libwebp frame_dec.c: top_right[BPS] = top_right[2*BPS] =
        // top_right[3*BPS] = top_right[0] -> rows 0..3, 7, 11 get the
        // top-right samples; all other margin rows stay untouched (0).
        for y in [y0, y0 + 1, y0 + 2, y0 + 3, y0 + 7, y0 + 11] {
            if y < self.alloc_h {
                let base = (y + 1) * self.stride + x_right + 2;
                for (k, v) in top.iter().enumerate() {
                    self.buf[base + k] = *v;
                }
            }
        }
    }
    /// libwebp ReconstructRow: at the start of each MB row, the left column
    /// is initialized to 129 for all rows of that row.
    fn reset_left_col(&mut self, y0: usize, align: usize) {
        for y in y0..(y0 + align).min(self.alloc_h) {
            self.buf[(y + 1) * self.stride] = 129;
        }
    }
    /// libwebp's Copy32b left-margin rotation: after reconstructing an MB,
    /// its last column becomes the left prediction column for the next MB.
    fn commit_left_col(&mut self, x_last: usize, y0: usize, align: usize) {
        for y in y0..(y0 + align).min(self.alloc_h) {
            let row = (y + 1) * self.stride;
            self.buf[row] = self.buf[row + x_last + 1];
        }
    }
    /// Stash the last reconstructed row of a macroblock row as top samples
    /// for the next row (unfiltered, matching libwebp's `yuv_t`).
    fn commit_top_row(&mut self, y_last: usize) {
        for x in 0..self.w {
            self.top_row[x] = self.at(x as isize, y_last as isize);
        }
        for x in self.w..self.top_row.len() {
            self.top_row[x] = self.top_row[self.w - 1];
        }
        self.has_top = true;
    }
}

// ---------------------------------------------------------------------------
// In-loop deblocking filter (RFC 6386 sec 15 / libwebp dec.c + frame_dec.c)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct FStrength {
    ilevel: i32,
    limit: i32,
    hev_thresh: i32,
    inner: bool,
}

fn sclip1(v: i32) -> i32 { v.clamp(-128, 127) }
fn sclip2(v: i32) -> i32 { v.clamp(-16, 15) }
fn uclip(v: i32) -> u8 { v.clamp(0, 255) as u8 }

/// Filter one edge in `p`. (sx,sy) is the edge-normal step pointing into q;
/// (vx,vy) steps along the edge. `ex,ey` is the q0 position of the first sample.
#[allow(clippy::too_many_arguments)]
fn filter_edge(
    p: &mut Plane,
    ex: isize, ey: isize,
    sx: isize, sy: isize,
    vx: isize, vy: isize,
    count: usize,
    thresh: i32, ilevel: i32, hev_thresh: i32,
    simple: bool, inner: bool,
) {
    let t = 2 * thresh + 1;
    let get = |px: &Plane, k: isize, off: isize| -> i32 {
        px.at(ex + k * vx + off * sx, ey + k * vy + off * sy) as i32
    };
    for k in 0..count as isize {
        let p1 = get(p, k, -2);
        let p0 = get(p, k, -1);
        let q0 = get(p, k, 0);
        let q1 = get(p, k, 1);
        let d = 4 * (p0 - q0).abs() + (p1 - q1).abs();
        if simple {
            if d > t {
                continue;
            }
            let a = 3 * (q0 - p0) + sclip1(p1 - q1);
            let a1 = sclip2((a + 4) >> 3);
            let a2 = sclip2((a + 3) >> 3);
            p.put((ex + k * vx - sx) as usize, (ey + k * vy - sy) as usize, uclip(p0 + a2));
            p.put((ex + k * vx) as usize, (ey + k * vy) as usize, uclip(q0 - a1));
            continue;
        }
        let p3 = get(p, k, -4);
        let p2 = get(p, k, -3);
        let q2 = get(p, k, 2);
        let q3 = get(p, k, 3);
        if d > t
            || (p3 - p2).abs() > ilevel
            || (p2 - p1).abs() > ilevel
            || (p1 - p0).abs() > ilevel
            || (q3 - q2).abs() > ilevel
            || (q2 - q1).abs() > ilevel
            || (q1 - q0).abs() > ilevel
        {
            continue;
        }
        let hev = (p1 - p0).abs() > hev_thresh || (q1 - q0).abs() > hev_thresh;
        let put = |p: &mut Plane, off: isize, v: i32| {
            p.put((ex + k * vx + off * sx) as usize, (ey + k * vy + off * sy) as usize, uclip(v));
        };
        if hev {
            let a = 3 * (q0 - p0) + sclip1(p1 - q1);
            let a1 = sclip2((a + 4) >> 3);
            let a2 = sclip2((a + 3) >> 3);
            put(p, -1, p0 + a2);
            put(p, 0, q0 - a1);
        } else if inner {
            let a = 3 * (q0 - p0);
            let a1 = sclip2((a + 4) >> 3);
            let a2 = sclip2((a + 3) >> 3);
            let a3 = (a1 + 1) >> 1;
            put(p, -2, p1 + a3);
            put(p, -1, p0 + a2);
            put(p, 0, q0 - a1);
            put(p, 1, q1 - a3);
        } else {
            let a = sclip1(3 * (q0 - p0) + sclip1(p1 - q1));
            let a1 = (27 * a + 63) >> 7;
            let a2 = (18 * a + 63) >> 7;
            let a3 = (9 * a + 63) >> 7;
            put(p, -3, p2 + a3);
            put(p, -2, p1 + a2);
            put(p, -1, p0 + a1);
            put(p, 0, q0 - a1);
            put(p, 1, q1 - a2);
            put(p, 2, q2 - a3);
        }
    }
}

/// Apply the in-loop filter to one reconstructed macroblock in the output planes.
fn do_filter(
    mb_x: usize, mb_y: usize,
    f: &FStrength, filter_type: u32,
    y_out: &mut Plane, u_out: &mut Plane, v_out: &mut Plane,
) {
    if f.limit == 0 || filter_type == 0 {
        return;
    }
    let bx = mb_x * 16;
    let by = mb_y * 16;
    let cx = mb_x * 8;
    let cy = mb_y * 8;
    let simple = filter_type == 1;
    let inner = f.inner;
    if simple {
        if mb_x > 0 {
            filter_edge(y_out, bx as isize, by as isize, 1, 0, 0, 1, 16,
                f.limit + 4, 0, 0, true, false);
        }
        if inner {
            for k in (1..4).rev() {
                filter_edge(y_out, bx as isize + 4 * k, by as isize, 1, 0, 0, 1, 16,
                    f.limit, 0, 0, true, true);
            }
        }
        if mb_y > 0 {
            filter_edge(y_out, bx as isize, by as isize, 0, 1, 1, 0, 16,
                f.limit + 4, 0, 0, true, false);
        }
        if inner {
            for k in (1..4).rev() {
                filter_edge(y_out, bx as isize, by as isize + 4 * k, 0, 1, 1, 0, 16,
                    f.limit, 0, 0, true, true);
            }
        }
    } else {
        let il = f.ilevel;
        let hv = f.hev_thresh;
        if mb_x > 0 {
            filter_edge(y_out, bx as isize, by as isize, 1, 0, 0, 1, 16,
                f.limit + 4, il, hv, false, false);
            filter_edge(u_out, cx as isize, cy as isize, 1, 0, 0, 1, 8,
                f.limit + 4, il, hv, false, false);
            filter_edge(v_out, cx as isize, cy as isize, 1, 0, 0, 1, 8,
                f.limit + 4, il, hv, false, false);
        }
        if inner {
            for k in (1..4).rev() {
                filter_edge(y_out, bx as isize + 4 * k, by as isize, 1, 0, 0, 1, 16,
                    f.limit, il, hv, false, true);
            }
            filter_edge(u_out, cx as isize + 4, cy as isize, 1, 0, 0, 1, 8,
                f.limit, il, hv, false, true);
            filter_edge(v_out, cx as isize + 4, cy as isize, 1, 0, 0, 1, 8,
                f.limit, il, hv, false, true);
        }
        if mb_y > 0 {
            filter_edge(y_out, bx as isize, by as isize, 0, 1, 1, 0, 16,
                f.limit + 4, il, hv, false, false);
            filter_edge(u_out, cx as isize, cy as isize, 0, 1, 1, 0, 8,
                f.limit + 4, il, hv, false, false);
            filter_edge(v_out, cx as isize, cy as isize, 0, 1, 1, 0, 8,
                f.limit + 4, il, hv, false, false);
        }
        if inner {
            for k in (1..4).rev() {
                filter_edge(y_out, bx as isize, by as isize + 4 * k, 0, 1, 1, 0, 16,
                    f.limit, il, hv, false, true);
            }
            filter_edge(u_out, cx as isize, cy as isize + 4, 0, 1, 1, 0, 8,
                f.limit, il, hv, false, true);
            filter_edge(v_out, cx as isize, cy as isize + 4, 0, 1, 1, 0, 8,
                f.limit, il, hv, false, true);
        }
    }
}

fn avg3(a: i32, b: i32, c: i32) -> u8 {
    ((a + 2 * b + c + 2) >> 2) as u8
}
fn avg2(a: i32, b: i32) -> u8 {
    ((a + b + 1) >> 1) as u8
}

/// 16x16 luma prediction at (mx*16, my*16).
fn predict16(p: &Plane, mx: usize, my: usize, mode: u8, out: &mut [u8; 256]) {
    let bx = mx * 16;
    let by = my * 16;
    let has_top = my > 0;
    let has_left = mx > 0;
    match mode {
        VE_PRED => {
            for y in 0..16 {
                for x in 0..16 {
                    out[y * 16 + x] = p.at(bx as isize + x as isize, by as isize - 1);
                }
            }
        }
        HE_PRED => {
            for y in 0..16 {
                for x in 0..16 {
                    out[y * 16 + x] = p.at(bx as isize - 1, by as isize + y as isize);
                }
            }
        }
        TM_PRED => {
            for y in 0..16 {
                for x in 0..16 {
                    let t = p.at(bx as isize + x as isize, by as isize - 1) as i32;
                    let l = p.at(bx as isize - 1, by as isize + y as isize) as i32;
                    let tl = p.at(bx as isize - 1, by as isize - 1) as i32;
                    out[y * 16 + x] = clip8((t + l - tl) as i64);
                }
            }
        }
        _ => {
            let val = match (has_top, has_left) {
                (false, false) => 0x80,
                (true, false) => {
                    let mut s = 8i32;
                    for x in 0..16 { s += p.at(bx as isize + x as isize, by as isize - 1) as i32; }
                    (s >> 4) as u8
                }
                (false, true) => {
                    let mut s = 8i32;
                    for y in 0..16 { s += p.at(bx as isize - 1, by as isize + y as isize) as i32; }
                    (s >> 4) as u8
                }
                (true, true) => {
                    let mut s = 16i32;
                    for x in 0..16 { s += p.at(bx as isize + x as isize, by as isize - 1) as i32; }
                    for y in 0..16 { s += p.at(bx as isize - 1, by as isize + y as isize) as i32; }
                    (s >> 5) as u8
                }
            };
            for v in out.iter_mut() { *v = val; }
        }
    }
}

/// 8x8 chroma prediction at (mx*8, my*8).
fn predict8(p: &Plane, mx: usize, my: usize, mode: u8, out: &mut [u8; 64]) {
    let bx = mx * 8;
    let by = my * 8;
    let has_top = my > 0;
    let has_left = mx > 0;
    match mode {
        VE_PRED => {
            for y in 0..8 {
                for x in 0..8 {
                    out[y * 8 + x] = p.at(bx as isize + x as isize, by as isize - 1);
                }
            }
        }
        HE_PRED => {
            for y in 0..8 {
                for x in 0..8 {
                    out[y * 8 + x] = p.at(bx as isize - 1, by as isize + y as isize);
                }
            }
        }
        TM_PRED => {
            for y in 0..8 {
                for x in 0..8 {
                    let t = p.at(bx as isize + x as isize, by as isize - 1) as i32;
                    let l = p.at(bx as isize - 1, by as isize + y as isize) as i32;
                    let tl = p.at(bx as isize - 1, by as isize - 1) as i32;
                    out[y * 8 + x] = clip8((t + l - tl) as i64);
                }
            }
        }
        _ => {
            let val = match (has_top, has_left) {
                (false, false) => 0x80,
                (true, false) => {
                    let mut s = 4i32;
                    for x in 0..8 { s += p.at(bx as isize + x as isize, by as isize - 1) as i32; }
                    (s >> 3) as u8
                }
                (false, true) => {
                    let mut s = 4i32;
                    for y in 0..8 { s += p.at(bx as isize - 1, by as isize + y as isize) as i32; }
                    (s >> 3) as u8
                }
                (true, true) => {
                    let mut s = 8i32;
                    for x in 0..8 { s += p.at(bx as isize + x as isize, by as isize - 1) as i32; }
                    for y in 0..8 { s += p.at(bx as isize - 1, by as isize + y as isize) as i32; }
                    (s >> 4) as u8
                }
            };
            for v in out.iter_mut() { *v = val; }
        }
    }
}

/// 4x4 luma prediction at absolute plane coords (x, y).
fn predict4(p: &Plane, x: usize, y: usize, mode: u8, out: &mut [u8; 16]) {
    let xi = x as isize;
    let yi = y as isize;
    let at = |dx: isize, dy: isize| p.at(xi + dx, yi + dy) as i32;
    let set = |o: &mut [u8; 16], dx: usize, dy: usize, v: u8| o[dy * 4 + dx] = v;
    match mode {
        B_DC => {
            let mut s = 4i32;
            for i in 0..4 { s += at(i as isize, -1) + at(-1, i as isize); }
            let v = (s >> 3) as u8;
            for b in out.iter_mut() { *b = v; }
        }
        B_TM => {
            for dy in 0..4 {
                for dx in 0..4 {
                    set(out, dx, dy, clip8((at(dx as isize, -1) + at(-1, dy as isize) - at(-1, -1)) as i64));
                }
            }
        }
        B_VE => {
            let vals = [
                avg3(at(-1, -1), at(0, -1), at(1, -1)),
                avg3(at(0, -1), at(1, -1), at(2, -1)),
                avg3(at(1, -1), at(2, -1), at(3, -1)),
                avg3(at(2, -1), at(3, -1), at(4, -1)),
            ];
            for dy in 0..4 {
                for dx in 0..4 { set(out, dx, dy, vals[dx]); }
            }
        }
        B_HE => {
            let a = at(-1, -1);
            let b = at(-1, 0);
            let c = at(-1, 1);
            let d = at(-1, 2);
            let e = at(-1, 3);
            let vals = [avg3(a, b, c), avg3(b, c, d), avg3(c, d, e), avg3(d, e, e)];
            for dy in 0..4 {
                for dx in 0..4 { set(out, dx, dy, vals[dy]); }
            }
        }
        B_RD => {
            let i = at(-1, 0); let j = at(-1, 1); let k = at(-1, 2); let l = at(-1, 3);
            let x = at(-1, -1);
            let a = at(0, -1); let b = at(1, -1); let c = at(2, -1); let d = at(3, -1);
            set(out, 0, 3, avg3(j, k, l));
            set(out, 1, 3, avg3(i, j, k)); set(out, 0, 2, avg3(i, j, k));
            set(out, 2, 3, avg3(x, i, j)); set(out, 1, 2, avg3(x, i, j)); set(out, 0, 1, avg3(x, i, j));
            set(out, 3, 3, avg3(a, x, i)); set(out, 2, 2, avg3(a, x, i)); set(out, 1, 1, avg3(a, x, i)); set(out, 0, 0, avg3(a, x, i));
            set(out, 3, 2, avg3(b, a, x)); set(out, 2, 1, avg3(b, a, x)); set(out, 1, 0, avg3(b, a, x));
            set(out, 3, 1, avg3(c, b, a)); set(out, 2, 0, avg3(c, b, a));
            set(out, 3, 0, avg3(d, c, b));
        }
        B_LD => {
            let a = at(0, -1); let b = at(1, -1); let c = at(2, -1); let d = at(3, -1);
            let e = at(4, -1); let f = at(5, -1); let g = at(6, -1); let h = at(7, -1);
            set(out, 0, 0, avg3(a, b, c));
            set(out, 1, 0, avg3(b, c, d)); set(out, 0, 1, avg3(b, c, d));
            set(out, 2, 0, avg3(c, d, e)); set(out, 1, 1, avg3(c, d, e)); set(out, 0, 2, avg3(c, d, e));
            set(out, 3, 0, avg3(d, e, f)); set(out, 2, 1, avg3(d, e, f)); set(out, 1, 2, avg3(d, e, f)); set(out, 0, 3, avg3(d, e, f));
            set(out, 3, 1, avg3(e, f, g)); set(out, 2, 2, avg3(e, f, g)); set(out, 1, 3, avg3(e, f, g));
            set(out, 3, 2, avg3(f, g, h)); set(out, 2, 3, avg3(f, g, h));
            set(out, 3, 3, avg3(g, h, h));
        }
        B_VR => {
            let i = at(-1, 0); let j = at(-1, 1); let k = at(-1, 2);
            let x = at(-1, -1);
            let a = at(0, -1); let b = at(1, -1); let c = at(2, -1); let d = at(3, -1);
            set(out, 0, 0, avg2(x, a)); set(out, 1, 2, avg2(x, a));
            set(out, 1, 0, avg2(a, b)); set(out, 2, 2, avg2(a, b));
            set(out, 2, 0, avg2(b, c)); set(out, 3, 2, avg2(b, c));
            set(out, 3, 0, avg2(c, d));
            set(out, 0, 3, avg3(k, j, i));
            set(out, 0, 2, avg3(j, i, x));
            set(out, 0, 1, avg3(i, x, a)); set(out, 1, 3, avg3(i, x, a));
            set(out, 1, 1, avg3(x, a, b)); set(out, 2, 3, avg3(x, a, b));
            set(out, 2, 1, avg3(a, b, c)); set(out, 3, 3, avg3(a, b, c));
            set(out, 3, 1, avg3(b, c, d));
        }
        B_VL => {
            let a = at(0, -1); let b = at(1, -1); let c = at(2, -1); let d = at(3, -1);
            let e = at(4, -1); let f = at(5, -1); let g = at(6, -1); let h = at(7, -1);
            set(out, 0, 0, avg2(a, b));
            set(out, 1, 0, avg2(b, c)); set(out, 0, 2, avg2(b, c));
            set(out, 2, 0, avg2(c, d)); set(out, 1, 2, avg2(c, d));
            set(out, 3, 0, avg2(d, e)); set(out, 2, 2, avg2(d, e));
            set(out, 0, 1, avg3(a, b, c));
            set(out, 1, 1, avg3(b, c, d)); set(out, 0, 3, avg3(b, c, d));
            set(out, 2, 1, avg3(c, d, e)); set(out, 1, 3, avg3(c, d, e));
            set(out, 3, 1, avg3(d, e, f)); set(out, 2, 3, avg3(d, e, f));
            set(out, 3, 2, avg3(e, f, g));
            set(out, 3, 3, avg3(f, g, h));
        }
        B_HU => {
            let i = at(-1, 0); let j = at(-1, 1); let k = at(-1, 2); let l = at(-1, 3);
            set(out, 0, 0, avg2(i, j));
            set(out, 2, 0, avg2(j, k)); set(out, 0, 1, avg2(j, k));
            set(out, 2, 1, avg2(k, l)); set(out, 0, 2, avg2(k, l));
            set(out, 1, 0, avg3(i, j, k));
            set(out, 3, 0, avg3(j, k, l)); set(out, 1, 1, avg3(j, k, l));
            set(out, 3, 1, avg3(k, l, l)); set(out, 1, 2, avg3(k, l, l));
            set(out, 3, 2, l as u8); set(out, 2, 2, l as u8); set(out, 0, 3, l as u8);
            set(out, 1, 3, l as u8); set(out, 2, 3, l as u8); set(out, 3, 3, l as u8);
        }
        B_HD => {
            let i = at(-1, 0); let j = at(-1, 1); let k = at(-1, 2); let l = at(-1, 3);
            let x = at(-1, -1);
            let a = at(0, -1); let b = at(1, -1); let c = at(2, -1);
            set(out, 0, 0, avg2(i, x)); set(out, 2, 1, avg2(i, x));
            set(out, 0, 1, avg2(j, i)); set(out, 2, 2, avg2(j, i));
            set(out, 0, 2, avg2(k, j)); set(out, 2, 3, avg2(k, j));
            set(out, 0, 3, avg2(l, k));
            set(out, 3, 0, avg3(a, b, c));
            set(out, 2, 0, avg3(x, a, b));
            set(out, 1, 0, avg3(i, x, a)); set(out, 3, 1, avg3(i, x, a));
            set(out, 1, 1, avg3(j, i, x)); set(out, 3, 2, avg3(j, i, x));
            set(out, 1, 2, avg3(k, j, i)); set(out, 3, 3, avg3(k, j, i));
            set(out, 1, 3, avg3(l, k, j));
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Macroblock mode parsing (RFC 6386 sec 11 / libwebp tree_dec.c)
// ---------------------------------------------------------------------------

struct MbInfo {
    segment: usize,
    skip: bool,
    is_i4x4: bool,
    y_mode: u8,
    uv_mode: u8,
    imodes: [u8; 16],
}

fn parse_mode_row(
    br: &mut BoolReader,
    mb_w: usize,
    seg_proba: &[u8; 3],
    update_map: bool,
    use_skip: bool,
    skip_p: u8,
    top_bmode: &mut [u8],
    left_bmode: &mut [u8; 4],
) -> Option<Vec<MbInfo>> {
    let mut row = Vec::with_capacity(mb_w);
    for mb_x in 0..mb_w {
        let segment = if update_map {
            if br.get_bit(seg_proba[0])? == 0 {
                br.get_bit(seg_proba[1])? as usize
            } else {
                br.get_bit(seg_proba[2])? as usize + 2
            }
        } else {
            0
        };
        let skip = use_skip && br.get_bit(skip_p)? == 1;
        let is_i4x4 = br.get_bit(145)? == 0;
        let mut y_mode = DC_PRED;
        let mut imodes = [B_DC; 16];
        if !is_i4x4 {
            y_mode = if br.get_bit(156)? == 1 {
                if br.get_bit(128)? == 1 { TM_PRED } else { HE_PRED }
            } else if br.get_bit(163)? == 1 {
                VE_PRED
            } else {
                DC_PRED
            };
            for k in 0..4 {
                top_bmode[mb_x * 4 + k] = y_mode;
                left_bmode[k] = y_mode;
            }
            imodes[0] = y_mode;
        } else {
            for y in 0..4 {
                let mut ymode = left_bmode[y];
                for x in 0..4 {
                    let prob = &B_MODES_PROBA[top_bmode[mb_x * 4 + x] as usize][ymode as usize];
                    ymode = if br.get_bit(prob[0])? == 0 { B_DC }
                        else if br.get_bit(prob[1])? == 0 { B_TM }
                        else if br.get_bit(prob[2])? == 0 { B_VE }
                        else if br.get_bit(prob[3])? == 0 {
                            if br.get_bit(prob[4])? == 0 { B_HE }
                            else if br.get_bit(prob[5])? == 0 { B_RD }
                            else { B_VR }
                        } else {
                            if br.get_bit(prob[6])? == 0 { B_LD }
                            else if br.get_bit(prob[7])? == 0 { B_VL }
                            else if br.get_bit(prob[8])? == 0 { B_HD }
                            else { B_HU }
                        };
                    top_bmode[mb_x * 4 + x] = ymode;
                    imodes[y * 4 + x] = ymode;
                }
                left_bmode[y] = ymode;
            }
        }
        let uv_mode = if br.get_bit(142)? == 0 { DC_PRED }
            else if br.get_bit(114)? == 0 { VE_PRED }
            else if br.get_bit(183)? == 1 { TM_PRED }
            else { HE_PRED };
        row.push(MbInfo { segment, skip, is_i4x4, y_mode, uv_mode, imodes });
    }
    Some(row)
}

// ---------------------------------------------------------------------------
// Main VP8 keyframe decode
// ---------------------------------------------------------------------------

pub fn decode_vp8_keyframe(data: &[u8]) -> Option<RgbImage> {
    if data.len() < 10 || (data[0] & 1) != 0 {
        return None; // not a keyframe
    }
    let bits = data[0] as u32 | (data[1] as u32) << 8 | (data[2] as u32) << 16;
    if ((bits >> 1) & 7) > 3 || ((bits >> 4) & 1) == 0 {
        return None;
    }
    let part_len = (bits >> 5) as usize;
    if data[3..6] != [0x9d, 0x01, 0x2a] || 10 + part_len > data.len() {
        return None;
    }
    let w = (((data[7] as usize) << 8) | data[6] as usize) & 0x3fff;
    let h = (((data[9] as usize) << 8) | data[8] as usize) & 0x3fff;
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        return None;
    }
    let mb_w = (w + 15) / 16;
    let mb_h = (h + 15) / 16;
    let mut hbr = BoolReader::new(&data[10..10 + part_len])?;
    let _colorspace = hbr.get()?;
    let _clamp_type = hbr.get()?;

    // Segment header (9.3)
    let use_segment = hbr.get()? == 1;
    let mut update_map = false;
    let mut absolute_delta = true;
    let mut seg_quant = [0i32; 4];
    let mut seg_filter = [0i32; 4];
    let mut seg_proba = [255u8; 3];
    if use_segment {
        update_map = hbr.get()? == 1;
        if hbr.get()? == 1 {
            absolute_delta = hbr.get()? == 1;
            for s in 0..4 {
                seg_quant[s] = if hbr.get()? == 1 { hbr.get_signed_value(7)? } else { 0 };
            }
            for s in 0..4 {
                seg_filter[s] = if hbr.get()? == 1 { hbr.get_signed_value(6)? } else { 0 };
            }
        }
        if update_map {
            for s in 0..3 {
                seg_proba[s] = if hbr.get()? == 1 { hbr.get_value(8)? as u8 } else { 255 };
            }
        }
    }

    // Filter header (9.4)
    let simple = hbr.get()?;
    let filt_level = hbr.get_value(6)? as i32;
    let sharpness = hbr.get_value(3)? as i32;
    let use_lf_delta = hbr.get()? == 1;
    let mut ref_lf_delta = [0i32; 4];
    let mut mode_lf_delta = [0i32; 4];
    if use_lf_delta && hbr.get()? == 1 {
        for d in &mut ref_lf_delta {
            if hbr.get()? == 1 { *d = hbr.get_signed_value(6)?; }
        }
        for d in &mut mode_lf_delta {
            if hbr.get()? == 1 { *d = hbr.get_signed_value(6)?; }
        }
    }
    let filter_type = if filt_level == 0 { 0 } else if simple == 1 { 1 } else { 2 };

    // PrecomputeFilterStrengths (libwebp frame_dec.c)
    let mut fstrengths = [[FStrength { ilevel: 0, limit: 0, hev_thresh: 0, inner: false }; 2]; 4];
    for s in 0..4 {
        let base_level = if use_segment {
            seg_filter[s] + if absolute_delta { 0 } else { filt_level }
        } else {
            filt_level
        };
        for i4x4 in 0..2 {
            let mut level = base_level;
            if use_lf_delta {
                level += ref_lf_delta[0];
                if i4x4 == 1 { level += mode_lf_delta[0]; }
            }
            level = level.clamp(0, 63);
            if level > 0 {
                let mut ilevel = level;
                if sharpness > 0 {
                    ilevel >>= if sharpness > 4 { 2 } else { 1 };
                    if ilevel > 9 - sharpness { ilevel = 9 - sharpness; }
                }
                if ilevel < 1 { ilevel = 1; }
                let hev_thresh = if level >= 40 { 2 } else if level >= 15 { 1 } else { 0 };
                fstrengths[s][i4x4] = FStrength {
                    ilevel, limit: 2 * level + ilevel, hev_thresh, inner: i4x4 == 1,
                };
            }
        }
    }

    // Token partitions (9.5)
    let nparts = 1usize << hbr.get_value(2)?;
    let part_start = 10 + part_len;
    if part_start + (nparts - 1) * 3 > data.len() {
        return None;
    }
    let mut part_slices: Vec<&[u8]> = Vec::with_capacity(nparts);
    let mut cur = part_start + (nparts - 1) * 3;
    for p in 0..(nparts - 1) {
        let off = part_start + p * 3;
        let sz = data[off] as usize | (data[off + 1] as usize) << 8 | (data[off + 2] as usize) << 16;
        let sz = sz.min(data.len() - cur);
        part_slices.push(&data[cur..cur + sz]);
        cur += sz;
    }
    part_slices.push(&data[cur..]);

    // Quantizer (9.6 / 14.1)
    let base_q0 = hbr.get_value(7)? as i32;
    let dqy1_dc = if hbr.get()? == 1 { hbr.get_signed_value(4)? } else { 0 };
    let dqy2_dc = if hbr.get()? == 1 { hbr.get_signed_value(4)? } else { 0 };
    let dqy2_ac = if hbr.get()? == 1 { hbr.get_signed_value(4)? } else { 0 };
    let dquv_dc = if hbr.get()? == 1 { hbr.get_signed_value(4)? } else { 0 };
    let dquv_ac = if hbr.get()? == 1 { hbr.get_signed_value(4)? } else { 0 };
    let mut dqm = [QuantMatrix { y1: [0; 2], y2: [0; 2], uv: [0; 2] }; 4];
    for s in 0..4 {
        let q = if use_segment {
            let v = seg_quant[s];
            if absolute_delta { v } else { v + base_q0 }
        } else {
            if s > 0 { dqm[s] = dqm[0]; continue; }
            base_q0
        };
        dqm[s].y1[0] = DC_TABLE[clip_q(q + dqy1_dc, 127)] as i32;
        dqm[s].y1[1] = AC_TABLE[clip_q(q, 127)] as i32;
        dqm[s].y2[0] = DC_TABLE[clip_q(q + dqy2_dc, 127)] as i32 * 2;
        dqm[s].y2[1] = ((AC_TABLE[clip_q(q + dqy2_ac, 127)] as i32 * 101581) >> 16).max(8);
        dqm[s].uv[0] = DC_TABLE[clip_q(q + dquv_dc, 117)] as i32;
        dqm[s].uv[1] = AC_TABLE[clip_q(q + dquv_ac, 127)] as i32;
    }

    let _refresh_entropy = hbr.get()?;
    // Coeff probability updates (13.3)
    let mut proba = COEFFS_PROBA0;
    for t in 0..4 {
        for b in 0..8 {
            for c in 0..3 {
                for p in 0..11 {
                    if hbr.get_bit(COEFFS_UPDATE_PROBA[t][b][c][p])? == 1 {
                        proba[t][b][c][p] = hbr.get_value(8)? as u8;
                    }
                }
            }
        }
    }
    let use_skip = hbr.get()? == 1;
    let skip_p = if use_skip { hbr.get_value(8)? as u8 } else { 0 };
    let mut token_brs: Vec<BoolReader> = part_slices.iter().map(|s| BoolReader::new(s)).collect::<Option<Vec<_>>>()?;
    if token_brs.is_empty() {
        return None;
    }

    let cw = (w + 1) / 2;
    let ch = (h + 1) / 2;
    let mut y_plane = Plane::new(w, h, 16);
    let mut u_plane = Plane::new(cw, ch, 8);
    let mut v_plane = Plane::new(cw, ch, 8);
    let mut y_out = Plane::new(w, h, 16);
    let mut u_out = Plane::new(cw, ch, 8);
    let mut v_out = Plane::new(cw, ch, 8);

    let mut top_bmode = vec![B_DC; mb_w * 4];
    let mut left_bmode = [B_DC; 4];
    // Non-zero coefficient contexts, per libwebp VP8MB (4bit luma + 4bit chroma)
    let mut top_nz = vec![0u8; mb_w];
    let mut left_nz = 0u8;
    let mut top_nz_dc = vec![0u8; mb_w];
    let mut left_nz_dc = 0u8;
    for mb_y in 0..mb_h {
        left_bmode = [B_DC; 4];
        let row = parse_mode_row(
            &mut hbr, mb_w, &seg_proba, update_map,
            use_skip, skip_p, &mut top_bmode, &mut left_bmode,
        )?;
        left_nz = 0;
        left_nz_dc = 0;
        y_plane.reset_left_col(mb_y * 16, 16);
        u_plane.reset_left_col(mb_y * 8, 8);
        v_plane.reset_left_col(mb_y * 8, 8);
        for mb_x in 0..mb_w {
            let mb = &row[mb_x];
            let tbr = &mut token_brs[mb_y & (nparts - 1)];
            let q = &dqm[mb.segment];
            let mut coeffs = [0i32; 384];
            let mut non_zero_y = 0u32;
            let mut non_zero_uv = 0u32;

            if mb.skip {
                top_nz[mb_x] = 0;
                left_nz = 0;
                if !mb.is_i4x4 {
                    top_nz_dc[mb_x] = 0;
                    left_nz_dc = 0;
                }
            } else {
            // ParseResiduals (libwebp vp8_dec.c)
            let mut first = 0usize;
            let mut ac_proba = &proba[3];
            if !mb.is_i4x4 {
                let dc_ctx = (top_nz_dc[mb_x] >> 4) as usize + (left_nz_dc >> 4) as usize;
                let mut dc = [0i32; 16];
                let nz = get_coeffs(tbr, &proba[1], dc_ctx, q.y2, 0, &mut dc)?;
                top_nz_dc[mb_x] = u8::from(nz > 0) << 4;
                left_nz_dc = u8::from(nz > 0) << 4;
                if nz > 1 {
                    transform_wht(&dc, &mut coeffs[..256]);
                } else {
                    let dc0 = (dc[0] + 3) >> 3;
                    for i in 0..16 {
                        coeffs[(i / 4) * 64 + (i % 4) * 16] = dc0;
                    }
                }
                first = 1;
                ac_proba = &proba[0];
            } else {
                ac_proba = &proba[3];
            }

            let mut tnz = top_nz[mb_x] & 0x0f;
            let mut lnz = left_nz & 0x0f;
            for by in 0..4 {
                let mut l = (lnz & 1) as usize;
                let mut nz_coeffs = 0u32;
                for bx in 0..4 {
                    let ctx = l + (tnz & 1) as usize;
                    let nz = get_coeffs(tbr, ac_proba, ctx, q.y1, first, &mut coeffs[(by * 4 + bx) * 16..][..16])?;
                    l = usize::from(nz > first);
                    tnz = (tnz >> 1) | ((l as u8) << 7);
                    nz_coeffs = nz_code_bits(nz_coeffs, nz, coeffs[(by * 4 + bx) * 16] != 0);
                }
                tnz >>= 4;
                lnz = (lnz >> 1) | ((l as u8) << 7);
                non_zero_y = (non_zero_y << 8) | nz_coeffs;
            }
            let mut out_t_nz = tnz;
            let mut out_l_nz = lnz >> 4;

            non_zero_uv = 0u32;
            for ch in (0..4).step_by(2) {
                let mut nz_coeffs = 0u32;
                tnz = top_nz[mb_x] >> (4 + ch);
                lnz = left_nz >> (4 + ch);
                for by in 0..2 {
                    let mut l = (lnz & 1) as usize;
                    for bx in 0..2 {
                        let ctx = l + (tnz & 1) as usize;
                        let idx = 256 + (ch / 2) * 64 + (by * 2 + bx) * 16;
                        let nz = get_coeffs(tbr, &proba[2], ctx, q.uv, 0, &mut coeffs[idx..idx + 16])?;
                        l = usize::from(nz > 0);
                        tnz = (tnz >> 1) | ((l as u8) << 3);
                        nz_coeffs = nz_code_bits(nz_coeffs, nz, coeffs[idx] != 0);
                    }
                    tnz >>= 2;
                    lnz = (lnz >> 1) | ((l as u8) << 5);
                }
                non_zero_uv |= nz_coeffs << (4 * ch);
                out_t_nz |= (tnz << 4) << ch;
                out_l_nz |= (lnz & 0xf0) << ch;
            }
            top_nz[mb_x] = out_t_nz;
            left_nz = out_l_nz;
            }
            // ---- Reconstruct ----
            let bx0 = mb_x * 16;
            let by0 = mb_y * 16;
            y_plane.tl = if mb_y == 0 { 127 } else if mb_x == 0 { 129 }
                else { y_plane.top_row[bx0 - 1] };
            u_plane.tl = if mb_y == 0 { 127 } else if mb_x == 0 { 129 }
                else { u_plane.top_row[mb_x * 8 - 1] };
            v_plane.tl = u_plane.tl;
            y_plane.fill_right_margin(mb_y, bx0 + 15, by0, 16, mb.is_i4x4);
            if !mb.is_i4x4 {
                let mut pred = [0u8; 256];
                predict16(&y_plane, mb_x, mb_y, mb.y_mode, &mut pred);
                for y in 0..16 {
                    for x in 0..16 {
                        y_plane.put(bx0 + x, by0 + y, pred[y * 16 + x]);
                    }
                }
            }
            for by in 0..4 {
                for bx in 0..4 {
                    let px = bx0 + bx * 4 + 1;
                    let py = by0 + by * 4 + 1;
                    if mb.is_i4x4 {
                        let mut pred = [0u8; 16];
                        predict4(&y_plane, bx0 + bx * 4, by0 + by * 4,
                            mb.imodes[by * 4 + bx], &mut pred);
                        for i in 0..4 {
                            for j in 0..4 {
                                y_plane.put(bx0 + bx * 4 + j, by0 + by * 4 + i, pred[i * 4 + j]);
                            }
                        }
                    }
                    let c = &coeffs[(by * 4 + bx) * 16..][..16];
                    if c.iter().any(|&v| v != 0) {
                        if c[1..].iter().all(|&v| v == 0) {
                            transform_dc(c, &mut y_plane.buf, y_plane.stride, px, py);
                        } else {
                            transform_one(c, &mut y_plane.buf, y_plane.stride, px, py);
                        }
                    }
                }
            }

            // Chroma (8x8 each)
            let ucx = mb_x * 8;
            let ucy = mb_y * 8;
            for (plane_idx, plane) in [&mut u_plane, &mut v_plane].iter_mut().enumerate() {
                let mut pred = [0u8; 64];
                predict8(plane, mb_x, mb_y, mb.uv_mode, &mut pred);
                for y in 0..8 {
                    for x in 0..8 {
                        plane.put(ucx + x, ucy + y, pred[y * 8 + x]);
                    }
                }
                for by in 0..2 {
                    for bx in 0..2 {
                        let idx = 256 + plane_idx * 64 + (by * 2 + bx) * 16;
                        let c = &coeffs[idx..idx + 16];
                        if c.iter().any(|&v| v != 0) {
                            let px = ucx + bx * 4 + 1;
                            let py = ucy + by * 4 + 1;
                            if c[1..].iter().all(|&v| v == 0) {
                                transform_dc(c, &mut plane.buf, plane.stride, px, py);
                            } else {
                                transform_one(c, &mut plane.buf, plane.stride, px, py);
                            }
                        }
                    }
                }
            }
            u_plane.fill_right_margin(mb_y, ucx + 7, ucy, 8, mb.is_i4x4);
            v_plane.fill_right_margin(mb_y, ucx + 7, ucy, 8, mb.is_i4x4);
            y_plane.commit_left_col(bx0 + 15, by0, 16);
            u_plane.commit_left_col(ucx + 7, ucy, 8);
            v_plane.commit_left_col(ucx + 7, ucy, 8);

            // Copy unfiltered reconstruction into the filter/output cache, then
            // deblock. Prediction always reads `*_plane` (unfiltered), while the
            // filter reads/writes `*_out` (libwebp cache_y/u/v).
            if filter_type > 0 {
                for y in 0..16 {
                    for x in 0..16 {
                        y_out.put(bx0 + x, by0 + y, y_plane.at((bx0 + x) as isize, (by0 + y) as isize));
                    }
                }
                for y in 0..8 {
                    for x in 0..8 {
                        u_out.put(ucx + x, ucy + y, u_plane.at((ucx + x) as isize, (ucy + y) as isize));
                        v_out.put(ucx + x, ucy + y, v_plane.at((ucx + x) as isize, (ucy + y) as isize));
                    }
                }
                let mut f = fstrengths[mb.segment][usize::from(mb.is_i4x4)];
                f.inner |= !mb.skip;
                do_filter(mb_x, mb_y, &f, filter_type, &mut y_out, &mut u_out, &mut v_out);
                y_out.commit_left_col(bx0 + 15, by0, 16);
                u_out.commit_left_col(ucx + 7, ucy, 8);
                v_out.commit_left_col(ucx + 7, ucy, 8);
            }
        }
        if mb_y + 1 < mb_h {
            y_plane.commit_top_row((mb_y + 1) * 16 - 1);
            u_plane.commit_top_row((mb_y + 1) * 8 - 1);
            v_plane.commit_top_row((mb_y + 1) * 8 - 1);
        }
    }

    let (fy, fu, fv) = if filter_type > 0 {
        (&y_out, &u_out, &v_out)
    } else {
        (&y_plane, &u_plane, &v_plane)
    };
    // YUV (BT.601 limited range) -> RGB, bit-exact with libwebp VP8YuvToRgb
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let yy = fy.at(x as isize, y as isize) as i32;
            let uu = fu.at((x / 2) as isize, (y / 2) as isize) as i32;
            let vv = fv.at((x / 2) as isize, (y / 2) as isize) as i32;
            let my = (yy * 19077) >> 8;
            let r = ((my + (vv * 26149 >> 8) - 14234) >> 6).clamp(0, 255) as u8;
            let g = ((my - (uu * 6419 >> 8) - (vv * 13320 >> 8) + 8708) >> 6).clamp(0, 255) as u8;
            let b = ((my + (uu * 33050 >> 8) - 17685) >> 6).clamp(0, 255) as u8;
            rgb.push(r);
            rgb.push(g);
            rgb.push(b);
        }
    }
    Some(RgbImage { w: w as u32, h: h as u32, rgb })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vp8_file_diag() {
        let only = std::env::var("VP8_FILE").unwrap_or_default();
        for name in ["tiny_grad.webp", "tiny_4q.webp", "lossy.webp", "lossy_alpha.webp"] {
            if !only.is_empty() && only != name { continue; }
            let path = format!("demo/webp_test/{}", name);
            let Ok(d) = std::fs::read(&path) else { continue };
            let mut p = 12usize;
            let mut payload = None;
            while p + 8 <= d.len() {
                let tag = &d[p..p + 4];
                let sz = u32::from_le_bytes([d[p + 4], d[p + 5], d[p + 6], d[p + 7]]) as usize;
                if tag == b"VP8 " {
                    payload = Some(&d[p + 8..p + 8 + sz]);
                    break;
                }
                p += 8 + sz + (sz & 1);
            }
            eprintln!("=== {} ===", name);
            let _ = decode_vp8_keyframe(payload.unwrap());
        }
    }
}
