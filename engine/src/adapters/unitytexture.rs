//! Pixels of a Unity Texture2D (UnityPy's Texture2DConverter.parse_image_data), the same as Python gets them: DXT and BC
//! blocks as Pillow's BcnDecode.c unpacks them, plain formats as its Unpack.c does. Crunched textures are unpacked by
//! the `texture2ddecoder` library. A format not listed here goes to the Python engine.
use super::CANT_READ;
use crate::pictures::picture::{Image, Mode};

type Result<T> = std::result::Result<T, String>;

const ALPHA8: i64 = 1;
const ARGB4444: i64 = 2;
const RGB24: i64 = 3;
pub const RGBA32: i64 = 4;
const ARGB32: i64 = 5;
const RGB565: i64 = 7;
const BGR24: i64 = 8;
const DXT1: i64 = 10;
const DXT3: i64 = 11;
const DXT5: i64 = 12;
const RGBA4444: i64 = 13;
const BGRA32: i64 = 14;
const BC7: i64 = 25;
const BC4: i64 = 26;
const BC5: i64 = 27;
const DXT1_CRUNCHED: i64 = 28;
const DXT5_CRUNCHED: i64 = 29;
const R8: i64 = 63;
const PVRTC_RGB2: i64 = 30;
const PVRTC_RGBA2: i64 = 31;
const PVRTC_RGB4: i64 = 32;
const PVRTC_RGBA4: i64 = 33;
const ETC_RGB4: i64 = 34;
const ETC2_RGB: i64 = 45;
const ETC2_RGBA1: i64 = 46;
const ETC2_RGBA8: i64 = 47;
const ETC_RGB4_3DS: i64 = 60;
const ETC_RGBA8_3DS: i64 = 61;
const ARGB_FLOAT: i64 = 6;
const R16: i64 = 9;
const R_HALF: i64 = 15;
const RG_HALF: i64 = 16;
const RGBA_HALF: i64 = 17;
const R_FLOAT: i64 = 18;
const RG_FLOAT: i64 = 19;
const RGBA_FLOAT: i64 = 20;
const RGB9E5: i64 = 22;
const BC6H: i64 = 24;
const ATC_RGB4: i64 = 35;
const ATC_RGBA8: i64 = 36;
const EAC_R: i64 = 41;
const EAC_R_SIGNED: i64 = 42;
const EAC_RG: i64 = 43;
const EAC_RG_SIGNED: i64 = 44;
const RG16: i64 = 62;
const ETC_CRUNCHED: i64 = 64;
const ETC2_CRUNCHED: i64 = 65;
const RG32: i64 = 72;
const RGB48: i64 = 73;
const RGBA64: i64 = 74;
const R8_SIGNED: i64 = 75;
const RG16_SIGNED: i64 = 76;
const RGB24_SIGNED: i64 = 77;
const RGBA32_SIGNED: i64 = 78;
const R16_SIGNED: i64 = 79;
const RG32_SIGNED: i64 = 80;
const RGB48_SIGNED: i64 = 81;
const RGBA64_SIGNED: i64 = 82;

type Px = [u8; 4];

fn decode_565(x: u16) -> Px {
    let x = x as u32;
    let r = (x & 0xf800) >> 8;
    let g = (x & 0x7e0) >> 3;
    let b = (x & 0x1f) << 3;
    [(r | r >> 5) as u8, (g | g >> 6) as u8, (b | b >> 5) as u8, 0xff]
}

/// decode_bc1_color; BC2 and BC3 colour blocks always have four colours (`separate_alpha`).
fn bc1_color(dst: &mut [Px; 16], src: &[u8], separate_alpha: bool) {
    let c0 = u16::from_le_bytes([src[0], src[1]]);
    let c1 = u16::from_le_bytes([src[2], src[3]]);
    let (a, b) = (decode_565(c0), decode_565(c1));
    let mix = |i: usize, x: u32, y: u32, by: u32| ((x * a[i] as u32 + y * b[i] as u32) / by) as u8;
    let mut p = [a, b, [0; 4], [0; 4]];
    if c0 > c1 || separate_alpha {
        p[2] = [mix(0, 2, 1, 3), mix(1, 2, 1, 3), mix(2, 2, 1, 3), 0xff];
        p[3] = [mix(0, 1, 2, 3), mix(1, 1, 2, 3), mix(2, 1, 2, 3), 0xff];
    } else {
        p[2] = [mix(0, 1, 1, 2), mix(1, 1, 1, 2), mix(2, 1, 1, 2), 0xff];
    }
    for n in 0..4 {
        for o in 0..4 {
            dst[n * 4 + o] = p[(3 & (src[4 + n] >> (2 * o))) as usize];
        }
    }
}

/// decode_bc3_alpha: one channel of a block.
fn bc3_alpha(dst: &mut [Px; 16], src: &[u8], channel: usize) {
    let (a0, a1) = (src[0] as u32, src[1] as u32);
    let mut a = [src[0], src[1], 0, 0, 0, 0, 0, 0];
    if a0 > a1 {
        for i in 0..6u32 {
            a[i as usize + 2] = (((6 - i) * a0 + (1 + i) * a1) / 7) as u8;
        }
    } else {
        for i in 0..4u32 {
            a[i as usize + 2] = (((4 - i) * a0 + (1 + i) * a1) / 5) as u8;
        }
        a[6] = 0;
        a[7] = 0xff;
    }
    let lut = |at: usize| src[at] as u32 | (src[at + 1] as u32) << 8 | (src[at + 2] as u32) << 16;
    let (lut1, lut2) = (lut(2), lut(5));
    for n in 0..8 {
        dst[n][channel] = a[(7 & (lut1 >> (3 * n))) as usize];
        dst[8 + n][channel] = a[(7 & (lut2 >> (3 * n))) as usize];
    }
}

fn bc2_block(dst: &mut [Px; 16], src: &[u8]) {
    bc1_color(dst, &src[8..], true);
    for (n, px) in dst.iter_mut().enumerate() {
        let bit = n * 4;
        let v = 0xf & (src[bit >> 3] >> (bit & 7));
        px[3] = (v << 4) | v;
    }
}

fn get_bits(src: &[u8], bit: usize, count: usize) -> u8 {
    if count == 0 {
        return 0;
    }
    let (by, bit) = (bit >> 3, bit & 7);
    let mask = (1u32 << count) - 1;
    if bit + count <= 8 {
        ((src[by] as u32 >> bit) & mask) as u8
    } else {
        let x = src[by] as u32 | (*src.get(by + 1).unwrap_or(&0) as u32) << 8;
        ((x >> bit) & mask) as u8
    }
}

/// ns, pb, rb, isb, cb, ab, epb, spb, ib, ib2
const BC7_MODES: [[usize; 10]; 8] = [
    [3, 4, 0, 0, 4, 0, 1, 0, 3, 0],
    [2, 6, 0, 0, 6, 0, 0, 1, 3, 0],
    [3, 6, 0, 0, 5, 0, 0, 0, 2, 0],
    [2, 6, 0, 0, 7, 0, 1, 0, 2, 0],
    [1, 0, 2, 1, 5, 6, 0, 0, 2, 3],
    [1, 0, 2, 0, 7, 8, 0, 0, 2, 2],
    [1, 0, 0, 0, 7, 7, 1, 0, 4, 0],
    [2, 6, 0, 0, 5, 5, 1, 0, 2, 0],
];

const BC7_SI2: [u16; 64] = [
    0xcccc, 0x8888, 0xeeee, 0xecc8, 0xc880, 0xfeec, 0xfec8, 0xec80, 0xc800, 0xffec, 0xfe80, 0xe800, 0xffe8, 0xff00,
    0xfff0, 0xf000, 0xf710, 0x008e, 0x7100, 0x08ce, 0x008c, 0x7310, 0x3100, 0x8cce, 0x088c, 0x3110, 0x6666, 0x366c,
    0x17e8, 0x0ff0, 0x718e, 0x399c, 0xaaaa, 0xf0f0, 0x5a5a, 0x33cc, 0x3c3c, 0x55aa, 0x9696, 0xa55a, 0x73ce, 0x13c8,
    0x324c, 0x3bdc, 0x6996, 0xc33c, 0x9966, 0x0660, 0x0272, 0x04e4, 0x4e40, 0x2720, 0xc936, 0x936c, 0x39c6, 0x639c,
    0x9336, 0x9cc6, 0x817e, 0xe718, 0xccf0, 0x0fcc, 0x7744, 0xee22,
];

const BC7_SI3: [u32; 64] = [
    0xaa685050, 0x6a5a5040, 0x5a5a4200, 0x5450a0a8, 0xa5a50000, 0xa0a05050, 0x5555a0a0, 0x5a5a5050, 0xaa550000,
    0xaa555500, 0xaaaa5500, 0x90909090, 0x94949494, 0xa4a4a4a4, 0xa9a59450, 0x2a0a4250, 0xa5945040, 0x0a425054,
    0xa5a5a500, 0x55a0a0a0, 0xa8a85454, 0x6a6a4040, 0xa4a45000, 0x1a1a0500, 0x0050a4a4, 0xaaa59090, 0x14696914,
    0x69691400, 0xa08585a0, 0xaa821414, 0x50a4a450, 0x6a5a0200, 0xa9a58000, 0x5090a0a8, 0xa8a09050, 0x24242424,
    0x00aa5500, 0x24924924, 0x24499224, 0x50a50a50, 0x500aa550, 0xaaaa4444, 0x66660000, 0xa5a0a5a0, 0x50a050a0,
    0x69286928, 0x44aaaa44, 0x66666600, 0xaa444444, 0x54a854a8, 0x95809580, 0x96969600, 0xa85454a8, 0x80959580,
    0xaa141414, 0x96960000, 0xaaaa1414, 0xa05050a0, 0xa0a5a5a0, 0x96000000, 0x40804080, 0xa9a8a9a8, 0xaaaaaa44,
    0x2a4a5254,
];

const BC7_AI0: [usize; 64] = [
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 2, 8, 2, 2, 8, 8, 15, 2, 8, 2, 2, 8, 8, 2, 2,
    15, 15, 6, 8, 2, 8, 15, 15, 2, 8, 2, 2, 2, 15, 15, 6, 6, 2, 6, 8, 15, 15, 2, 2, 15, 15, 15, 15, 15, 2, 2, 15,
];

const BC7_AI1: [usize; 64] = [
    3, 3, 15, 15, 8, 3, 15, 15, 8, 8, 6, 6, 6, 5, 3, 3, 3, 3, 8, 15, 3, 3, 6, 10, 5, 8, 8, 6, 8, 5, 15, 15, 8, 15, 3,
    5, 6, 10, 8, 15, 15, 3, 15, 5, 15, 15, 15, 15, 3, 15, 5, 5, 5, 8, 5, 10, 5, 10, 8, 13, 15, 12, 3, 3,
];

const BC7_AI2: [usize; 64] = [
    15, 8, 8, 3, 15, 15, 3, 8, 15, 15, 15, 15, 15, 15, 15, 8, 15, 8, 15, 3, 15, 8, 15, 8, 3, 15, 6, 10, 15, 15, 10, 8,
    15, 3, 15, 10, 10, 8, 9, 10, 6, 15, 8, 15, 3, 6, 6, 8, 15, 3, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 3, 15, 15, 8,
];

const WEIGHTS2: &[i32] = &[0, 21, 43, 64];
const WEIGHTS3: &[i32] = &[0, 9, 18, 27, 37, 46, 55, 64];
const WEIGHTS4: &[i32] = &[0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

fn weights(n: usize) -> &'static [i32] {
    match n {
        2 => WEIGHTS2,
        3 => WEIGHTS3,
        _ => WEIGHTS4,
    }
}

fn expand_quantized(v: u8, bits: usize) -> u8 {
    let v = ((v as u32) << (8 - bits)) as u8;
    v | (v as u32 >> bits) as u8 // 8 bits: nothing to add
}

fn bc7_lerp(e0: &Px, e1: &Px, s0: i32, s1: i32) -> Px {
    let (t0, t1) = (64 - s0, 64 - s1);
    let c = |i: usize, t: i32, s: i32| ((t * e0[i] as i32 + s * e1[i] as i32 + 32) >> 6) as u8;
    [c(0, t0, s0), c(1, t0, s0), c(2, t0, s0), c(3, t1, s1)]
}

fn bc7_block(dst: &mut [Px; 16], src: &[u8]) {
    if src[0] == 0 {
        *dst = [[0, 0, 0, 255]; 16];
        return;
    }
    let mode = src[0].trailing_zeros() as usize;
    let mut bit = mode + 1;
    let [ns, pb, rb, isb, mut cb, mut ab, epb, spb, ib_all, ib2_all] = BC7_MODES[mode];
    let alpha_bits = ab != 0;
    let cw = weights(ib_all);
    let aw = weights(if alpha_bits && ib2_all != 0 { ib2_all } else { ib_all });
    let mut load = |n: usize| {
        let v = get_bits(src, bit, n);
        bit += n;
        v
    };
    let partition = load(pb) as usize;
    let rotation = load(rb);
    let index_sel = load(isb);
    let numep = ns << 1;
    let mut ends = [[0u8; 4]; 6];
    for c in 0..3 {
        for e in ends.iter_mut().take(numep) {
            e[c] = load(cb);
        }
    }
    for e in ends.iter_mut().take(numep) {
        e[3] = if alpha_bits { load(ab) } else { 255 };
    }
    let channels = if alpha_bits { 4 } else { 3 };
    if epb != 0 {
        cb += 1;
        if alpha_bits {
            ab += 1;
        }
        for e in ends.iter_mut().take(numep) {
            let val = load(1);
            for x in e.iter_mut().take(channels) {
                *x = (*x << 1) | val;
            }
        }
    }
    if spb != 0 {
        cb += 1;
        if alpha_bits {
            ab += 1;
        }
        for pair in ends[..numep].chunks_mut(2) {
            let val = load(1);
            for e in pair {
                for x in e.iter_mut().take(channels) {
                    *x = (*x << 1) | val;
                }
            }
        }
    }
    for e in ends.iter_mut().take(numep) {
        for x in e.iter_mut().take(3) {
            *x = expand_quantized(*x, cb);
        }
        if alpha_bits {
            e[3] = expand_quantized(e[3], ab);
        }
    }
    let mut cibit = bit;
    let mut aibit = cibit + 16 * ib_all - ns;
    for (i, px) in dst.iter_mut().enumerate() {
        let subset = match ns {
            2 => 1 & (BC7_SI2[partition] as usize >> i),
            3 => 3 & (BC7_SI3[partition] as usize >> (2 * i)),
            _ => 0,
        };
        let s = subset << 1;
        let mut ib = ib_all;
        if i == 0
            || (ns == 2 && i == BC7_AI0[partition])
            || (ns == 3 && (i == BC7_AI1[partition] || i == BC7_AI2[partition]))
        {
            ib -= 1;
        }
        let i0 = get_bits(src, cibit, ib) as usize;
        cibit += ib;
        let (e0, e1) = (&ends[s], &ends[s + 1]);
        let mut col = if alpha_bits && ib2_all != 0 {
            let ib2 = if i == 0 { ib2_all - 1 } else { ib2_all };
            let i1 = get_bits(src, aibit, ib2) as usize;
            aibit += ib2;
            if index_sel != 0 { bc7_lerp(e0, e1, aw[i1], cw[i0]) } else { bc7_lerp(e0, e1, cw[i0], aw[i1]) }
        } else {
            bc7_lerp(e0, e1, cw[i0], cw[i0])
        };
        match rotation {
            1 => col.swap(0, 3),
            2 => col.swap(1, 3),
            3 => col.swap(2, 3),
            _ => {}
        }
        *px = col;
    }
}

/// Image.frombytes(mode, size, data, "bcn", n): the blocks into RGBA pixels; more data than the picture needs (its smaller
/// copies) is left alone.
fn bcn(data: &[u8], w: usize, h: usize, n: i64) -> Result<Vec<u8>> {
    let size = if matches!(n, 1 | 4) { 8 } else { 16 };
    let (bw, bh) = (w.div_ceil(4), h.div_ceil(4));
    if data.len() < bw * bh * size {
        return Err("not enough image data".into());
    }
    let mut out = vec![0u8; w * h * 4];
    let mut col: [Px; 16];
    for by in 0..bh {
        for bx in 0..bw {
            let src = &data[(by * bw + bx) * size..][..size];
            col = [[0; 4]; 16];
            match n {
                1 => bc1_color(&mut col, src, false),
                2 => bc2_block(&mut col, src),
                3 => {
                    bc1_color(&mut col, &src[8..], true);
                    bc3_alpha(&mut col, src, 3);
                }
                4 => bc3_alpha(&mut col, src, 0),
                5 => {
                    bc3_alpha(&mut col, src, 0);
                    bc3_alpha(&mut col, &src[8..], 1);
                }
                _ => bc7_block(&mut col, src),
            }
            for j in 0..4 {
                for i in 0..4 {
                    let at = (by * 4 + j) * w * 4 + (bx * 4 + i) * 4;
                    out[at..at + 4].copy_from_slice(&col[j * 4 + i]);
                }
            }
        }
    }
    Ok(out)
}

fn crunched(data: &[u8], w: usize, h: usize, unity: bool) -> Result<Vec<u8>> {
    let mut px = vec![0u32; w * h];
    if unity {
        texture2ddecoder::decode_unity_crunch(data, w, h, &mut px).map_err(|e| e.to_string())?;
    } else {
        texture2ddecoder::decode_crunch(data, w, h, &mut px).map_err(|e| e.to_string())?;
    }
    let mut out = Vec::with_capacity(w * h * 4);
    for p in px {
        let [b, g, r, a] = p.to_le_bytes();
        out.extend_from_slice(&[r, g, b, a]);
    }
    Ok(out)
}

const EAC_TABLE: [[i32; 8]; 16] = [
    [-3, -6, -9, -15, 2, 5, 8, 14],
    [-3, -7, -10, -13, 2, 6, 9, 12],
    [-2, -5, -8, -13, 1, 4, 7, 12],
    [-2, -4, -6, -13, 1, 3, 5, 12],
    [-3, -6, -8, -12, 2, 5, 7, 11],
    [-3, -7, -9, -11, 2, 6, 8, 10],
    [-4, -7, -8, -11, 3, 6, 7, 10],
    [-3, -5, -8, -11, 2, 4, 7, 10],
    [-2, -6, -8, -10, 1, 5, 7, 9],
    [-2, -5, -8, -10, 1, 4, 7, 9],
    [-2, -4, -8, -10, 1, 3, 7, 9],
    [-2, -5, -7, -10, 1, 4, 6, 9],
    [-3, -4, -7, -10, 2, 3, 6, 9],
    [-1, -2, -3, -10, 0, 1, 2, 9],
    [-4, -6, -8, -9, 3, 5, 7, 8],
    [-3, -5, -7, -9, 2, 4, 6, 8],
];

/// One band of an EAC block. Its bits are big-endian (the `texture2ddecoder` crate reads them the wrong way round, so
/// EAC and ATC are decoded here, as the library UnityPy uses does).
fn eac_band(dst: &mut [Px; 16], src: &[u8], band: usize, signed: bool) {
    let multiplier = i32::from(src[1] >> 1 & 0x78).max(1);
    let table = &EAC_TABLE[usize::from(src[1] & 15)];
    let mut bits = u64::from_be_bytes([src[0], src[1], src[2], src[3], src[4], src[5], src[6], src[7]]);
    let (base, add) = if signed { (i32::from(src[0] as i8), 1023) } else { (i32::from(src[0]), 4) };
    for i in 0..16 {
        let v = base * 8 + multiplier * table[(bits & 7) as usize] + add;
        dst[15 - (i % 4) * 4 - i / 4][band] = (v.clamp(0, 2047) >> 3) as u8;
        bits >>= 3;
    }
}

/// ATC's colours, then two bits a pixel.
fn atc_color(dst: &mut [Px; 16], src: &[u8]) {
    let c0 = u32::from(u16::from_le_bytes([src[0], src[1]]));
    let c1 = u32::from(u16::from_le_bytes([src[2], src[3]]));
    let five = |v: u32| {
        let v = ((v & 31) << 3) as u8;
        v | v >> 5
    };
    let six = |v: u32| {
        let v = ((v & 63) << 2) as u8;
        v | v >> 6
    };
    let last = [i32::from(five(c1 >> 11)), i32::from(six(c1 >> 5)), i32::from(five(c1))];
    let first = [i32::from(five(c0 >> 10)), i32::from(five(c0 >> 5)), i32::from(five(c0))];
    let mut p = [[0i32; 3]; 4];
    p[3] = last;
    if c0 & 0x8000 == 0 {
        p[0] = first;
        for b in 0..3 {
            p[1][b] = (5 * first[b] + 3 * last[b]) / 8;
            p[2][b] = (3 * first[b] + 5 * last[b]) / 8;
        }
    } else {
        p[2] = first;
        for b in 0..3 {
            p[1][b] = (first[b] - last[b] / 4).max(0);
        }
    }
    for (i, d) in dst.iter_mut().enumerate() {
        let c = p[usize::from(src[4 + i / 4] >> (2 * (i % 4)) & 3)];
        *d = [c[0] as u8, c[1] as u8, c[2] as u8, 255];
    }
}

/// Pixels from blocks of 4 × 4, cut at the picture's edge.
fn blocks(data: &[u8], w: usize, h: usize, size: usize, f: impl Fn(&mut [Px; 16], &[u8])) -> Result<Vec<u8>> {
    let (bw, bh) = (w.div_ceil(4), h.div_ceil(4));
    if data.len() < bw * bh * size {
        return Err("not enough image data".into());
    }
    let mut out = vec![0u8; w * h * 4];
    for by in 0..bh {
        for bx in 0..bw {
            let mut col = [[0, 0, 0, 255]; 16];
            f(&mut col, &data[(by * bw + bx) * size..][..size]);
            for j in 0..4.min(h - by * 4) {
                for i in 0..4.min(w - bx * 4) {
                    let at = (by * 4 + j) * w * 4 + (bx * 4 + i) * 4;
                    out[at..at + 4].copy_from_slice(&col[j * 4 + i]);
                }
            }
        }
    }
    Ok(out)
}

/// ASTC's block size by format.
fn astc_block(format: i64) -> Option<usize> {
    let sizes = [4, 5, 6, 8, 10, 12];
    match format {
        48..=53 => Some(sizes[(format - 48) as usize]),
        54..=59 => Some(sizes[(format - 54) as usize]),
        66..=71 => Some(sizes[(format - 66) as usize]),
        _ => None,
    }
}

/// The formats phones use, through the library: its pixels are BGRA words.
fn library_format(data: &[u8], w: usize, h: usize, format: i64) -> Result<Vec<u8>> {
    // the library can panic on damaged blocks: only this picture is lost
    std::panic::catch_unwind(|| library_pixels(data, w, h, format)).unwrap_or_else(|_| Err(CANT_READ.into()))
}

fn library_pixels(data: &[u8], w: usize, h: usize, format: i64) -> Result<Vec<u8>> {
    use texture2ddecoder as t;
    let mut px = vec![0u32; w * h];
    let done = match format {
        PVRTC_RGB2 | PVRTC_RGBA2 => t::decode_pvrtc_2bpp(data, w, h, &mut px),
        PVRTC_RGB4 | PVRTC_RGBA4 => t::decode_pvrtc_4bpp(data, w, h, &mut px),
        ETC_RGB4 | ETC_RGB4_3DS | ETC_RGBA8_3DS => t::decode_etc1(data, w, h, &mut px),
        ETC2_RGB => t::decode_etc2_rgb(data, w, h, &mut px),
        ETC2_RGBA1 => t::decode_etc2_rgba1(data, w, h, &mut px),
        ETC2_RGBA8 => t::decode_etc2_rgba8(data, w, h, &mut px),
        BC6H => t::decode_bc6(data, w, h, &mut px, false),
        _ => match astc_block(format) {
            Some(b) => t::decode_astc(data, w, h, b, b, &mut px),
            None => return Err(CANT_READ.into()),
        },
    };
    done.map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(w * h * 4);
    for p in px {
        let [b, g, r, a] = p.to_le_bytes();
        out.extend_from_slice(&[r, g, b, a]);
    }
    Ok(out)
}

fn plain(data: &[u8], n: usize, need: usize, f: impl Fn(&[u8], &mut Vec<u8>)) -> Result<Vec<u8>> {
    if data.len() < need * n {
        return Err("not enough image data".into());
    }
    let mut out = Vec::with_capacity(need * 4);
    for c in data[..need * n].chunks_exact(n) {
        f(c, &mut out);
    }
    Ok(out)
}

/// RGBA;4B: four bits per channel, low bits first.
fn nibbles(c: &[u8]) -> [u8; 4] {
    let p = c[0] as u32 | (c[1] as u32) << 8;
    [(p & 15) as u8 * 17, ((p >> 4) & 15) as u8 * 17, ((p >> 8) & 15) as u8 * 17, ((p >> 12) & 15) as u8 * 17]
}

/// A 16-bit float value as Python's struct "e" reads it.
fn half(c: &[u8]) -> f32 {
    let p = u16::from_le_bytes([c[0], c[1]]);
    let (sign, exp, frac) = (if p >> 15 != 0 { -1.0f32 } else { 1.0 }, (p >> 10) & 31, f32::from(p & 1023));
    sign * match exp {
        0 => frac / 16_777_216.0,
        31 => f32::INFINITY,
        _ => (1.0 + frac / 1024.0) * 2f32.powi(i32::from(exp) - 15),
    }
}

fn float(c: &[u8]) -> f32 {
    f32::from_le_bytes([c[0], c[1], c[2], c[3]])
}

/// A light value, 1.0 being full, as one byte.
fn light(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Values of `size` bytes each, as bytes of picture; the bands a pixel lacks stay 0, as UnityPy fills them.
fn values(data: &[u8], n: usize, count: usize, size: usize, band: impl Fn(&[u8]) -> u8) -> Result<Vec<u8>> {
    let bands = count.max(3);
    plain(data, count * size, n, |c, o| {
        let start = o.len();
        o.extend(c.chunks_exact(size).map(&band));
        o.resize(start + bands, 0);
    })
}

/// RGB9e5: three 9-bit values and their shared scale.
fn rgb9e5(c: &[u8]) -> [u8; 3] {
    let n = float_bits(c);
    let scale = 2f32.powi((n >> 27 & 31) as i32 - 24);
    [light((n & 511) as f32 * scale), light((n >> 9 & 511) as f32 * scale), light((n >> 18 & 511) as f32 * scale)]
}

fn float_bits(c: &[u8]) -> u32 {
    u32::from_le_bytes([c[0], c[1], c[2], c[3]])
}

const XBOX360: i32 = 20;
const SWITCH: i32 = 38;

/// TextureSwizzler.TEXTURE_FORMAT_BLOCK_SIZE_MAP: the pixels that fit 16 bytes. None: UnityPy couldn't read it either.
fn switch_block(format: i64) -> Option<(usize, usize)> {
    Some(match format {
        ALPHA8 | R8 => (16, 1),
        ARGB4444 | RGB565 | R16 | RGBA4444 | RG16 => (8, 1),
        RGBA32 | ARGB32 | BGRA32 => (4, 1),
        ARGB_FLOAT => (1, 1),
        DXT1 | BC4 => (8, 4),
        DXT5 | BC6H | BC7 | BC5 => (4, 4),
        _ => {
            let b = astc_block(format).filter(|_| format <= 59)?;
            (b, b)
        }
    })
}

/// How many GOB rows a Switch texture's block has; None: its bytes aren't laid out in tiles.
fn switch_gobs(platform: i32, blob: &[u8]) -> Option<usize> {
    if platform != SWITCH || blob.len() < 12 {
        return None;
    }
    let gobs = 1usize.checked_shl(u32::from_le_bytes([blob[8], blob[9], blob[10], blob[11]]))?;
    (gobs > 1).then_some(gobs)
}

/// get_padded_texture_size
fn switch_size(width: usize, height: usize, block: (usize, usize), gobs: usize) -> (usize, usize) {
    (width.div_ceil(block.0 * 4) * block.0 * 4, height.div_ceil(block.1 * 8 * gobs) * block.1 * 8 * gobs)
}

/// One GOB's 32 places of 16 bytes, in their stored order (TextureSwizzler.GOB_MAP).
fn gob_place(v: usize) -> (usize, usize) {
    (((v >> 3) & 2) | ((v >> 1) & 1), ((v >> 1) & 6) | (v & 1))
}

/// TextureSwizzler.deswizzle (`back`: swizzle): `data` of a padded texture in or out of its tiles.
fn swizzled(
    data: &[u8],
    width: usize,
    height: usize,
    block: (usize, usize),
    gobs: usize,
    back: bool,
) -> Result<Vec<u8>> {
    let (across, down) = (width.div_ceil(block.0), height.div_ceil(block.1));
    let mut out = vec![0u8; data.len()];
    let mut at = 0;
    for i in 0..(down / 8) / gobs {
        for j in 0..across / 4 {
            for k in 0..gobs {
                for v in 0..32 {
                    let (x, y) = gob_place(v);
                    let plain = ((i * gobs + k) * 8 + y) * across + j * 4 + x;
                    let (from, to) = if back { (plain * 16, at) } else { (at, plain * 16) };
                    let piece = data.get(from..from + 16).ok_or("not enough image data")?;
                    out.get_mut(to..to + 16).ok_or("not enough image data")?.copy_from_slice(piece);
                    at += 16;
                }
            }
        }
    }
    Ok(out)
}

/// The picture a texture's data holds as Unity keeps it for a platform: XBOX360 has its bytes swapped in pairs, Switch
/// lays them out in tiles (Texture2DConverter.parse_image_data).
pub fn decode_for(
    data: &[u8],
    (width, height): (usize, usize),
    format: i64,
    unity_crunch: bool,
    platform: i32,
    blob: &[u8],
) -> Result<Image> {
    if platform == XBOX360 && matches!(format, RGB565 | DXT1 | DXT1_CRUNCHED | DXT5 | DXT5_CRUNCHED) {
        let mut swapped = data.to_vec();
        swapped.as_chunks_mut::<2>().0.iter_mut().for_each(|p| p.swap(0, 1));
        return decode_stored(&swapped, (width, height), (width, height), format, unity_crunch);
    }
    if let Some(gobs) = switch_gobs(platform, blob) {
        // Switch keeps 3 bytes a pixel as 4
        let format = match format {
            RGB24 => RGBA32,
            BGR24 => BGRA32,
            f => f,
        };
        let block = switch_block(format).ok_or(CANT_READ)?;
        let (pw, ph) = switch_size(width, height, block, gobs);
        let plain = swizzled(data, pw, ph, block, gobs, false)?;
        return decode_stored(&plain, (pw, ph), (width, height), format, unity_crunch);
    }
    decode_stored(data, (width, height), (width, height), format, unity_crunch)
}

/// The picture a texture's data holds, top row first. `unity_crunch`: the crunch variant of Unity 2017.3 and later.
#[cfg(test)]
fn decode(data: &[u8], width: usize, height: usize, format: i64, unity_crunch: bool) -> Result<Image> {
    decode_stored(data, (width, height), (width, height), format, unity_crunch)
}

/// `stored`: the size the data was padded to (at least), `(width, height)`: the picture's part of it.
fn decode_stored(
    data: &[u8],
    stored: (usize, usize),
    (width, height): (usize, usize),
    format: i64,
    unity_crunch: bool,
) -> Result<Image> {
    if width == 0 || height == 0 {
        return Err(CANT_READ.into());
    }
    if data.is_empty() {
        return Err("Texture2D has no image data".into());
    }
    let block = matches!(
        format,
        DXT1 | DXT3
            | DXT5
            | BC4
            | BC5
            | BC6H
            | BC7
            | DXT1_CRUNCHED
            | DXT5_CRUNCHED
            | PVRTC_RGB4
            | PVRTC_RGBA4
            | ETC_RGB4
            | ETC2_RGB
            | ETC2_RGBA1
            | ETC2_RGBA8
            | ETC_RGB4_3DS
            | ETC_RGBA8_3DS
            | ETC_CRUNCHED
            | ETC2_CRUNCHED
            | EAC_R
            | EAC_R_SIGNED
            | EAC_RG
            | EAC_RG_SIGNED
    );
    let (w, h) = if block {
        (stored.0.next_multiple_of(4), stored.1.next_multiple_of(4))
    } else if matches!(format, PVRTC_RGB2 | PVRTC_RGBA2) {
        (stored.0.next_multiple_of(8), stored.1.next_multiple_of(4))
    } else if let Some(b) = astc_block(format) {
        (stored.0.next_multiple_of(b), stored.1.next_multiple_of(b))
    } else {
        stored
    };
    let n = w * h;
    let hi = |c: &[u8]| c[1]; // the high byte of a 16-bit value
    let signed = |c: &[u8]| c[0] ^ 0x80; // -128..127 as 0..255
    let signed_hi = |c: &[u8]| c[1] ^ 0x80;
    let (mode, pixels) = match format {
        ALPHA8 => (Mode::Rgba, plain(data, 1, n, |c, o| o.extend_from_slice(&[0, 0, 0, c[0]]))?),
        ARGB4444 => (
            Mode::Rgba,
            plain(data, 2, n, |c, o| {
                let p = nibbles(c);
                o.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
            })?,
        ),
        RGBA4444 => (
            Mode::Rgba,
            plain(data, 2, n, |c, o| {
                let p = nibbles(c);
                o.extend_from_slice(&[p[3], p[2], p[1], p[0]]);
            })?,
        ),
        RGB24 => (Mode::Rgb, plain(data, 3, n, |c, o| o.extend_from_slice(c))?),
        BGR24 => (Mode::Rgb, plain(data, 3, n, |c, o| o.extend_from_slice(&[c[2], c[1], c[0]]))?),
        RGBA32 => (Mode::Rgba, plain(data, 4, n, |c, o| o.extend_from_slice(c))?),
        ARGB32 => (Mode::Rgba, plain(data, 4, n, |c, o| o.extend_from_slice(&[c[1], c[2], c[3], c[0]]))?),
        BGRA32 => (Mode::Rgba, plain(data, 4, n, |c, o| o.extend_from_slice(&[c[2], c[1], c[0], c[3]]))?),
        RGB565 => (
            Mode::Rgb,
            plain(data, 2, n, |c, o| {
                let p = c[0] as u32 | (c[1] as u32) << 8;
                o.extend_from_slice(&[
                    (((p >> 11) & 31) * 255 / 31) as u8,
                    (((p >> 5) & 63) * 255 / 63) as u8,
                    ((p & 31) * 255 / 31) as u8,
                ]);
            })?,
        ),
        R8 => (Mode::Rgb, plain(data, 1, n, |c, o| o.extend_from_slice(&[c[0], 0, 0]))?),
        DXT1 => (Mode::Rgba, bcn(data, w, h, 1)?),
        DXT3 => (Mode::Rgba, bcn(data, w, h, 2)?),
        DXT5 => (Mode::Rgba, bcn(data, w, h, 3)?),
        BC7 => (Mode::Rgba, bcn(data, w, h, 7)?),
        BC4 => (Mode::L, bcn(data, w, h, 4)?.as_chunks::<4>().0.iter().map(|p| p[0]).collect()),
        BC5 => (Mode::Rgb, bcn(data, w, h, 5)?.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect()),
        DXT1_CRUNCHED | DXT5_CRUNCHED => (Mode::Rgba, crunched(data, w, h, unity_crunch)?),
        ETC_CRUNCHED | ETC2_CRUNCHED => (Mode::Rgba, crunched(data, w, h, true)?),
        PVRTC_RGB2 | PVRTC_RGBA2 | PVRTC_RGB4 | PVRTC_RGBA4 | ETC_RGB4 | ETC2_RGB | ETC2_RGBA1 | ETC2_RGBA8
        | ETC_RGB4_3DS | ETC_RGBA8_3DS => (Mode::Rgba, library_format(data, w, h, format)?),
        ATC_RGB4 => (Mode::Rgba, blocks(data, w, h, 8, atc_color)?),
        ATC_RGBA8 => (
            Mode::Rgba,
            blocks(data, w, h, 16, |d, s| {
                atc_color(d, &s[8..]);
                bc3_alpha(d, s, 3);
            })?,
        ),
        EAC_R => (Mode::Rgba, blocks(data, w, h, 8, |d, s| eac_band(d, s, 0, false))?),
        EAC_R_SIGNED => (Mode::Rgba, blocks(data, w, h, 8, |d, s| eac_band(d, s, 0, true))?),
        EAC_RG => (
            Mode::Rgba,
            blocks(data, w, h, 16, |d, s| {
                eac_band(d, s, 0, false);
                eac_band(d, &s[8..], 1, false);
            })?,
        ),
        EAC_RG_SIGNED => (
            Mode::Rgba,
            blocks(data, w, h, 16, |d, s| {
                eac_band(d, s, 0, true);
                eac_band(d, &s[8..], 1, true);
            })?,
        ),
        BC6H => {
            let px = library_format(data, w, h, format)?;
            (Mode::Rgb, px.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect())
        }
        ARGB_FLOAT => (
            Mode::Rgba,
            plain(data, 16, n, |c, o| {
                o.extend_from_slice(&[
                    light(float(&c[8..])),
                    light(float(&c[4..])),
                    light(float(c)),
                    light(float(&c[12..])),
                ]);
            })?,
        ),
        R16 => (Mode::Rgb, values(data, n, 1, 2, hi)?),
        RG16 => (Mode::Rgb, values(data, n, 2, 1, |c| c[0])?),
        R_HALF => (Mode::Rgb, values(data, n, 1, 2, |c| light(half(c)))?),
        RG_HALF => (Mode::Rgb, values(data, n, 2, 2, |c| light(half(c)))?),
        RGBA_HALF => (Mode::Rgba, values(data, n, 4, 2, |c| light(half(c)))?),
        R_FLOAT => (Mode::Rgb, values(data, n, 1, 4, |c| light(float(c)))?),
        RG_FLOAT => (Mode::Rgb, values(data, n, 2, 4, |c| light(float(c)))?),
        RGBA_FLOAT => (Mode::Rgba, values(data, n, 4, 4, |c| light(float(c)))?),
        RGB9E5 => (Mode::Rgb, plain(data, 4, n, |c, o| o.extend_from_slice(&rgb9e5(c)))?),
        RG32 => (Mode::Rgb, values(data, n, 2, 2, hi)?),
        RGB48 => (Mode::Rgb, values(data, n, 3, 2, hi)?),
        RGBA64 => (Mode::Rgba, values(data, n, 4, 2, hi)?),
        R8_SIGNED => (Mode::Rgb, values(data, n, 1, 1, signed)?),
        RG16_SIGNED => (Mode::Rgb, values(data, n, 2, 1, signed)?),
        RGB24_SIGNED => (Mode::Rgb, values(data, n, 3, 1, signed)?),
        RGBA32_SIGNED => (Mode::Rgba, values(data, n, 4, 1, signed)?),
        R16_SIGNED => (Mode::Rgb, values(data, n, 1, 2, signed_hi)?),
        RG32_SIGNED => (Mode::Rgb, values(data, n, 2, 2, signed_hi)?),
        RGB48_SIGNED => (Mode::Rgb, values(data, n, 3, 2, signed_hi)?),
        RGBA64_SIGNED => (Mode::Rgba, values(data, n, 4, 2, signed_hi)?),
        f if astc_block(f).is_some() => (Mode::Rgba, library_format(data, w, h, f)?),
        _ => return Err(CANT_READ.into()),
    };
    // the stored picture is bottom row first, and may be padded to whole blocks
    let bands = mode.bands();
    let mut out = Vec::with_capacity(width * height * bands);
    for y in (0..height).rev() {
        out.extend_from_slice(&pixels[y * w * bands..][..width * bands]);
    }
    Ok(Image { w: width, h: height, mode, data: out, icc: None, palette: false, key: None })
}

/// image_to_texture2d(RGBA32): the picture's RGBA pixels, bottom row first.
pub fn encode_rgba32(im: &Image) -> Vec<u8> {
    let rgba = crate::pictures::picture::convert(im, Mode::Rgba);
    let mut out = Vec::with_capacity(rgba.data.len());
    for row in rgba.data.chunks_exact(rgba.w.max(1) * 4).rev() {
        out.extend_from_slice(row);
    }
    out
}

/// What an edited picture is stored as on a platform: on Switch, in tiles at its padded size, edges repeated
/// (pad_image, swizzle). → the data, or the plain RGBA32 data elsewhere.
pub fn encode_rgba32_for(im: &Image, platform: i32, blob: &[u8]) -> Result<Vec<u8>> {
    let rows = encode_rgba32(im);
    let Some(gobs) = switch_gobs(platform, blob) else { return Ok(rows) };
    let block = (4, 1);
    let (pw, ph) = switch_size(im.w, im.h, block, gobs);
    let mut pad = vec![0u8; pw * ph * 4];
    for y in 0..ph {
        for x in 0..pw {
            let from = (y.min(im.h - 1) * im.w + x.min(im.w - 1)) * 4;
            pad[(y * pw + x) * 4..][..4].copy_from_slice(&rows[from..from + 4]);
        }
    }
    swizzled(&pad, pw, ph, block, gobs, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eac_bits_are_big_endian() {
        // base 100, multiplier 8, table 0; only the first pixel (the last three bits) takes the table's last value
        let src = [100, 0x10, 0, 0, 0, 0, 0, 7];
        let mut px = [[0, 0, 0, 255]; 16];
        eac_band(&mut px, &src, 0, false);
        assert_eq!(px[15][0], 114);
        assert_eq!(px[0][0], 97);
        let im = decode(&src, 4, 4, EAC_R, true).unwrap();
        assert_eq!(im.data[3 * 4], 114); // top right: stored rows are bottom first
        // signed: base -128 gives -1024 - 24 + 1023, below the range
        eac_band(&mut px, &[0x80, 0x10, 0, 0, 0, 0, 0, 0], 1, true);
        assert_eq!(px[0][1], 0);
    }

    #[test]
    fn atc_has_both_colour_modes() {
        // first colour white-ish (all bits), last colour black: the mixed colour is 5/8 of the first
        let mut src = [0xff, 0x7f, 0, 0, 0, 0, 0, 0];
        src[4] = 0b0000_0100; // the second pixel takes colour 1
        let mut px = [[0; 4]; 16];
        atc_color(&mut px, &src);
        assert_eq!(px[0], [255, 255, 255, 255]);
        assert_eq!(px[1], [159, 159, 159, 255]);
        // the other mode: colour 0 is black, colour 1 is first - last / 4 (and never below 0)
        let mut src = [0xff, 0xff, 0, 0, 0, 0, 0, 0];
        src[4] = 0b0000_1001; // pixels take colours 1 and 2
        atc_color(&mut px, &src);
        assert_eq!(px[0], [255, 255, 255, 255]);
        assert_eq!(px[2], [0, 0, 0, 255]);
    }

    #[test]
    fn astc_reads_through_the_library() {
        // a block of one constant colour: void extent, the colour in four 16-bit values
        let mut src = [0xfc, 0xfd, 255, 255, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0];
        src[9] = 0xff;
        src[11] = 0x80;
        src[15] = 0xff;
        for f in [48, 54, 66] {
            let im = decode(&src, 4, 4, f, true).unwrap();
            assert_eq!(im.mode, Mode::Rgba);
            assert_eq!(im.data[3], 255);
        }
    }

    #[test]
    fn new_plain_formats_read() {
        let pixels = |d: &[u8], f| decode(d, 1, 1, f, true).unwrap().data;
        assert_eq!(pixels(&[0, 200], R16), [200, 0, 0]);
        assert_eq!(pixels(&[9, 8], RG16), [9, 8, 0]);
        assert_eq!(pixels(&[1, 10, 2, 20, 3, 30], RGB48), [10, 20, 30]);
        assert_eq!(pixels(&[1, 10, 2, 20, 3, 30, 4, 40], RGBA64), [10, 20, 30, 40]);
        assert_eq!(pixels(&[0, 0, 0, 63], R_FLOAT), [128, 0, 0]);
        assert_eq!(pixels(&[0, 0x38, 0, 0x3c, 0, 0xbc, 0, 0x3c], RGBA_HALF), [128, 255, 0, 255]);
        assert_eq!(pixels(&[0x80], R8_SIGNED), [0, 0, 0]);
        assert_eq!(pixels(&[0x7f, 0, 0x80], RGB24_SIGNED), [255, 128, 0]);
        // 256 × 2^(24-24)/... : a 9-bit 256 at scale 2^(15-24) is 0.5
        assert_eq!(pixels(&(256u32 | 15 << 27).to_le_bytes(), RGB9E5), [128, 0, 0]);
        assert!(decode(&[0; 8], 1, 1, 21, true).is_err()); // YUY2: nothing could read it
    }

    #[test]
    fn xbox_bytes_are_swapped() {
        let im = decode_for(&[0xf8, 0x00], (1, 1), RGB565, true, XBOX360, &[]).unwrap();
        assert_eq!(im.data, [255, 0, 0]);
    }

    #[test]
    fn switch_tiles_undo_what_writing_does() {
        let blob = [0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]; // 2 GOBs a block
        let (w, h) = (7, 5);
        let data: Vec<u8> = (0..w * h * 4).map(|i| (i % 251) as u8).collect();
        let im = Image { w, h, mode: Mode::Rgba, data, icc: None, palette: false, key: None };
        let stored = encode_rgba32_for(&im, SWITCH, &blob).unwrap();
        assert_eq!(stored.len(), 16 * 16 * 4); // 16 × 16: whole tiles
        assert_ne!(stored, encode_rgba32(&im));
        let back = decode_for(&stored, (w, h), RGBA32, true, SWITCH, &blob).unwrap();
        assert_eq!(back.data, im.data);
        // no tiles without a block size above 1
        assert_eq!(encode_rgba32_for(&im, SWITCH, &[0; 12]).unwrap(), encode_rgba32(&im));
    }

    #[test]
    fn rows_are_turned_over_and_padding_cut() {
        let dxt: Vec<u8> = [0xffu8, 0xff, 0, 0, 0, 0, 0, 0].repeat(4);
        let im = decode(&dxt, 6, 5, DXT1, false).unwrap();
        assert_eq!((im.w, im.h, im.data.len()), (6, 5, 120));
        assert_eq!(&im.data[..4], &[255, 255, 255, 255]);
        let raw = decode(&[1, 2, 3, 4, 5, 6], 1, 2, RGB24, false).unwrap();
        assert_eq!(raw.data, [4, 5, 6, 1, 2, 3]);
        let back = encode_rgba32(&raw);
        assert_eq!(back, [1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn too_little_data_is_refused() {
        assert!(decode(&[0; 7], 4, 4, DXT1, false).is_err());
        assert!(decode(&[0; 3], 2, 1, RGB24, false).is_err());
    }
}
