//! An edited palette picture back to at most 256 colours (images.to_mode, Pillow's `quantize`): median cut for opaque
//! pictures, the "fast octree" (QuantOctree.c) when some pixels are see-through. A picture with few colours keeps them
//! exactly. These aren't Pillow's exact pixels: its result depends on how the system's C library orders colours of equal
//! count, so it differs between systems itself. The method and the look are the same.
use crate::pictures::picture::{Image, Mode, convert};
use std::collections::HashMap;

/// images.to_mode(im, "P")
pub fn to_palette(im: &Image) -> Image {
    let rgba = convert(im, Mode::Rgba);
    let mut out = if rgba.data.as_chunks::<4>().0.iter().all(|p| p[3] == 255) {
        median_cut(&convert(&rgba, Mode::Rgb), 256)
    } else {
        octree(&rgba, 256)
    };
    out.icc.clone_from(&im.icc);
    out.palette = true;
    out
}

struct Cut {
    /// indexes into the picture's colours
    colors: Vec<usize>,
    pixels: u64,
}

fn range_of(cut: &Cut, all: &[([u8; 3], u64)]) -> [i32; 3] {
    let mut low = [255i32; 3];
    let mut high = [0i32; 3];
    for i in &cut.colors {
        for c in 0..3 {
            low[c] = low[c].min(all[*i].0[c] as i32);
            high[c] = high[c].max(all[*i].0[c] as i32);
        }
    }
    [high[0] - low[0] + 1, high[1] - low[1] + 1, high[2] - low[2] + 1]
}

/// Split the box that spans the most colour space at its widest side, half of the pixels on each part, until there are
/// `want` boxes; each becomes the average of its pixels.
fn median_cut(rgb: &Image, want: usize) -> Image {
    let mut counts: HashMap<[u8; 3], u64> = HashMap::new();
    for p in rgb.data.as_chunks::<3>().0 {
        *counts.entry(*p).or_insert(0) += 1;
    }
    let mut all: Vec<([u8; 3], u64)> = counts.into_iter().collect();
    all.sort_unstable();
    let total = all.iter().map(|c| c.1).sum();
    let mut cuts = vec![Cut { colors: (0..all.len()).collect(), pixels: total }];
    while cuts.len() < want {
        let volume = |c: &Cut| -> i64 { range_of(c, &all).iter().map(|v| *v as i64).product() };
        let Some(pick) =
            (0..cuts.len()).filter(|i| cuts[*i].colors.len() > 1).max_by_key(|i| (volume(&cuts[*i]), usize::MAX - i))
        else {
            break; // every colour has its own box
        };
        let side = range_of(&cuts[pick], &all);
        let axis = (0..3).max_by_key(|c| (side[*c], 3 - *c)).unwrap_or(0);
        let mut colors = std::mem::take(&mut cuts[pick].colors);
        colors.sort_by_key(|i| (all[*i].0[axis], all[*i].0));
        let half = cuts[pick].pixels / 2;
        let (mut passed, mut at) = (0, 0);
        while at + 1 < colors.len() && (at == 0 || passed + all[colors[at]].1 <= half) {
            passed += all[colors[at]].1;
            at += 1;
        }
        let rest = colors.split_off(at);
        let left: u64 = colors.iter().map(|i| all[*i].1).sum();
        let right = cuts[pick].pixels - left;
        cuts[pick] = Cut { colors, pixels: left };
        cuts.push(Cut { colors: rest, pixels: right });
    }
    let mut shown: HashMap<[u8; 3], [u8; 3]> = HashMap::with_capacity(all.len());
    for cut in &cuts {
        let mut sum = [0u64; 3];
        for i in &cut.colors {
            for (total, value) in sum.iter_mut().zip(all[*i].0) {
                *total += value as u64 * all[*i].1;
            }
        }
        let n = cut.pixels.max(1);
        let average = [((sum[0] + n / 2) / n) as u8, ((sum[1] + n / 2) / n) as u8, ((sum[2] + n / 2) / n) as u8];
        for i in &cut.colors {
            shown.insert(all[*i].0, average);
        }
    }
    let mut data = Vec::with_capacity(rgb.data.len());
    for p in rgb.data.as_chunks::<3>().0 {
        data.extend_from_slice(&shown[p]);
    }
    Image { w: rgb.w, h: rgb.h, mode: Mode::Rgb, data, icc: None, palette: true, key: None }
}

#[derive(Clone, Copy, Default)]
struct Bucket {
    count: u64,
    sum: [u64; 4],
}

impl Bucket {
    /// avg_color_from_color_bucket
    fn average(&self) -> [u8; 4] {
        if self.count == 0 {
            return [0; 4];
        }
        let n = self.count as f32;
        let part = |v: u64| ((v as f32 / n) as i32).clamp(0, 255) as u8;
        [part(self.sum[0]), part(self.sum[1]), part(self.sum[2]), part(self.sum[3])]
    }
}

/// r, g, b and alpha bits of the fine and of the coarse cube (CUBE_LEVELS_ALPHA)
const FINE: [u32; 4] = [3, 4, 3, 3];
const COARSE: [u32; 4] = [2, 2, 2, 2];

fn slot(p: &[u8; 4], bits: [u32; 4]) -> usize {
    let mut at = 0usize;
    for (value, b) in p.iter().zip(bits) {
        at = (at << b) | (*value as usize >> (8 - b));
    }
    at
}

fn used(cube: &[Bucket]) -> usize {
    cube.iter().filter(|b| b.count > 0).count()
}

fn take_out(coarse: &mut [Bucket], fine: &[Bucket]) {
    for b in fine.iter().filter(|b| b.count != 0) {
        let k = &mut coarse[slot(&b.average(), COARSE)];
        k.count = k.count.wrapping_sub(b.count);
        for c in 0..4 {
            k.sum[c] = k.sum[c].wrapping_sub(b.sum[c]);
        }
    }
}

/// quantize_octree: a coarse cube covers the whole colour range; the fine buckets with the most pixels take the rest of
/// the palette. All see-through pixels count as the first one's colour.
fn octree(rgba: &Image, want: usize) -> Image {
    let mut pixels: Vec<[u8; 4]> = rgba.data.as_chunks::<4>().0.to_vec();
    let clear = pixels.iter().find(|p| p[3] == 0).copied();
    if let Some(first) = clear {
        for p in pixels.iter_mut().filter(|p| p[3] == 0) {
            *p = first;
        }
    }
    let size = |bits: [u32; 4]| 1usize << bits.iter().sum::<u32>();
    let mut fine = vec![Bucket::default(); size(FINE)];
    for p in &pixels {
        let b = &mut fine[slot(p, FINE)];
        b.count += 1;
        for (total, value) in b.sum.iter_mut().zip(p) {
            *total += *value as u64;
        }
    }
    let mut coarse = vec![Bucket::default(); size(COARSE)];
    let reduce: Vec<u32> = (0..4).map(|c| FINE[c] - COARSE[c]).collect();
    let coarse_of = |fine_at: usize| -> usize {
        // the bits of each band, high to low, each cut down to the coarse width
        let mut rest = fine_at;
        let mut bands = [0usize; 4];
        for c in (0..4).rev() {
            bands[c] = rest & ((1 << FINE[c]) - 1);
            rest >>= FINE[c];
        }
        let mut at = 0;
        for c in 0..4 {
            at = (at << COARSE[c]) | (bands[c] >> reduce[c]);
        }
        at
    };
    for (i, b) in fine.iter().enumerate() {
        let k = &mut coarse[coarse_of(i)];
        k.count += b.count;
        for c in 0..4 {
            k.sum[c] += b.sum[c];
        }
    }
    let mut n_coarse = used(&coarse).min(want);
    let mut n_fine = want - n_coarse;
    let mut sorted_fine = fine.clone();
    sorted_fine.sort_by_key(|b| std::cmp::Reverse(b.count));
    take_out(&mut coarse, &sorted_fine[..n_fine]);
    while n_coarse > used(&coarse) {
        let done = n_fine;
        n_coarse = used(&coarse);
        n_fine = want - n_coarse;
        take_out(&mut coarse, &sorted_fine[done..n_fine]);
    }
    let mut sorted_coarse = coarse.clone();
    sorted_coarse.sort_by_key(|b| std::cmp::Reverse(b.count));
    let mut palette: Vec<Bucket> = sorted_coarse[..n_coarse].to_vec();
    palette.extend_from_slice(&sorted_fine[..n_fine]);
    // lookup: coarse colours first, spread over their fine buckets, then the fine colours over them (the earlier wins)
    let mut coarse_lookup = vec![0usize; size(COARSE)];
    for i in (0..n_coarse).rev() {
        coarse_lookup[slot(&palette[i].average(), COARSE)] = i;
    }
    let mut lookup: Vec<usize> = (0..size(FINE)).map(|i| coarse_lookup[coarse_of(i)]).collect();
    for i in (n_coarse..n_coarse + n_fine).rev() {
        lookup[slot(&palette[i].average(), FINE)] = i;
    }
    let colors: Vec<[u8; 4]> = palette.iter().map(Bucket::average).collect();
    let mut data = Vec::with_capacity(rgba.data.len());
    for p in &pixels {
        data.extend_from_slice(&colors[lookup[slot(p, FINE)]]);
    }
    Image { w: rgba.w, h: rgba.h, mode: Mode::Rgba, data, icc: None, palette: true, key: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(mode: Mode, data: Vec<u8>, w: usize, h: usize) -> Image {
        Image { w, h, mode, data, icc: None, palette: false, key: None }
    }

    #[test]
    fn few_colours_stay_exactly() {
        let data = [[10u8, 20, 30], [200, 100, 0], [10, 20, 30], [1, 2, 3]].concat();
        let out = to_palette(&picture(Mode::Rgb, data.clone(), 2, 2));
        assert!(out.palette);
        assert_eq!(out.data, data);
    }

    #[test]
    fn many_colours_become_256_at_most() {
        let mut data = Vec::new();
        for i in 0..4096u32 {
            data.extend_from_slice(&[(i % 256) as u8, (i / 16) as u8, (i * 7 % 256) as u8]);
        }
        let out = to_palette(&picture(Mode::Rgb, data, 64, 64));
        let kinds: std::collections::HashSet<&[u8; 3]> = out.data.as_chunks::<3>().0.iter().collect();
        assert!(kinds.len() <= 256 && kinds.len() > 100);
    }

    #[test]
    fn see_through_pixels_stay_see_through() {
        let mut data = Vec::new();
        for i in 0..400u32 {
            data.extend_from_slice(&[(i % 256) as u8, 40, 200, if i < 200 { 0 } else { 255 }]);
        }
        let out = to_palette(&picture(Mode::Rgba, data, 20, 20));
        let px = out.data.as_chunks::<4>().0;
        assert!(px[..200].iter().all(|p| p[3] == 0) && px[200..].iter().all(|p| p[3] == 255));
    }
}
