//! Godot's imported pictures: `.ctex` (Godot 4, `GST2`) and `.stex` (Godot 3, `GDST`). A game's `res://x.png` is a
//! small header and the picture itself inside, as a PNG or lossless WebP file. A texture the editor compressed for the
//! graphics card (Basis, S3TC, ETC…) has no such file inside; it is left alone (`parse` gives None).
//!
//! Layout, as far as this code needs it: a header, then `…, mipmaps (u32), format (u32)`, then each picture as
//! `size (u32), [tag "PNG " / "WEBP"], file`. The picture is looked for by its file signature near the start and
//! checked against that size, so the header's other fields (which differ between Godot versions) are not read. Only
//! the first picture (the full-size one) is kept when a picture is written back; the mipmap count is set to match.

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Png,
    Webp,
}

#[derive(Clone, Debug)]
pub struct Tex {
    pub kind: Kind,
    /// Godot 3 (`GDST`)
    pub v3: bool,
    size_at: usize,
    tag: usize,
    /// where the picture's file starts and ends
    pub at: usize,
    pub end: usize,
}

pub fn is_texture(name: &str) -> bool {
    let l = name.to_lowercase();
    l.ends_with(".ctex") || l.ends_with(".stex")
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Where the picture is in a texture file. `raw` may be only its first bytes when `total` is the whole file's size.
pub fn parse(raw: &[u8], total: usize) -> Option<Tex> {
    let v3 = match raw.get(..4)? {
        b"GST2" => false,
        b"GDST" => true,
        _ => return None,
    };
    let limit = raw.len().min(128);
    let (p, kind) = (16..limit).find_map(|p| {
        if raw[p..].starts_with(PNG) {
            Some((p, Kind::Png))
        } else if raw[p..].starts_with(b"RIFF") && raw.get(p + 8..p + 12) == Some(b"WEBP") {
            Some((p, Kind::Webp))
        } else {
            None
        }
    })?;
    let tag = if matches!(&raw[p - 4..p], b"PNG " | b"WEBP") { 4 } else { 0 };
    let size_at = p.checked_sub(tag + 4)?;
    let end = size_at + 4 + u32_at(raw, size_at)? as usize;
    if end > total || end < p + 12 {
        return None;
    }
    if !v3 {
        // Godot 4 says what is inside: 1 PNG, 2 WebP
        let want = if kind == Kind::Png { 1 } else { 2 };
        if u32_at(raw, 36)? != want {
            return None;
        }
    }
    Some(Tex { kind, v3, size_at, tag, at: p, end })
}

/// The picture's own file (PNG or WebP).
pub fn image<'a>(raw: &'a [u8], t: &Tex) -> &'a [u8] {
    &raw[t.at..t.end]
}

/// The texture with `png` as its picture. None when this kind of texture can't be written (a Godot 3 WebP one).
pub fn rewrite(raw: &[u8], t: &Tex, png: &[u8]) -> Option<Vec<u8>> {
    if t.v3 && t.kind == Kind::Webp {
        return None;
    }
    let mut out = raw.get(..t.size_at)?.to_vec();
    // the mipmap count sits two fields before the picture: extra mipmaps in Godot 4, all pictures in Godot 3
    let count = t.size_at.checked_sub(8)?;
    out.get_mut(count..count + 4)?.copy_from_slice(&u32::from(t.v3).to_le_bytes());
    if !t.v3 && t.kind == Kind::Webp {
        out.get_mut(36..40)?.copy_from_slice(&1u32.to_le_bytes());
    }
    let tag: &[u8] = if t.tag == 4 { b"PNG " } else { b"" };
    out.extend_from_slice(&((tag.len() + png.len()) as u32).to_le_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(png);
    Some(out)
}

/// A picture's size from the first bytes of its file.
pub fn dimensions(head: &[u8]) -> Option<(u32, u32)> {
    let be = |at: usize| Some(u32::from_be_bytes(head.get(at..at + 4)?.try_into().ok()?));
    if head.starts_with(PNG) {
        return Some((be(16)?, be(20)?));
    }
    if head.len() > 30 && head.starts_with(b"RIFF") && &head[8..12] == b"WEBP" {
        let n = |at: usize, bytes: usize| head[at..at + bytes].iter().rev().fold(0u32, |a, b| (a << 8) | *b as u32);
        return match &head[12..16] {
            b"VP8X" => Some((n(24, 3) + 1, n(27, 3) + 1)),
            b"VP8L" if head[20] == 0x2f => {
                let bits = n(21, 4);
                Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
            }
            b"VP8 " => Some((n(26, 2) & 0x3fff, n(28, 2) & 0x3fff)),
            _ => None,
        };
    }
    None
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::pictures::picture::{Image, Mode, encode};

    pub fn png(w: usize, h: usize, v: u8) -> Vec<u8> {
        encode(&Image::new(w, h, Mode::Rgba, v)).unwrap()
    }

    /// A texture file as Godot writes one: `godot3` → `GDST` with tagged pictures, else `GST2`.
    pub fn make(godot3: bool, file: &[u8], webp: bool, mipmaps: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let tag: &[u8] = if godot3 { if webp { b"WEBP" } else { b"PNG " } } else { b"" };
        if godot3 {
            out.extend_from_slice(b"GDST");
            for v in [8u16, 8, 8, 8] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend_from_slice(&(1u32 << 20).to_le_bytes()); // flags
            out.extend_from_slice(&(1u32 << 20).to_le_bytes()); // data format
            out.extend_from_slice(&8u16.to_le_bytes());
            out.extend_from_slice(&8u16.to_le_bytes());
            out.extend_from_slice(&(mipmaps as u32 + 1).to_le_bytes());
        } else {
            out.extend_from_slice(b"GST2");
            for v in [1u32, 8, 8, 0, 0, 0, 0, 0] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend_from_slice(&(if webp { 2u32 } else { 1 }).to_le_bytes());
            out.extend_from_slice(&8u16.to_le_bytes());
            out.extend_from_slice(&8u16.to_le_bytes());
            out.extend_from_slice(&(mipmaps as u32).to_le_bytes());
        }
        out.extend_from_slice(&5u32.to_le_bytes()); // Image::FORMAT_RGBA8
        for _ in 0..=mipmaps {
            out.extend_from_slice(&((tag.len() + file.len()) as u32).to_le_bytes());
            out.extend_from_slice(tag);
            out.extend_from_slice(file);
        }
        out
    }

    #[test]
    fn finds_the_picture_in_both_versions_and_writes_a_new_one() {
        for godot3 in [false, true] {
            let old = png(8, 8, 10);
            let raw = make(godot3, &old, false, 2);
            let t = parse(&raw, raw.len()).unwrap();
            assert_eq!((t.v3, t.kind), (godot3, Kind::Png));
            assert_eq!(image(&raw, &t), old.as_slice());
            // the first bytes are enough to tell the size
            assert_eq!(dimensions(&raw[t.at..100]), Some((8, 8)));
            assert!(parse(&raw[..100], raw.len()).is_some());
            let new = png(8, 8, 200);
            let out = rewrite(&raw, &t, &new).unwrap();
            let t2 = parse(&out, out.len()).unwrap();
            assert_eq!(image(&out, &t2), new.as_slice());
            // one picture is left: the mipmaps are gone and nothing follows the picture
            assert_eq!(t2.end, out.len());
            assert_eq!(u32_at(&out, t2.size_at - 8), Some(u32::from(godot3)));
        }
    }

    #[test]
    fn a_webp_texture_becomes_a_png_one() {
        let mut webp = b"RIFF\x20\0\0\0WEBPVP8L\x13\0\0\0\x2f".to_vec();
        webp.extend_from_slice(&(7u32 | (7 << 14)).to_le_bytes()); // 8 × 8
        webp.resize(40, 0);
        let raw = make(false, &webp, true, 0);
        let t = parse(&raw, raw.len()).unwrap();
        assert_eq!(t.kind, Kind::Webp);
        assert_eq!(dimensions(image(&raw, &t)), Some((8, 8)));
        let out = rewrite(&raw, &t, &png(8, 8, 1)).unwrap();
        assert_eq!(u32_at(&out, 36), Some(1));
        assert_eq!(parse(&out, out.len()).unwrap().kind, Kind::Png);
        // Godot 3's flags for a WebP are not known here
        let raw3 = make(true, &webp, true, 0);
        assert!(rewrite(&raw3, &parse(&raw3, raw3.len()).unwrap(), &png(8, 8, 1)).is_none());
    }

    #[test]
    fn other_files_are_not_textures() {
        assert!(parse(b"not a texture at all, nothing of the kind", 41).is_none());
        // compressed for the graphics card: no PNG or WebP inside
        let mut raw = make(false, &png(8, 8, 1), false, 0);
        raw.truncate(60);
        for b in &mut raw[40..] {
            *b = 7;
        }
        assert!(parse(&raw, raw.len()).is_none());
        // a size that runs past the file
        let raw = make(false, &png(8, 8, 1), false, 0);
        assert!(parse(&raw[..raw.len() - 4], raw.len() - 4).is_none());
        assert!(is_texture(".godot/imported/a.png-1.CTEX") && !is_texture("a.png"));
    }
}
