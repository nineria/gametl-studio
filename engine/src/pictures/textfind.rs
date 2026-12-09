//! The local text finder (gametl/imageai.py `detect_text_rapid` with `read=False`, on RapidOCR's PP-OCR models): finds
//! the text lines of a picture, then reads each found box to drop what holds no source-language letters. Runs on this
//! computer through ONNX Runtime; nothing is uploaded. `cv` below holds the OpenCV and Clipper steps RapidOCR calls,
//! written to give the same results, since the boxes are saved in the project.
use crate::pictures::picture::{self, Filter, Image, Mode};
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

type Result<T> = std::result::Result<T, String>;

const DET_MODEL: &str = "PP-OCRv6_medium_det.onnx";
const REC_MODEL: &str = "PP-OCRv6_medium_rec.onnx";
/// The recogniser's characters, one a line: PaddleOCR's own ONNX files keep them in a side file, not in the model.
const REC_KEYS: &str = "PP-OCRv6_medium_rec_keys.txt";
const CLS_MODEL: &str = "ch_ppocr_mobile_v2.0_cls_mobile.onnx";

/// A picture in OpenCV's channel order, three bytes a pixel.
#[derive(Clone)]
pub struct Bgr {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
}

type Quad = [[f32; 2]; 4];

/// One found line: what it reads, where it is in the picture's pixels, and the recogniser's confidence.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub text: String,
    pub bbox: [i64; 4],
    pub confidence: f64,
}

struct Models {
    det: Session,
    rec: Session,
    cls: Session,
    chars: Vec<String>,
}

/// `GAMETL_OCR_MODELS`, or a folder `ocr_models` next to the engine or above it (the finished app: next to it; a
/// development checkout: `engine/ocr_models`, found from the repository root above `target/`).
fn model_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(d) = std::env::var_os("GAMETL_OCR_MODELS") {
        out.push(PathBuf::from(d));
    }
    if let Ok(exe) = std::env::current_exe() {
        out.extend(exe.ancestors().skip(1).flat_map(|dir| [dir.join("ocr_models"), dir.join("engine/ocr_models")]));
    }
    out
}

fn find_models() -> Option<PathBuf> {
    model_dirs().into_iter().find(|d| [DET_MODEL, REC_MODEL, REC_KEYS, CLS_MODEL].iter().all(|m| d.join(m).is_file()))
}

fn session(env: &ort::environment::Environment, path: &Path) -> Result<Session> {
    // three quarters of the logical CPUs shared by the model sets that run side by side, no busy-waiting between calls
    let threads = ((cpus() * 3 / 4) / workers()).clamp(1, 8);
    let text = |e: ort::Error<ort::session::builder::SessionBuilder>| e.to_string();
    Session::builder(env)
        .map_err(|e| e.to_string())?
        .with_optimization_level(GraphOptimizationLevel::All)
        .map_err(text)?
        .with_intra_threads(threads)
        .map_err(text)?
        .with_config_entry("session.intra_op.allow_spinning", "0")
        .map_err(text)?
        .with_config_entry("session.inter_op.allow_spinning", "0")
        .map_err(text)?
        .commit_from_file(path)
        .map_err(|e| e.to_string())
}

fn cpus() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get())
}

/// How many pictures the finder looks at at once: a quarter of the logical CPUs, 1 to 4 (each set of models takes
/// memory, and ONNX Runtime already uses several threads inside one picture).
pub fn workers() -> usize {
    (cpus() / 4).clamp(1, 4)
}

static ENV: OnceLock<std::result::Result<ort::environment::Environment, String>> = OnceLock::new();

fn load_models() -> Result<Models> {
    let dir = find_models().ok_or("GameTL's text finder files are missing. Please reinstall GameTL Studio.")?;
    let env = ENV
        .get_or_init(|| ort::environment::init().with_name("gametl").build().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(|e| e.clone())?;
    let det = session(env, &dir.join(DET_MODEL))?;
    let rec = session(env, &dir.join(REC_MODEL))?;
    let cls = session(env, &dir.join(CLS_MODEL))?;
    let keys =
        std::fs::read_to_string(dir.join(REC_KEYS)).map_err(|e| format!("the text finder's character list: {e}"))?;
    let mut chars = vec!["blank".to_string()];
    chars.extend(keys.split('\n').map(|s| s.trim_end_matches('\r')).filter(|s| !s.is_empty()).map(String::from));
    chars.push(" ".to_string());
    Ok(Models { det, rec, cls, chars })
}

/// `workers()` sets of models, each loaded the first time it is used. A picture takes a free set (or waits for one), so
/// several pictures are looked at side by side.
static POOL: OnceLock<Vec<Mutex<Option<Models>>>> = OnceLock::new();
static TURN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A set of models held for one picture.
struct Lease(std::sync::MutexGuard<'static, Option<Models>>);

impl std::ops::Deref for Lease {
    type Target = Models;
    fn deref(&self) -> &Models {
        self.0.as_ref().expect("loaded in models()")
    }
}

impl std::ops::DerefMut for Lease {
    fn deref_mut(&mut self) -> &mut Models {
        self.0.as_mut().expect("loaded in models()")
    }
}

fn models() -> Result<Lease> {
    let pool = POOL.get_or_init(|| (0..workers()).map(|_| Mutex::new(None)).collect());
    let mut guard = pool.iter().find_map(|s| s.try_lock().ok()).unwrap_or_else(|| {
        let i = TURN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % pool.len();
        pool[i].lock().unwrap_or_else(|e| e.into_inner())
    });
    if guard.is_none() {
        *guard = Some(load_models()?);
    }
    Ok(Lease(guard))
}

/// Can this computer run the finder here (are the model files found)?
pub fn available() -> bool {
    find_models().is_some()
}

fn run(session: &mut Session, shape: Vec<i64>, data: Vec<f32>) -> Result<(Vec<i64>, Vec<f32>)> {
    let input = Tensor::from_array((shape, data.into_boxed_slice())).map_err(|e| e.to_string())?;
    let out = session.run(ort::inputs![input]).map_err(|e| e.to_string())?;
    let (shape, data) = out[0].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
    Ok((shape.to_vec(), data.to_vec()))
}

/// `int(round(x / 32) * 32)` with Python's rounding.
fn to_32(x: i64) -> i64 {
    (x as f64 / 32.0).round_ties_even() as i64 * 32
}

/// RapidOCR's resize_image_within_bounds: the picture and the ratios back to its size. A picture too thin to have a size
/// after rounding is an error, as there: the finder skips it and looks again next time.
fn within_bounds(img: Bgr) -> Result<(Bgr, f64, f64)> {
    const MIN_SIDE: usize = 30;
    const MAX_SIDE: usize = 2000;
    let (mut img, mut ratio_h, mut ratio_w) = (img, 1.0, 1.0);
    let step = |img: &Bgr, ratio: f64| -> Result<(Bgr, f64, f64)> {
        let (rh, rw) = (to_32((img.h as f64 * ratio) as i64), to_32((img.w as f64 * ratio) as i64));
        if rh <= 0 || rw <= 0 {
            return Err("This picture is too thin to look for text in.".to_string());
        }
        let out = cv::resize(img, rw as usize, rh as usize);
        let (h, w) = (img.h as f64 / rh as f64, img.w as f64 / rw as f64);
        Ok((out, h, w))
    };
    if img.w.max(img.h) > MAX_SIDE {
        let ratio = MAX_SIDE as f64 / if img.h > img.w { img.h } else { img.w } as f64;
        (img, ratio_h, ratio_w) = step(&img, ratio)?;
    }
    if img.w.min(img.h) < MIN_SIDE {
        let ratio = MIN_SIDE as f64 / if img.h < img.w { img.h } else { img.w } as f64;
        (img, ratio_h, ratio_w) = step(&img, ratio)?;
    }
    Ok((img, ratio_h, ratio_w))
}

/// `(img.astype("float32") * (1 / 255.0) - 0.5) / 0.5`, channels first, as a float32 tensor.
fn det_tensor(img: &Bgr) -> Vec<f32> {
    let table: Vec<f32> =
        (0..=255u8).map(|v| (((f32::from(v) * (1.0f64 / 255.0) as f32) as f64 - 0.5) / 0.5) as f32).collect();
    let mut out = vec![0f32; img.w * img.h * 3];
    let n = img.w * img.h;
    for (i, p) in img.data.as_chunks::<3>().0.iter().enumerate() {
        for c in 0..3 {
            out[c * n + i] = table[usize::from(p[c])];
        }
    }
    out
}

/// How RapidOCR sizes a picture for the detection model.
#[derive(Clone, Copy)]
enum Sizing {
    /// the finder's own size, chosen beforehand (read=False): no enlarging
    Max,
    /// RapidOCR's default: the short side enlarged to 736 px
    Min736,
}

/// One pass of the detection model: the probability map (w, h, values).
fn det_map(m: &mut Models, img: &Bgr, sizing: Sizing) -> Result<Option<(usize, usize, Vec<f32>)>> {
    let tall = |limit: usize, side: usize| limit as f64 / side as f64;
    let ratio = match sizing {
        Sizing::Max => {
            let max_wh = img.w.max(img.h);
            let limit = if max_wh < 960 {
                960
            } else if max_wh < 1500 {
                1500
            } else {
                2000
            };
            if max_wh > limit { tall(limit, if img.h > img.w { img.h } else { img.w }) } else { 1.0 }
        }
        Sizing::Min736 => {
            const LIMIT: usize = 736;
            if img.w.min(img.h) < LIMIT { tall(LIMIT, if img.h < img.w { img.h } else { img.w }) } else { 1.0 }
        }
    };
    let (rh, rw) = (to_32((img.h as f64 * ratio) as i64), to_32((img.w as f64 * ratio) as i64));
    if rh <= 0 || rw <= 0 {
        return Ok(None);
    }
    let small = cv::resize(img, rw as usize, rh as usize);
    let (shape, data) = run(&mut m.det, vec![1, 3, rh, rw], det_tensor(&small))?;
    let (h, w) = (shape[2] as usize, shape[3] as usize);
    Ok(Some((w, h, data)))
}

fn mini_box(points: &[[i32; 2]]) -> (Quad, f32) {
    let (pts, width, height) = cv::min_area_box(points);
    let mut p = pts;
    p.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let (i1, i4) = if p[1][1] > p[0][1] { (0, 1) } else { (1, 0) };
    let (i2, i3) = if p[3][1] > p[2][1] { (2, 3) } else { (3, 2) };
    ([p[i1], p[i2], p[i3], p[i4]], width.min(height))
}

fn score_fast(map: &[f32], w: usize, h: usize, q: &Quad) -> f64 {
    let lo = |i: usize| q.iter().map(|p| p[i]).fold(f32::INFINITY, f32::min);
    let hi = |i: usize| q.iter().map(|p| p[i]).fold(f32::NEG_INFINITY, f32::max);
    let (top_x, top_y) = (w as i64 - 1, h as i64 - 1);
    let xmin = (lo(0).floor() as i64).clamp(0, top_x);
    let xmax = (hi(0).ceil() as i64).clamp(0, top_x);
    let ymin = (lo(1).floor() as i64).clamp(0, top_y);
    let ymax = (hi(1).ceil() as i64).clamp(0, top_y);
    let (mw, mh) = ((xmax - xmin + 1) as usize, (ymax - ymin + 1) as usize);
    let pts: Vec<[i64; 2]> = q
        .iter()
        .map(|p| [((f64::from(p[0]) - xmin as f64) as f32) as i64, ((f64::from(p[1]) - ymin as f64) as f32) as i64])
        .collect();
    let mask = cv::fill_poly(mw, mh, &pts);
    let (mut sum, mut n) = (0f64, 0usize);
    for y in 0..mh {
        let row = (ymin as usize + y) * w + xmin as usize;
        for x in 0..mw {
            if mask[y * mw + x] != 0 {
                sum += f64::from(map[row + x]);
                n += 1;
            }
        }
    }
    if n == 0 { 0.0 } else { sum * (1.0 / n as f64) }
}

/// DBPostProcess: the boxes of one probability map, in the pixels of a picture of `dest_w`×`dest_h`.
fn boxes_from_map(map: &[f32], w: usize, h: usize, dest_w: usize, dest_h: usize) -> Vec<Quad> {
    const THRESH: f32 = 0.3;
    const BOX_THRESH: f64 = 0.5;
    const MAX_CANDIDATES: usize = 1000;
    const UNCLIP_RATIO: f64 = 1.6;
    const MIN_SIZE: f32 = 3.0;
    let bits: Vec<u8> = map.iter().map(|v| u8::from(*v > THRESH)).collect();
    let bitmap = cv::dilate_2x2(&bits, w, h);
    let contours = cv::find_contours(&bitmap, w, h);
    let mut out = Vec::new();
    for contour in contours.iter().take(MAX_CANDIDATES) {
        let (points, side) = mini_box(contour);
        if side < MIN_SIZE {
            continue;
        }
        if BOX_THRESH > score_fast(map, w, h, &points) {
            continue;
        }
        let grown = cv::unclip(&points, UNCLIP_RATIO);
        if grown.is_empty() {
            continue;
        }
        let (mut quad, side) = mini_box(&grown);
        if side < MIN_SIZE + 2.0 {
            continue;
        }
        for p in &mut quad {
            p[0] = (p[0] / w as f32 * dest_w as f32).round_ties_even().clamp(0.0, dest_w as f32);
            p[1] = (p[1] / h as f32 * dest_h as f32).round_ties_even().clamp(0.0, dest_h as f32);
            *p = [p[0] as i32 as f32, p[1] as i32 as f32];
        }
        // order_points_clockwise + clip_det_res
        let mut by_x = quad;
        by_x.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut left = [by_x[0], by_x[1]];
        let mut right = [by_x[2], by_x[3]];
        left.sort_by(|a, b| a[1].total_cmp(&b[1]));
        right.sort_by(|a, b| a[1].total_cmp(&b[1]));
        let mut rect: Quad = [left[0], right[0], right[1], left[1]];
        for p in &mut rect {
            p[0] = p[0].max(0.0).min(dest_w as f32 - 1.0).trunc();
            p[1] = p[1].max(0.0).min(dest_h as f32 - 1.0).trunc();
        }
        let norm = |a: [f32; 2], b: [f32; 2]| {
            let (dx, dy) = (a[0] - b[0], a[1] - b[1]);
            (dx * dx + dy * dy).sqrt() as i64
        };
        if norm(rect[0], rect[1]) <= 3 || norm(rect[0], rect[3]) <= 3 {
            continue;
        }
        out.push(rect);
    }
    out
}

/// TextDetector.sorted_boxes: top to bottom in lines ten pixels apart, each line left to right.
fn sorted_boxes(mut boxes: Vec<Quad>) -> Vec<Quad> {
    boxes.sort_by(|a, b| a[0][1].total_cmp(&b[0][1]));
    let mut line = 0;
    let mut keyed: Vec<(i32, Quad)> = Vec::with_capacity(boxes.len());
    for (i, b) in boxes.iter().enumerate() {
        if i > 0 && b[0][1] - boxes[i - 1][0][1] >= 10.0 {
            line += 1;
        }
        keyed.push((line, *b));
    }
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then(a.1[0][0].total_cmp(&b.1[0][0])));
    keyed.into_iter().map(|k| k.1).collect()
}

/// A picture ready for the models, and the way back to the original's pixels.
struct Prepared {
    img: Bgr,
    top: usize,
    ratio_h: f64,
    ratio_w: f64,
    ori_w: f32,
    ori_h: f32,
}

/// resize_image_within_bounds + apply_vertical_padding: very wide or very low pictures get black above and below.
fn prepare(img: &Bgr) -> Result<Prepared> {
    let (ori_w, ori_h) = (img.w as f32, img.h as f32);
    let (ready, ratio_h, ratio_w) = within_bounds(img.clone())?;
    let mut top = 0usize;
    let img = if ready.h <= 30 || ready.w as f64 / ready.h as f64 > 8.0 {
        let new_h = ((ready.w as f64 / 8.0) as i64).max(30) * 2;
        top = ((new_h - ready.h as i64).abs() as f64 / 2.0) as usize;
        let mut data = vec![0u8; ready.w * (ready.h + 2 * top) * 3];
        data[top * ready.w * 3..(top + ready.h) * ready.w * 3].copy_from_slice(&ready.data);
        Bgr { w: ready.w, h: ready.h + 2 * top, data }
    } else {
        ready
    };
    Ok(Prepared { img, top, ratio_h, ratio_w, ori_w, ori_h })
}

/// map_boxes_to_original
fn to_original(p: &Prepared, boxes: &mut [Quad]) {
    for q in boxes {
        for c in q.iter_mut() {
            c[1] -= p.top as f32;
            c[0] *= p.ratio_w as f32;
            c[1] *= p.ratio_h as f32;
            c[0] = c[0].max(0.0).min(p.ori_w);
            c[1] = c[1].max(0.0).min(p.ori_h);
        }
    }
}

/// The text lines of a prepared picture, in its pixels.
fn boxes_of(m: &mut Models, p: &Prepared, sizing: Sizing) -> Result<Vec<Quad>> {
    let Some((w, h, map)) = det_map(m, &p.img, sizing)? else { return Ok(Vec::new()) };
    Ok(sorted_boxes(boxes_from_map(&map, w, h, p.img.w, p.img.h)))
}

/// RapidOCR with use_det only: the text lines of a picture, in its pixels.
fn detect(m: &mut Models, img: &Bgr) -> Result<Vec<Quad>> {
    let p = prepare(img)?;
    let mut boxes = boxes_of(m, &p, Sizing::Max)?;
    to_original(&p, &mut boxes);
    Ok(boxes)
}

fn round5(x: f64) -> f64 {
    format!("{x:.5}").parse().unwrap_or(x)
}

/// CTCLabelDecode of one batch's output: (text, score) per picture.
fn decode_lines(shape: &[i64], out: &[f32], chars: &[String]) -> Vec<(String, f64)> {
    let (batch, steps, classes) = (shape[0] as usize, shape[1] as usize, shape[2] as usize);
    let mut lines = Vec::with_capacity(batch);
    for b in 0..batch {
        let mut text = String::new();
        let mut confs = Vec::new();
        let mut prev = usize::MAX;
        for t in 0..steps {
            let at = (b * steps + t) * classes;
            let row = &out[at..at + classes];
            let (mut best, mut top) = (0, row[0]);
            for (i, v) in row.iter().enumerate().skip(1) {
                if *v > top {
                    (best, top) = (i, *v);
                }
            }
            if best != prev && best != 0 {
                text.push_str(chars.get(best).map_or("", String::as_str));
                confs.push(round5(f64::from(top)));
            }
            prev = best;
        }
        let mean = if confs.is_empty() { 0.0 } else { confs.iter().sum::<f64>() / confs.len() as f64 };
        lines.push((text, (mean * 1e5).round_ties_even() / 1e5));
    }
    lines
}

/// The reading model on pictures of one batch (all padded to the widest): (text, score) per picture.
fn read_batch(m: &mut Models, imgs: &[&Bgr]) -> Result<Vec<(String, f64)>> {
    const IMG_H: usize = 48;
    let mut max_ratio = 320.0f64 / 48.0;
    for i in imgs {
        max_ratio = max_ratio.max(i.w as f64 / i.h as f64);
    }
    let img_w = (IMG_H as f64 * max_ratio) as usize;
    let table: Vec<f32> = (0..=255u8).map(|v| (f32::from(v) / 255.0 - 0.5) / 0.5).collect();
    let line = 3 * IMG_H * img_w;
    let mut data = vec![0f32; line * imgs.len()];
    for (n, img) in imgs.iter().enumerate() {
        let wanted = (IMG_H as f64 * (img.w as f64 / img.h as f64)).ceil() as usize;
        let rw = wanted.min(img_w);
        let small = cv::resize(img, rw, IMG_H);
        let one = &mut data[n * line..(n + 1) * line];
        for y in 0..IMG_H {
            for x in 0..rw {
                for c in 0..3 {
                    one[(c * IMG_H + y) * img_w + x] = table[usize::from(small.data[(y * rw + x) * 3 + c])];
                }
            }
        }
    }
    let Models { rec, chars, .. } = m;
    let input =
        Tensor::from_array(([imgs.len(), 3, IMG_H, img_w], data.into_boxed_slice())).map_err(|e| e.to_string())?;
    let out = rec.run(ort::inputs![input]).map_err(|e| e.to_string())?;
    let (shape, data) = out[0].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
    Ok(decode_lines(shape, data, chars))
}

/// The order RapidOCR handles crops in: narrow ones first.
fn by_shape(crops: &[Bgr]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..crops.len()).collect();
    order.sort_by(|a, b| {
        let ratio = |i: usize| crops[i].w as f64 / crops[i].h as f64;
        ratio(*a).total_cmp(&ratio(*b))
    });
    order
}

const BATCH: usize = 6;

/// TextClassifier: crops the model is sure are upside down are turned.
fn turn_upside_down(m: &mut Models, crops: &mut [Bgr]) -> Result<()> {
    const IMG_H: usize = 48;
    const IMG_W: usize = 192;
    const SURE: f32 = 0.9;
    let table: Vec<f32> = (0..=255u8).map(|v| (f32::from(v) / 255.0 - 0.5) / 0.5).collect();
    let order = by_shape(crops);
    for part in order.chunks(BATCH) {
        let line = 3 * IMG_H * IMG_W;
        let mut data = vec![0f32; line * part.len()];
        for (n, i) in part.iter().enumerate() {
            let img = &crops[*i];
            let rw = ((IMG_H as f64 * (img.w as f64 / img.h as f64)).ceil() as usize).min(IMG_W);
            let small = cv::resize(img, rw, IMG_H);
            let one = &mut data[n * line..(n + 1) * line];
            for y in 0..IMG_H {
                for x in 0..rw {
                    for c in 0..3 {
                        one[(c * IMG_H + y) * IMG_W + x] = table[usize::from(small.data[(y * rw + x) * 3 + c])];
                    }
                }
            }
        }
        let (_, out) = run(&mut m.cls, vec![part.len() as i64, 3, IMG_H as i64, IMG_W as i64], data)?;
        for (n, i) in part.iter().enumerate() {
            let (upright, turned) = (out[n * 2], out[n * 2 + 1]);
            if turned > upright && turned > SURE {
                let c = &mut crops[*i];
                let px: Vec<[u8; 3]> = c.data.as_chunks::<3>().0.iter().rev().copied().collect();
                c.data = px.concat();
            }
        }
    }
    Ok(())
}

/// RapidOCR with all three models on one picture: every line it reads and how sure it is.
fn read_all(m: &mut Models, img: &Bgr) -> Result<Vec<(Quad, String, f64)>> {
    let p = prepare(img)?;
    let mut boxes = boxes_of(m, &p, Sizing::Min736)?;
    if boxes.is_empty() {
        return Ok(Vec::new());
    }
    let mut crops: Vec<Bgr> = boxes.iter().map(|q| cv::rotate_crop(&p.img, q)).collect();
    turn_upside_down(m, &mut crops)?;
    let order = by_shape(&crops);
    let mut lines = vec![(String::new(), 0.0); crops.len()];
    for part in order.chunks(BATCH) {
        let imgs: Vec<&Bgr> = part.iter().map(|i| &crops[*i]).collect();
        for (i, line) in part.iter().zip(read_batch(m, &imgs)?) {
            lines[*i] = line;
        }
    }
    to_original(&p, &mut boxes);
    const TEXT_SCORE: f64 = 0.5;
    Ok(boxes
        .into_iter()
        .zip(lines)
        .filter(|(_, (text, score))| !crate::pystr::strip(text).is_empty() && *score >= TEXT_SCORE)
        .map(|(q, (text, score))| (q, text, score))
        .collect())
}

/// imageai.detect_text_rapid(im, min_size, read=True): every line a picture reads, in any language. White lettering on
/// a transparent layer vanishes on white, black lettering on black: both are tried when the picture has transparency.
pub fn read_text(im: &Image, min_size: i64) -> Result<Vec<Found>> {
    const MIN_SCORE: f64 = 0.5;
    let mut m = models()?;
    let work = picture::convert(im, Mode::Rgba);
    let clear = work.data.as_chunks::<4>().0.iter().any(|p| p[3] < 255);
    let backgrounds: &[u32] = if clear { &[0, 255] } else { &[255] };
    let mut res = Vec::new();
    for bg in backgrounds {
        let arr = to_bgr(&flatten_on(&work, *bg));
        for (q, text, score) in read_all(&mut m, &arr)? {
            if score < MIN_SCORE {
                continue;
            }
            let xs = q.map(|p| p[0]);
            let ys = q.map(|p| p[1]);
            let lo = |v: &[f32; 4]| v.iter().copied().fold(f32::INFINITY, f32::min);
            let hi = |v: &[f32; 4]| v.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let (x0, y0) = ((lo(&xs) as i64).max(0), (lo(&ys) as i64).max(0));
            let x1 = (hi(&xs).round_ties_even() as i64).min(im.w as i64);
            let y1 = (hi(&ys).round_ties_even() as i64).min(im.h as i64);
            if x1 - x0 >= min_size && y1 - y0 >= min_size {
                res.push(Found { text, bbox: [x0, y0, x1, y1], confidence: score });
            }
        }
    }
    Ok(res)
}

/// np.rot90(crop, 1): vertical text, top to bottom, becomes left to right.
fn rot90(c: &Bgr) -> Bgr {
    let (w, h) = (c.h, c.w);
    let mut data = Vec::with_capacity(c.data.len());
    for y in 0..h {
        for x in 0..w {
            let at = (x * c.w + (c.w - 1 - y)) * 3;
            data.extend_from_slice(&c.data[at..at + 3]);
        }
    }
    Bgr { w, h, data }
}

/// Verify narrow crops together, including both readings of vertical lettering.
fn read_boxes(m: &mut Models, img: &Bgr, boxes: &[[i64; 4]]) -> Result<Vec<(String, f64)>> {
    let mut variants = Vec::new();
    for (i, b) in boxes.iter().enumerate() {
        variants.push((i, false));
        if (b[3] - b[1]) as f64 > 1.4 * (b[2] - b[0]) as f64 {
            variants.push((i, true));
        }
    }
    let ratio = |&(i, turned): &(usize, bool)| {
        let b = boxes[i];
        let r = (b[2] - b[0]) as f64 / (b[3] - b[1]) as f64;
        if turned { 1.0 / r } else { r }
    };
    variants.sort_by(|a, b| ratio(a).total_cmp(&ratio(b)));
    let mut lines = vec![(String::new(), 0.0); boxes.len()];
    for part in variants.chunks(BATCH) {
        let crops: Vec<_> = part
            .iter()
            .map(|&(i, turned)| {
                let crop = crop_bgr(img, boxes[i]);
                within_bounds(if turned { rot90(&crop) } else { crop }).map(|p| p.0)
            })
            .collect::<Result<_>>()?;
        let imgs: Vec<_> = crops.iter().collect();
        for (&(i, _), line) in part.iter().zip(read_batch(m, &imgs)?) {
            if line.1 > lines[i].1 {
                lines[i] = line;
            }
        }
    }
    Ok(lines)
}

fn is_source_letter(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff66}'..='\u{ff9f}')
}

fn det_scale(w: usize, h: usize) -> f64 {
    const MIN_SIDE: f64 = 256.0;
    const MAX_SIDE: f64 = 4096.0;
    let (lo, hi) = (w.min(h) as f64, w.max(h) as f64);
    let s = if lo < MIN_SIDE { MIN_SIDE / lo } else { 1.0 };
    if hi * s > MAX_SIDE { MAX_SIDE / hi } else { s }
}

/// `flat.paste(work, mask=alpha)` on a plain colour.
fn flatten_on(work: &Image, bg: u32) -> Image {
    let px = work.data.as_chunks::<4>().0;
    let mut data = Vec::with_capacity(px.len() * 3);
    for p in px {
        let a = u32::from(p[3]);
        for v in &p[..3] {
            let t = bg * (255 - a) + u32::from(*v) * a + 128;
            data.push((((t >> 8) + t) >> 8) as u8);
        }
    }
    Image { w: work.w, h: work.h, mode: Mode::Rgb, data, icc: None, palette: false, key: None }
}

/// Ignore transparent padding and choose a backing colour that keeps the visible ink in contrast.
fn scan_image(im: &Image) -> Option<(Image, [i64; 2])> {
    let work = picture::convert(im, Mode::Rgba);
    let mut bounds = [work.w, work.h, 0, 0];
    let mut shades = [0u64; 256];
    let mut clear = false;
    for (i, p) in work.data.as_chunks::<4>().0.iter().enumerate() {
        clear |= p[3] < 255;
        if p[3] == 0 {
            continue;
        }
        let (x, y) = (i % work.w, i / work.w);
        bounds = [bounds[0].min(x), bounds[1].min(y), bounds[2].max(x + 1), bounds[3].max(y + 1)];
        let shade = (77 * usize::from(p[0]) + 150 * usize::from(p[1]) + 29 * usize::from(p[2])) >> 8;
        shades[shade] += u64::from(p[3]);
    }
    if bounds[2] == 0 {
        return None;
    }
    if !clear {
        return Some((picture::convert(&work, Mode::Rgb), [0, 0]));
    }
    let score = |bg: usize| {
        let (mut contrast, mut total) = (0, 0);
        for (shade, weight) in shades.iter().enumerate() {
            let distance = shade.abs_diff(bg) as u64;
            if distance >= 64 {
                contrast += weight;
            }
            total += weight * distance;
        }
        (contrast, total)
    };
    // Grey preserves mixed black/white lettering; light or dark backing also reveals grey text.
    let mut bg = 128;
    for candidate in [0, 255] {
        if score(candidate) > score(bg) {
            bg = candidate;
        }
    }
    let [left, top, right, bottom] = bounds;
    let crop = [
        left.saturating_sub(16) as i64,
        top.saturating_sub(16) as i64,
        (right + 16).min(work.w) as i64,
        (bottom + 16).min(work.h) as i64,
    ];
    Some((flatten_on(&picture::crop(&work, crop), bg as u32), [crop[0], crop[1]]))
}

fn to_bgr(im: &Image) -> Bgr {
    let mut data = Vec::with_capacity(im.data.len());
    for p in im.data.as_chunks::<3>().0 {
        data.extend_from_slice(&[p[2], p[1], p[0]]);
    }
    Bgr { w: im.w, h: im.h, data }
}

fn crop_bgr(im: &Bgr, b: [i64; 4]) -> Bgr {
    let [x0, y0, x1, y1] = b.map(|v| v as usize);
    let mut data = Vec::with_capacity((x1 - x0) * (y1 - y0) * 3);
    for y in y0..y1 {
        data.extend_from_slice(&im.data[(y * im.w + x0) * 3..(y * im.w + x1) * 3]);
    }
    Bgr { w: x1 - x0, h: y1 - y0, data }
}

/// imageai.detect_text_rapid(im, read=False): the source-language text lines of a picture.
pub fn find_text(im: &Image) -> Result<Vec<Found>> {
    const MIN_SIZE: i64 = 6;
    const VERIFY_MIN_SCORE: f64 = 0.3;
    const VERIFY_SINGLE_SCORE: f64 = 0.9;
    let Some((flat, offset)) = scan_image(im) else {
        return Ok(Vec::new());
    };
    let mut m = models()?;
    let arr = to_bgr(&flat);
    let scale = det_scale(flat.w, flat.h);
    let seen = if scale == 1.0 {
        arr.clone()
    } else {
        let size = |v: usize| ((v as f64 * scale).round_ties_even() as usize).max(1);
        let f = if scale > 1.0 { Filter::Bicubic } else { Filter::Lanczos };
        to_bgr(&picture::resize(&flat, size(flat.w), size(flat.h), f, None))
    };
    let mut boxes = Vec::new();
    for q in detect(&mut m, &seen)? {
        let xs = q.map(|p| p[0] / scale as f32);
        let ys = q.map(|p| p[1] / scale as f32);
        let lo = |v: &[f32; 4]| v.iter().copied().fold(f32::INFINITY, f32::min);
        let hi = |v: &[f32; 4]| v.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let (x0, y0) = ((lo(&xs) as i64).max(0), (lo(&ys) as i64).max(0));
        let x1 = (hi(&xs).round_ties_even() as i64).min(flat.w as i64);
        let y1 = (hi(&ys).round_ties_even() as i64).min(flat.h as i64);
        if x1 - x0 < MIN_SIZE || y1 - y0 < MIN_SIZE {
            continue;
        }
        boxes.push([x0, y0, x1, y1]);
    }
    let lines = read_boxes(&mut m, &arr, &boxes)?;
    let mut res = Vec::new();
    for (bbox, (text, score)) in boxes.into_iter().zip(lines) {
        // keep only boxes that read as source-language letters: drops eyes, blush, patterns and text that is already
        // English. A lone character is how artwork usually misreads: it must be read with high confidence.
        let cjk = text.chars().filter(|c| is_source_letter(*c)).count();
        if score < VERIFY_MIN_SCORE || cjk == 0 || (cjk == 1 && score < VERIFY_SINGLE_SCORE) {
            continue;
        }
        let [x0, y0, x1, y1] = bbox;
        let bbox = [x0 + offset[0], y0 + offset[1], x1 + offset[0], y1 + offset[1]];
        res.push(Found { text, bbox, confidence: score });
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transparent_padding_and_invisible_pixels_are_not_scanned() {
        let mut image = Image::new(200, 160, Mode::Rgba, 0);
        assert!(scan_image(&image).is_none());
        assert!(find_text(&image).unwrap().is_empty());
        for y in 70..90 {
            for x in 80..120 {
                image.data[(y * image.w + x) * 4..(y * image.w + x + 1) * 4].copy_from_slice(&[128, 128, 128, 255]);
            }
        }
        let (flat, offset) = scan_image(&image).unwrap();
        assert_eq!(offset, [64, 54]);
        assert_eq!((flat.w, flat.h), (72, 52));
        assert_eq!(&flat.data[..3], &[0, 0, 0]);
        let ink = (16 * flat.w + 16) * 3;
        assert_eq!(&flat.data[ink..ink + 3], &[128, 128, 128]);
    }

    #[test]
    fn mixed_light_and_dark_transparent_ink_stays_visible() {
        let mut image = Image::new(3, 1, Mode::Rgba, 0);
        image.data[..4].copy_from_slice(&[255, 255, 255, 255]);
        image.data[4..8].copy_from_slice(&[0, 0, 0, 255]);
        let (flat, offset) = scan_image(&image).unwrap();
        assert_eq!(offset, [0, 0]);
        assert_eq!(flat.data, [255, 255, 255, 0, 0, 0, 128, 128, 128]);
        let opaque = Image::new(20, 10, Mode::Rgb, 73);
        let (flat, offset) = scan_image(&opaque).unwrap();
        assert_eq!(flat.data, opaque.data);
        assert_eq!(offset, [0, 0]);
    }

    #[test]
    #[ignore = "requires the bundled OCR models; run in release mode for timings"]
    fn scan_fixture_accuracy_and_speed() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ocr");
        drop(models().unwrap());
        let menu =
            ["はじめから", "つづきから", "設定", "終了", "音楽", "画面", "戻る", "決定", "キャンセル", "アイテム"];
        for (name, expected) in [
            ("menu", menu.as_slice()),
            ("transparent", &menu[..2]),
            ("small", &menu[..6]),
            ("gray", &menu[..1]),
            ("empty", &menu[..0]),
        ] {
            let image = picture::decode(&std::fs::read(root.join(format!("{name}.png"))).unwrap()).unwrap();
            let start = std::time::Instant::now();
            let found = find_text(&image).unwrap();
            eprintln!("{name}: {:?} {found:?}", start.elapsed());
            assert_eq!(found.len(), expected.len(), "{name}: {found:?}");
            for text in expected {
                assert!(found.iter().any(|f| f.text == *text), "{name}: missing {text}: {found:?}");
            }
            for f in &found {
                let [left, top, right, bottom] = f.bbox;
                assert!(left >= 0 && top >= 0 && right <= image.w as i64 && bottom <= image.h as i64);
                assert!(left < right && top < bottom);
                if name == "gray" {
                    assert!(left >= 380 && top >= 320 && right <= 560 && bottom <= 390, "{f:?}");
                }
            }
        }
    }
}

/// The OpenCV and Clipper steps RapidOCR calls.
mod cv {
    use super::{Bgr, Quad};

    /// `cv2.resize(img, (w, h))` with its default bilinear filter: OpenCV's 8-bit fixed-point version.
    pub fn resize(img: &Bgr, w: usize, h: usize) -> Bgr {
        if img.w == w && img.h == h {
            return img.clone();
        }
        if img.w == w * 2 && img.h == h * 2 {
            return half(img, w, h);
        }
        const ONE: f32 = 2048.0;
        let table = |from: usize, to: usize, clamp: bool| -> Vec<(i64, i32, i32)> {
            let scale = 1.0 / (to as f64 / from as f64);
            (0..to)
                .map(|d| {
                    let f = ((d as f64 + 0.5) * scale - 0.5) as f32;
                    let mut s = f.floor() as i64;
                    let mut f = f - s as f32;
                    if clamp {
                        if s < 0 {
                            (f, s) = (0.0, 0);
                        }
                        if s >= from as i64 - 1 {
                            (f, s) = (0.0, from as i64 - 1);
                        }
                    }
                    let a = ((1.0 - f) * ONE).round_ties_even() as i32;
                    let b = (f * ONE).round_ties_even() as i32;
                    (s, a, b)
                })
                .collect()
        };
        let xs = table(img.w, w, true);
        let ys = table(img.h, h, false);
        let hline = |row: usize| -> Vec<i32> {
            let src = &img.data[row * img.w * 3..(row + 1) * img.w * 3];
            let mut out = Vec::with_capacity(w * 3);
            for (s, a, b) in &xs {
                let s = *s as usize;
                for c in 0..3 {
                    let v = i32::from(src[s * 3 + c]);
                    // the last source pixel has nothing to its right
                    out.push(if s + 1 >= img.w { v * 2048 } else { v * a + i32::from(src[(s + 1) * 3 + c]) * b });
                }
            }
            out
        };
        let mut data = vec![0u8; w * h * 3];
        let top = img.h as i64 - 1;
        let mut held: [(i64, Vec<i32>); 2] = [(-1, Vec::new()), (-1, Vec::new())];
        let line = w * 3;
        for (dy, (s, b0, b1)) in ys.iter().enumerate() {
            let (r0, r1) = ((*s).clamp(0, top), (*s + 1).clamp(0, top));
            for r in [r0, r1] {
                if held[0].0 != r && held[1].0 != r {
                    let slot = usize::from(held[0].0 == r0 || held[0].0 == r1);
                    held[slot] = (r, hline(r as usize));
                }
            }
            let pick = |r: i64| if held[0].0 == r { &held[0].1 } else { &held[1].1 };
            let (s0, s1) = (pick(r0), pick(r1));
            let out = &mut data[dy * line..(dy + 1) * line];
            // the vector version OpenCV uses for whole blocks, its plain version for the rest of the line
            let blocks = line - line % LANES;
            for x in 0..blocks {
                let v = (((s0[x] >> 4) * b0) >> 16) + (((s1[x] >> 4) * b1) >> 16);
                out[x] = ((v + 2) >> 2).clamp(0, 255) as u8;
            }
            for x in blocks..line {
                out[x] = ((s0[x] * b0 + s1[x] * b1 + (1 << 21)) >> 22).clamp(0, 255) as u8;
            }
        }
        Bgr { w, h, data }
    }

    /// How many bytes OpenCV's line loop takes at a time.
    const LANES: usize = 16;

    /// OpenCV turns an exact halving into averages of 2×2 pixels.
    fn half(img: &Bgr, w: usize, h: usize) -> Bgr {
        let mut data = Vec::with_capacity(w * h * 3);
        let at = |x: usize, y: usize, c: usize| u32::from(img.data[(y * img.w + x) * 3 + c]);
        for y in 0..h {
            for x in 0..w {
                for c in 0..3 {
                    let s = at(x * 2, y * 2, c)
                        + at(x * 2 + 1, y * 2, c)
                        + at(x * 2, y * 2 + 1, c)
                        + at(x * 2 + 1, y * 2 + 1, c);
                    data.push(((s + 2) >> 2) as u8);
                }
            }
        }
        Bgr { w, h, data }
    }

    /// get_rotate_crop_image: a found line cut out straight (`cv2.warpPerspective` with OpenCV 5's cubic filter and the
    /// edge pixels repeated); a tall one is turned on its side.
    pub fn rotate_crop(img: &Bgr, q: &Quad) -> Bgr {
        let norm = |a: [f32; 2], b: [f32; 2]| {
            let (dx, dy) = (a[0] - b[0], a[1] - b[1]);
            (dx * dx + dy * dy).sqrt()
        };
        let w = norm(q[0], q[1]).max(norm(q[2], q[3])) as usize;
        let h = norm(q[0], q[3]).max(norm(q[1], q[2])) as usize;
        let to = [[0.0, 0.0], [w as f32, 0.0], [w as f32, h as f32], [0.0, h as f32]];
        let m = invert3(&perspective_transform(q, &to));
        let m = m.map(|v| v as f32);
        let mut data = vec![0u8; w * h * 3];
        for y in 0..h {
            let (mx, my, mz) = (y as f32 * m[1] + m[2], y as f32 * m[4] + m[5], y as f32 * m[7] + m[8]);
            for x in 0..w {
                let xf = x as f64;
                let inv = 1.0 / (f64::from(mz) + f64::from(m[6]) * xf);
                let xs = ((f64::from(mx) + f64::from(m[0]) * xf) * inv) as f32;
                let ys = ((f64::from(my) + f64::from(m[3]) * xf) * inv) as f32;
                let out = &mut data[(y * w + x) * 3..(y * w + x + 1) * 3];
                cubic_pixel(img, xs, ys, out);
            }
        }
        let out = Bgr { w, h, data };
        if h as f64 >= 1.5 * w as f64 {
            let mut turned = Vec::with_capacity(out.data.len());
            for ty in 0..w {
                for tx in 0..h {
                    let at = (tx * w + (w - 1 - ty)) * 3;
                    turned.extend_from_slice(&out.data[at..at + 3]);
                }
            }
            return Bgr { w: h, h: w, data: turned };
        }
        out
    }

    /// `cv2.getPerspectiveTransform`
    fn perspective_transform(from: &Quad, to: &Quad) -> [f64; 9] {
        let mut a = [[0f64; 9]; 8];
        for i in 0..4 {
            let (sx, sy) = (f64::from(from[i][0]), f64::from(from[i][1]));
            let (dx, dy) = (f64::from(to[i][0]), f64::from(to[i][1]));
            a[i] = [sx, sy, 1.0, 0.0, 0.0, 0.0, -sx * dx, -sy * dx, dx];
            a[i + 4] = [0.0, 0.0, 0.0, sx, sy, 1.0, -sx * dy, -sy * dy, dy];
        }
        for col in 0..8 {
            let top = (col..8).max_by(|x, y| a[*x][col].abs().total_cmp(&a[*y][col].abs())).unwrap_or(col);
            a.swap(col, top);
            for row in col + 1..8 {
                let pivot = a[col];
                let f = a[row][col] / pivot[col];
                for (v, p) in a[row].iter_mut().zip(&pivot).skip(col) {
                    *v -= f * p;
                }
            }
        }
        let mut m = [0f64; 9];
        m[8] = 1.0;
        for i in (0..8).rev() {
            let mut v = a[i][8];
            for k in i + 1..8 {
                v -= a[i][k] * m[k];
            }
            m[i] = v / a[i][i];
        }
        m
    }

    fn invert3(m: &[f64; 9]) -> [f64; 9] {
        let c = [
            m[4] * m[8] - m[5] * m[7],
            m[2] * m[7] - m[1] * m[8],
            m[1] * m[5] - m[2] * m[4],
            m[5] * m[6] - m[3] * m[8],
            m[0] * m[8] - m[2] * m[6],
            m[2] * m[3] - m[0] * m[5],
            m[3] * m[7] - m[4] * m[6],
            m[1] * m[6] - m[0] * m[7],
            m[0] * m[4] - m[1] * m[3],
        ];
        let det = m[0] * c[0] + m[1] * c[3] + m[2] * c[6];
        if det == 0.0 {
            return [0.0; 9];
        }
        c.map(|v| v / det)
    }

    /// One pixel of OpenCV 5's bicubic warp (A = -0.75), edge pixels repeated.
    fn cubic_pixel(img: &Bgr, xs: f32, ys: f32, out: &mut [u8]) {
        const A: f32 = -0.75;
        let weights = |alpha: f32| -> [f32; 4] {
            let (a2, b) = (alpha * alpha, 1.0 - alpha);
            let w0 = A * alpha * (b * b);
            let w3 = A * a2 * b;
            let w1 = a2 * ((A + 2.0) * alpha - (A + 3.0)) + 1.0;
            [w0, w1, 1.0 - w0 - w1 - w3, w3]
        };
        let (bw, bh) = (img.w.max(16) as f32, img.h.max(16) as f32);
        let (vx, vy) = (xs.clamp(-bw, bw * 2.0), ys.clamp(-bh, bh * 2.0));
        let (ix, iy) = (vx.floor(), vy.floor());
        let (wx, wy) = (weights(vx - ix), weights(vy - iy));
        let (x0, y0) = (ix as i64 - 1, iy as i64 - 1);
        let mut acc = [0f32; 3];
        for (row, wr) in wy.iter().enumerate() {
            let y = (y0 + row as i64).clamp(0, img.h as i64 - 1) as usize;
            for (c, total) in acc.iter_mut().enumerate() {
                let mut sum = 0f32;
                for (col, wc) in wx.iter().enumerate() {
                    let x = (x0 + col as i64).clamp(0, img.w as i64 - 1) as usize;
                    sum += f32::from(img.data[(y * img.w + x) * 3 + c]) * wc;
                }
                *total += sum * wr;
            }
        }
        for c in 0..3 {
            out[c] = acc[c].round_ties_even().clamp(0.0, 255.0) as u8;
        }
    }

    /// `cv2.dilate(mask, np.ones((2, 2)))`: a pixel is on when it or its left, upper or upper-left neighbour is.
    pub fn dilate_2x2(bits: &[u8], w: usize, h: usize) -> Vec<u8> {
        let mut out = vec![0u8; bits.len()];
        for y in 0..h {
            for x in 0..w {
                let mut on = bits[y * w + x];
                if x > 0 {
                    on |= bits[y * w + x - 1];
                }
                if y > 0 {
                    on |= bits[(y - 1) * w + x];
                    if x > 0 {
                        on |= bits[(y - 1) * w + x - 1];
                    }
                }
                out[y * w + x] = on;
            }
        }
        out
    }

    /// `cv2.findContours(mask, RETR_LIST, CHAIN_APPROX_SIMPLE)` (Suzuki-Abe border following).
    pub fn find_contours(bits: &[u8], w: usize, h: usize) -> Vec<Vec<[i32; 2]>> {
        const DELTA: [(i32, i32); 8] = [(1, 0), (1, -1), (0, -1), (-1, -1), (-1, 0), (-1, 1), (0, 1), (1, 1)];
        let step = w + 2;
        let mut img = vec![0i8; step * (h + 2)];
        for y in 0..h {
            for x in 0..w {
                img[(y + 1) * step + x + 1] = i8::from(bits[y * w + x] != 0);
            }
        }
        let offset = |at: usize, s: usize| -> usize {
            let (dx, dy) = DELTA[s & 7];
            (at as i64 + i64::from(dx) + i64::from(dy) * step as i64) as usize
        };
        const NBD: i8 = 2;
        const RIGHT: i8 = NBD | -128;
        let mut out = Vec::new();
        for y in 1..=h {
            let mut prev = 0i8;
            let mut x = 1;
            while x <= w {
                let p = img[y * step + x];
                if p == prev {
                    x += 1;
                    continue;
                }
                let outer = prev == 0 && p == 1;
                let hole = !outer && p == 0 && prev >= 1;
                if outer || hole {
                    let ox = x - usize::from(hole);
                    let i0 = y * step + ox;
                    let mut pt = [ox as i32 - 1, y as i32 - 1];
                    let mut points = Vec::new();
                    let mut s_end = if hole { 0usize } else { 4 };
                    let mut s = s_end;
                    let mut i1;
                    loop {
                        s = (s + 7) & 7;
                        i1 = offset(i0, s);
                        if img[i1] != 0 || s == s_end {
                            break;
                        }
                    }
                    if s == s_end {
                        img[i0] = RIGHT;
                        points.push(pt);
                    } else {
                        let mut i3 = i0;
                        let mut prev_s = s ^ 4;
                        loop {
                            s_end = s;
                            let mut i4;
                            let mut k = s;
                            loop {
                                k += 1;
                                i4 = offset(i3, k);
                                if img[i4] != 0 || k >= 15 {
                                    break;
                                }
                            }
                            s = k & 7;
                            if s.wrapping_sub(1) < s_end {
                                img[i3] = RIGHT;
                            } else if img[i3] == 1 {
                                img[i3] = NBD;
                            }
                            if s != prev_s {
                                points.push(pt);
                                prev_s = s;
                            }
                            pt[0] += DELTA[s].0;
                            pt[1] += DELTA[s].1;
                            if i4 == i0 && i3 == i1 {
                                break;
                            }
                            i3 = i4;
                            s = (s + 4) & 7;
                        }
                    }
                    out.push(points);
                }
                prev = img[y * step + x];
                x += 1;
            }
        }
        out.reverse();
        out
    }

    fn sign(v: i64) -> i32 {
        v.signum() as i32
    }

    fn sklansky(a: &[[i32; 2]], start: i32, end: i32, nsign: i32, sign2: i32) -> Vec<i32> {
        let at = |i: i32| a[i as usize];
        if start == end || at(start) == at(end) {
            return vec![start];
        }
        let incr = if end > start { 1 } else { -1 };
        let (mut pprev, mut pcur, mut pnext) = (start, start + incr, start + 2 * incr);
        let mut stack = vec![pprev, pcur, pnext];
        let after = end + incr;
        while pnext != after {
            let (cury, nexty) = (at(pcur)[1], at(pnext)[1]);
            let by = i64::from(nexty) - i64::from(cury);
            if sign(by) != nsign {
                let ax = i64::from(at(pcur)[0]) - i64::from(at(pprev)[0]);
                let bx = i64::from(at(pnext)[0]) - i64::from(at(pcur)[0]);
                let ay = i64::from(cury) - i64::from(at(pprev)[1]);
                let convexity = ay * bx - ax * by;
                if sign(convexity) == sign2 && (ax != 0 || ay != 0) {
                    pprev = pcur;
                    pcur = pnext;
                    pnext += incr;
                    stack.push(pnext);
                } else if pprev == start {
                    pcur = pnext;
                    stack[1] = pcur;
                    pnext += incr;
                    stack[2] = pnext;
                } else {
                    let n = stack.len();
                    stack[n - 2] = pnext;
                    pcur = pprev;
                    pprev = stack[n - 4];
                    stack.pop();
                }
            } else {
                pnext += incr;
                let n = stack.len();
                stack[n - 1] = pnext;
            }
        }
        stack.pop();
        stack
    }

    /// `cv2.convexHull(points, clockwise=False)`, as the points themselves.
    fn convex_hull(points: &[[i32; 2]]) -> Vec<[i32; 2]> {
        let total = points.len();
        if total == 0 {
            return Vec::new();
        }
        let mut order: Vec<usize> = (0..total).collect();
        order.sort_by_key(|i| points[*i]);
        let sorted: Vec<[i32; 2]> = order.iter().map(|i| points[*i]).collect();
        let (mut miny, mut maxy) = (0usize, 0usize);
        for i in 1..total {
            if sorted[miny][1] > sorted[i][1] {
                miny = i;
            }
            if sorted[maxy][1] < sorted[i][1] {
                maxy = i;
            }
        }
        let mut hull: Vec<usize> = Vec::new();
        if sorted[0] == sorted[total - 1] {
            hull.push(order[0]);
        } else {
            let last = total as i32 - 1;
            // upper half (not clockwise: the two stacks swap)
            let tr = sklansky(&sorted, 0, maxy as i32, -1, 1);
            let tl = sklansky(&sorted, last, maxy as i32, -1, -1);
            for i in 0..tl.len().saturating_sub(1) {
                hull.push(order[tl[i] as usize]);
            }
            for i in (1..tr.len()).rev() {
                hull.push(order[tr[i] as usize]);
            }
            let stop = if tr.len() > 2 {
                tr[1]
            } else if tl.len() > 2 {
                tl[tl.len() - 2]
            } else {
                -1
            };
            // lower half
            let mut bl = sklansky(&sorted, 0, miny as i32, 1, -1);
            let mut br = sklansky(&sorted, last, miny as i32, 1, 1);
            if stop >= 0 {
                let check = if bl.len() > 2 {
                    bl[1]
                } else if bl.len() + br.len() > 2 {
                    br[2 - bl.len()]
                } else {
                    -1
                };
                if check == stop || (check >= 0 && sorted[check as usize] == sorted[stop as usize]) {
                    // all the points on one line: the lower part mirrors the upper one
                    bl.truncate(2);
                    br.truncate(2);
                }
            }
            for i in 0..bl.len().saturating_sub(1) {
                hull.push(order[bl[i] as usize]);
            }
            for i in (1..br.len()).rev() {
                hull.push(order[br[i] as usize]);
            }
        }
        let nout = hull.len();
        // OpenCV turns the hull so that its indices run in one direction where they can
        if nout >= 3 {
            let (mut min_idx, mut max_idx, mut lt) = (0usize, 0usize, 0usize);
            for i in 1..nout {
                let idx = hull[i];
                lt += usize::from(hull[i - 1] < idx);
                if lt > 1 && lt + 2 <= i {
                    break;
                }
                if idx < hull[min_idx] {
                    min_idx = i;
                }
                if idx > hull[max_idx] {
                    max_idx = i;
                }
            }
            let mmdist = min_idx.abs_diff(max_idx);
            if (mmdist == 1 || mmdist == nout - 1) && (lt <= 1 || lt + 2 >= nout) {
                let ascending = (max_idx + 1) % nout == min_idx;
                let i0 = if ascending { min_idx } else { max_idx };
                if i0 > 0 {
                    let mut turned = Vec::with_capacity(nout);
                    let mut j = i0;
                    let mut whole = true;
                    for i in 0..nout {
                        let curr = hull[j] as i64;
                        turned.push(hull[j]);
                        let next = hull[(j + 1) % nout] as i64;
                        let next2 = hull[(j + 2) % nout] as i64;
                        if i + 2 < nout && (next - curr) * (next2 - next) < 0 {
                            whole = false;
                            break;
                        }
                        j = (j + 1) % nout;
                    }
                    if whole {
                        hull = turned;
                    }
                }
            }
        }
        hull.iter().map(|i| points[*i]).collect()
    }

    /// OpenCV 5's rotatingCalipers for a counter-clockwise hull: a corner of the smallest rectangle and its two sides.
    fn calipers(points: &[[f32; 2]]) -> [[f32; 2]; 3] {
        let n = points.len();
        let mut minarea = f32::MAX;
        let (mut left, mut bottom, mut right, mut top) = (0usize, 0usize, 0usize, 0usize);
        let mut vect = vec![[0f32; 2]; n];
        let mut inv = vec![0f32; n];
        let mut pt0 = points[0];
        let (mut left_x, mut right_x, mut top_y, mut bottom_y) = (pt0[0], pt0[0], pt0[1], pt0[1]);
        for i in 0..n {
            if pt0[0] < left_x {
                left_x = pt0[0];
                left = i;
            }
            if pt0[0] > right_x {
                right_x = pt0[0];
                right = i;
            }
            if pt0[1] > top_y {
                top_y = pt0[1];
                top = i;
            }
            if pt0[1] < bottom_y {
                bottom_y = pt0[1];
                bottom = i;
            }
            let pt = points[if i + 1 < n { i + 1 } else { 0 }];
            let (dx, dy) = (f64::from(pt[0] - pt0[0]), f64::from(pt[1] - pt0[1]));
            vect[i] = [dx as f32, dy as f32];
            inv[i] = (1.0 / (dx * dx + dy * dy).sqrt()) as f32;
            pt0 = pt;
        }
        let mut seq = [bottom, right, top, left];
        let mut best = (0usize, 0f32, 0f32, 0f32, 0f32, 0usize);
        // is the first vector to the right (clockwise) of the second?
        let is_right = |a: [f32; 2], b: [f32; 2]| a[1] * b[0] + (-a[0]) * b[1] < 0.0;
        for _ in 0..n {
            let (v0, v1, v2, v3) = (vect[seq[0]], vect[seq[1]], vect[seq[2]], vect[seq[3]]);
            let rot = [v0, [v1[1], -v1[0]], [-v2[0], -v2[1]], [-v3[1], v3[0]]];
            let mut main = 0;
            for i in 1..4 {
                if is_right(rot[i], rot[main]) {
                    main = i;
                }
            }
            let at = seq[main];
            let (lx, ly) = (vect[at][0] * inv[at], vect[at][1] * inv[at]);
            let (base_a, base_b) = match main {
                0 => (lx, ly),
                1 => (ly, -lx),
                2 => (-lx, -ly),
                _ => (-ly, lx),
            };
            seq[main] = if seq[main] + 1 == n { 0 } else { seq[main] + 1 };
            let (dx, dy) = (points[seq[1]][0] - points[seq[3]][0], points[seq[1]][1] - points[seq[3]][1]);
            let width = dx * base_a + dy * base_b;
            let (dx, dy) = (points[seq[2]][0] - points[seq[0]][0], points[seq[2]][1] - points[seq[0]][1]);
            let height = -dx * base_b + dy * base_a;
            let area = width * height;
            if area <= minarea {
                minarea = area;
                best = (seq[3], base_a, width, base_b, height, seq[0]);
            }
        }
        let (left_at, a1, width, b1, height, bottom_at) = best;
        let (a2, b2) = (-b1, a1);
        let c1 = a1 * points[left_at][0] + points[left_at][1] * b1;
        let c2 = a2 * points[bottom_at][0] + points[bottom_at][1] * b2;
        let idet = 1.0 / (a1 * b2 - a2 * b1);
        let px = (c1 * b2 - c2 * b1) * idet;
        let py = (a1 * c2 - a2 * c1) * idet;
        [[px, py], [a1 * width, b1 * width], [a2 * height, b2 * height]]
    }

    /// `cv2.boxPoints(cv2.minAreaRect(points))` and the rectangle's two sides (OpenCV 5's).
    pub fn min_area_box(points: &[[i32; 2]]) -> (Quad, f32, f32) {
        let hull: Vec<[f32; 2]> = convex_hull(points).iter().map(|p| [p[0] as f32, p[1] as f32]).collect();
        let n = hull.len();
        let (mut cx, mut cy, mut w, mut h) = (0f32, 0f32, 0f32, 0f32);
        let mut angle = -std::f64::consts::FRAC_PI_2;
        if n > 2 {
            let out = calipers(&hull);
            cx = out[0][0] + (out[1][0] + out[2][0]) * 0.5;
            cy = out[0][1] + (out[1][1] + out[2][1]) * 0.5;
            let side = |v: [f32; 2]| {
                let (x, y) = (f64::from(v[0]), f64::from(v[1]));
                (x * x + y * y).sqrt() as f32
            };
            w = side(out[2]);
            h = side(out[1]);
            if out[1][0] == 0.0 && out[1][1] > 0.0 {
                std::mem::swap(&mut w, &mut h);
            } else {
                angle = -f64::from(out[1][0]).atan2(f64::from(out[1][1]));
            }
        } else if n == 2 {
            cx = (hull[0][0] + hull[1][0]) * 0.5;
            cy = (hull[0][1] + hull[1][1]) * 0.5;
            let (dx, dy) = (f64::from(hull[0][0] - hull[1][0]), f64::from(hull[0][1] - hull[1][1]));
            h = (dx * dx + dy * dy).sqrt() as f32;
            if dx == 0.0 {
                std::mem::swap(&mut w, &mut h);
            } else if dy < 0.0 {
                angle = dy.atan2(dx);
                std::mem::swap(&mut w, &mut h);
            } else if dy > 0.0 {
                angle = -dx.atan2(dy);
            }
        } else if n == 1 {
            (cx, cy) = (hull[0][0], hull[0][1]);
        }
        let deg = (angle * 180.0 / std::f64::consts::PI) as f32;
        let rad = f64::from(deg) * std::f64::consts::PI / 180.0;
        let b = rad.cos() as f32 * 0.5;
        let a = rad.sin() as f32 * 0.5;
        let (ah, aw, bh, bw) = (a * h, a * w, b * h, b * w);
        let quad = [
            [cx - ah - bw, cy + bh - aw],
            [cx + ah - bw, cy - bh - aw],
            [cx + ah + bw, cy - bh + aw],
            [cx - ah + bw, cy + bh + aw],
        ];
        (quad, w, h)
    }

    /// `cv2.fillPoly(mask, [pts], 1)` on an empty mask of `w`×`h`, with its outline (OpenCV 5's).
    pub fn fill_poly(w: usize, h: usize, pts: &[[i64; 2]]) -> Vec<u8> {
        const SHIFT: i64 = 16;
        const DELTA: i64 = (1 << SHIFT) - 1;
        #[derive(Clone, Copy)]
        struct Edge {
            y0: i64,
            y1: i64,
            x: i64,
            dx: i64,
        }
        let (width, height) = (w as i64, h as i64);
        let mut mask = vec![0u8; w * h];
        let inside = |p: [i64; 2]| p[0] >= 0 && p[1] >= 0 && p[0] < width && p[1] < height;
        let mut edges = Vec::new();
        let mut prev = pts[pts.len() - 1];
        for pt in pts {
            let (mut t0, mut t1) = (prev, *pt);
            let (mut y0c, mut y1c) = (prev[1], pt[1]);
            line(prev, *pt, width, height, &mut mask);
            if !inside(t0) || !inside(t1) {
                clip_line(width, height, &mut t0, &mut t1);
                if t0[1] != t1[1] {
                    y0c = t0[1];
                    y1c = t1[1];
                }
            }
            let (x0c, x1c) = (t0[0] << SHIFT, t1[0] << SHIFT);
            if prev[1] != pt[1] {
                let dx = (x1c - x0c) / (y1c - y0c);
                let (y0, y1, x) = if prev[1] < pt[1] {
                    (prev[1], pt[1], x0c + (prev[1] - y0c) * dx)
                } else {
                    (pt[1], prev[1], x1c + (pt[1] - y1c) * dx)
                };
                edges.push(Edge { y0, y1, x, dx });
            }
            prev = *pt;
        }
        if edges.len() < 2 {
            return mask;
        }
        let y_top = edges.iter().map(|e| e.y1).max().unwrap_or(0);
        let y_low = edges.iter().map(|e| e.y0).min().unwrap_or(0);
        let lo = edges.iter().flat_map(|e| [e.x, e.x + (e.y1 - e.y0) * e.dx]).min().unwrap_or(0);
        let hi = edges.iter().flat_map(|e| [e.x, e.x + (e.y1 - e.y0) * e.dx]).max().unwrap_or(0);
        if y_top < 0 || y_low >= height || hi < 0 || lo >= (width << SHIFT) {
            return mask;
        }
        edges.sort_by(|a, b| a.y0.cmp(&b.y0).then(a.x.cmp(&b.x)).then(a.dx.cmp(&b.dx)));
        let y_max = y_top.min(height);
        let mut active: Vec<Edge> = Vec::new();
        let mut next = 0;
        let mut y = edges[0].y0;
        while y < y_max {
            active.retain(|e| e.y1 != y);
            let mut from = 0;
            while next < edges.len() && edges[next].y0 == y {
                let e = edges[next];
                let at = (from..active.len()).find(|i| active[*i].x >= e.x).unwrap_or(active.len());
                active.insert(at, e);
                from = at + 1;
                next += 1;
            }
            for pair in active.as_chunks_mut::<2>().0 {
                if y >= 0 {
                    let (lo, hi) = (pair[0].x.min(pair[1].x), pair[0].x.max(pair[1].x));
                    let (x1, x2) = ((lo + DELTA) >> SHIFT, hi >> SHIFT);
                    if x1 < width && x2 >= 0 && x1.max(0) <= x2.min(width - 1) {
                        let row = y as usize * w;
                        mask[row + x1.max(0) as usize..=row + x2.min(width - 1) as usize].fill(1);
                    }
                }
                pair[0].x += pair[0].dx;
                pair[1].x += pair[1].dx;
            }
            active.sort_by_key(|e| e.x);
            y += 1;
        }
        mask
    }

    /// OpenCV's clipLine. True when something of the line is inside.
    fn clip_line(width: i64, height: i64, p1: &mut [i64; 2], p2: &mut [i64; 2]) -> bool {
        let (right, bottom) = (width - 1, height - 1);
        if width <= 0 || height <= 0 {
            return false;
        }
        let code = |p: [i64; 2]| {
            i64::from(p[0] < 0) + i64::from(p[0] > right) * 2 + i64::from(p[1] < 0) * 4 + i64::from(p[1] > bottom) * 8
        };
        let side = |x: i64| i64::from(x < 0) + i64::from(x > right) * 2;
        let (mut c1, mut c2) = (code(*p1), code(*p2));
        if (c1 & c2) == 0 && (c1 | c2) != 0 {
            if c1 & 12 != 0 {
                let a = if c1 < 8 { 0 } else { bottom };
                p1[0] += ((a - p1[1]) as f64 * (p2[0] - p1[0]) as f64 / (p2[1] - p1[1]) as f64) as i64;
                p1[1] = a;
                c1 = side(p1[0]);
            }
            if c2 & 12 != 0 {
                let a = if c2 < 8 { 0 } else { bottom };
                p2[0] += ((a - p2[1]) as f64 * (p2[0] - p1[0]) as f64 / (p2[1] - p1[1]) as f64) as i64;
                p2[1] = a;
                c2 = side(p2[0]);
            }
            if (c1 & c2) == 0 && (c1 | c2) != 0 {
                if c1 != 0 {
                    let a = if c1 == 1 { 0 } else { right };
                    p1[1] += ((a - p1[0]) as f64 * (p2[1] - p1[1]) as f64 / (p2[0] - p1[0]) as f64) as i64;
                    p1[0] = a;
                    c1 = 0;
                }
                if c2 != 0 {
                    let a = if c2 == 1 { 0 } else { right };
                    p2[1] += ((a - p2[0]) as f64 * (p2[1] - p1[1]) as f64 / (p2[0] - p1[0]) as f64) as i64;
                    p2[0] = a;
                    c2 = 0;
                }
            }
        }
        (c1 | c2) == 0
    }

    /// OpenCV's 8-connected line, clipped to the mask and always drawn from left to right.
    fn line(a: [i64; 2], b: [i64; 2], width: i64, height: i64, mask: &mut [u8]) {
        let (mut a, mut b) = (a, b);
        let inside = |p: [i64; 2]| p[0] >= 0 && p[1] >= 0 && p[0] < width && p[1] < height;
        if (!inside(a) || !inside(b)) && !clip_line(width, height, &mut a, &mut b) {
            return;
        }
        let (mut p, q) = if b[0] < a[0] { (b, a) } else { (a, b) };
        let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
        let ystep = if dy < 0 { -1 } else { 1 };
        let dy = dy.abs();
        // main = the step along the longer side, side = the extra step across
        let (long, short, main, side): (i64, i64, [i64; 2], [i64; 2]) =
            if dy > dx { (dy, dx, [0, ystep], [1, 0]) } else { (dx, dy, [1, 0], [0, ystep]) };
        let mut err = long - (short + short);
        let (plus, minus) = (long + long, -(short + short));
        for _ in 0..=long {
            mask[(p[1] * width + p[0]) as usize] = 1;
            if err < 0 {
                p = [p[0] + main[0] + side[0], p[1] + main[1] + side[1]];
                err += minus + plus;
            } else {
                p = [p[0] + main[0], p[1] + main[1]];
                err += minus;
            }
        }
    }

    fn round_cint(v: f64) -> i64 {
        if v < 0.0 { (v - 0.5) as i64 } else { (v + 0.5) as i64 }
    }

    /// RapidOCR's unclip: Clipper grows the box with round corners by `area * ratio / length` (Shapely's numbers). The
    /// result is only used through its convex hull, which Clipper's clean-up of the outline leaves as it is.
    pub fn unclip(q: &Quad, ratio: f64) -> Vec<[i32; 2]> {
        let d = q.map(|p| [f64::from(p[0]), f64::from(p[1])]);
        let mut sum = 0.0;
        let x0 = d[0][0];
        for i in 1..=4 {
            let x = d[i % 4][0] - x0;
            sum += x * (d[(i + 3) % 4][1] - d[(i + 1) % 4][1]);
        }
        let area = (sum / 2.0).abs();
        let length: f64 = (0..4)
            .map(|i| {
                let (a, b) = (d[i], d[(i + 1) % 4]);
                ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
            })
            .sum();
        if length == 0.0 {
            return Vec::new();
        }
        let delta = area * ratio / length;
        // AddPath: Clipper takes whole numbers; repeated points go
        let raw: Vec<[i64; 2]> = q.iter().map(|p| [p[0] as i64, p[1] as i64]).collect();
        let mut path = vec![raw[0]];
        let high = (1..4).rev().find(|i| raw[*i] != raw[0]).unwrap_or(0);
        for pt in &raw[1..=high] {
            if path[path.len() - 1] != *pt {
                path.push(*pt);
            }
        }
        if path.len() < 3 {
            return Vec::new();
        }
        // FixOrientations
        let n = path.len();
        let doubled: f64 = (0..n)
            .map(|i| {
                let (a, b) = (path[i], path[(i + 1) % n]);
                (a[0] as f64 + b[0] as f64) * (b[1] as f64 - a[1] as f64)
            })
            .sum();
        if doubled < 0.0 {
            path.reverse();
        }
        const ARC_TOLERANCE: f64 = 0.25;
        let y = if ARC_TOLERANCE > delta.abs() * 0.25 { delta.abs() * 0.25 } else { ARC_TOLERANCE };
        let mut steps = std::f64::consts::PI / (1.0 - y / delta.abs()).acos();
        if steps > delta.abs() * std::f64::consts::PI {
            steps = delta.abs() * std::f64::consts::PI;
        }
        let turn = std::f64::consts::TAU / steps;
        let (sin, cos) = (turn.sin(), turn.cos());
        let per_rad = steps / std::f64::consts::TAU;
        let normal = |a: [i64; 2], b: [i64; 2]| -> [f64; 2] {
            if a == b {
                return [0.0, 0.0];
            }
            let (dx, dy) = ((b[0] - a[0]) as f64, (b[1] - a[1]) as f64);
            let f = 1.0 / (dx * dx + dy * dy).sqrt();
            [dy * f, -(dx * f)]
        };
        let normals: Vec<[f64; 2]> = (0..n).map(|j| normal(path[j], path[(j + 1) % n])).collect();
        let mut out: Vec<[i32; 2]> = Vec::new();
        let mut k = n - 1;
        for j in 0..n {
            let src = [path[j][0] as f64, path[j][1] as f64];
            let at = |v: [f64; 2]| [round_cint(src[0] + v[0] * delta) as i32, round_cint(src[1] + v[1] * delta) as i32];
            let (nk, nj) = (normals[k], normals[j]);
            let mut sin_a = nk[0] * nj[1] - nj[0] * nk[1];
            let dot = nk[0] * nj[0] + nj[1] * nk[1];
            if (sin_a * delta).abs() < 1.0 {
                if dot > 0.0 {
                    out.push(at(nk));
                    // k stays: Clipper returns here without moving on
                    continue;
                }
            } else {
                sin_a = sin_a.clamp(-1.0, 1.0);
            }
            if sin_a * delta < 0.0 {
                out.push(at(nk));
                out.push([path[j][0] as i32, path[j][1] as i32]);
                out.push(at(nj));
            } else {
                let a = sin_a.atan2(nk[0] * nj[0] + nk[1] * nj[1]);
                let count = (round_cint(per_rad * a.abs()) as i32).max(1);
                let (mut x, mut y) = (nk[0], nk[1]);
                for _ in 0..count {
                    out.push(at([x, y]));
                    let x2 = x;
                    x = x * cos - sin * y;
                    y = x2 * sin + y * cos;
                }
                out.push(at(nj));
            }
            k = j;
        }
        out
    }
}
