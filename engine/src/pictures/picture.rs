//! Pictures: PNG reading and writing and the Pillow operations edited pictures and covers go through, to the same
//! pixels (Resample.c, Reduce.c, BoxBlur.c, Paste.c, Convert.c), and writing a picture's saved edits
//! (adapters/rpgmaker/images.py render_edit, check_edit; imageai.composite_region, chroma_key_for, despill).
//! The PNG files themselves aren't Pillow's bytes: its compressor is another library. Their pixels are the same.
use crate::adapters::CANT_READ;
use crate::pystr::repr_value;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

type Result<T> = std::result::Result<T, String>;

fn py<T>() -> Result<T> {
    Err(CANT_READ.into())
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    L,
    La,
    Rgb,
    Rgba,
}

impl Mode {
    pub fn bands(self) -> usize {
        match self {
            Mode::L => 1,
            Mode::La => 2,
            Mode::Rgb => 3,
            Mode::Rgba => 4,
        }
    }

    pub fn has_alpha(self) -> bool {
        matches!(self, Mode::La | Mode::Rgba)
    }
}

#[derive(Clone)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub mode: Mode,
    pub data: Vec<u8>,
    /// the file's colour profile, which Pillow writes back
    pub icc: Option<Vec<u8>>,
    /// a palette picture, expanded here to its colours: an edited one is written with a palette again
    pub palette: bool,
    /// a PNG's colour key, one byte per band: this colour is transparent
    pub key: Option<Vec<u8>>,
}

impl Image {
    #[cfg(test)]
    pub fn new(w: usize, h: usize, mode: Mode, value: u8) -> Image {
        Image { w, h, mode, data: vec![value; w * h * mode.bands()], icc: None, palette: false, key: None }
    }

    /// (width, height) as Python writes `im.size`.
    pub fn size_text(&self) -> String {
        format!("({}, {})", self.w, self.h)
    }
}

/// Pixels of a picture that has no file of its own (a Unity texture), as a reader hands them on.
const PACKED: &[u8] = b"GameTL pixels\0";

/// The picture as `decode` reads it back, without compressing it.
pub fn pack(im: &Image) -> Vec<u8> {
    let mode = match im.mode {
        Mode::L => 0u8,
        Mode::La => 1,
        Mode::Rgb => 2,
        Mode::Rgba => 3,
    };
    let mut out = Vec::with_capacity(PACKED.len() + 9 + im.data.len());
    out.extend_from_slice(PACKED);
    out.push(mode);
    out.extend_from_slice(&(im.w as u32).to_le_bytes());
    out.extend_from_slice(&(im.h as u32).to_le_bytes());
    out.extend_from_slice(&im.data);
    out
}

fn unpack(raw: &[u8]) -> Result<Image> {
    let head = raw.get(PACKED.len()..PACKED.len() + 9).ok_or("broken picture")?;
    let mode = match head[0] {
        0 => Mode::L,
        1 => Mode::La,
        2 => Mode::Rgb,
        _ => Mode::Rgba,
    };
    let n = |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]) as usize;
    let data = raw[PACKED.len() + 9..].to_vec();
    Ok(Image { w: n(1), h: n(5), mode, data, icc: None, palette: false, key: None })
}

pub fn is_jpeg(raw: &[u8]) -> bool {
    raw.starts_with(&[0xff, 0xd8, 0xff])
}

/// A JPEG's pixels. Not exactly Pillow's: its decoder is libjpeg-turbo, this one rounds a little differently.
fn decode_jpeg(raw: &[u8]) -> Result<Image> {
    let mut d = jpeg_decoder::Decoder::new(raw);
    let Ok(data) = d.decode() else { return py() };
    let Some(info) = d.info() else { return py() };
    let (mode, data) = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => (Mode::Rgb, data),
        jpeg_decoder::PixelFormat::L8 => (Mode::L, data),
        jpeg_decoder::PixelFormat::CMYK32 => (Mode::Rgb, cmyk_to_rgb(&data)),
        _ => return py(),
    };
    let (w, h) = (usize::from(info.width), usize::from(info.height));
    Ok(Image { w, h, mode, data, icc: d.icc_profile(), palette: false, key: None })
}

/// Convert.c cmyk2rgb
fn cmyk_to_rgb(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 4 * 3);
    for p in data.as_chunks::<4>().0 {
        let nk = 255 - i32::from(p[3]);
        for c in &p[..3] {
            let tmp = i32::from(*c) * nk + 128;
            out.push((nk - ((tmp + (tmp >> 8)) >> 8)).clamp(0, 255) as u8);
        }
    }
    out
}

fn decode_webp(raw: &[u8]) -> Result<Image> {
    let Ok(mut d) = image_webp::WebPDecoder::new(std::io::Cursor::new(raw)) else { return py() };
    let (w, h) = d.dimensions();
    let mode = if d.has_alpha() { Mode::Rgba } else { Mode::Rgb };
    let Some(size) = d.output_buffer_size() else { return py() };
    let mut data = vec![0u8; size];
    if d.read_image(&mut data).is_err() {
        return py();
    }
    Ok(Image { w: w as usize, h: h as usize, mode, data, icc: None, palette: false, key: None })
}

pub fn is_bmp(raw: &[u8]) -> bool {
    raw.starts_with(b"BM")
}

/// BmpRleDecoder: one palette index a pixel, rows in the file's order. A file that ends early leaves index 0, and a run
/// of an odd number of 4-bit pixels keeps its last one (Pillow loses it and shifts the rest of the row).
fn decode_bmp_rle(src: &[u8], width: usize, height: usize, four_bits: bool) -> Vec<u8> {
    let total = width * height;
    let mut data = Vec::with_capacity(total);
    let (mut at, mut x) = (0, 0);
    while data.len() < total && at + 2 <= src.len() {
        let (count, byte) = (src[at] as usize, src[at + 1]);
        at += 2;
        if count > 0 {
            let n = count.min(width.saturating_sub(x));
            for i in 0..n {
                data.push(match (four_bits, i % 2) {
                    (false, _) => byte,
                    (true, 0) => byte >> 4,
                    (true, _) => byte & 15,
                });
            }
            x += n;
            continue;
        }
        match byte {
            0 => {
                data.resize(data.len().next_multiple_of(width), 0);
                x = 0;
            }
            1 => break,
            2 => {
                let Some(d) = src.get(at..at + 2) else { break };
                at += 2;
                data.resize(data.len() + d[0] as usize + d[1] as usize * width, 0);
                x = data.len() % width;
            }
            _ => {
                let n = byte as usize;
                let size = if four_bits { n.div_ceil(2) } else { n };
                let run = &src[at..(at + size).min(src.len())];
                if four_bits {
                    data.extend(run.iter().flat_map(|b| [b >> 4, b & 15]).take(n));
                } else {
                    data.extend_from_slice(run);
                }
                if run.len() < size {
                    break;
                }
                at += size + size % 2; // runs end on an even byte
                x += n;
            }
        }
    }
    data.resize(total, 0);
    data
}

/// BmpImagePlugin: uncompressed and RLE-compressed BMP files.
fn decode_bmp(raw: &[u8]) -> Result<Image> {
    let u16_at = |at: usize| raw.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32);
    let u32_at = |at: usize| raw.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let (Some(offset), Some(header)) = (u32_at(10), u32_at(14)) else { return py() };
    let (offset, header) = (offset as usize, header as usize);
    let (width, height, bits, compression, colors, padding, flip) = if header == 12 {
        let (Some(w), Some(h), Some(b)) = (u16_at(18), u16_at(20), u16_at(24)) else { return py() };
        (w as usize, h as usize, b, 0, 0, 3, false)
    } else if matches!(header, 40 | 52 | 56 | 64 | 108 | 124) {
        let (Some(w), Some(h), Some(b), Some(c), Some(n)) =
            (u32_at(18), u32_at(22), u16_at(28), u32_at(30), u32_at(46))
        else {
            return py();
        };
        let flip = raw.get(25) == Some(&0xff);
        (w as usize, if flip { (h as i32).unsigned_abs() as usize } else { h as usize }, b, c, n as usize, 4, flip)
    } else {
        return py();
    };
    if width == 0 || height == 0 || width.saturating_mul(height) > 1 << 28 {
        return py();
    }
    let colors = if colors == 0 && bits <= 16 { 1usize << bits } else { colors };
    let mut after_header = 14 + header;
    let mut masks = None;
    if compression == 3 {
        let at = if header >= 52 { 54 } else { after_header };
        let (Some(r), Some(g), Some(b)) = (u32_at(at), u32_at(at + 4), u32_at(at + 8)) else { return py() };
        let a = if header >= 56 { u32_at(66).unwrap_or(0) } else { 0 };
        masks = Some((r, g, b, a));
        if header < 52 {
            after_header += 12;
        }
    } else if !matches!((compression, bits), (0, _) | (1, 8) | (2, 4)) {
        return py();
    }
    let start = if offset == 14 + header && bits <= 8 { offset + padding * colors } else { offset };
    let rle = match compression {
        1 | 2 => Some(decode_bmp_rle(raw.get(start..).unwrap_or(&[]), width, height, compression == 2)),
        _ => None,
    };
    let stride = if rle.is_some() { width } else { ((width * bits as usize + 31) >> 3) & !3 };
    let row = |y: usize| -> Option<&[u8]> {
        let line = if flip { y } else { height - 1 - y };
        match &rle {
            Some(pixels) => pixels.get(line * stride..line * stride + stride),
            None => raw.get(start + line * stride..start + line * stride + stride),
        }
    };
    let mut palette = false;
    let (mode, data) = match bits {
        1 | 4 | 8 => {
            let Some(table) = raw.get(after_header..after_header + padding * colors) else { return py() };
            let shown: Vec<[u8; 3]> = table.chunks_exact(padding).map(|c| [c[2], c[1], c[0]]).collect();
            let gray = if colors == 2 {
                shown[0] == [0, 0, 0] && shown[1] == [255, 255, 255]
            } else {
                shown.iter().enumerate().all(|(i, c)| *c == [i as u8; 3]) && i64::from(bits) == 8
            };
            if !gray {
                palette = true;
            }
            let bands = if gray { 1 } else { 3 };
            let mut data = Vec::with_capacity(width * height * bands);
            for y in 0..height {
                let Some(line) = row(y) else { return py() };
                for x in 0..width {
                    let i = match bits {
                        _ if rle.is_some() => line[x],
                        1 => (line[x / 8] >> (7 - x % 8)) & 1,
                        4 => (line[x / 2] >> (4 - 4 * (x % 2))) & 15,
                        _ => line[x],
                    } as usize;
                    let c = shown.get(i).copied().unwrap_or([0; 3]);
                    if gray {
                        data.push(c[0]);
                    } else {
                        data.extend_from_slice(&c);
                    }
                }
            }
            (if gray { Mode::L } else { Mode::Rgb }, data)
        }
        16 | 24 | 32 => {
            // what each masks layout reads as (MASK_MODES); no masks: BGR;15, BGR, BGRX
            let order: Option<([usize; 3], Option<usize>)> = match (bits, masks) {
                (24, None | Some((0xff0000, 0xff00, 0xff, _))) => Some(([2, 1, 0], None)),
                (32, None | Some((0xff0000, 0xff00, 0xff, 0))) => Some(([2, 1, 0], None)),
                (32, Some((0xff000000, 0xff0000, 0xff00, 0))) => Some(([3, 2, 1], None)),
                (32, Some((0xff000000, 0xff00, 0xff, 0))) => Some(([3, 1, 0], None)),
                (32, Some((0xff000000, 0xff0000, 0xff00, 0xff))) => Some(([3, 2, 1], Some(0))),
                (32, Some((0xff, 0xff00, 0xff0000, 0xff000000))) => Some(([0, 1, 2], Some(3))),
                (32, Some((0xff0000, 0xff00, 0xff, 0xff000000)) | Some((0, 0, 0, 0))) => Some(([2, 1, 0], Some(3))),
                (32, Some((0xff000000, 0xff00, 0xff, 0xff0000))) => Some(([3, 1, 0], Some(2))),
                (16, None | Some((0x7c00, 0x3e0, 0x1f, _)) | Some((0xf800, 0x7e0, 0x1f, _))) => None,
                _ => return py(),
            };
            let six = bits == 16 && matches!(masks, Some((0xf800, ..)));
            let bands = if order.is_some_and(|o| o.1.is_some()) { 4 } else { 3 };
            let mut data = Vec::with_capacity(width * height * bands);
            for y in 0..height {
                let Some(line) = row(y) else { return py() };
                for c in line.chunks_exact((bits / 8) as usize).take(width) {
                    match order {
                        Some((rgb, a)) => {
                            data.extend_from_slice(&[c[rgb[0]], c[rgb[1]], c[rgb[2]]]);
                            if let Some(a) = a {
                                data.push(c[a]);
                            }
                        }
                        None => {
                            let p = c[0] as u32 | (c[1] as u32) << 8;
                            let (r, g, b) = if six {
                                (((p >> 11) & 31) * 255 / 31, ((p >> 5) & 63) * 255 / 63, (p & 31) * 255 / 31)
                            } else {
                                (((p >> 10) & 31) * 255 / 31, ((p >> 5) & 31) * 255 / 31, (p & 31) * 255 / 31)
                            };
                            data.extend_from_slice(&[r as u8, g as u8, b as u8]);
                        }
                    }
                }
            }
            (if bands == 4 { Mode::Rgba } else { Mode::Rgb }, data)
        }
        _ => return py(),
    };
    Ok(Image { w: width, h: height, mode, data, icc: None, palette, key: None })
}

/// The colours of a palette picture, in the order they are met (None: too many for a palette), and each pixel's colour.
fn palette_of(im: &Image) -> Option<(Vec<[u8; 4]>, Vec<u8>)> {
    let bands = im.mode.bands();
    let mut seen: HashMap<[u8; 4], u8> = HashMap::new();
    let mut colors = Vec::new();
    let mut index = Vec::with_capacity(im.w * im.h);
    for p in im.data.chunks_exact(bands) {
        let c = match bands {
            1 => [p[0], p[0], p[0], 255],
            2 => [p[0], p[0], p[0], p[1]],
            3 => [p[0], p[1], p[2], 255],
            _ => [p[0], p[1], p[2], p[3]],
        };
        let at = match seen.get(&c) {
            Some(i) => *i,
            None => {
                if colors.len() == 256 {
                    return None;
                }
                let i = colors.len() as u8;
                colors.push(c);
                seen.insert(c, i);
                i
            }
        };
        index.push(at);
    }
    Some((colors, index))
}

/// The picture as a BMP file: BmpImagePlugin._save, the same bytes for L, RGB and RGBA.
pub fn encode_bmp(im: &Image) -> Result<Vec<u8>> {
    let indexed = if im.palette { palette_of(im) } else { None };
    let (bits, table): (usize, Vec<u8>) = match (&indexed, im.mode) {
        (Some((colors, _)), _) => (8, colors.iter().flat_map(|c| [c[2], c[1], c[0], 0]).collect()),
        (None, Mode::L) => (8, (0..=255u8).flat_map(|i| [i, i, i, 0]).collect()),
        (None, Mode::Rgb) => (24, Vec::new()),
        (None, Mode::Rgba) => (32, Vec::new()),
        (None, Mode::La) => return py(), // Pillow can't write these as BMP either
    };
    let stride = ((im.w * bits).div_ceil(8) + 3) & !3;
    let image = stride * im.h;
    let offset = 14 + 40 + table.len();
    let mut out = Vec::with_capacity(offset + image);
    out.extend_from_slice(b"BM");
    for v in [(offset + image) as u32, 0, offset as u32, 40, im.w as u32, im.h as u32] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(bits as u16).to_le_bytes());
    let colors = (table.len() / 4) as u32;
    for v in [0, image as u32, 3780, 3780, colors, colors] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&table);
    let bands = im.mode.bands();
    for y in (0..im.h).rev() {
        let start = out.len();
        if let Some((_, index)) = &indexed {
            out.extend_from_slice(&index[y * im.w..(y + 1) * im.w]);
        } else {
            for p in im.data[y * im.w * bands..(y + 1) * im.w * bands].chunks_exact(bands) {
                match bands {
                    1 => out.push(p[0]),
                    3 => out.extend_from_slice(&[p[2], p[1], p[0]]),
                    _ => out.extend_from_slice(&[p[2], p[1], p[0], p[3]]),
                }
            }
        }
        out.resize(start + stride, 0);
    }
    Ok(out)
}

pub fn is_gif(raw: &[u8]) -> bool {
    raw.starts_with(b"GIF87a") || raw.starts_with(b"GIF89a")
}

pub fn is_tiff(raw: &[u8]) -> bool {
    [b"II*\0", b"MM\0*", b"II+\0", b"MM\0+"].iter().any(|m| raw.starts_with(*m))
}

/// GifImagePlugin: the first frame on the whole canvas, as Pillow opens one. A palette picture, with an alpha band only
/// when something in it is transparent.
fn decode_gif(raw: &[u8]) -> Result<Image> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let Ok(mut d) = options.read_info(std::io::Cursor::new(raw)) else { return py() };
    let (w, h) = (usize::from(d.width()), usize::from(d.height()));
    let Ok(Some(frame)) = d.read_next_frame() else { return py() };
    let (left, top, fw, fh) =
        (usize::from(frame.left), usize::from(frame.top), usize::from(frame.width), usize::from(frame.height));
    let mut data = vec![0u8; w * h * 4];
    let n = fw.min(w.saturating_sub(left)) * 4;
    for y in 0..fh.min(h.saturating_sub(top)) {
        let from = y * fw * 4;
        let Some(line) = frame.buffer.get(from..from + n) else { return py() };
        let to = ((top + y) * w + left) * 4;
        data[to..to + n].copy_from_slice(line);
    }
    let transparent = data.as_chunks::<4>().0.iter().any(|p| p[3] == 0);
    let (mode, data) = if transparent {
        (Mode::Rgba, data)
    } else {
        (Mode::Rgb, data.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect())
    };
    Ok(Image { w, h, mode, data, icc: None, palette: true, key: None })
}

/// The picture as a GIF file: one frame, and a palette of at most 256 colours (exact when the picture has no more).
pub fn encode_gif(im: &Image) -> Result<Vec<u8>> {
    let (Ok(w), Ok(h)) = (u16::try_from(im.w), u16::try_from(im.h)) else {
        return Err("This picture is too big for a GIF file.".into());
    };
    let mut rgba = convert(im, Mode::Rgba).data;
    let frame = gif::Frame::from_rgba_speed(w, h, &mut rgba, 10);
    let mut out = Vec::new();
    let e = |e: gif::EncodingError| e.to_string();
    let mut encoder = gif::Encoder::new(&mut out, w, h, &[]).map_err(e)?;
    encoder.write_frame(&frame).map_err(e)?;
    drop(encoder);
    Ok(out)
}

/// The TIFF library refuses palette pictures: the same file marked as gray gives the palette's indexes.
fn palette_tiff_as_gray(raw: &[u8]) -> Option<Vec<u8>> {
    let little = raw.starts_with(b"II");
    let u16_at = |at: usize| {
        let b = raw.get(at..at + 2)?;
        Some(if little { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) })
    };
    let ifd = {
        let b = raw.get(4..8)?;
        (if little {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        }) as usize
    };
    for i in 0..usize::from(u16_at(ifd)?) {
        let at = ifd + 2 + i * 12;
        if u16_at(at)? == 262 {
            let mut copy = raw.to_vec();
            copy.get_mut(at + 8..at + 10)?.copy_from_slice(&if little { [1, 0] } else { [0, 1] });
            return Some(copy);
        }
    }
    None
}

/// TiffImagePlugin for the pictures games and editors keep: gray, palette, RGB and CMYK, with or without alpha. 16 bits a
/// value become 8, as PNG's do here.
fn decode_tiff(raw: &[u8]) -> Result<Image> {
    use tiff::decoder::Decoder;
    use tiff::tags::Tag;
    let Ok(mut d) = Decoder::new(std::io::Cursor::new(raw)) else { return py() };
    if matches!(d.find_tag_unsigned::<u16>(Tag::PhotometricInterpretation), Ok(Some(3))) {
        let Ok(Some(map)) = d.find_tag_unsigned_vec::<u16>(Tag::ColorMap) else { return py() };
        let Some(copy) = palette_tiff_as_gray(raw) else { return py() };
        return tiff_pixels(&copy, Some(map));
    }
    tiff_pixels(raw, None)
}

/// `map`: the file's colour table, its values being palette indexes.
fn tiff_pixels(raw: &[u8], map: Option<Vec<u16>>) -> Result<Image> {
    use tiff::ColorType as C;
    use tiff::decoder::{Decoder, DecodingResult as R};
    let Ok(mut d) = Decoder::new(std::io::Cursor::new(raw)) else { return py() };
    let (Ok((w, h)), Ok(color)) = (d.dimensions(), d.colortype()) else { return py() };
    let (w, h) = (w as usize, h as usize);
    let values = match d.read_image() {
        Ok(R::U8(v)) => v,
        Ok(R::U16(v)) => v.iter().map(|x| (x >> 8) as u8).collect(),
        _ => return py(),
    };
    let bits = usize::from(color.bit_depth());
    let samples = usize::from(color.num_samples());
    // 1, 2 and 4 bits a value: one byte each, the rows being packed to whole bytes
    let values = if bits < 8 {
        let stride = (w * samples * bits).div_ceil(8);
        let top = (1u16 << bits) - 1;
        let scale = if map.is_some() { 1 } else { 255 / top };
        let mut out = Vec::with_capacity(w * h * samples);
        for y in 0..h {
            let Some(line) = values.get(y * stride..(y + 1) * stride) else { return py() };
            for i in 0..w * samples {
                let at = i * bits;
                let v = (u16::from(line[at / 8]) >> (8 - bits - at % 8)) & top;
                out.push((v * scale) as u8);
            }
        }
        out
    } else {
        values
    };
    if values.len() < w * h * samples {
        return py();
    }
    let (mode, data, palette) = match (color, map) {
        (C::Gray(depth), Some(map)) => {
            let n = 1usize << depth;
            if map.len() < n * 3 {
                return py();
            }
            let shown = |i: usize, band: usize| (map[band * n + i] >> 8) as u8;
            let data = values.iter().flat_map(|v| [0, 1, 2].map(|b| shown(usize::from(*v), b))).collect();
            (Mode::Rgb, data, true)
        }
        (C::Gray(_), None) => (Mode::L, values, false),
        (C::GrayA(_) | C::Multiband { num_samples: 2, .. }, None) => (Mode::La, values, false),
        (C::RGB(_), None) => (Mode::Rgb, values, false),
        (C::RGBA(_), None) => (Mode::Rgba, values, false),
        (C::CMYK(_), None) => (Mode::Rgb, cmyk_to_rgb(&values), false),
        _ => return py(),
    };
    Ok(Image { w, h, mode, data, icc: None, palette, key: None })
}

/// The picture as an uncompressed TIFF file, as Pillow saves one.
pub fn encode_tiff(im: &Image) -> Result<Vec<u8>> {
    use tiff::encoder::{TiffEncoder, colortype};
    let (w, h) = (im.w as u32, im.h as u32);
    let mut out = std::io::Cursor::new(Vec::new());
    let e = |e: tiff::TiffError| e.to_string();
    let mut t = TiffEncoder::new(&mut out).map_err(e)?;
    match im.mode {
        Mode::L => t.write_image::<colortype::Gray8>(w, h, &im.data).map_err(e)?,
        Mode::Rgb => t.write_image::<colortype::RGB8>(w, h, &im.data).map_err(e)?,
        Mode::Rgba => t.write_image::<colortype::RGBA8>(w, h, &im.data).map_err(e)?,
        Mode::La => t.write_image::<colortype::RGBA8>(w, h, &convert(im, Mode::Rgba).data).map_err(e)?,
    }
    Ok(out.into_inner())
}

/// A picture file's content, in the modes this code handles.
pub fn decode(raw: &[u8]) -> Result<Image> {
    if raw.starts_with(PACKED) {
        return unpack(raw);
    }
    if is_jpeg(raw) {
        return decode_jpeg(raw);
    }
    if raw.len() > 12 && &raw[..4] == b"RIFF" && &raw[8..12] == b"WEBP" {
        return decode_webp(raw);
    }
    if is_bmp(raw) {
        return decode_bmp(raw);
    }
    if is_gif(raw) {
        return decode_gif(raw);
    }
    if is_tiff(raw) {
        return decode_tiff(raw);
    }
    if !raw.starts_with(b"\x89PNG\r\n\x1a\n") {
        return py(); // other formats
    }
    let mut d = png::Decoder::new(std::io::Cursor::new(raw));
    d.set_transformations(png::Transformations::IDENTITY);
    let Ok(head) = d.read_header_info() else { return py() };
    let (color, depth) = (head.color_type, head.bit_depth);
    use png::BitDepth::{Eight, Sixteen};
    use png::ColorType as C;
    let palette = color == C::Indexed;
    let mut d = png::Decoder::new(std::io::Cursor::new(raw));
    match (color, depth) {
        // 1, 2 and 4 bits a pixel become 8, as Pillow reads them
        (C::Indexed, _) | (C::Grayscale, png::BitDepth::One | png::BitDepth::Two | png::BitDepth::Four) => {
            d.set_transformations(png::Transformations::EXPAND)
        }
        (C::Grayscale | C::Rgb, Eight) => d.set_transformations(png::Transformations::IDENTITY),
        (C::GrayscaleAlpha | C::Rgba, Eight) => d.set_transformations(png::Transformations::IDENTITY),
        (_, Sixteen) => d.set_transformations(png::Transformations::STRIP_16), // the high byte of each value
        _ => return py(),
    }
    let Ok(mut reader) = d.read_info() else { return py() };
    // the colour key comes after the header: read here, for 8-bit pictures without an alpha band
    let key = match (color, depth) {
        // the reading library keeps an 8-bit key's values first, in single bytes
        (C::Grayscale, Eight) => reader.info().trns.as_ref().and_then(|t| t.get(..1)).map(<[u8]>::to_vec),
        (C::Rgb, Eight) => reader.info().trns.as_ref().and_then(|t| t.get(..3)).map(<[u8]>::to_vec),
        _ => None,
    };
    let Some(size) = reader.output_buffer_size() else { return py() };
    let mut data = vec![0; size];
    let Ok(out) = reader.next_frame(&mut data) else { return py() };
    data.truncate(out.buffer_size());
    let mode = match out.color_type {
        C::Grayscale => Mode::L,
        C::GrayscaleAlpha => Mode::La,
        C::Rgb => Mode::Rgb,
        C::Rgba => Mode::Rgba,
        C::Indexed => return py(),
    };
    if palette && out.bit_depth != png::BitDepth::Eight {
        return py();
    }
    let icc = reader.info().icc_profile.as_ref().map(|c| c.to_vec());
    Ok(Image { w: out.width as usize, h: out.height as usize, mode, data, icc, palette, key })
}

pub fn load(path: &Path) -> Result<Image> {
    match std::fs::read(path) {
        Ok(raw) => decode(&raw),
        Err(_) => py(),
    }
}

/// The picture as a PNG file. A palette picture stays one, whatever order its colours come in.
pub fn encode(im: &Image) -> Result<Vec<u8>> {
    use std::borrow::Cow;
    let mut out = Vec::new();
    let mut info = png::Info::with_size(im.w as u32, im.h as u32);
    info.color_type = match im.mode {
        Mode::L => png::ColorType::Grayscale,
        Mode::La => png::ColorType::GrayscaleAlpha,
        Mode::Rgb => png::ColorType::Rgb,
        Mode::Rgba => png::ColorType::Rgba,
    };
    info.bit_depth = png::BitDepth::Eight;
    info.icc_profile = im.icc.as_deref().map(Cow::Borrowed);
    info.trns = im.key.as_ref().map(|k| k.iter().flat_map(|v| [0, *v]).collect::<Vec<u8>>().into());
    let indexed = if im.palette { palette_of(im) } else { None };
    if let Some((colors, _)) = &indexed {
        info.color_type = png::ColorType::Indexed;
        info.palette = Some(colors.iter().flat_map(|c| [c[0], c[1], c[2]]).collect::<Vec<u8>>().into());
        if colors.iter().any(|c| c[3] != 255) {
            info.trns = Some(colors.iter().map(|c| c[3]).collect::<Vec<u8>>().into());
        }
    }
    let mut e = png::Encoder::with_info(&mut out, info).map_err(|e| e.to_string())?;
    e.set_compression(png::Compression::Balanced);
    let mut w = e.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(indexed.as_ref().map_or(&im.data, |x| &x.1)).map_err(|e| e.to_string())?;
    w.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

/// The picture as a JPEG file, as Pillow's `save(format="JPEG", quality=95)` makes one (same settings, not the same bytes).
pub fn encode_jpeg(im: &Image) -> Result<Vec<u8>> {
    use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
    let rgb;
    let (pixels, color) = match im.mode {
        Mode::L => (im, ColorType::Luma),
        Mode::Rgb => (im, ColorType::Rgb),
        _ => {
            rgb = convert(im, Mode::Rgb);
            (&rgb, ColorType::Rgb)
        }
    };
    let mut out = Vec::new();
    let mut e = Encoder::new(&mut out, 95);
    e.set_sampling_factor(SamplingFactor::F_2_2);
    if let Some(icc) = &im.icc {
        e.add_icc_profile(icc).map_err(|e| e.to_string())?;
    }
    e.encode(&pixels.data, im.w as u16, im.h as u16, color).map_err(|e| e.to_string())?;
    Ok(out)
}

/// L24 of Convert.c: the luminance of a colour.
fn luma(r: u8, g: u8, b: u8) -> u8 {
    ((r as u32 * 19595 + g as u32 * 38470 + b as u32 * 7471 + 0x8000) >> 16) as u8
}

/// `im.convert(mode)`
pub fn convert(im: &Image, mode: Mode) -> Image {
    if im.mode == mode {
        let mut same = im.clone();
        same.palette = false;
        return same;
    }
    let (from, to) = (im.mode.bands(), mode.bands());
    let mut data = Vec::with_capacity(im.w * im.h * to);
    let keyed = |p: &[u8]| im.key.as_deref() == Some(p);
    for p in im.data.chunks_exact(from) {
        let (r, g, b) = if from >= 3 { (p[0], p[1], p[2]) } else { (p[0], p[0], p[0]) };
        let a = if im.mode.has_alpha() {
            p[from - 1]
        } else if keyed(p) {
            0
        } else {
            255
        };
        match mode {
            Mode::L => data.push(if from >= 3 { luma(r, g, b) } else { r }),
            Mode::La => data.extend_from_slice(&[if from >= 3 { luma(r, g, b) } else { r }, a]),
            Mode::Rgb => data.extend_from_slice(&[r, g, b]),
            Mode::Rgba => data.extend_from_slice(&[r, g, b, a]),
        }
    }
    Image { w: im.w, h: im.h, mode, data, icc: im.icc.clone(), palette: false, key: None }
}

fn shift_div255(a: u32) -> u32 {
    ((a >> 8) + a) >> 8
}

/// MULDIV255
fn muldiv255(a: u32, b: u32) -> u32 {
    shift_div255(a * b + 128)
}

/// BLEND of Paste.c: `over` on `under` through mask `m`.
fn blend(m: u32, under: u32, over: u32) -> u8 {
    shift_div255(under * (255 - m) + over * m + 128) as u8
}

/// RGBA → RGBa: colours multiplied by their alpha.
fn premultiply(im: &mut Image) {
    for p in im.data.as_chunks_mut::<4>().0.iter_mut() {
        let a = p[3] as u32;
        if a != 255 {
            for c in &mut p[..3] {
                *c = muldiv255(*c as u32, a) as u8;
            }
        }
    }
}

/// RGBa → RGBA
fn unpremultiply(im: &mut Image) {
    for p in im.data.as_chunks_mut::<4>().0.iter_mut() {
        let a = p[3] as u32;
        if a != 255 && a != 0 {
            for c in &mut p[..3] {
                *c = (*c as u32 * 255 / a).min(255) as u8;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Filter {
    Bicubic,
    Lanczos,
}

impl Filter {
    fn support(self) -> f64 {
        match self {
            Filter::Bicubic => 2.0,
            Filter::Lanczos => 3.0,
        }
    }

    fn weight(self, x: f64) -> f64 {
        match self {
            Filter::Bicubic => {
                const A: f64 = -0.5;
                let x = x.abs();
                if x < 1.0 {
                    ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0
                } else if x < 2.0 {
                    (((x - 5.0) * x + 8.0) * x - 4.0) * A
                } else {
                    0.0
                }
            }
            Filter::Lanczos => {
                let sinc = |x: f64| {
                    if x == 0.0 {
                        1.0
                    } else {
                        let v = x * std::f64::consts::PI;
                        v.sin() / v
                    }
                };
                if (-3.0..3.0).contains(&x) { sinc(x) * sinc(x / 3.0) } else { 0.0 }
            }
        }
    }
}

const PRECISION_BITS: u32 = 32 - 8 - 2;

/// precompute_coeffs + normalize_coeffs_8bpc: for each output pixel (first input pixel, how many, weights).
fn coefficients(
    in_size: usize,
    in0: f32,
    in1: f32,
    out_size: usize,
    f: Filter,
) -> (usize, Vec<(usize, usize)>, Vec<i32>) {
    let scale = (in1 - in0) as f64 / out_size as f64;
    let filterscale = scale.max(1.0);
    let support = f.support() * filterscale;
    let ksize = support.ceil() as usize * 2 + 1;
    let mut bounds = Vec::with_capacity(out_size);
    let mut kk = vec![0i32; out_size * ksize];
    let mut k = vec![0f64; ksize];
    for xx in 0..out_size {
        let center = in0 as f64 + (xx as f64 + 0.5) * scale;
        let ss = 1.0 / filterscale;
        let xmin = ((center - support + 0.5) as i64).max(0);
        let xmax = ((center + support + 0.5) as i64).min(in_size as i64) - xmin;
        let n = xmax.max(0) as usize;
        let mut ww = 0.0;
        for (x, w) in k.iter_mut().enumerate().take(n) {
            *w = f.weight((x as f64 + xmin as f64 - center + 0.5) * ss);
            ww += *w;
        }
        for (x, w) in k.iter().enumerate().take(n) {
            let v = if ww != 0.0 { *w / ww } else { *w };
            let scaled = v * (1u32 << PRECISION_BITS) as f64;
            kk[xx * ksize + x] = if v < 0.0 { (-0.5 + scaled) as i32 } else { (0.5 + scaled) as i32 };
        }
        bounds.push((xmin as usize, n));
    }
    (ksize, bounds, kk)
}

fn clip8(v: i32) -> u8 {
    (v >> PRECISION_BITS).clamp(0, 255) as u8
}

/// `im.im.resize(size, filter, box)`, on the bands as they are.
fn resample(im: &Image, w: usize, h: usize, f: Filter, bx: [f32; 4]) -> Image {
    let b = im.mode.bands();
    let need_h = w != im.w || bx[0] != 0.0 || bx[2] != w as f32;
    let need_v = h != im.h || bx[1] != 0.0 || bx[3] != h as f32;
    if !need_h && !need_v {
        let mut c = im.clone();
        c.icc = im.icc.clone();
        return c;
    }
    let (ks_h, bounds_h, kk_h) = coefficients(im.w, bx[0], bx[2], w, f);
    let (ks_v, mut bounds_v, kk_v) = coefficients(im.h, bx[1], bx[3], h, f);
    let first = bounds_v[0].0;
    let last = bounds_v[h - 1].0 + bounds_v[h - 1].1;
    let round = 1i32 << (PRECISION_BITS - 1);
    let (mut data, mut cur_w, mut cur_h) = (im.data.clone(), im.w, im.h);
    if need_h {
        for v in &mut bounds_v {
            v.0 -= first;
        }
        let rows = last - first;
        let mut out = vec![0u8; w * rows * b];
        for y in 0..rows {
            let line = &im.data[(y + first) * im.w * b..(y + first + 1) * im.w * b];
            for (xx, (xmin, n)) in bounds_h.iter().enumerate() {
                let k = &kk_h[xx * ks_h..xx * ks_h + n];
                for c in 0..b {
                    let mut ss = round;
                    for (x, w8) in k.iter().enumerate() {
                        ss = ss.wrapping_add(line[(x + xmin) * b + c] as i32 * *w8);
                    }
                    out[(y * w + xx) * b + c] = clip8(ss);
                }
            }
        }
        data = out;
        cur_w = w;
        cur_h = rows;
    }
    if need_v {
        let mut out = vec![0u8; cur_w * h * b];
        for (yy, (ymin, n)) in bounds_v.iter().enumerate() {
            let k = &kk_v[yy * ks_v..yy * ks_v + n];
            for i in 0..cur_w * b {
                let mut ss = round;
                for (y, w8) in k.iter().enumerate() {
                    ss = ss.wrapping_add(data[(y + ymin) * cur_w * b + i] as i32 * *w8);
                }
                out[yy * cur_w * b + i] = clip8(ss);
            }
        }
        data = out;
        cur_h = h;
    }
    Image { w: cur_w, h: cur_h, mode: im.mode, data, icc: im.icc.clone(), palette: false, key: None }
}

/// Image.reduce: each block of (fx, fy) pixels one pixel; the last blocks may be smaller.
fn reduce(im: &Image, fx: usize, fy: usize) -> Image {
    let b = im.mode.bands();
    let (w, h) = (im.w.div_ceil(fx), im.h.div_ceil(fy));
    let mut data = vec![0u8; w * h * b];
    for y in 0..h {
        let rows = y * fy..((y + 1) * fy).min(im.h);
        for x in 0..w {
            let cols = x * fx..((x + 1) * fx).min(im.w);
            let n = (rows.len() * cols.len()) as u32;
            // division_UINT32: 2^32 / (256 n) in single precision
            let multiplier = (4_294_967_296f32 / (256 * n) as f32) as u32;
            for c in 0..b {
                let mut ss = n / 2;
                for yy in rows.clone() {
                    for xx in cols.clone() {
                        ss += im.data[(yy * im.w + xx) * b + c] as u32;
                    }
                }
                data[(y * w + x) * b + c] = (ss.wrapping_mul(multiplier) >> 24) as u8;
            }
        }
    }
    Image { w, h, mode: im.mode, data, icc: im.icc.clone(), palette: false, key: None }
}

/// `im.resize(size, filter)`, with thumbnail's reducing_gap=2.0 when given (Pillow doesn't use it for RGBA).
/// Pillow's resize of a palette picture: the nearest pixel, never a blend (ImagingScaleAffine).
pub fn resize_nearest(im: &Image, w: usize, h: usize) -> Image {
    let table = |from: usize, to: usize| -> Vec<usize> {
        let step = from as f64 / to as f64;
        let mut at = step * 0.5;
        (0..to)
            .map(|_| {
                let v = at as usize;
                at += step;
                v.min(from - 1)
            })
            .collect()
    };
    let (xs, ys) = (table(im.w, w), table(im.h, h));
    let bands = im.mode.bands();
    let mut data = Vec::with_capacity(w * h * bands);
    for y in &ys {
        for x in &xs {
            data.extend_from_slice(&im.data[(y * im.w + x) * bands..][..bands]);
        }
    }
    Image { w, h, mode: im.mode, data, icc: im.icc.clone(), palette: im.palette, key: None }
}

pub fn resize(im: &Image, w: usize, h: usize, f: Filter, reducing_gap: Option<f64>) -> Image {
    if im.w == w && im.h == h {
        return im.clone();
    }
    let full = [0.0, 0.0, im.w as f32, im.h as f32];
    if im.mode == Mode::Rgba {
        let mut p = im.clone();
        premultiply(&mut p);
        let mut r = resample(&p, w, h, f, full);
        unpremultiply(&mut r);
        return r;
    }
    if let Some(gap) = reducing_gap {
        let factor = |input: usize, output: usize| ((input as f64 / output as f64 / gap) as usize).max(1);
        let (fx, fy) = (factor(im.w, w), factor(im.h, h));
        if fx > 1 || fy > 1 {
            let small = reduce(im, fx, fy);
            let bx = [0.0, 0.0, (im.w as f64 / fx as f64) as f32, (im.h as f64 / fy as f64) as f32];
            return resample(&small, w, h, f, bx);
        }
    }
    resample(im, w, h, f, full)
}

/// `im.thumbnail((x, y), filter)`: the size it comes to, keeping the shape.
pub fn thumbnail_size(w: usize, h: usize, x: usize, y: usize) -> Option<(usize, usize)> {
    if x >= w && y >= h {
        return None;
    }
    let aspect = w as f64 / h as f64;
    let round = |number: f64, key: &dyn Fn(f64) -> f64| -> usize {
        let (a, b) = (number.floor(), number.ceil());
        let pick = if key(b) < key(a) { b } else { a };
        (pick as i64).max(1) as usize
    };
    if x as f64 / y as f64 >= aspect {
        Some((round(y as f64 * aspect, &|n| (aspect - n / y as f64).abs()), y))
    } else {
        let key = |n: f64| if n == 0.0 { 0.0 } else { (aspect - x as f64 / n).abs() };
        Some((x, round(x as f64 / aspect, &key)))
    }
}

pub fn thumbnail(im: &Image, x: usize, y: usize, f: Filter) -> Image {
    match thumbnail_size(im.w, im.h, x, y) {
        Some((w, h)) => resize(im, w, h, f, Some(2.0)),
        None => im.clone(),
    }
}

/// ImagingHorizontalBoxBlur on one line of a single-band picture.
fn box_blur_line(line: &mut [u8], float_radius: f32, out: &mut [u8]) {
    let last = line.len() as i64 - 1;
    let radius = float_radius as i64;
    let ww = (16_777_216f32 / (float_radius * 2.0 + 1.0)) as u32;
    let fw = (16_777_216u32.wrapping_sub(((radius * 2 + 1) as u32).wrapping_mul(ww))) / 2;
    let edge_a = (radius + 1).min(last + 1);
    let edge_b = (last + 1 - radius - 1).max(0);
    let at = |i: i64| line[i as usize] as u32;
    let mut acc = at(0) * (radius as u32 + 1);
    for x in 0..edge_a - 1 {
        acc += at(x);
    }
    acc = acc.wrapping_add((at(last) as i64 * (radius - edge_a + 1)) as u32);
    let mut step = |x: i64, sub: i64, add: i64, far_l: i64, far_r: i64| {
        acc = acc.wrapping_add(at(add)).wrapping_sub(at(sub));
        let bulk = acc.wrapping_mul(ww).wrapping_add((at(far_l) + at(far_r)).wrapping_mul(fw));
        out[x as usize] = (bulk.wrapping_add(1 << 23) >> 24) as u8;
    };
    if edge_a <= edge_b {
        for x in 0..edge_a {
            step(x, 0, x + radius, 0, x + radius + 1);
        }
        for x in edge_a..edge_b {
            step(x, x - radius - 1, x + radius, x - radius - 1, x + radius + 1);
        }
        for x in edge_b..=last {
            step(x, x - radius - 1, last, x - radius - 1, last);
        }
    } else {
        for x in 0..edge_b {
            step(x, 0, x + radius, 0, x + radius + 1);
        }
        for x in edge_b..edge_a {
            step(x, 0, last, 0, last);
        }
        for x in edge_a..=last {
            step(x, x - radius - 1, last, x - radius - 1, last);
        }
    }
    line.copy_from_slice(out);
}

/// `ImageFilter.GaussianBlur(radius)` on a single-band picture: three extended box blurs each way.
pub fn gaussian_blur(data: &mut [u8], w: usize, h: usize, radius: f32) {
    if w == 0 || h == 0 {
        return;
    }
    const PASSES: usize = 3;
    let sigma2 = radius * radius / PASSES as f32;
    let big_l = (12.0 * sigma2 + 1.0).sqrt();
    let l = ((big_l - 1.0) / 2.0).floor();
    let mut a = (2.0 * l + 1.0) * (l * (l + 1.0) - 3.0 * sigma2);
    a /= 6.0 * (sigma2 - (l + 1.0) * (l + 1.0));
    let box_radius = l + a;
    let mut out = vec![0u8; w.max(h)];
    for row in data.chunks_exact_mut(w) {
        for _ in 0..PASSES {
            box_blur_line(row, box_radius, &mut out[..w]);
        }
    }
    let mut col = vec![0u8; h];
    for x in 0..w {
        for y in 0..h {
            col[y] = data[y * w + x];
        }
        for _ in 0..PASSES {
            box_blur_line(&mut col, box_radius, &mut out[..h]);
        }
        for y in 0..h {
            data[y * w + x] = col[y];
        }
    }
}

pub fn crop(im: &Image, bx: [i64; 4]) -> Image {
    let b = im.mode.bands();
    let (w, h) = ((bx[2] - bx[0]).max(0) as usize, (bx[3] - bx[1]).max(0) as usize);
    let mut data = vec![0u8; w * h * b];
    for y in 0..h {
        let sy = bx[1] + y as i64;
        if sy < 0 || sy >= im.h as i64 {
            continue;
        }
        for x in 0..w {
            let sx = bx[0] + x as i64;
            if sx >= 0 && sx < im.w as i64 {
                let (from, to) = ((sy as usize * im.w + sx as usize) * b, (y * w + x) * b);
                data[to..to + b].copy_from_slice(&im.data[from..from + b]);
            }
        }
    }
    Image { w, h, mode: im.mode, data, icc: None, palette: false, key: None }
}

pub fn paste(onto: &mut Image, im: &Image, x0: i64, y0: i64) {
    let b = im.mode.bands();
    for y in 0..im.h as i64 {
        let ty = y0 + y;
        if ty < 0 || ty >= onto.h as i64 {
            continue;
        }
        for x in 0..im.w as i64 {
            let tx = x0 + x;
            if tx >= 0 && tx < onto.w as i64 {
                let (from, to) = ((y as usize * im.w + x as usize) * b, (ty as usize * onto.w + tx as usize) * b);
                onto.data[to..to + b].copy_from_slice(&im.data[from..from + b]);
            }
        }
    }
}

const KEYS: [[u8; 3]; 3] = [[0, 255, 0], [255, 0, 255], [0, 0, 255]];

/// imageai.chroma_key_for: a key colour far from every visible colour of the crop, or None when it is (nearly) opaque.
pub fn chroma_key_for(crop: &Image) -> Option<[u8; 3]> {
    let see_through = crop.data.as_chunks::<4>().0.iter().filter(|p| p[3] < 200).count();
    if (see_through as f64 / (crop.w * crop.h).max(1) as f64) < 0.05 {
        return None;
    }
    let small = thumbnail(crop, 96, 96, Filter::Bicubic);
    let px: Vec<&[u8; 4]> = small.data.as_chunks::<4>().0.iter().filter(|p| p[3] > 128).collect();
    let gap = |k: &[u8; 3]| -> i32 {
        px.iter().map(|p| (0..3).map(|i| (p[i] as i32 - k[i] as i32).abs()).max().unwrap_or(0)).min().unwrap_or(255)
    };
    let mut best = KEYS[0];
    for k in &KEYS[1..] {
        if gap(k) > gap(&best) {
            best = *k;
        }
    }
    Some(best)
}

/// imageai.despill: the key colour's tint removed from semi-transparent strokes.
pub fn despill(im: &mut Image, key: [u8; 3]) {
    let hot: Vec<usize> = (0..3).filter(|i| key[*i] == 255).collect();
    let cold: Vec<usize> = (0..3).filter(|i| key[*i] != 255).collect();
    for p in im.data.as_chunks_mut::<4>().0.iter_mut() {
        let reference = cold.iter().map(|i| p[*i]).max().unwrap_or(0);
        if hot.len() == 1 {
            p[hot[0]] = p[hot[0]].min(reference);
        } else if p[3] < 255 {
            for i in &hot {
                p[*i] = p[*i].min(reference);
            }
        }
    }
}

/// imageai.composite_region: the edited crop pasted back, limited to the text box grown by `pad` (feathered inward,
/// never past the crop) so nothing further out changes.
fn composite_region(out: &mut Image, cb: [i64; 4], edited: &Image, tb: [i64; 4], feather: i64, pad: i64) {
    let (x0, y0, x1, y1) =
        ((tb[0] - pad).max(cb[0]), (tb[1] - pad).max(cb[1]), (tb[2] + pad).min(cb[2]), (tb[3] + pad).min(cb[3]));
    let (mw, mh) = (edited.w, edited.h);
    let mut mask = vec![0u8; mw * mh];
    let (iw, ih) = ((x1 - x0).max(1), (y1 - y0).max(1));
    let (ox, oy) = (x0 - cb[0], y0 - cb[1]);
    let inside = |x: i64, y: i64| x >= ox && x < ox + iw && y >= oy && y < oy + ih;
    for y in 0..mh {
        for x in 0..mw {
            if inside(x as i64, y as i64) {
                mask[y * mw + x] = 255;
            }
        }
    }
    if feather != 0 {
        let mut blurred = mask.clone();
        gaussian_blur(&mut blurred, mw, mh, feather as f32);
        for (m, b) in mask.iter_mut().zip(blurred) {
            *m = blend(*m as u32, 0, b as u32); // blur only inside the box
        }
    }
    let mut region = crop(out, cb);
    let mut over = convert(edited, Mode::Rgba);
    if over.data.as_chunks::<4>().0.iter().all(|p| p[3] == 255) {
        // an opaque result on an opaque picture: keep the original transparency (models return opaque images)
        for (o, r) in over.data.as_chunks_mut::<4>().0.iter_mut().zip(region.data.as_chunks::<4>().0.iter()) {
            o[3] = r[3];
        }
    } else if let Some(key) = chroma_key_for(&region) {
        // a chroma-keyed result carries its own alpha, so the old lettering is replaced, not shown through; the key
        // is re-derived from the original crop (same choice as when it was sent) to clean any tint
        despill(&mut over, key);
    }
    for (i, m) in mask.iter().enumerate() {
        for c in 0..4 {
            let at = i * 4 + c;
            region.data[at] = blend(*m as u32, region.data[at] as u32, over.data[at] as u32);
        }
    }
    paste(out, &region, cb[0], cb[1]);
}

fn int_of(v: &Value) -> Result<i64> {
    match v {
        Value::Number(n) => match n.as_i64() {
            Some(i) => Ok(i),
            None => n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64).ok_or(CANT_READ.to_string()),
        },
        Value::String(s) => s.trim().parse().map_err(|_| CANT_READ.to_string()),
        Value::Bool(b) => Ok(*b as i64),
        _ => py(),
    }
}

fn four(v: Option<&Value>) -> Result<[i64; 4]> {
    let a = v.and_then(Value::as_array).filter(|a| a.len() == 4).ok_or(CANT_READ)?;
    Ok([int_of(&a[0])?, int_of(&a[1])?, int_of(&a[2])?, int_of(&a[3])?])
}

/// images.clamp_box: normalized and trimmed to the picture.
pub fn clamp_box(v: Option<&Value>, w: usize, h: usize) -> Result<[i64; 4]> {
    let a = v.and_then(Value::as_array).filter(|a| a.len() == 4).ok_or(CANT_READ)?;
    let mut b = [0i64; 4];
    for (i, x) in a.iter().enumerate() {
        b[i] = x.as_f64().ok_or(CANT_READ)?.round_ties_even() as i64;
    }
    let (x0, x1) = (b[0].min(b[2]), b[0].max(b[2]));
    let (y0, y1) = (b[1].min(b[3]), b[1].max(b[3]));
    Ok([x0.max(0), y0.max(0), x1.min(w as i64), y1.min(h as i64)])
}

fn tuple4(b: [i64; 4]) -> String {
    format!("({}, {}, {}, {})", b[0], b[1], b[2], b[3])
}

/// A region's saved picture: its result_path, else its result.
fn result_of(r: &Value) -> std::path::PathBuf {
    let text = |k: &str| r.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
    std::path::PathBuf::from(text("result_path").or(text("result")).unwrap_or(""))
}

/// images._hex: #RRGGBB or #RRGGBBAA.
fn hex_color(c: &str) -> Result<[u8; 4]> {
    let c = c.trim_start_matches('#');
    let full = if c.len() == 6 { format!("{c}ff") } else { c.to_string() };
    let byte = |i: usize| full.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok()).ok_or(CANT_READ);
    Ok([byte(0)?, byte(2)?, byte(4)?, byte(6)?])
}

/// images.sample_fill: the median colour of the box border, a neutral way to cover old text on flat panels.
fn sample_fill(im: &Image, b: [i64; 4]) -> [u8; 4] {
    let [x0, y0, x1, y1] = b;
    let strips = [
        [x0, y0, x1, (y0 + 2).min(y1)],
        [x0, (y1 - 2).max(y0), x1, y1],
        [x0, y0, (x0 + 2).min(x1), y1],
        [(x1 - 2).max(x0), y0, x1, y1],
    ];
    let mut medians = Vec::new();
    for s in strips {
        // ImageStat's median: the first value where more than half of the count has been passed
        let mut hist = [[0usize; 256]; 4];
        for y in s[1]..s[3] {
            for x in s[0]..s[2] {
                let at = (y as usize * im.w + x as usize) * 4;
                for (c, h) in hist.iter_mut().enumerate() {
                    h[im.data[at + c] as usize] += 1;
                }
            }
        }
        let half = ((s[2] - s[0]) * (s[3] - s[1])) as usize / 2;
        let median = |h: &[usize; 256]| {
            let mut sum = 0;
            for (v, n) in h.iter().enumerate() {
                sum += n;
                if sum > half {
                    return v as u8;
                }
            }
            0
        };
        medians.push([median(&hist[0]), median(&hist[1]), median(&hist[2]), median(&hist[3])]);
    }
    let mut out = [0; 4];
    for (c, v) in out.iter_mut().enumerate() {
        let mut values: Vec<u8> = medians.iter().map(|m| m[c]).collect();
        values.sort_unstable();
        *v = values[values.len() / 2];
    }
    out
}

/// AlphaComposite.c: one colour over the pixels of a rectangle (inclusive of its far edge, as ImageDraw.rectangle is).
fn composite_rectangle(out: &mut Image, b: [i64; 4], src: [u8; 4]) {
    if src[3] == 0 {
        return;
    }
    const BITS: u32 = 7;
    let (w, h) = (out.w as i64, out.h as i64);
    for y in b[1].max(0)..=b[3].min(h - 1) {
        for x in b[0].max(0)..=b[2].min(w - 1) {
            let d = &mut out.data[((y * w + x) * 4) as usize..((y * w + x) * 4 + 4) as usize];
            let sa = src[3] as u32;
            let outa255 = sa * 255 + d[3] as u32 * (255 - sa);
            let coef1 = sa * 255 * 255 * (1 << BITS) / outa255;
            let coef2 = 255 * (1 << BITS) - coef1;
            for c in 0..3 {
                let t = src[c] as u32 * coef1 + d[c] as u32 * coef2;
                d[c] = (shift_div255(t + (0x80 << BITS)) >> BITS) as u8;
            }
            d[3] = shift_div255(outa255 + 0x80) as u8;
        }
    }
}

/// fill_mask_L of Paste.c on an RGBA picture: where the picture is fully transparent the colour replaces what is there,
/// and only the alpha follows the mask.
fn draw_mask(out: &mut Image, m: &crate::text::font::Mask, x: i64, y: i64, ink: [u8; 4]) {
    for my in 0..m.h as i64 {
        let oy = y + my;
        if oy < 0 || oy >= out.h as i64 {
            continue;
        }
        for mx in 0..m.w as i64 {
            let ox = x + mx;
            if ox < 0 || ox >= out.w as i64 {
                continue;
            }
            let mask = m.data[(my * m.w as i64 + mx) as usize] as u32;
            let at = (oy as usize * out.w + ox as usize) * 4;
            let was_clear = out.data[at + 3] == 0;
            for (c, value) in ink.iter().enumerate() {
                let cm = if c != 3 && mask != 0 && was_clear { 255 } else { mask };
                out.data[at + c] = blend(cm, out.data[at + c] as u32, *value as u32);
            }
        }
    }
}

/// images.render_edit, the rest: a box covered with a colour and lettering drawn with a font.
fn draw_region(out: &mut Image, r: &Value, bx: [i64; 4], problems: &mut Vec<String>) -> Result<()> {
    let [x0, y0, x1, y1] = bx;
    let fill = match r.get("fill") {
        None => Some("sample"),
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Null) => None,
        Some(_) => return py(),
    };
    match fill {
        Some("sample") => {
            let c = sample_fill(out, bx);
            composite_rectangle(out, bx, c);
        }
        Some("none") | Some("") | None => {}
        Some(c) => composite_rectangle(out, bx, hex_color(c)?),
    }
    let text = match r.get("text") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return py(),
    };
    if text.is_empty() {
        return Ok(());
    }
    let size = match r.get("size").filter(|v| crate::library::truthy(v)) {
        Some(v) => int_of(v)?,
        None => 10.max((((y1 - y0) as f64) * 0.6) as i64),
    };
    let chosen = r.get("font").and_then(Value::as_str).filter(|s| !s.is_empty());
    // Pillow also looks a bare name up among the system's fonts
    let found = chosen.filter(|f| !Path::new(f).is_file()).and_then(crate::text::font::find_system);
    let font = crate::text::font::Font::load(found.as_deref().or(chosen.map(Path::new)), size)?;
    let lines: Vec<&str> = text.split('\n').collect();
    let mut boxes = Vec::with_capacity(lines.len());
    for ln in &lines {
        boxes.push(font.text_box(ln)?);
    }
    let gap = ((size as f64) * 0.2) as i64;
    let total_h: i64 = boxes.iter().map(|b| b[3] - b[1]).sum::<i64>() + (lines.len() as i64 - 1) * gap;
    let widest = boxes.iter().map(|b| b[2] - b[0]).max().unwrap_or(0);
    if widest > x1 - x0 || total_h > y1 - y0 {
        problems.push(format!(
            "text clipped in region {}: needs {widest}×{total_h}px, has {}×{}px (reduce size {size} or shorten text)",
            tuple4(bx),
            x1 - x0,
            y1 - y0
        ));
    }
    let word = |k: &str, default: &'static str| match r.get(k) {
        None => Ok(default.to_string()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => py(),
    };
    let ink = hex_color(&word("color", "#ffffffff")?)?;
    let stroke_ink = hex_color(&word("stroke_color", "#000000ff")?)?;
    let stroke = r.get("stroke").map_or(Ok(0), int_of)?;
    let (align, valign) = (word("align", "center")?, word("valign", "middle")?);
    let mut y = if valign == "middle" { y0 + (y1 - y0 - total_h).div_euclid(2) } else { y0 };
    for (ln, bb) in lines.iter().zip(&boxes) {
        let w = bb[2] - bb[0];
        let x = match align.as_str() {
            "center" => x0 + (x1 - x0 - w).div_euclid(2),
            "right" => x1 - w,
            _ => x0,
        };
        let (dx, dy) = (x - bb[0], y - bb[1]);
        if stroke != 0 {
            let m = font.render(ln, stroke)?;
            draw_mask(out, &m, dx + m.x, dy + m.y, stroke_ink);
        }
        if stroke == 0 || ink != stroke_ink {
            let m = font.render(ln, 0)?;
            draw_mask(out, &m, dx + m.x, dy + m.y, ink);
        }
        y += bb[3] - bb[1] + gap;
    }
    Ok(())
}

/// images.render_edit: the regions of a spec on a copy of the picture. (picture, problems).
pub fn render_edit(im: &Image, spec: &Value) -> Result<(Image, Vec<String>)> {
    let mut out = convert(im, Mode::Rgba);
    let mut problems = Vec::new();
    for r in spec.get("regions").and_then(Value::as_array).into_iter().flatten() {
        let bx = clamp_box(r.get("box"), im.w, im.h)?;
        if !(bx[0] < bx[2] && bx[1] < bx[3]) {
            let shown: Vec<String> =
                r.get("box").and_then(Value::as_array).into_iter().flatten().map(repr_value).collect();
            problems.push(format!("region ({}) outside image {}", shown.join(", "), im.size_text()));
            continue;
        }
        let res = result_of(r);
        let name = res.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match r.get("mode").and_then(Value::as_str) {
            Some("ai") => {
                if !res.is_file() {
                    problems
                        .push(format!("AI result for region {} is missing ({name}); generate it again", tuple4(bx)));
                    continue;
                }
                let edited = load(&res)?;
                let cb = four(r.get("crop_box"))?;
                if edited.w as i64 != cb[2] - cb[0] || edited.h as i64 != cb[3] - cb[1] {
                    problems.push(format!(
                        "AI result for region {} has the wrong size {}",
                        tuple4(bx),
                        edited.size_text()
                    ));
                    continue;
                }
                let number = |k: &str, default: i64| r.get(k).map_or(Ok(default), int_of);
                composite_region(&mut out, cb, &edited, bx, number("feather", 4)?, number("pad", 0)?);
            }
            Some("copy") => {
                if !res.is_file() {
                    problems.push(format!(
                        "copied lettering for region {} is missing; redraw the picture again",
                        tuple4(bx)
                    ));
                    continue;
                }
                let pixels = convert(&load(&res)?, Mode::Rgba);
                if pixels.w as i64 != bx[2] - bx[0] || pixels.h as i64 != bx[3] - bx[1] {
                    problems.push(format!(
                        "copied lettering for region {} has the wrong size {}",
                        tuple4(bx),
                        pixels.size_text()
                    ));
                    continue;
                }
                paste(&mut out, &pixels, bx[0], bx[1]);
            }
            _ => draw_region(&mut out, r, bx, &mut problems)?,
        }
    }
    if im.palette {
        out = crate::pictures::quantize::to_palette(&out);
    } else if matches!(im.mode, Mode::Rgb | Mode::L) {
        out = convert(&out, im.mode);
    }
    Ok((out, problems))
}

/// images.check_edit
fn check_edit(original: &Image, edited: &Image, spec: &Value) -> Result<Vec<String>> {
    let mut problems = Vec::new();
    if original.w != edited.w || original.h != edited.h {
        problems.push(format!("dimensions changed {} → {}", original.size_text(), edited.size_text()));
    }
    // a palette picture keeps its transparency in the palette: to Pillow it has no alpha band
    let alpha = |im: &Image| !im.palette && im.mode.has_alpha();
    if alpha(original) != alpha(edited) {
        let name = |im: &Image| match (im.palette, im.mode) {
            (true, _) => "P",
            (_, Mode::L) => "L",
            (_, Mode::La) => "LA",
            (_, Mode::Rgb) => "RGB",
            (_, Mode::Rgba) => "RGBA",
        };
        problems.push(format!("alpha channel changed ({} → {})", name(original), name(edited)));
    }
    if spec.get("replacement").is_some_and(crate::library::truthy) {
        return Ok(problems);
    }
    if original.w != edited.w || original.h != edited.h {
        return py();
    }
    let (w, h) = (original.w, original.h);
    let mut keep = vec![true; w * h];
    for r in spec.get("regions").and_then(Value::as_array).into_iter().flatten() {
        let [mut x0, mut y0, mut x1, mut y1] = four(r.get("box"))?;
        let pad = r.get("pad").map_or(Ok(0), int_of)?;
        if pad != 0
            && let Some(cb) = r.get("crop_box").filter(|c| crate::library::truthy(c))
        {
            let c = four(Some(cb))?;
            (x0, y0, x1, y1) = (c[0].max(x0 - pad), c[1].max(y0 - pad), c[2].min(x1 + pad), c[3].min(y1 + pad));
        }
        if x1 < x0 || y1 < y0 {
            return py(); // Pillow refuses such a rectangle
        }
        for y in y0.max(0)..=(y1.min(h as i64 - 1)) {
            for x in x0.max(0)..=(x1.min(w as i64 - 1)) {
                keep[y as usize * w + x as usize] = false;
            }
        }
    }
    let (a, b) = (convert(original, Mode::Rgba), convert(edited, Mode::Rgba));
    let (mut left, mut top, mut right, mut bottom) = (usize::MAX, usize::MAX, 0, 0);
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if keep[i] && a.data[i * 4..i * 4 + 4] != b.data[i * 4..i * 4 + 4] {
                left = left.min(x);
                top = top.min(y);
                right = right.max(x + 1);
                bottom = bottom.max(y + 1);
            }
        }
    }
    if left != usize::MAX {
        problems.push(format!("pixels changed outside edit regions: ({left}, {top}, {right}, {bottom})"));
    }
    Ok(problems)
}

/// edited_image / apply_image_spec: a picture with its saved edits (None: it can't be made) and the problems found.
pub fn edited(original: &Image, spec: &Value) -> Result<(Option<Image>, Vec<String>)> {
    let (edited, mut problems) = match spec.get("replacement").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        Some(path) => {
            let rep = load(Path::new(path))?;
            if rep.w != original.w || rep.h != original.h {
                let msg =
                    format!("replacement size {} differs from original {}", rep.size_text(), original.size_text());
                return Ok((None, vec![msg]));
            }
            let same = rep.palette == original.palette && (rep.palette || rep.mode == original.mode);
            let shaped = match (same, original.palette) {
                (true, _) => rep,
                (false, true) => crate::pictures::quantize::to_palette(&rep),
                (false, false) => convert(&rep, original.mode),
            };
            (shaped, Vec::new())
        }
        None => render_edit(original, spec)?,
    };
    problems.extend(check_edit(original, &edited, spec)?);
    Ok((Some(edited), problems))
}

/// images.apply_image_spec on the picture's plain file bytes: the file to write, in the original's format (None: nothing
/// to write), and the problems found. Every game type's writer goes through this one.
pub fn apply_spec(raw: &[u8], spec: &Value) -> Result<(Option<Vec<u8>>, Vec<String>)> {
    let original = decode(raw)?;
    let (edited, problems) = edited(&original, spec)?;
    let Some(edited) = edited else { return Ok((None, problems)) };
    let file = if is_jpeg(raw) {
        encode_jpeg(&edited)?
    } else if is_bmp(raw) {
        encode_bmp(&edited)?
    } else if is_gif(raw) {
        encode_gif(&edited)?
    } else if is_tiff(raw) {
        encode_tiff(&edited)?
    } else {
        encode(&edited)?
    };
    Ok((Some(file), problems))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A BMP file with a palette of 16 colours, index i showing (i*10, 0, 0), 6 × 4 pixels.
    fn rle_bmp(bits: u16, compression: u32, body: &[u8]) -> Vec<u8> {
        let table: Vec<u8> = (0..16u8).flat_map(|i| [0, 0, i * 10, 0]).collect();
        let offset = (14 + 40 + table.len()) as u32;
        let mut out = b"BM".to_vec();
        for v in [offset + body.len() as u32, 0, offset, 40, 6, 4] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        for v in [compression, body.len() as u32, 2835, 2835, 16, 0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&table);
        out.extend_from_slice(body);
        out
    }

    fn reds(im: &Image) -> Vec<Vec<u8>> {
        assert_eq!(im.mode, Mode::Rgb);
        im.data
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| p[0] / 10)
            .collect::<Vec<_>>()
            .chunks(im.w)
            .map(<[u8]>::to_vec)
            .collect()
    }

    #[test]
    fn compressed_bmp_reads_as_pillow_does() {
        // bottom row: a run, three single pixels, end of line; a full run; a jump to the top row; a run; end of file
        let body = [3, 1, 0, 3, 2, 3, 4, 0, 0, 0, 6, 7, 0, 2, 1, 1, 2, 9, 0, 1];
        let im = decode(&rle_bmp(8, 1, &body)).unwrap();
        assert_eq!(reds(&im), [vec![0, 9, 9, 0, 0, 0], vec![0; 6], vec![7; 6], vec![1, 1, 1, 2, 3, 4]]);
        assert!(im.palette);
        // the same at 4 bits a pixel; a run of 3 keeps its third pixel
        let body = [3, 0x12, 0, 3, 0x34, 0x50, 0, 0, 6, 0x77, 0, 2, 1, 1, 2, 0x99, 0, 1];
        let im = decode(&rle_bmp(4, 2, &body)).unwrap();
        assert_eq!(reds(&im), [vec![0, 9, 9, 0, 0, 0], vec![0; 6], vec![7; 6], vec![1, 2, 1, 3, 4, 5]]);
        // cut short: the rest stays index 0, a broken file doesn't crash
        assert_eq!(reds(&decode(&rle_bmp(8, 1, &[2, 5])).unwrap())[3], vec![5, 5, 0, 0, 0, 0]);
        assert!(decode(&rle_bmp(8, 2, &body)).is_err());
    }

    #[test]
    fn an_edited_compressed_bmp_is_written_uncompressed() {
        let raw = rle_bmp(8, 1, &[6, 1, 0, 0, 6, 2, 0, 0, 6, 3, 0, 0, 6, 4, 0, 1]);
        let spec = serde_json::json!({"regions": [{"box": [0, 0, 2, 2], "fill": "#00ff00ff"}]});
        let (file, problems) = apply_spec(&raw, &spec).unwrap();
        assert_eq!(problems, Vec::<String>::new());
        let file = file.unwrap();
        assert_eq!(u32::from_le_bytes(file[30..34].try_into().unwrap()), 0);
        let back = convert(&decode(&file).unwrap(), Mode::Rgb);
        assert_eq!(&back.data[..3], &[0, 255, 0]);
        assert_eq!(&back.data[3 * 5..3 * 6], &[40, 0, 0]); // outside the box: as it was
    }

    fn sample(mode: Mode) -> Image {
        let (w, h) = (9, 5);
        let bands = mode.bands();
        let data = (0..w * h * bands).map(|i| (i * 37 % 251) as u8).collect();
        Image { w, h, mode, data, icc: None, palette: false, key: None }
    }

    #[test]
    fn gif_keeps_colours_and_transparency() {
        let mut im = sample(Mode::Rgba);
        for (i, p) in im.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            p[3] = if i % 2 == 0 { 255 } else { 0 };
            if i % 2 == 1 {
                p[..3].fill(0);
            }
        }
        let file = encode_gif(&im).unwrap();
        assert!(is_gif(&file));
        let back = decode(&file).unwrap();
        assert!(back.palette);
        assert_eq!((back.w, back.h, back.mode), (im.w, im.h, Mode::Rgba));
        for (a, b) in back.data.as_chunks::<4>().0.iter().zip(im.data.as_chunks::<4>().0) {
            assert_eq!(a[3], b[3]);
            if a[3] != 0 {
                assert_eq!(a, b);
            }
        }
        // nothing transparent: no alpha band
        let back = decode(&encode_gif(&sample(Mode::Rgb)).unwrap()).unwrap();
        assert_eq!(back.mode, Mode::Rgb);
        assert_eq!(back.data, sample(Mode::Rgb).data);
    }

    #[test]
    fn gif_with_too_many_colours_still_writes() {
        let (w, h) = (64, 64);
        let data: Vec<u8> = (0..w * h).flat_map(|i| [(i % 256) as u8, (i / 16) as u8, 255 - (i % 256) as u8]).collect();
        let im = Image { w, h, mode: Mode::Rgb, data, icc: None, palette: false, key: None };
        let back = decode(&encode_gif(&im).unwrap()).unwrap();
        assert_eq!((back.w, back.h), (w, h));
    }

    #[test]
    fn an_edited_gif_or_tiff_stays_in_its_format() {
        let spec = serde_json::json!({"regions": [{"box": [0, 0, 2, 2], "fill": "#00ff00ff"}]});
        let gif = encode_gif(&sample(Mode::Rgb)).unwrap();
        let (file, problems) = apply_spec(&gif, &spec).unwrap();
        let file = file.unwrap();
        assert!(is_gif(&file));
        assert_eq!(problems, Vec::<String>::new());
        assert_eq!(&decode(&file).unwrap().data[..3], &[0, 255, 0]);
        let tiff = encode_tiff(&sample(Mode::Rgb)).unwrap();
        let (file, problems) = apply_spec(&tiff, &spec).unwrap();
        let file = file.unwrap();
        assert!(is_tiff(&file));
        assert_eq!(problems, Vec::<String>::new());
        let back = decode(&file).unwrap();
        assert_eq!(&back.data[..3], &[0, 255, 0]);
        assert_eq!(back.data[3 * 9 * 4..], sample(Mode::Rgb).data[3 * 9 * 4..]);
    }

    #[test]
    fn tiff_round_trips() {
        for mode in [Mode::L, Mode::Rgb, Mode::Rgba] {
            let im = sample(mode);
            let back = decode(&encode_tiff(&im).unwrap()).unwrap();
            assert_eq!((back.w, back.h, back.mode), (im.w, im.h, mode));
            assert_eq!(back.data, im.data);
        }
        let back = decode(&encode_tiff(&sample(Mode::La)).unwrap()).unwrap();
        assert_eq!(back.mode, Mode::Rgba);
        assert!(decode(b"II*\0broken").is_err());
    }

    #[test]
    fn palette_tiff_shows_its_colours() {
        // 2 × 1 pixels, 8 bits, uncompressed, with a table where index i is (i, 255 - i, 7)
        let tags: [(u16, u16, u32); 10] = [
            (256, 3, 2),
            (257, 3, 1),
            (258, 3, 8),
            (259, 3, 1),
            (262, 3, 3),
            (273, 4, 200),
            (277, 3, 1),
            (278, 3, 1),
            (279, 4, 2),
            (320, 3, 300),
        ];
        let mut f = b"II*\0".to_vec();
        f.extend_from_slice(&8u32.to_le_bytes());
        f.extend_from_slice(&(tags.len() as u16).to_le_bytes());
        for (tag, kind, value) in tags {
            f.extend_from_slice(&tag.to_le_bytes());
            f.extend_from_slice(&kind.to_le_bytes());
            f.extend_from_slice(&(if tag == 320 { 768u32 } else { 1u32 }).to_le_bytes());
            f.extend_from_slice(&value.to_le_bytes());
        }
        f.extend_from_slice(&0u32.to_le_bytes());
        f.resize(200, 0);
        f.extend_from_slice(&[3, 200]);
        f.resize(300, 0);
        for band in 0..3u16 {
            for i in 0..256u16 {
                let v = [i, 255 - i, 7][band as usize];
                f.extend_from_slice(&(v << 8).to_le_bytes());
            }
        }
        let im = decode(&f).unwrap();
        assert!(im.palette);
        assert_eq!(im.data, [3, 252, 7, 200, 55, 7]);
    }

    #[test]
    fn cmyk_becomes_rgb_as_pillow_converts_it() {
        assert_eq!(
            cmyk_to_rgb(&[0, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 255, 128, 64, 32, 16]),
            [255, 255, 255, 0, 255, 255, 0, 0, 0, 119, 179, 209]
        );
    }

    #[test]
    fn a_font_given_by_name_alone_is_found_or_falls_back() {
        // not found: the region is still drawn, with a system font
        let original = sample(Mode::Rgb);
        let spec = serde_json::json!({"regions": [{"box": [0, 0, 8, 4], "text": "A", "size": 4,
                                                  "font": "no-such-font-anywhere.ttf"}]});
        assert!(edited(&original, &spec).is_ok());
    }

    #[test]
    fn png_round_trip() {
        let mut im = Image::new(3, 2, Mode::Rgba, 7);
        im.data[5] = 200;
        let back = decode(&encode(&im).unwrap()).unwrap();
        assert_eq!((back.w, back.h, back.mode, back.data), (3, 2, Mode::Rgba, im.data));
    }

    #[test]
    fn thumbnail_keeps_the_shape() {
        assert_eq!(thumbnail_size(816, 624, 480, 270), Some((353, 270)));
        assert_eq!(thumbnail_size(100, 50, 480, 270), None);
        assert_eq!(thumbnail_size(1000, 10, 96, 96), Some((96, 1)));
    }
}
