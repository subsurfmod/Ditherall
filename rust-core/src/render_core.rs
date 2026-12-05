//! Shared linear-light rendering, gradient, guide, Gaussian glow, correlated noise,
//! and layer-mask primitives used across Spectral Phosphor, Bloom, CRT, and all signal FX.

use crate::color::{luma_rec709, oklab_to_srgb, srgb_to_oklab};
use crate::krita::krita_noise_2d;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[inline]
pub fn srgb_to_linear(c: f32) -> f32 {
    crate::color::srgb_to_linear(c)
}

#[inline]
pub fn linear_to_srgb(c: f32) -> f32 {
    crate::color::linear_to_srgb(c)
}

#[inline]
pub fn smoothstep(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
pub fn luma_linear(r: f32, g: f32, b: f32) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

#[inline]
pub fn sanitize_f32(v: f32, default: f32, lo: f32, hi: f32) -> f32 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        default.clamp(lo, hi)
    }
}

/// Shared frame evaluation context so time, scale, FPS, and all 5 animation time domains
/// stay consistent across preview, curve sampling, bake, loop validation, and export (V1-007).
#[derive(Clone, Copy, Debug)]
pub struct RenderContext {
    pub frame_idx: u32,
    pub time_seconds: f64,
    pub fps: f64,
    pub output_width: u32,
    pub output_height: u32,
    pub reference_height: f32,
    pub preview_scale: f32,
    pub sequence_frame: f64,
    pub clip_local_frame: Option<f64>,
    pub source_frame: Option<f64>,
    pub comp_local_frame: Option<f64>,
    pub loop_start_frame: u32,
    pub loop_period_frames: Option<u32>,
}

impl RenderContext {
    pub fn for_frame(frame_idx: u32, fps: f64, w: u32, h: u32) -> Self {
        let safe_fps = if fps.is_finite() && fps > 0.1 { fps } else { 30.0 };
        Self {
            frame_idx,
            time_seconds: frame_idx as f64 / safe_fps,
            fps: safe_fps,
            output_width: w.max(1),
            output_height: h.max(1),
            reference_height: 800.0,
            preview_scale: 1.0,
            sequence_frame: frame_idx as f64,
            clip_local_frame: None,
            source_frame: None,
            comp_local_frame: None,
            loop_start_frame: 0,
            loop_period_frames: None,
        }
    }

    pub fn with_domains(
        mut self,
        sequence_frame: f64,
        clip_local_frame: Option<f64>,
        source_frame: Option<f64>,
        comp_local_frame: Option<f64>,
        loop_start_frame: u32,
        loop_period_frames: Option<u32>,
    ) -> Self {
        self.sequence_frame = sequence_frame;
        self.clip_local_frame = clip_local_frame;
        self.source_frame = source_frame;
        self.comp_local_frame = comp_local_frame;
        self.loop_start_frame = loop_start_frame;
        self.loop_period_frames = loop_period_frames;
        self
    }

    #[inline]
    pub fn length_scale(&self, absolute_pixels: bool) -> f32 {
        if absolute_pixels {
            1.0
        } else {
            (self.output_height as f32 / self.reference_height.max(1.0)).max(0.05)
        }
    }
}

/// Validated bilinear RGBA sampler with explicit border policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BorderMode {
    Clamp,
    Black,
    Transparent,
    Mirror,
    Wrap,
}

impl Default for BorderMode {
    fn default() -> Self {
        BorderMode::Clamp
    }
}

impl BorderMode {
    pub fn from_name(s: &str) -> Self {
        match s {
            "black" => BorderMode::Black,
            "transparent" => BorderMode::Transparent,
            "mirror" => BorderMode::Mirror,
            "wrap" => BorderMode::Wrap,
            _ => BorderMode::Clamp,
        }
    }
}

#[inline]
fn map_coord(v: i32, len: i32, mode: BorderMode) -> Option<usize> {
    if len <= 0 {
        return None;
    }
    match mode {
        BorderMode::Clamp => Some(v.clamp(0, len - 1) as usize),
        BorderMode::Black | BorderMode::Transparent => {
            if v < 0 || v >= len { None } else { Some(v as usize) }
        }
        BorderMode::Wrap => Some(v.rem_euclid(len) as usize),
        BorderMode::Mirror => {
            if len == 1 {
                return Some(0);
            }
            let period = (len - 1) * 2;
            let m = v.rem_euclid(period);
            Some((if m < len { m } else { period - m }) as usize)
        }
    }
}

#[inline]
pub fn sample_rgba_nearest(src: &[u8], w: u32, h: u32, x: f32, y: f32, mode: BorderMode) -> [f32; 4] {
    let xi = x.floor() as i32;
    let yi = y.floor() as i32;
    let Some(sx) = map_coord(xi, w as i32, mode) else {
        return if mode == BorderMode::Black { [0.0, 0.0, 0.0, 1.0] } else { [0.0; 4] };
    };
    let Some(sy) = map_coord(yi, h as i32, mode) else {
        return if mode == BorderMode::Black { [0.0, 0.0, 0.0, 1.0] } else { [0.0; 4] };
    };
    let o = (sy * w as usize + sx) * 4;
    [
        src[o] as f32 / 255.0,
        src[o + 1] as f32 / 255.0,
        src[o + 2] as f32 / 255.0,
        src[o + 3] as f32 / 255.0,
    ]
}

#[inline]
pub fn sample_rgba_bilinear(src: &[u8], w: u32, h: u32, x: f32, y: f32, mode: BorderMode) -> [f32; 4] {
    let x0 = x.floor();
    let y0 = y.floor();
    let fx = x - x0;
    let fy = y - y0;
    let c00 = sample_rgba_nearest(src, w, h, x0, y0, mode);
    let c10 = sample_rgba_nearest(src, w, h, x0 + 1.0, y0, mode);
    let c01 = sample_rgba_nearest(src, w, h, x0, y0 + 1.0, mode);
    let c11 = sample_rgba_nearest(src, w, h, x0 + 1.0, y0 + 1.0, mode);
    let mut out = [0.0f32; 4];
    for ch in 0..4 {
        let top = c00[ch] * (1.0 - fx) + c10[ch] * fx;
        let bot = c01[ch] * (1.0 - fx) + c11[ch] * fx;
        out[ch] = top * (1.0 - fy) + bot * fy;
    }
    out
}

/// Deterministic bilinear value noise in [-1.0, 1.0] with independent seed stream.
#[inline]
pub fn smooth_value_noise_2d(x: f32, y: f32, seed: u64) -> f32 {
    let xi = x.floor() as i32;
    let yi = y.floor() as i32;
    let fx = x - x.floor();
    let fy = y - y.floor();
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);

    let n00 = krita_noise_2d(xi, yi, seed);
    let n10 = krita_noise_2d(xi.wrapping_add(1), yi, seed);
    let n01 = krita_noise_2d(xi, yi.wrapping_add(1), seed);
    let n11 = krita_noise_2d(xi.wrapping_add(1), yi.wrapping_add(1), seed);

    let top = n00 * (1.0 - ux) + n10 * ux;
    let bot = n01 * (1.0 - ux) + n11 * ux;
    (top * (1.0 - uy) + bot * uy) * 2.0 - 1.0
}

pub fn parse_seed_u64(seed: &str, fallback: u64) -> u64 {
    let trimmed = seed.trim();
    if let Ok(v) = trimmed.parse::<u64>() {
        return v;
    }
    // Deterministic FNV-1a hash fallback for arbitrary string seeds
    if trimmed.is_empty() {
        return fallback;
    }
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in trimmed.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}

// ---------------------------------------------------------------------------
// First-Class Multi-Stop Colour Gradients (1024-sample Linear / OkLab LUT)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GradientStop {
    pub position: f32,
    pub srgb: [u8; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GradientInterp {
    LinearRgb,
    OkLab,
    Stepped,
}

impl Default for GradientInterp {
    fn default() -> Self {
        GradientInterp::LinearRgb
    }
}

pub fn floral_spectral_stops() -> Vec<GradientStop> {
    vec![
        GradientStop { position: 0.00, srgb: [255, 173, 36] },  // #FFAD24 Amber
        GradientStop { position: 0.18, srgb: [255, 112, 32] },  // #FF7020 Warm orange
        GradientStop { position: 0.34, srgb: [255, 75, 25] },   // #FF4B19 Orange-red
        GradientStop { position: 0.48, srgb: [255, 22, 141] },  // #FF168D Pink/magenta
        GradientStop { position: 0.64, srgb: [186, 64, 255] },  // #BA40FF Violet
        GradientStop { position: 0.82, srgb: [80, 118, 255] },  // #5076FF Electric blue
        GradientStop { position: 1.00, srgb: [238, 230, 255] }, // #EEE6FF Pale white-violet
    ]
}

pub fn sanitize_stops(stops: &[GradientStop]) -> Vec<GradientStop> {
    if stops.is_empty() {
        return floral_spectral_stops();
    }
    let mut cleaned: Vec<GradientStop> = stops
        .iter()
        .map(|s| GradientStop {
            position: sanitize_f32(s.position, 0.0, 0.0, 1.0),
            srgb: s.srgb,
        })
        .collect();
    cleaned.sort_by(|a, b| a.position.total_cmp(&b.position));
    cleaned
}

pub struct CompiledGradient {
    lut_linear: Vec<[f32; 3]>,
}

impl CompiledGradient {
    pub fn compile(stops: &[GradientStop], interp: GradientInterp) -> Self {
        let sorted = sanitize_stops(stops);
        let n = 1024usize;
        let mut lut = Vec::with_capacity(n);

        for i in 0..n {
            let t = i as f32 / (n - 1) as f32;
            let rgb_lin = if sorted.len() == 1 || t <= sorted[0].position {
                let c = sorted[0].srgb;
                [
                    srgb_to_linear(c[0] as f32 / 255.0),
                    srgb_to_linear(c[1] as f32 / 255.0),
                    srgb_to_linear(c[2] as f32 / 255.0),
                ]
            } else if t >= sorted[sorted.len() - 1].position {
                let c = sorted[sorted.len() - 1].srgb;
                [
                    srgb_to_linear(c[0] as f32 / 255.0),
                    srgb_to_linear(c[1] as f32 / 255.0),
                    srgb_to_linear(c[2] as f32 / 255.0),
                ]
            } else {
                let mut idx = 0usize;
                for j in 0..sorted.len() - 1 {
                    if t >= sorted[j].position && t <= sorted[j + 1].position {
                        idx = j;
                        break;
                    }
                }
                let a = &sorted[idx];
                let b = &sorted[idx + 1];
                let span = b.position - a.position;
                let frac = if span <= 1e-6 { 1.0 } else { ((t - a.position) / span).clamp(0.0, 1.0) };
                match interp {
                    GradientInterp::Stepped => {
                        let c = if frac < 0.999 { a.srgb } else { b.srgb };
                        [
                            srgb_to_linear(c[0] as f32 / 255.0),
                            srgb_to_linear(c[1] as f32 / 255.0),
                            srgb_to_linear(c[2] as f32 / 255.0),
                        ]
                    }
                    GradientInterp::LinearRgb => {
                        let al = [
                            srgb_to_linear(a.srgb[0] as f32 / 255.0),
                            srgb_to_linear(a.srgb[1] as f32 / 255.0),
                            srgb_to_linear(a.srgb[2] as f32 / 255.0),
                        ];
                        let bl = [
                            srgb_to_linear(b.srgb[0] as f32 / 255.0),
                            srgb_to_linear(b.srgb[1] as f32 / 255.0),
                            srgb_to_linear(b.srgb[2] as f32 / 255.0),
                        ];
                        [
                            al[0] + (bl[0] - al[0]) * frac,
                            al[1] + (bl[1] - al[1]) * frac,
                            al[2] + (bl[2] - al[2]) * frac,
                        ]
                    }
                    GradientInterp::OkLab => {
                        let oa = srgb_to_oklab(
                            a.srgb[0] as f32 / 255.0,
                            a.srgb[1] as f32 / 255.0,
                            a.srgb[2] as f32 / 255.0,
                        );
                        let ob = srgb_to_oklab(
                            b.srgb[0] as f32 / 255.0,
                            b.srgb[1] as f32 / 255.0,
                            b.srgb[2] as f32 / 255.0,
                        );
                        let om = [
                            oa[0] + (ob[0] - oa[0]) * frac,
                            oa[1] + (ob[1] - oa[1]) * frac,
                            oa[2] + (ob[2] - oa[2]) * frac,
                        ];
                        let s = oklab_to_srgb(om[0], om[1], om[2]);
                        [srgb_to_linear(s[0]), srgb_to_linear(s[1]), srgb_to_linear(s[2])]
                    }
                }
            };
            lut.push(rgb_lin);
        }
        Self { lut_linear: lut }
    }

    #[inline]
    pub fn sample_linear(&self, t: f32) -> [f32; 3] {
        let tc = t.clamp(0.0, 1.0) * 1023.0;
        let i0 = (tc.floor() as usize).min(1023);
        let i1 = (i0 + 1).min(1023);
        let f = tc - i0 as f32;
        let a = self.lut_linear[i0];
        let b = self.lut_linear[i1];
        [
            a[0] + (b[0] - a[0]) * f,
            a[1] + (b[1] - a[1]) * f,
            a[2] + (b[2] - a[2]) * f,
        ]
    }
}

// ---------------------------------------------------------------------------
// Separable Normalized Gaussian Convolution (Scalar f32 & Linear RGB [f32; 3])
// ---------------------------------------------------------------------------

fn build_gaussian_kernel(sigma: f32) -> Vec<f32> {
    let s = sigma.clamp(0.15, 64.0);
    let r = (s * 3.0).ceil().clamp(1.0, 96.0) as usize;
    let mut k = vec![0.0f32; r + 1];
    let inv2s2 = 1.0 / (2.0 * s * s);
    let mut sum = 1.0f32;
    k[0] = 1.0;
    for i in 1..=r {
        let w = (-(i as f32 * i as f32) * inv2s2).exp();
        k[i] = w;
        sum += 2.0 * w;
    }
    let inv = 1.0 / sum.max(1e-6);
    for v in &mut k {
        *v *= inv;
    }
    k
}

pub fn separable_gaussian_f32(src: &[f32], w: u32, h: u32, sigma: f32) -> Vec<f32> {
    if sigma < 0.2 || w == 0 || h == 0 || src.len() != (w as usize) * (h as usize) {
        return src.to_vec();
    }
    let k = build_gaussian_kernel(sigma);
    let r = (k.len() - 1) as i32;
    let wi = w as usize;
    let hi = h as usize;
    let mut tmp = vec![0.0f32; src.len()];
    let mut out = vec![0.0f32; src.len()];

    tmp.par_chunks_exact_mut(wi)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let srow = &src[y * wi..(y + 1) * wi];
            for x in 0..wi {
                let mut acc = srow[x] * k[0];
                for d in 1..=r {
                    let xl = (x as i32 - d).clamp(0, wi as i32 - 1) as usize;
                    let xr = (x as i32 + d).clamp(0, wi as i32 - 1) as usize;
                    acc += (srow[xl] + srow[xr]) * k[d as usize];
                }
                dst_row[x] = acc;
            }
        });

    out.par_chunks_exact_mut(wi)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let yi = y as i32;
            for x in 0..wi {
                let mut acc = tmp[y * wi + x] * k[0];
                for d in 1..=r {
                    let yu = (yi - d).clamp(0, hi as i32 - 1) as usize;
                    let yd = (yi + d).clamp(0, hi as i32 - 1) as usize;
                    acc += (tmp[yu * wi + x] + tmp[yd * wi + x]) * k[d as usize];
                }
                dst_row[x] = acc;
            }
        });

    out
}

pub fn separable_gaussian_rgb(src: &[[f32; 3]], w: u32, h: u32, sigma: f32) -> Vec<[f32; 3]> {
    if sigma < 0.2 || w == 0 || h == 0 || src.len() != (w as usize) * (h as usize) {
        return src.to_vec();
    }
    // For larger sigmas (> 2.5 px), downsample 2x, blur with sigma/2, and bilinearly upsample (fast pyramid!)
    if sigma > 2.5 && w >= 16 && h >= 16 {
        let hw = (w / 2).max(1);
        let hh = (h / 2).max(1);
        let mut small = vec![[0.0f32; 3]; (hw as usize) * (hh as usize)];
        small.par_chunks_exact_mut(hw as usize).enumerate().for_each(|(y, row)| {
            let sy0 = (y * 2).min(h as usize - 1);
            let sy1 = (sy0 + 1).min(h as usize - 1);
            for x in 0..hw as usize {
                let sx0 = (x * 2).min(w as usize - 1);
                let sx1 = (sx0 + 1).min(w as usize - 1);
                let c00 = src[sy0 * w as usize + sx0];
                let c10 = src[sy0 * w as usize + sx1];
                let c01 = src[sy1 * w as usize + sx0];
                let c11 = src[sy1 * w as usize + sx1];
                row[x] = [
                    0.25 * (c00[0] + c10[0] + c01[0] + c11[0]),
                    0.25 * (c00[1] + c10[1] + c01[1] + c11[1]),
                    0.25 * (c00[2] + c10[2] + c01[2] + c11[2]),
                ];
            }
        });
        let blurred_small = separable_gaussian_rgb(&small, hw, hh, sigma * 0.5);
        let mut up = vec![[0.0f32; 3]; (w as usize) * (h as usize)];
        up.par_chunks_exact_mut(w as usize).enumerate().for_each(|(y, row)| {
            let fy = ((y as f32 + 0.5) * 0.5 - 0.5).clamp(0.0, (hh - 1) as f32);
            let y0 = (fy.floor() as usize).min(hh as usize - 1);
            let y1 = (y0 + 1).min(hh as usize - 1);
            let wy = fy - y0 as f32;
            for x in 0..w as usize {
                let fx = ((x as f32 + 0.5) * 0.5 - 0.5).clamp(0.0, (hw - 1) as f32);
                let x0 = (fx.floor() as usize).min(hw as usize - 1);
                let x1 = (x0 + 1).min(hw as usize - 1);
                let wx = fx - x0 as f32;
                let c00 = blurred_small[y0 * hw as usize + x0];
                let c10 = blurred_small[y0 * hw as usize + x1];
                let c01 = blurred_small[y1 * hw as usize + x0];
                let c11 = blurred_small[y1 * hw as usize + x1];
                let mut out_c = [0.0f32; 3];
                for ch in 0..3 {
                    let top = c00[ch] * (1.0 - wx) + c10[ch] * wx;
                    let bot = c01[ch] * (1.0 - wx) + c11[ch] * wx;
                    out_c[ch] = top * (1.0 - wy) + bot * wy;
                }
                row[x] = out_c;
            }
        });
        return up;
    }

    let k = build_gaussian_kernel(sigma);
    let r = (k.len() - 1) as i32;
    let wi = w as usize;
    let hi = h as usize;
    let mut tmp = vec![[0.0f32; 3]; src.len()];
    let mut out = vec![[0.0f32; 3]; src.len()];

    let ru = r as usize;
    tmp.par_chunks_exact_mut(wi)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let srow = &src[y * wi..(y + 1) * wi];
            let k0 = k[0];
            let mid_end = wi.saturating_sub(ru);
            for x in 0..ru.min(wi) {
                let mut a0 = srow[x][0] * k0;
                let mut a1 = srow[x][1] * k0;
                let mut a2 = srow[x][2] * k0;
                for d in 1..=ru {
                    let xl = x.saturating_sub(d);
                    let xr = (x + d).min(wi - 1);
                    let wgt = k[d];
                    a0 += (srow[xl][0] + srow[xr][0]) * wgt;
                    a1 += (srow[xl][1] + srow[xr][1]) * wgt;
                    a2 += (srow[xl][2] + srow[xr][2]) * wgt;
                }
                dst_row[x] = [a0, a1, a2];
            }
            for x in ru..mid_end {
                let mut a0 = srow[x][0] * k0;
                let mut a1 = srow[x][1] * k0;
                let mut a2 = srow[x][2] * k0;
                for d in 1..=ru {
                    let wgt = k[d];
                    a0 += (srow[x - d][0] + srow[x + d][0]) * wgt;
                    a1 += (srow[x - d][1] + srow[x + d][1]) * wgt;
                    a2 += (srow[x - d][2] + srow[x + d][2]) * wgt;
                }
                dst_row[x] = [a0, a1, a2];
            }
            for x in mid_end.max(ru.min(wi))..wi {
                let mut a0 = srow[x][0] * k0;
                let mut a1 = srow[x][1] * k0;
                let mut a2 = srow[x][2] * k0;
                for d in 1..=ru {
                    let xl = x.saturating_sub(d);
                    let xr = (x + d).min(wi - 1);
                    let wgt = k[d];
                    a0 += (srow[xl][0] + srow[xr][0]) * wgt;
                    a1 += (srow[xl][1] + srow[xr][1]) * wgt;
                    a2 += (srow[xl][2] + srow[xr][2]) * wgt;
                }
                dst_row[x] = [a0, a1, a2];
            }
        });

    out.par_chunks_exact_mut(wi)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let yi = y as i32;
            let k0 = k[0];
            let crow = &tmp[y * wi..(y + 1) * wi];
            for x in 0..wi {
                let c0 = crow[x];
                dst_row[x] = [c0[0] * k0, c0[1] * k0, c0[2] * k0];
            }
            for d in 1..=r {
                let yu = (yi - d).clamp(0, hi as i32 - 1) as usize;
                let yd = (yi + d).clamp(0, hi as i32 - 1) as usize;
                let wgt = k[d as usize];
                let row_u = &tmp[yu * wi..(yu + 1) * wi];
                let row_d = &tmp[yd * wi..(yd + 1) * wi];
                for x in 0..wi {
                    let cu = row_u[x];
                    let cd = row_d[x];
                    dst_row[x][0] += (cu[0] + cd[0]) * wgt;
                    dst_row[x][1] += (cu[1] + cd[1]) * wgt;
                    dst_row[x][2] += (cu[2] + cd[2]) * wgt;
                }
            }
        });

    out
}

// ---------------------------------------------------------------------------
// Shared Guide Signal Extractor (Luma / Linear / Channels / Edge + Levels + Blur)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideSource {
    Luma709,
    LumaLinear,
    Red,
    Green,
    Blue,
    MaxRgb,
    EdgeMag,
    Alpha,
}

impl Default for GuideSource {
    fn default() -> Self {
        GuideSource::Luma709
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuideSettings {
    pub source: GuideSource,
    pub black: f32,
    pub white: f32,
    pub gamma: f32,
    pub blur_px: f32,
    pub invert: bool,
    pub edge_mix: f32,
}

impl Default for GuideSettings {
    fn default() -> Self {
        Self {
            source: GuideSource::Luma709,
            black: 0.04,
            white: 0.85,
            gamma: 1.0,
            blur_px: 0.8,
            invert: false,
            edge_mix: 0.0,
        }
    }
}

impl GuideSettings {
    pub fn validated(&self) -> Self {
        let mut s = self.clone();
        s.black = sanitize_f32(s.black, 0.04, 0.0, 0.98);
        s.white = sanitize_f32(s.white, 0.85, (s.black + 0.01).min(1.0), 1.0);
        s.gamma = sanitize_f32(s.gamma, 1.0, 0.2, 4.0);
        s.blur_px = sanitize_f32(s.blur_px, 0.8, 0.0, 24.0);
        s.edge_mix = sanitize_f32(s.edge_mix, 0.0, 0.0, 1.0);
        s
    }
}

/// Extract scalar guide plane [0..1] + Sobel edge magnitude plane [0..1], premultiplied by alpha when requested.
pub fn extract_guide_and_edges(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    cfg: &GuideSettings,
    length_scale: f32,
    premultiply_alpha: bool,
) -> (Vec<f32>, Vec<f32>) {
    let n = (w as usize) * (h as usize);
    let mut raw = vec![0.0f32; n];
    raw.par_iter_mut().enumerate().for_each(|(i, dst)| {
        let o = i * 4;
        let r = src_rgba[o] as f32 / 255.0;
        let g = src_rgba[o + 1] as f32 / 255.0;
        let b = src_rgba[o + 2] as f32 / 255.0;
        let a = src_rgba[o + 3] as f32 / 255.0;
        let base = match cfg.source {
            GuideSource::Luma709 | GuideSource::EdgeMag => luma_rec709(r, g, b),
            GuideSource::LumaLinear => luma_linear(srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b)),
            GuideSource::Red => r,
            GuideSource::Green => g,
            GuideSource::Blue => b,
            GuideSource::MaxRgb => r.max(g).max(b),
            GuideSource::Alpha => a,
        };
        *dst = if premultiply_alpha && cfg.source != GuideSource::Alpha {
            base * a
        } else {
            base
        };
    });

    // Remap black/white levels + gamma + invert
    let inv_span = 1.0 / (cfg.white - cfg.black).max(1e-4);
    let inv_gamma = 1.0 / cfg.gamma.clamp(0.2, 4.0);
    raw.par_iter_mut().for_each(|v| {
        let mut t = ((*v - cfg.black) * inv_span).clamp(0.0, 1.0).powf(inv_gamma);
        if cfg.invert {
            t = 1.0 - t;
        }
        *v = t;
    });

    // Optional Gaussian guide smoothing (reduces phase folding noise cleanly)
    let smooth_sigma = cfg.blur_px * length_scale;
    let smoothed = if smooth_sigma >= 0.25 {
        separable_gaussian_f32(&raw, w, h, smooth_sigma)
    } else {
        raw
    };

    // Sobel edge magnitude plane (used for edge_mix, EdgeMag guide source, and stipple_edge_mix)
    let wi = w as i32;
    let hi = h as i32;
    let mut edges = vec![0.0f32; n];
    edges.par_chunks_exact_mut(w as usize).enumerate().for_each(|(y, erow)| {
        let yi = y as i32;
        let at = |xx: i32, yy: i32| -> f32 {
            smoothed[(yy.clamp(0, hi - 1) as usize) * w as usize + (xx.clamp(0, wi - 1) as usize)]
        };
        for x in 0..wi {
            let gx = -at(x - 1, yi - 1) - 2.0 * at(x - 1, yi) - at(x - 1, yi + 1)
                + at(x + 1, yi - 1) + 2.0 * at(x + 1, yi) + at(x + 1, yi + 1);
            let gy = -at(x - 1, yi - 1) - 2.0 * at(x, yi - 1) - at(x + 1, yi - 1)
                + at(x - 1, yi + 1) + 2.0 * at(x, yi + 1) + at(x + 1, yi + 1);
            erow[x as usize] = (gx.hypot(gy) * 0.5).clamp(0.0, 1.0);
        }
    });

    let guide = if cfg.source == GuideSource::EdgeMag {
        edges.clone()
    } else if cfg.edge_mix > 0.005 {
        let em = cfg.edge_mix.clamp(0.0, 1.0);
        smoothed
            .par_iter()
            .zip(edges.par_iter())
            .map(|(&g, &e)| (g * (1.0 - em) + e * em).clamp(0.0, 1.0))
            .collect()
    } else {
        smoothed
    };

    (guide, edges)
}

// ---------------------------------------------------------------------------
// Shared Linear-Light Multi-Scale Glow + Exposure + Tone Mapping + Alpha Policy
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThresholdMode {
    MaxChannel,
    Luma,
    Unthresholded,
}

impl Default for ThresholdMode {
    fn default() -> Self {
        ThresholdMode::MaxChannel
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToneMapMode {
    PeakPreserving,
    Shoulder,
    LegacyClip,
}

impl Default for ToneMapMode {
    fn default() -> Self {
        ToneMapMode::PeakPreserving
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlphaPolicy {
    OpaqueCanvas,
    Preserve,
    ExpandedGlow,
}

impl Default for AlphaPolicy {
    fn default() -> Self {
        AlphaPolicy::OpaqueCanvas
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlowSettings {
    pub enabled: bool,
    pub threshold_mode: ThresholdMode,
    pub threshold: f32,
    pub knee: f32,
    pub strength: f32,
    pub near_radius_px: f32,
    pub medium_radius_px: f32,
    pub wide_radius_px: f32,
    pub near_weight: f32,
    pub medium_weight: f32,
    pub wide_weight: f32,
    pub exposure_ev: f32,
    pub tonemap: ToneMapMode,
    pub tint: [u8; 3],
}

impl Default for GlowSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold_mode: ThresholdMode::MaxChannel,
            threshold: 0.20,
            knee: 0.15,
            strength: 1.20,
            near_radius_px: 2.0,
            medium_radius_px: 6.0,
            wide_radius_px: 18.0,
            near_weight: 0.60,
            medium_weight: 0.30,
            wide_weight: 0.10,
            exposure_ev: 0.0,
            tonemap: ToneMapMode::PeakPreserving,
            tint: [255, 255, 255],
        }
    }
}

impl GlowSettings {
    pub fn validated(&self) -> Self {
        let mut g = self.clone();
        g.threshold = sanitize_f32(g.threshold, 0.20, 0.0, 8.0);
        g.knee = sanitize_f32(g.knee, 0.15, 0.0, 4.0);
        g.strength = sanitize_f32(g.strength, 1.20, 0.0, 8.0);
        g.near_radius_px = sanitize_f32(g.near_radius_px, 2.0, 0.5, 64.0);
        g.medium_radius_px = sanitize_f32(g.medium_radius_px, 6.0, 0.5, 64.0);
        g.wide_radius_px = sanitize_f32(g.wide_radius_px, 18.0, 0.5, 64.0);
        g.near_weight = sanitize_f32(g.near_weight, 0.60, 0.0, 10.0);
        g.medium_weight = sanitize_f32(g.medium_weight, 0.30, 0.0, 10.0);
        g.wide_weight = sanitize_f32(g.wide_weight, 0.10, 0.0, 10.0);
        g.exposure_ev = sanitize_f32(g.exposure_ev, 0.0, -6.0, 6.0);
        g
    }
}

/// Extract bright energy using soft-knee curve (§6.1) and compute multi-scale Gaussian glow buffer.
pub fn compute_multiscale_glow(
    emission_lin: &[[f32; 3]],
    w: u32,
    h: u32,
    cfg: &GlowSettings,
    length_scale: f32,
) -> Vec<[f32; 3]> {
    if !cfg.enabled || cfg.strength <= 1e-4 {
        return vec![[0.0; 3]; emission_lin.len()];
    }
    let bright: Vec<[f32; 3]> = emission_lin
        .par_iter()
        .map(|&e| {
            let b = match cfg.threshold_mode {
                ThresholdMode::MaxChannel => e[0].max(e[1]).max(e[2]),
                ThresholdMode::Luma => luma_linear(e[0], e[1], e[2]),
                ThresholdMode::Unthresholded => return e,
            };
            let contrib = if cfg.knee <= 1e-5 {
                (b - cfg.threshold).max(0.0)
            } else {
                let k = cfg.knee.max(1e-5);
                let s = (b - cfg.threshold + k).clamp(0.0, 2.0 * k);
                (b - cfg.threshold).max(s * s / (4.0 * k)).max(0.0)
            };
            let scale = (contrib / b.max(1e-6)).clamp(0.0, 1.0);
            [e[0] * scale, e[1] * scale, e[2] * scale]
        })
        .collect();

    let w_sum = (cfg.near_weight + cfg.medium_weight + cfg.wide_weight).max(1e-6);
    let wn = cfg.near_weight / w_sum;
    let wm = cfg.medium_weight / w_sum;
    let ww = cfg.wide_weight / w_sum;

    let g_near = if wn > 1e-4 {
        Some(separable_gaussian_rgb(&bright, w, h, cfg.near_radius_px * length_scale))
    } else {
        None
    };
    let g_med = if wm > 1e-4 {
        Some(separable_gaussian_rgb(&bright, w, h, cfg.medium_radius_px * length_scale))
    } else {
        None
    };
    let g_wide = if ww > 1e-4 {
        Some(separable_gaussian_rgb(&bright, w, h, cfg.wide_radius_px * length_scale))
    } else {
        None
    };

    let tint = [
        srgb_to_linear(cfg.tint[0] as f32 / 255.0),
        srgb_to_linear(cfg.tint[1] as f32 / 255.0),
        srgb_to_linear(cfg.tint[2] as f32 / 255.0),
    ];

    let mut glow = vec![[0.0f32; 3]; emission_lin.len()];
    glow.par_iter_mut().enumerate().for_each(|(i, dst)| {
        let mut acc = [0.0f32; 3];
        if let Some(ref gn) = g_near {
            acc[0] += gn[i][0] * wn;
            acc[1] += gn[i][1] * wn;
            acc[2] += gn[i][2] * wn;
        }
        if let Some(ref gm) = g_med {
            acc[0] += gm[i][0] * wm;
            acc[1] += gm[i][1] * wm;
            acc[2] += gm[i][2] * wm;
        }
        if let Some(ref gw) = g_wide {
            acc[0] += gw[i][0] * ww;
            acc[1] += gw[i][1] * ww;
            acc[2] += gw[i][2] * ww;
        }
        dst[0] = acc[0] * tint[0];
        dst[1] = acc[1] * tint[1];
        dst[2] = acc[2] * tint[2];
    });
    glow
}

#[inline]
fn tonemap_linear_gain(e: [f32; 3], gain: f32, mode: ToneMapMode) -> [f32; 3] {
    let r = (e[0] * gain).max(0.0);
    let g = (e[1] * gain).max(0.0);
    let b = (e[2] * gain).max(0.0);
    match mode {
        ToneMapMode::LegacyClip => [r.min(1.0), g.min(1.0), b.min(1.0)],
        ToneMapMode::PeakPreserving => {
            let m = r.max(g).max(b);
            if m <= 1e-6 {
                [0.0; 3]
            } else {
                let s = 1.0 / (1.0 + m);
                [r * s, g * s, b * s]
            }
        }
        ToneMapMode::Shoulder => {
            // Photographic soft shoulder: preserves 0..0.80 1:1 (exact midtones/blacks),
            // smoothly compresses highlights above 0.80 without harsh channel clipping.
            let knee = 0.80f32;
            let span = 1.0 - knee;
            let map = |x: f32| -> f32 {
                if x <= knee {
                    x
                } else {
                    let over = x - knee;
                    knee + span * (over / (span + over))
                }
            };
            [map(r), map(g), map(b)]
        }
    }
}

#[inline]
pub fn tonemap_linear(e: [f32; 3], ev: f32, mode: ToneMapMode) -> [f32; 3] {
    tonemap_linear_gain(e, 2.0f32.powf(ev), mode)
}

/// Encode linear HDR buffer + alpha policy into RGBA8 output (single sRGB transfer at boundary).
pub fn encode_linear_rgba(
    bg_lin: [f32; 3],
    emission_lin: &[[f32; 3]],
    glow_lin: &[[f32; 3]],
    src_alpha: &[u8],
    glow_strength: f32,
    ev: f32,
    tonemap: ToneMapMode,
    alpha_policy: AlphaPolicy,
    glow_only: bool,
) -> Vec<u8> {
    let n = emission_lin.len();
    let mut out = vec![0u8; n * 4];
    let gain = 2.0f32.powf(ev);
    const PIXELS_PER_CHUNK: usize = 4096;
    out.par_chunks_mut(PIXELS_PER_CHUNK * 4)
        .enumerate()
        .for_each(|(chunk_idx, chunk)| {
            let base = chunk_idx * PIXELS_PER_CHUNK;
            let count = chunk.len() / 4;
            for k in 0..count {
                let i = base + k;
                let o = k * 4;
                let sa_u8 = src_alpha[i];
                let sa = sa_u8 as f32 * (1.0 / 255.0);
                let e = emission_lin[i];
                let g = glow_lin[i];
                if alpha_policy == AlphaPolicy::Preserve && sa_u8 == 0 {
                    chunk[o] = 0;
                    chunk[o + 1] = 0;
                    chunk[o + 2] = 0;
                    chunk[o + 3] = 0;
                    continue;
                }
                let lin = if glow_only {
                    [g[0] * glow_strength, g[1] * glow_strength, g[2] * glow_strength]
                } else {
                    let mut bg = bg_lin;
                    if alpha_policy == AlphaPolicy::Preserve {
                        bg[0] *= sa;
                        bg[1] *= sa;
                        bg[2] *= sa;
                    }
                    [
                        bg[0] + e[0] + g[0] * glow_strength,
                        bg[1] + e[1] + g[1] * glow_strength,
                        bg[2] + e[2] + g[2] * glow_strength,
                    ]
                };

                let out_a = match alpha_policy {
                    AlphaPolicy::OpaqueCanvas => 1.0,
                    AlphaPolicy::Preserve => sa,
                    AlphaPolicy::ExpandedGlow => {
                        let glow_a = (g[0].max(g[1]).max(g[2]) * glow_strength).clamp(0.0, 1.0);
                        let em_a = e[0].max(e[1]).max(e[2]).clamp(0.0, 1.0);
                        sa.max(em_a).max(glow_a).clamp(0.0, 1.0)
                    }
                };

                let mapped = tonemap_linear_gain(lin, gain, tonemap);
                chunk[o] = crate::color::linear_to_srgb_u8(mapped[0]);
                chunk[o + 1] = crate::color::linear_to_srgb_u8(mapped[1]);
                chunk[o + 2] = crate::color::linear_to_srgb_u8(mapped[2]);
                chunk[o + 3] = (out_a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
        });
    out
}

/// Standalone linear-light Bloom filter on RGBA8 input (shared engine for Bloom layer & CRT glow!).
pub fn render_standalone_bloom(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    cfg: &GlowSettings,
    length_scale: f32,
    alpha_policy: AlphaPolicy,
    glow_only: bool,
) -> Vec<u8> {
    let cfg = cfg.validated();
    if !glow_only && (!cfg.enabled || cfg.strength <= 1e-4) && cfg.exposure_ev.abs() <= 1e-4 {
        return src_rgba.to_vec();
    }
    let n = (w as usize) * (h as usize);
    let mut lin_straight = vec![[0.0f32; 3]; n];
    let mut alpha = vec![255u8; n];
    let opaque_policy = alpha_policy == AlphaPolicy::OpaqueCanvas;

    lin_straight
        .par_iter_mut()
        .zip(alpha.par_iter_mut())
        .enumerate()
        .for_each(|(i, (dst, a_dst))| {
            let o = i * 4;
            *a_dst = src_rgba[o + 3];
            *dst = [
                crate::color::srgb_u8_to_linear(src_rgba[o]),
                crate::color::srgb_u8_to_linear(src_rgba[o + 1]),
                crate::color::srgb_u8_to_linear(src_rgba[o + 2]),
            ];
        });

    let has_transparency = !opaque_policy && alpha.par_iter().any(|&a| a < 255);
    let glow = if has_transparency {
        let lin_premul: Vec<[f32; 3]> = lin_straight
            .par_iter()
            .zip(alpha.par_iter())
            .map(|(&rgb, &a)| {
                let af = a as f32 * (1.0 / 255.0);
                [rgb[0] * af, rgb[1] * af, rgb[2] * af]
            })
            .collect();
        compute_multiscale_glow(&lin_premul, w, h, &cfg, length_scale)
    } else {
        compute_multiscale_glow(&lin_straight, w, h, &cfg, length_scale)
    };
    encode_linear_rgba(
        [0.0; 3],
        &lin_straight,
        &glow,
        &alpha,
        cfg.strength,
        cfg.exposure_ev,
        cfg.tonemap,
        alpha_policy,
        glow_only,
    )
}

/// Alpha-aware premultiplied separable Gaussian blur for RGBA8 (prevents dark halos at alpha edges).
pub fn separable_gaussian_rgba_premul(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    sigma_x: f32,
    sigma_y: f32,
) -> Vec<u8> {
    let sx = sigma_x.clamp(0.0, 64.0);
    let sy = sigma_y.clamp(0.0, 64.0);
    if (sx < 0.2 && sy < 0.2) || w == 0 || h == 0 {
        return src_rgba.to_vec();
    }
    let n = (w as usize) * (h as usize);
    let mut r_p = vec![0.0f32; n];
    let mut g_p = vec![0.0f32; n];
    let mut b_p = vec![0.0f32; n];
    let mut a_p = vec![0.0f32; n];
    r_p.par_iter_mut()
        .zip(g_p.par_iter_mut())
        .zip(b_p.par_iter_mut())
        .zip(a_p.par_iter_mut())
        .enumerate()
        .for_each(|(i, (((rp, gp), bp), ap))| {
            let o = i * 4;
            let a = src_rgba[o + 3] as f32 * (1.0 / 255.0);
            *ap = a;
            *rp = crate::color::srgb_u8_to_linear(src_rgba[o]) * a;
            *gp = crate::color::srgb_u8_to_linear(src_rgba[o + 1]) * a;
            *bp = crate::color::srgb_u8_to_linear(src_rgba[o + 2]) * a;
        });

    let blur_axis = |plane: &[f32], kx: &[f32], ky: &[f32]| -> Vec<f32> {
        let wi = w as usize;
        let hi = h as usize;
        let rx = (kx.len() - 1) as i32;
        let ry = (ky.len() - 1) as i32;
        let mut tmp = vec![0.0f32; n];
        if rx > 0 {
            tmp.par_chunks_exact_mut(wi).enumerate().for_each(|(y, dst)| {
                let srow = &plane[y * wi..(y + 1) * wi];
                for x in 0..wi {
                    let mut acc = srow[x] * kx[0];
                    for d in 1..=rx {
                        let xl = (x as i32 - d).clamp(0, wi as i32 - 1) as usize;
                        let xr = (x as i32 + d).clamp(0, wi as i32 - 1) as usize;
                        acc += (srow[xl] + srow[xr]) * kx[d as usize];
                    }
                    dst[x] = acc;
                }
            });
        } else {
            tmp.copy_from_slice(plane);
        }
        if ry == 0 {
            return tmp;
        }
        let mut out = vec![0.0f32; n];
        out.par_chunks_exact_mut(wi).enumerate().for_each(|(y, dst)| {
            let yi = y as i32;
            let k0 = ky[0];
            let crow = &tmp[y * wi..(y + 1) * wi];
            for x in 0..wi {
                dst[x] = crow[x] * k0;
            }
            for d in 1..=ry {
                let yu = (yi - d).clamp(0, hi as i32 - 1) as usize;
                let yd = (yi + d).clamp(0, hi as i32 - 1) as usize;
                let wgt = ky[d as usize];
                let ru = &tmp[yu * wi..(yu + 1) * wi];
                let rd = &tmp[yd * wi..(yd + 1) * wi];
                for x in 0..wi {
                    dst[x] += (ru[x] + rd[x]) * wgt;
                }
            }
        });
        out
    };

    let kx = if sx >= 0.2 { build_gaussian_kernel(sx) } else { vec![1.0] };
    let ky = if sy >= 0.2 { build_gaussian_kernel(sy) } else { vec![1.0] };
    let r_b = blur_axis(&r_p, &kx, &ky);
    let g_b = blur_axis(&g_p, &kx, &ky);
    let b_b = blur_axis(&b_p, &kx, &ky);
    let a_b = blur_axis(&a_p, &kx, &ky);

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
        let a = a_b[i].clamp(0.0, 1.0);
        if a <= 1e-4 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            px[3] = 0;
        } else {
            let inv = 1.0 / a;
            px[0] = crate::color::linear_to_srgb_u8(r_b[i] * inv);
            px[1] = crate::color::linear_to_srgb_u8(g_b[i] * inv);
            px[2] = crate::color::linear_to_srgb_u8(b_b[i] * inv);
            px[3] = (a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
    });
    out
}

/// Catmull-Rom bicubic RGBA sampler with explicit border policy.
#[inline]
fn cubic_weight(t: f32) -> f32 {
    let x = t.abs();
    if x < 1.0 {
        1.5 * x * x * x - 2.5 * x * x + 1.0
    } else if x < 2.0 {
        -0.5 * x * x * x + 2.5 * x * x - 4.0 * x + 2.0
    } else {
        0.0
    }
}

pub fn sample_rgba_bicubic(src: &[u8], w: u32, h: u32, x: f32, y: f32, mode: BorderMode) -> [f32; 4] {
    let xi = x.floor();
    let yi = y.floor();
    let fx = x - xi;
    let fy = y - yi;
    let mut acc = [0.0f32; 4];
    let mut wsum = 0.0f32;
    for j in -1..=2 {
        let wy = cubic_weight(fy - j as f32);
        for i in -1..=2 {
            let wx = cubic_weight(fx - i as f32);
            let wgt = wx * wy;
            let c = sample_rgba_nearest(src, w, h, xi + i as f32, yi + j as f32, mode);
            for ch in 0..4 {
                acc[ch] += c[ch] * wgt;
            }
            wsum += wgt;
        }
    }
    let inv = if wsum.abs() > 1e-6 { 1.0 / wsum } else { 1.0 };
    [
        (acc[0] * inv).clamp(0.0, 1.0),
        (acc[1] * inv).clamp(0.0, 1.0),
        (acc[2] * inv).clamp(0.0, 1.0),
        (acc[3] * inv).clamp(0.0, 1.0),
    ]
}

// ---------------------------------------------------------------------------
// Shared Per-Layer Mask Primitive (Audit §3.2)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerMaskMode {
    None,
    LumaRange,
    Ellipse,
    Rectangle,
}

impl Default for LayerMaskMode {
    fn default() -> Self {
        LayerMaskMode::None
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayerMask {
    pub mode: LayerMaskMode,
    pub invert: bool,
    pub low: f32,
    pub high: f32,
    pub feather: f32,
    pub cx: f32,
    pub cy: f32,
    pub rx: f32,
    pub ry: f32,
}

impl Default for LayerMask {
    fn default() -> Self {
        Self {
            mode: LayerMaskMode::None,
            invert: false,
            low: 0.15,
            high: 0.90,
            feather: 0.12,
            cx: 0.5,
            cy: 0.5,
            rx: 0.35,
            ry: 0.35,
        }
    }
}

impl LayerMask {
    pub fn is_active(&self) -> bool {
        self.mode != LayerMaskMode::None
    }

    pub fn compute_plane(&self, src_rgba: &[u8], w: u32, h: u32) -> Vec<f32> {
        let n = (w as usize) * (h as usize);
        if self.mode == LayerMaskMode::None {
            return vec![1.0f32; n];
        }
        let fw = w.max(1) as f32;
        let fh = h.max(1) as f32;
        let feather = self.feather.clamp(0.005, 0.5);
        let lo = self.low.min(self.high).clamp(0.0, 1.0);
        let hi = self.low.max(self.high).clamp(0.0, 1.0);
        let rx = self.rx.clamp(0.02, 1.5);
        let ry = self.ry.clamp(0.02, 1.5);

        let mut plane = vec![1.0f32; n];
        plane.par_chunks_exact_mut(w as usize).enumerate().for_each(|(y, row)| {
            let ny = (y as f32 + 0.5) / fh;
            for x in 0..w as usize {
                let nx = (x as f32 + 0.5) / fw;
                let mut m = match self.mode {
                    LayerMaskMode::None => 1.0,
                    LayerMaskMode::LumaRange => {
                        let o = (y * w as usize + x) * 4;
                        let l = luma_rec709(
                            src_rgba[o] as f32 / 255.0,
                            src_rgba[o + 1] as f32 / 255.0,
                            src_rgba[o + 2] as f32 / 255.0,
                        );
                        let in_lo = smoothstep(lo - feather, lo + feather, l);
                        let in_hi = 1.0 - smoothstep(hi - feather, hi + feather, l);
                        (in_lo * in_hi).clamp(0.0, 1.0)
                    }
                    LayerMaskMode::Ellipse => {
                        let dx = (nx - self.cx) / rx;
                        let dy = (ny - self.cy) / ry;
                        let d = dx.hypot(dy);
                        1.0 - smoothstep(1.0 - feather, 1.0 + feather, d)
                    }
                    LayerMaskMode::Rectangle => {
                        let dx = (nx - self.cx).abs() / rx;
                        let dy = (ny - self.cy).abs() / ry;
                        let d = dx.max(dy);
                        1.0 - smoothstep(1.0 - feather, 1.0 + feather, d)
                    }
                };
                if self.invert {
                    m = 1.0 - m;
                }
                row[x] = m;
            }
        });
        plane
    }
}
