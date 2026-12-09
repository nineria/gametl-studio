//! A box holding the same word several times in equal slices, as a sprite sheet has a selected and a normal row, split
//! into one box per copy (gametl/imagecopy.py expand_repeats and what it reads). Err (CANT_READ) where Python's answer
//! depends on the order of its colour table.
use crate::pictures::picture::{self, Filter, Image, Mode};
use indexmap::IndexMap;

type Result<T> = std::result::Result<T, String>;

/// Pillow's `im.getbbox()` of a single-band picture.
fn bbox_l(data: &[u8], w: usize, h: usize) -> Option<[usize; 4]> {
    let (mut l, mut t, mut r, mut b) = (usize::MAX, usize::MAX, 0, 0);
    for y in 0..h {
        for x in 0..w {
            if data[y * w + x] != 0 {
                l = l.min(x);
                t = t.min(y);
                r = r.max(x + 1);
                b = b.max(y + 1);
            }
        }
    }
    (l != usize::MAX).then_some([l, t, r, b])
}

fn alpha_of(c: &Image) -> Vec<u8> {
    c.data.as_chunks::<4>().0.iter().map(|p| p[3]).collect()
}

/// `crop.resize((w // 4, h // 4), NEAREST)`
fn nearest(im: &Image, w: usize, h: usize) -> Image {
    let map = |input: usize, output: usize| -> Vec<usize> {
        let step = input as f64 / output as f64;
        let mut at = step * 0.5;
        let mut out = Vec::with_capacity(output);
        for _ in 0..output {
            out.push((at as usize).min(input - 1));
            at += step;
        }
        out
    };
    let (xs, ys) = (map(im.w, w), map(im.h, h));
    let mut data = Vec::with_capacity(w * h * 4);
    for y in &ys {
        for x in &xs {
            let at = (y * im.w + x) * 4;
            data.extend_from_slice(&im.data[at..at + 4]);
        }
    }
    Image { w, h, mode: Mode::Rgba, data, icc: None, palette: false, key: None }
}

/// imagecopy._background: the most common colour of the crop, coarsely quantised.
fn background(crop: &Image) -> Result<[u8; 4]> {
    let small;
    let from = if crop.w * crop.h <= 40000 {
        crop
    } else {
        small = nearest(crop, (crop.w / 4).max(1), (crop.h / 4).max(1));
        &small
    };
    let mut counts = std::collections::HashMap::<[u8; 4], usize>::new();
    for p in from.data.as_chunks::<4>().0 {
        let q = p.map(|v| v / 16 * 16);
        *counts.entry(if q[3] < 16 { [0, 0, 0, 0] } else { q }).or_insert(0) += 1;
    }
    let Some(most) = counts.values().copied().max() else { return Ok([0, 0, 0, 0]) };
    // a tie: the darkest of them, so the same picture always gives the same answer
    let top = counts.iter().filter(|(_, n)| **n == most).map(|(c, _)| *c).min();
    Ok(top.unwrap_or([0, 0, 0, 0]))
}

/// imagecopy.ink_mask: 255 where a pixel belongs to the lettering.
fn ink_mask(crop: &Image) -> Result<Vec<u8>> {
    let bg = background(crop)?;
    Ok(crop
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| {
            let on = p[3] > 40;
            if bg[3] == 0 {
                return if on { 255 } else { 0 };
            }
            let far = (0..4).map(|i| p[i].abs_diff(bg[i])).max().unwrap_or(0) > 56;
            if on && far { 255 } else { 0 }
        })
        .collect())
}

/// imagecopy.is_plain: lettering on a transparent layer (no box behind it).
fn is_plain(crop: &Image) -> bool {
    let (w, h) = (crop.w, crop.h);
    if w == 0 || h == 0 {
        return w == 0 && h == 0;
    }
    let a = alpha_of(crop);
    let clear = |x: usize, y: usize| (a[y * w + x] < 16) as usize;
    let mut n = 0;
    for x in 0..w {
        n += clear(x, 0) + clear(x, h - 1);
    }
    for y in 0..h {
        n += clear(0, y) + clear(w - 1, y);
    }
    n as f64 >= 0.8 * (2 * w + 2 * h) as f64
}

/// `m.crop(bbox).resize((64, 20)).filter(MaxFilter(3)).point(v > 64)`
fn normalized(mask: &[u8], w: usize, b: [usize; 4]) -> Vec<bool> {
    const SIZE: (usize, usize) = (64, 20);
    let (cw, ch) = (b[2] - b[0], b[3] - b[1]);
    let mut part = Vec::with_capacity(cw * ch);
    for y in b[1]..b[3] {
        part.extend_from_slice(&mask[y * w + b[0]..y * w + b[2]]);
    }
    let im = Image { w: cw, h: ch, mode: Mode::L, data: part, icc: None, palette: false, key: None };
    let small = picture::resize(&im, SIZE.0, SIZE.1, Filter::Bicubic, None);
    let mut out = Vec::with_capacity(SIZE.0 * SIZE.1);
    for y in 0..SIZE.1 as i64 {
        for x in 0..SIZE.0 as i64 {
            let mut top = 0;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let (xx, yy) = ((x + dx).clamp(0, SIZE.0 as i64 - 1), (y + dy).clamp(0, SIZE.1 as i64 - 1));
                    top = top.max(small.data[yy as usize * SIZE.0 + xx as usize]);
                }
            }
            out.push(top > 64);
        }
    }
    out
}

/// imagecopy.same_word: do two crops show the same lettering (any colours, with or without a box behind it)?
fn same_word(a: &Image, b: &Image) -> Result<bool> {
    let (ma, mb) = (ink_mask(a)?, ink_mask(b)?);
    let (Some(ba), Some(bb)) = (bbox_l(&ma, a.w, a.h), bbox_l(&mb, b.w, b.h)) else { return Ok(false) };
    let (wa, ha, wb, hb) = (ba[2] - ba[0], ba[3] - ba[1], bb[2] - bb[0], bb[3] - bb[1]);
    if wa.min(wb) < 8 || ha.min(hb) < 4 {
        return Ok(false);
    }
    let close = |x: usize, y: usize| (0.75..=1.33).contains(&(x as f64 / y as f64));
    if !(close(wa, wb) && close(ha, hb)) {
        return Ok(false);
    }
    let (na, nb) = (normalized(&ma, a.w, ba), normalized(&mb, b.w, bb));
    let (mut inter, mut union) = (0, 0);
    for (i, j) in na.iter().zip(&nb) {
        inter += (*i && *j) as usize;
        union += (*i || *j) as usize;
    }
    Ok(union > 0 && inter as f64 / union as f64 >= 0.55)
}

/// imagecopy._cut_through_letters: does slice `i` of `k` have letters touching the edge where it was cut?
fn cut_through_letters(crop: &Image, i: usize, k: usize, vertical: bool) -> Result<bool> {
    let m = ink_mask(crop)?;
    let (w, h) = (crop.w, crop.h);
    let ink = |x: usize, y: usize| m[y * w + x] != 0;
    let edge = |line: usize| -> bool {
        let (len, hits) = if vertical {
            (w, (0..w).filter(|x| ink(*x, line)).count())
        } else {
            (h, (0..h).filter(|y| ink(line, *y)).count())
        };
        hits as f64 > 0.03 * len as f64
    };
    Ok((i > 0 && edge(0)) || (i < k - 1 && edge(if vertical { h - 1 } else { w - 1 })))
}

/// imagecopy.split_repeats: one box per copy, each trimmed to its own content; None when the box is a single word.
fn split_repeats(im: &Image, b: [i64; 4]) -> Result<Option<Vec<[i64; 4]>>> {
    let [x0, y0, x1, y1] = b;
    for k in [2i64, 3, 4] {
        for vertical in [true, false] {
            let size = if vertical { y1 - y0 } else { x1 - x0 };
            if size < 16 * k {
                continue;
            }
            let cut = |i: i64| ((i * size) as f64 / k as f64).round_ties_even() as i64;
            let parts: Vec<[i64; 4]> = (0..k)
                .map(|i| {
                    if vertical {
                        [x0, y0 + cut(i), x1, y0 + cut(i + 1)]
                    } else {
                        [x0 + cut(i), y0, x0 + cut(i + 1), y1]
                    }
                })
                .collect();
            let crops: Vec<Image> = parts.iter().map(|p| picture::crop(im, *p)).collect();
            if !crops.iter().any(is_plain) {
                continue;
            }
            let mut all_same = true;
            for c in &crops[1..] {
                if !same_word(&crops[0], c)? {
                    all_same = false;
                    break;
                }
            }
            if !all_same {
                continue;
            }
            let mut through = false;
            for (i, c) in crops.iter().enumerate() {
                if cut_through_letters(c, i, k as usize, vertical)? {
                    through = true; // thin strips of one word look alike too: a real cut runs between copies
                    break;
                }
            }
            if through {
                continue;
            }
            let mut out = Vec::with_capacity(parts.len());
            for (p, c) in parts.iter().zip(&crops) {
                let bb = bbox_l(&alpha_of(c), c.w, c.h).unwrap_or([0, 0, c.w, c.h]);
                let mut q = [
                    p[0] + (bb[0] as i64 - 2).max(0),
                    p[1] + (bb[1] as i64 - 2).max(0),
                    p[0] + (c.w as i64).min(bb[2] as i64 + 2),
                    p[1] + (c.h as i64).min(bb[3] as i64 + 2),
                ];
                if is_plain(c) && vertical {
                    // English is usually longer: room to the right on the empty layer
                    let right = picture::crop(im, [p[2], q[1], im.w as i64, q[3]]);
                    if alpha_of(&right).iter().all(|a| *a == 0) {
                        q[2] = im.w as i64;
                    }
                }
                out.push(q);
            }
            return Ok(Some(out));
        }
    }
    Ok(None)
}

/// imagecopy.expand_repeats: every box that holds a repeated word replaced by one box per copy.
pub fn expand_repeats(image: &Image, boxes: &[[i64; 4]]) -> Result<Vec<[i64; 4]>> {
    let im = picture::convert(image, Mode::Rgba);
    let mut out = Vec::new();
    for b in boxes {
        match split_repeats(&im, *b)? {
            Some(parts) => out.extend(parts),
            None => out.push(*b),
        }
    }
    Ok(out)
}

/// imagecopy.group_same_word: box indices that show the same word. The first index of a group is the plain copy to
/// redraw; a group without a plain copy is split up again (each box is then redrawn on its own).
pub fn group_same_word(image: &Image, boxes: &[[i64; 4]]) -> Result<Vec<Vec<usize>>> {
    let im = picture::convert(image, Mode::Rgba);
    let crops: Vec<Image> = boxes.iter().map(|b| picture::crop(&im, *b)).collect();
    let mut parent: Vec<usize> = (0..boxes.len()).collect();
    fn find(parent: &[usize], mut i: usize) -> usize {
        while parent[i] != i {
            i = parent[i];
        }
        i
    }
    for i in 0..boxes.len() {
        for j in i + 1..boxes.len() {
            if find(&parent, i) != find(&parent, j) && same_word(&crops[i], &crops[j])? {
                let (root_j, root_i) = (find(&parent, j), find(&parent, i));
                parent[root_j] = root_i;
            }
        }
    }
    let mut groups: IndexMap<usize, Vec<usize>> = IndexMap::new();
    for i in 0..boxes.len() {
        groups.entry(find(&parent, i)).or_default().push(i);
    }
    let mut out = Vec::new();
    for members in groups.values() {
        match members.iter().rfind(|i| is_plain(&crops[**i])) {
            Some(master) if members.len() > 1 => {
                let mut group = vec![*master];
                group.extend(members.iter().filter(|i| *i != master));
                out.push(group);
            }
            _ => out.extend(members.iter().map(|i| vec![*i])),
        }
    }
    out.sort_by_key(|g| g.iter().copied().min());
    Ok(out)
}

fn lum(c: &[u8]) -> f64 {
    0.299 * f64::from(c[0]) + 0.587 * f64::from(c[1]) + 0.114 * f64::from(c[2])
}

/// imagecopy.derive_copy: the English for `copy_box` made from the redrawn `master_box`, in the copy's own style.
/// `original` / `edited` are the whole picture before / after the master was redrawn: the rectangle to replace and its
/// new pixels, or None when it can't be matched.
pub fn derive_copy(
    original: &Image,
    edited: &Image,
    master_box: [i64; 4],
    copy_box: [i64; 4],
) -> Result<Option<([i64; 4], Image)>> {
    let (orig, ed) = (picture::convert(original, Mode::Rgba), picture::convert(edited, Mode::Rgba));
    let (big_w, big_h) = (orig.w as i64, orig.h as i64);
    let (m, c) = (master_box, copy_box);
    let (src_o, dst_o) = (picture::crop(&orig, m), picture::crop(&orig, c));
    if !is_plain(&src_o) {
        return Ok(None);
    }
    let (Some(gs), Some(gd)) =
        (bbox_l(&ink_mask(&src_o)?, src_o.w, src_o.h), bbox_l(&ink_mask(&dst_o)?, dst_o.w, dst_o.h))
    else {
        return Ok(None);
    };
    // master → copy offset, aligning the two Japanese words
    let dx = (c[0] + gd[0] as i64) - (m[0] + gs[0] as i64);
    let dy = (c[1] + gd[1] as i64) - (m[1] + gs[1] as i64);
    let at = |im: &Image, x: i64, y: i64| -> [u8; 4] {
        let i = (y as usize * im.w + x as usize) * 4;
        [im.data[i], im.data[i + 1], im.data[i + 2], im.data[i + 3]]
    };
    let mut bins: IndexMap<i64, [i64; 5]> = IndexMap::new(); // master letter brightness → copy colour
    let mut behind: IndexMap<[u8; 4], i64> = IndexMap::new(); // copy colours where the master is empty
    let mut empty = 0i64;
    for y in 0..src_o.h as i64 {
        for x in 0..src_o.w as i64 {
            let (tx, ty) = (m[0] + x + dx, m[1] + y + dy);
            if !(c[0] <= tx && tx < c[2] && c[1] <= ty && ty < c[3]) {
                continue;
            }
            let (s, t) = (at(&src_o, x, y), at(&orig, tx, ty));
            if s[3] >= 200 {
                let acc = bins.entry(lum(&s) as i64 / 16).or_insert([0; 5]);
                for i in 0..4 {
                    acc[i] += i64::from(t[i]);
                }
                acc[4] += 1;
            } else if s[3] == 0 {
                empty += 1;
                if t[3] > 0 {
                    *behind.entry(t.map(|v| v / 8 * 8)).or_insert(0) += 1;
                }
            }
        }
    }
    if bins.is_empty() {
        return Ok(None);
    }
    let mut lut = [[0i64; 4]; 16];
    for (k, entry) in lut.iter_mut().enumerate() {
        let mut best: Option<(i64, &[i64; 5])> = None;
        for (b, acc) in &bins {
            let d = (b - k as i64).abs();
            if best.is_none_or(|x| d < x.0) {
                best = Some((d, acc));
            }
        }
        if let Some((_, acc)) = best {
            for i in 0..4 {
                entry[i] = (acc[i] as f64 / acc[4] as f64) as i64;
            }
        }
    }
    let (mut box_bg, mut pad) = (None, None);
    let total: i64 = behind.values().sum();
    if !behind.is_empty() && total as f64 >= 0.25 * empty as f64 {
        let mut mode = None;
        for (colour, n) in &behind {
            if mode.is_none_or(|x: (&[u8; 4], i64)| *n > x.1) {
                mode = Some((colour, *n));
            }
        }
        let on: Vec<u8> = alpha_of(&dst_o).iter().map(|v| u8::from(*v > 0)).collect();
        if let (Some((colour, n)), Some(rb)) = (mode, bbox_l(&on, dst_o.w, dst_o.h))
            && n as f64 >= 0.3 * total as f64
        {
            box_bg = Some(*colour);
            let gap = |a: usize, b: usize| (a as i64 - b as i64).max(0);
            pad = Some([gap(gd[0], rb[0]), gap(gd[1], rb[1]), gap(rb[2], gd[2]), gap(rb[3], gd[3])]);
        }
    }
    let new_ed = picture::crop(&ed, m);
    let strong: Vec<u8> = alpha_of(&new_ed).iter().map(|v| u8::from(*v > 32)).collect();
    let Some(gn) = bbox_l(&strong, new_ed.w, new_ed.h) else { return Ok(None) };
    let g = [gn[0] as i64 + m[0] + dx, gn[1] as i64 + m[1] + dy, gn[2] as i64 + m[0] + dx, gn[3] as i64 + m[1] + dy];
    let rect = pad.filter(|_| box_bg.is_some()).map(|p: [i64; 4]| [g[0] - p[0], g[1] - p[1], g[2] + p[2], g[3] + p[3]]);
    // the area to replace: the copy's box, grown to fit the new word and its highlight, never over the master
    let grow = rect.unwrap_or(g);
    let mut d = [
        c[0].min(grow[0]).max(0),
        c[1].min(grow[1]).max(0),
        c[2].max(grow[2]).min(big_w),
        c[3].max(grow[3]).min(big_h),
    ];
    if d[0] < m[2] && m[0] < d[2] && d[1] < m[3] && m[1] < d[3] {
        if c[3] <= m[1] {
            d[3] = m[1]; // copy above the master
        } else if c[1] >= m[3] {
            d[1] = m[3]; // below
        } else if c[2] <= m[0] {
            d[2] = m[0]; // left
        } else {
            d[0] = m[2]; // right
        }
    }
    if d[0] >= d[2] || d[1] >= d[3] {
        return Ok(None);
    }
    let (ow, oh) = ((d[2] - d[0]) as usize, (d[3] - d[1]) as usize);
    let mut data = vec![0u8; ow * oh * 4];
    for y in 0..oh as i64 {
        for x in 0..ow as i64 {
            let (tx, ty) = (d[0] + x, d[1] + y);
            let in_rect = rect.is_some_and(|r| r[0] <= tx && tx < r[2] && r[1] <= ty && ty < r[3]);
            let base = if in_rect { box_bg.unwrap_or([0; 4]) } else { [0; 4] };
            let (sx, sy) = (tx - dx, ty - dy);
            let s = if m[0] <= sx && sx < m[2] && m[1] <= sy && sy < m[3] { at(&ed, sx, sy) } else { [0; 4] };
            let out = &mut data[(y as usize * ow + x as usize) * 4..(y as usize * ow + x as usize + 1) * 4];
            if s[3] == 0 {
                out.copy_from_slice(&base);
                continue;
            }
            let l = lut[(lum(&s) as i64 / 16).min(15) as usize];
            // letter colour "over" the base
            let ca = l[3] as f64 / 255.0 * f64::from(s[3]) / 255.0;
            let ba = f64::from(base[3]) / 255.0;
            let oa = ca + ba * (1.0 - ca);
            if oa <= 0.0 {
                continue;
            }
            for i in 0..3 {
                out[i] = ((l[i] as f64 * ca + f64::from(base[i]) * ba * (1.0 - ca)) / oa) as u8;
            }
            out[3] = (oa * 255.0) as u8;
        }
    }
    Ok(Some((d, Image { w: ow, h: oh, mode: Mode::Rgba, data, icc: None, palette: false, key: None })))
}
