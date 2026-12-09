//! AI redraw of a picture's text (gametl/imageai.py, imageatlas.py, Project.image_ai*, api.m_redraw*): only the text
//! crop goes to the image model. Sending the whole picture happens only when the window says the user chose it and
//! confirmed it (`whole`). A picture only the Python engine reads is handed over to it before anything is uploaded.
use crate::adapters::{CANT_READ, PictureReader};
use crate::api::text;
use crate::keystore;
use crate::pictures::imagecopy;
use crate::pictures::picture::{self, Filter, Image, Mode};
use crate::pictures::picturepage::{found_boxes, lock, reader_of, set_status};
use crate::project::Project;
use crate::sessionlog;
use crate::store::{Library, now, path_str};
use crate::tasks::Hub;
use crate::translation::provider::Client;
use base64::Engine;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, LazyLock, Mutex};

type Result<T> = std::result::Result<T, String>;
type Box4 = [i64; 4];

/// Why a redraw failed: the model answered without an image, or anything else.
#[derive(Debug)]
enum Fail {
    Refused { message: String, no_text: bool },
    Other(String),
}

impl Fail {
    fn text(&self) -> &str {
        match self {
            Fail::Refused { message, .. } | Fail::Other(message) => message,
        }
    }
}

impl From<&str> for Fail {
    fn from(m: &str) -> Fail {
        Fail::Other(m.to_string())
    }
}

impl From<String> for Fail {
    fn from(m: String) -> Fail {
        Fail::Other(m)
    }
}

/// `str(exc).split("\n\n")[0][:240]`
fn first_part(m: &str, limit: usize) -> String {
    m.split("\n\n").next().unwrap_or("").chars().take(limit).collect()
}

fn sha_of(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    crate::store::hex(&h.finalize()[..12])
}

/// `round(x)` of a float, Python's way.
fn round(x: f64) -> i64 {
    x.round_ties_even() as i64
}

fn new_image(w: usize, h: usize, mode: Mode, colour: &[u8]) -> Image {
    let mut data = Vec::with_capacity(w * h * mode.bands());
    for _ in 0..w * h {
        data.extend_from_slice(colour);
    }
    Image { w, h, mode, data, icc: None, palette: false, key: None }
}

/// imageai.text_pad: room around a found text box for glow, outline and shadow.
pub fn text_pad(b: &Box4) -> i64 {
    round((b[3] - b[1]) as f64 * 0.25).max(3)
}

pub fn crop_with_margin(im: &Image, b: &Box4, margin: i64) -> Box4 {
    let margin = if margin != 0 { margin.max(text_pad(b) + 8) } else { 0 };
    [(b[0] - margin).max(0), (b[1] - margin).max(0), (b[2] + margin).min(im.w as i64), (b[3] + margin).min(im.h as i64)]
}

/// imageai.build_prompt
fn build_prompt(english: Option<&str>, style_note: &str, source: &str, target: &str, whole: bool) -> String {
    let style = if style_note.is_empty() { String::new() } else { format!(" {style_note}") };
    let english = english.filter(|e| !e.is_empty());
    if whole {
        let given = english
            .map(|e| format!(" Use exactly this {target} wording, top to bottom: \"{}\".", crate::pystr::strip(e)))
            .unwrap_or_default();
        return format!(
            "This image is a whole video game picture (an interface, menu or title screen). Translate every piece \
             of {source} text into short, natural {target} and replace it in place.{given} Keep each text's \
             lettering style, colors, outline, shadow, size and position, fit the new text inside the same area, and \
             keep all artwork, characters, backgrounds and every non-text pixel exactly as they are. Output only the \
             edited image, same framing and aspect ratio.{style}"
        );
    }
    let wanted = match english {
        Some(e) if crate::pystr::strip(e).contains('\n') => {
            let lines: Vec<String> = crate::pystr::strip(e)
                .split('\n')
                .map(crate::pystr::strip)
                .filter(|x| !x.is_empty())
                .enumerate()
                .map(|(i, x)| format!("line {}: \"{x}\"", i + 1))
                .collect();
            format!(
                "Replace the {source} text with exactly these {target} lines, each word written once: {}.",
                lines.join(" / ")
            )
        }
        Some(e) => {
            format!("Replace the {source} text with exactly this {target} text, each word written once: \"{e}\".")
        }
        None => format!("Translate the {source} text into short, natural {target} and replace it."),
    };
    format!(
        "This image is a small crop of a video game interface or title graphic containing text. {wanted} Keep the \
         same lettering style, colors, outline, shadow, size and background texture, fit the {target} inside the same \
         area, and keep every non-text pixel as it is. Output only the edited image, same framing and aspect \
         ratio.{style}"
    )
}

fn data_uri(im: &Image) -> Result<String> {
    Ok(format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(picture::encode(im)?)))
}

/// A picture in any format an image model answers in.
fn decode_answer(raw: &[u8]) -> Result<Image> {
    let known = picture::is_jpeg(raw)
        || picture::is_gif(raw)
        || picture::is_tiff(raw)
        || picture::is_bmp(raw)
        || raw.starts_with(&[0x89, b'P', b'N', b'G'])
        || (raw.len() > 12 && &raw[..4] == b"RIFF" && &raw[8..12] == b"WEBP");
    if !known {
        return Err("cannot identify image file".into());
    }
    picture::decode(raw)
        .map_err(|m| if m == CANT_READ { "cannot read the image model's picture".to_string() } else { m })
}

/// imageai._image_from_response
fn image_from_response(resp: &Value) -> Result<Option<Image>> {
    let Some(images) = resp.pointer("/choices/0/message/images").and_then(Value::as_array) else { return Ok(None) };
    for item in images {
        let url = item.pointer("/image_url/url").and_then(Value::as_str).unwrap_or("");
        if url.starts_with("data:image") {
            let b64: String = url
                .split_once(',')
                .map_or("", |x| x.1)
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || "+/=".contains(*c))
                .collect();
            let raw = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| e.to_string())?;
            return decode_answer(&raw).map(Some);
        }
    }
    Ok(None)
}

/// imageai.letterbox: centred on a plain canvas of the closest shape OpenAI image models answer in.
fn letterbox(img: &Image, colour: &[u8; 3]) -> (Image, Box4) {
    const SHAPES: [(f64, f64); 3] = [(1.0, 1.0), (3.0, 2.0), (2.0, 3.0)];
    let (w, h) = (img.w as f64, img.h as f64);
    let mut best = SHAPES[0];
    for s in &SHAPES[1..] {
        if (s.0 / s.1 - w / h).abs() < (best.0 / best.1 - w / h).abs() {
            best = *s;
        }
    }
    let (rw, rh) = best;
    let (cw, ch) =
        if w / h > rw / rh { (img.w, round(w * rh / rw) as usize) } else { (round(h * rw / rh) as usize, img.h) };
    let mut canvas = new_image(cw, ch, Mode::Rgb, colour);
    let (x, y) = (((cw - img.w) / 2) as i64, ((ch - img.h) / 2) as i64);
    picture::paste(&mut canvas, img, x, y);
    (canvas, [x, y, x + img.w as i64, y + img.h as i64])
}

/// imageai.fit_to: the model's answer back at the crop's size, keeping its shape (the centre of anything extra).
fn fit_to(img: &Image, w: usize, h: usize) -> Image {
    let src = picture::convert(img, Mode::Rgba);
    let scale = (w as f64 / src.w as f64).max(h as f64 / src.h as f64);
    let rw = (round(src.w as f64 * scale) as usize).max(w);
    let rh = (round(src.h as f64 * scale) as usize).max(h);
    let resized = picture::resize(&src, rw, rh, Filter::Lanczos, None);
    let (left, top) = (((rw - w) / 2) as i64, ((rh - h) / 2) as i64);
    picture::crop(&resized, [left, top, left + w as i64, top + h as i64])
}

/// imageai.remove_key: pixels close to the key colour become transparent, and its tint goes from the rest.
pub fn remove_key(img: &Image, key: [u8; 3]) -> Image {
    const LO: i32 = 70;
    const HI: i32 = 150;
    let rgb = picture::convert(img, Mode::Rgb);
    let mut data = Vec::with_capacity(rgb.w * rgb.h * 4);
    for p in rgb.data.as_chunks::<3>().0 {
        let dist = (0..3).map(|i| (i32::from(p[i]) - i32::from(key[i])).abs()).max().unwrap_or(0);
        let alpha = if dist <= LO {
            0
        } else if dist >= HI {
            255
        } else {
            (dist - LO) * 255 / (HI - LO)
        };
        data.extend_from_slice(&[p[0], p[1], p[2], alpha as u8]);
    }
    let mut out = Image { w: rgb.w, h: rgb.h, mode: Mode::Rgba, data, icc: None, palette: false, key: None };
    picture::despill(&mut out, key);
    out
}

/// `flat = Image.new("RGB", size, colour); flat.paste(im, mask=im's alpha)`
fn flat_on(im: &Image, colour: &[u8; 3]) -> Image {
    let px = im.data.as_chunks::<4>().0;
    let mut data = Vec::with_capacity(px.len() * 3);
    for p in px {
        let a = u32::from(p[3]);
        for i in 0..3 {
            let t = u32::from(colour[i]) * (255 - a) + u32::from(p[i]) * a + 128;
            data.push((((t >> 8) + t) >> 8) as u8);
        }
    }
    Image { w: im.w, h: im.h, mode: Mode::Rgb, data, icc: None, palette: false, key: None }
}

fn key_name(k: [u8; 3]) -> &'static str {
    match k {
        [0, 255, 0] => "bright green (#00FF00)",
        [255, 0, 255] => "magenta (#FF00FF)",
        _ => "pure blue (#0000FF)",
    }
}

fn request_body(model: &str, prompt: &str, sent: &Image) -> Result<Value> {
    Ok(json!({"model": model, "modalities": ["image", "text"],
              "messages": [{"role": "user", "content": [
                  {"type": "text", "text": prompt},
                  {"type": "image_url", "image_url": {"url": data_uri(sent)?}}]}]}))
}

fn provider_note(resp: &Value, model: &str) -> String {
    let word = |k: &str, default: &str| resp.get(k).map_or(default.to_string(), crate::pystr::str_value);
    format!("{} via {}", word("model", model), word("provider", "?"))
}

struct CropResult {
    image: Image,
    crop_box: Box4,
    sha: String,
    note: String,
}

/// The job's fixed settings.
struct Ask<'a> {
    client: &'a Client,
    model: &'a str,
    cache: &'a Path,
    source: &'a str,
    target: &'a str,
}

/// imageai.redraw_crop: sends ONLY the text crop to the image model; the edited crop (cached by content hash).
fn redraw_crop(
    ask: &Ask,
    original: &Image,
    bx: &Box4,
    english: Option<&str>,
    margin: i64,
    attempt: i64,
    whole: bool,
) -> std::result::Result<CropResult, Fail> {
    let cb = crop_with_margin(original, bx, margin);
    let crop = picture::crop(&picture::convert(original, Mode::Rgba), cb);
    // lettering on a transparent layer: send it on a flat key colour instead
    let key = picture::chroma_key_for(&crop);
    let style = key.map_or(String::new(), |k| {
        format!(
            "The flat {} background is transparent in the game: keep the background exactly that flat colour \
             everywhere, remove the old lettering completely, and draw only the new lettering.",
            key_name(k)
        )
    });
    let mut prompt = build_prompt(english, &style, ask.source, ask.target, whole);
    let sha = sha_of(&[&crop.data, prompt.as_bytes(), ask.model.as_bytes(), attempt.to_string().as_bytes()]);
    let cached = ask.cache.join(format!("{sha}.png"));
    if cached.is_file() {
        let image = picture::load(&cached)?;
        return Ok(CropResult { image, crop_box: cb, sha, note: "reused cached result".into() });
    }
    // small crops: upscale so the model can draw clean letters
    let mut sent = crop.clone();
    if sent.w.max(sent.h) < 768 {
        let f = 768.0 / sent.w.max(sent.h) as f64;
        sent = picture::resize(
            &sent,
            round(sent.w as f64 * f) as usize,
            round(sent.h as f64 * f) as usize,
            Filter::Lanczos,
            None,
        );
    }
    let mut flat = flat_on(&sent, &key.unwrap_or([0, 0, 0]));
    let mut band = None;
    if ask.model.starts_with("openai/") {
        // OpenAI image models answer in a few fixed shapes; a thin strip would be re-composed to fill one and come
        // back cropped. Send the strip centred on a canvas of that shape and cut it back out of the answer.
        let (canvas, where_it_sits) = letterbox(&flat, &key.unwrap_or([128, 128, 128]));
        flat = canvas;
        band = Some(where_it_sits);
        prompt.push_str(
            " The picture is the band in the middle; the flat border around it is padding: keep the padding plain and \
             draw the text inside the band at the same size as the original lettering.",
        );
    }
    let resp = ask.client.chat(&request_body(ask.model, &prompt, &flat)?).map_err(|e| Fail::Other(e.message))?;
    let out = match (image_from_response(&resp)?, band) {
        (Some(o), Some(b)) => Some(picture::crop(&picture::resize(&o, flat.w, flat.h, Filter::Lanczos, None), b)),
        (o, _) => o,
    };
    let Some(out) = out else {
        let choice = resp.pointer("/choices/0");
        let said: String = choice
            .and_then(|c| c.pointer("/message/content"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(200)
            .collect();
        let why: Vec<String> = ["finish_reason", "native_finish_reason"]
            .iter()
            .filter_map(|k| choice.and_then(|c| c.get(*k)))
            .filter(|v| crate::library::truthy(v))
            .map(crate::pystr::str_value)
            .collect();
        if no_text_reply(&said) {
            return Err(Fail::Refused {
                message: "the AI found no text in this box — move/resize it over the letters or delete it".into(),
                no_text: true,
            });
        }
        let why = if why.is_empty() { String::new() } else { format!(": {}", why.join(", ")) };
        return Err(Fail::Refused {
            message: format!(
                "the image model returned no image (likely a content-filter refusal{why}). Try a tighter box around \
                 just the letters, another picture model in Settings, or 'Draw text myself'. Model said: {}",
                crate::pystr::repr(&said)
            ),
            no_text: false,
        });
    };
    let mut out = fit_to(&out, crop.w, crop.h);
    if let Some(k) = key {
        // the key colour becomes transparent again; the new lettering keeps its own alpha
        out = remove_key(&out, k);
    }
    std::fs::create_dir_all(ask.cache).map_err(|e| e.to_string())?;
    std::fs::write(&cached, picture::encode(&out)?).map_err(|e| e.to_string())?;
    Ok(CropResult { image: out, crop_box: cb, sha, note: provider_note(&resp, ask.model) })
}

fn no_text_reply(said: &str) -> bool {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)\b(no|not any|nothing)\b[^.]{0,60}\b(text|letters|words|writing)\b|nothing (for me )?to (translate|replace)",
        )
        .expect("a valid pattern")
    });
    RE.is_match(said)
}

/// difflib.SequenceMatcher(None, a, b).ratio()
fn similarity(a: &str, b: &str) -> f64 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
    for (i, c) in b.iter().enumerate() {
        b2j.entry(*c).or_default().push(i);
    }
    if b.len() >= 200 {
        let most = b.len() / 100 + 1;
        b2j.retain(|_, v| v.len() <= most);
    }
    let mut matches = 0;
    let mut queue = vec![(0, a.len(), 0, b.len())];
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0);
        let mut j2len: HashMap<usize, usize> = HashMap::new();
        for (i, c) in a.iter().enumerate().take(ahi).skip(alo) {
            let mut next: HashMap<usize, usize> = HashMap::new();
            for &j in b2j.get(c).map_or(&[][..], Vec::as_slice) {
                if j < blo {
                    continue;
                }
                if j >= bhi {
                    break;
                }
                let k = if j == 0 { 1 } else { j2len.get(&(j - 1)).copied().unwrap_or(0) + 1 };
                next.insert(j, k);
                if k > bestsize {
                    (besti, bestj, bestsize) = (i + 1 - k, j + 1 - k, k);
                }
            }
            j2len = next;
        }
        while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
            (besti, bestj, bestsize) = (besti - 1, bestj - 1, bestsize + 1);
        }
        while besti + bestsize < ahi && bestj + bestsize < bhi && a[besti + bestsize] == b[bestj + bestsize] {
            bestsize += 1;
        }
        if bestsize > 0 {
            matches += bestsize;
            if alo < besti && blo < bestj {
                queue.push((alo, besti, blo, bestj));
            }
            if besti + bestsize < ahi && bestj + bestsize < bhi {
                queue.push((besti + bestsize, ahi, bestj + bestsize, bhi));
            }
        }
    }
    2.0 * matches as f64 / (a.len() + b.len()) as f64
}

fn words(s: &str) -> Vec<String> {
    let lower = s.to_lowercase();
    lower
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '\''))
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// imageai.verify_drawn_text: the generated crop read back on this computer and compared with the requested text.
/// OCR is weak on stylised logo lettering: this is advisory, the visual preview is the real check.
fn verify_drawn_text(im: &Image, english: &str) -> Value {
    if english.is_empty() {
        return json!({"checked": false, "reason": "no target text given"});
    }
    let lines = match crate::pictures::textfind::read_text(im, 4) {
        Ok(lines) => lines,
        Err(m) => return json!({"checked": false, "reason": m.chars().take(120).collect::<String>()}),
    };
    let read = lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
    let (want, got) = (words(english), words(&read));
    let ratio = similarity(&want.join(" "), &got.join(" "));
    let count = |list: &[String], w: &str| list.iter().filter(|x| *x == w).count();
    let mut repeated: Vec<&String> = got.iter().collect::<HashSet<_>>().into_iter().collect();
    repeated.retain(|w| w.chars().count() > 2 && count(&got, w) > count(&want, w) && count(&got, w) > 1);
    repeated.sort();
    let ok = ratio >= 0.8 && repeated.is_empty();
    let problem = if ok {
        String::new()
    } else {
        let also = if repeated.is_empty() {
            String::new()
        } else {
            let shown: Vec<String> = repeated.iter().map(|w| crate::pystr::repr(w)).collect();
            format!("; repeated words [{}]", shown.join(", "))
        };
        format!(
            "OCR reads {} ({:.0}% similar to {}){also}",
            crate::pystr::repr(&read),
            ratio * 100.0,
            crate::pystr::repr(english)
        )
    };
    let rounded: f64 = format!("{ratio:.2}").parse().unwrap_or(ratio);
    json!({"checked": true, "ok": ok, "read": read, "similarity": rounded, "problem": problem})
}

// ---------------------------------------------------------------------- many small crops in one request (imageatlas)
const SHEET: (usize, usize) = (1536, 1024);
const GUTTER: i64 = 28;
const GUTTER_COLOUR: [u8; 3] = [128, 128, 128];
const MAX_SCALE: f64 = 2.0;
const MIN_SCALE: f64 = 1.0;

fn fits_on_sheet(w: i64, h: i64) -> bool {
    w as f64 * MIN_SCALE <= SHEET.0 as f64 - 2.0 * GUTTER as f64 && h as f64 * MIN_SCALE <= SHEET.1 as f64 / 3.0
}

fn shelf(sizes: &[(i64, i64)], scale: f64) -> Option<Vec<Box4>> {
    let (mut x, mut y, mut row_h) = (GUTTER, GUTTER, 0);
    let (sw, sh) = (SHEET.0 as i64, SHEET.1 as i64);
    let mut out = Vec::with_capacity(sizes.len());
    for (w, h) in sizes {
        let (w, h) = (round(*w as f64 * scale), round(*h as f64 * scale));
        if x + w + GUTTER > sw {
            (x, y, row_h) = (GUTTER, y + row_h + GUTTER, 0);
        }
        if y + h + GUTTER > sh || w + 2 * GUTTER > sw {
            return None;
        }
        out.push([x, y, w, h]);
        x += w + GUTTER;
        row_h = row_h.max(h);
    }
    Some(out)
}

/// imageatlas.plan: the crops split into sheets, biggest first, each at the largest scale at which its crops fit.
fn plan_sheets(sizes: &[(i64, i64)]) -> Vec<Vec<(usize, Box4)>> {
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by_key(|i| -sizes[*i].1);
    let mut sheets = Vec::new();
    while !order.is_empty() {
        let mut take = order.clone();
        let of = |take: &[usize]| -> Vec<(i64, i64)> { take.iter().map(|i| sizes[*i]).collect() };
        while !take.is_empty() && shelf(&of(&take), MIN_SCALE).is_none() {
            take.pop();
        }
        if take.is_empty() {
            order.remove(0); // a single crop that doesn't fit: redrawn alone
            continue;
        }
        let (mut lo, mut hi) = (MIN_SCALE, MAX_SCALE);
        for _ in 0..12 {
            let mid = (lo + hi) / 2.0;
            if shelf(&of(&take), mid).is_none() {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        let rects = shelf(&of(&take), lo).unwrap_or_default();
        sheets.push(take.iter().copied().zip(rects).collect());
        order.retain(|i| !take.contains(i));
    }
    sheets
}

struct Cell {
    index: usize,
    crop: Image,
    key: Option<[u8; 3]>,
    rect: Box4,
}

/// imageatlas.redraw_sheet: one request for every cell: (edited crops in cell order, sheet hash, provider note).
fn redraw_sheet(ask: &Ask, cells: &[Cell]) -> std::result::Result<(Vec<Image>, String, String), Fail> {
    let mut sheet = new_image(SHEET.0, SHEET.1, Mode::Rgb, &GUTTER_COLOUR);
    for c in cells {
        let [x, y, w, h] = c.rect;
        let crop = picture::resize(&c.crop, w as usize, h as usize, Filter::Lanczos, None);
        picture::paste(&mut sheet, &flat_on(&crop, &c.key.unwrap_or([0, 0, 0])), x, y);
    }
    let prompt = format!(
        "This image is a sheet of {} separate small crops of video game interface text, each in its own rectangle, \
         separated by plain gray gutters. In EVERY rectangle, replace the {} text with short, natural {}, translating \
         each rectangle on its own. Keep each rectangle's lettering style, colors, outline, shadow, size and \
         background, and fit the new text inside its own rectangle. Rectangles with a flat bright green, magenta or \
         pure blue background are transparent in the game: keep that background exactly flat and draw only the new \
         lettering on it. Keep the gray gutters plain and never move anything between rectangles. Output only the \
         edited sheet, same layout and aspect ratio.",
        cells.len(),
        ask.source,
        ask.target
    );
    let sha = sha_of(&[&sheet.data, prompt.as_bytes(), ask.model.as_bytes(), b"0"]);
    let cached = ask.cache.join(format!("sheet-{sha}.png"));
    let (out, note) = if cached.is_file() {
        (picture::load(&cached)?, "reused cached sheet".to_string())
    } else {
        let resp = ask.client.chat(&request_body(ask.model, &prompt, &sheet)?).map_err(|e| Fail::Other(e.message))?;
        let Some(out) = image_from_response(&resp)? else {
            return Err(Fail::Refused {
                message:
                    "the image model returned no image for the sheet (likely a content-filter refusal); the crops \
                          are redrawn one by one instead"
                        .into(),
                no_text: false,
            });
        };
        let out = picture::resize(&picture::convert(&out, Mode::Rgb), SHEET.0, SHEET.1, Filter::Lanczos, None);
        std::fs::create_dir_all(ask.cache).map_err(|e| e.to_string())?;
        std::fs::write(&cached, picture::encode(&out)?).map_err(|e| e.to_string())?;
        (out, provider_note(&resp, ask.model))
    };
    let mut crops = Vec::with_capacity(cells.len());
    for c in cells {
        let [x, y, w, h] = c.rect;
        let piece =
            picture::resize(&picture::crop(&out, [x, y, x + w, y + h]), c.crop.w, c.crop.h, Filter::Lanczos, None);
        let piece = picture::convert(&piece, Mode::Rgba);
        crops.push(if let Some(k) = c.key { remove_key(&piece, k) } else { piece });
    }
    Ok((crops, sha, note))
}

// ---------------------------------------------------------------------- Project.image_ai*
fn image_spec(pr: &Project, path: &str) -> Result<Map<String, Value>> {
    let rows = pr
        .db
        .rows("SELECT spec FROM images WHERE path=?", &[&path as &dyn rusqlite::ToSql])
        .map_err(|e| e.to_string())?;
    let text = rows.first().and_then(|r| r.get("spec")).and_then(Value::as_str).filter(|s| !s.is_empty());
    Ok(match text {
        Some(t) => serde_json::from_str(t).map_err(|e| e.to_string())?,
        None => json!({"regions": []}).as_object().cloned().unwrap_or_default(),
    })
}

fn same_box(a: Option<&Value>, b: &Box4) -> bool {
    a.and_then(Value::as_array)
        .is_some_and(|v| v.len() == 4 && v.iter().zip(b).all(|(x, y)| x.as_f64() == Some(*y as f64)))
}

fn regions_without(spec: &Map<String, Value>, b: &Box4) -> Vec<Value> {
    spec.get("regions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|r| !same_box(r.get("box"), b))
        .cloned()
        .collect()
}

/// One region saved in place of any region with the same box.
fn save_region(pr: &Project, path: &str, region: &Value, b: &Box4, drop_replacement: bool) -> Result<()> {
    let mut spec = image_spec(pr, path)?;
    if drop_replacement {
        spec.shift_remove("replacement");
    }
    let mut regions = regions_without(&spec, b);
    regions.push(region.clone());
    spec.insert("regions".into(), Value::Array(regions));
    set_status(pr, path, "localized", Some(&Value::Object(spec)))
}

fn text_or(v: Option<&str>) -> &str {
    v.unwrap_or("")
}

struct Job<'a> {
    pr: &'a Project,
    ask: Ask<'a>,
    log: &'a dyn Fn(&str),
}

/// Project.image_ai: ONE text box redrawn. Only the box (+margin) is sent. The result is read back here and compared
/// with the requested text.
fn image_ai(job: &Job, im: &Image, path: &str, bx: &Box4, english: Option<&str>) -> std::result::Result<Value, Fail> {
    image_ai_at(job, im, path, bx, english, 12, 0)
}

/// `margin`: pixels of context sent around the box. `attempt`: 1, 2… to draw again instead of using the saved result.
fn image_ai_at(
    job: &Job,
    im: &Image,
    path: &str,
    bx: &Box4,
    english: Option<&str>,
    margin: i64,
    attempt: i64,
) -> std::result::Result<Value, Fail> {
    let (w, h) = (im.w as i64, im.h as i64);
    // a drag that slips past the edge is trimmed to the picture
    let (x0, x1) = (bx[0].min(bx[2]), bx[0].max(bx[2]));
    let (y0, y1) = (bx[1].min(bx[3]), bx[1].max(bx[3]));
    let b: Box4 = [x0.max(0), y0.max(0), x1.min(w), y1.min(h)];
    if b[0] >= b[2] || b[1] >= b[3] {
        return Err(Fail::Other("The box is outside the picture; drag it over the text again.".into()));
    }
    let model = job.ask.model;
    (job.log)(&format!(
        "AI redraw {path} box [{}, {}, {}, {}] ({}×{} px) with {model}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[2] - b[0],
        b[3] - b[1]
    ));
    let mut margin = margin;
    let res = match redraw_crop(&job.ask, im, &b, english, margin, attempt, false) {
        Err(Fail::Refused { message, no_text: false }) if margin > 0 => {
            // filters judge the whole crop: try once more with no surrounding artwork, only the box itself
            (job.log)(&format!("no image returned ({message}); retrying once with a tighter crop (no margin)"));
            margin = 0;
            redraw_crop(&job.ask, im, &b, english, 0, attempt, false)?
        }
        other => other?,
    };
    let check = if job.ask.target == "English" {
        verify_drawn_text(&res.image, text_or(english))
    } else {
        json!({"checked": false, "reason": "drawn-text check reads English only"})
    };
    let pad = if margin != 0 { text_pad(&b) } else { 0 };
    let region = json!({"mode": "ai", "box": b, "crop_box": res.crop_box, "text": text_or(english), "model": model,
                        "result": format!("images/ai/{}.png", res.sha), "feather": 4, "attempt": attempt,
                        "text_check": check, "pad": pad});
    if check.get("checked") == Some(&Value::Bool(true)) && check.get("ok") != Some(&Value::Bool(true)) {
        (job.log)(&format!(
            "⚠ {} — regenerate (attempt {}) or edit the region",
            check.get("problem").and_then(Value::as_str).unwrap_or(""),
            attempt + 1
        ));
    }
    save_region(job.pr, path, &region, &b, true)?;
    let (sw, sh) = (res.crop_box[2] - res.crop_box[0], res.crop_box[3] - res.crop_box[1]);
    let shown = format!("[{}, {}, {}, {}]", b[0], b[1], b[2], b[3]);
    job.pr.log(
        "image",
        &format!("AI redraw {path} box {shown}: sent only a {sw}×{sh} crop of {w}×{h} to {model} ({})", res.note),
    )?;
    (job.log)(&format!("AI redraw {path} {shown}: sent a {sw}×{sh} crop only ({})", res.note));
    Ok(region)
}

/// What `image-ai` on the command line asks for.
pub struct CommandRedraw<'a> {
    pub path: &'a str,
    pub boxes: Vec<Box4>,
    pub english: Option<&'a str>,
    pub model: Option<&'a str>,
    pub margin: i64,
    pub attempt: i64,
}

/// `gametl-engine image-ai`: each box redrawn in turn. Only the box and its margin are ever sent.
pub fn command_line(
    lib: &Library,
    pr: &Project,
    client: &Client,
    want: &CommandRedraw,
    log: &dyn Fn(&str),
) -> Result<Vec<Value>> {
    let Some((reader, _)) = reader_of(pr)? else { return Err(crate::pictures::picturepage::NO_PICTURES.into()) };
    let im = read_image(&reader, want.path)?;
    let settings = crate::translation::translate::queue_settings(lib, pr)?;
    let saved = settings.get("image_model").filter(|m| crate::library::truthy(m)).and_then(Value::as_str);
    let model = want.model.or(saved).unwrap_or(crate::settings::DEFAULT_IMAGE_MODEL);
    let (source, target) = (pr.source_language()?, pr.target_language(lib)?);
    let cache = pr.dir.join("images").join("ai");
    let job = Job { pr, ask: Ask { client, model, cache: &cache, source: &source, target: &target }, log };
    let mut regions = Vec::with_capacity(want.boxes.len());
    for b in &want.boxes {
        regions.push(
            image_ai_at(&job, &im, want.path, b, want.english, want.margin, want.attempt)
                .map_err(|f| f.text().to_string())?,
        );
    }
    Ok(regions)
}

/// Project.image_ai_whole: the WHOLE picture in one request, only when the user explicitly chose it. With boxes, only
/// those areas are taken from the answer; without, the whole picture is replaced.
fn image_ai_whole(
    job: &Job,
    im: &Image,
    path: &str,
    boxes: &[Box4],
    english: Option<&str>,
) -> std::result::Result<Value, Fail> {
    let model = job.ask.model;
    let full: Box4 = [0, 0, im.w as i64, im.h as i64];
    (job.log)(&format!("AI redraw {path}: WHOLE picture {}×{} with {model} (chosen by the user)", im.w, im.h));
    let res = redraw_crop(&job.ask, im, &full, english, 0, 0, true)?;
    let group = format!("w{}", (now() * 1000.0) as i64);
    let areas: Vec<Box4> = if boxes.is_empty() { vec![full] } else { boxes.to_vec() };
    let feather = if boxes.is_empty() { 0 } else { 4 };
    let regions: Vec<Value> = areas
        .iter()
        .map(|b| {
            json!({"mode": "ai", "box": b, "crop_box": res.crop_box, "text": text_or(english), "model": model,
                   "result": format!("images/ai/{}.png", res.sha), "feather": feather, "attempt": 0,
                   "whole": true, "group": group})
        })
        .collect();
    let mut spec = image_spec(job.pr, path)?;
    spec.shift_remove("replacement");
    // a full replacement supersedes earlier edits
    let mut all: Vec<Value> = if boxes.is_empty() {
        Vec::new()
    } else {
        spec.get("regions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|r| !areas.iter().any(|b| same_box(r.get("box"), b)))
            .cloned()
            .collect()
    };
    all.extend(regions.iter().cloned());
    spec.insert("regions".into(), Value::Array(all));
    set_status(job.pr, path, "localized", Some(&Value::Object(spec)))?;
    job.pr.log(
        "image",
        &format!(
            "AI redraw {path}: sent the WHOLE {}×{} picture to {model} ({} area(s) used; {})",
            im.w,
            im.h,
            areas.len(),
            res.note
        ),
    )?;
    let used = if boxes.is_empty() {
        "whole picture replaced".to_string()
    } else {
        format!("{} boxed area(s) used", boxes.len())
    };
    (job.log)(&format!("AI redraw {path}: whole picture sent once; {used} ({})", res.note));
    Ok(json!({"regions": regions, "errors": []}))
}

/// Project.render_image: the picture with every saved edit applied.
fn render_image(pr: &Project, im: &Image, path: &str) -> Result<Image> {
    let mut spec = image_spec(pr, path)?;
    if let Some(rep) = spec.get("replacement").and_then(Value::as_str) {
        return picture::load(&pr.dir.join(rep));
    }
    if let Some(Value::Array(regions)) = spec.get_mut("regions") {
        for r in regions {
            if let Some(result) = r.get("result").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                let full = path_str(&pr.dir.join(result));
                if let Some(o) = r.as_object_mut() {
                    o.insert("result_path".into(), json!(full));
                }
            }
        }
    }
    Ok(picture::render_edit(im, &Value::Object(spec))?.0)
}

/// What a picture's job will do, worked out before anything is uploaded.
struct Plan {
    im: Image,
    boxes: Vec<Box4>,
    groups: Vec<Vec<usize>>,
}

fn read_image(reader: &PictureReader, path: &str) -> Result<Image> {
    let raw = reader(path).ok_or(CANT_READ)?;
    picture::decode(&raw).map_err(|_| CANT_READ.to_string())
}

/// A picture's boxes (a box holding one word twice split in two), grouped by the word they show.
fn plan_of(reader: &PictureReader, path: &str, boxes: &[Box4]) -> Result<Plan> {
    let im = read_image(reader, path)?;
    let boxes = imagecopy::expand_repeats(&im, boxes)?;
    let groups = imagecopy::group_same_word(&im, &boxes)?;
    Ok(Plan { im, boxes, groups })
}

/// Project._derive_copies: the other copies of a redrawn word, made locally in their own style (AI only when that
/// fails).
fn derive_copies(
    job: &Job,
    path: &str,
    plan: &Plan,
    members: &[usize],
    region: &mut Value,
    english: Option<&str>,
    errors: &mut Vec<String>,
) -> Result<Vec<Value>> {
    let mut done = Vec::new();
    let group = format!("g{}", (now() * 1000.0) as i64);
    let edited = render_image(job.pr, &plan.im, path)?;
    let cache = job.ask.cache;
    let master: Box4 =
        serde_json::from_value(region.get("box").cloned().unwrap_or(Value::Null)).map_err(|e| e.to_string())?;
    for i in &members[1..] {
        let copy = plan.boxes[*i];
        let Some((rect, pixels)) = imagecopy::derive_copy(&plan.im, &edited, master, copy)? else {
            // styles could not be matched: draw this copy with AI too
            (job.log)(&format!(
                "box [{}, {}, {}, {}]: could not copy the style; redrawing it with AI instead",
                copy[0], copy[1], copy[2], copy[3]
            ));
            match image_ai(job, &plan.im, path, &copy, english) {
                Ok(r) => done.push(r),
                Err(f) => errors.push(first_part(f.text(), 240)),
            }
            continue;
        };
        std::fs::create_dir_all(cache).map_err(|e| e.to_string())?;
        let hash = crate::store::hex(&Sha256::digest(&pixels.data)[..10]);
        let name = format!("copy-{hash}.png");
        std::fs::write(cache.join(&name), picture::encode(&pixels)?).map_err(|e| e.to_string())?;
        let derived = json!({"mode": "copy", "box": rect, "crop_box": rect, "from_box": region.get("box"),
                             "text": text_or(english), "result": format!("images/ai/{name}"), "group": group});
        if let Some(o) = region.as_object_mut() {
            o.insert("group".into(), json!(group));
        }
        let mut spec = image_spec(job.pr, path)?;
        let mut regions = regions_without(&spec, &rect);
        for r in &mut regions {
            if same_box(r.get("box"), &master)
                && let Some(o) = r.as_object_mut()
            {
                o.insert("group".into(), json!(group));
            }
        }
        regions.push(derived.clone());
        spec.insert("regions".into(), Value::Array(regions));
        set_status(job.pr, path, "localized", Some(&Value::Object(spec)))?;
        done.push(derived);
        (job.log)(&format!(
            "box [{}, {}, {}, {}]: same word as box [{}, {}, {}, {}] — copied in its own style (no upload)",
            copy[0], copy[1], copy[2], copy[3], master[0], master[1], master[2], master[3]
        ));
    }
    Ok(done)
}

/// Project.image_ai_many: the boxes of one or many pictures redrawn as cheaply as possible. Boxes showing the same word
/// in different styles are redrawn once and the other copies derived locally; small crops from all pictures share
/// sheets (ONE image request each, a refused sheet falls back to one request per crop). Only the crops are on a sheet.
fn image_ai_many(job: &Job, plans: &IndexMap<String, Plan>, english: Option<&str>) -> Result<IndexMap<String, Value>> {
    let mut masters: Vec<(String, Box4, Box4)> = Vec::new();
    for (path, plan) in plans {
        for g in &plan.groups {
            let b = plan.boxes[g[0]];
            masters.push((path.clone(), b, crop_with_margin(&plan.im, &b, 12)));
        }
    }
    let model = job.ask.model;
    let mut by_master: HashMap<(String, Box4), Value> = HashMap::new();
    let sheetable: Vec<&(String, Box4, Box4)> =
        masters.iter().filter(|m| english.is_none() && fits_on_sheet(m.2[2] - m.2[0], m.2[3] - m.2[1])).collect();
    if sheetable.len() >= 2 {
        let sizes: Vec<(i64, i64)> = sheetable.iter().map(|m| (m.2[2] - m.2[0], m.2[3] - m.2[1])).collect();
        for placed in plan_sheets(&sizes) {
            let cells: Vec<Cell> = placed
                .iter()
                .map(|(idx, rect)| {
                    let (path, _, cb) = sheetable[*idx];
                    let crop = picture::crop(&picture::convert(&plans[path].im, Mode::Rgba), *cb);
                    let key = picture::chroma_key_for(&crop);
                    Cell { index: *idx, crop, key, rect: *rect }
                })
                .collect();
            (job.log)(&format!("AI redraw: {} small crops on one sheet, sent as ONE request to {model}", cells.len()));
            let (crops, sheet_sha, note) = match redraw_sheet(&job.ask, &cells) {
                Ok(done) => done,
                Err(f) => {
                    let first: String = f.text().split('\n').next().unwrap_or("").chars().take(160).collect();
                    (job.log)(&format!("sheet not redrawn ({first}); redrawing those crops one by one"));
                    continue;
                }
            };
            for (c, piece) in cells.iter().zip(&crops) {
                let (path, b, cb) = sheetable[c.index];
                let name = sha_of(&[&piece.data, sheet_sha.as_bytes()]);
                std::fs::write(job.ask.cache.join(format!("{name}.png")), picture::encode(piece)?)
                    .map_err(|e| e.to_string())?;
                let region = json!({"mode": "ai", "box": b, "crop_box": cb, "text": "", "model": model,
                                    "result": format!("images/ai/{name}.png"), "feather": 4, "attempt": 0,
                                    "sheet": sheet_sha, "pad": text_pad(b)});
                save_region(job.pr, path, &region, b, true)?;
                by_master.insert((path.clone(), *b), region);
            }
            (job.log)(&format!("sheet done: {} crops updated ({note})", cells.len()));
            job.pr.log(
                "image",
                &format!("AI redraw: sheet of {} crops in one request to {model} ({note})", cells.len()),
            )?;
        }
    }
    let mut out: IndexMap<String, (Vec<Value>, Vec<String>)> =
        plans.keys().map(|p| (p.clone(), (Vec::new(), Vec::new()))).collect();
    // everything not done on a sheet: one request per crop; one bad box must not throw away the others
    for (path, b, _) in &masters {
        let key = (path.clone(), *b);
        if by_master.contains_key(&key) {
            continue;
        }
        match image_ai(job, &plans[path].im, path, b, english) {
            Ok(region) => {
                by_master.insert(key, region);
            }
            Err(f) => {
                let m = first_part(f.text(), 240);
                (job.log)(&format!("box [{}, {}, {}, {}] failed: {m}", b[0], b[1], b[2], b[3]));
                if let Some(e) = out.get_mut(path) {
                    e.1.push(m);
                }
            }
        }
    }
    for (path, plan) in plans {
        for members in &plan.groups {
            let Some(mut region) = by_master.remove(&(path.clone(), plan.boxes[members[0]])) else { continue };
            let mut copies = Vec::new();
            let mut errors = Vec::new();
            if members.len() > 1 {
                copies = derive_copies(job, path, plan, members, &mut region, english, &mut errors)?;
            }
            if let Some(e) = out.get_mut(path) {
                e.0.push(region);
                e.0.extend(copies);
                e.1.extend(errors);
            }
        }
    }
    Ok(out.into_iter().map(|(p, (regions, errors))| (p, json!({"regions": regions, "errors": errors}))).collect())
}

// ---------------------------------------------------------------------- the queue (api.m_redraw*)
struct Queued {
    gid: String,
    pdir: PathBuf,
    jobs: IndexMap<String, Vec<Box4>>,
    english: Option<String>,
    whole: bool,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Queued>,
    workers: usize,
    /// (game, picture) being redrawn: one job at a time per picture (each adds regions to its spec)
    working: HashSet<(String, String)>,
}

static QUEUE: LazyLock<(Mutex<Queue>, Condvar)> = LazyLock::new(|| (Mutex::new(Queue::default()), Condvar::new()));

fn state_event(hub: &Hub, gid: &str, path: &str, state: &str) {
    hub.set_redraw(gid, path, Some(state));
    hub.send_json(&json!({"event": "redraw", "game": gid, "path": path, "state": state}));
}

fn failed_event(hub: &Hub, gid: &str, path: &str, error: &str) {
    hub.set_redraw(gid, path, Some(&format!("failed: {error}")));
    hub.send_json(&json!({"event": "redraw", "game": gid, "path": path, "state": "failed", "error": error}));
}

/// api._redraw_result
fn announce(hub: &Hub, gid: &str, path: &str, res: &Value) {
    let empty = Vec::new();
    let regions = res.get("regions").and_then(Value::as_array).unwrap_or(&empty);
    let errors = res.get("errors").and_then(Value::as_array).unwrap_or(&empty);
    if regions.is_empty() {
        let first = errors.first().and_then(Value::as_str).unwrap_or("nothing was redrawn");
        failed_event(hub, gid, path, first);
        return;
    }
    let bad = regions.iter().find_map(|r| {
        let check = r.get("text_check")?;
        let looked = check.get("checked").is_some_and(crate::library::truthy);
        (looked && !check.get("ok").is_some_and(crate::library::truthy)).then(|| check.get("problem").cloned())?
    });
    hub.set_redraw(gid, path, None);
    hub.send_json(&json!({"event": "redraw", "game": gid, "path": path, "state": "done", "failed": errors.len(),
                          "error": errors.first(), "problem": bad}));
}

fn run_job(
    hub: &Hub,
    q: &Queued,
    pr: &Project,
    reader: &PictureReader,
    lib: &Library,
) -> std::result::Result<(), Fail> {
    let settings = crate::translation::translate::queue_settings(lib, pr)?;
    let model = settings
        .get("image_model")
        .filter(|m| crate::library::truthy(m))
        .and_then(Value::as_str)
        .unwrap_or(crate::settings::DEFAULT_IMAGE_MODEL)
        .to_string();
    let (source, target) = (pr.source_language()?, pr.target_language(lib)?);
    for x in q.jobs.keys() {
        state_event(hub, &q.gid, x, "running");
    }
    let plans = if q.whole {
        IndexMap::new()
    } else {
        let mut plans = IndexMap::new();
        for (path, boxes) in &q.jobs {
            plans.insert(path.clone(), plan_of(reader, path, boxes)?);
        }
        plans
    };
    let whole_image = if q.whole {
        let (path, _) = q.jobs.first().ok_or("no picture")?;
        Some(read_image(reader, path)?)
    } else {
        None
    };
    // from here on something may have been uploaded: this job is never handed over, which would pay for it twice
    let paid = |f: Fail| -> Fail {
        if f.text() == CANT_READ { Fail::Other("This picture's other edits can't be combined here.".into()) } else { f }
    };
    let client = Client::new(keystore::get_api_key(), 120.0).map_err(|e| Fail::Other(e.message))?;
    let cache = pr.dir.join("images").join("ai");
    let quiet = |_: &str| {};
    let logged = |m: &str| sessionlog::write("LOG", m);
    let many = !q.whole && q.jobs.len() > 1;
    let log: &dyn Fn(&str) = if many { &logged } else { &quiet };
    let job =
        Job { pr, ask: Ask { client: &client, model: &model, cache: &cache, source: &source, target: &target }, log };
    let english = q.english.as_deref();
    let results: IndexMap<String, Value> = if let Some(im) = whole_image {
        let (path, boxes) = q.jobs.first().ok_or("no picture")?;
        IndexMap::from([(path.clone(), image_ai_whole(&job, &im, path, boxes, english).map_err(paid)?)])
    } else {
        image_ai_many(&job, &plans, english).map_err(|m| paid(Fail::Other(m)))?
    };
    for (path, res) in &results {
        announce(hub, &q.gid, path, res);
    }
    Ok(())
}

fn work_on(hub: &Hub, q: &Queued) {
    let outcome = (|| -> std::result::Result<(), Fail> {
        let lib = Library::open().map_err(|e| e.to_string())?;
        let pr = Project::open(&lib, &path_str(&q.pdir))?;
        let Some((reader, _)) = reader_of(&pr)? else {
            return Err(crate::pictures::picturepage::NO_PICTURES.to_string().into());
        };
        run_job(hub, q, &pr, &reader, &lib)
    })();
    match outcome {
        Ok(()) => {}
        Err(f) => {
            let first = first_part(f.text(), usize::MAX);
            for x in q.jobs.keys() {
                failed_event(hub, &q.gid, x, &first);
            }
        }
    }
}

fn worker(hub: Arc<Hub>) {
    let (queue, ready) = &*QUEUE;
    loop {
        let job = {
            let mut q = lock(queue);
            loop {
                let free = q
                    .waiting
                    .iter()
                    .position(|j| j.jobs.keys().all(|x| !q.working.contains(&(j.gid.clone(), x.clone()))));
                if let Some(at) = free
                    && let Some(j) = q.waiting.remove(at)
                {
                    for x in j.jobs.keys() {
                        q.working.insert((j.gid.clone(), x.clone()));
                    }
                    break j;
                }
                q = ready.wait(q).unwrap_or_else(|e| e.into_inner());
            }
        };
        work_on(&hub, &job);
        let mut q = lock(queue);
        for x in job.jobs.keys() {
            q.working.remove(&(job.gid.clone(), x.clone()));
        }
        ready.notify_all();
    }
}

fn queue_redraw(hub: &Arc<Hub>, job: Queued) -> Result<()> {
    let busy = job.jobs.keys().filter(|x| hub.redraw_busy(&job.gid, x)).count();
    if busy > 0 {
        return Err(if job.jobs.len() == 1 {
            "This picture is already being redrawn.".to_string()
        } else {
            format!("{busy} of these pictures are already being redrawn.")
        });
    }
    for x in job.jobs.keys() {
        state_event(hub, &job.gid, x, "queued");
    }
    let boxes: usize = job.jobs.values().map(Vec::len).sum();
    let whole = if job.whole { " — WHOLE picture" } else { "" };
    sessionlog::write("QUEUE", &format!("AI redraw: {} picture(s), {boxes} box(es){whole}", job.jobs.len()));
    let (queue, ready) = &*QUEUE;
    let mut q = lock(queue);
    q.waiting.push_back(job);
    ready.notify_all();
    while q.workers < 2 {
        q.workers += 1;
        let hub = hub.clone();
        std::thread::spawn(move || worker(hub));
    }
    Ok(())
}

fn ints(v: &Value) -> Result<Vec<Box4>> {
    let mut out = Vec::new();
    for b in v.as_array().into_iter().flatten() {
        let a = b.as_array().filter(|a| a.len() == 4).ok_or(CANT_READ)?;
        let n = |x: &Value| x.as_i64().or(x.as_f64().map(|f| f.trunc() as i64)).ok_or(CANT_READ);
        out.push([n(&a[0])?, n(&a[1])?, n(&a[2])?, n(&a[3])?]);
    }
    Ok(out)
}

fn handled(pr: &Project) -> Result<bool> {
    Ok(crate::pictures::textfind::available() && reader_of(pr)?.is_some())
}

/// m_redraw: AI-redraws the boxes of a picture in the background (only the boxes are uploaded, two jobs at a time).
/// `whole`: the user confirmed sending the WHOLE picture. Its state arrives as {"event": "redraw", "game", "path",
/// "state": queued|running|done|failed}.
pub fn redraw(lib: &Library, hub: &Arc<Hub>, p: &Map<String, Value>) -> Result<Value> {
    let boxes = ints(p.get("boxes").unwrap_or(&Value::Null))?;
    let whole = p.get("whole").is_some_and(crate::library::truthy);
    if boxes.is_empty() && !whole {
        return Err("First box the text: Find Text Automatically, or drag on the picture.".into());
    }
    let pr = Project::open(lib, text(p, "game")?)?;
    if !handled(&pr)? {
        return Err(crate::pictures::picturepage::NO_PICTURES.into());
    }
    let path = text(p, "path")?.to_string();
    let english = p.get("english").and_then(Value::as_str).map(crate::pystr::strip).filter(|s| !s.is_empty());
    queue_redraw(
        hub,
        Queued {
            gid: pr.id.clone(),
            pdir: pr.dir.clone(),
            jobs: IndexMap::from([(path, boxes)]),
            english: english.map(String::from),
            whole,
        },
    )?;
    Ok(json!({"queued": true}))
}

/// m_redraw_many: several pictures with the text boxes found for them; the AI picks the wording. Small labels of all of
/// them share sheets. `whole` (confirmed by the user): each whole picture goes in its own request.
pub fn redraw_many(lib: &Library, hub: &Arc<Hub>, p: &Map<String, Value>) -> Result<Value> {
    let pr = Project::open(lib, text(p, "game")?)?;
    if !handled(&pr)? {
        return Err(crate::pictures::picturepage::NO_PICTURES.into());
    }
    let found = found_boxes(&pr)?;
    let whole = p.get("whole").is_some_and(crate::library::truthy);
    let paths: Vec<String> = p
        .get("paths")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let free: Vec<&String> = paths.iter().filter(|x| !hub.redraw_busy(&pr.id, x)).collect();
    let boxes_of = |x: &str| ints(found.get(x).unwrap_or(&Value::Null));
    if whole {
        for x in &free {
            queue_redraw(
                hub,
                Queued {
                    gid: pr.id.clone(),
                    pdir: pr.dir.clone(),
                    jobs: IndexMap::from([((*x).clone(), boxes_of(x)?)]),
                    english: None,
                    whole: true,
                },
            )?;
        }
        return Ok(json!({"queued": free.len(), "skipped": 0}));
    }
    let mut jobs = IndexMap::new();
    for x in &free {
        let b = boxes_of(x)?;
        if !b.is_empty() {
            jobs.insert((*x).clone(), b);
        }
    }
    let queued = jobs.len();
    if queued > 0 {
        queue_redraw(hub, Queued { gid: pr.id.clone(), pdir: pr.dir.clone(), jobs, english: None, whole: false })?;
    }
    Ok(json!({"queued": queued, "skipped": paths.len() - queued}))
}
