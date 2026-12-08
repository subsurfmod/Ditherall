// SPDX-License-Identifier: GPL-3.0-or-later
//
// Nearest-two ordered-dither palette search (`nearest_two_krita`) derived from
// Krita's `plugins/filters/palettize/palettize.cpp` (GPL-2.0-or-later):
//   SPDX-FileCopyrightText: 2019 Carl Olsson <carl.olsson@gmail.com>

use crate::color::{distance_sq, oklab_to_srgb, srgb_to_linear, srgb_to_oklab, to_work_space};
use crate::config::{ColorSpace, PaletteSettings, PaletteSource, QuantizeMethod};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const MAX_LUT_CACHE_ENTRIES: usize = 16;

struct CachedLut {
    key: (ColorSpace, Vec<[u8; 3]>),
    lut: Arc<[u8; 32768]>,
}

static PALETTE_LUT_CACHE: OnceLock<Mutex<VecDeque<CachedLut>>> = OnceLock::new();
static PALETTE_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static PALETTE_CACHE_MISSES: AtomicU64 = AtomicU64::new(0);

/// Returns (cache_hits, cache_misses) for multi-palette LRU LUT diagnostics/benchmarks.
pub fn palette_cache_stats() -> (u64, u64) {
    (
        PALETTE_CACHE_HITS.load(Ordering::Relaxed),
        PALETTE_CACHE_MISSES.load(Ordering::Relaxed),
    )
}

fn get_or_build_lut(colors: &[[u8; 3]], work: &[[f32; 3]], space: ColorSpace) -> Option<Arc<[u8; 32768]>> {
    if colors.len() < 2 || colors.len() > 256 {
        return None;
    }
    let cache = PALETTE_LUT_CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(MAX_LUT_CACHE_ENTRIES)));
    if let Ok(mut g) = cache.lock() {
        if let Some(pos) = g.iter().position(|c| c.key.0 == space && c.key.1 == colors) {
            let entry = g.remove(pos).unwrap();
            let lut = entry.lut.clone();
            g.push_front(entry);
            PALETTE_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
            return Some(lut);
        }
    }
    PALETTE_CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
    // 32x32x32 RGB555 LUT: built in <0.2ms via rayon once per palette, O(1) lookup per pixel
    let mut srgb32 = [0.0f32; 32];
    let mut lin32 = [0.0f32; 32];
    for i in 0..32 {
        let s = i as f32 * (1.0 / 31.0);
        srgb32[i] = s;
        lin32[i] = srgb_to_linear(s);
    }
    let mut table = vec![0u8; 32768];
    table.par_chunks_exact_mut(1024).enumerate().for_each(|(r5, slice)| {
        let rf = srgb32[r5];
        let lr = lin32[r5];
        match space {
            ColorSpace::OkLab => {
                let l_r = 0.4122214708 * lr;
                let m_r = 0.2119034982 * lr;
                let s_r = 0.0883024619 * lr;
                for g5 in 0..32usize {
                    let lg = lin32[g5];
                    let l_rg = l_r + 0.5363325363 * lg;
                    let m_rg = m_r + 0.6806995451 * lg;
                    let s_rg = s_r + 0.2817188376 * lg;
                    let row_off = g5 * 32;
                    for b5 in 0..32usize {
                        let lb = lin32[b5];
                        let l_ = (l_rg + 0.0514459929 * lb).max(0.0).cbrt();
                        let m_ = (m_rg + 0.1073969566 * lb).max(0.0).cbrt();
                        let s_ = (s_rg + 0.6299787005 * lb).max(0.0).cbrt();
                        let w0 = 0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_;
                        let w1 = 1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_;
                        let w2 = 0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_;
                        let mut best = 0u8;
                        let mut best_d = f32::MAX;
                        for (i, &pw) in work.iter().enumerate() {
                            let d0 = w0 - pw[0];
                            let d1 = w1 - pw[1];
                            let d2 = w2 - pw[2];
                            let d = d0 * d0 + d1 * d1 + d2 * d2;
                            if d < best_d {
                                best_d = d;
                                best = i as u8;
                            }
                        }
                        slice[row_off + b5] = best;
                    }
                }
            }
            ColorSpace::LinearRgb => {
                for g5 in 0..32usize {
                    let lg = lin32[g5];
                    let row_off = g5 * 32;
                    for b5 in 0..32usize {
                        let lb = lin32[b5];
                        let mut best = 0u8;
                        let mut best_d = f32::MAX;
                        for (i, &pw) in work.iter().enumerate() {
                            let d0 = lr - pw[0];
                            let d1 = lg - pw[1];
                            let d2 = lb - pw[2];
                            let d = d0 * d0 + d1 * d1 + d2 * d2;
                            if d < best_d {
                                best_d = d;
                                best = i as u8;
                            }
                        }
                        slice[row_off + b5] = best;
                    }
                }
            }
            ColorSpace::Srgb => {
                for g5 in 0..32usize {
                    let gf = srgb32[g5];
                    let row_off = g5 * 32;
                    for b5 in 0..32usize {
                        let bf = srgb32[b5];
                        let mut best = 0u8;
                        let mut best_d = f32::MAX;
                        for (i, &pw) in work.iter().enumerate() {
                            let d0 = rf - pw[0];
                            let d1 = gf - pw[1];
                            let d2 = bf - pw[2];
                            let d = d0 * d0 + d1 * d1 + d2 * d2;
                            if d < best_d {
                                best_d = d;
                                best = i as u8;
                            }
                        }
                        slice[row_off + b5] = best;
                    }
                }
            }
            _ => {
                for g5 in 0..32usize {
                    let gf = srgb32[g5];
                    let row_off = g5 * 32;
                    for b5 in 0..32usize {
                        let bf = srgb32[b5];
                        let w = to_work_space([rf, gf, bf], space);
                        let mut best = 0u8;
                        let mut best_d = f32::MAX;
                        for (i, &pw) in work.iter().enumerate() {
                            let d = distance_sq(w, pw, space);
                            if d < best_d {
                                best_d = d;
                                best = i as u8;
                            }
                        }
                        slice[row_off + b5] = best;
                    }
                }
            }
        }
    });
    let boxed: Box<[u8; 32768]> = table.into_boxed_slice().try_into().ok()?;
    let arc: Arc<[u8; 32768]> = Arc::from(boxed);
    if let Ok(mut g) = cache.lock() {
        if let Some(pos) = g.iter().position(|c| c.key.0 == space && c.key.1 == colors) {
            g.remove(pos);
        }
        while g.len() >= MAX_LUT_CACHE_ENTRIES {
            g.pop_back();
        }
        g.push_front(CachedLut {
            key: (space, colors.to_vec()),
            lut: arc.clone(),
        });
    }
    Some(arc)
}

#[derive(Debug, Clone, Serialize)]
pub struct PalettePresetInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub category: &'static str,
    pub colors: Vec<[u8; 3]>,
}

/// Runtime compiled palette with pre-converted working color space coordinates.
#[derive(Debug, Clone)]
pub struct CompiledPalette {
    pub srgb_u8: Vec<[u8; 3]>,
    pub srgb_f32: Vec<[f32; 3]>,
    pub work: Vec<[f32; 3]>,
    pub space: ColorSpace,
    pub uniform_levels: Option<[u8; 3]>,
    pub uniform_mono: bool,
    pub ink_f32: [f32; 3],
    pub paper_f32: [f32; 3],
    pub use_duotone: bool,
    pub(crate) lut: Option<Arc<[u8; 32768]>>,
}

impl CompiledPalette {
    pub fn from_settings(settings: &PaletteSettings, space: ColorSpace) -> Self {
        let mut colors: Vec<[u8; 3]> = match settings.source {
            PaletteSource::Preset => {
                if settings.use_custom_duotone {
                    vec![settings.ink_color, settings.paper_color]
                } else {
                    find_preset(&settings.preset_id)
                        .map(|p| p.colors)
                        .unwrap_or_else(|| vec![[0, 0, 0], [255, 255, 255]])
                }
            }
            PaletteSource::Custom => {
                if settings.custom_colors.is_empty() {
                    vec![[0, 0, 0], [255, 255, 255]]
                } else {
                    settings.custom_colors.clone()
                }
            }
            PaletteSource::UniformLevels => {
                if settings.uniform_monochrome {
                    let n = settings.levels_r.clamp(2, 64) as usize;
                    let mut v = Vec::with_capacity(n);
                    for i in 0..n {
                        let t = i as f32 / (n - 1) as f32;
                        if settings.use_custom_duotone {
                            let r = (settings.ink_color[0] as f32 * (1.0 - t)
                                + settings.paper_color[0] as f32 * t)
                                .round() as u8;
                            let g = (settings.ink_color[1] as f32 * (1.0 - t)
                                + settings.paper_color[1] as f32 * t)
                                .round() as u8;
                            let b = (settings.ink_color[2] as f32 * (1.0 - t)
                                + settings.paper_color[2] as f32 * t)
                                .round() as u8;
                            v.push([r, g, b]);
                        } else {
                            let g = (t * 255.0).round() as u8;
                            v.push([g, g, g]);
                        }
                    }
                    v
                } else {
                    let lr = settings.levels_r.clamp(2, 16);
                    let lg = settings.levels_g.clamp(2, 16);
                    let lb = settings.levels_b.clamp(2, 16);
                    // Only materialize full list if <= 512 colors, otherwise use direct uniform quantization
                    let total = (lr as usize) * (lg as usize) * (lb as usize);
                    if total <= 512 {
                        let mut v = Vec::with_capacity(total);
                        for r in 0..lr {
                            let rv = ((r as f32 / (lr - 1) as f32) * 255.0).round() as u8;
                            for g in 0..lg {
                                let gv = ((g as f32 / (lg - 1) as f32) * 255.0).round() as u8;
                                for b in 0..lb {
                                    let bv = ((b as f32 / (lb - 1) as f32) * 255.0).round() as u8;
                                    v.push([rv, gv, bv]);
                                }
                            }
                        }
                        v
                    } else {
                        vec![]
                    }
                }
            }
        };

        // Deduplicate exact identical colors (just like Krita palettize.cpp)
        let mut dedup = Vec::with_capacity(colors.len());
        for c in colors.drain(..) {
            if !dedup.contains(&c) {
                dedup.push(c);
            }
        }
        colors = dedup;

        let srgb_f32: Vec<[f32; 3]> = colors
            .iter()
            .map(|c| [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0])
            .collect();
        let work: Vec<[f32; 3]> = srgb_f32.iter().map(|&c| to_work_space(c, space)).collect();

        let uniform_levels = if settings.source == PaletteSource::UniformLevels {
            Some([
                settings.levels_r.clamp(2, 64),
                settings.levels_g.clamp(2, 64),
                settings.levels_b.clamp(2, 64),
            ])
        } else {
            None
        };

        let lut = get_or_build_lut(&colors, &work, space);
        Self {
            srgb_u8: colors,
            srgb_f32,
            work,
            space,
            uniform_levels,
            uniform_mono: settings.uniform_monochrome,
            ink_f32: [
                settings.ink_color[0] as f32 / 255.0,
                settings.ink_color[1] as f32 / 255.0,
                settings.ink_color[2] as f32 / 255.0,
            ],
            paper_f32: [
                settings.paper_color[0] as f32 / 255.0,
                settings.paper_color[1] as f32 / 255.0,
                settings.paper_color[2] as f32 / 255.0,
            ],
            use_duotone: settings.use_custom_duotone,
            lut,
        }
    }

    #[inline]
    pub fn quantize_uniform_direct(&self, rgb: [f32; 3]) -> ([u8; 3], [f32; 3]) {
        if let Some([lr, lg, lb]) = self.uniform_levels {
            if self.uniform_mono {
                let l = (0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]).clamp(0.0, 1.0);
                let steps = (lr.max(2) - 1) as f32;
                let q = (l * steps).round() / steps;
                let out_f = if self.use_duotone {
                    [
                        self.ink_f32[0] * (1.0 - q) + self.paper_f32[0] * q,
                        self.ink_f32[1] * (1.0 - q) + self.paper_f32[1] * q,
                        self.ink_f32[2] * (1.0 - q) + self.paper_f32[2] * q,
                    ]
                } else {
                    [q, q, q]
                };
                return (
                    [
                        (out_f[0] * 255.0).round() as u8,
                        (out_f[1] * 255.0).round() as u8,
                        (out_f[2] * 255.0).round() as u8,
                    ],
                    out_f,
                );
            }
            let sr = (lr.max(2) - 1) as f32;
            let sg = (lg.max(2) - 1) as f32;
            let sb = (lb.max(2) - 1) as f32;
            let qr = (rgb[0].clamp(0.0, 1.0) * sr).round() / sr;
            let qg = (rgb[1].clamp(0.0, 1.0) * sg).round() / sg;
            let qb = (rgb[2].clamp(0.0, 1.0) * sb).round() / sb;
            return (
                [
                    (qr * 255.0).round() as u8,
                    (qg * 255.0).round() as u8,
                    (qb * 255.0).round() as u8,
                ],
                [qr, qg, qb],
            );
        }
        let idx = self.nearest_index(rgb);
        (self.srgb_u8[idx], self.srgb_f32[idx])
    }

    #[inline]
    pub fn nearest_color(&self, rgb: [f32; 3]) -> ([u8; 3], [f32; 3]) {
        if self.srgb_u8.is_empty() {
            return self.quantize_uniform_direct(rgb);
        }
        // Fast path for uniform RGB levels in sRGB space
        if self.uniform_levels.is_some() && matches!(self.space, ColorSpace::Srgb) {
            return self.quantize_uniform_direct(rgb);
        }
        let idx = self.nearest_index(rgb);
        (self.srgb_u8[idx], self.srgb_f32[idx])
    }

    #[inline]
    pub fn nearest_color_exact(&self, rgb: [f32; 3]) -> ([u8; 3], [f32; 3]) {
        if self.srgb_u8.is_empty() {
            return self.quantize_uniform_direct(rgb);
        }
        let idx = self.nearest_index_exact(rgb);
        (self.srgb_u8[idx], self.srgb_f32[idx])
    }

    #[inline]
    pub fn nearest_index_exact(&self, rgb: [f32; 3]) -> usize {
        let w = to_work_space(rgb, self.space);
        let mut best_idx = 0usize;
        let mut best_d = f32::MAX;
        for (i, &pw) in self.work.iter().enumerate() {
            let d = distance_sq(w, pw, self.space);
            if d < best_d {
                best_d = d;
                best_idx = i;
            }
        }
        best_idx
    }

    #[inline(always)]
    pub fn has_fast_lut(&self) -> bool {
        self.lut.is_some()
            && !self.srgb_u8.is_empty()
            && !(self.uniform_levels.is_some() && matches!(self.space, ColorSpace::Srgb))
    }

    #[inline(always)]
    pub fn lut_table(&self) -> Option<&[u8; 32768]> {
        self.lut.as_deref()
    }

    #[inline(always)]
    pub fn nearest_index_rgb_u8(&self, r: u8, g: u8, b: u8) -> usize {
        if let Some(ref lut) = self.lut {
            let r5 = (((r as usize) * 31 + 127) / 255) & 31;
            let g5 = (((g as usize) * 31 + 127) / 255) & 31;
            let b5 = (((b as usize) * 31 + 127) / 255) & 31;
            return lut[(r5 << 10) | (g5 << 5) | b5] as usize;
        }
        self.nearest_index_exact([
            r as f32 * (1.0 / 255.0),
            g as f32 * (1.0 / 255.0),
            b as f32 * (1.0 / 255.0),
        ])
    }

    #[inline(always)]
    pub fn nearest_index(&self, rgb: [f32; 3]) -> usize {
        if let Some(ref lut) = self.lut {
            let r = if rgb[0] <= 0.0 { 0.0 } else if rgb[0] >= 1.0 { 1.0 } else { rgb[0] };
            let g = if rgb[1] <= 0.0 { 0.0 } else if rgb[1] >= 1.0 { 1.0 } else { rgb[1] };
            let b = if rgb[2] <= 0.0 { 0.0 } else if rgb[2] >= 1.0 { 1.0 } else { rgb[2] };
            let r5 = ((r * 31.0 + 0.5) as usize) & 31;
            let g5 = ((g * 31.0 + 0.5) as usize) & 31;
            let b5 = ((b * 31.0 + 0.5) as usize) & 31;
            return lut[(r5 << 10) | (g5 << 5) | b5] as usize;
        }
        self.nearest_index_exact(rgb)
    }

    /// Krita `palettize.cpp` Nearest-2 color search:
    /// Returns `(idx0, dist0, idx1, dist1)` sorted stably by palette index (`idx0 <= idx1`)
    /// so ordered dithering never flips pair orientation across neighboring pixels.
    #[inline]
    pub fn nearest_two_krita(&self, rgb: [f32; 3]) -> (usize, f32, usize, f32) {
        let len = self.work.len();
        if len <= 1 {
            return (0, 0.0, 0, 1.0);
        }
        let w = to_work_space(rgb, self.space);
        if len == 2 {
            let d0 = distance_sq(w, self.work[0], self.space).sqrt();
            let d1 = distance_sq(w, self.work[1], self.space).sqrt();
            return (0, d0, 1, d1);
        }
        let mut i0 = 0usize;
        let mut d0 = f32::MAX;
        let mut i1 = 0usize;
        let mut d1 = f32::MAX;

        for (i, &pw) in self.work.iter().enumerate() {
            let d = distance_sq(w, pw, self.space);
            if d < d0 {
                d1 = d0;
                i1 = i0;
                d0 = d;
                i0 = i;
            } else if d < d1 {
                d1 = d;
                i1 = i;
            }
        }
        let dist0 = d0.sqrt();
        let dist1 = d1.sqrt();
        if i0 > i1 {
            (i1, dist1, i0, dist0)
        } else {
            (i0, dist0, i1, dist1)
        }
    }

    #[inline]
    pub fn luma_sorted_indices(&self) -> Vec<usize> {
        let mut idxs: Vec<usize> = (0..self.srgb_f32.len()).collect();
        idxs.sort_by(|&a, &b| {
            let ca = self.srgb_f32[a];
            let cb = self.srgb_f32[b];
            let la = 0.2126 * ca[0] + 0.7152 * ca[1] + 0.0722 * ca[2];
            let lb = 0.2126 * cb[0] + 0.7152 * cb[1] + 0.0722 * cb[2];
            la.partial_cmp(&lb).unwrap_or(std::cmp::Ordering::Equal)
        });
        idxs
    }
}

/// Extract an optimal palette of `count` colors (2..=256) from an RGBA buffer.
pub fn extract_palette(
    rgba: &[u8],
    count: usize,
    method: QuantizeMethod,
) -> Vec<[u8; 3]> {
    let target = count.clamp(2, 256);
    // Sample up to 32,768 pixels uniformly for instant speed even on 4K images
    let total_px = rgba.len() / 4;
    if total_px == 0 {
        return vec![[0, 0, 0], [255, 255, 255]];
    }
    let step = (total_px / 24_000).max(1);
    let mut samples: Vec<[u8; 3]> = Vec::with_capacity(total_px / step + 1);
    let mut i = 0;
    while i < total_px {
        let o = i * 4;
        if rgba[o + 3] > 16 {
            samples.push([rgba[o], rgba[o + 1], rgba[o + 2]]);
        }
        i += step;
    }
    if samples.is_empty() {
        return vec![[0, 0, 0], [255, 255, 255]];
    }

    let mut out = match method {
        QuantizeMethod::MedianCut => median_cut(&mut samples, target),
        QuantizeMethod::KMeansOkLab => kmeans_oklab(&samples, target),
    };
    // Sort extracted palette by luminance for clean visual organization
    out.sort_by_key(|c| 2126 * c[0] as u32 + 7152 * c[1] as u32 + 722 * c[2] as u32);
    out.dedup();
    if out.len() < 2 {
        out.push([255, 255, 255]);
    }
    out
}

fn median_cut(samples: &mut [[u8; 3]], target: usize) -> Vec<[u8; 3]> {
    let mut boxes: Vec<(usize, usize)> = vec![(0, samples.len())];

    while boxes.len() < target {
        // Pick box with largest color range
        let mut best_bi = None;
        let mut best_range = 0u32;
        let mut best_ch = 0usize;

        for (bi, &(start, end)) in boxes.iter().enumerate() {
            if end - start < 2 {
                continue;
            }
            let mut min_c = [255u8; 3];
            let mut max_c = [0u8; 3];
            for px in &samples[start..end] {
                for ch in 0..3 {
                    min_c[ch] = min_c[ch].min(px[ch]);
                    max_c[ch] = max_c[ch].max(px[ch]);
                }
            }
            let r_r = (max_c[0] - min_c[0]) as u32;
            let r_g = (max_c[1] - min_c[1]) as u32;
            let r_b = (max_c[2] - min_c[2]) as u32;
            let (ch, range) = if r_g >= r_r && r_g >= r_b {
                (1, r_g)
            } else if r_r >= r_b {
                (0, r_r)
            } else {
                (2, r_b)
            };
            if range > best_range {
                best_range = range;
                best_bi = Some(bi);
                best_ch = ch;
            }
        }

        let Some(bi) = best_bi else { break };
        let (start, end) = boxes.remove(bi);
        let mid = (start + end) / 2;
        samples[start..end].select_nth_unstable_by_key(mid - start, |c| c[best_ch]);
        boxes.push((start, mid));
        boxes.push((mid, end));
    }

    boxes
        .into_iter()
        .filter(|&(s, e)| e > s)
        .map(|(s, e)| {
            let mut sr = 0u64;
            let mut sg = 0u64;
            let mut sb = 0u64;
            let n = (e - s) as u64;
            for px in &samples[s..e] {
                sr += px[0] as u64;
                sg += px[1] as u64;
                sb += px[2] as u64;
            }
            [(sr / n) as u8, (sg / n) as u8, (sb / n) as u8]
        })
        .collect()
}

fn kmeans_oklab(samples: &[[u8; 3]], k: usize) -> Vec<[u8; 3]> {
    let lab_samples: Vec<[f32; 3]> = samples
        .iter()
        .map(|c| srgb_to_oklab(c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0))
        .collect();

    // Deterministic K-Means++ initialization
    let mut centroids: Vec<[f32; 3]> = Vec::with_capacity(k);
    centroids.push(lab_samples[0]);
    let mut min_dist_sq = vec![f32::MAX; lab_samples.len()];

    for _ in 1..k {
        let last = *centroids.last().unwrap();
        let mut farthest_idx = 0usize;
        let mut farthest_d = -1.0f32;
        for (i, &p) in lab_samples.iter().enumerate() {
            let dl = p[0] - last[0];
            let da = p[1] - last[1];
            let db = p[2] - last[2];
            let d = dl * dl + da * da + db * db;
            if d < min_dist_sq[i] {
                min_dist_sq[i] = d;
            }
            if min_dist_sq[i] > farthest_d {
                farthest_d = min_dist_sq[i];
                farthest_idx = i;
            }
        }
        if farthest_d <= 1e-8 {
            break;
        }
        centroids.push(lab_samples[farthest_idx]);
    }

    let kk = centroids.len();
    for _iter in 0..12 {
        let mut sum = vec![[0.0f64; 3]; kk];
        let mut cnt = vec![0u64; kk];

        for &p in &lab_samples {
            let mut best = 0;
            let mut best_d = f32::MAX;
            for (ci, &c) in centroids.iter().enumerate() {
                let dl = p[0] - c[0];
                let da = p[1] - c[1];
                let db = p[2] - c[2];
                let d = dl * dl + da * da + db * db;
                if d < best_d {
                    best_d = d;
                    best = ci;
                }
            }
            sum[best][0] += p[0] as f64;
            sum[best][1] += p[1] as f64;
            sum[best][2] += p[2] as f64;
            cnt[best] += 1;
        }

        for ci in 0..kk {
            if cnt[ci] > 0 {
                let inv = 1.0 / cnt[ci] as f64;
                centroids[ci] = [
                    (sum[ci][0] * inv) as f32,
                    (sum[ci][1] * inv) as f32,
                    (sum[ci][2] * inv) as f32,
                ];
            }
        }
    }

    centroids
        .into_iter()
        .map(|c| {
            let rgb = oklab_to_srgb(c[0], c[1], c[2]);
            [
                (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            ]
        })
        .collect()
}

/// Parse GIMP/Krita `.gpl` or Lospec `.hex` palette file.
pub fn parse_palette_file(contents: &str) -> Vec<[u8; 3]> {
    let mut colors = Vec::new();
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with('#') && line.len() != 7
            || line.starts_with("GIMP")
            || line.starts_with("Name:")
            || line.starts_with("Columns:")
        {
            continue;
        }
        // Hex format: #RRGGBB or RRGGBB
        let hex_candidate = line.strip_prefix('#').unwrap_or(line);
        if hex_candidate.len() == 6 && hex_candidate.chars().all(|c| c.is_ascii_hexdigit()) {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&hex_candidate[0..2], 16),
                u8::from_str_radix(&hex_candidate[2..4], 16),
                u8::from_str_radix(&hex_candidate[4..6], 16),
            ) {
                colors.push([r, g, b]);
                continue;
            }
        }
        // GPL format: R G B [optional name]
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 3 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                parts[0].parse::<u8>(),
                parts[1].parse::<u8>(),
                parts[2].parse::<u8>(),
            ) {
                colors.push([r, g, b]);
            }
        }
    }
    colors
}

/// Format a palette as a Krita/GIMP `.gpl` file.
pub fn format_gpl(name: &str, colors: &[[u8; 3]]) -> String {
    let mut out = format!(
        "GIMP Palette\nName: {}\nColumns: 8\n#\n",
        name
    );
    for (i, c) in colors.iter().enumerate() {
        out.push_str(&format!(
            "{:3} {:3} {:3}\tColor_{:02} #{:02X}{:02X}{:02X}\n",
            c[0], c[1], c[2], i, c[0], c[1], c[2]
        ));
    }
    out
}

fn hex(s: &str) -> [u8; 3] {
    let s = s.strip_prefix('#').unwrap_or(s);
    [
        u8::from_str_radix(&s[0..2], 16).unwrap_or(0),
        u8::from_str_radix(&s[2..4], 16).unwrap_or(0),
        u8::from_str_radix(&s[4..6], 16).unwrap_or(0),
    ]
}

fn hex_list(items: &[&str]) -> Vec<[u8; 3]> {
    items.iter().map(|s| hex(s)).collect()
}

pub fn builtin_palettes() -> Vec<PalettePresetInfo> {
    vec![
        PalettePresetInfo {
            id: "mono_1bit",
            name: "Black & White (2)",
            category: "Classic",
            colors: hex_list(&["000000", "FFFFFF"]),
        },
        PalettePresetInfo {
            id: "red_blue_2",
            name: "Red & Blue Only (2)",
            category: "Duotone",
            colors: hex_list(&["122AA8", "EC1E32"]),
        },
        PalettePresetInfo {
            id: "crimson_noir_3",
            name: "Black / White / Red (3)",
            category: "Duotone",
            colors: hex_list(&["08080A", "DA1C34", "F8F6F0"]),
        },
        PalettePresetInfo {
            id: "obra_dinn_2",
            name: "Obra Dinn (2)",
            category: "Duotone",
            colors: hex_list(&["333319", "E5FFFE"]),
        },
        PalettePresetInfo {
            id: "cyan_amber_2",
            name: "Cyan & Amber (2)",
            category: "Duotone",
            colors: hex_list(&["0B2838", "FFAE2B"]),
        },
        PalettePresetInfo {
            id: "magenta_lime_2",
            name: "Magenta & Lime (2)",
            category: "Duotone",
            colors: hex_list(&["26062E", "FF2E93", "B8FF3B"]),
        },
        PalettePresetInfo {
            id: "gray_4",
            name: "4-Shade Grayscale",
            category: "Classic",
            colors: hex_list(&["000000", "555555", "AAAAAA", "FFFFFF"]),
        },
        PalettePresetInfo {
            id: "gray_8",
            name: "8-Shade Grayscale",
            category: "Classic",
            colors: hex_list(&["000000", "242424", "494949", "6D6D6D", "929292", "B6B6B6", "DBDBDB", "FFFFFF"]),
        },
        PalettePresetInfo {
            id: "gameboy_dmg",
            name: "GameBoy DMG",
            category: "Handheld",
            colors: hex_list(&["0F380F", "306230", "8BAC0F", "9BBC0F"]),
        },
        PalettePresetInfo {
            id: "gameboy_pocket",
            name: "GameBoy Pocket",
            category: "Handheld",
            colors: hex_list(&["181818", "5A5A52", "A5A594", "E0E0D0"]),
        },
        PalettePresetInfo {
            id: "virtual_boy",
            name: "Virtual Boy",
            category: "Handheld",
            colors: hex_list(&["000000", "550000", "AA0000", "FF0000"]),
        },
        PalettePresetInfo {
            id: "cga_m4",
            name: "CGA Mode 4 (Cyan/Magenta)",
            category: "Retro",
            colors: hex_list(&["000000", "55FFFF", "FF55FF", "FFFFFF"]),
        },
        PalettePresetInfo {
            id: "cga_m5",
            name: "CGA Mode 5 (Green/Red)",
            category: "Retro",
            colors: hex_list(&["000000", "55FF55", "FF5555", "FFFF55"]),
        },
        PalettePresetInfo {
            id: "c64",
            name: "Commodore 64 (16)",
            category: "Retro",
            colors: hex_list(&[
                "000000", "FFFFFF", "880000", "AAFFEE", "CC44CC", "00CC55", "0000AA", "EEEE77",
                "DD8855", "664400", "FF7777", "333333", "777777", "AAFF66", "0088FF", "BBBBBB",
            ]),
        },
        PalettePresetInfo {
            id: "ega16",
            name: "EGA / Windows 16",
            category: "Retro",
            colors: hex_list(&[
                "000000", "0000AA", "00AA00", "00AAAA", "AA0000", "AA00AA", "AA5500", "AAAAAA",
                "555555", "5555FF", "55FF55", "55FFFF", "FF5555", "FF55FF", "FFFF55", "FFFFFF",
            ]),
        },
        PalettePresetInfo {
            id: "mac16",
            name: "Macintosh II (16)",
            category: "Retro",
            colors: hex_list(&[
                "FFFFFF", "FCF305", "FF6402", "DD0806", "F20884", "4600A5", "0000D4", "02ABEA",
                "1FB714", "006411", "562C05", "90713A", "C0C0C0", "808080", "404040", "000000",
            ]),
        },
        PalettePresetInfo {
            id: "pico8",
            name: "PICO-8 (16)",
            category: "PixelArt",
            colors: hex_list(&[
                "000000", "1D2B53", "7E2553", "008751", "AB5236", "5F574F", "C2C3C7", "FFF1E8",
                "FF004D", "FFA300", "FFEC27", "00E436", "29ADFF", "83769C", "FF77A8", "FFCCAA",
            ]),
        },
        PalettePresetInfo {
            id: "sweetie16",
            name: "Sweetie 16",
            category: "PixelArt",
            colors: hex_list(&[
                "1A1C2C", "5D275D", "B13E53", "EF7D57", "FFCD75", "A7F070", "38B764", "257179",
                "29366F", "3B5DC9", "41A6F6", "73EFF7", "F4F4F4", "94B0C2", "566C86", "333C57",
            ]),
        },
        PalettePresetInfo {
            id: "db16",
            name: "DawnBringer 16",
            category: "PixelArt",
            colors: hex_list(&[
                "140C1C", "442434", "30346D", "4E4A4E", "854C30", "346524", "D04648", "757161",
                "597DCE", "D27D2C", "8595A1", "6DAA2C", "D2AA99", "6DC2CA", "DAD45E", "DEEED6",
            ]),
        },
        PalettePresetInfo {
            id: "db32",
            name: "DawnBringer 32",
            category: "PixelArt",
            colors: hex_list(&[
                "000000", "222034", "45283C", "663931", "8F563B", "DF7126", "D9A066", "EEC39A",
                "FBF236", "99E550", "6ABE30", "37946E", "4B692F", "524B24", "323C39", "3F3F74",
                "306082", "5B6EE1", "639BFF", "5FCDE4", "CBDBFC", "FFFFFF", "9BADB7", "847E87",
                "696A6A", "595652", "76428A", "AC3232", "D95763", "D77BBA", "8F974A", "8A6F30",
            ]),
        },
        PalettePresetInfo {
            id: "endesga32",
            name: "Endesga 32",
            category: "PixelArt",
            colors: hex_list(&[
                "BE4A2F", "D77643", "EAD4AA", "E4A672", "B86F50", "733E39", "3E2731", "A22633",
                "E43B44", "F77622", "FEAE34", "FEE761", "63C74D", "3E8948", "265C42", "193C3E",
                "124E89", "0099DB", "2CE8F5", "FFFFFF", "C0CBDC", "8B9BB4", "5A6988", "3A4466",
                "262B44", "181425", "FF0044", "68386C", "B55088", "F6757A", "E8B796", "C28569",
            ]),
        },
        PalettePresetInfo {
            id: "nes",
            name: "NES Classic (32)",
            category: "Retro",
            colors: hex_list(&[
                "000000", "545454", "A8A8A8", "FCFCFC", "001E74", "0848D8", "5C94FC", "A8CCFC",
                "3C1884", "6844FC", "9878F8", "C8B8FC", "680060", "D800CC", "F878F8", "F8B8F8",
                "7C0018", "E40058", "F85898", "F8A4C0", "7C0800", "F83800", "F87858", "F0D0B0",
                "503000", "AC7C00", "FCA044", "FCE0A8", "005800", "00A800", "58D854", "B8F8B8",
            ]),
        },
        PalettePresetInfo {
            id: "phosphor_green",
            name: "Phosphor Green CRT",
            category: "Display",
            colors: hex_list(&["041008", "0D3618", "227834", "45C95A", "A8FFAE"]),
        },
        PalettePresetInfo {
            id: "amber_crt",
            name: "Amber Terminal CRT",
            category: "Display",
            colors: hex_list(&["140B02", "4A2604", "9E5408", "E89212", "FFD670"]),
        },
        PalettePresetInfo {
            id: "sepia_ink",
            name: "Archival Sepia Ink",
            category: "Print",
            colors: hex_list(&["1C140E", "453224", "7D5E43", "B89978", "E8D8C0", "F7EFE2"]),
        },
        PalettePresetInfo {
            id: "risograph",
            name: "Risograph Print (5)",
            category: "Print",
            colors: hex_list(&["191820", "0078BF", "FF48B0", "FFE800", "F5F1E6"]),
        },
        PalettePresetInfo {
            id: "cyanotype",
            name: "Blueprint Cyanotype",
            category: "Print",
            colors: hex_list(&["0A1930", "16396B", "2A629A", "6FA3D1", "C8E1F5", "F2F7FC"]),
        },
        PalettePresetInfo {
            id: "cmyk_pure",
            name: "CMYK Process Ink (8)",
            category: "Print",
            colors: hex_list(&[
                "000000", "00FFFF", "FF00FF", "FFFF00", "0000FF", "00FF00", "FF0000", "FFFFFF",
            ]),
        },
        PalettePresetInfo {
            id: "vaporwave",
            name: "Vaporwave Synth (8)",
            category: "Stylized",
            colors: hex_list(&[
                "120428", "3B0E5E", "8C1EFF", "FF2975", "FF901F", "FFD319", "01CDFE", "F8F0FF",
            ]),
        },
        PalettePresetInfo {
            id: "thermal",
            name: "Thermal FLIR (8)",
            category: "Stylized",
            colors: hex_list(&[
                "0B0426", "3B0F70", "8C2981", "DE4968", "FE9F6D", "FCFDBF", "FFFFFF", "000000",
            ]),
        },
        PalettePresetInfo {
            id: "nocturnal_rem",
            name: "Nocturnal Dreamland",
            category: "Stylized",
            colors: hex_list(&[
                "121122", "26202C", "53436E", "5E6EE6", "899CE8", "24BFA8", "D6A44C", "E0455E",
                "DDD9EE", "F4F6FF",
            ]),
        },
        PalettePresetInfo {
            id: "web_safe_64",
            name: "4x4x4 Web Color (64)",
            category: "Classic",
            colors: {
                let mut v = Vec::with_capacity(64);
                let steps = [0u8, 85, 170, 255];
                for &r in &steps {
                    for &g in &steps {
                        for &b in &steps {
                            v.push([r, g, b]);
                        }
                    }
                }
                v
            },
        },
        // --- Color Systems Standard Atlases (NCS, Munsell, Ostwald, PCCS, DIN 6164, OSA-UCS, RAL, Spot, RYB, Perceptual) ---
        PalettePresetInfo {
            id: "ncs_natural_atlas",
            name: "NCS Natural Color System (20)",
            category: "Color Systems",
            colors: {
                use crate::color_systems::ncs_to_srgb;
                let mut v = Vec::with_capacity(20);
                // 4 NCS neutrals (0500-N, 3500-N, 6500-N, 9000-N) + 16 core opponent hues (Y/R/B/G circle)
                for &s in &[5.0f32, 35.0, 65.0, 90.0] {
                    let c = ncs_to_srgb([0.0, s, 0.0]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                for i in 0..16 {
                    let h = i as f32 * 25.0; // Y, Y25R, Y50R, Y75R, R, R25B...
                    let c = ncs_to_srgb([h, 15.0, 75.0]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                v
            },
        },
        PalettePresetInfo {
            id: "munsell_10hue_atlas",
            name: "Munsell 10-Hue Book of Color (24)",
            category: "Color Systems",
            colors: {
                use crate::color_systems::munsell_to_srgb;
                let mut v = Vec::with_capacity(24);
                // Neutrals N1, N4, N7, N9.5
                for &val in &[1.0f32, 4.0, 7.0, 9.5] {
                    let c = munsell_to_srgb([0.0, val, 0.0]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                // 10 Principal Hues (5R..5RP) at mid-value vivid + light-pastel rows
                for i in 0..10 {
                    let h = 5.0 + i as f32 * 10.0;
                    for &(val, chr) in &[(5.5f32, 12.0f32), (8.0, 6.0)] {
                        let c = munsell_to_srgb([h, val, chr]);
                        v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                    }
                }
                v
            },
        },
        PalettePresetInfo {
            id: "ostwald_24_circle",
            name: "Ostwald 24-Hue Circle (28)",
            category: "Color Systems",
            colors: {
                use crate::color_systems::ostwald_to_srgb;
                let mut v = Vec::with_capacity(28);
                for &(w, b) in &[(90.0f32, 10.0f32), (56.0, 44.0), (22.0, 78.0), (4.0, 96.0)] {
                    let c = ostwald_to_srgb([0.0, w, b]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                for i in 0..24 {
                    let c = ostwald_to_srgb([i as f32, 12.0, 12.0]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                v
            },
        },
        PalettePresetInfo {
            id: "pccs_12_tones",
            name: "PCCS 24-Hue Vivid & Soft (20)",
            category: "Color Systems",
            colors: {
                use crate::color_systems::pccs_to_srgb;
                let mut v = Vec::with_capacity(20);
                for &l in &[1.5f32, 5.0, 8.0, 9.5] {
                    let c = pccs_to_srgb([0.0, l, 0.0]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                for i in 0..8 {
                    let h = i as f32 * 3.0;
                    for &(l, s) in &[(5.5f32, 8.5f32), (7.5, 3.8)] {
                        let c = pccs_to_srgb([h, l, s]);
                        v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                    }
                }
                v
            },
        },
        PalettePresetInfo {
            id: "din_6164_atlas",
            name: "DIN 6164 T:S:D Atlas (20)",
            category: "Color Systems",
            colors: {
                use crate::color_systems::din6164_to_srgb;
                let mut v = Vec::with_capacity(20);
                for &d in &[1.0f32, 4.0, 7.0, 9.5] {
                    let c = din6164_to_srgb([0.0, 0.0, d]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                for i in 0..16 {
                    let t = i as f32 * 1.5;
                    let c = din6164_to_srgb([t, 7.5, 3.5]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                v
            },
        },
        PalettePresetInfo {
            id: "osa_ucs_lattice",
            name: "OSA-UCS Rhombohedral Lattice (20)",
            category: "Color Systems",
            colors: {
                use crate::color_systems::osa_ucs_to_srgb;
                let pts: [[f32; 3]; 20] = [
                    [-6.0, 0.0, 0.0], [-2.0, 0.0, 0.0], [2.0, 0.0, 0.0], [4.0, 0.0, 0.0],
                    [0.0, 6.0, 0.0], [0.0, 4.0, 4.0], [0.0, 0.0, 6.0], [0.0, -4.0, 4.0],
                    [0.0, -6.0, 0.0], [0.0, -4.0, -4.0], [0.0, 0.0, -6.0], [0.0, 4.0, -4.0],
                    [2.0, 4.0, 0.0], [2.0, 0.0, 4.0], [2.0, -4.0, 0.0], [2.0, 0.0, -4.0],
                    [-2.0, 4.0, 0.0], [-2.0, 0.0, 4.0], [-2.0, -4.0, 0.0], [-2.0, 0.0, -4.0],
                ];
                pts.iter()
                    .map(|&p| {
                        let c = osa_ucs_to_srgb(p);
                        [(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]
                    })
                    .collect()
            },
        },
        PalettePresetInfo {
            id: "ral_classic_industrial",
            name: "RAL Classic Industrial (32)",
            category: "Color Systems",
            colors: crate::color_systems::RAL_CLASSIC_SWATCHES
                .iter()
                .step_by(2)
                .take(32)
                .map(|s| s.rgb)
                .collect(),
        },
        PalettePresetInfo {
            id: "pantone_spot_coated",
            name: "Spot Process Coated Atlas (32)",
            category: "Color Systems",
            colors: crate::color_systems::SPOT_COATED_SWATCHES
                .iter()
                .map(|s| s.rgb)
                .collect(),
        },
        PalettePresetInfo {
            id: "ryb_itten_wheel",
            name: "RYB Itten Painter's Wheel (16)",
            category: "Color Systems",
            colors: {
                use crate::color_systems::ryb_hsl_to_srgb;
                let mut v = Vec::with_capacity(16);
                v.push([18, 16, 15]);
                v.push([128, 124, 118]);
                v.push([246, 242, 234]);
                v.push([84, 52, 34]); // Umber
                for i in 0..12 {
                    let h = i as f32 * 30.0; // Red, Red-Orange, Orange, Yellow-Orange, Yellow...
                    let c = ryb_hsl_to_srgb([h, 0.82, 0.50]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                v
            },
        },
        PalettePresetInfo {
            id: "oklch_perceptual_16",
            name: "OKLCH Perceptual Equal-Chroma (16)",
            category: "Color Systems",
            colors: {
                use crate::color_systems::oklch_to_srgb;
                let mut v = Vec::with_capacity(16);
                for &l in &[0.12f32, 0.45, 0.78, 0.96] {
                    let c = oklch_to_srgb([l, 0.0, 0.0]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                for i in 0..12 {
                    let c = oklch_to_srgb([0.66, 0.16, i as f32 * 30.0]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                v
            },
        },
        PalettePresetInfo {
            id: "hsluv_uniform_16",
            name: "HSLuv Gamut-Uniform Wheel (16)",
            category: "Color Systems",
            colors: {
                use crate::color_systems::hsluv_to_srgb;
                let mut v = Vec::with_capacity(16);
                for &l in &[8.0f32, 42.0, 74.0, 97.0] {
                    let c = hsluv_to_srgb([0.0, 0.0, l]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                for i in 0..12 {
                    let c = hsluv_to_srgb([i as f32 * 30.0, 88.0, 58.0]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                v
            },
        },
        PalettePresetInfo {
            id: "cam16_ucs_16",
            name: "CAM16-UCS Appearance Palette (16)",
            category: "Color Systems",
            colors: {
                use crate::color_systems::cam16_ucs_to_srgb;
                let mut v = Vec::with_capacity(16);
                for &j in &[10.0f32, 40.0, 72.0, 96.0] {
                    let c = cam16_ucs_to_srgb([j, 0.0, 0.0]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                for i in 0..12 {
                    let rad = (i as f32 * 30.0).to_radians();
                    let c = cam16_ucs_to_srgb([58.0, 26.0 * rad.cos(), 26.0 * rad.sin()]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                v
            },
        },
        PalettePresetInfo {
            id: "jzazbz_hdr_16",
            name: "JzAzBz Perceptual Spectrum (16)",
            category: "Color Systems",
            colors: {
                use crate::color_systems::jzazbz_to_srgb;
                let mut v = Vec::with_capacity(16);
                for &j in &[0.02f32, 0.08, 0.15, 0.21] {
                    let c = jzazbz_to_srgb([j, 0.0, 0.0]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                for i in 0..12 {
                    let rad = (i as f32 * 30.0).to_radians();
                    let c = jzazbz_to_srgb([0.13, 0.08 * rad.cos(), 0.08 * rad.sin()]);
                    v.push([(c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8]);
                }
                v
            },
        },
        PalettePresetInfo {
            id: "cmyk_process_press",
            name: "CMYK Offset Press Overprints (12)",
            category: "Color Systems",
            colors: hex_list(&[
                "161414", "4A4645", "9A9590", "F7F4EC",
                "009FE3", "E6007E", "FFED00", "2E3192",
                "E30613", "009640", "F39200", "662483",
            ]),
        },
    ]
}

pub fn find_preset(id: &str) -> Option<PalettePresetInfo> {
    builtin_palettes().into_iter().find(|p| p.id == id)
}
