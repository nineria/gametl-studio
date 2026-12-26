//! Text widths from a font file, the same numbers Pillow's `ImageFont.getlength` gives with its basic layout
//! (gametl/layout.py): FreeType's hinted advance of each glyph, and pair kerning added in whole 1/64 units of the
//! pixel count, as Pillow does it. Word wrapping depends on these, so they must match to the last digit.
use crate::adapters::CANT_READ;
use freetype_sys_nopng as ft;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const FALLBACK_FONTS: &[&str] = &[
    r"C:\Windows\Fonts\arial.ttf",
    r"C:\Windows\Fonts\segoeui.ttf",
    r"C:\Windows\Fonts\msgothic.ttc",
    "/System/Library/Fonts/Supplemental/Arial.ttf",
    "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
];

/// FT_LOAD_BITMAP_METRICS_ONLY
const BITMAP_METRICS_ONLY: ft::FT_Int32 = 1 << 22;

struct Face {
    lib: ft::FT_Library,
    face: ft::FT_Face,
    /// FreeType reads the font from here for as long as the face lives
    _data: Vec<u8>,
    kerning: bool,
    glyphs: HashMap<char, (u32, f64)>,
    kern: HashMap<(char, char), f64>,
    failed: bool,
}

// One thread at a time, behind the Mutex in Font; FreeType keeps no state outside the library object.
unsafe impl Send for Face {}

impl Drop for Face {
    fn drop(&mut self) {
        unsafe {
            ft::FT_Done_Face(self.face);
            ft::FT_Done_FreeType(self.lib);
        }
    }
}

impl Face {
    fn open(data: Vec<u8>, size: i64) -> Option<Face> {
        unsafe {
            let mut lib = std::ptr::null_mut();
            if ft::FT_Init_FreeType(&mut lib) != 0 {
                return None;
            }
            let mut face = std::ptr::null_mut();
            if ft::FT_New_Memory_Face(lib, data.as_ptr(), data.len() as ft::FT_Long, 0, &mut face) != 0 {
                ft::FT_Done_FreeType(lib);
                return None;
            }
            let kerning = (*face).face_flags & ft::FT_FACE_FLAG_KERNING != 0;
            let f =
                Face { lib, face, _data: data, kerning, glyphs: HashMap::new(), kern: HashMap::new(), failed: false };
            (ft::FT_Set_Char_Size(face, 0, (size * 64) as ft::FT_F26Dot6, 0, 0) == 0).then_some(f)
        }
    }

    fn glyph(&mut self, c: char) -> (u32, f64) {
        if let Some(g) = self.glyphs.get(&c) {
            return *g;
        }
        let g = unsafe {
            let index = ft::FT_Get_Char_Index(self.face, c as ft::FT_ULong);
            if ft::FT_Load_Glyph(self.face, index, ft::FT_LOAD_DEFAULT | BITMAP_METRICS_ONLY) != 0 {
                self.failed = true;
                (index, 0.0)
            } else {
                (index, (*(*self.face).glyph).metrics.horiAdvance as f64 / 64.0)
            }
        };
        self.glyphs.insert(c, g);
        g
    }

    fn pair(&mut self, a: (char, u32), b: (char, u32)) -> f64 {
        if !self.kerning || a.1 == 0 || b.1 == 0 {
            return 0.0;
        }
        if let Some(k) = self.kern.get(&(a.0, b.0)) {
            return *k;
        }
        let mut delta = ft::FT_Vector { x: 0, y: 0 };
        let got = unsafe { ft::FT_Get_Kerning(self.face, a.1, b.1, ft::FT_KERNING_DEFAULT, &mut delta) };
        // Pillow's PIXEL(): the pixel count is added to a value in 1/64 pixels
        let k = if got == 0 { ((delta.x as i64 + 32) >> 6) as f64 / 64.0 } else { 0.0 };
        self.kern.insert((a.0, b.0), k);
        k
    }
}

/// PIXEL() of _imagingft.c: 1/64 pixels to whole pixels, rounded.
fn pixel(x: i64) -> i64 {
    ((x + 32) & -64) >> 6
}

/// A text's coverage, one byte per pixel, and where to put its top left corner relative to the text's anchor.
pub struct Mask {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
    pub x: i64,
    pub y: i64,
}

impl Face {
    /// text_layout_fallback: each glyph with its advance. Kerning is added to the glyph before it, as a pixel count in
    /// a value of 1/64 pixels (that is what Pillow does).
    fn layout(&mut self, text: &str) -> Result<Vec<(u32, i64)>, String> {
        let mut out: Vec<(u32, i64)> = Vec::with_capacity(text.len());
        for c in text.chars() {
            unsafe {
                let index = ft::FT_Get_Char_Index(self.face, c as ft::FT_ULong);
                if ft::FT_Load_Glyph(self.face, index, ft::FT_LOAD_DEFAULT) != 0 {
                    return Err(CANT_READ.into());
                }
                if let Some(last) = out.last_mut()
                    && self.kerning
                    && last.0 != 0
                    && index != 0
                {
                    let mut delta = ft::FT_Vector { x: 0, y: 0 };
                    if ft::FT_Get_Kerning(self.face, last.0, index, ft::FT_KERNING_DEFAULT, &mut delta) == 0 {
                        last.1 += pixel(delta.x as i64);
                    }
                }
                out.push((index, (*(*self.face).glyph).metrics.horiAdvance as i64));
            }
        }
        Ok(out)
    }

    /// bounding_box_and_anchors with the anchor "la": (width, height, x offset, y offset).
    fn bounds(&mut self, glyphs: &[(u32, i64)], flags: ft::FT_Int32) -> Result<(i64, i64, i64, i64), String> {
        let (mut position, mut x_min, mut x_max, mut y_min, mut y_max) = (0i64, 0i64, 0i64, 0i64, 0i64);
        for (index, advance) in glyphs {
            let px = pixel(position);
            position += advance;
            x_max = x_max.max(pixel(position));
            unsafe {
                if ft::FT_Load_Glyph(self.face, *index, flags) != 0 {
                    return Err(CANT_READ.into());
                }
                let mut glyph = std::ptr::null_mut();
                if ft::FT_Get_Glyph((*self.face).glyph, &mut glyph) != 0 {
                    return Err(CANT_READ.into());
                }
                let mut b = ft::FT_BBox { xMin: 0, yMin: 0, xMax: 0, yMax: 0 };
                ft::FT_Glyph_Get_CBox(glyph, ft::FT_GLYPH_BBOX_PIXELS as _, &mut b);
                ft::FT_Done_Glyph(glyph);
                x_max = x_max.max(b.xMax as i64 + px);
                x_min = x_min.min(b.xMin as i64 + px);
                y_max = y_max.max(b.yMax as i64);
                y_min = y_min.min(b.yMin as i64);
            }
        }
        let anchor = if glyphs.is_empty() { 0 } else { pixel(unsafe { (*(*self.face).size).metrics.ascender } as i64) };
        Ok((x_max - x_min, y_max - y_min, x_min, -(-anchor + y_max)))
    }

    /// font_render_impl in mode "L" with a whole-pixel start and a filled stroke.
    fn render(&mut self, text: &str, stroke: i64) -> Result<Mask, String> {
        let glyphs = self.layout(text)?;
        let flags = if stroke != 0 { ft::FT_LOAD_NO_BITMAP } else { ft::FT_LOAD_DEFAULT };
        let (width, height, x_offset, y_offset) = self.bounds(&glyphs, flags)?;
        let (w, h) = ((width + stroke * 2) as usize, (height + stroke * 2) as usize);
        let mut data = vec![0u8; w * h];
        let (x, y) = (x_offset - stroke, y_offset - stroke);
        if glyphs.is_empty() || w == 0 || h == 0 {
            return Ok(Mask { w, h, data, x, y });
        }
        unsafe {
            let (mut pen, mut x_min, mut y_max) = (0i64, 0i64, 0i64);
            for (index, advance) in &glyphs {
                if ft::FT_Load_Glyph(self.face, *index, flags | ft::FT_LOAD_RENDER) != 0 {
                    return Err(CANT_READ.into());
                }
                let slot = (*self.face).glyph;
                y_max = y_max.max((*slot).bitmap_top as i64);
                x_min = x_min.min((*slot).bitmap_left as i64 + pixel(pen));
                pen += advance;
            }
            let mut stroker = std::ptr::null_mut();
            if stroke != 0 {
                if ft::FT_Stroker_New(self.lib, &mut stroker) != 0 {
                    return Err(CANT_READ.into());
                }
                ft::FT_Stroker_Set(
                    stroker,
                    (stroke * 64) as ft::FT_Fixed,
                    ft::FT_STROKER_LINECAP_ROUND,
                    ft::FT_STROKER_LINEJOIN_ROUND,
                    0,
                );
            }
            let done = self.draw_glyphs(
                &glyphs,
                flags,
                stroker,
                (-x_min + stroke) * 64,
                (-y_max - stroke) * 64,
                &mut data,
                w,
                h,
            );
            if !stroker.is_null() {
                ft::FT_Stroker_Done(stroker);
            }
            done?;
        }
        Ok(Mask { w, h, data, x, y })
    }

    /// The loop of font_render_impl that blends each glyph into the mask.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_glyphs(
        &mut self,
        glyphs: &[(u32, i64)],
        flags: ft::FT_Int32,
        stroker: ft::FT_Stroker,
        mut pen_x: i64,
        pen_y: i64,
        data: &mut [u8],
        w: usize,
        h: usize,
    ) -> Result<(), String> {
        unsafe {
            let load = if stroker.is_null() { flags | ft::FT_LOAD_RENDER } else { flags };
            for (index, advance) in glyphs {
                let (px, py) = (pixel(pen_x), pixel(pen_y));
                if ft::FT_Load_Glyph(self.face, *index, load) != 0 {
                    return Err(CANT_READ.into());
                }
                let slot = (*self.face).glyph;
                let mut glyph: ft::FT_Glyph = std::ptr::null_mut();
                let (bitmap, xx, mut yy) = if stroker.is_null() {
                    (&raw const (*slot).bitmap, px + (*slot).bitmap_left as i64, -(py + (*slot).bitmap_top as i64))
                } else {
                    if ft::FT_Get_Glyph(slot, &mut glyph) != 0 {
                        return Err(CANT_READ.into());
                    }
                    let mut origin = ft::FT_Vector { x: 0, y: 0 };
                    if ft::FT_Glyph_StrokeBorder(&mut glyph, stroker, 0, 1) != 0
                        || ft::FT_Glyph_To_Bitmap(&mut glyph, ft::FT_RENDER_MODE_NORMAL, &mut origin, 1) != 0
                    {
                        ft::FT_Done_Glyph(glyph);
                        return Err(CANT_READ.into());
                    }
                    let b = glyph as ft::FT_BitmapGlyph;
                    (&raw const (*b).bitmap, px + (*b).left as i64, -(py + (*b).top as i64))
                };
                let drawn = blend_bitmap(&*bitmap, xx, &mut yy, data, w, h);
                if !glyph.is_null() {
                    ft::FT_Done_Glyph(glyph);
                }
                drawn?;
                pen_x += advance;
            }
        }
        Ok(())
    }
}

/// One glyph's bitmap into the mask, clipped to it.
unsafe fn blend_bitmap(
    b: &ft::FT_Bitmap,
    xx: i64,
    yy: &mut i64,
    data: &mut [u8],
    w: usize,
    h: usize,
) -> Result<(), String> {
    if b.buffer.is_null() {
        return Ok(());
    }
    let mode = b.pixel_mode as ft::FT_Pixel_Mode;
    let (x0, mut x1) = ((-xx).max(0), b.width as i64);
    if xx + x1 > w as i64 {
        x1 = w as i64 - xx;
    }
    for row in 0..b.rows as isize {
        if *yy >= 0 && *yy < h as i64 {
            let source = unsafe { b.buffer.offset(row * b.pitch as isize) };
            for k in x0..x1 {
                let value = unsafe {
                    match mode {
                        ft::FT_PIXEL_MODE_MONO => ((*source.offset(k as isize >> 3) >> (7 - (k & 7))) & 1) as u32 * 255,
                        ft::FT_PIXEL_MODE_GRAY => *source.offset(k as isize) as u32,
                        _ => return Err(CANT_READ.into()),
                    }
                };
                if value > 0 {
                    let t = &mut data[(*yy as usize) * w + (xx + k) as usize];
                    *t = if *t > 0 {
                        let m = *t as u32 * (255 - value) + 128;
                        (value + (((m >> 8) + m) >> 8)).min(255) as u8
                    } else {
                        value as u8
                    };
                }
            }
        }
        *yy += 1;
    }
    Ok(())
}

pub struct Font {
    face: Mutex<Face>,
    /// layout.load_font's note when the game's font couldn't be used
    pub note: String,
}

/// ImageFont.truetype: a font given by file name alone ("arial.ttf", or "arial" for any extension) is looked for in the
/// system's font folders, their subfolders included.
pub fn find_system(name: &str) -> Option<PathBuf> {
    let base = Path::new(name).file_name()?.to_str()?.to_string();
    let any_ext = Path::new(&base).extension().is_none();
    let mut stack: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        stack.push(PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts"));
    } else {
        stack.extend(["/System/Library/Fonts", "/Library/Fonts"].map(PathBuf::from));
        if let Some(home) = std::env::var_os("HOME") {
            stack.push(PathBuf::from(home).join("Library/Fonts"));
        }
    }
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().is_some_and(|n| *n == *base)
                || (any_ext && path.file_stem().is_some_and(|n| *n == *base))
            {
                return Some(path);
            }
        }
    }
    None
}

impl Font {
    /// layout.load_font: the game's font, else a system font (and a note saying so).
    pub fn load(path: Option<&Path>, size: i64) -> Result<Font, String> {
        let shown = path.map_or("None".to_string(), crate::store::path_str);
        let cands = path.into_iter().chain(FALLBACK_FONTS.iter().map(Path::new));
        for cand in cands {
            let Ok(mut data) = std::fs::read(cand) else { continue };
            if data.starts_with(b"wOF2") {
                // FreeType here is built without brotli: the font is unpacked first
                data = wuff::decompress_woff2(&data).map_err(|_| CANT_READ.to_string())?;
            }
            if let Some(face) = Face::open(data, size) {
                let note = if Some(cand) == path {
                    String::new()
                } else {
                    let name = cand.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    format!("game font unavailable ({shown}); measured with {name}")
                };
                return Ok(Font { face: Mutex::new(face), note });
            }
        }
        Err(CANT_READ.into()) // Pillow's built-in font
    }

    /// ImageDraw.textbbox((0, 0), text): left, top, right, bottom.
    pub fn text_box(&self, s: &str) -> Result<[i64; 4], String> {
        let mut f = self.face.lock().unwrap();
        let glyphs = f.layout(s)?;
        let (w, h, x, y) = f.bounds(&glyphs, ft::FT_LOAD_DEFAULT)?;
        Ok([x, y, x + w, y + h])
    }

    /// ImageFont.getmask2 with a filled stroke of `stroke` pixels: what ImageDraw.text blends in.
    pub fn render(&self, s: &str, stroke: i64) -> Result<Mask, String> {
        self.face.lock().unwrap().render(s, stroke)
    }

    pub fn text_width(&self, s: &str) -> f64 {
        let mut f = self.face.lock().unwrap();
        let mut total = 0.0;
        let mut prev: Option<(char, u32)> = None;
        for c in s.chars() {
            let (index, w) = f.glyph(c);
            total += w;
            if let Some(p) = prev {
                total += f.pair(p, (c, index));
            }
            prev = Some((c, index));
        }
        total
    }

    /// A glyph FreeType wouldn't load: Pillow raises an error there.
    pub fn failed(&self) -> bool {
        self.face.lock().unwrap().failed
    }
}
