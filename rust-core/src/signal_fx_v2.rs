//! Upgraded V2 Signal, Analog, Generative & Temporal FX Engines
//! Implements Audit §§6.8–6.9, §§7.2–7.10, and §8.12 cleanly using shared `render_core`
//! linear-light glow, gradients, Gaussian blur, borders, and per-layer `LayerTemporalState`.

use crate::color::{linear_to_srgb_u8, luma_rec709, srgb_u8_to_linear};
use crate::krita::krita_noise_2d;
use crate::palette::CompiledPalette;
use crate::render_core::{
    floral_spectral_stops, linear_to_srgb, parse_seed_u64, render_standalone_bloom,
    sample_rgba_bilinear, sample_rgba_nearest, separable_gaussian_f32, separable_gaussian_rgb,
    smooth_value_noise_2d, smoothstep, AlphaPolicy, BorderMode, CompiledGradient, GlowSettings,
    GradientInterp, GradientStop, RenderContext, ThresholdMode, ToneMapMode,
};
use crate::signal_fx::LayerTemporalState;
use rayon::prelude::*;
use std::collections::HashMap;
use std::f32::consts::{PI, TAU};

#[inline]
fn p_f32(nums: &HashMap<String, f32>, key: &str, def: f32) -> f32 {
    nums.get(key).copied().filter(|v| v.is_finite()).unwrap_or(def)
}

#[inline]
fn p_f32_alias(nums: &HashMap<String, f32>, primary: &str, alias: &str, def: f32) -> f32 {
    nums.get(primary)
        .or_else(|| nums.get(alias))
        .copied()
        .filter(|v| v.is_finite())
        .unwrap_or(def)
}

#[inline]
fn sample_rgba_bilinear_premul(
    src: &[u8],
    w: u32,
    h: u32,
    x: f32,
    y: f32,
    mode: BorderMode,
) -> [f32; 4] {
    let x0 = x.floor();
    let y0 = y.floor();
    let fx = x - x0;
    let fy = y - y0;
    let c00 = sample_rgba_nearest(src, w, h, x0, y0, mode);
    let c10 = sample_rgba_nearest(src, w, h, x0 + 1.0, y0, mode);
    let c01 = sample_rgba_nearest(src, w, h, x0, y0 + 1.0, mode);
    let c11 = sample_rgba_nearest(src, w, h, x0 + 1.0, y0 + 1.0, mode);
    let mut out = [0.0f32; 4];
    for ch in 0..3 {
        let top = c00[ch] * c00[3] * (1.0 - fx) + c10[ch] * c10[3] * fx;
        let bot = c01[ch] * c01[3] * (1.0 - fx) + c11[ch] * c11[3] * fx;
        out[ch] = top * (1.0 - fy) + bot * fy;
    }
    let top_a = c00[3] * (1.0 - fx) + c10[3] * fx;
    let bot_a = c01[3] * (1.0 - fx) + c11[3] * fx;
    out[3] = top_a * (1.0 - fy) + bot_a * fy;
    if out[3] > 1e-4 {
        let inv = 1.0 / out[3];
        out[0] = (out[0] * inv).clamp(0.0, 1.0);
        out[1] = (out[1] * inv).clamp(0.0, 1.0);
        out[2] = (out[2] * inv).clamp(0.0, 1.0);
    } else {
        out = [0.0; 4];
    }
    out
}

#[inline]
fn p_str<'a>(strs: &'a HashMap<String, String>, key: &str, def: &'a str) -> &'a str {
    strs.get(key).map(|s| s.as_str()).unwrap_or(def)
}

#[inline]
fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let s = if max > 1e-6 { d / max } else { 0.0 };
    let h = if d <= 1e-6 {
        0.0
    } else if (max - r).abs() < 1e-6 {
        (((g - b) / d).rem_euclid(6.0)) / 6.0
    } else if (max - g).abs() < 1e-6 {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    (h, s, max)
}

#[inline]
fn palette_endpoints(palette: Option<&CompiledPalette>) -> ([u8; 3], [u8; 3]) {
    if let Some(p) = palette {
        if p.srgb_u8.len() >= 2 {
            let mut dark = p.srgb_u8[0];
            let mut light = p.srgb_u8[0];
            let mut min_l = 1e9f32;
            let mut max_l = -1e9f32;
            for &c in &p.srgb_u8 {
                let l = luma_rec709(c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0);
                if l < min_l { min_l = l; dark = c; }
                if l > max_l { max_l = l; light = c; }
            }
            return (dark, light);
        }
    }
    ([10, 12, 16], [238, 242, 246])
}

// ---------------------------------------------------------------------------
// 1. Standalone Linear-Light Bloom Glow (Audit §8.12)
// ---------------------------------------------------------------------------

pub fn fx_bloom_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
) -> Vec<u8> {
    let radius = p_f32(nums, "radius", 5.0).clamp(0.5, 48.0);
    let wide_w = p_f32(nums, "wide_weight", 0.20).clamp(0.0, 1.0);
    let near_w = (1.0 - wide_w) * 0.65;
    let med_w = (1.0 - wide_w) * 0.35;
    let threshold_mode = match p_str(strs, "threshold_mode", "max_channel") {
        "luma" => ThresholdMode::Luma,
        "unthresholded" => ThresholdMode::Unthresholded,
        _ => ThresholdMode::MaxChannel,
    };
    let tonemap = match p_str(strs, "tonemap", "shoulder") {
        "peak_preserving" => ToneMapMode::PeakPreserving,
        "legacy_clip" => ToneMapMode::LegacyClip,
        _ => ToneMapMode::Shoulder,
    };
    let alpha_policy = match p_str(strs, "alpha_policy", "preserve") {
        "opaque_canvas" => AlphaPolicy::OpaqueCanvas,
        "expanded_glow" => AlphaPolicy::ExpandedGlow,
        _ => AlphaPolicy::Preserve,
    };
    let glow_only = p_f32(nums, "glow_only", 0.0) >= 0.5;
    let cfg = GlowSettings {
        enabled: true,
        threshold_mode,
        threshold: p_f32(nums, "threshold", 0.55).clamp(0.0, 4.0),
        knee: p_f32(nums, "knee", 0.20).clamp(0.0, 2.0),
        strength: p_f32(nums, "intensity", 0.85).clamp(0.0, 6.0),
        near_radius_px: (radius * 0.55).max(0.5),
        medium_radius_px: (radius * 1.45).max(1.0),
        wide_radius_px: (radius * 3.4).min(64.0),
        near_weight: near_w,
        medium_weight: med_w,
        wide_weight: wide_w,
        exposure_ev: p_f32(nums, "exposure_ev", 0.0).clamp(-4.0, 4.0),
        tonemap,
        tint: [255, 255, 255],
    };
    render_standalone_bloom(src, w, h, &cfg, ctx.length_scale(true), alpha_policy, glow_only)
}

// ---------------------------------------------------------------------------
// 2. Rutt/Etra 3D Scanline Terrain (Audit §7.2)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct RuttSeg {
    x0: f32,
    y0: f32,
    z0: f32,
    x1: f32,
    y1: f32,
    z1: f32,
    col: [f32; 3],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RuttColorMode {
    SourceRgb,
    Gradient,
    Monochrome,
    SourceTint,
}

#[inline]
fn sample_src_vert_lerp(src: &[u8], wi: usize, y0: usize, y1: usize, wy: f32, x: usize) -> [f32; 4] {
    let inv255 = 1.0f32 / 255.0;
    let o0 = (y0 * wi + x) * 4;
    if y0 == y1 || wy <= 1e-6 {
        return [
            src[o0] as f32 * inv255,
            src[o0 + 1] as f32 * inv255,
            src[o0 + 2] as f32 * inv255,
            src[o0 + 3] as f32 * inv255,
        ];
    }
    let o1 = (y1 * wi + x) * 4;
    let iwy = 1.0 - wy;
    [
        (src[o0] as f32 * iwy + src[o1] as f32 * wy) * inv255,
        (src[o0 + 1] as f32 * iwy + src[o1 + 1] as f32 * wy) * inv255,
        (src[o0 + 2] as f32 * iwy + src[o1 + 2] as f32 * wy) * inv255,
        (src[o0 + 3] as f32 * iwy + src[o1 + 3] as f32 * wy) * inv255,
    ]
}

#[inline]
fn sample_src_horiz_lerp(src: &[u8], wi: usize, y: usize, x0: usize, x1: usize, wx: f32) -> [f32; 4] {
    let inv255 = 1.0f32 / 255.0;
    let o0 = (y * wi + x0) * 4;
    if x0 == x1 || wx <= 1e-6 {
        return [
            src[o0] as f32 * inv255,
            src[o0 + 1] as f32 * inv255,
            src[o0 + 2] as f32 * inv255,
            src[o0 + 3] as f32 * inv255,
        ];
    }
    let o1 = (y * wi + x1) * 4;
    let iwx = 1.0 - wx;
    [
        (src[o0] as f32 * iwx + src[o1] as f32 * wx) * inv255,
        (src[o0 + 1] as f32 * iwx + src[o1 + 1] as f32 * wx) * inv255,
        (src[o0 + 2] as f32 * iwx + src[o1 + 2] as f32 * wx) * inv255,
        (src[o0 + 3] as f32 * iwx + src[o1 + 3] as f32 * wx) * inv255,
    ]
}

#[inline]
fn rutt_pick_color(
    mode: RuttColorMode,
    grad_srgb: &[[f32; 3]],
    src_c: [f32; 4],
    l: f32,
) -> [f32; 3] {
    match mode {
        RuttColorMode::SourceRgb => [src_c[0], src_c[1], src_c[2]],
        RuttColorMode::Gradient => {
            let idx = (l.clamp(0.0, 1.0) * 255.0 + 0.5) as usize;
            grad_srgb[idx.min(255)]
        }
        RuttColorMode::Monochrome => {
            let b = (0.30 + 0.70 * l).clamp(0.0, 1.0);
            [0.24 * b, 0.94 * b, 0.90 * b]
        }
        RuttColorMode::SourceTint => {
            let boost = (0.35 + 0.75 * l).clamp(0.0, 1.15);
            [
                (src_c[0] * 0.72 + 0.20 * boost).clamp(0.0, 1.0),
                (src_c[1] * 0.76 + 0.34 * boost).clamp(0.0, 1.0),
                (src_c[2] * 0.78 + 0.36 * boost).clamp(0.0, 1.0),
            ]
        }
    }
}

fn rutt_raster_band<const ADDITIVE: bool, const USE_ZBUF: bool, const TRACK_ALPHA: bool>(
    segs: &[RuttSeg],
    bin: &[u32],
    wi: usize,
    band_y0: usize,
    band_y1: usize,
    r_in: f32,
    r_in2: f32,
    r_out: f32,
    r_out2: f32,
    inv_r_span: f32,
    band_rgb: &mut [[f32; 3]],
    band_a: &mut [f32],
    band_z: &mut [f32],
) {
    let wi_m1 = wi as i32 - 1;
    let by0_i = band_y0 as i32;
    let by1_i = band_y1 as i32;
    for &si in bin {
        let seg = segs[si as usize];
        let dx = seg.x1 - seg.x0;
        let dy = seg.y1 - seg.y0;
        let dz = seg.z1 - seg.z0;
        let steps = dx.abs().max(dy.abs()).ceil().max(1.0) as usize;
        let inv_steps = 1.0 / steps as f32;
        let col = seg.col;
        for s in 1..=steps {
            let t = s as f32 * inv_steps;
            let px = seg.x0 + dx * t;
            let py = seg.y0 + dy * t;
            let iy0 = ((py - r_out).ceil() as i32).max(by0_i);
            let iy1 = ((py + r_out).floor() as i32).min(by1_i);
            if iy0 > iy1 {
                continue;
            }
            let ix0 = ((px - r_out).ceil() as i32).max(0);
            let ix1 = ((px + r_out).floor() as i32).min(wi_m1);
            if ix0 > ix1 {
                continue;
            }
            let pz = if USE_ZBUF { seg.z0 + dz * t } else { 0.0 };
            for iy in iy0..=iy1 {
                let ddy = iy as f32 - py;
                let ddy2 = ddy * ddy;
                let row_off = (iy as usize - band_y0) * wi;
                for ix in ix0..=ix1 {
                    let ddx = ix as f32 - px;
                    let d2 = ddx * ddx + ddy2;
                    if d2 >= r_out2 {
                        continue;
                    }
                    let cov = if d2 <= r_in2 {
                        1.0
                    } else {
                        let u = (d2.sqrt() - r_in) * inv_r_span;
                        1.0 - u * u * (3.0 - 2.0 * u)
                    };
                    if cov <= 1e-3 {
                        continue;
                    }
                    let idx = row_off + ix as usize;
                    if USE_ZBUF {
                        if pz > band_z[idx] + 0.002 {
                            continue;
                        }
                        if cov > 0.45 {
                            band_z[idx] = pz;
                        }
                    }
                    if ADDITIVE {
                        let dst = &mut band_rgb[idx];
                        dst[0] = (dst[0] + col[0] * cov).min(1.0);
                        dst[1] = (dst[1] + col[1] * cov).min(1.0);
                        dst[2] = (dst[2] + col[2] * cov).min(1.0);
                        if TRACK_ALPHA {
                            band_a[idx] = (band_a[idx] + cov).min(1.0);
                        }
                    } else {
                        let inv_c = 1.0 - cov;
                        let dst = &mut band_rgb[idx];
                        dst[0] = dst[0] * inv_c + col[0] * cov;
                        dst[1] = dst[1] * inv_c + col[1] * cov;
                        dst[2] = dst[2] * inv_c + col[2] * cov;
                        if TRACK_ALPHA && cov > band_a[idx] {
                            band_a[idx] = cov;
                        }
                    }
                }
            }
        }
    }
}

#[inline]
fn shoulder_tonemap_ch(x: f32) -> f32 {
    let x = x.max(0.0);
    if x <= 0.80 {
        x
    } else {
        let over = x - 0.80;
        0.80 + 0.20 * (over / (0.20 + over))
    }
}

fn rutt_encode_with_bloom(
    mut out_rgb: Vec<[f32; 3]>,
    out_a: &[f32],
    w: u32,
    h: u32,
    glow: f32,
    length_scale: f32,
    transparent_bg: bool,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;

    // Convert rasterized sRGB buffer to linear straight IN-PLACE and extract soft-knee bright energy
    // in a single parallel pass (threshold=0.18, knee=0.15, ThresholdMode::MaxChannel).
    let mut bright = vec![[0.0f32; 3]; n];
    if transparent_bg {
        out_rgb
            .par_iter_mut()
            .zip(bright.par_iter_mut())
            .zip(out_a.par_iter())
            .for_each(|((rgb, br), &a_f)| {
                let r8 = (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8;
                let g8 = (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8;
                let b8 = (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8;
                let a8 = (a_f.clamp(0.0, 1.0) * 255.0).round() as u8;
                let lin = [srgb_u8_to_linear(r8), srgb_u8_to_linear(g8), srgb_u8_to_linear(b8)];
                *rgb = lin;
                let af = a8 as f32 * (1.0 / 255.0);
                let e = [lin[0] * af, lin[1] * af, lin[2] * af];
                let b = e[0].max(e[1]).max(e[2]);
                if b > 0.03 {
                    let s = (b - 0.03).min(0.30);
                    let contrib = (b - 0.18).max(s * s * (1.0 / 0.60)).max(0.0);
                    let sc = (contrib / b).min(1.0);
                    *br = [e[0] * sc, e[1] * sc, e[2] * sc];
                }
            });
    } else {
        out_rgb
            .par_iter_mut()
            .zip(bright.par_iter_mut())
            .for_each(|(rgb, br)| {
                let r8 = (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8;
                let g8 = (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8;
                let b8 = (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8;
                let lin = [srgb_u8_to_linear(r8), srgb_u8_to_linear(g8), srgb_u8_to_linear(b8)];
                *rgb = lin;
                let b = lin[0].max(lin[1]).max(lin[2]);
                if b > 0.03 {
                    let s = (b - 0.03).min(0.30);
                    let contrib = (b - 0.18).max(s * s * (1.0 / 0.60)).max(0.0);
                    let sc = (contrib / b).min(1.0);
                    *br = [lin[0] * sc, lin[1] * sc, lin[2] * sc];
                }
            });
    }

    let s_near = 2.0 * length_scale;
    let s_med = 6.0 * length_scale;
    let s_wide = 14.0 * length_scale;
    let wn = 0.65f32;
    let wm = 0.25f32;
    let ww = 0.10f32;

    let g_near = separable_gaussian_rgb(&bright, w, h, s_near);
    let mut out = vec![0u8; n * 4];

    if s_med > 2.5 && s_wide > 2.5 && w >= 16 && h >= 16 {
        // Share ONE 2x downsample for both medium & wide scales and fuse their upsample + tonemap + sRGB!
        let hw = (w / 2).max(1);
        let hh = (h / 2).max(1);
        let hwi = hw as usize;
        let hhi = hh as usize;
        let mut half = vec![[0.0f32; 3]; hwi * hhi];
        half.par_chunks_exact_mut(hwi).enumerate().for_each(|(y, row)| {
            let sy0 = (y * 2).min(hi - 1);
            let sy1 = (sy0 + 1).min(hi - 1);
            let r0 = &bright[sy0 * wi..(sy0 + 1) * wi];
            let r1 = &bright[sy1 * wi..(sy1 + 1) * wi];
            for x in 0..hwi {
                let sx0 = (x * 2).min(wi - 1);
                let sx1 = (sx0 + 1).min(wi - 1);
                let c00 = r0[sx0];
                let c10 = r0[sx1];
                let c01 = r1[sx0];
                let c11 = r1[sx1];
                row[x] = [
                    0.25 * (c00[0] + c10[0] + c01[0] + c11[0]),
                    0.25 * (c00[1] + c10[1] + c01[1] + c11[1]),
                    0.25 * (c00[2] + c10[2] + c01[2] + c11[2]),
                ];
            }
        });
        drop(bright);

        let mut g_mw = separable_gaussian_rgb(&half, hw, hh, s_med * 0.5);
        let g_wide_h = separable_gaussian_rgb(&half, hw, hh, s_wide * 0.5);
        drop(half);

        g_mw.par_iter_mut()
            .zip(g_wide_h.par_iter())
            .for_each(|(m, wd)| {
                m[0] = m[0] * wm + wd[0] * ww;
                m[1] = m[1] * wm + wd[1] * ww;
                m[2] = m[2] * wm + wd[2] * ww;
            });
        drop(g_wide_h);

        out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, dst_row)| {
            let fy = ((y as f32 + 0.5) * 0.5 - 0.5).clamp(0.0, (hhi - 1) as f32);
            let y0 = (fy.floor() as usize).min(hhi - 1);
            let y1 = (y0 + 1).min(hhi - 1);
            let wy = fy - y0 as f32;
            let iwy = 1.0 - wy;
            let mw0 = &g_mw[y0 * hwi..(y0 + 1) * hwi];
            let mw1 = &g_mw[y1 * hwi..(y1 + 1) * hwi];
            let row_base = y * wi;
            for x in 0..wi {
                let fx = ((x as f32 + 0.5) * 0.5 - 0.5).clamp(0.0, (hwi - 1) as f32);
                let x0 = (fx.floor() as usize).min(hwi - 1);
                let x1 = (x0 + 1).min(hwi - 1);
                let wx = fx - x0 as f32;
                let iwx = 1.0 - wx;
                let c00 = mw0[x0];
                let c10 = mw0[x1];
                let c01 = mw1[x0];
                let c11 = mw1[x1];
                let idx = row_base + x;
                let gn = g_near[idx];
                let g0 = gn[0] * wn + (c00[0] * iwx + c10[0] * wx) * iwy + (c01[0] * iwx + c11[0] * wx) * wy;
                let g1 = gn[1] * wn + (c00[1] * iwx + c10[1] * wx) * iwy + (c01[1] * iwx + c11[1] * wx) * wy;
                let g2 = gn[2] * wn + (c00[2] * iwx + c10[2] * wx) * iwy + (c01[2] * iwx + c11[2] * wx) * wy;
                let lin = out_rgb[idx];
                let o = x * 4;
                dst_row[o] = linear_to_srgb_u8(shoulder_tonemap_ch(lin[0] + g0 * glow));
                dst_row[o + 1] = linear_to_srgb_u8(shoulder_tonemap_ch(lin[1] + g1 * glow));
                dst_row[o + 2] = linear_to_srgb_u8(shoulder_tonemap_ch(lin[2] + g2 * glow));
                dst_row[o + 3] = if transparent_bg {
                    let sa = ((out_a[idx].clamp(0.0, 1.0) * 255.0).round() as u8) as f32 * (1.0 / 255.0);
                    let glow_a = (g0.max(g1).max(g2) * glow).clamp(0.0, 1.0);
                    let em_a = lin[0].max(lin[1]).max(lin[2]).clamp(0.0, 1.0);
                    (sa.max(em_a).max(glow_a).clamp(0.0, 1.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8
                } else {
                    255
                };
            }
        });
    } else {
        let g_med = separable_gaussian_rgb(&bright, w, h, s_med);
        let g_wide = separable_gaussian_rgb(&bright, w, h, s_wide);
        drop(bright);
        out.par_chunks_exact_mut(4).enumerate().for_each(|(idx, px)| {
            let gn = g_near[idx];
            let gm = g_med[idx];
            let gw = g_wide[idx];
            let g0 = gn[0] * wn + gm[0] * wm + gw[0] * ww;
            let g1 = gn[1] * wn + gm[1] * wm + gw[1] * ww;
            let g2 = gn[2] * wn + gm[2] * wm + gw[2] * ww;
            let lin = out_rgb[idx];
            px[0] = linear_to_srgb_u8(shoulder_tonemap_ch(lin[0] + g0 * glow));
            px[1] = linear_to_srgb_u8(shoulder_tonemap_ch(lin[1] + g1 * glow));
            px[2] = linear_to_srgb_u8(shoulder_tonemap_ch(lin[2] + g2 * glow));
            px[3] = if transparent_bg {
                let sa = ((out_a[idx].clamp(0.0, 1.0) * 255.0).round() as u8) as f32 * (1.0 / 255.0);
                let glow_a = (g0.max(g1).max(g2) * glow).clamp(0.0, 1.0);
                let em_a = lin[0].max(lin[1]).max(lin[2]).clamp(0.0, 1.0);
                (sa.max(em_a).max(glow_a).clamp(0.0, 1.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8
            } else {
                255
            };
        });
    }
    out
}

pub fn fx_rutt_etra_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    gradient: &[GradientStop],
    ctx: &RenderContext,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if wi == 0 || hi == 0 || src.len() < n * 4 {
        return vec![0u8; n * 4];
    }

    let spacing = p_f32(nums, "line_spacing", 5.0).clamp(1.5, 48.0);
    let elevation = p_f32(nums, "elevation", 0.95).clamp(-2.5, 2.5);
    let thickness = p_f32(nums, "thickness", 1.5).clamp(0.4, 6.0);
    let glow = p_f32(nums, "glow", 0.65).clamp(0.0, 2.5);
    let mode = p_str(strs, "mode", "height_field");
    let occlusion = p_str(strs, "occlusion", "horizon");
    let color_mode = match p_str(strs, "color_mode", "source_tint") {
        "source_rgb" => RuttColorMode::SourceRgb,
        "gradient" => RuttColorMode::Gradient,
        "monochrome" => RuttColorMode::Monochrome,
        _ => RuttColorMode::SourceTint,
    };
    let yaw_rad = p_f32_alias(nums, "yaw_deg", "camera_yaw", 0.0).clamp(-65.0, 65.0).to_radians();
    let pitch_rad = p_f32_alias(nums, "pitch_deg", "camera_pitch", 24.0).clamp(-60.0, 75.0).to_radians();
    let fov_rad = p_f32_alias(nums, "fov_deg", "camera_fov", 48.0).clamp(20.0, 90.0).to_radians();
    let luma_cutoff = p_f32(nums, "luma_cutoff", 0.04).clamp(0.0, 0.50);
    let gap_break = p_f32(nums, "gap_break", 0.0).clamp(0.0, 0.8);
    // `gap_break == 0.0` is continuous; higher values progressively lower the cliff-break threshold!
    let cliff_thresh = (0.65 * (1.0 - (gap_break / 0.85).clamp(0.0, 0.95))).max(0.025);
    let dy_cliff_px = spacing * (3.2 - 2.4 * (gap_break / 0.8).clamp(0.0, 1.0));
    let transparent_bg = p_f32(nums, "transparent_bg", 0.0) >= 0.5;
    let phase_turns = p_f32(nums, "phase_turns", 0.0).rem_euclid(1.0);
    let cross_grid_ratio = p_f32(nums, "cross_grid_ratio", 1.35).clamp(0.25, 8.0);
    let cross_grid_gain = p_f32(nums, "cross_grid_gain", 0.72).clamp(0.0, 2.0);
    let bg_r = p_f32(nums, "bg_r", 5.0).clamp(0.0, 255.0);
    let bg_g = p_f32(nums, "bg_g", 7.0).clamp(0.0, 255.0);
    let bg_b = p_f32(nums, "bg_b", 12.0).clamp(0.0, 255.0);

    let grad_srgb: Vec<[f32; 3]> = if color_mode == RuttColorMode::Gradient {
        let default_stops = floral_spectral_stops();
        let grad_lut = CompiledGradient::compile(
            if gradient.is_empty() { &default_stops } else { gradient },
            GradientInterp::LinearRgb,
        );
        (0..256)
            .map(|i| {
                let gl = grad_lut.sample_linear(i as f32 / 255.0);
                [linear_to_srgb(gl[0]), linear_to_srgb(gl[1]), linear_to_srgb(gl[2])]
            })
            .collect()
    } else {
        Vec::new()
    };

    let additive = mode == "emissive_trace";
    let use_3d = mode == "perspective_3d";
    let cross_grid = mode == "cross_grid";
    let use_zbuf = !additive && occlusion == "zbuffer";
    let use_horizon = !additive && !use_3d && occlusion == "horizon";
    let half_t = (thickness * 0.5).max(0.25);

    // Precompute 3D camera constants once outside all loops
    let wi_f = wi as f32;
    let hi_f = hi as f32;
    let inv_w = 1.0 / wi_f;
    let inv_h = 1.0 / hi_f;
    let aspect = wi_f * inv_h;
    let cy = yaw_rad.cos();
    let sy = yaw_rad.sin();
    let cp = pitch_rad.cos();
    let sp = pitch_rad.sin();
    let f_proj = 1.0 / (fov_rad * 0.5).tan();
    let proj_x_scale = (f_proj / aspect) * 0.5 * wi_f;
    let proj_y_scale = f_proj * 0.5 * hi_f;
    let half_w = 0.5 * wi_f;
    let half_h = 0.5 * hi_f;
    let elev_3d = elevation * 0.45;
    let elev_px = elevation * (hi_f * 0.11).clamp(16.0, 140.0);
    let max_dx_seg = wi_f * 0.25;

    let project_3d = |fx: f32, fy: f32, l: f32| -> Option<(f32, f32, f32)> {
        let nx = (fx * inv_w * 2.0 - 1.0) * aspect;
        let ny = fy * inv_h * 2.0 - 1.0;
        let nz = elev_3d * (l - 0.15);
        let x1 = nx * cy + nz * sy;
        let z1 = -nx * sy + nz * cy;
        let y2 = ny * cp - z1 * sp;
        let z2 = ny * sp + z1 * cp;
        let z_cam = 2.65 - z2;
        if z_cam < 0.25 {
            return None;
        }
        let inv_z = 1.0 / z_cam;
        Some((x1 * proj_x_scale * inv_z + half_w, y2 * proj_y_scale * inv_z + half_h, z_cam))
    };

    // Collect valid scanline Y positions in exact front-to-back order (MOT02 subpixel phase travel)
    let row_count = (hi_f / spacing).ceil() as usize;
    let x_step = if use_3d || cross_grid { 2usize } else { 1usize };
    let y_shift = phase_turns * spacing;
    let mut valid_fys = Vec::with_capacity(row_count + 2);
    for r_inv in 0..=(row_count + 1) {
        let fy_raw = (hi_f - 1.0) - (r_inv as f32 * spacing) + y_shift;
        if fy_raw > hi_f - 0.5 || fy_raw < -spacing {
            continue;
        }
        valid_fys.push(fy_raw.clamp(0.0, hi_f - 1.0));
    }

    let need_src_color = matches!(color_mode, RuttColorMode::SourceRgb | RuttColorMode::SourceTint);

    // Parallel segment generation per scanline row
    let row_seg_lists: Vec<Vec<RuttSeg>> = if use_horizon {
        let num_rows = valid_fys.len();
        let nx = (wi + x_step - 1) / x_step;
        let mut sy_l_grid = vec![(0.0f32, 0.0f32); num_rows * nx];
        sy_l_grid
            .par_chunks_exact_mut(nx)
            .zip(valid_fys.par_iter())
            .for_each(|(dst_row, &fy)| {
                let y0 = (fy.floor() as usize).min(hi - 1);
                let y1 = (y0 + 1).min(hi - 1);
                let wy = fy - y0 as f32;
                for k in 0..nx {
                    let x = k * x_step;
                    let sc = sample_src_vert_lerp(src, wi, y0, y1, wy, x);
                    let l = luma_rec709(sc[0], sc[1], sc[2]) * sc[3];
                    dst_row[k] = (fy - l * elev_px, l);
                }
            });

        // Fast linear front-to-back horizon scan (L1-resident horizon array)
        let mut horizon = vec![hi_f + 2.0; nx];
        let mut vis = vec![0u8; num_rows * nx];
        for r in 0..num_rows {
            let base = r * nx;
            let src_r = &sy_l_grid[base..base + nx];
            let vis_r = &mut vis[base..base + nx];
            for k in 0..nx {
                let sy = src_r[k].0;
                if sy < horizon[k] {
                    horizon[k] = sy;
                    vis_r[k] = 1;
                }
            }
        }

        // Build visible horizontal segments in parallel per row
        (0..num_rows)
            .into_par_iter()
            .map(|r| {
                let fy = valid_fys[r];
                let y0 = (fy.floor() as usize).min(hi - 1);
                let y1 = (y0 + 1).min(hi - 1);
                let wy = fy - y0 as f32;
                let sz = (hi_f - fy) * inv_h;
                let base = r * nx;
                let src_r = &sy_l_grid[base..base + nx];
                let vis_r = &vis[base..base + nx];
                let mut segs = Vec::with_capacity(nx / 2);
                let mut prev_pt: Option<(f32, f32, f32, f32)> = None;
                for k in 0..nx {
                    let (sy, cl) = src_r[k];
                    if vis_r[k] != 0 && cl >= luma_cutoff {
                        let sx = (k * x_step) as f32;
                        if let Some((px, py, pz, pl)) = prev_pt {
                            let cliff = gap_break > 0.005
                                && ((cl - pl).abs() > cliff_thresh || (sy - py).abs() > dy_cliff_px);
                            if !cliff && (sx - px).abs() < max_dx_seg {
                                let sc = if need_src_color {
                                    sample_src_vert_lerp(src, wi, y0, y1, wy, k * x_step)
                                } else {
                                    [0.0; 4]
                                };
                                let col = rutt_pick_color(color_mode, &grad_srgb, sc, cl);
                                segs.push(RuttSeg { x0: px, y0: py, z0: pz, x1: sx, y1: sy, z1: sz, col });
                            }
                        }
                        prev_pt = Some((sx, sy, sz, cl));
                    } else {
                        prev_pt = None;
                    }
                }
                segs
            })
            .collect()
    } else {
        valid_fys
            .par_iter()
            .map(|&fy| {
                let y0 = (fy.floor() as usize).min(hi - 1);
                let y1 = (y0 + 1).min(hi - 1);
                let wy = fy - y0 as f32;
                let sz_2d = (hi_f - fy) * inv_h;
                let mut segs = Vec::with_capacity(wi / x_step);
                let mut prev_pt: Option<(f32, f32, f32, f32)> = None;
                let mut x = 0usize;
                while x < wi {
                    let sc = sample_src_vert_lerp(src, wi, y0, y1, wy, x);
                    let cl = luma_rec709(sc[0], sc[1], sc[2]) * sc[3];
                    let pt_opt = if use_3d {
                        project_3d(x as f32, fy, cl)
                    } else {
                        Some((x as f32, fy - cl * elev_px, sz_2d))
                    };
                    if let Some((sx, sy, sz)) = pt_opt {
                        if cl >= luma_cutoff {
                            if let Some((px, py, pz, pl)) = prev_pt {
                                let cliff = gap_break > 0.005
                                    && ((cl - pl).abs() > cliff_thresh || (sy - py).abs() > dy_cliff_px);
                                if !cliff && (sx - px).abs() < max_dx_seg {
                                    let col = rutt_pick_color(color_mode, &grad_srgb, sc, cl);
                                    segs.push(RuttSeg { x0: px, y0: py, z0: pz, x1: sx, y1: sy, z1: sz, col });
                                }
                            }
                            prev_pt = Some((sx, sy, sz, cl));
                        } else {
                            prev_pt = None;
                        }
                    } else {
                        prev_pt = None;
                    }
                    x += x_step;
                }
                segs
            })
            .collect()
    };

    // Optional cross-grid vertical wireframes (parallel per column)
    let col_seg_lists: Vec<Vec<RuttSeg>> = if cross_grid {
        let col_spacing = spacing * cross_grid_ratio;
        let col_count = (wi_f / col_spacing).ceil() as usize;
        (0..=col_count)
            .into_par_iter()
            .map(|c| {
                let fx = (c as f32 * col_spacing).clamp(0.0, wi_f - 1.0);
                let x0 = (fx.floor() as usize).min(wi - 1);
                let x1 = (x0 + 1).min(wi - 1);
                let wx = fx - x0 as f32;
                let mut segs = Vec::with_capacity(hi / 2);
                let mut prev_pt: Option<(f32, f32, f32, f32)> = None;
                let mut y = 0usize;
                while y < hi {
                    let sc = sample_src_horiz_lerp(src, wi, y, x0, x1, wx);
                    let l = luma_rec709(sc[0], sc[1], sc[2]) * sc[3];
                    let sy = y as f32 - l * elev_px;
                    let sz = (hi_f - y as f32) * inv_h;
                    if l >= luma_cutoff {
                        if let Some((px, py, pz, pl)) = prev_pt {
                            let cliff = gap_break > 0.005
                                && ((l - pl).abs() > cliff_thresh || (sy - py).abs() > dy_cliff_px);
                            if !cliff {
                                let mut col = rutt_pick_color(color_mode, &grad_srgb, sc, l);
                                col[0] = (col[0] * cross_grid_gain).min(1.0);
                                col[1] = (col[1] * cross_grid_gain).min(1.0);
                                col[2] = (col[2] * cross_grid_gain).min(1.0);
                                segs.push(RuttSeg { x0: px, y0: py, z0: pz, x1: fx, y1: sy, z1: sz, col });
                            }
                        }
                        prev_pt = Some((fx, sy, sz, l));
                    } else {
                        prev_pt = None;
                    }
                    y += 2;
                }
                segs
            })
            .collect()
    } else {
        Vec::new()
    };

    // Flatten segments in exact original front-to-back order and bin into horizontal bands
    let total_segs: usize = row_seg_lists.iter().map(|v| v.len()).sum::<usize>()
        + col_seg_lists.iter().map(|v| v.len()).sum::<usize>();
    let mut segs = Vec::with_capacity(total_segs);
    for v in row_seg_lists {
        segs.extend_from_slice(&v);
    }
    for v in col_seg_lists {
        segs.extend_from_slice(&v);
    }

    let r_in = (half_t - 0.55).max(0.0);
    let r_in2 = r_in * r_in;
    let r_out = half_t + 0.65;
    let r_out2 = r_out * r_out;
    let inv_r_span = 1.0 / (r_out - r_in).max(1e-6);

    const BAND_H: usize = 64;
    let num_bands = (hi + BAND_H - 1) / BAND_H;
    let mut band_bins: Vec<Vec<u32>> = vec![Vec::new(); num_bands];
    let hi_m1_f = (hi - 1) as f32;
    let wi_m1_f = (wi - 1) as f32;
    for (si, seg) in segs.iter().enumerate() {
        let x_lo = (seg.x0.min(seg.x1) - r_out).ceil();
        let x_hi = (seg.x0.max(seg.x1) + r_out).floor();
        if x_hi < 0.0 || x_lo > wi_m1_f {
            continue;
        }
        let y_lo = (seg.y0.min(seg.y1) - r_out).ceil();
        let y_hi = (seg.y0.max(seg.y1) + r_out).floor();
        if y_hi < 0.0 || y_lo > hi_m1_f {
            continue;
        }
        let b0 = (y_lo.max(0.0) as usize) / BAND_H;
        let b1 = (y_hi.min(hi_m1_f) as usize) / BAND_H;
        let idx_u32 = si as u32;
        for bin in &mut band_bins[b0..=b1] {
            bin.push(idx_u32);
        }
    }

    let bg_rgb = if transparent_bg {
        [0.0f32, 0.0, 0.0]
    } else {
        [bg_r / 255.0, bg_g / 255.0, bg_b / 255.0]
    };
    let mut out_rgb = vec![bg_rgb; n];
    let mut out_a = if transparent_bg { vec![0.0f32; n] } else { Vec::new() };
    let mut zbuf = if use_zbuf { vec![f32::INFINITY; n] } else { Vec::new() };

    let band_pixels = BAND_H * wi;
    if use_zbuf {
        if transparent_bg {
            out_rgb
                .par_chunks_mut(band_pixels)
                .zip(out_a.par_chunks_mut(band_pixels))
                .zip(zbuf.par_chunks_mut(band_pixels))
                .enumerate()
                .for_each(|(b, ((brgb, ba), bz))| {
                    let bin = &band_bins[b];
                    if bin.is_empty() { return; }
                    let y0 = b * BAND_H;
                    let y1 = (y0 + BAND_H).min(hi) - 1;
                    rutt_raster_band::<false, true, true>(
                        &segs, bin, wi, y0, y1, r_in, r_in2, r_out, r_out2, inv_r_span, brgb, ba, bz,
                    );
                });
        } else {
            out_rgb
                .par_chunks_mut(band_pixels)
                .zip(zbuf.par_chunks_mut(band_pixels))
                .enumerate()
                .for_each(|(b, (brgb, bz))| {
                    let bin = &band_bins[b];
                    if bin.is_empty() { return; }
                    let y0 = b * BAND_H;
                    let y1 = (y0 + BAND_H).min(hi) - 1;
                    rutt_raster_band::<false, true, false>(
                        &segs, bin, wi, y0, y1, r_in, r_in2, r_out, r_out2, inv_r_span, brgb, &mut [], bz,
                    );
                });
        }
    } else if additive {
        if transparent_bg {
            out_rgb
                .par_chunks_mut(band_pixels)
                .zip(out_a.par_chunks_mut(band_pixels))
                .enumerate()
                .for_each(|(b, (brgb, ba))| {
                    let bin = &band_bins[b];
                    if bin.is_empty() { return; }
                    let y0 = b * BAND_H;
                    let y1 = (y0 + BAND_H).min(hi) - 1;
                    rutt_raster_band::<true, false, true>(
                        &segs, bin, wi, y0, y1, r_in, r_in2, r_out, r_out2, inv_r_span, brgb, ba, &mut [],
                    );
                });
        } else {
            out_rgb
                .par_chunks_mut(band_pixels)
                .enumerate()
                .for_each(|(b, brgb)| {
                    let bin = &band_bins[b];
                    if bin.is_empty() { return; }
                    let y0 = b * BAND_H;
                    let y1 = (y0 + BAND_H).min(hi) - 1;
                    rutt_raster_band::<true, false, false>(
                        &segs, bin, wi, y0, y1, r_in, r_in2, r_out, r_out2, inv_r_span, brgb, &mut [], &mut [],
                    );
                });
        }
    } else if transparent_bg {
        out_rgb
            .par_chunks_mut(band_pixels)
            .zip(out_a.par_chunks_mut(band_pixels))
            .enumerate()
            .for_each(|(b, (brgb, ba))| {
                let bin = &band_bins[b];
                if bin.is_empty() { return; }
                let y0 = b * BAND_H;
                let y1 = (y0 + BAND_H).min(hi) - 1;
                rutt_raster_band::<false, false, true>(
                    &segs, bin, wi, y0, y1, r_in, r_in2, r_out, r_out2, inv_r_span, brgb, ba, &mut [],
                );
            });
    } else {
        out_rgb
            .par_chunks_mut(band_pixels)
            .enumerate()
            .for_each(|(b, brgb)| {
                let bin = &band_bins[b];
                if bin.is_empty() { return; }
                let y0 = b * BAND_H;
                let y1 = (y0 + BAND_H).min(hi) - 1;
                rutt_raster_band::<false, false, false>(
                    &segs, bin, wi, y0, y1, r_in, r_in2, r_out, r_out2, inv_r_span, brgb, &mut [], &mut [],
                );
            });
    }

    drop(band_bins);
    drop(segs);
    drop(zbuf);

    if glow > 0.02 {
        return rutt_encode_with_bloom(out_rgb, &out_a, w, h, glow, ctx.length_scale(true), transparent_bg);
    }

    let mut out = vec![0u8; n * 4];
    if transparent_bg {
        out.par_chunks_exact_mut(4)
            .zip(out_rgb.par_iter())
            .zip(out_a.par_iter())
            .for_each(|((px, rgb), &a)| {
                px[0] = (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8;
                px[1] = (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8;
                px[2] = (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8;
                px[3] = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
            });
    } else {
        out.par_chunks_exact_mut(4)
            .zip(out_rgb.par_iter())
            .for_each(|(px, rgb)| {
                px[0] = (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8;
                px[1] = (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8;
                px[2] = (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8;
                px[3] = 255;
            });
    }
    out
}

// ---------------------------------------------------------------------------
// 3. Chroma / Luma Delay with True Spatial Subsampling & Zero-Identity Bypass (Audit §7.3)
// ---------------------------------------------------------------------------

fn subsample_plane(plane: &[f32], w: usize, h: usize, sx: usize, sy: usize) -> Vec<f32> {
    if sx <= 1 && sy <= 1 {
        return plane.to_vec();
    }
    let sw = (w + sx - 1) / sx;
    let sh = (h + sy - 1) / sy;
    let mut small = vec![0.0f32; sw * sh];
    small.par_chunks_exact_mut(sw).enumerate().for_each(|(by, srow)| {
        let y0 = by * sy;
        let y1 = (y0 + sy).min(h);
        for bx in 0..sw {
            let x0 = bx * sx;
            let x1 = (x0 + sx).min(w);
            let mut sum = 0.0f32;
            let mut cnt = 0.0f32;
            for y in y0..y1 {
                let row = &plane[y * w..];
                for x in x0..x1 {
                    sum += row[x];
                    cnt += 1.0;
                }
            }
            srow[bx] = sum / cnt.max(1.0);
        }
    });
    // Bilinear upsample back to full resolution
    let mut out = vec![0.0f32; w * h];
    out.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
        let fy = ((y as f32 + 0.5) / sy as f32 - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = fy - y0 as f32;
        for x in 0..w {
            let fx = ((x as f32 + 0.5) / sx as f32 - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let wx = fx - x0 as f32;
            let v00 = small[y0 * sw + x0];
            let v10 = small[y0 * sw + x1];
            let v01 = small[y1 * sw + x0];
            let v11 = small[y1 * sw + x1];
            row[x] = (v00 * (1.0 - wx) + v10 * wx) * (1.0 - wy) + (v01 * (1.0 - wx) + v11 * wx) * wy;
        }
    });
    out
}

fn blur_1d_h(src: &[f32], w: usize, h: usize, radius: f32) -> Vec<f32> {
    if radius < 0.25 {
        return src.to_vec();
    }
    let s = radius.clamp(0.25, 32.0);
    let r = (s * 2.5).ceil().clamp(1.0, 48.0) as i32;
    let mut k = vec![0.0f32; (r + 1) as usize];
    let inv2s2 = 1.0 / (2.0 * s * s);
    let mut sum = 1.0f32;
    k[0] = 1.0;
    for i in 1..=r {
        let wgt = (-(i as f32 * i as f32) * inv2s2).exp();
        k[i as usize] = wgt;
        sum += 2.0 * wgt;
    }
    for v in &mut k { *v /= sum; }
    let mut out = vec![0.0f32; w * h];
    let ru = r as usize;
    out.par_chunks_exact_mut(w).enumerate().for_each(|(y, dst)| {
        let row = &src[y * w..(y + 1) * w];
        let k0 = k[0];
        let mid_end = w.saturating_sub(ru);
        for x in 0..ru.min(w) {
            let mut acc = row[x] * k0;
            for d in 1..=ru {
                let xl = x.saturating_sub(d);
                let xr = (x + d).min(w - 1);
                acc += (row[xl] + row[xr]) * k[d];
            }
            dst[x] = acc;
        }
        for x in ru..mid_end {
            let mut acc = row[x] * k0;
            for d in 1..=ru {
                acc += (row[x - d] + row[x + d]) * k[d];
            }
            dst[x] = acc;
        }
        for x in mid_end.max(ru.min(w))..w {
            let mut acc = row[x] * k0;
            for d in 1..=ru {
                let xl = x.saturating_sub(d);
                let xr = (x + d).min(w - 1);
                acc += (row[xl] + row[xr]) * k[d];
            }
            dst[x] = acc;
        }
    });
    out
}

fn blur_1d_v(src: &[f32], w: usize, h: usize, radius: f32) -> Vec<f32> {
    if radius < 0.25 {
        return src.to_vec();
    }
    let s = radius.clamp(0.25, 16.0);
    let r = (s * 2.5).ceil().clamp(1.0, 32.0) as i32;
    let mut k = vec![0.0f32; (r + 1) as usize];
    let inv2s2 = 1.0 / (2.0 * s * s);
    let mut sum = 1.0f32;
    k[0] = 1.0;
    for i in 1..=r {
        let wgt = (-(i as f32 * i as f32) * inv2s2).exp();
        k[i as usize] = wgt;
        sum += 2.0 * wgt;
    }
    for v in &mut k { *v /= sum; }
    let mut out = vec![0.0f32; w * h];
    out.par_chunks_exact_mut(w).enumerate().for_each(|(y, dst)| {
        let yi = y as i32;
        for x in 0..w {
            let mut acc = src[y * w + x] * k[0];
            for d in 1..=r {
                let yu = (yi - d).clamp(0, h as i32 - 1) as usize;
                let yd = (yi + d).clamp(0, h as i32 - 1) as usize;
                acc += (src[yu * w + x] + src[yd * w + x]) * k[d as usize];
            }
            dst[x] = acc;
        }
    });
    out
}

#[inline]
fn sample_f32_bilinear(plane: &[f32], w: usize, h: usize, x: f32, y: f32) -> f32 {
    let cx = x.clamp(0.0, (w - 1) as f32);
    let cy = y.clamp(0.0, (h - 1) as f32);
    let x0 = cx.floor() as usize;
    let y0 = cy.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = cx - x0 as f32;
    let fy = cy - y0 as f32;
    let v00 = plane[y0 * w + x0];
    let v10 = plane[y0 * w + x1];
    let v01 = plane[y1 * w + x0];
    let v11 = plane[y1 * w + x1];
    (v00 * (1.0 - fx) + v10 * fx) * (1.0 - fy) + (v01 * (1.0 - fx) + v11 * fx) * fy
}

pub fn fx_chroma_delay_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let shift = p_f32(nums, "shift", 8.0).clamp(-64.0, 64.0);
    let shift_y = p_f32(nums, "shift_y", 0.0).clamp(-32.0, 32.0);
    let cr_dx = p_f32(nums, "cr_offset_x", 0.0).clamp(-32.0, 32.0);
    let luma_dx = p_f32(nums, "luma_shift_x", 0.0).clamp(-32.0, 32.0);
    let blur_h = p_f32(nums, "blur", 8.0).clamp(0.0, 32.0);
    let blur_v = p_f32(nums, "blur_v", 0.0).clamp(0.0, 16.0);
    let luma_blur = p_f32(nums, "luma_blur", 0.0).clamp(0.0, 12.0);
    let gain = p_f32(nums, "chroma_gain", 1.25).clamp(0.0, 3.0);
    let hue_rad = p_f32(nums, "hue_rot_deg", 0.0).clamp(-180.0, 180.0).to_radians();
    let sub = p_str(strs, "subsampling", "444");
    let bt601 = p_str(strs, "matrix", "bt709") == "bt601";

    // Exact identity bypass when all offsets/blurs are zero and gain is unity (Audit §7.3!)
    if shift.abs() < 1e-4
        && shift_y.abs() < 1e-4
        && cr_dx.abs() < 1e-4
        && luma_dx.abs() < 1e-4
        && blur_h < 0.05
        && blur_v < 0.05
        && luma_blur < 0.05
        && hue_rad.abs() < 1e-4
        && (gain - 1.0).abs() < 1e-4
        && sub == "444"
    {
        return src.to_vec();
    }

    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    let (kr, kb) = if bt601 { (0.299f32, 0.114f32) } else { (0.2126f32, 0.0722f32) };
    let kg = 1.0 - kr - kb;

    let mut y_p = vec![0.0f32; n];
    let mut cb_p = vec![0.0f32; n];
    let mut cr_p = vec![0.0f32; n];

    let inv_cb = 0.5 / (1.0 - kb);
    let inv_cr = 0.5 / (1.0 - kr);
    y_p.par_iter_mut()
        .zip(cb_p.par_iter_mut())
        .zip(cr_p.par_iter_mut())
        .zip(src.par_chunks_exact(4))
        .for_each(|(((yd, cbd), crd), px)| {
            let r = px[0] as f32 * (1.0 / 255.0);
            let g = px[1] as f32 * (1.0 / 255.0);
            let b = px[2] as f32 * (1.0 / 255.0);
            let yv = kr * r + kg * g + kb * b;
            *yd = yv;
            *cbd = (b - yv) * inv_cb;
            *crd = (r - yv) * inv_cr;
        });

    // Real spatial chroma subsampling
    let (sx, sy) = match sub {
        "422" => (2, 1),
        "420" => (2, 2),
        "411" => (4, 1),
        _ => (1, 1),
    };
    if sx > 1 || sy > 1 {
        cb_p = subsample_plane(&cb_p, wi, hi, sx, sy);
        cr_p = subsample_plane(&cr_p, wi, hi, sx, sy);
    }

    // Independent bandwidth filtering
    if luma_blur >= 0.25 {
        y_p = blur_1d_h(&y_p, wi, hi, luma_blur * 0.5);
    }
    if blur_h >= 0.25 {
        cb_p = blur_1d_h(&cb_p, wi, hi, blur_h * 0.45);
        cr_p = blur_1d_h(&cr_p, wi, hi, blur_h * 0.45);
    }
    if blur_v >= 0.25 {
        cb_p = blur_1d_v(&cb_p, wi, hi, blur_v * 0.5);
        cr_p = blur_1d_v(&cr_p, wi, hi, blur_v * 0.5);
    }

    let cos_h = hue_rad.cos();
    let sin_h = hue_rad.sin();
    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let yf = y as f32;
        for x in 0..wi {
            let xf = x as f32;
            let yv = sample_f32_bilinear(&y_p, wi, hi, xf - luma_dx, yf);
            let cb0 = sample_f32_bilinear(&cb_p, wi, hi, xf - shift, yf - shift_y) * gain;
            let cr0 = sample_f32_bilinear(&cr_p, wi, hi, xf - shift - cr_dx, yf - shift_y) * gain;
            let cb = cb0 * cos_h - cr0 * sin_h;
            let cr = cb0 * sin_h + cr0 * cos_h;

            let r = (yv + 2.0 * (1.0 - kr) * cr).clamp(0.0, 1.0);
            let b = (yv + 2.0 * (1.0 - kb) * cb).clamp(0.0, 1.0);
            let g = ((yv - kr * r - kb * b) / kg).clamp(0.0, 1.0);
            let o = x * 4;
            row[o] = (r * 255.0).round() as u8;
            row[o + 1] = (g * 255.0).round() as u8;
            row[o + 2] = (b * 255.0).round() as u8;
            row[o + 3] = src[(y * wi + x) * 4 + 3];
        }
    });
    out
}

// ---------------------------------------------------------------------------
// 4. FM / AM Radio Waveform (Audit §7.4)
// ---------------------------------------------------------------------------

pub fn fx_fm_am_wave_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    gradient: &[GradientStop],
    palette: Option<&CompiledPalette>,
    ctx: &RenderContext,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let freq = p_f32(nums, "frequency", 0.35).clamp(0.03, 2.5);
    let fm_dev = p_f32(nums, "phase_mod", 2.8).clamp(0.0, 16.0);
    let pwm_mix = p_f32(nums, "pwm_mix", 0.65).clamp(0.0, 1.0);
    let mod_mode = p_str(strs, "mod_mode", "pm");
    let decoupled_angle = p_str(strs, "decoupled_angle", "false") == "true"
        || (nums.contains_key("angle_deg") && nums.get("vertical").is_none_or(|&v| v < 0.5));
    let legacy_vert = p_f32(nums, "vertical", 1.0) >= 0.5;
    let angle_raw = p_f32(nums, "angle_deg", 0.0);
    let angle_deg = if !decoupled_angle && angle_raw.abs() < 1e-3 && legacy_vert {
        90.0
    } else {
        angle_raw
    };
    let osc = p_str(strs, "oscillator", "sine");
    let duty_min = p_f32(nums, "duty_min", 0.08).clamp(0.02, 0.50);
    let duty_max = p_f32(nums, "duty_max", 0.92).clamp(duty_min + 0.05, 0.98);
    let phase_speed = p_f32(nums, "phase_speed", 0.0);
    let use_grad = p_f32(nums, "use_gradient", 0.0) >= 0.5;

    let (dark, light) = palette_endpoints(palette);
    let default_stops = floral_spectral_stops();
    let grad_lut = CompiledGradient::compile(
        if gradient.is_empty() { &default_stops } else { gradient },
        GradientInterp::LinearRgb,
    );

    let rad = angle_deg.to_radians();
    let nx = rad.cos();
    let ny = rad.sin();
    let ox = wi as f32 * 0.5;
    let oy = hi as f32 * 0.5;
    let phase_turns = p_f32(nums, "phase_turns", 0.0);
    let turns_wrapped = if phase_speed.abs() <= 1e-7 {
        (phase_turns as f64).rem_euclid(1.0)
    } else {
        ((phase_turns as f64) + (phase_speed as f64 * ctx.time_seconds) / std::f64::consts::TAU).rem_euclid(1.0)
    };
    let t_phase = (turns_wrapped * std::f64::consts::TAU) as f32;

    let inv255 = 1.0f32 / 255.0;
    // Optional true cumulative frequency integration along the carrier propagation axis (CC-12)
    let integrated_phase: Option<Vec<f64>> = if mod_mode == "true_fm" && wi > 0 && hi > 0 {
        let mut luma_plane = vec![0.0f32; wi * hi];
        luma_plane.par_chunks_exact_mut(wi).enumerate().for_each(|(y, lrow)| {
            let srow = &src[y * wi * 4..(y + 1) * wi * 4];
            for x in 0..wi {
                let o = x * 4;
                lrow[x] = luma_rec709(
                    srow[o] as f32 * inv255,
                    srow[o + 1] as f32 * inv255,
                    srow[o + 2] as f32 * inv255,
                );
            }
        });
        let freq64 = freq as f64;
        let dev64 = fm_dev as f64;
        let inst_omega = |lv: f32| -> f64 {
            (freq64 + (lv as f64 - 0.5) * dev64 * 0.18).max(0.01)
        };
        let mut ph = vec![0.0f64; wi * hi];
        let a_norm = angle_deg.rem_euclid(360.0);
        if a_norm < 1e-3 || (a_norm - 360.0).abs() < 1e-3 || (a_norm - 180.0).abs() < 1e-3 {
            let flip = (a_norm - 180.0).abs() < 1e-3;
            ph.par_chunks_exact_mut(wi).enumerate().for_each(|(y, prow)| {
                let lrow = &luma_plane[y * wi..(y + 1) * wi];
                let mut acc = 0.0f64;
                let mut prev_w = inst_omega(if flip { lrow[wi - 1] } else { lrow[0] });
                if flip {
                    prow[wi - 1] = 0.0;
                    for k in 1..wi {
                        let ix = wi - 1 - k;
                        let cw = inst_omega(lrow[ix]);
                        acc += 0.5 * (prev_w + cw);
                        prow[ix] = acc;
                        prev_w = cw;
                    }
                } else {
                    prow[0] = 0.0;
                    for x in 1..wi {
                        let cw = inst_omega(lrow[x]);
                        acc += 0.5 * (prev_w + cw);
                        prow[x] = acc;
                        prev_w = cw;
                    }
                }
                let mid = prow[wi / 2];
                for v in prow.iter_mut() {
                    *v -= mid;
                }
            });
        } else if (a_norm - 90.0).abs() < 1e-3 || (a_norm - 270.0).abs() < 1e-3 {
            let flip = (a_norm - 270.0).abs() < 1e-3;
            let cols: Vec<Vec<f64>> = (0..wi)
                .into_par_iter()
                .map(|x| {
                    let mut col = vec![0.0f64; hi];
                    let mut acc = 0.0f64;
                    let mut prev_w = inst_omega(luma_plane[(if flip { hi - 1 } else { 0 }) * wi + x]);
                    for k in 1..hi {
                        let iy = if flip { hi - 1 - k } else { k };
                        let cw = inst_omega(luma_plane[iy * wi + x]);
                        acc += 0.5 * (prev_w + cw);
                        col[iy] = acc;
                        prev_w = cw;
                    }
                    let mid = col[hi / 2];
                    for v in &mut col {
                        *v -= mid;
                    }
                    col
                })
                .collect();
            ph.par_chunks_exact_mut(wi).enumerate().for_each(|(y, prow)| {
                for x in 0..wi {
                    prow[x] = cols[x][y];
                }
            });
        } else {
            let half_ext = ((wi as f64).hypot(hi as f64) * 0.5).ceil() + 3.0;
            let gdim = (half_ext * 2.0) as usize + 1;
            let cos_a = (angle_deg as f64).to_radians().cos();
            let sin_a = (angle_deg as f64).to_radians().sin();
            let ox64 = wi as f64 * 0.5;
            let oy64 = hi as f64 * 0.5;
            let rays: Vec<Vec<f64>> = (0..gdim)
                .into_par_iter()
                .map(|t_i| {
                    let t_c = t_i as f64 - half_ext;
                    let mut ray = vec![0.0f64; gdim];
                    let mut prev_w = 0.0f64;
                    let mut acc = 0.0f64;
                    for s_i in 0..gdim {
                        let s_c = s_i as f64 - half_ext;
                        let sx = (ox64 + s_c * cos_a - t_c * sin_a - 0.5) as f32;
                        let sy = (oy64 + s_c * sin_a + t_c * cos_a - 0.5) as f32;
                        let lv = sample_f32_bilinear(&luma_plane, wi, hi, sx, sy);
                        let cw = inst_omega(lv);
                        if s_i == 0 {
                            ray[0] = 0.0;
                        } else {
                            acc += 0.5 * (prev_w + cw);
                            ray[s_i] = acc;
                        }
                        prev_w = cw;
                    }
                    let mid = ray[gdim / 2];
                    for v in &mut ray {
                        *v -= mid;
                    }
                    ray
                })
                .collect();
            ph.par_chunks_exact_mut(wi).enumerate().for_each(|(y, prow)| {
                let dy = y as f64 + 0.5 - oy64;
                for x in 0..wi {
                    let dx = x as f64 + 0.5 - ox64;
                    let s_f = (dx * cos_a + dy * sin_a + half_ext).clamp(0.0, (gdim - 1) as f64);
                    let t_f = (-dx * sin_a + dy * cos_a + half_ext).clamp(0.0, (gdim - 1) as f64);
                    let s0 = s_f.floor() as usize;
                    let t0 = t_f.floor() as usize;
                    let s1 = (s0 + 1).min(gdim - 1);
                    let t1 = (t0 + 1).min(gdim - 1);
                    let fs = s_f - s0 as f64;
                    let ft = t_f - t0 as f64;
                    let v00 = rays[t0][s0];
                    let v10 = rays[t0][s1];
                    let v01 = rays[t1][s0];
                    let v11 = rays[t1][s1];
                    prow[x] = (v00 * (1.0 - fs) + v10 * fs) * (1.0 - ft)
                        + (v01 * (1.0 - fs) + v11 * fs) * ft;
                }
            });
        }
        Some(ph)
    } else {
        None
    };

    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let dy = y as f32 + 0.5 - oy;
        let srow = &src[y * wi * 4..(y + 1) * wi * 4];
        for x in 0..wi {
            let o = x * 4;
            let dx = x as f32 + 0.5 - ox;
            let coord = dx * nx + dy * ny;
            let l = luma_rec709(srow[o] as f32 * inv255, srow[o + 1] as f32 * inv255, srow[o + 2] as f32 * inv255);
            let phi = if let Some(ref iph) = integrated_phase {
                iph[y * wi + x] as f32 + t_phase
            } else {
                coord * freq + l * fm_dev + t_phase
            };
            let cyc = (phi / TAU).rem_euclid(1.0); // [0, 1)
            let duty = duty_min + (duty_max - duty_min) * (0.5 * (1.0 - pwm_mix) + l * pwm_mix);

            let wave = match osc {
                "triangle" => {
                    let tri = if cyc < 0.5 { cyc * 2.0 } else { (1.0 - cyc) * 2.0 };
                    1.0 - smoothstep((1.0 - duty - 0.08).max(0.0), (1.0 - duty + 0.08).min(1.0), 1.0 - tri)
                }
                "saw" => {
                    1.0 - smoothstep((duty - 0.06).max(0.0), (duty + 0.06).min(1.0), cyc)
                }
                "square" => {
                    let dist = (cyc - 0.5).abs() * 2.0;
                    1.0 - smoothstep((duty - 0.05).max(0.0), (duty + 0.05).min(1.0), dist)
                }
                _ => {
                    let s = 0.5 + 0.5 * phi.sin();
                    let thresh = 1.0 - duty;
                    smoothstep((thresh - 0.08).max(0.0), (thresh + 0.08).min(1.0), s)
                }
            };

            if use_grad {
                let gl = grad_lut.sample_linear(l);
                let col = [
                    linear_to_srgb(gl[0]) * wave,
                    linear_to_srgb(gl[1]) * wave,
                    linear_to_srgb(gl[2]) * wave,
                ];
                row[o] = (col[0] * 255.0).round() as u8;
                row[o + 1] = (col[1] * 255.0).round() as u8;
                row[o + 2] = (col[2] * 255.0).round() as u8;
            } else {
                for ch in 0..3 {
                    row[o + ch] = (dark[ch] as f32 * (1.0 - wave) + light[ch] as f32 * wave).round() as u8;
                }
            }
            row[o + 3] = srow[o + 3];
        }
    });
    out
}

/// Decoupled V2 Modulation Wave (`CC-12`, `CC-T04`, `CC-T23`):
/// Explicit `mode` (`"scanline" | "uv_warp" | "vertical_phosphor"`), continuous `angle_deg`,
/// independent `freq`, `amp`, `threshold`, `warp`, `phase_turns`, and spatial `ParamRouteStack` support,
/// leaving legacy `signal_fx::fx_modulation_wave_ex` 100% untouched!
#[allow(clippy::too_many_arguments)]
pub fn fx_modulation_wave_v2(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    ctx: &RenderContext,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    bindings: &[crate::signal::FieldBinding],
    field_sources: Option<&crate::signal::FieldSourceMap<'_>>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi.saturating_mul(hi);
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }

    let mode = p_str(strs, "mode", "scanline");
    let angle_deg = p_f32(nums, "angle_deg", 0.0);
    let freq = p_f32_alias(nums, "freq", "frequency", 0.45).clamp(0.02, 4.0);
    let amp = p_f32_alias(nums, "amp", "amplitude", 8.0).clamp(0.0, 48.0);
    let threshold = p_f32(nums, "threshold", 0.5).clamp(0.02, 0.98);
    let warp = p_f32(nums, "warp", 0.5).clamp(0.0, 4.0);
    let phase_turns = p_f32(nums, "phase_turns", 0.0);
    let phase_speed = p_f32(nums, "phase_speed", 0.0);

    let freq_stack = crate::signal::resolve_param_field_stack(bindings, "freq", src_rgba, w, h, field_sources);
    let amp_stack = crate::signal::resolve_param_field_stack(bindings, "amp", src_rgba, w, h, field_sources);
    let thresh_stack = crate::signal::resolve_param_field_stack(bindings, "threshold", src_rgba, w, h, field_sources);
    let warp_stack = crate::signal::resolve_param_field_stack(bindings, "warp", src_rgba, w, h, field_sources);
    let phase_stack = crate::signal::resolve_param_field_stack(bindings, "phase_turns", src_rgba, w, h, field_sources);

    let has_freq = !freq_stack.is_empty();
    let has_amp = !amp_stack.is_empty();
    let has_thresh = !thresh_stack.is_empty();
    let has_warp = !warp_stack.is_empty();
    let has_phase = !phase_stack.is_empty();

    let base_turns = if phase_speed.abs() <= 1e-7 {
        (phase_turns as f64).rem_euclid(1.0)
    } else {
        ((phase_turns as f64) + (phase_speed as f64 * ctx.time_seconds)).rem_euclid(1.0)
    };
    let base_phase = (base_turns * std::f64::consts::TAU) as f32;

    let rad = angle_deg.to_radians();
    let ca = rad.cos();
    let sa = rad.sin();
    let ox = wi as f32 * 0.5;
    let oy = hi as f32 * 0.5;
    let inv255 = 1.0f32 / 255.0;
    let dark = [8u8, 10u8, 12u8];
    let light = [238u8, 242u8, 245u8];

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, dst_row)| {
        let dy = y as f32 + 0.5 - oy;
        let srow = &src_rgba[y * wi * 4..(y + 1) * wi * 4];
        for x in 0..wi {
            let o = x * 4;
            let dx = x as f32 + 0.5 - ox;
            let xu = x as u32;
            let yu = y as u32;
            let l = luma_rec709(
                srow[o] as f32 * inv255,
                srow[o + 1] as f32 * inv255,
                srow[o + 2] as f32 * inv255,
            );
            let f_loc = if has_freq { freq_stack.evaluate_at(freq, xu, yu, w, h).clamp(0.02, 4.0) } else { freq };
            let a_loc = if has_amp { amp_stack.evaluate_at(amp, xu, yu, w, h).clamp(0.0, 48.0) } else { amp };
            let t_loc = if has_thresh { thresh_stack.evaluate_at(threshold, xu, yu, w, h).clamp(0.02, 0.98) } else { threshold };
            let w_loc = if has_warp { warp_stack.evaluate_at(warp, xu, yu, w, h).clamp(0.0, 4.0) } else { warp };
            let ph_loc = if has_phase {
                (phase_stack.evaluate_at(base_turns as f32, xu, yu, w, h).rem_euclid(1.0)) * TAU
            } else {
                base_phase
            };

            // Rotated coordinate pair: u_rot along carrier tangent, v_rot along carrier normal
            let u_rot = dx * ca + dy * sa;
            let v_rot = -dx * sa + dy * ca;

            match mode {
                "uv_warp" => {
                    let wave = (v_rot * f_loc + l * a_loc + ph_loc).sin() * 0.5;
                    let cross = (u_rot * f_loc * 0.5 + l * a_loc + ph_loc).cos();
                    let off_u = wave * w_loc * 36.0;
                    let off_v = cross * w_loc * 12.0;
                    let sx = x as f32 + off_u * ca - off_v * sa;
                    let sy = y as f32 + off_u * sa + off_v * ca;
                    let px = sample_rgba_bilinear(src_rgba, w, h, sx, sy, BorderMode::Clamp);
                    dst_row[o] = (px[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    dst_row[o + 1] = (px[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    dst_row[o + 2] = (px[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    dst_row[o + 3] = (px[3] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                }
                "vertical_phosphor" => {
                    let line_freq = (f_loc * 1.45).clamp(0.18, 2.2);
                    let disp_amp = (a_loc * 0.85).clamp(0.0, 28.0);
                    let ripple_freq = (f_loc * 0.35).clamp(0.05, 0.6);
                    let cutoff = (t_loc * 0.32).clamp(0.02, 0.45);
                    if l <= cutoff {
                        dst_row[o] = dark[0];
                        dst_row[o + 1] = dark[1];
                        dst_row[o + 2] = dark[2];
                        dst_row[o + 3] = srow[o + 3];
                    } else {
                        let norm_l = ((l - cutoff) / (1.0 - cutoff).max(0.05)).clamp(0.0, 1.0);
                        let fm_ripple = (v_rot * ripple_freq + l * disp_amp * 0.55 + ph_loc).sin() * (disp_amp * 0.38);
                        let carrier = (u_rot * line_freq - norm_l * disp_amp + fm_ripple).sin() * 0.5 + 0.5;
                        let dither_n = (krita_noise_2d(x as i32 / 2, y as i32 / 2, 0x51A1_C0DE) - 0.5) * 0.24 * (1.0 - norm_l);
                        let duty = (0.72 - norm_l * 0.48 + dither_n).clamp(0.16, 0.92);
                        let edge = ((carrier - duty) * 7.5 + 0.5).clamp(0.0, 1.0);
                        let intensity = edge * (0.28 + 0.72 * norm_l.powf(0.75));
                        dst_row[o] = (dark[0] as f32 * (1.0 - intensity) + light[0] as f32 * intensity) as u8;
                        dst_row[o + 1] = (dark[1] as f32 * (1.0 - intensity) + light[1] as f32 * intensity) as u8;
                        dst_row[o + 2] = (dark[2] as f32 * (1.0 - intensity) + light[2] as f32 * intensity) as u8;
                        dst_row[o + 3] = srow[o + 3];
                    }
                }
                _ => {
                    // "scanline": continuous angled scanline modulation
                    let wave = (v_rot * f_loc + l * a_loc + ph_loc).sin() * 0.5 + 0.5;
                    let on = wave >= t_loc;
                    let col = if on { light } else { dark };
                    dst_row[o] = col[0];
                    dst_row[o + 1] = col[1];
                    dst_row[o + 2] = col[2];
                    dst_row[o + 3] = srow[o + 3];
                }
            }
        }
    });
    out
}
// ---------------------------------------------------------------------------

pub fn fx_engraving_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    gradient: &[GradientStop],
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    fx_line_engraving_v2(src, w, h, nums, gradient, palette)
}

pub fn fx_line_engraving_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    gradient: &[GradientStop],
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let lc = p_f32(nums, "line_count", 96.0).clamp(8.0, 400.0);
    let angle = p_f32_alias(nums, "angle", "angle_deg", 0.0).to_radians();
    let concentric = p_f32(nums, "concentric", 0.0) >= 0.5;
    let min_w = p_f32(nums, "min_width", 0.04).clamp(0.0, 0.5);
    let max_w = p_f32(nums, "max_width", 0.92).clamp(min_w + 0.05, 1.0);
    let soft = p_f32(nums, "smoothness", 0.06).clamp(0.005, 0.35);
    let wobble_amp = p_f32(nums, "wobble_amp", 0.12).clamp(0.0, 2.0);
    let wobble_freq = p_f32(nums, "wobble_freq", 18.0).clamp(2.0, 80.0);
    let crosshatch = p_f32(nums, "crosshatch", 0.0) >= 0.5;
    let cross_thresh = p_f32(nums, "cross_thresh", 0.45).clamp(0.05, 0.95);
    let invert = p_f32(nums, "invert", 0.0) >= 0.5;
    let phase_turns = p_f32(nums, "phase_turns", 0.0).rem_euclid(1.0);

    let (mut dark, mut light) = palette_endpoints(palette);
    if invert {
        std::mem::swap(&mut dark, &mut light);
    }
    let use_grad = !gradient.is_empty();
    let grad_lut = if use_grad {
        Some(CompiledGradient::compile(gradient, GradientInterp::LinearRgb))
    } else {
        None
    };

    // Smooth Nyquist-safe floor instead of a flat `.max(2.0)` clamp so `line_count` stays strictly
    // monotonic even on compact preview thumbnails (e.g. 96x64 where 96 -> 249 previously tied at 2.0)!
    let raw_period = w.max(h).max(1) as f32 / lc;
    let period_px = if raw_period >= 2.2 {
        raw_period
    } else {
        1.35 + 0.85 * (raw_period / 2.2).clamp(0.05, 1.0)
    };
    let cx = wi as f32 * 0.5;
    let cy = hi as f32 * 0.5;
    let ca = angle.cos();
    let sa = angle.sin();

    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let dy = y as f32 + 0.5 - cy;
        for x in 0..wi {
            let o = x * 4;
            let si = (y * wi + x) * 4;
            let l = luma_rec709(src[si] as f32 / 255.0, src[si + 1] as f32 / 255.0, src[si + 2] as f32 / 255.0);
            let dx = x as f32 + 0.5 - cx;

            let wobble = if wobble_amp > 1e-4 {
                let n_s = wobble_freq / w.max(h).max(1) as f32;
                smooth_value_noise_2d(dx * n_s, dy * n_s, 0xE468_A711) * wobble_amp
            } else {
                0.0
            };

            let coord_px = if concentric {
                dx.hypot(dy)
            } else {
                -dx * sa + dy * ca
            };
            // Exact rem_euclid(1.0) with continuous phase_turns sweep (Audit §6.8 + MOT02!)
            let phase = (coord_px / period_px + wobble - phase_turns).rem_euclid(1.0);
            let dist = (phase - 0.5).abs() * 2.0; // 0 at stroke center, 1 at gap
            let stroke_w = min_w + (max_w - min_w) * (1.0 - l).clamp(0.0, 1.0);
            let mut ink = 1.0 - smoothstep((stroke_w - soft).max(0.0), (stroke_w + soft).min(1.0), dist);

            if crosshatch && l < cross_thresh {
                let coord2 = dx * ca + dy * sa;
                let phase2 = (coord2 / period_px + wobble * 0.8).rem_euclid(1.0);
                let dist2 = (phase2 - 0.5).abs() * 2.0;
                let t2 = ((cross_thresh - l) / cross_thresh.max(0.05)).clamp(0.0, 1.0);
                let w2 = min_w + (max_w * 0.85 - min_w) * t2;
                let ink2 = 1.0 - smoothstep((w2 - soft).max(0.0), (w2 + soft).min(1.0), dist2);
                // Multiplicative ink overprint: 1 - prod(1 - c_i) (Audit §6.8!)
                ink = 1.0 - (1.0 - ink) * (1.0 - ink2);
            }

            if let Some(ref gl) = grad_lut {
                let c_lin = gl.sample_linear(if invert { ink } else { 1.0 - ink });
                row[o] = (linear_to_srgb(c_lin[0]) * 255.0).round() as u8;
                row[o + 1] = (linear_to_srgb(c_lin[1]) * 255.0).round() as u8;
                row[o + 2] = (linear_to_srgb(c_lin[2]) * 255.0).round() as u8;
            } else {
                let t = 1.0 - ink;
                row[o] = (dark[0] as f32 * (1.0 - t) + light[0] as f32 * t).round() as u8;
                row[o + 1] = (dark[1] as f32 * (1.0 - t) + light[1] as f32 * t).round() as u8;
                row[o + 2] = (dark[2] as f32 * (1.0 - t) + light[2] as f32 * t).round() as u8;
            }
            row[o + 3] = src[si + 3];
        }
    });
    out
}

// ---------------------------------------------------------------------------
// 6. Voronoi & Secord Weighted Centroidal Stipple (Audit §6.9)
// ---------------------------------------------------------------------------

pub fn fx_voronoi_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    fx_voronoi_stipple_v2(src, w, h, nums, strs, palette)
}

fn build_voronoi_csr_buckets(
    sx: &[f32],
    sy: &[f32],
    gx: usize,
    gy: usize,
    cs_f: f32,
) -> (Vec<u32>, Vec<u32>) {
    let n_buckets = gx * gy;
    let n_seeds = sx.len();
    let mut offsets = vec![0u32; n_buckets + 1];
    for id in 0..n_seeds {
        let bx = ((sx[id] / cs_f) as usize).min(gx - 1);
        let by = ((sy[id] / cs_f) as usize).min(gy - 1);
        offsets[by * gx + bx + 1] += 1;
    }
    for i in 1..=n_buckets {
        offsets[i] += offsets[i - 1];
    }
    let mut cursor = offsets[..n_buckets].to_vec();
    let mut flat_ids = vec![0u32; n_seeds];
    for id in 0..n_seeds {
        let bx = ((sx[id] / cs_f) as usize).min(gx - 1);
        let by = ((sy[id] / cs_f) as usize).min(gy - 1);
        let b = by * gx + bx;
        flat_ids[cursor[b] as usize] = id as u32;
        cursor[b] += 1;
    }
    (offsets, flat_ids)
}

pub fn fx_voronoi_stipple_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    if wi == 0 || hi == 0 || src.len() < wi * hi * 4 {
        return vec![0u8; src.len()];
    }
    let cs = p_f32(nums, "cell_size", 8.0).round().clamp(4.0, 48.0) as i32;
    let cs_u = cs as usize;
    let cs_f = cs as f32;
    let stipple_flag = p_f32(nums, "stipple", 1.0) >= 0.5;
    let mode_str = p_str(strs, "mode", if stipple_flag { "jittered" } else { "voronoi_cells" });
    let raw_relax = p_f32(nums, "relax_iters", 3.0);
    let relax_iters = raw_relax.round().clamp(0.0, 8.0) as usize;
    let jitter = p_f32(nums, "jitter", 0.78).clamp(0.0, 1.0);
    let gamma = p_f32(nums, "density_gamma", 1.2).clamp(0.3, 3.0);
    let border_w = p_f32_alias(nums, "border_width", "cell_border", 0.0).clamp(0.0, 3.0);
    let invert = p_f32(nums, "invert", 0.0) >= 0.5;
    let seed_u64 = parse_seed_u64(p_str(strs, "seed", "42"), 42);

    let (mut dark, mut light) = palette_endpoints(palette);
    if invert {
        std::mem::swap(&mut dark, &mut light);
    }

    let gx = ((wi as i32 + cs - 1) / cs).max(1) as usize;
    let gy = ((hi as i32 + cs - 1) / cs).max(1) as usize;
    let gx_i = gx as i32;
    let gy_i = gy as i32;
    let n_seeds = gx * gy;

    let mut sx = vec![0.0f32; n_seeds];
    let mut sy = vec![0.0f32; n_seeds];
    let wi_lim = (wi as f32 - 0.5).max(0.5);
    let hi_lim = (hi as f32 - 0.5).max(0.5);
    for cy in 0..gy {
        let cy_i = cy as i32;
        let cy_f = cy as f32 + 0.5;
        let row_off = cy * gx;
        for cx in 0..gx {
            let id = row_off + cx;
            let rx = (krita_noise_2d(cx as i32, cy_i, seed_u64 ^ 0x1111) - 0.5) * jitter;
            let ry = (krita_noise_2d(cx as i32, cy_i, seed_u64 ^ 0x2222) - 0.5) * jitter;
            sx[id] = ((cx as f32 + 0.5 + rx) * cs_f).clamp(0.5, wi_lim);
            sy[id] = ((cy_f + ry) * cs_f).clamp(0.5, hi_lim);
        }
    }

    // Secord 2002 Weighted Centroidal Voronoi Relaxation (only allocate & compute density when needed!)
    let do_relax = (mode_str == "weighted_relaxed"
        || (mode_str == "jittered" && (raw_relax - 3.0).abs() > 1e-3))
        && relax_iters > 0;
    if do_relax {
        let step_s = if wi * hi > 400_000 { 2usize } else { 1usize };
        let sw = (wi + step_s - 1) / step_s;
        let sh = (hi + step_s - 1) / step_s;
        let inv255 = 1.0f32 / 255.0;
        let mut gamma_lut = [0.0f32; 1025];
        for i in 0..=1024 {
            gamma_lut[i] = (1.0 - i as f32 * (1.0 / 1024.0)).powf(gamma) + 0.015;
        }
        let mut sampled_density = vec![0.0f32; sw * sh];
        sampled_density
            .par_chunks_exact_mut(sw)
            .enumerate()
            .for_each(|(ry, drow)| {
                let y = ry * step_s;
                let srow = &src[y * wi * 4..(y + 1) * wi * 4];
                for rx in 0..sw {
                    let o = (rx * step_s) * 4;
                    let l = luma_rec709(
                        srow[o] as f32 * inv255,
                        srow[o + 1] as f32 * inv255,
                        srow[o + 2] as f32 * inv255,
                    );
                    let li = (l.clamp(0.0, 1.0) * 1024.0 + 0.5) as usize;
                    drow[rx] = gamma_lut[li.min(1024)];
                }
            });

        let mut sampled_ids = vec![0u32; sw * sh];
        let mut wx = vec![0.0f64; n_seeds];
        let mut wy = vec![0.0f64; n_seeds];
        let mut ws = vec![0.0f64; n_seeds];

        for _ in 0..relax_iters {
            let (offsets, flat_ids) = build_voronoi_csr_buckets(&sx, &sy, gx, gy, cs_f);
            sampled_ids
                .par_chunks_exact_mut(sw)
                .enumerate()
                .for_each(|(ry, id_row)| {
                    let y = ry * step_s;
                    let yf = y as f32;
                    let by = (y as i32 / cs).clamp(0, gy_i - 1);
                    let ny0 = (by - 2).max(0) as usize;
                    let ny1 = (by + 2).min(gy_i - 1) as usize;
                    for rx in 0..sw {
                        let x = rx * step_s;
                        let xf = x as f32;
                        let bx = (x as i32 / cs).clamp(0, gx_i - 1);
                        let nx0 = (bx - 2).max(0) as usize;
                        let nx1 = (bx + 2).min(gx_i - 1) as usize;
                        let mut best_id = (by as usize * gx + bx as usize) as u32;
                        let mut best_d2 = f32::MAX;
                        for ny in ny0..=ny1 {
                            let b_row = ny * gx;
                            let start = offsets[b_row + nx0] as usize;
                            let end = offsets[b_row + nx1 + 1] as usize;
                            for &cand in &flat_ids[start..end] {
                                let ci = cand as usize;
                                let ddx = xf - sx[ci];
                                let ddy = yf - sy[ci];
                                let d2 = ddx * ddx + ddy * ddy;
                                if d2 < best_d2 {
                                    best_d2 = d2;
                                    best_id = cand;
                                }
                            }
                        }
                        id_row[rx] = best_id;
                    }
                });

            wx.fill(0.0);
            wy.fill(0.0);
            ws.fill(0.0);
            for ry in 0..sh {
                let yf = (ry * step_s) as f64;
                let base = ry * sw;
                let ids_r = &sampled_ids[base..base + sw];
                let den_r = &sampled_density[base..base + sw];
                for rx in 0..sw {
                    let cid = ids_r[rx] as usize;
                    let wgt = den_r[rx] as f64;
                    wx[cid] += (rx * step_s) as f64 * wgt;
                    wy[cid] += yf * wgt;
                    ws[cid] += wgt;
                }
            }
            for id in 0..n_seeds {
                if ws[id] > 1e-6 {
                    sx[id] = (wx[id] / ws[id]) as f32;
                    sy[id] = (wy[id] / ws[id]) as f32;
                }
            }
        }
    }

    // Final flat CSR spatial bucket index (2 contiguous allocations instead of 32K Vecs!)
    let (offsets, flat_ids) = build_voronoi_csr_buckets(&sx, &sy, gx, gy, cs_f);

    let draw_cells = mode_str == "voronoi_cells" || !stipple_flag;
    let need_border = border_w > 0.05;
    let need_d1 = !draw_cells || need_border;
    let search_r = if do_relax { 2i32 } else { 1i32 };
    let n_px = wi * hi;

    // Row-parallel nearest seed ID (+ d1 / d2 only when actually used!)
    let mut cell_ids = vec![0u32; n_px];
    let mut d1_buf = if need_d1 { vec![0.0f32; n_px] } else { Vec::new() };
    let mut d2_buf = if need_border { vec![0.0f32; n_px] } else { Vec::new() };

    if need_border {
        cell_ids
            .par_chunks_exact_mut(wi)
            .zip(d1_buf.par_chunks_exact_mut(wi))
            .zip(d2_buf.par_chunks_exact_mut(wi))
            .enumerate()
            .for_each(|(y, ((id_row, d1_row), d2_row))| {
                let yf = y as f32 + 0.5;
                let by = (y / cs_u).min(gy - 1) as i32;
                let ny0 = (by - search_r).max(0) as usize;
                let ny1 = (by + search_r).min(gy_i - 1) as usize;
                let mut bx_u = 0usize;
                let mut x_rem = cs_u;
                for x in 0..wi {
                    let xf = x as f32 + 0.5;
                    let bx = bx_u as i32;
                    let nx0 = (bx - search_r).max(0) as usize;
                    let nx1 = (bx + search_r).min(gx_i - 1) as usize;
                    let mut best_id = (by as usize * gx + bx_u) as u32;
                    let mut d1 = f32::MAX;
                    let mut d2 = f32::MAX;
                    for ny in ny0..=ny1 {
                        let b_row = ny * gx;
                        let start = offsets[b_row + nx0] as usize;
                        let end = offsets[b_row + nx1 + 1] as usize;
                        for &cand in &flat_ids[start..end] {
                            let ci = cand as usize;
                            let ddx = xf - sx[ci];
                            let ddy = yf - sy[ci];
                            let dd = ddx * ddx + ddy * ddy;
                            if dd < d1 {
                                d2 = d1;
                                d1 = dd;
                                best_id = cand;
                            } else if dd < d2 {
                                d2 = dd;
                            }
                        }
                    }
                    id_row[x] = best_id;
                    d1_row[x] = d1.sqrt();
                    d2_row[x] = d2.sqrt();
                    x_rem -= 1;
                    if x_rem == 0 {
                        x_rem = cs_u;
                        if bx_u + 1 < gx {
                            bx_u += 1;
                        }
                    }
                }
            });
    } else if need_d1 {
        cell_ids
            .par_chunks_exact_mut(wi)
            .zip(d1_buf.par_chunks_exact_mut(wi))
            .enumerate()
            .for_each(|(y, (id_row, d1_row))| {
                let yf = y as f32 + 0.5;
                let by = (y / cs_u).min(gy - 1) as i32;
                let ny0 = (by - search_r).max(0) as usize;
                let ny1 = (by + search_r).min(gy_i - 1) as usize;
                let mut bx_u = 0usize;
                let mut x_rem = cs_u;
                for x in 0..wi {
                    let xf = x as f32 + 0.5;
                    let bx = bx_u as i32;
                    let nx0 = (bx - search_r).max(0) as usize;
                    let nx1 = (bx + search_r).min(gx_i - 1) as usize;
                    let mut best_id = (by as usize * gx + bx_u) as u32;
                    let mut d1 = f32::MAX;
                    for ny in ny0..=ny1 {
                        let b_row = ny * gx;
                        let start = offsets[b_row + nx0] as usize;
                        let end = offsets[b_row + nx1 + 1] as usize;
                        for &cand in &flat_ids[start..end] {
                            let ci = cand as usize;
                            let ddx = xf - sx[ci];
                            let ddy = yf - sy[ci];
                            let dd = ddx * ddx + ddy * ddy;
                            if dd < d1 {
                                d1 = dd;
                                best_id = cand;
                            }
                        }
                    }
                    id_row[x] = best_id;
                    d1_row[x] = d1.sqrt();
                    x_rem -= 1;
                    if x_rem == 0 {
                        x_rem = cs_u;
                        if bx_u + 1 < gx {
                            bx_u += 1;
                        }
                    }
                }
            });
    } else {
        cell_ids
            .par_chunks_exact_mut(wi)
            .enumerate()
            .for_each(|(y, id_row)| {
                let yf = y as f32 + 0.5;
                let by = (y / cs_u).min(gy - 1) as i32;
                let ny0 = (by - search_r).max(0) as usize;
                let ny1 = (by + search_r).min(gy_i - 1) as usize;
                let mut bx_u = 0usize;
                let mut x_rem = cs_u;
                for x in 0..wi {
                    let xf = x as f32 + 0.5;
                    let bx = bx_u as i32;
                    let nx0 = (bx - search_r).max(0) as usize;
                    let nx1 = (bx + search_r).min(gx_i - 1) as usize;
                    let mut best_id = (by as usize * gx + bx_u) as u32;
                    let mut d1 = f32::MAX;
                    for ny in ny0..=ny1 {
                        let b_row = ny * gx;
                        let start = offsets[b_row + nx0] as usize;
                        let end = offsets[b_row + nx1 + 1] as usize;
                        for &cand in &flat_ids[start..end] {
                            let ci = cand as usize;
                            let ddx = xf - sx[ci];
                            let ddy = yf - sy[ci];
                            let dd = ddx * ddx + ddy * ddy;
                            if dd < d1 {
                                d1 = dd;
                                best_id = cand;
                            }
                        }
                    }
                    id_row[x] = best_id;
                    x_rem -= 1;
                    if x_rem == 0 {
                        x_rem = cs_u;
                        if bx_u + 1 < gx {
                            bx_u += 1;
                        }
                    }
                }
            });
    }

    // True Voronoi-cell average RGB & luma per region (Audit §6.9!)
    // Use parallel fold/reduce when accumulator fits comfortably in cache (<= 1 MB/worker)
    let accum: Vec<[u64; 4]> = if n_seeds <= 65_536 && n_px >= 65_536 && n_px <= 16_000_000 {
        let reduced = cell_ids
            .par_chunks(wi * 16)
            .zip(src.par_chunks(wi * 16 * 4))
            .fold(
                || vec![[0u32; 4]; n_seeds],
                |mut acc, (cids, sbytes)| {
                    for (k, &cid) in cids.iter().enumerate() {
                        let o = k * 4;
                        let slot = &mut acc[cid as usize];
                        slot[0] += sbytes[o] as u32;
                        slot[1] += sbytes[o + 1] as u32;
                        slot[2] += sbytes[o + 2] as u32;
                        slot[3] += 1;
                    }
                    acc
                },
            )
            .reduce(
                || vec![[0u32; 4]; n_seeds],
                |mut a, b| {
                    for (da, sb) in a.iter_mut().zip(b.iter()) {
                        da[0] += sb[0];
                        da[1] += sb[1];
                        da[2] += sb[2];
                        da[3] += sb[3];
                    }
                    a
                },
            );
        reduced
            .into_iter()
            .map(|a| [a[0] as u64, a[1] as u64, a[2] as u64, a[3] as u64])
            .collect()
    } else {
        let mut acc = vec![[0u64; 4]; n_seeds];
        for (i, &cid) in cell_ids.iter().enumerate() {
            let o = i * 4;
            let slot = &mut acc[cid as usize];
            slot[0] += src[o] as u64;
            slot[1] += src[o + 1] as u64;
            slot[2] += src[o + 2] as u64;
            slot[3] += 1;
        }
        acc
    };

    let inv255 = 1.0f32 / 255.0;
    let mut out = vec![0u8; src.len()];
    let b_lo = (border_w - 0.5).max(0.0);
    let b_hi = border_w + 0.5;

    if draw_cells {
        // Pre-quantize palette colors ONCE per cell instead of once per pixel!
        let cell_rgb: Vec<[u8; 3]> = accum
            .iter()
            .map(|a| {
                let c = a[3].max(1);
                let col = [(a[0] / c) as u8, (a[1] / c) as u8, (a[2] / c) as u8];
                if let Some(pal) = palette {
                    pal.srgb_u8[pal.nearest_index_rgb_u8(col[0], col[1], col[2])]
                } else {
                    col
                }
            })
            .collect();

        if need_border {
            out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let col = cell_rgb[cell_ids[i] as usize];
                let edge_dist = (d2_buf[i] - d1_buf[i]) * 0.5;
                let b_cov = 1.0 - smoothstep(b_lo, b_hi, edge_dist);
                let inv_b = 1.0 - b_cov;
                px[0] = (col[0] as f32 * inv_b + dark[0] as f32 * b_cov).round() as u8;
                px[1] = (col[1] as f32 * inv_b + dark[1] as f32 * b_cov).round() as u8;
                px[2] = (col[2] as f32 * inv_b + dark[2] as f32 * b_cov).round() as u8;
                px[3] = src[i * 4 + 3];
            });
        } else {
            out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let col = cell_rgb[cell_ids[i] as usize];
                px[0] = col[0];
                px[1] = col[1];
                px[2] = col[2];
                px[3] = src[i * 4 + 3];
            });
        }
    } else {
        // Precompute stipple dot radius ONCE per cell (eliminates 2M powf/sqrt calls!)
        let dot_exp = 0.55 * gamma.sqrt();
        let dot_scale = cs_f * 0.52;
        let cell_dot_r: Vec<f32> = accum
            .iter()
            .map(|a| {
                let c = a[3].max(1);
                let r = (a[0] / c) as u8 as f32 * inv255;
                let g = (a[1] / c) as u8 as f32 * inv255;
                let b = (a[2] / c) as u8 as f32 * inv255;
                let l = luma_rec709(r, g, b);
                if l > 0.94 {
                    0.0
                } else {
                    (1.0 - l).clamp(0.0, 1.0).powf(dot_exp) * dot_scale
                }
            })
            .collect();

        let l0 = light[0] as f32;
        let l1 = light[1] as f32;
        let l2 = light[2] as f32;
        let dl0 = dark[0] as f32 - l0;
        let dl1 = dark[1] as f32 - l1;
        let dl2 = dark[2] as f32 - l2;

        if need_border {
            out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let dot_r = cell_dot_r[cell_ids[i] as usize];
                let d1 = d1_buf[i];
                let mut cov = if dot_r <= 0.05 {
                    0.0
                } else {
                    1.0 - smoothstep((dot_r - 0.6).max(0.0), dot_r + 0.6, d1)
                };
                let edge_dist = (d2_buf[i] - d1) * 0.5;
                let b_cov = 1.0 - smoothstep(b_lo, b_hi, edge_dist);
                if b_cov > cov {
                    cov = b_cov;
                }
                px[0] = (l0 + dl0 * cov).round() as u8;
                px[1] = (l1 + dl1 * cov).round() as u8;
                px[2] = (l2 + dl2 * cov).round() as u8;
                px[3] = src[i * 4 + 3];
            });
        } else {
            out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let dot_r = cell_dot_r[cell_ids[i] as usize];
                let cov = if dot_r <= 0.05 {
                    0.0
                } else {
                    1.0 - smoothstep((dot_r - 0.6).max(0.0), dot_r + 0.6, d1_buf[i])
                };
                px[0] = (l0 + dl0 * cov).round() as u8;
                px[1] = (l1 + dl1 * cov).round() as u8;
                px[2] = (l2 + dl2 * cov).round() as u8;
                px[3] = src[i * 4 + 3];
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 7. Pixel Sorting V2 (Stable Tie-Breaking, Keys, Modes, Angle & Radial — Audit §7.5)
// ---------------------------------------------------------------------------

#[inline]
fn eval_px_metric(p: [u8; 4], edge: f32, key: &str) -> f32 {
    let r = p[0] as f32 / 255.0;
    let g = p[1] as f32 / 255.0;
    let b = p[2] as f32 / 255.0;
    match key {
        "hue" => rgb_to_hsv(r, g, b).0,
        "saturation" => rgb_to_hsv(r, g, b).1,
        "red" => r,
        "green" => g,
        "blue" => b,
        "edge" => edge,
        _ => luma_rec709(r, g, b),
    }
}

fn sort_line_spans(
    line: &mut [[u8; 4]],
    mask_vals: &[f32],
    sort_key: &str,
    interval_mode: &str,
    lo: f32,
    hi: f32,
    reverse: bool,
    min_span: usize,
    max_span: usize,
    sort_mix: f32,
) {
    let len = line.len();
    let in_mask = |v: f32| -> bool {
        match interval_mode {
            "outside" => v < lo || v > hi,
            "above" => v >= lo,
            "below" => v <= hi,
            _ => v >= lo && v <= hi,
        }
    };
    let mut x = 0usize;
    let mut span: Vec<([u8; 4], f32, usize)> = Vec::new();
    while x < len {
        if in_mask(mask_vals[x]) {
            let start = x;
            span.clear();
            while x < len && in_mask(mask_vals[x]) && (x - start) < max_span {
                let p = line[x];
                let k = eval_px_metric(p, mask_vals[x], sort_key);
                span.push((p, k, x - start));
                x += 1;
            }
            if span.len() >= min_span {
                // Explicit stable tie-breaking via original index (Audit §7.5!)
                if reverse {
                    span.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.2.cmp(&b.2)));
                } else {
                    span.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.2.cmp(&b.2)));
                }
                if (sort_mix - 1.0).abs() < 1e-4 {
                    for (i, (p, _, _)) in span.iter().enumerate() {
                        line[start + i] = *p;
                    }
                } else {
                    for (i, (p, _, _)) in span.iter().enumerate() {
                        let orig = line[start + i];
                        line[start + i] = [
                            (orig[0] as f32 * (1.0 - sort_mix) + p[0] as f32 * sort_mix).round() as u8,
                            (orig[1] as f32 * (1.0 - sort_mix) + p[1] as f32 * sort_mix).round() as u8,
                            (orig[2] as f32 * (1.0 - sort_mix) + p[2] as f32 * sort_mix).round() as u8,
                            orig[3],
                        ];
                    }
                }
            }
        } else {
            x += 1;
        }
    }
}

pub fn fx_pixel_sort_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let lo_r = p_f32(nums, "low_thresh", 0.25);
    let hi_r = p_f32(nums, "high_thresh", 0.78);
    let lo = lo_r.min(hi_r).clamp(0.0, 0.99);
    let hi_t = lo_r.max(hi_r).clamp(0.01, 1.0);
    let legacy_vert = p_f32(nums, "vertical", 0.0) >= 0.5;
    let raw_dir = p_str(strs, "direction", "horizontal");
    let dir_str = if legacy_vert && raw_dir == "horizontal" {
        "vertical"
    } else {
        raw_dir
    };
    let reverse = p_f32(nums, "reverse", 0.0) >= 0.5;
    let angle_deg = p_f32_alias(nums, "angle_deg", "sort_angle", 45.0);
    let int_src = p_str(strs, "interval_source", "luma");
    let int_mode = p_str(strs, "interval_mode", "inside");
    let sort_key = p_str(strs, "sort_key", "luma");
    let min_span = p_f32(nums, "min_span", 2.0).round().clamp(1.0, 4096.0) as usize;
    let max_span = p_f32(nums, "max_span", 4096.0).round().clamp(min_span as f32, 4096.0) as usize;
    let sort_mix = p_f32(nums, "sort_mix", 1.0).clamp(0.0, 1.0);

    // Optional edge magnitude plane
    let edges = if int_src == "edge" || sort_key == "edge" {
        let mut e = vec![0.0f32; wi * hi];
        let inv255 = 1.0f32 / 255.0;
        e.par_chunks_exact_mut(wi).enumerate().for_each(|(y, erow)| {
            let yu = y.saturating_sub(1);
            let yd = (y + 1).min(hi - 1);
            let row_c = &src[y * wi * 4..(y + 1) * wi * 4];
            let row_u = &src[yu * wi * 4..(yu + 1) * wi * 4];
            let row_d = &src[yd * wi * 4..(yd + 1) * wi * 4];
            for x in 0..wi {
                let xl = x.saturating_sub(1) * 4;
                let xr = (x + 1).min(wi - 1) * 4;
                let xc = x * 4;
                let lx_r = luma_rec709(row_c[xr] as f32 * inv255, row_c[xr + 1] as f32 * inv255, row_c[xr + 2] as f32 * inv255);
                let lx_l = luma_rec709(row_c[xl] as f32 * inv255, row_c[xl + 1] as f32 * inv255, row_c[xl + 2] as f32 * inv255);
                let ly_d = luma_rec709(row_d[xc] as f32 * inv255, row_d[xc + 1] as f32 * inv255, row_d[xc + 2] as f32 * inv255);
                let ly_u = luma_rec709(row_u[xc] as f32 * inv255, row_u[xc + 1] as f32 * inv255, row_u[xc + 2] as f32 * inv255);
                let gx = lx_r - lx_l;
                let gy = ly_d - ly_u;
                erow[x] = ((gx * gx + gy * gy).sqrt() * 2.0).clamp(0.0, 1.0);
            }
        });
        e
    } else {
        Vec::new()
    };

    match dir_str {
        "horizontal" => {
            let mut out = src.to_vec();
            out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
                let mut line: Vec<[u8; 4]> = (0..wi)
                    .map(|x| [row[x * 4], row[x * 4 + 1], row[x * 4 + 2], row[x * 4 + 3]])
                    .collect();
                let mask: Vec<f32> = (0..wi)
                    .map(|x| {
                        let ev = if edges.is_empty() { 0.0 } else { edges[y * wi + x] };
                        eval_px_metric(line[x], ev, int_src)
                    })
                    .collect();
                sort_line_spans(&mut line, &mask, sort_key, int_mode, lo, hi_t, reverse, min_span, max_span, sort_mix);
                for x in 0..wi {
                    row[x * 4..x * 4 + 4].copy_from_slice(&line[x]);
                }
            });
            out
        }
        "vertical" => {
            let cols: Vec<Vec<[u8; 4]>> = (0..wi)
                .into_par_iter()
                .map(|x| {
                    let mut line: Vec<[u8; 4]> = (0..hi)
                        .map(|y| {
                            let o = (y * wi + x) * 4;
                            [src[o], src[o + 1], src[o + 2], src[o + 3]]
                        })
                        .collect();
                    let mask: Vec<f32> = (0..hi)
                        .map(|y| {
                            let ev = if edges.is_empty() { 0.0 } else { edges[y * wi + x] };
                            eval_px_metric(line[y], ev, int_src)
                        })
                        .collect();
                    sort_line_spans(&mut line, &mask, sort_key, int_mode, lo, hi_t, reverse, min_span, max_span, sort_mix);
                    line
                })
                .collect();
            let mut out = vec![0u8; src.len()];
            out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
                for x in 0..wi {
                    row[x * 4..x * 4 + 4].copy_from_slice(&cols[x][y]);
                }
            });
            out
        }
        "radial" => {
            // Polar sorting along concentric rings around center
            let cx = wi as f32 * 0.5;
            let cy = hi as f32 * 0.5;
            let max_r = cx.hypot(cy).ceil() as usize;
            let n_ang = (2.0 * PI * max_r as f32).ceil().clamp(64.0, 1440.0) as usize;
            let mut polar = vec![[0u8; 4]; max_r * n_ang];
            polar.par_chunks_exact_mut(n_ang).enumerate().for_each(|(r_i, ring)| {
                let rad = r_i as f32;
                let mut mask = vec![0.0f32; n_ang];
                for a_i in 0..n_ang {
                    let th = (a_i as f32 / n_ang as f32) * TAU;
                    let sx = cx + rad * th.cos();
                    let sy = cy + rad * th.sin();
                    let c = sample_rgba_bilinear(src, w, h, sx, sy, BorderMode::Clamp);
                    let px = [(c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8, (c[3] * 255.0) as u8];
                    ring[a_i] = px;
                    mask[a_i] = eval_px_metric(px, 0.0, int_src);
                }
                sort_line_spans(ring, &mask, sort_key, int_mode, lo, hi_t, reverse, min_span, max_span, sort_mix);
            });
            let mut out = vec![0u8; src.len()];
            out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
                let dy = y as f32 + 0.5 - cy;
                for x in 0..wi {
                    let dx = x as f32 + 0.5 - cx;
                    let r = (dx.hypot(dy).round() as usize).min(max_r.saturating_sub(1));
                    let th = dy.atan2(dx).rem_euclid(TAU);
                    let ai = ((th / TAU) * n_ang as f32).floor() as usize % n_ang;
                    row[x * 4..x * 4 + 4].copy_from_slice(&polar[r * n_ang + ai]);
                }
            });
            out
        }
        _ => {
            // Arbitrary angle: rotate into padded canvas, sort rows stably, rotate back (Audit §7.5!)
            let rad = angle_deg.to_radians();
            let ca = rad.cos();
            let sa = rad.sin();
            let diag = (wi as f32).hypot(hi as f32).ceil() as usize + 2;
            let hc = diag as f32 * 0.5;
            let ox = wi as f32 * 0.5;
            let oy = hi as f32 * 0.5;

            let mut rot = vec![[0u8; 4]; diag * diag];
            rot.par_chunks_exact_mut(diag).enumerate().for_each(|(ry, row)| {
                let v = ry as f32 - hc;
                let mut mask = vec![-1.0f32; diag];
                for rx in 0..diag {
                    let u = rx as f32 - hc;
                    let sx = ox + u * ca - v * sa;
                    let sy = oy + u * sa + v * ca;
                    if sx >= 0.0 && sx <= wi as f32 - 1.0 && sy >= 0.0 && sy <= hi as f32 - 1.0 {
                        let c = sample_rgba_bilinear(src, w, h, sx, sy, BorderMode::Clamp);
                        let px = [(c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8, (c[3] * 255.0) as u8];
                        row[rx] = px;
                        mask[rx] = eval_px_metric(px, 0.0, int_src);
                    }
                }
                // Only sort pixels inside valid source footprint
                let mut x = 0usize;
                while x < diag {
                    if mask[x] >= 0.0 {
                        let s0 = x;
                        while x < diag && mask[x] >= 0.0 { x += 1; }
                        sort_line_spans(&mut row[s0..x], &mask[s0..x], sort_key, int_mode, lo, hi_t, reverse, min_span, max_span, sort_mix);
                    } else {
                        x += 1;
                    }
                }
            });

            let mut out = vec![0u8; src.len()];
            out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
                let dy = y as f32 - oy;
                for x in 0..wi {
                    let dx = x as f32 - ox;
                    let u = (dx * ca + dy * sa + hc).round().clamp(0.0, (diag - 1) as f32) as usize;
                    let v = (-dx * sa + dy * ca + hc).round().clamp(0.0, (diag - 1) as f32) as usize;
                    let p = rot[v * diag + u];
                    row[x * 4..x * 4 + 4].copy_from_slice(&p);
                }
            });
            out
        }
    }
}

// ---------------------------------------------------------------------------
// 8. Generalized JPEG / DCT Blocks (4/8/16 + Real 4:2:0/4:2:2 + Lossless Quant=0 — Audit §7.6)
// ---------------------------------------------------------------------------

fn build_dct_matrix(n: usize) -> Vec<f32> {
    let mut m = vec![0.0f32; n * n];
    let nf = n as f32;
    let s0 = (1.0 / nf).sqrt();
    let s1 = (2.0 / nf).sqrt();
    for u in 0..n {
        let a = if u == 0 { s0 } else { s1 };
        for x in 0..n {
            m[u * n + x] = a * (((2 * x + 1) as f32 * u as f32 * PI) / (2.0 * nf)).cos();
        }
    }
    m
}

fn dct_quant_idct_nxn(
    block: &mut [f32],
    n: usize,
    cmat: &[f32],
    quant_scale: f32,
    hf_cutoff: f32,
    ringing: f32,
    drop_block: bool,
) {
    debug_assert!(n <= 16);
    let mut tmp = [0.0f32; 256];
    let mut coeff = [0.0f32; 256];
    // 2D separable orthonormal DCT-II: coeff = C * block * C^T
    for y in 0..n {
        let brow = &block[y * n..y * n + n];
        let trow = &mut tmp[y * n..y * n + n];
        for u in 0..n {
            let crow = &cmat[u * n..u * n + n];
            let mut s = 0.0f32;
            for x in 0..n {
                s += brow[x] * crow[x];
            }
            trow[u] = s;
        }
    }
    for v in 0..n {
        let crow = &cmat[v * n..v * n + n];
        let co_row = &mut coeff[v * n..v * n + n];
        for y in 0..n {
            let cvy = crow[y];
            let trow = &tmp[y * n..y * n + n];
            for u in 0..n {
                co_row[u] += cvy * trow[u];
            }
        }
    }

    if drop_block {
        // Corrupt AC coefficients while keeping DC shifted for authentic glitch block
        for i in 1..n * n {
            coeff[i] = 0.0;
        }
    } else if quant_scale > 1e-4 || hf_cutoff < 0.999 || ringing > 1e-4 {
        let max_uv = (2 * (n - 1)).max(1) as f32;
        for v in 0..n {
            for u in 0..n {
                let idx = v * n + u;
                let freq_norm = (u + v) as f32 / max_uv;
                if freq_norm > hf_cutoff {
                    coeff[idx] = 0.0;
                    continue;
                }
                if quant_scale > 1e-4 {
                    let q_base = 8.0 + freq_norm * 88.0;
                    let q = (q_base * quant_scale).max(1.0);
                    coeff[idx] = (coeff[idx] / q).round() * q;
                }
                if ringing > 1e-4 && (u > 0 || v > 0) && freq_norm > 0.25 {
                    coeff[idx] *= 1.0 + ringing * 0.45 * freq_norm;
                }
            }
        }
    }

    // Exact orthonormal IDCT-II: block = C^T * coeff * C
    for v in 0..n {
        let co_row = &coeff[v * n..v * n + n];
        let trow = &mut tmp[v * n..v * n + n];
        trow.fill(0.0);
        for u in 0..n {
            let cvu = co_row[u];
            let crow = &cmat[u * n..u * n + n];
            for x in 0..n {
                trow[x] += cvu * crow[x];
            }
        }
    }
    block[..n * n].fill(0.0);
    for v in 0..n {
        let crow = &cmat[v * n..v * n + n];
        let trow = &tmp[v * n..v * n + n];
        for y in 0..n {
            let cvy = crow[y];
            let brow = &mut block[y * n..y * n + n];
            for x in 0..n {
                brow[x] += cvy * trow[x];
            }
        }
    }
}

pub fn fx_jpeg_dct_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let quant = p_f32(nums, "quant", 3.2).clamp(0.0, 20.0);
    let chroma_q = p_f32(nums, "chroma_sub", 2.5).clamp(0.0, 16.0);
    let bsz: usize = match p_str(strs, "block_size", "8") {
        "4" => 4,
        "16" => 16,
        _ => 8,
    };
    let sub = p_str(strs, "subsampling", "420");
    let hf_cutoff = p_f32(nums, "hf_cutoff", 1.0).clamp(0.05, 1.0);
    let ringing = p_f32(nums, "ringing_boost", 0.0).clamp(0.0, 2.0);
    let ox = p_f32(nums, "grid_offset_x", 0.0).round().clamp(0.0, (bsz - 1) as f32) as usize;
    let oy = p_f32(nums, "grid_offset_y", 0.0).round().clamp(0.0, (bsz - 1) as f32) as usize;
    let drop_prob = p_f32(nums, "block_dropout", 0.0).clamp(0.0, 0.5);
    let seed = parse_seed_u64(p_str(strs, "seed", "2001"), 2001);

    let n = wi * hi;
    let mut y_p = vec![0.0f32; n];
    let mut cb_p = vec![0.0f32; n];
    let mut cr_p = vec![0.0f32; n];
    y_p.par_iter_mut()
        .zip(cb_p.par_iter_mut())
        .zip(cr_p.par_iter_mut())
        .zip(src.par_chunks_exact(4))
        .for_each(|(((yd, cbd), crd), px)| {
            let r = px[0] as f32;
            let g = px[1] as f32;
            let b = px[2] as f32;
            *yd = 0.299 * r + 0.587 * g + 0.114 * b - 128.0;
            *cbd = -0.168736 * r - 0.331264 * g + 0.5 * b;
            *crd = 0.5 * r - 0.418688 * g - 0.081312 * b;
        });

    // Real spatial chroma subsampling BEFORE block DCT (Audit §7.6!)
    let (sx, sy) = match sub {
        "422" => (2, 1),
        "420" => (2, 2),
        _ => (1, 1),
    };
    if sx > 1 || sy > 1 {
        cb_p = subsample_plane(&cb_p, wi, hi, sx, sy);
        cr_p = subsample_plane(&cr_p, wi, hi, sx, sy);
    }

    let cmat = build_dct_matrix(bsz);
    let y_scale = quant * 0.45;
    let c_scale = if quant <= 1e-4 && chroma_q <= 1e-4 { 0.0 } else { (quant * 0.45) * (1.0 + chroma_q * 0.85) + chroma_q * 0.35 };

    let process_plane = |plane: &[f32], q_scale: f32| -> Vec<f32> {
        let bx_cnt = (wi + ox + bsz - 1) / bsz;
        let by_cnt = (hi + oy + bsz - 1) / bsz;
        let mut dst = vec![0.0f32; n];
        let rows_out: Vec<(usize, Vec<f32>)> = (0..by_cnt)
            .into_par_iter()
            .map(|by| {
                let y_start = (by * bsz).saturating_sub(oy);
                let y_end = ((by + 1) * bsz).saturating_sub(oy).min(hi);
                let rh = y_end.saturating_sub(y_start);
                let mut strip = vec![0.0f32; rh * wi];
                if rh == 0 {
                    return (y_start, strip);
                }
                let mut blk_buf = [0.0f32; 256];
                let blk = &mut blk_buf[..bsz * bsz];
                for bx in 0..bx_cnt {
                    for ly in 0..bsz {
                        let sy_i = ((by * bsz + ly) as isize - oy as isize).clamp(0, hi as isize - 1) as usize;
                        for lx in 0..bsz {
                            let sx_i = ((bx * bsz + lx) as isize - ox as isize).clamp(0, wi as isize - 1) as usize;
                            blk[ly * bsz + lx] = plane[sy_i * wi + sx_i];
                        }
                    }
                    let drop = drop_prob > 1e-4 && krita_noise_2d(bx as i32, by as i32, seed) < drop_prob;
                    dct_quant_idct_nxn(blk, bsz, &cmat, q_scale, hf_cutoff, ringing, drop);
                    for ly in 0..bsz {
                        let py = (by * bsz + ly) as isize - oy as isize;
                        if py < y_start as isize || py >= y_end as isize { continue; }
                        let row_off = (py as usize - y_start) * wi;
                        for lx in 0..bsz {
                            let px = (bx * bsz + lx) as isize - ox as isize;
                            if px >= 0 && (px as usize) < wi {
                                strip[row_off + px as usize] = blk[ly * bsz + lx];
                            }
                        }
                    }
                }
                (y_start, strip)
            })
            .collect();
        for (ys, strip) in rows_out {
            let off = ys * wi;
            let len = strip.len().min(dst.len().saturating_sub(off));
            dst[off..off + len].copy_from_slice(&strip[..len]);
        }
        dst
    };

    let y_out = process_plane(&y_p, y_scale);
    let cb_out = process_plane(&cb_p, c_scale);
    let cr_out = process_plane(&cr_p, c_scale);

    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
        let yv = y_out[i] + 128.0;
        let cb = cb_out[i];
        let cr = cr_out[i];
        px[0] = (yv + 1.402 * cr).round().clamp(0.0, 255.0) as u8;
        px[1] = (yv - 0.344136 * cb - 0.714136 * cr).round().clamp(0.0, 255.0) as u8;
        px[2] = (yv + 1.772 * cb).round().clamp(0.0, 255.0) as u8;
        px[3] = src[i * 4 + 3];
    });
    out
}

// ---------------------------------------------------------------------------
// 9. Bit-Plane Slicing & Byte-Domain Bitwise Operations (Audit §7.7)
// ---------------------------------------------------------------------------

#[inline]
pub fn apply_bitwise_byte(val: u8, operand: u8, op: &str, bit: u8, bit_mask: u8, rot_bits: u32) -> u8 {
    let raw = match op {
        "extract" => if (val & (1u8 << bit.min(7))) != 0 { 255 } else { 0 },
        "xor" => val ^ operand,
        "and" => val & operand,
        "or" => val | operand,
        "not" => !val,
        "rol" => val.rotate_left(rot_bits & 7),
        "add_mod" => val.wrapping_add(operand),
        "sub_mod" => val.wrapping_sub(operand),
        _ => val ^ operand,
    };
    if op == "extract" {
        raw
    } else {
        (raw & bit_mask) | (val & !bit_mask)
    }
}

pub fn fx_bitplane_xor_v2(
    src: &[u8],
    w: u32,
    _h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
) -> Vec<u8> {
    let wi = w as usize;
    let bit = p_f32(nums, "bit_plane", 5.0).round().clamp(0.0, 7.0) as u8;
    let scale = p_f32(nums, "xor_scale", 1.0).clamp(0.25, 8.0);
    let legacy_mode = p_f32(nums, "mode", 1.0).round() as i32;
    let default_op = match legacy_mode {
        0 => "extract",
        2 => "and",
        _ => "xor",
    };
    let op = p_str(strs, "op", default_op);
    let channel = p_str(strs, "channel", "all");
    let pattern = p_str(strs, "pattern", "coord_xor");
    let bit_mask = p_f32(nums, "bit_mask", 255.0).round().clamp(0.0, 255.0) as u8;
    let rot_bits = p_f32(nums, "rot_bits", 2.0).round().clamp(0.0, 7.0) as u32;
    let seed = parse_seed_u64(p_str(strs, "seed", "255"), 255);
    let f_off = ctx.frame_idx.wrapping_mul(3);

    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let srow = &src[y * wi * 4..(y + 1) * wi * 4];
        let ys = ((y as f32 * scale) as u32).wrapping_add(f_off);
        for x in 0..wi {
            let o = x * 4;
            let xs = (x as f32 * scale) as u32;
            let op_byte: u8 = match pattern {
                "checker" => if ((xs >> 3) ^ (ys >> 3)) & 1 != 0 { bit_mask } else { 0 },
                "constant" => bit_mask,
                "noise" => (krita_noise_2d(xs as i32, ys as i32, seed) * 255.0) as u8,
                _ => (((xs ^ ys) & 0xFF) as u8).rotate_left(bit as u32),
            };
            let (r0, g0, b0) = (srow[o], srow[o + 1], srow[o + 2]);
            let (r, g, b) = match channel {
                "r" => (apply_bitwise_byte(r0, op_byte, op, bit, bit_mask, rot_bits), g0, b0),
                "g" => (r0, apply_bitwise_byte(g0, op_byte, op, bit, bit_mask, rot_bits), b0),
                "b" => (r0, g0, apply_bitwise_byte(b0, op_byte, op, bit, bit_mask, rot_bits)),
                "luma" => {
                    let l = (0.2126 * r0 as f32 + 0.7152 * g0 as f32 + 0.0722 * b0 as f32).round() as u8;
                    let lv = apply_bitwise_byte(l, op_byte, op, bit, bit_mask, rot_bits);
                    (lv, lv, lv)
                }
                _ => (
                    apply_bitwise_byte(r0, op_byte, op, bit, bit_mask, rot_bits),
                    apply_bitwise_byte(g0, op_byte.wrapping_mul(3), op, bit, bit_mask, rot_bits),
                    apply_bitwise_byte(b0, op_byte.wrapping_mul(5), op, bit, bit_mask, rot_bits),
                ),
            };
            row[o] = r;
            row[o + 1] = g;
            row[o + 2] = b;
            row[o + 3] = srow[o + 3]; // Alpha strictly preserved!
        }
    });
    out
}

// ---------------------------------------------------------------------------
// 10. Reaction-Diffusion V2: Snapshot Turing + Persistent Gray-Scott Live (Audit §7.8)
// ---------------------------------------------------------------------------

pub fn fx_reaction_diffusion_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    gradient: &[GradientStop],
    palette: Option<&CompiledPalette>,
    ctx: &RenderContext,
    mut state: Option<&mut LayerTemporalState>,
) -> Vec<u8> {
    let sim_mode = p_str(strs, "sim_mode", "turing_snapshot");
    let iterations = p_f32(nums, "iterations", 16.0).round().clamp(1.0, 200.0) as usize;
    let feed = p_f32(nums, "feed", 0.036).clamp(0.005, 0.10);
    let kill = p_f32(nums, "kill", 0.062).clamp(0.02, 0.09);
    let edge_guide = p_f32(nums, "edge_guide", 1.0).clamp(0.0, 2.0);
    let grid_cap = p_f32(nums, "grid_size", 320.0).round().clamp(32.0, 768.0) as u32;
    let diff_a = p_f32(nums, "diff_a", 1.0).clamp(0.05, 1.5);
    let diff_b = p_f32(nums, "diff_b", 0.5).clamp(0.01, 1.0);
    let dt_req = p_f32(nums, "dt", 0.9).clamp(0.05, 1.0);
    let periodic = p_str(strs, "boundary", "clamp") == "periodic";
    let render_style = p_str(strs, "render_style", "ink_threshold");

    // Exact longest-edge aspect-preserving grid cap (fixes Audit §7.8 rounding bug!)
    let longest = w.max(h).max(1) as f32;
    let gscale = (grid_cap as f32 / longest).min(1.0);
    let gw = ((w as f32 * gscale).round() as usize).clamp(1, grid_cap as usize);
    let gh = ((h as f32 * gscale).round() as usize).clamp(1, grid_cap as usize);
    let n = gw * gh;

    let mut luma = vec![0.0f32; n];
    for y in 0..gh {
        let sy = ((y as u64 * h as u64) / gh as u64).min(h as u64 - 1) as usize;
        for x in 0..gw {
            let sx = ((x as u64 * w as u64) / gw as u64).min(w as u64 - 1) as usize;
            let o = (sy * w as usize + sx) * 4;
            luma[y * gw + x] = luma_rec709(src[o] as f32 / 255.0, src[o + 1] as f32 / 255.0, src[o + 2] as f32 / 255.0);
        }
    }

    let field_u: Vec<f32> = if sim_mode == "gray_scott_live" {
        // True Gray-Scott 9-point Laplacian PDE with CFL-safe substepping & persistent A/B fields
        let mut local_a;
        let mut local_b;
        let (a_ref, b_ref, should_step) = if let Some(ref mut st) = state {
            st.check_frame_reset(ctx.frame_idx, w, h);
            let need_init = st.rd_gw != gw || st.rd_gh != gh || st.rd_a.len() != n;
            if need_init {
                st.rd_gw = gw;
                st.rd_gh = gh;
                st.rd_a = vec![1.0f32; n];
                st.rd_b = vec![0.0f32; n];
                for y in 0..gh {
                    for x in 0..gw {
                        let i = y * gw + x;
                        let rnd = krita_noise_2d(x as i32, y as i32, 0x65A7_0001);
                        let seed_b = if (1.0 - luma[i]) * 0.8 + rnd * 0.4 > 0.72 { 0.85 } else { 0.0 };
                        st.rd_b[i] = seed_b;
                        st.rd_a[i] = (1.0 - seed_b * 0.5).clamp(0.0, 1.0);
                    }
                }
                st.rd_last_frame = None;
            }
            let advance = st.rd_last_frame != Some(ctx.frame_idx);
            if advance {
                st.rd_last_frame = Some(ctx.frame_idx);
                st.last_frame_idx = Some(ctx.frame_idx);
            }
            (&mut st.rd_a, &mut st.rd_b, advance)
        } else {
            local_a = vec![1.0f32; n];
            local_b = vec![0.0f32; n];
            for y in 0..gh {
                for x in 0..gw {
                    let i = y * gw + x;
                    let rnd = krita_noise_2d(x as i32, y as i32, 0x65A7_0001);
                    let seed_b = if (1.0 - luma[i]) * 0.8 + rnd * 0.4 > 0.72 { 0.85 } else { 0.0 };
                    local_b[i] = seed_b;
                    local_a[i] = (1.0 - seed_b * 0.5).clamp(0.0, 1.0);
                }
            }
            (&mut local_a, &mut local_b, true)
        };

        if should_step {
            // CFL stability guard: explicit 9-point Laplacian stays stable when max(Da,Db)*dt <= 0.24
            let max_d = diff_a.max(diff_b).max(0.05);
            let substeps = ((dt_req * max_d) / 0.24).ceil().max(1.0) as usize;
            let dt = dt_req / substeps as f32;
            let total_steps = iterations * substeps;
            let mut next_a = vec![0.0f32; n];
            let mut next_b = vec![0.0f32; n];

            let idx_at = |x: i32, y: i32| -> usize {
                let cx = if periodic { x.rem_euclid(gw as i32) } else { x.clamp(0, gw as i32 - 1) };
                let cy = if periodic { y.rem_euclid(gh as i32) } else { y.clamp(0, gh as i32 - 1) };
                cy as usize * gw + cx as usize
            };

            for _ in 0..total_steps {
                next_a
                    .par_chunks_exact_mut(gw)
                    .zip(next_b.par_chunks_exact_mut(gw))
                    .enumerate()
                    .for_each(|(y, (row_a, row_b))| {
                        let yi = y as i32;
                        for x in 0..gw {
                            let xi = x as i32;
                            let i = y * gw + x;
                            let a = a_ref[i];
                            let b = b_ref[i];
                            let lap_a = -a
                                + 0.20 * (a_ref[idx_at(xi - 1, yi)] + a_ref[idx_at(xi + 1, yi)]
                                        + a_ref[idx_at(xi, yi - 1)] + a_ref[idx_at(xi, yi + 1)])
                                + 0.05 * (a_ref[idx_at(xi - 1, yi - 1)] + a_ref[idx_at(xi + 1, yi - 1)]
                                        + a_ref[idx_at(xi - 1, yi + 1)] + a_ref[idx_at(xi + 1, yi + 1)]);
                            let lap_b = -b
                                + 0.20 * (b_ref[idx_at(xi - 1, yi)] + b_ref[idx_at(xi + 1, yi)]
                                        + b_ref[idx_at(xi, yi - 1)] + b_ref[idx_at(xi, yi + 1)])
                                + 0.05 * (b_ref[idx_at(xi - 1, yi - 1)] + b_ref[idx_at(xi + 1, yi - 1)]
                                        + b_ref[idx_at(xi - 1, yi + 1)] + b_ref[idx_at(xi + 1, yi + 1)]);
                            let abb = a * b * b;
                            // Subtle image-guided feed modulation
                            let f_loc = (feed + (0.5 - luma[i]) * 0.012 * edge_guide).clamp(0.004, 0.11);
                            let da = diff_a * lap_a - abb + f_loc * (1.0 - a);
                            let db = diff_b * lap_b + abb - (kill + f_loc) * b;
                            let na = (a + dt * da).clamp(0.0, 1.0);
                            let nb = (b + dt * db).clamp(0.0, 1.0);
                            row_a[x] = if na.is_finite() { na } else { 1.0 };
                            row_b[x] = if nb.is_finite() { nb } else { 0.0 };
                        }
                    });
                a_ref.copy_from_slice(&next_a);
                b_ref.copy_from_slice(&next_b);
            }
        }
        // Visualize chemical B concentration (high in grown coral patterns)
        b_ref.iter().map(|&b| (b * 2.2).clamp(0.0, 1.0)).collect()
    } else {
        // Fast stateless Turing local-activation / lateral-inhibition snapshot
        let mut u = vec![0.0f32; n];
        for y in 0..gh {
            for x in 0..gw {
                let i = y * gw + x;
                let rnd = (krita_noise_2d(x as i32, y as i32, 0x7051_B101) - 0.5) * 0.42;
                u[i] = ((1.0 - luma[i]) * 0.72 + 0.14 + rnd).clamp(0.0, 1.0);
            }
        }
        let passes = (iterations / 2).clamp(4, 24);
        let sigma_a = 1.1;
        let sigma_i = if feed > 0.045 { 2.4 } else { 3.1 };
        let react_step = (1.35 + (kill - 0.055) * 14.0).clamp(0.7, 2.4);
        let guide_w = (0.14 * edge_guide).clamp(0.0, 0.35);
        for _ in 0..passes {
            let act = separable_gaussian_f32(&u, gw as u32, gh as u32, sigma_a);
            let inh = separable_gaussian_f32(&u, gw as u32, gh as u32, sigma_i);
            u.par_iter_mut().enumerate().for_each(|(i, val)| {
                let target = (1.0 - luma[i]) - 0.5;
                *val = (*val + (act[i] - inh[i]) * react_step + target * guide_w).clamp(0.0, 1.0);
            });
        }
        u
    };

    let (dark, light) = palette_endpoints(palette);
    let default_stops = floral_spectral_stops();
    let grad_lut = CompiledGradient::compile(
        if gradient.is_empty() { &default_stops } else { gradient },
        GradientInterp::LinearRgb,
    );

    let mut out = vec![0u8; src.len()];
    let wi = w as usize;
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let fy = (y as f32 / h.max(1) as f32) * (gh - 1) as f32;
        for x in 0..wi {
            let fx = (x as f32 / w.max(1) as f32) * (gw - 1) as f32;
            let uv = sample_f32_bilinear(&field_u, gw, gh, fx, fy);
            let lv = sample_f32_bilinear(&luma, gw, gh, fx, fy);
            let o = x * 4;
            match render_style {
                "smooth_chem" => {
                    let t = (1.0 - uv).clamp(0.0, 1.0);
                    for ch in 0..3 {
                        row[o + ch] = (dark[ch] as f32 * (1.0 - t) + light[ch] as f32 * t).round() as u8;
                    }
                }
                "emboss" => {
                    let gx = sample_f32_bilinear(&field_u, gw, gh, fx + 1.0, fy) - uv;
                    let gy = sample_f32_bilinear(&field_u, gw, gh, fx, fy + 1.0) - uv;
                    let shade = (0.5 + (gx + gy) * 3.5 + (uv - 0.5) * 0.6).clamp(0.0, 1.0);
                    for ch in 0..3 {
                        row[o + ch] = (dark[ch] as f32 * (1.0 - shade) + light[ch] as f32 * shade).round() as u8;
                    }
                }
                "gradient" => {
                    let c = grad_lut.sample_linear(uv);
                    row[o] = (linear_to_srgb(c[0]) * 255.0).round() as u8;
                    row[o + 1] = (linear_to_srgb(c[1]) * 255.0).round() as u8;
                    row[o + 2] = (linear_to_srgb(c[2]) * 255.0).round() as u8;
                }
                _ => {
                    let ink = if sim_mode == "turing_snapshot" && lv > 0.94 {
                        0.0
                    } else {
                        ((uv - (0.36 + lv * 0.25)) * 12.0 + 0.5).clamp(0.0, 1.0)
                    };
                    let t = 1.0 - ink;
                    for ch in 0..3 {
                        row[o + ch] = (dark[ch] as f32 * (1.0 - t) + light[ch] as f32 * t).round() as u8;
                    }
                }
            }
            row[o + 3] = src[(y * wi + x) * 4 + 3];
        }
    });
    out
}

// ---------------------------------------------------------------------------
// 11. Datamosh V2 (3 Modes, Separate Prev-Input/Prev-Output, Motion-Only, Cut Reset — Audit §7.9)
// ---------------------------------------------------------------------------

pub fn fx_datamosh_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
    mut state: Option<&mut LayerTemporalState>,
) -> Vec<u8> {
    let total_bytes = (w as usize) * (h as usize) * 4;
    if w == 0 || h == 0 || src.len() < total_bytes {
        return src.to_vec();
    }
    let src = &src[..total_bytes];
    let smear = p_f32(nums, "smear", 0.78).clamp(0.0, 0.995);
    if smear <= 1e-4 {
        return src.to_vec();
    }
    let mode = p_str(strs, "mode", "optical_flow");
    let flow_scale = p_f32(nums, "flow_scale", 16.0).clamp(-64.0, 64.0);
    let decay = p_f32(nums, "decay", 0.20).clamp(0.0, 1.0);
    let half_life_s = p_f32(nums, "half_life_s", 0.45).clamp(0.01, 10.0);
    let motion_only = p_f32(nums, "motion_only", 1.0) >= 0.5;
    let block_size = p_f32(nums, "block_size", 16.0).round().clamp(4.0, 64.0) as usize;
    let cut_thresh = p_f32(nums, "cut_reset_thresh", 0.42).clamp(0.0, 1.0);
    let show_vectors = p_str(strs, "diagnostic", "final") == "vectors";

    let wi = w as usize;
    let hi = h as usize;
    let dt_s = (1.0 / ctx.fps.max(1.0)) as f32;
    let half_life_retain = smear * 0.5f32.powf(dt_s / half_life_s);

    // Check per-layer temporal state (same-frame idempotent, backward-seek reset, scene-cut reset!)
    let mut is_same_frame = false;
    if let Some(ref mut st) = state {
        st.check_frame_reset(ctx.frame_idx, w, h);
        is_same_frame = st.last_frame_idx == Some(ctx.frame_idx);
        if !is_same_frame && cut_thresh > 0.01 {
            if let Some(prev_in) = st.prev_input_before(ctx.frame_idx, src.len()) {
                let step = (wi * hi / 2048).max(1);
                let mut diff_sum = 0.0f64;
                let mut cnt = 0usize;
                let mut i = 0usize;
                while i < wi * hi {
                    let o = i * 4;
                    let l0 = luma_rec709(src[o] as f32 / 255.0, src[o + 1] as f32 / 255.0, src[o + 2] as f32 / 255.0);
                    let l1 = luma_rec709(prev_in[o] as f32 / 255.0, prev_in[o + 1] as f32 / 255.0, prev_in[o + 2] as f32 / 255.0);
                    diff_sum += (l0 - l1).abs() as f64;
                    cnt += 1;
                    i += step;
                }
                if (diff_sum / cnt.max(1) as f64) as f32 > cut_thresh {
                    // Scene cut detected -> cleanly reset previous output!
                    st.prev_output = None;
                    st.prev_input = None;
                    st.prev_prev_output = None;
                    st.prev_prev_input = None;
                }
            }
        }
    }

    // QA-033: Always read strictly from prior frame (`< ctx.frame_idx`) so repeated same-frame
    // renders are 100% byte-identical and never double-advance feedback history!
    let (prev_in_opt, prev_out_opt): (Option<&[u8]>, Option<&[u8]>) = match state {
        Some(ref st) => (
            st.prev_input_before(ctx.frame_idx, src.len()),
            st.prev_output_before(ctx.frame_idx, src.len()),
        ),
        None => (None, None),
    };

    let prev_in = prev_in_opt.unwrap_or(src);
    let prev_out = prev_out_opt.unwrap_or(src);
    let has_prev = prev_in_opt.is_some();

    let mb_w = ((wi + block_size - 1) / block_size).max(1);
    let mb_h = ((hi + block_size - 1) / block_size).max(1);

    // Compute per-macroblock backward flow vector (prev_coord = cur_coord + flow)
    let mv: Vec<(f32, f32, f32)> = (0..mb_w * mb_h)
        .into_par_iter()
        .map(|bid| {
            let bx = bid % mb_w;
            let by = bid / mb_w;
            let x0 = bx * block_size;
            let y0 = by * block_size;
            let x1 = (x0 + block_size).min(wi);
            let y1 = (y0 + block_size).min(hi);

            if mode == "block_mosh" && has_prev {
                // True SAD block search between current input and previous input
                let mut best_dx = 0i32;
                let mut best_dy = 0i32;
                let mut zero_sad = 0u32;
                let stride = (block_size / 4).max(1);
                for yy in (y0..y1).step_by(stride) {
                    for xx in (x0..x1).step_by(stride) {
                        let o = (yy * wi + xx) * 4;
                        zero_sad += (src[o] as i32 - prev_in[o] as i32).unsigned_abs()
                            + (src[o + 1] as i32 - prev_in[o + 1] as i32).unsigned_abs()
                            + (src[o + 2] as i32 - prev_in[o + 2] as i32).unsigned_abs();
                    }
                }
                if motion_only && zero_sad < 24 {
                    return (0.0, 0.0, 0.0);
                }
                let mut best_sad = zero_sad;
                let search = 8i32;
                for sdy in (-search..=search).step_by(2) {
                    for sdx in (-search..=search).step_by(2) {
                        if sdx == 0 && sdy == 0 { continue; }
                        let mut sad = 0u32;
                        for yy in (y0..y1).step_by(stride) {
                            let py = (yy as i32 + sdy).clamp(0, hi as i32 - 1) as usize;
                            for xx in (x0..x1).step_by(stride) {
                                let px = (xx as i32 + sdx).clamp(0, wi as i32 - 1) as usize;
                                let o1 = (yy * wi + xx) * 4;
                                let o2 = (py * wi + px) * 4;
                                sad += (src[o1] as i32 - prev_in[o2] as i32).unsigned_abs()
                                    + (src[o1 + 1] as i32 - prev_in[o2 + 1] as i32).unsigned_abs()
                                    + (src[o1 + 2] as i32 - prev_in[o2 + 2] as i32).unsigned_abs();
                            }
                        }
                        if sad + 16 < best_sad {
                            best_sad = sad;
                            best_dx = sdx;
                            best_dy = sdy;
                        }
                    }
                }
                let mult = flow_scale / 8.0;
                let mag = ((zero_sad as f32) / (16.0 * 765.0)).clamp(0.0, 1.0);
                return (best_dx as f32 * mult, best_dy as f32 * mult, mag);
            }

            // Lucas-Kanade least-squares local optical flow (or feedback gradient smear)
            let mut sxx = 0.0f32;
            let mut syy = 0.0f32;
            let mut sxy = 0.0f32;
            let mut sxt = 0.0f32;
            let mut syt = 0.0f32;
            let mut dt_abs_sum = 0.0f32;
            let mut gx_sum = 0.0f32;
            let mut gy_sum = 0.0f32;
            let mut cnt = 0.0f32;
            let luma_at = |buf: &[u8], xx: usize, yy: usize| -> f32 {
                let o = (yy.min(hi - 1) * wi + xx.min(wi - 1)) * 4;
                luma_rec709(buf[o] as f32 / 255.0, buf[o + 1] as f32 / 255.0, buf[o + 2] as f32 / 255.0)
            };
            let stride = (block_size / 4).max(1);
            for yy in (y0..y1).step_by(stride) {
                for xx in (x0..x1).step_by(stride) {
                    let gx = 0.5 * (luma_at(src, xx + 1, yy) - luma_at(src, xx.saturating_sub(1), yy));
                    let gy = 0.5 * (luma_at(src, xx, yy + 1) - luma_at(src, xx, yy.saturating_sub(1)));
                    let dt = luma_at(src, xx, yy) - luma_at(prev_in, xx, yy);
                    sxx += gx * gx;
                    syy += gy * gy;
                    sxy += gx * gy;
                    sxt += gx * dt;
                    syt += gy * dt;
                    dt_abs_sum += dt.abs();
                    gx_sum += gx;
                    gy_sum += gy;
                    cnt += 1.0;
                }
            }
            let mean_dt = dt_abs_sum / cnt.max(1.0);
            if mode == "feedback_smear" || !has_prev {
                if motion_only && has_prev && mean_dt < 0.008 {
                    return (0.0, 0.0, 0.0);
                }
                let gx_m = gx_sum / cnt.max(1.0);
                let gy_m = gy_sum / cnt.max(1.0);
                let scale = if !has_prev && motion_only { 0.0 } else { flow_scale * 2.4 };
                return (
                    (gx_m * scale).clamp(-64.0, 64.0),
                    (gy_m * scale).clamp(-64.0, 64.0),
                    mean_dt.clamp(0.0, 1.0),
                );
            }
            if motion_only && mean_dt < 0.008 {
                return (0.0, 0.0, 0.0);
            }
            let reg = 0.005f32;
            let a = sxx + reg;
            let d = syy + reg;
            let det = (a * d - sxy * sxy).max(1e-5);
            // Backward flow vector pointing from current pixel back to previous pixel
            let vx = (-(d * sxt - sxy * syt) / det * flow_scale * 0.65).clamp(-64.0, 64.0);
            let vy = (-(-sxy * sxt + a * syt) / det * flow_scale * 0.65).clamp(-64.0, 64.0);
            (vx, vy, mean_dt.clamp(0.0, 1.0))
        })
        .collect();

    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let by = (y / block_size).min(mb_h - 1);
        for x in 0..wi {
            let bx = (x / block_size).min(mb_w - 1);
            let (vx, vy, mag) = mv[by * mb_w + bx];
            let o = x * 4;
            if show_vectors {
                let si = (y * wi + x) * 4;
                row[o] = ((vx / 24.0 * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
                row[o + 1] = ((vy / 24.0 * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
                row[o + 2] = (mag * 255.0).clamp(0.0, 255.0) as u8;
                row[o + 3] = src[si + 3];
                continue;
            }
            if motion_only && has_prev && vx.abs() < 1e-4 && vy.abs() < 1e-4 && mag < 0.008 {
                let si = (y * wi + x) * 4;
                row[o..o + 4].copy_from_slice(&src[si..si + 4]);
                continue;
            }
            let warped = sample_rgba_bilinear_premul(prev_out, w, h, x as f32 + vx, y as f32 + vy, BorderMode::Clamp);
            let keep = (half_life_retain * (1.0 - decay * mag) * warped[3]).clamp(0.0, 0.99);
            let si = (y * wi + x) * 4;
            for ch in 0..3 {
                let s_c = src[si + ch] as f32 / 255.0;
                row[o + ch] = ((warped[ch] * keep + s_c * (1.0 - keep)) * 255.0).round().clamp(0.0, 255.0) as u8;
            }
            row[o + 3] = src[si + 3];
        }
    });

    // Commit state cleanly without double-advancing on same-frame re-renders (QA-033!)
    if let Some(st) = state {
        st.commit_io(
            ctx.frame_idx,
            Some(src.to_vec()),
            if show_vectors { None } else { Some(out.clone()) },
        );
        if !is_same_frame && ctx.frame_idx % 15 == 0 {
            st.save_checkpoint(ctx.frame_idx, 8);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 12. Slit-Scan V2 (Per-Layer History Ring, Linear Temporal Interp, 6 Maps — Audit §7.10)
// ---------------------------------------------------------------------------

pub fn fx_slit_scan_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
    mut state: Option<&mut LayerTemporalState>,
) -> Vec<u8> {
    let max_delay = p_f32(nums, "depth", 24.0).clamp(0.0, 60.0);
    let min_delay = p_f32(nums, "min_delay", 0.0).clamp(0.0, max_delay);
    let legacy_map = p_f32(nums, "map_mode", 1.0).round() as i32;
    let default_map = match legacy_map {
        0 => "vertical",
        2 => "radial",
        _ => "sine",
    };
    let time_map = p_str(strs, "time_map", default_map);
    let freq = p_f32(nums, "freq", 2.0).clamp(0.1, 16.0);
    let angle = p_f32(nums, "angle_deg", 0.0).to_radians();
    let phase = p_f32(nums, "phase", 0.0);
    let interp_linear = p_str(strs, "interp", "linear") == "linear";
    let invert_map = p_f32(nums, "invert_map", 0.0) >= 0.5;
    let show_map = p_f32(nums, "show_map", 0.0) >= 0.5;

    // Record pre-layer input immediately before sampling (per-layer isolated & idempotent!)
    if let Some(ref mut st) = state {
        let cap = (max_delay.ceil() as usize + 4).clamp(4, 64);
        st.record_ring_input(ctx.frame_idx, ctx.time_seconds, src, w, h, cap);
    }

    if max_delay <= 1e-4 && !show_map {
        return src.to_vec();
    }

    let wi = w as usize;
    let hi = h as usize;
    let fw = wi.max(1) as f32;
    let fh = hi.max(1) as f32;
    let ca = angle.cos();
    let sa = angle.sin();

    let eval_map = |x: usize, y: usize| -> f32 {
        let nx = (x as f32 + 0.5) / fw;
        let ny = (y as f32 + 0.5) / fh;
        let rx = (nx - 0.5) * ca - (ny - 0.5) * sa + 0.5;
        let ry = (nx - 0.5) * sa + (ny - 0.5) * ca + 0.5;
        let raw = match time_map {
            "horizontal" => rx.clamp(0.0, 1.0),
            "diagonal" => ((rx + ry) * 0.5).clamp(0.0, 1.0),
            "sine" => (ry * freq * TAU + phase).sin() * 0.5 + 0.5,
            "radial" => {
                let dx = (nx - 0.5) * (fw / fh);
                let dy = ny - 0.5;
                ((dx.hypot(dy) * freq * 2.0 + phase / TAU).rem_euclid(1.0)).clamp(0.0, 1.0)
            }
            "luma" => {
                let o = (y * wi + x) * 4;
                luma_rec709(src[o] as f32 / 255.0, src[o + 1] as f32 / 255.0, src[o + 2] as f32 / 255.0)
            }
            _ => ry.clamp(0.0, 1.0), // "vertical"
        };
        if invert_map { 1.0 - raw } else { raw }
    };

    if show_map {
        let mut out = vec![0u8; src.len()];
        out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
            for x in 0..wi {
                let t = eval_map(x, y);
                let o = x * 4;
                row[o] = (smoothstep(0.2, 0.9, t) * 255.0) as u8;
                row[o + 1] = (smoothstep(0.0, 0.6, t) * (1.0 - smoothstep(0.6, 1.0, t)) * 255.0) as u8;
                row[o + 2] = ((1.0 - t) * 240.0) as u8;
                row[o + 3] = 255;
            }
        });
        return out;
    }

    if let Some(ref st) = state {
        let avail = st.ring.len();
        if avail >= 2 && st.w == w && st.h == h {
            let max_idx = (avail - 1) as f32;
            let mut out = vec![0u8; src.len()];
            out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
                for x in 0..wi {
                    let m = eval_map(x, y);
                    let lag_f = (min_delay + m * (max_delay - min_delay)).clamp(0.0, max_idx);
                    let o = x * 4;
                    let fo = (y * wi + x) * 4;
                    if interp_linear {
                        let l0 = lag_f.floor() as usize;
                        let l1 = (l0 + 1).min(avail - 1);
                        let frac = lag_f - l0 as f32;
                        let f0 = &st.ring[avail - 1 - l0].2;
                        let f1 = &st.ring[avail - 1 - l1].2;
                        for ch in 0..4 {
                            row[o + ch] = (f0[fo + ch] as f32 * (1.0 - frac) + f1[fo + ch] as f32 * frac).round() as u8;
                        }
                    } else {
                        let lag = (lag_f.round() as usize).min(avail - 1);
                        let fref = &st.ring[avail - 1 - lag].2;
                        row[o..o + 4].copy_from_slice(&fref[fo..fo + 4]);
                    }
                }
            });
            return out;
        }
    }

    // Still-image / 1-frame warmup spatial approximation fallback
    let amp = ((max_delay / 48.0).clamp(0.05, 1.5) * fw * 0.12).max(6.0);
    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            let m = eval_map(x, y);
            let off = (m - 0.5) * 2.0 * amp;
            let c = sample_rgba_nearest(src, w, h, x as f32 + off, y as f32, BorderMode::Clamp);
            let o = x * 4;
            row[o] = (c[0] * 255.0).round() as u8;
            row[o + 1] = (c[1] * 255.0).round() as u8;
            row[o + 2] = (c[2] * 255.0).round() as u8;
            row[o + 3] = (c[3] * 255.0).round() as u8;
        }
    });
    out
}

// ---------------------------------------------------------------------------
// 13. Video Feedback V2 (Zoom, Rotation, Offset, Hue Shift, Decay — Doc 3 §10.3)
// ---------------------------------------------------------------------------

pub fn fx_video_feedback_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
    mut state: Option<&mut LayerTemporalState>,
) -> Vec<u8> {
    let feedback = p_f32(nums, "feedback", 0.78).clamp(0.0, 0.99);
    let zoom = p_f32(nums, "zoom", 1.02).clamp(0.8, 1.25);
    let rot = p_f32(nums, "rotation_deg", 0.6).to_radians();
    let off_x = p_f32(nums, "offset_x", 0.0);
    let off_y = p_f32(nums, "offset_y", 0.0);
    let hue_shift = p_f32(nums, "hue_shift", 4.0).to_radians();
    let blend_mode = p_str(strs, "fb_blend", "screen");
    let border = BorderMode::from_name(p_str(strs, "border", "clamp"));

    if feedback <= 1e-4 {
        return src.to_vec();
    }

    let is_same_frame = if let Some(ref mut st) = state {
        st.check_frame_reset(ctx.frame_idx, w, h);
        st.last_frame_idx == Some(ctx.frame_idx)
    } else {
        false
    };

    let prev_opt: Option<&[u8]> = state
        .as_deref()
        .and_then(|st| st.prev_output_before(ctx.frame_idx, src.len()));

    let Some(prev) = prev_opt else {
        if let Some(st) = state {
            st.commit_io(ctx.frame_idx, None, Some(src.to_vec()));
            if !is_same_frame && ctx.frame_idx % 15 == 0 {
                st.save_checkpoint(ctx.frame_idx, 8);
            }
        }
        return src.to_vec();
    };

    let wi = w as usize;
    let hi = h as usize;
    let cx = wi as f32 * 0.5;
    let cy = hi as f32 * 0.5;
    let cr = rot.cos();
    let sr = rot.sin();
    let ch_cos = hue_shift.cos();
    let ch_sin = hue_shift.sin();

    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let dy = (y as f32 - cy) / zoom;
        for x in 0..wi {
            let dx = (x as f32 - cx) / zoom;
            let sx = dx * cr + dy * sr + cx - off_x;
            let sy = -dx * sr + dy * cr + cy - off_y;
            let mut fb = sample_rgba_bilinear(prev, w, h, sx, sy, border);
            if hue_shift.abs() > 1e-4 {
                let yv = 0.299 * fb[0] + 0.587 * fb[1] + 0.114 * fb[2];
                let iv = 0.596 * fb[0] - 0.274 * fb[1] - 0.322 * fb[2];
                let qv = 0.211 * fb[0] - 0.523 * fb[1] + 0.312 * fb[2];
                let ni = iv * ch_cos - qv * ch_sin;
                let nq = iv * ch_sin + qv * ch_cos;
                fb[0] = (yv + 0.956 * ni + 0.621 * nq).clamp(0.0, 1.0);
                fb[1] = (yv - 0.272 * ni - 0.647 * nq).clamp(0.0, 1.0);
                fb[2] = (yv - 1.106 * ni + 1.703 * nq).clamp(0.0, 1.0);
            }
            let si = (y * wi + x) * 4;
            let o = x * 4;
            for c in 0..3 {
                let s_v = src[si + c] as f32 / 255.0;
                let f_v = fb[c] * feedback;
                let fin = match blend_mode {
                    "add" => (s_v + f_v).min(1.0),
                    "max" => s_v.max(f_v),
                    "mix" => s_v * (1.0 - feedback) + fb[c] * feedback,
                    _ => 1.0 - (1.0 - s_v) * (1.0 - f_v),
                };
                row[o + c] = (fin * 255.0).round().clamp(0.0, 255.0) as u8;
            }
            row[o + 3] = src[si + 3];
        }
    });

    if let Some(st) = state {
        st.commit_io(ctx.frame_idx, None, Some(out.clone()));
        if !is_same_frame && ctx.frame_idx % 15 == 0 {
            st.save_checkpoint(ctx.frame_idx, 8);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 14. RGB Time Separation V2 (Independent R/G/B Frame Offsets — Doc 3 §10.3)
// ---------------------------------------------------------------------------

pub fn fx_rgb_time_split_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    ctx: &RenderContext,
    mut state: Option<&mut LayerTemporalState>,
) -> Vec<u8> {
    let lag_r = p_f32(nums, "lag_r", 0.0).round().clamp(0.0, 30.0) as usize;
    let lag_g = p_f32(nums, "lag_g", 3.0).round().clamp(0.0, 30.0) as usize;
    let lag_b = p_f32(nums, "lag_b", 6.0).round().clamp(0.0, 30.0) as usize;
    let max_lag = lag_r.max(lag_g).max(lag_b);

    if let Some(ref mut st) = state {
        st.record_ring_input(ctx.frame_idx, ctx.time_seconds, src, w, h, (max_lag + 4).clamp(4, 36));
    }
    if max_lag == 0 {
        return src.to_vec();
    }
    let Some(st) = state else {
        return src.to_vec();
    };
    let avail = st.ring.len();
    if avail < 2 || st.w != w || st.h != h {
        return src.to_vec();
    }
    let fr = &st.ring[avail - 1 - lag_r.min(avail - 1)].2;
    let fg = &st.ring[avail - 1 - lag_g.min(avail - 1)].2;
    let fb = &st.ring[avail - 1 - lag_b.min(avail - 1)].2;

    let mut out = vec![0u8; src.len()];
    let n_bytes = src.len() & !3;
    out[..n_bytes].par_chunks_mut(4096).enumerate().for_each(|(c, dst)| {
        let base = c * 4096;
        let len = dst.len();
        let fr_s = &fr[base..base + len];
        let fg_s = &fg[base..base + len];
        let fb_s = &fb[base..base + len];
        let src_s = &src[base..base + len];
        for i in (0..len).step_by(4) {
            dst[i] = fr_s[i];
            dst[i + 1] = fg_s[i + 1];
            dst[i + 2] = fb_s[i + 2];
            dst[i + 3] = src_s[i + 3];
        }
    });
    out
}

// ---------------------------------------------------------------------------
// 15. Frame Hold / Posterize Time V2 (Step / Average / Strobe / Trail — Doc 3 §10.1)
// ---------------------------------------------------------------------------

pub fn fx_frame_hold_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
    mut state: Option<&mut LayerTemporalState>,
) -> Vec<u8> {
    let hold_n = p_f32(nums, "hold_frames", 3.0).round().clamp(1.0, 60.0) as u32;
    let mode = p_str(strs, "hold_mode", "step");
    let trail_decay = p_f32(nums, "trail_decay", 0.72).clamp(0.0, 0.98);

    if hold_n <= 1 && mode == "step" {
        return src.to_vec();
    }
    let Some(ref mut st) = state else {
        return src.to_vec();
    };
    st.check_frame_reset(ctx.frame_idx, w, h);

    match mode {
        "average" => {
            st.record_ring_input(ctx.frame_idx, ctx.time_seconds, src, w, h, (hold_n as usize).clamp(2, 16));
            let cnt = st.ring.len().min(hold_n as usize).max(1);
            let frames: Vec<&[u8]> = ((st.ring.len() - cnt)..st.ring.len())
                .map(|k| st.ring[k].2.as_slice())
                .collect();
            let mut out = vec![0u8; src.len()];
            let inv = 1.0 / cnt as f32;
            out.par_chunks_mut(16384).enumerate().for_each(|(c, dst)| {
                let base = c * 16384;
                for (j, slot) in dst.iter_mut().enumerate() {
                    let i = base + j;
                    let mut sum = 0u32;
                    for frame in &frames {
                        sum += frame[i] as u32;
                    }
                    *slot = (sum as f32 * inv).round().clamp(0.0, 255.0) as u8;
                }
            });
            out
        }
        "trail" => {
            let out = if let Some(prev) = st.prev_output_before(ctx.frame_idx, src.len()) {
                let mut buf = vec![0u8; src.len()];
                let n_bytes = src.len() & !3;
                buf[..n_bytes].par_chunks_mut(4096).enumerate().for_each(|(c, dst)| {
                    let base = c * 4096;
                    let src_s = &src[base..base + dst.len()];
                    let prev_s = &prev[base..base + dst.len()];
                    for j in (0..dst.len()).step_by(4) {
                        dst[j] = (src_s[j] as f32).max(prev_s[j] as f32 * trail_decay).round().clamp(0.0, 255.0) as u8;
                        dst[j + 1] = (src_s[j + 1] as f32).max(prev_s[j + 1] as f32 * trail_decay).round().clamp(0.0, 255.0) as u8;
                        dst[j + 2] = (src_s[j + 2] as f32).max(prev_s[j + 2] as f32 * trail_decay).round().clamp(0.0, 255.0) as u8;
                        dst[j + 3] = src_s[j + 3];
                    }
                });
                buf
            } else {
                src.to_vec()
            };
            st.commit_io(ctx.frame_idx, None, Some(out.clone()));
            out
        }
        "strobe" => {
            let bucket = ctx.frame_idx / hold_n;
            if bucket % 2 == 1 {
                let mut out = vec![0u8; src.len()];
                let n_bytes = src.len() & !3;
                out[..n_bytes].par_chunks_mut(4096).enumerate().for_each(|(c, dst)| {
                    let base = c * 4096;
                    let src_s = &src[base..base + dst.len()];
                    for j in (0..dst.len()).step_by(4) {
                        dst[j + 3] = src_s[j + 3];
                    }
                });
                out
            } else {
                src.to_vec()
            }
        }
        _ => {
            let bucket_start = (ctx.frame_idx / hold_n) * hold_n;
            let need_refresh = match &st.held_frame {
                Some((hf, b)) => *hf != bucket_start || b.len() != src.len(),
                None => true,
            };
            if need_refresh || ctx.frame_idx == bucket_start {
                st.held_frame = Some((bucket_start, src.to_vec()));
            }
            st.last_frame_idx = Some(ctx.frame_idx);
            st.held_frame
                .as_ref()
                .map(|(_, b)| b.clone())
                .unwrap_or_else(|| src.to_vec())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::generate_test_image;

    #[test]
    fn fmam_engraving_rutt_v2_explicit_zero_phase_and_full_turn_closure() {
        let w = 96u32;
        let h = 64u32;
        let src = generate_test_image(w, h);
        let strs = HashMap::new();

        // 1. FmAmWave v2: phase_turns=0.0 at f=0, f=30, f=120 and phase_turns=1.0 match bit-identically!
        let mut fm0 = HashMap::new();
        fm0.insert("phase_turns".into(), 0.0);
        fm0.insert("phase_speed".into(), 0.0);
        let mut fm1 = fm0.clone();
        fm1.insert("phase_turns".into(), 1.0);
        let mut fmq = fm0.clone();
        fmq.insert("phase_turns".into(), 0.25);

        let a_f0 = fx_fm_am_wave_v2(&src, w, h, &fm0, &strs, &[], None, &RenderContext::for_frame(0, 30.0, w, h));
        let a_f30 = fx_fm_am_wave_v2(&src, w, h, &fm0, &strs, &[], None, &RenderContext::for_frame(30, 30.0, w, h));
        let a_f120 = fx_fm_am_wave_v2(&src, w, h, &fm0, &strs, &[], None, &RenderContext::for_frame(120, 30.0, w, h));
        let a_p1 = fx_fm_am_wave_v2(&src, w, h, &fm1, &strs, &[], None, &RenderContext::for_frame(120, 30.0, w, h));
        let a_pq = fx_fm_am_wave_v2(&src, w, h, &fmq, &strs, &[], None, &RenderContext::for_frame(30, 30.0, w, h));
        assert_eq!(a_f0, a_f30);
        assert_eq!(a_f0, a_f120);
        assert_eq!(a_f0, a_p1);
        assert_ne!(a_f0, a_pq);

        // 2. Engraving v2: line_count 96 -> 249 and cross_thresh 0.45 -> 0.716 + phase closure!
        let mut eng96 = HashMap::new();
        eng96.insert("line_count".into(), 96.0);
        eng96.insert("phase_turns".into(), 0.0);
        let mut eng249 = eng96.clone();
        eng249.insert("line_count".into(), 249.0);
        let mut eng_p1 = eng96.clone();
        eng_p1.insert("phase_turns".into(), 1.0);

        let e96 = fx_engraving_v2(&src, w, h, &eng96, &[], None);
        let e249 = fx_engraving_v2(&src, w, h, &eng249, &[], None);
        let ep1 = fx_engraving_v2(&src, w, h, &eng_p1, &[], None);
        assert_ne!(e96, e249, "Engraving line_count 96 -> 249 must change rendered strokes even at 96x64");
        assert_eq!(e96, ep1, "Engraving phase_turns 0.0 and 1.0 must match bit-identically");

        let mut x1 = eng96.clone();
        x1.insert("crosshatch".into(), 1.0);
        x1.insert("cross_thresh".into(), 0.45);
        let mut x2 = x1.clone();
        x2.insert("cross_thresh".into(), 0.716);
        assert_ne!(
            fx_engraving_v2(&src, w, h, &x1, &[], None),
            fx_engraving_v2(&src, w, h, &x2, &[], None),
            "Engraving cross_thresh 0.45 -> 0.716 must change crosshatched region"
        );
    }

    #[test]
    fn voronoi_cell_border_relax_iters_pixelsort_and_rutt_gap_break_work() {
        let w = 96u32;
        let h = 64u32;
        let src = generate_test_image(w, h);
        let ctx = RenderContext::for_frame(0, 30.0, w, h);

        // VoronoiStipple: Cell Border (`border_width` & `cell_border`) and `relax_iters` work in default mode!
        let mut v0 = HashMap::new();
        v0.insert("border_width".into(), 0.0);
        let mut v_b = HashMap::new();
        v_b.insert("border_width".into(), 2.31);
        assert_ne!(
            fx_voronoi_v2(&src, w, h, &v0, &HashMap::new(), None),
            fx_voronoi_v2(&src, w, h, &v_b, &HashMap::new(), None),
            "VoronoiStipple border_width 0 -> 2.31 must render polygon borders in default mode"
        );

        let mut vr3 = HashMap::new();
        vr3.insert("relax_iters".into(), 3.0);
        let mut vr6 = HashMap::new();
        vr6.insert("relax_iters".into(), 6.0);
        assert_ne!(
            fx_voronoi_v2(&src, w, h, &vr3, &HashMap::new(), None),
            fx_voronoi_v2(&src, w, h, &vr6, &HashMap::new(), None),
            "VoronoiStipple relax_iters 3 -> 6 must relax seed centroids"
        );

        // PixelSort: `vertical` legacy toggle works even when `direction` is pre-populated to `"horizontal"`!
        let mut ps_strs = HashMap::new();
        ps_strs.insert("direction".into(), "horizontal".into());
        let mut ps_h = HashMap::new();
        ps_h.insert("vertical".into(), 0.0);
        let mut ps_v = HashMap::new();
        ps_v.insert("vertical".into(), 0.77);
        assert_ne!(
            fx_pixel_sort_v2(&src, w, h, &ps_h, &ps_strs),
            fx_pixel_sort_v2(&src, w, h, &ps_v, &ps_strs),
            "PixelSort vertical 0 -> 0.77 must switch horizontal default to vertical"
        );

        // RuttEtra: `gap_break` 0 -> 0.616 breaks cliff segments, and 3D camera yaw/pitch/fov work in perspective_3d!
        let mut re0 = HashMap::new();
        re0.insert("gap_break".into(), 0.0);
        let mut re_gb = HashMap::new();
        re_gb.insert("gap_break".into(), 0.616);
        assert_ne!(
            fx_rutt_etra_v2(&src, w, h, &re0, &HashMap::new(), &[], &ctx),
            fx_rutt_etra_v2(&src, w, h, &re_gb, &HashMap::new(), &[], &ctx),
            "RuttEtra gap_break 0 -> 0.616 must break elevation cliffs"
        );

        let mut re_3d_strs = HashMap::new();
        re_3d_strs.insert("mode".into(), "perspective_3d".into());
        let mut c0 = HashMap::new();
        c0.insert("yaw_deg".into(), 0.0);
        let mut c1 = HashMap::new();
        c1.insert("camera_yaw".into(), -35.1);
        assert_ne!(
            fx_rutt_etra_v2(&src, w, h, &c0, &re_3d_strs, &[], &ctx),
            fx_rutt_etra_v2(&src, w, h, &c1, &re_3d_strs, &[], &ctx),
            "RuttEtra camera_yaw / yaw_deg must rotate 3D terrain"
        );
    }

    #[test]
    fn datamosh_v2_preserves_per_pixel_alpha_and_handles_tiny_dimensions() {
        for (w, h) in [(1u32, 1u32), (1, 9), (9, 1), (24, 18)] {
            let mut f0 = vec![0u8; (w * h * 4) as usize];
            let mut f1 = vec![0u8; (w * h * 4) as usize];
            for y in 0..h {
                for x in 0..w {
                    let o = ((y * w + x) * 4) as usize;
                    let a = ((y * 73 + x * 41) % 256) as u8;
                    f0[o] = 250;
                    f0[o + 1] = 20;
                    f0[o + 2] = 200;
                    f0[o + 3] = if y == 0 { 0 } else { a };
                    f1[o] = ((x * 37 + 40) % 256) as u8;
                    f1[o + 1] = ((y * 53 + 90) % 256) as u8;
                    f1[o + 2] = 110;
                    f1[o + 3] = a;
                }
            }
            let mut st = LayerTemporalState::default();
            let mut nums = HashMap::new();
            nums.insert("smear".into(), 0.85);
            nums.insert("motion_only".into(), 0.0);
            let _ = fx_datamosh_v2(&f0, w, h, &nums, &HashMap::new(), &RenderContext::for_frame(0, 30.0, w, h), Some(&mut st));
            let out1 = fx_datamosh_v2(&f1, w, h, &nums, &HashMap::new(), &RenderContext::for_frame(1, 30.0, w, h), Some(&mut st));
            assert_eq!(out1.len(), f1.len());
            for px_i in 0..(w * h) as usize {
                assert_eq!(
                    out1[px_i * 4 + 3],
                    f1[px_i * 4 + 3],
                    "Datamosh v2 corrupted per-pixel alpha at {w}x{h} idx={px_i}"
                );
            }
        }
    }
}
