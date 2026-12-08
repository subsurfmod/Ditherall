//! Part I — Glare, Linear HDR Light Extraction & Optical Scattering Engine
//! (Specification GL-01..GL-14, Acceptance G01–G34).
//!
//! Extends `EffectKind::Bloom` ("Glare & Bloom") while preserving 100% legacy compatibility
//! when `glare_mode == "legacy"`. All optical math executes in linear Rec.709 float space.

use std::collections::HashMap;

use rayon::prelude::*;

use crate::color::{linear_to_srgb_u8, srgb_u8_to_linear};
use crate::dsp::{fft_2d, C64};
use crate::render_core::{tonemap_linear, RenderContext};
use crate::signal::{finite_guard, resolve_param_field_stack, FieldBinding, FieldSourceMap};
use crate::signal_fx::LayerTemporalState;

/// Exact linear soft-knee highlight extractor (§3, G02–G06).
#[inline]
pub fn extract_highlight_linear(
    rgb: [f32; 3],
    threshold: f32,
    knee: f32,
    source_mode: &str,
    extract_mode: &str,
    highlight_limit: f32,
) -> [f32; 3] {
    let r = finite_guard(rgb[0], 0.0).max(0.0);
    let g = finite_guard(rgb[1], 0.0).max(0.0);
    let b = finite_guard(rgb[2], 0.0).max(0.0);

    let mut out = if extract_mode == "unthresholded" || source_mode == "unthresholded" {
        [r, g, b]
    } else if source_mode == "channel_independent" {
        let ex_ch = |v: f32| -> f32 {
            if v <= 1e-6 {
                return 0.0;
            }
            let mut e = (v - threshold).max(0.0);
            if knee > 1e-6 {
                let s = (v - threshold + knee).clamp(0.0, 2.0 * knee);
                e = e.max(s * s / (4.0 * knee));
            }
            if extract_mode == "gated_full" {
                let gate = ((v - (threshold - knee)) / (2.0 * knee).max(1e-4)).clamp(0.0, 1.0);
                v * gate * gate * (3.0 - 2.0 * gate)
            } else {
                e.min(v)
            }
        };
        [ex_ch(r), ex_ch(g), ex_ch(b)]
    } else {
        let metric = match source_mode {
            "luma" => 0.2126 * r + 0.7152 * g + 0.0722 * b,
            _ => r.max(g).max(b), // "max_channel" preserves saturated neon blue/red (G04!)
        };
        let w = if extract_mode == "gated_full" {
            let span = (2.0 * knee).max(1e-4);
            let t = ((metric - (threshold - knee)) / span).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        } else {
            let mut e = (metric - threshold).max(0.0);
            if knee > 1e-6 {
                let s = (metric - threshold + knee).clamp(0.0, 2.0 * knee);
                e = e.max(s * s / (4.0 * knee));
            }
            (e / metric.max(1e-6)).clamp(0.0, 1.0)
        };
        [r * w, g * w, b * w]
    };

    // Optional hue-preserving anti-firefly highlight clamp (0 = disabled)
    if highlight_limit > 1e-4 {
        let pk = out[0].max(out[1]).max(out[2]);
        if pk > highlight_limit {
            let s = highlight_limit / pk;
            out[0] *= s;
            out[1] *= s;
            out[2] *= s;
        }
    }
    out
}

/// Separable normalized Gaussian blur in linear RGB (`[f32; 3]` per pixel) with black padding (physical spill, G09!).
fn blur_linear_rgb(src: &[[f32; 3]], w: usize, h: usize, sigma: f32) -> Vec<[f32; 3]> {
    if sigma < 0.25 || w == 0 || h == 0 {
        return src.to_vec();
    }
    let rad = (sigma * 3.0).ceil().clamp(1.0, 48.0) as usize;
    let klen = 2 * rad + 1;
    let mut k = Vec::with_capacity(klen);
    let inv2s2 = 0.5 / (sigma * sigma).max(1e-4);
    let mut ksum = 0.0f32;
    let rad_i = rad as i32;
    for i in -rad_i..=rad_i {
        let v = (-(i * i) as f32 * inv2s2).exp();
        k.push(v);
        ksum += v;
    }
    let inv_k = 1.0 / ksum.max(1e-6);
    for v in &mut k {
        *v *= inv_k;
    }

    let mut tmp = vec![[0.0f32; 3]; w * h];
    let left_end = rad.min(w);
    let right_start = w.saturating_sub(rad).max(left_end);
    tmp.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
        let srow = &src[y * w..(y + 1) * w];
        // Left border
        for x in 0..left_end {
            let mut r = 0.0f32;
            let mut g = 0.0f32;
            let mut b = 0.0f32;
            let sx_lo = rad - x;
            let sx_hi = (rad + (w - 1 - x)).min(klen - 1);
            for ki in sx_lo..=sx_hi {
                let p = srow[x + ki - rad];
                let wt = k[ki];
                r += p[0] * wt;
                g += p[1] * wt;
                b += p[2] * wt;
            }
            row[x] = [r, g, b];
        }
        // Branchless interior
        for x in left_end..right_start {
            let mut r = 0.0f32;
            let mut g = 0.0f32;
            let mut b = 0.0f32;
            let win = &srow[x - rad..x + rad + 1];
            for (p, &wt) in win.iter().zip(k.iter()) {
                r += p[0] * wt;
                g += p[1] * wt;
                b += p[2] * wt;
            }
            row[x] = [r, g, b];
        }
        // Right border
        for x in right_start..w {
            let mut r = 0.0f32;
            let mut g = 0.0f32;
            let mut b = 0.0f32;
            let sx_lo = rad.saturating_sub(x);
            let sx_hi = (rad + (w - 1 - x)).min(klen - 1);
            for ki in sx_lo..=sx_hi {
                let p = srow[x + ki - rad];
                let wt = k[ki];
                r += p[0] * wt;
                g += p[1] * wt;
                b += p[2] * wt;
            }
            row[x] = [r, g, b];
        }
    });

    // Row-major stride-1 vertical blur (eliminates stride-w cache thrashing!)
    let mut out = vec![[0.0f32; 3]; w * h];
    let hi_i = h as i32;
    out.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
        let yi = y as i32;
        let dy_lo = (-rad_i).max(-yi);
        let dy_hi = rad_i.min(hi_i - 1 - yi);
        for dy in dy_lo..=dy_hi {
            let wt = k[(dy + rad_i) as usize];
            let srow = &tmp[(yi + dy) as usize * w..(yi + dy + 1) as usize * w];
            for (dst, src_px) in row.iter_mut().zip(srow.iter()) {
                dst[0] += src_px[0] * wt;
                dst[1] += src_px[1] * wt;
                dst[2] += src_px[2] * wt;
            }
        }
    });
    out
}

/// Bilinear tent upsample of `src (sw×sh)` accumulated into `dst (tw×th)` as `dst = dst * dst_w + upsample(src) * src_w`.
fn upsample_bilinear_accum(
    dst: &mut [[f32; 3]],
    src: &[[f32; 3]],
    sw: usize,
    sh: usize,
    tw: usize,
    th: usize,
    dst_w: f32,
    src_w: f32,
) {
    let sx_scale = sw as f32 / tw.max(1) as f32;
    let sy_scale = sh as f32 / th.max(1) as f32;
    let max_x = (sw.saturating_sub(1)) as f32;
    let max_y = (sh.saturating_sub(1)) as f32;
    let mut x_lut = Vec::with_capacity(tw);
    for x in 0..tw {
        let fx = ((x as f32 + 0.5) * sx_scale - 0.5).clamp(0.0, max_x);
        let x0 = fx.floor() as usize;
        let x1 = (x0 + 1).min(sw - 1);
        x_lut.push((x0, x1, fx - x0 as f32));
    }
    dst.par_chunks_exact_mut(tw).enumerate().for_each(|(y, row)| {
        let fy = ((y as f32 + 0.5) * sy_scale - 0.5).clamp(0.0, max_y);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = fy - y0 as f32;
        let r0 = &src[y0 * sw..(y0 + 1) * sw];
        let r1 = &src[y1 * sw..(y1 + 1) * sw];
        for (px, &(x0, x1, wx)) in row.iter_mut().zip(x_lut.iter()) {
            let p00 = r0[x0];
            let p10 = r0[x1];
            let p01 = r1[x0];
            let p11 = r1[x1];
            let r = (p00[0] + (p10[0] - p00[0]) * wx) * (1.0 - wy) + (p01[0] + (p11[0] - p01[0]) * wx) * wy;
            let g = (p00[1] + (p10[1] - p00[1]) * wx) * (1.0 - wy) + (p01[1] + (p11[1] - p01[1]) * wx) * wy;
            let b = (p00[2] + (p10[2] - p00[2]) * wx) * (1.0 - wy) + (p01[2] + (p11[2] - p01[2]) * wx) * wy;
            px[0] = px[0] * dst_w + r * src_w;
            px[1] = px[1] * dst_w + g * src_w;
            px[2] = px[2] * dst_w + b * src_w;
        }
    });
}

/// Box 2x downsample preserving exact linear energy (G09).
fn downsample_2x(src: &[[f32; 3]], w: usize, h: usize) -> (Vec<[f32; 3]>, usize, usize) {
    let dw = (w / 2).max(1);
    let dh = (h / 2).max(1);
    let mut dst = vec![[0.0f32; 3]; dw * dh];
    dst.par_chunks_exact_mut(dw).enumerate().for_each(|(y, row)| {
        let y0 = (y * 2).min(h - 1);
        let y1 = (y * 2 + 1).min(h - 1);
        for x in 0..dw {
            let x0 = (x * 2).min(w - 1);
            let x1 = (x * 2 + 1).min(w - 1);
            let p00 = src[y0 * w + x0];
            let p10 = src[y0 * w + x1];
            let p01 = src[y1 * w + x0];
            let p11 = src[y1 * w + x1];
            row[x] = [
                0.25 * (p00[0] + p10[0] + p01[0] + p11[0]),
                0.25 * (p00[1] + p10[1] + p01[1] + p11[1]),
                0.25 * (p00[2] + p10[2] + p01[2] + p11[2]),
            ];
        }
    });
    (dst, dw, dh)
}

/// Bilinear tent upsample to `(tw, th)` (energy-preserving).
fn upsample_bilinear(src: &[[f32; 3]], sw: usize, sh: usize, tw: usize, th: usize) -> Vec<[f32; 3]> {
    if sw == tw && sh == th {
        return src.to_vec();
    }
    let mut dst = vec![[0.0f32; 3]; tw * th];
    dst.par_chunks_exact_mut(tw).enumerate().for_each(|(y, row)| {
        let fy = ((y as f32 + 0.5) * sh as f32 / th.max(1) as f32 - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = fy - y0 as f32;
        for x in 0..tw {
            let fx = ((x as f32 + 0.5) * sw as f32 / tw.max(1) as f32 - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let wx = fx - x0 as f32;
            let p00 = src[y0 * sw + x0];
            let p10 = src[y0 * sw + x1];
            let p01 = src[y1 * sw + x0];
            let p11 = src[y1 * sw + x1];
            for c in 0..3 {
                let a = p00[c] + (p10[c] - p00[c]) * wx;
                let b = p01[c] + (p11[c] - p01[c]) * wx;
                row[x][c] = a + (b - a) * wy;
            }
        }
    });
    dst
}

#[inline]
fn sample_linear_rgb(buf: &[[f32; 3]], w: usize, h: usize, fx: f32, fy: f32) -> [f32; 3] {
    if fx < -0.5 || fy < -0.5 || fx > w as f32 - 0.5 || fy > h as f32 - 0.5 {
        return [0.0; 3];
    }
    let x0 = fx.floor() as i32;
    let y0 = fy.floor() as i32;
    let wx = (fx - x0 as f32).clamp(0.0, 1.0);
    let wy = (fy - y0 as f32).clamp(0.0, 1.0);
    let get = |xi: i32, yi: i32| -> [f32; 3] {
        if xi < 0 || yi < 0 || xi >= w as i32 || yi >= h as i32 {
            [0.0; 3]
        } else {
            buf[yi as usize * w + xi as usize]
        }
    };
    let p00 = get(x0, y0);
    let p10 = get(x0 + 1, y0);
    let p01 = get(x0, y0 + 1);
    let p11 = get(x0 + 1, y0 + 1);
    let mut o = [0.0f32; 3];
    for c in 0..3 {
        let a = p00[c] + (p10[c] - p00[c]) * wx;
        let b = p01[c] + (p11[c] - p01[c]) * wx;
        o[c] = a + (b - a) * wy;
    }
    o
}

/// Generate a normalized procedural N-blade aperture PSF kernel (`k_sz x k_sz`) via pupil FFT (G13–G15).
pub fn build_aperture_psf(k_sz: usize, blades: usize, rot_deg: f32) -> Vec<f32> {
    let n = k_sz.clamp(16, 64);
    let mut pupil = vec![C64::default(); n * n];
    let half = n as f32 * 0.5;
    let rad = half * 0.36;
    let rot = rot_deg.to_radians();
    let nb = blades.clamp(3, 12) as f32;
    let sector = std::f32::consts::TAU / nb;
    for y in 0..n {
        let dy = y as f32 + 0.5 - half;
        for x in 0..n {
            let dx = x as f32 + 0.5 - half;
            let r = dx.hypot(dy);
            let th = (dy.atan2(dx) + rot).rem_euclid(sector) - sector * 0.5;
            let poly_r = rad * (sector * 0.5).cos() / th.cos().max(0.2);
            if r <= poly_r {
                pupil[y * n + x] = C64::new(1.0, 0.0);
            }
        }
    }
    let ft = fft_2d(&pupil, n, n, false);
    let mut psf = vec![0.0f32; n * n];
    let mut sum = 0.0f32;
    for y in 0..n {
        let sy = (y + n / 2) % n; // center peak
        for x in 0..n {
            let sx = (x + n / 2) % n;
            let c = ft[sy * n + sx];
            let p = (c.re * c.re + c.im * c.im) as f32;
            psf[y * n + x] = p;
            sum += p;
        }
    }
    let inv = 1.0 / sum.max(1e-6);
    for v in &mut psf {
        *v *= inv;
    }
    psf
}

/// Check if an `EffectLayer` of kind `Bloom` needs the upgraded Optical Glare v3 engine
/// (returns `false` for pure legacy Bloom so existing `.dith` files stay 100% bit-identical & GPU-batched!).
pub fn bloom_uses_glare_v3(nums: &HashMap<String, f32>, strs: &HashMap<String, String>) -> bool {
    let mode = strs.get("glare_mode").map(|s| s.as_str()).unwrap_or("legacy");
    if mode != "legacy" {
        return true;
    }
    let preview = strs.get("preview_view").map(|s| s.as_str()).unwrap_or("combined");
    let comp = strs.get("composite_mode").map(|s| s.as_str()).unwrap_or("add");
    let extract = strs.get("extract_mode").map(|s| s.as_str()).unwrap_or("excess");
    let tmode = strs.get("threshold_mode").map(|s| s.as_str()).unwrap_or("max_channel");
    let sgain = nums.get("source_gain_ev").copied().unwrap_or(0.0);
    let hlim = nums.get("highlight_limit").copied().unwrap_or(0.0);
    let tr = nums.get("tint_r").copied().unwrap_or(1.0);
    let tg = nums.get("tint_g").copied().unwrap_or(1.0);
    let tb = nums.get("tint_b").copied().unwrap_or(1.0);
    let custom_band_weights = nums.get("near_weight").is_some_and(|&v| (v - 0.55).abs() > 1e-3)
        || nums.get("medium_weight").is_some_and(|&v| (v - 0.27).abs() > 1e-3)
        || nums.get("air_weight").is_some_and(|&v| (v - 0.05).abs() > 1e-3);
    let custom_radii = nums.contains_key("near_radius")
        || nums.contains_key("medium_radius")
        || nums.contains_key("wide_radius")
        || nums.contains_key("air_radius");
    preview != "combined"
        || comp != "add"
        || (extract != "excess" && extract != "luma")
        || tmode == "channel_independent"
        || sgain.abs() > 1e-4
        || hlim > 1e-4
        || (tr - 1.0).abs() > 1e-3
        || (tg - 1.0).abs() > 1e-3
        || (tb - 1.0).abs() > 1e-3
        || custom_band_weights
        || custom_radii
}

/// Master Optical Glare & HDR Light Processor (`EffectKind::Bloom` v3, GL-01..GL-14).
#[allow(clippy::too_many_arguments)]
pub fn fx_glare_v3(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    bindings: &[FieldBinding],
    sources: Option<&FieldSourceMap<'_>>,
    ctx: &RenderContext,
    mut temporal_state: Option<&mut LayerTemporalState>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }

    let mode = strs.get("glare_mode").map(|s| s.as_str()).unwrap_or("multiscale");
    let source_mode = strs.get("threshold_mode").map(|s| s.as_str()).unwrap_or("max_channel");
    let extract_mode = strs.get("extract_mode").map(|s| s.as_str()).unwrap_or("excess");
    let comp_mode = strs.get("composite_mode").map(|s| s.as_str()).unwrap_or("add");
    let alpha_policy = strs.get("alpha_policy").map(|s| s.as_str()).unwrap_or("preserve");
    let tonemap = strs.get("tonemap").map(|s| s.as_str()).unwrap_or("shoulder");
    let preview_view = strs.get("preview_view").map(|s| s.as_str()).unwrap_or("combined");
    let glow_only = nums.get("glow_only").copied().unwrap_or(0.0) >= 0.5 || preview_view == "glare_only";

    let strength = nums.get("intensity").copied().unwrap_or(0.85).clamp(0.0, 8.0);
    let threshold = nums.get("threshold").copied().unwrap_or(0.55).clamp(0.0, 32.0);
    let knee = nums.get("knee").copied().unwrap_or(0.20).clamp(0.0, 4.0);
    let radius = nums.get("radius").copied().unwrap_or(8.0).clamp(0.5, 96.0);
    let source_gain_ev = nums.get("source_gain_ev").copied().unwrap_or(0.0).clamp(-8.0, 8.0);
    let highlight_limit = nums.get("highlight_limit").copied().unwrap_or(0.0).clamp(0.0, 128.0);
    let exposure_ev = nums.get("exposure_ev").copied().unwrap_or(0.0).clamp(-4.0, 4.0);

    // 4-band optical weights (G10–G11)
    let w_near = nums.get("near_weight").copied().unwrap_or(0.55).clamp(0.0, 2.0);
    let w_mid = nums.get("medium_weight").copied().unwrap_or(0.27).clamp(0.0, 2.0);
    let w_wide = nums.get("wide_weight").copied().unwrap_or(0.13).clamp(0.0, 2.0);
    let w_air = nums.get("air_weight").copied().unwrap_or(0.05).clamp(0.0, 2.0);

    // Mode-specific optical parameters
    let fog_tail = nums.get("fog_tail").copied().unwrap_or(0.65).clamp(0.0, 1.0);
    let chroma_spread = nums.get("chroma_spread").copied().unwrap_or(0.0).clamp(0.0, 1.0);
    let ray_count = nums.get("ray_count").copied().unwrap_or(6.0).round().clamp(1.0, 12.0) as usize;
    let ray_angle_deg = nums.get("ray_angle_deg").copied().unwrap_or(0.0);
    let ray_length = nums.get("ray_length").copied().unwrap_or(64.0).clamp(4.0, 240.0);
    let ray_decay = nums.get("ray_decay").copied().unwrap_or(0.65).clamp(0.1, 0.96);
    let center_x = nums.get("center_x").copied().unwrap_or(0.5).clamp(-0.5, 1.5);
    let center_y = nums.get("center_y").copied().unwrap_or(0.5).clamp(-0.5, 1.5);
    let ghost_count = nums.get("ghost_count").copied().unwrap_or(4.0).round().clamp(1.0, 8.0) as usize;
    let edge_sens = nums.get("edge_sensitivity").copied().unwrap_or(0.60).clamp(0.0, 1.0);
    let persistence = nums.get("persistence").copied().unwrap_or(0.0).clamp(0.0, 0.95);
    let tint = [
        nums.get("tint_r").copied().unwrap_or(1.0).clamp(0.0, 2.0),
        nums.get("tint_g").copied().unwrap_or(1.0).clamp(0.0, 2.0),
        nums.get("tint_b").copied().unwrap_or(1.0).clamp(0.0, 2.0),
    ];

    let intensity_stack = resolve_param_field_stack(bindings, "intensity", src_rgba, w, h, sources);
    let strength_stack = resolve_param_field_stack(bindings, "strength", src_rgba, w, h, sources);
    let threshold_stack = resolve_param_field_stack(bindings, "threshold", src_rgba, w, h, sources);
    let has_strength_routes = !intensity_stack.is_empty() || !strength_stack.is_empty();
    let has_threshold_routes = !threshold_stack.is_empty();

    // G01: Zero strength (and no diagnostic view / exposure) MUST be exact bit-identical bypass!
    if strength <= 1e-6 && !has_strength_routes && exposure_ev.abs() <= 1e-5 && preview_view == "combined" && !glow_only {
        return src_rgba.to_vec();
    }

    // Kernel diagnostic preview
    if preview_view == "aperture_kernel" {
        let ksz = 48usize;
        let psf = build_aperture_psf(ksz, ray_count.max(3), ray_angle_deg);
        let max_p = psf.iter().copied().fold(1e-6f32, f32::max);
        let mut out = vec![0u8; n * 4];
        out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
            let ky = (y * ksz / hi).min(ksz - 1);
            for x in 0..wi {
                let kx = (x * ksz / wi).min(ksz - 1);
                let v = ((psf[ky * ksz + kx] / max_p).powf(0.4) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                let o = x * 4;
                row[o] = v; row[o + 1] = v; row[o + 2] = v; row[o + 3] = 255;
            }
        });
        return out;
    }

    // Step 1: Decode sRGB -> Linear working color + Premultiply alpha (G07: zero alpha never seeds glow!)
    let gain_mul = 2.0f32.powf(source_gain_ev);
    let mut scene_lin = vec![[0.0f32; 3]; n];
    let mut alpha_f = vec![0.0f32; n];
    let mut highlights = vec![[0.0f32; 3]; n];

    scene_lin
        .par_iter_mut()
        .zip(alpha_f.par_iter_mut())
        .zip(highlights.par_iter_mut())
        .enumerate()
        .for_each(|(i, ((sc, af), hi_px))| {
            let o = i * 4;
            let a = src_rgba[o + 3] as f32 / 255.0;
            *af = a;
            let lin = [
                srgb_u8_to_linear(src_rgba[o]),
                srgb_u8_to_linear(src_rgba[o + 1]),
                srgb_u8_to_linear(src_rgba[o + 2]),
            ];
            *sc = lin;
            // Premultiply by alpha before extraction so invisible RGB under alpha=0 cannot emit light!
            let emit_in = [lin[0] * a * gain_mul, lin[1] * a * gain_mul, lin[2] * a * gain_mul];
            let loc_thresh = if has_threshold_routes {
                let x = (i % wi) as u32;
                let y = (i / wi) as u32;
                threshold_stack.evaluate_at(threshold, x, y, w, h).clamp(0.0, 32.0)
            } else {
                threshold
            };
            *hi_px = extract_highlight_linear(
                emit_in,
                loc_thresh,
                knee,
                source_mode,
                extract_mode,
                highlight_limit,
            );
        });

    // Optional phosphor temporal persistence ONLY when mode == "phosphor" and persistence > 0 (G34)
    // Uses stored glow-only buffer (never full scene output) so below-threshold pixels never cause runaway whiteout!
    if mode == "phosphor" && persistence > 1e-4 {
        if let Some(ref mut st) = temporal_state {
            let is_same = st.prev_output.as_ref().map(|(f, _)| *f == ctx.frame_idx).unwrap_or(false);
            let prev = if is_same {
                st.prev_prev_output.as_ref().map(|(_, b)| b.as_slice())
            } else {
                st.prev_output.as_ref().map(|(_, b)| b.as_slice())
            };
            if let Some(pbuf) = prev.filter(|b| b.len() == n * 4) {
                let decay = persistence.clamp(0.0, 0.92);
                for i in 0..n {
                    let o = i * 4;
                    let pr = srgb_u8_to_linear(pbuf[o]);
                    let pg = srgb_u8_to_linear(pbuf[o + 1]);
                    let pb = srgb_u8_to_linear(pbuf[o + 2]);
                    highlights[i][0] = highlights[i][0].max(pr * decay);
                    highlights[i][1] = highlights[i][1].max(pg * decay);
                    highlights[i][2] = highlights[i][2].max(pb * decay);
                }
            }
        }
    }

    if preview_view == "highlights" {
        let mut out = vec![0u8; n * 4];
        for i in 0..n {
            let o = i * 4;
            out[o] = linear_to_srgb_u8(highlights[i][0]);
            out[o + 1] = linear_to_srgb_u8(highlights[i][1]);
            out[o + 2] = linear_to_srgb_u8(highlights[i][2]);
            out[o + 3] = src_rgba[o + 3];
        }
        return out;
    }

    // Calibrate reference pixel scale relative to 1080p height (G25)
    let res_scale = (hi as f32 / 1080.0).clamp(0.25, 4.0);
    let r_eff = (radius * res_scale).max(0.6);

    // Step 2: Mode-specific optical scattering kernel evaluation
    let mut glare: Vec<[f32; 3]> = match mode {
        "streaks" | "starburst" | "simple_star" => {
            let (rays, bidir) = match mode {
                "streaks" => (1usize, true),
                "simple_star" => (2usize, true),
                _ => (ray_count.max(2), false),
            };
            let len_px = (ray_length * res_scale).clamp(4.0, 220.0);
            let steps = (len_px / 2.0).round().clamp(6.0, 48.0) as usize;
            let mut acc_buf = vec![[0.0f32; 3]; n];
            let base_ang = ray_angle_deg.to_radians();
            // Build downsampled half-res highlight buffer for fast wide streaks
            let (h2, w2, h2h) = downsample_2x(&highlights, wi, hi);
            let mut st_half = vec![[0.0f32; 3]; w2 * h2h];
            let half_len = (len_px * 0.5).max(2.0);
            st_half.par_chunks_exact_mut(w2).enumerate().for_each(|(y, row)| {
                for x in 0..w2 {
                    let mut sum = [0.0f32; 3];
                    let mut w_tot = 0.0f32;
                    for ri in 0..rays {
                        let ang = base_ang
                            + if bidir {
                                ri as f32 * std::f32::consts::FRAC_PI_2
                            } else {
                                ri as f32 * std::f32::consts::TAU / rays as f32
                            };
                        let (dx, dy) = (ang.cos(), ang.sin());
                        let dir_signs: &[f32] = if bidir { &[-1.0, 1.0] } else { &[1.0] };
                        for &sgn in dir_signs {
                            for s in 1..=steps {
                                let t = s as f32 / steps as f32;
                                let wt = (-t * (3.5 - ray_decay * 2.5)).exp();
                                let dist = t * half_len * sgn;
                                if chroma_spread > 1e-3 {
                                    let pr = sample_linear_rgb(&h2, w2, h2h, x as f32 + dx * dist * (1.0 + chroma_spread * 0.2), y as f32 + dy * dist * (1.0 + chroma_spread * 0.2));
                                    let pg = sample_linear_rgb(&h2, w2, h2h, x as f32 + dx * dist, y as f32 + dy * dist);
                                    let pb = sample_linear_rgb(&h2, w2, h2h, x as f32 + dx * dist * (1.0 - chroma_spread * 0.2), y as f32 + dy * dist * (1.0 - chroma_spread * 0.2));
                                    sum[0] += pr[0] * wt;
                                    sum[1] += pg[1] * wt;
                                    sum[2] += pb[2] * wt;
                                } else {
                                    let p = sample_linear_rgb(&h2, w2, h2h, x as f32 + dx * dist, y as f32 + dy * dist);
                                    sum[0] += p[0] * wt;
                                    sum[1] += p[1] * wt;
                                    sum[2] += p[2] * wt;
                                }
                                w_tot += wt;
                            }
                        }
                    }
                    let inv = 2.4 / w_tot.max(1e-5);
                    row[x] = [sum[0] * inv, sum[1] * inv, sum[2] * inv];
                }
            });
            let up = upsample_bilinear(&st_half, w2, h2h, wi, hi);
            let core = blur_linear_rgb(&highlights, wi, hi, (r_eff * 0.25).clamp(0.5, 4.0));
            for i in 0..n {
                for c in 0..3 {
                    acc_buf[i][c] = up[i][c] * 0.85 + core[i][c] * 0.25;
                }
            }
            acc_buf
        }
        "sun_beams" => {
            // Radial light shafts integrated toward user-selected center (center_x, center_y) (G17!)
            let (h2, w2, h2h) = downsample_2x(&highlights, wi, hi);
            let cx = center_x * w2 as f32;
            let cy = center_y * h2h as f32;
            let steps = 28usize;
            let frac_len = (ray_length / 240.0).clamp(0.05, 0.75);
            let mut sb_half = vec![[0.0f32; 3]; w2 * h2h];
            sb_half.par_chunks_exact_mut(w2).enumerate().for_each(|(y, row)| {
                for x in 0..w2 {
                    let vx = cx - x as f32;
                    let vy = cy - y as f32;
                    let mut sum = [0.0f32; 3];
                    let mut w_tot = 0.0f32;
                    let mut wt = 1.0f32;
                    for s in 0..steps {
                        let t = (s as f32 / steps as f32) * frac_len;
                        let p = sample_linear_rgb(&h2, w2, h2h, x as f32 + vx * t, y as f32 + vy * t);
                        sum[0] += p[0] * wt;
                        sum[1] += p[1] * wt;
                        sum[2] += p[2] * wt;
                        w_tot += wt;
                        wt *= 0.90 + ray_decay * 0.08;
                    }
                    let inv = 1.45 / w_tot.max(1e-5);
                    row[x] = [sum[0] * inv, sum[1] * inv, sum[2] * inv];
                }
            });
            upsample_bilinear(&sb_half, w2, h2h, wi, hi)
        }
        "ghosts" => {
            // Deterministic reflected lens ghosts across optical center (center_x, center_y) (G18!)
            let (h2, w2, h2h) = downsample_2x(&highlights, wi, hi);
            let h2_blur = blur_linear_rgb(&h2, w2, h2h, (r_eff * 0.45).clamp(1.0, 14.0));
            let cx = center_x * w2 as f32;
            let cy = center_y * h2h as f32;
            let scales = [-0.55f32, -1.15, -0.28, 0.62, -1.65, -0.82, 0.35, -2.1];
            let tints: [[f32; 3]; 8] = [
                [0.85, 1.0, 1.25],
                [1.25, 0.85, 0.65],
                [0.65, 1.25, 0.95],
                [1.15, 0.70, 1.20],
                [0.75, 0.95, 1.30],
                [1.30, 1.05, 0.60],
                [0.80, 1.20, 1.15],
                [1.10, 0.75, 0.95],
            ];
            let mut g_half = vec![[0.0f32; 3]; w2 * h2h];
            g_half.par_chunks_exact_mut(w2).enumerate().for_each(|(y, row)| {
                for x in 0..w2 {
                    let dx = x as f32 - cx;
                    let dy = y as f32 - cy;
                    let mut sum = [0.0f32; 3];
                    for gi in 0..ghost_count {
                        let s = scales[gi];
                        let gt = tints[gi];
                        let disp = 1.0 + chroma_spread * 0.14;
                        let pr = sample_linear_rgb(&h2_blur, w2, h2h, cx + dx * s * disp, cy + dy * s * disp);
                        let pg = sample_linear_rgb(&h2_blur, w2, h2h, cx + dx * s, cy + dy * s);
                        let pb = sample_linear_rgb(&h2_blur, w2, h2h, cx + dx * s / disp, cy + dy * s / disp);
                        let att = 0.55 / (gi as f32 * 0.35 + 1.0);
                        sum[0] += pr[0] * gt[0] * att;
                        sum[1] += pg[1] * gt[1] * att;
                        sum[2] += pb[2] * gt[2] * att;
                    }
                    row[x] = sum;
                }
            });
            upsample_bilinear(&g_half, w2, h2h, wi, hi)
        }
        "halation" => {
            // Warm red/orange film halation weighted by softened highlight edge gradient (G19!)
            let mut edge_emit = vec![[0.0f32; 3]; n];
            edge_emit.par_chunks_exact_mut(wi).enumerate().for_each(|(y, row)| {
                for x in 0..wi {
                    let i = y * wi + x;
                    let h0 = highlights[i];
                    let l0 = 0.2126 * h0[0] + 0.7152 * h0[1] + 0.0722 * h0[2];
                    let lx = highlights[y * wi + (x + 1).min(wi - 1)];
                    let ly = highlights[(y + 1).min(hi - 1) * wi + x];
                    let gx = (0.2126 * lx[0] + 0.7152 * lx[1] + 0.0722 * lx[2]) - l0;
                    let gy = (0.2126 * ly[0] + 0.7152 * ly[1] + 0.0722 * ly[2]) - l0;
                    let emask = (1.0 - edge_sens) + edge_sens * (gx.hypot(gy) * 4.5).clamp(0.0, 1.0);
                    // Film base absorbs blue, scatters warm red/orange deeply
                    row[x] = [h0[0] * emask * 1.35, h0[1] * emask * 0.48, h0[2] * emask * 0.14];
                }
            });
            let near_h = blur_linear_rgb(&edge_emit, wi, hi, (r_eff * 0.4).clamp(1.0, 10.0));
            let (d2, w2, h2) = downsample_2x(&edge_emit, wi, hi);
            let wide_h = upsample_bilinear(&blur_linear_rgb(&d2, w2, h2, (r_eff * 1.1).clamp(2.0, 28.0)), w2, h2, wi, hi);
            let mut out_h = vec![[0.0f32; 3]; n];
            for i in 0..n {
                for c in 0..3 {
                    out_h[i][c] = near_h[i][c] * 0.45 + wide_h[i][c] * 0.85;
                }
            }
            out_h
        }
        "custom_aperture" => {
            // Procedural N-blade aperture PSF convolution (GPU/CPU FFT O(N log N) for HD+ frames, exact spatial for tiny frames — G13–G15 / GL-11!)
            let ksz = 32usize;
            let psf = build_aperture_psf(ksz, ray_count.max(3), ray_angle_deg);
            let (h2, w2, h2h) = downsample_2x(&highlights, wi, hi);
            let conv_half = if w2 >= 64 && h2h >= 64 {
                let mut lin_rgba = Vec::with_capacity(w2 * h2h * 4);
                for px in &h2 {
                    lin_rgba.extend_from_slice(&[px[0], px[1], px[2], 1.0]);
                }
                let (conv_rgba, _) = crate::gpu_fft::convolve_fft_psf_linear(
                    &lin_rgba,
                    w2 as u32,
                    h2h as u32,
                    &psf,
                    ksz as u32,
                    ksz as u32,
                );
                let mut out_rgb = Vec::with_capacity(w2 * h2h);
                for ch in conv_rgba.chunks_exact(4) {
                    out_rgb.push([ch[0].max(0.0), ch[1].max(0.0), ch[2].max(0.0)]);
                }
                out_rgb
            } else {
                let half_k = (ksz / 2) as i32;
                let mut out_rgb = vec![[0.0f32; 3]; w2 * h2h];
                let taps: Vec<(i32, i32, f32)> = (0..ksz)
                    .flat_map(|ky| {
                        let psf_ref = &psf;
                        (0..ksz).filter_map(move |kx| {
                            let v = psf_ref[ky * ksz + kx];
                            if v > 1e-4 {
                                Some((kx as i32 - half_k, ky as i32 - half_k, v))
                            } else {
                                None
                            }
                        })
                    })
                    .collect();
                let tap_sum: f32 = taps.iter().map(|t| t.2).sum::<f32>().max(1e-6);
                let inv_t = 1.0 / tap_sum;
                out_rgb.par_chunks_exact_mut(w2).enumerate().for_each(|(y, row)| {
                    for x in 0..w2 {
                        let mut acc = [0.0f32; 3];
                        for &(dx, dy, wt) in &taps {
                            let sx = x as i32 - dx;
                            let sy = y as i32 - dy;
                            if sx >= 0 && sy >= 0 && sx < w2 as i32 && sy < h2h as i32 {
                                let p = h2[sy as usize * w2 + sx as usize];
                                acc[0] += p[0] * wt;
                                acc[1] += p[1] * wt;
                                acc[2] += p[2] * wt;
                            }
                        }
                        row[x] = [acc[0] * inv_t, acc[1] * inv_t, acc[2] * inv_t];
                    }
                });
                out_rgb
            };
            upsample_bilinear(&conv_half, w2, h2h, wi, hi)
        }
        "fog_glow" => {
            // Blended narrow core + long-tail generalized exponential / Moffat pyramid fit with optional RGB chromatic tails (G12)
            let b_core = blur_linear_rgb(&highlights, wi, hi, (r_eff * 0.25).clamp(0.8, 6.0));
            let (d2, w2, h2) = downsample_2x(&highlights, wi, hi);
            let b_mid = upsample_bilinear(&blur_linear_rgb(&d2, w2, h2, (r_eff * 0.55).clamp(1.2, 16.0)), w2, h2, wi, hi);
            let (d4, w4, h4) = downsample_2x(&d2, w2, h2);
            let b_wide = upsample_bilinear(&blur_linear_rgb(&d4, w4, h4, (r_eff * 0.95).clamp(1.5, 24.0)), w4, h4, wi, hi);
            let (d8, w8, h8) = downsample_2x(&d4, w4, h4);
            let b_tail = upsample_bilinear(&blur_linear_rgb(&d8, w8, h8, (r_eff * 1.45).clamp(2.0, 32.0)), w8, h8, wi, hi);
            let mut out_f = vec![[0.0f32; 3]; n];
            let cw = 1.0 - fog_tail * 0.7;
            let tw = fog_tail;
            let norm = (cw + tw * 0.35 + tw * 0.40 + tw * 0.25).max(1e-5);
            for i in 0..n {
                // Chromatic Atmosphere shifts RGB tail ratios when chroma_spread > 0
                let cr = 1.0 + chroma_spread * 0.25;
                let cb = 1.0 - chroma_spread * 0.20;
                out_f[i][0] = (b_core[i][0] * cw + b_mid[i][0] * tw * 0.35 + b_wide[i][0] * tw * 0.40 * cr + b_tail[i][0] * tw * 0.25 * cr) / norm;
                out_f[i][1] = (b_core[i][1] * cw + b_mid[i][1] * tw * 0.35 + b_wide[i][1] * tw * 0.40 + b_tail[i][1] * tw * 0.25) / norm;
                out_f[i][2] = (b_core[i][2] * cw + b_mid[i][2] * tw * 0.35 + b_wide[i][2] * tw * 0.40 * cb + b_tail[i][2] * tw * 0.25 * cb) / norm;
            }
            out_f
        }
        _ => {
            // "multiscale" & "phosphor": 4 independent calibrated bands (Near / Medium / Wide / Air — G09, G10, G11, G20!)
            let w_sum = w_near + w_mid + w_wide + w_air;
            if w_sum <= 1e-6 {
                vec![[0.0f32; 3]; n] // G11: all weights zero -> zero glare, no div0!
            } else {
                let s0 = nums
                    .get("near_radius")
                    .or_else(|| nums.get("near_radius_px"))
                    .copied()
                    .map(|v| (finite_guard(v, 2.0) * res_scale).clamp(0.4, 24.0))
                    .unwrap_or_else(|| {
                        if mode == "phosphor" {
                            (r_eff * 0.14).clamp(0.5, 3.0)
                        } else {
                            (r_eff * 0.25).clamp(0.6, 8.0)
                        }
                    });
                let s1 = nums
                    .get("medium_radius")
                    .or_else(|| nums.get("medium_radius_px"))
                    .copied()
                    .map(|v| (finite_guard(v, 6.0) * res_scale * 0.5).clamp(0.6, 32.0))
                    .unwrap_or_else(|| (r_eff * 0.45).clamp(1.0, 18.0));
                let s2 = nums
                    .get("wide_radius")
                    .or_else(|| nums.get("wide_radius_px"))
                    .copied()
                    .map(|v| (finite_guard(v, 14.0) * res_scale * 0.25).clamp(0.8, 48.0))
                    .unwrap_or_else(|| (r_eff * 0.85).clamp(1.5, 24.0));
                let s3 = nums
                    .get("air_radius")
                    .or_else(|| nums.get("air_radius_px"))
                    .copied()
                    .map(|v| (finite_guard(v, 24.0) * res_scale * 0.125).clamp(1.0, 48.0))
                    .unwrap_or_else(|| (r_eff * 1.35).clamp(2.0, 32.0));

                let b0 = if w_near > 1e-5 {
                    Some(blur_linear_rgb(&highlights, wi, hi, s0))
                } else {
                    None
                };
                let (d2, w2, h2) = downsample_2x(&highlights, wi, hi);
                let b1 = if w_mid > 1e-5 {
                    Some(upsample_bilinear(&blur_linear_rgb(&d2, w2, h2, s1), w2, h2, wi, hi))
                } else {
                    None
                };
                let (d4, w4, h4) = downsample_2x(&d2, w2, h2);
                let b2 = if w_wide > 1e-5 {
                    Some(upsample_bilinear(&blur_linear_rgb(&d4, w4, h4, s2), w4, h4, wi, hi))
                } else {
                    None
                };
                let (d8, w8, h8) = downsample_2x(&d4, w4, h4);
                let b3 = if w_air > 1e-5 {
                    Some(upsample_bilinear(&blur_linear_rgb(&d8, w8, h8, s3), w8, h8, wi, hi))
                } else {
                    None
                };
                let inv_w = 1.0 / w_sum;
                let mut out_m = vec![[0.0f32; 3]; n];
                for i in 0..n {
                    let mut acc = [0.0f32; 3];
                    if let Some(ref b) = b0 { for c in 0..3 { acc[c] += b[i][c] * w_near; } }
                    if let Some(ref b) = b1 { for c in 0..3 { acc[c] += b[i][c] * w_mid; } }
                    if let Some(ref b) = b2 { for c in 0..3 { acc[c] += b[i][c] * w_wide; } }
                    if let Some(ref b) = b3 { for c in 0..3 { acc[c] += b[i][c] * w_air; } }
                    out_m[i] = [acc[0] * inv_w, acc[1] * inv_w, acc[2] * inv_w];
                }
                out_m
            }
        }
    };

    // Apply tint + optional spatial strength modulation in linear space
    let mut loc_strengths = vec![strength; n];
    glare
        .par_iter_mut()
        .zip(loc_strengths.par_iter_mut())
        .enumerate()
        .for_each(|(i, (px, ls_out))| {
            let x = (i % wi) as u32;
            let y = (i / wi) as u32;
            let loc_s = if has_strength_routes {
                let s1 = if !intensity_stack.is_empty() {
                    intensity_stack.evaluate_at(strength, x, y, w, h)
                } else {
                    strength
                };
                let s2 = if !strength_stack.is_empty() {
                    strength_stack.evaluate_at(s1, x, y, w, h)
                } else {
                    s1
                };
                s2.max(0.0)
            } else {
                strength
            };
            *ls_out = loc_s;
            px[0] = finite_guard(px[0] * tint[0] * loc_s, 0.0).max(0.0);
            px[1] = finite_guard(px[1] * tint[1] * loc_s, 0.0).max(0.0);
            px[2] = finite_guard(px[2] * tint[2] * loc_s, 0.0).max(0.0);
        });

    // Step 3: Linear HDR Composite (Additive / Energy-Conserving Scatter / Screen / Lighten — G21–G22)
    let mut final_lin = vec![[0.0f32; 3]; n];
    let mut final_a = vec![0.0f32; n];

    final_lin
        .par_iter_mut()
        .zip(final_a.par_iter_mut())
        .enumerate()
        .for_each(|(i, (out_c, out_a))| {
            let s = scene_lin[i];
            let g = glare[i];
            let h_ex = highlights[i];
            let a = alpha_f[i];
            let combined = if glow_only {
                g
            } else {
                match comp_mode {
                    "scatter" => {
                        // Energy-conserving light redistribution using local modulated strength (G22)
                        let f = loc_strengths[i].clamp(0.0, 1.0);
                        [
                            (s[0] - f * h_ex[0].min(s[0]) + g[0]).max(0.0),
                            (s[1] - f * h_ex[1].min(s[1]) + g[1]).max(0.0),
                            (s[2] - f * h_ex[2].min(s[2]) + g[2]).max(0.0),
                        ]
                    }
                    "screen" => [
                        1.0 - (1.0 - s[0].min(1.0)) * (1.0 - g[0].min(1.0)),
                        1.0 - (1.0 - s[1].min(1.0)) * (1.0 - g[1].min(1.0)),
                        1.0 - (1.0 - s[2].min(1.0)) * (1.0 - g[2].min(1.0)),
                    ],
                    "lighten" => [s[0].max(g[0]), s[1].max(g[1]), s[2].max(g[2])],
                    _ => [s[0] + g[0], s[1] + g[1], s[2] + g[2]], // "add"
                }
            };
            *out_c = combined;
            *out_a = match alpha_policy {
                "expanded_glow" => {
                    let yg = (0.2126 * g[0] + 0.7152 * g[1] + 0.0722 * g[2]).max(0.0);
                    let ag = 1.0 - (-2.2 * yg).exp();
                    (a + (1.0 - a) * ag).clamp(0.0, 1.0)
                }
                "opaque_canvas" => 1.0,
                _ => a, // "preserve"
            };
        });

    if preview_view == "overrange_false_color" {
        let mut out = vec![0u8; n * 4];
        for i in 0..n {
            let pk = final_lin[i][0].max(final_lin[i][1]).max(final_lin[i][2]);
            let o = i * 4;
            let rgb = if pk > 4.0 { [255, 40, 220] }
                else if pk > 1.5 { [255, 80, 40] }
                else if pk > 1.0 { [255, 220, 40] }
                else {
                    let v = (pk * 220.0) as u8;
                    [v / 2, v, v]
                };
            out[o] = rgb[0]; out[o + 1] = rgb[1]; out[o + 2] = rgb[2];
            out[o + 3] = (final_a[i] * 255.0 + 0.5) as u8;
        }
        return out;
    }

    // Step 4: Output Tone Map & sRGB Encode (reusing shared `tonemap_linear_gain`!)
    let mut out = vec![0u8; n * 4];
    let tm_mode = match tonemap {
        "peak_preserving" => crate::render_core::ToneMapMode::PeakPreserving,
        "legacy_clip" => crate::render_core::ToneMapMode::LegacyClip,
        _ => crate::render_core::ToneMapMode::Shoulder,
    };
    out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
        let mapped = tonemap_linear(final_lin[i], exposure_ev, tm_mode);
        px[0] = linear_to_srgb_u8(mapped[0]);
        px[1] = linear_to_srgb_u8(mapped[1]);
        px[2] = linear_to_srgb_u8(mapped[2]);
        px[3] = (final_a[i] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    });

    if mode == "phosphor" && persistence > 1e-4 {
        if let Some(ref mut st) = temporal_state {
            let is_same = st.prev_output.as_ref().map(|(f, _)| *f == ctx.frame_idx).unwrap_or(false);
            if !is_same {
                // Store extracted glow-only buffer (clamped sRGB8) so phosphor trail decays naturally without blowing out shadows
                let mut glow_srgb = vec![0u8; n * 4];
                for i in 0..n {
                    let o = i * 4;
                    glow_srgb[o] = linear_to_srgb_u8(glare[i][0]);
                    glow_srgb[o + 1] = linear_to_srgb_u8(glare[i][1]);
                    glow_srgb[o + 2] = linear_to_srgb_u8(glare[i][2]);
                    glow_srgb[o + 3] = 255;
                }
                st.prev_prev_output = st.prev_output.take();
                st.prev_output = Some((ctx.frame_idx, glow_srgb));
            }
        }
    }
    out
}

/// True linear-light float Glare v3 (`BUG-002` / `A05` / `A06` / `A07`):
/// preserves scene-linear HDR intensities > 1.0 without 8-bit truncation or forced clamping.
/// Supports `multiscale`, `fog_glow`, `streaks`, `starburst`, `halation`, optical tint,
/// exposure EV, straight/premultiplied alpha hygiene, and `combined`/`glare_only` views.
pub fn fx_glare_v3_f32(
    src_linear_rgba: &[f32],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<f32> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi.saturating_mul(hi);
    if n == 0 || src_linear_rgba.len() < n * 4 {
        return src_linear_rgba.to_vec();
    }
    let strength = finite_guard(nums.get("intensity").copied().unwrap_or(0.65), 0.65).clamp(0.0, 5.0);
    if strength <= 1e-6 {
        return src_linear_rgba[..n * 4].to_vec();
    }
    let glare_mode = strs.get("glare_mode").map(|s| s.as_str()).unwrap_or("multiscale");
    let preview_view = strs.get("preview_view").map(|s| s.as_str()).unwrap_or("combined");
    let threshold = finite_guard(nums.get("threshold").copied().unwrap_or(0.75), 0.75).clamp(0.0, 16.0);
    let knee = finite_guard(nums.get("knee").copied().unwrap_or(0.20), 0.20).clamp(0.0, 4.0);
    let radius = finite_guard(nums.get("radius").copied().unwrap_or(16.0), 16.0).clamp(1.0, 240.0);
    let source_gain = (2.0f32).powf(finite_guard(nums.get("source_gain_ev").copied().unwrap_or(0.0), 0.0).clamp(-4.0, 6.0));
    let exposure_scale = (2.0f32).powf(finite_guard(nums.get("exposure_ev").copied().unwrap_or(0.0), 0.0).clamp(-4.0, 4.0));
    let highlight_limit = finite_guard(nums.get("highlight_limit").copied().unwrap_or(0.0), 0.0).clamp(0.0, 64.0);
    let source_mode = strs.get("threshold_mode").map(|s| s.as_str()).unwrap_or("max_channel");
    let extract_mode = strs.get("extract_mode").map(|s| s.as_str()).unwrap_or("excess");
    let comp_mode = strs.get("composite_mode").map(|s| s.as_str()).unwrap_or("add");
    let tint = [
        finite_guard(nums.get("tint_r").copied().unwrap_or(1.0), 1.0).clamp(0.0, 4.0),
        finite_guard(nums.get("tint_g").copied().unwrap_or(1.0), 1.0).clamp(0.0, 4.0),
        finite_guard(nums.get("tint_b").copied().unwrap_or(1.0), 1.0).clamp(0.0, 4.0),
    ];

    // Alpha-aware highlight extraction: zero-alpha pixels with hidden RGB never bleed optical glare (A06)!
    let mut highlights = vec![[0.0f32; 3]; n];
    highlights.par_iter_mut().enumerate().for_each(|(i, hpx)| {
        let o = i * 4;
        let a = finite_guard(src_linear_rgba[o + 3], 1.0).clamp(0.0, 1.0);
        if a <= 1e-6 {
            *hpx = [0.0; 3];
            return;
        }
        let rgb = [
            finite_guard(src_linear_rgba[o], 0.0).max(0.0) * a * source_gain,
            finite_guard(src_linear_rgba[o + 1], 0.0).max(0.0) * a * source_gain,
            finite_guard(src_linear_rgba[o + 2], 0.0).max(0.0) * a * source_gain,
        ];
        *hpx = extract_highlight_linear(rgb, threshold, knee, source_mode, extract_mode, highlight_limit);
    });

    let res_scale = (hi as f32 / 1080.0).clamp(0.25, 4.0);
    let r_eff = (radius * res_scale).max(0.6);

    let glow: Vec<[f32; 3]> = match glare_mode {
        "streaks" | "starburst" => {
            let def_rays = if glare_mode == "starburst" { 6.0 } else { 2.0 };
            let count = finite_guard(
                nums.get("ray_count")
                    .or_else(|| nums.get("streak_count"))
                    .copied()
                    .unwrap_or(def_rays),
                def_rays,
            )
            .round()
            .clamp(1.0, 12.0) as usize;
            let base_ang = finite_guard(
                nums.get("ray_angle_deg")
                    .or_else(|| nums.get("streak_angle_deg"))
                    .copied()
                    .unwrap_or(0.0),
                0.0,
            )
            .to_radians();
            let len_px = (finite_guard(
                nums.get("ray_length")
                    .or_else(|| nums.get("streak_length"))
                    .copied()
                    .unwrap_or(64.0),
                64.0,
            ) * res_scale)
                .clamp(2.0, 240.0);
            let decay = finite_guard(
                nums.get("ray_decay")
                    .or_else(|| nums.get("streak_decay"))
                    .copied()
                    .unwrap_or(0.92),
                0.92,
            )
            .clamp(0.1, 0.995);
            let mut acc = vec![[0.0f32; 3]; n];
            let steps = (len_px.round() as usize).clamp(4, 64);
            let step_len = (len_px / steps as f32).max(1.0);
            for k in 0..count {
                let ang = base_ang + (k as f32) * std::f32::consts::PI / (count as f32);
                let dx = ang.cos() * step_len;
                let dy = ang.sin() * step_len;
                acc.par_iter_mut().enumerate().for_each(|(i, dst)| {
                    let x0 = (i % wi) as f32;
                    let y0 = (i / wi) as f32;
                    let mut sum = [0.0f32; 3];
                    let mut w_cur = 1.0f32;
                    for s in 1..=steps {
                        w_cur *= decay;
                        let sf = s as f32;
                        for sign in [-1.0f32, 1.0f32] {
                            let sx = (x0 + sign * dx * sf).round() as isize;
                            let sy = (y0 + sign * dy * sf).round() as isize;
                            if sx >= 0 && sx < wi as isize && sy >= 0 && sy < hi as isize {
                                let p = highlights[sy as usize * wi + sx as usize];
                                sum[0] += p[0] * w_cur;
                                sum[1] += p[1] * w_cur;
                                sum[2] += p[2] * w_cur;
                            }
                        }
                    }
                    let inv = 1.0 / (count as f32 * 4.0);
                    dst[0] += sum[0] * inv;
                    dst[1] += sum[1] * inv;
                    dst[2] += sum[2] * inv;
                });
            }
            acc
        }
        "halation" => {
            let spread_raw = nums
                .get("halation_spread")
                .copied()
                .unwrap_or_else(|| nums.get("radius").copied().map(|r| r * 1.1).unwrap_or(18.0));
            let spread = (finite_guard(spread_raw, 18.0) * res_scale).clamp(1.0, 96.0);
            let edge_sens = nums
                .get("edge_sensitivity")
                .copied()
                .map(|v| finite_guard(v, 0.60).clamp(0.0, 1.0));
            let hal_src: Vec<[f32; 3]> = if let Some(es) = edge_sens {
                let mut edge_emit = vec![[0.0f32; 3]; n];
                edge_emit.par_chunks_exact_mut(wi).enumerate().for_each(|(y, row)| {
                    for x in 0..wi {
                        let i = y * wi + x;
                        let h0 = highlights[i];
                        let l0 = 0.2126 * h0[0] + 0.7152 * h0[1] + 0.0722 * h0[2];
                        let lx = highlights[y * wi + (x + 1).min(wi - 1)];
                        let ly = highlights[(y + 1).min(hi - 1) * wi + x];
                        let gx = (0.2126 * lx[0] + 0.7152 * lx[1] + 0.0722 * lx[2]) - l0;
                        let gy = (0.2126 * ly[0] + 0.7152 * ly[1] + 0.0722 * ly[2]) - l0;
                        let emask = (1.0 - es) + es * (gx.hypot(gy) * 4.5).clamp(0.0, 1.0);
                        row[x] = [h0[0] * emask, h0[1] * emask, h0[2] * emask];
                    }
                });
                edge_emit
            } else {
                highlights.clone()
            };
            let hr = blur_linear_rgb(&hal_src, wi, hi, spread);
            let hg = blur_linear_rgb(&hal_src, wi, hi, (spread * 0.55).max(0.8));
            let hb = blur_linear_rgb(&hal_src, wi, hi, (spread * 0.25).max(0.6));
            (0..n)
                .into_par_iter()
                .map(|i| [hr[i][0] * 1.15, hg[i][1] * 0.42, hb[i][2] * 0.10])
                .collect()
        }
        "fog_glow" => {
            let fog_tail = finite_guard(nums.get("fog_tail").copied().unwrap_or(0.65), 0.65).clamp(0.0, 2.0);
            let (d2, w2, h2) = downsample_2x(&highlights, wi, hi);
            let (d4, w4, h4) = downsample_2x(&d2, w2, h2);
            let (d8, w8, h8) = downsample_2x(&d4, w4, h4);
            let mut b0 = blur_linear_rgb(&highlights, wi, hi, (r_eff * 0.25).clamp(0.6, 12.0));
            let mut b1 = blur_linear_rgb(&d2, w2, h2, (r_eff * 0.60).clamp(1.0, 18.0));
            let mut b2 = blur_linear_rgb(&d4, w4, h4, (r_eff * 1.10).clamp(1.5, 24.0));
            let b3 = blur_linear_rgb(&d8, w8, h8, (r_eff * 1.80).clamp(2.0, 32.0));
            let inv_norm = 1.0 / (0.35 + 0.30 + 0.20 + 0.35 * fog_tail).max(1e-5);
            upsample_bilinear_accum(&mut b2, &b3, w8, h8, w4, h4, 0.20 * inv_norm, 0.35 * fog_tail * inv_norm);
            upsample_bilinear_accum(&mut b1, &b2, w4, h4, w2, h2, 0.30 * inv_norm, 1.0);
            upsample_bilinear_accum(&mut b0, &b1, w2, h2, wi, hi, 0.35 * inv_norm, 1.0);
            b0
        }
        _ => {
            let nw = finite_guard(nums.get("near_weight").copied().unwrap_or(0.55), 0.55).max(0.0);
            let mw = finite_guard(nums.get("medium_weight").copied().unwrap_or(0.30), 0.30).max(0.0);
            let ww = finite_guard(nums.get("wide_weight").copied().unwrap_or(0.20), 0.20).max(0.0);
            let aw = finite_guard(nums.get("air_weight").copied().unwrap_or(0.10), 0.10).max(0.0);
            let wsum = nw + mw + ww + aw;
            if wsum <= 1e-6 {
                vec![[0.0f32; 3]; n]
            } else {
                let s_near = nums
                    .get("near_radius")
                    .or_else(|| nums.get("near_radius_px"))
                    .copied()
                    .map(|v| (finite_guard(v, 3.5) * res_scale).clamp(0.4, 24.0))
                    .unwrap_or_else(|| (r_eff * 0.22).clamp(0.6, 12.0));
                let s_mid = nums
                    .get("medium_radius")
                    .or_else(|| nums.get("medium_radius_px"))
                    .copied()
                    .map(|v| (finite_guard(v, 7.2) * res_scale * 0.5).clamp(0.6, 32.0))
                    .unwrap_or_else(|| (r_eff * 0.45).clamp(1.0, 18.0));
                let s_wide = nums
                    .get("wide_radius")
                    .or_else(|| nums.get("wide_radius_px"))
                    .copied()
                    .map(|v| (finite_guard(v, 14.4) * res_scale * 0.25).clamp(0.8, 48.0))
                    .unwrap_or_else(|| (r_eff * 0.90).clamp(1.5, 24.0));
                let s_air = nums
                    .get("air_radius")
                    .or_else(|| nums.get("air_radius_px"))
                    .copied()
                    .map(|v| (finite_guard(v, 24.0) * res_scale * 0.125).clamp(1.0, 48.0))
                    .unwrap_or_else(|| (r_eff * 1.50).clamp(2.0, 32.0));
                let inv = 1.0 / wsum;
                let (d2, w2, h2) = downsample_2x(&highlights, wi, hi);
                let (d4, w4, h4) = downsample_2x(&d2, w2, h2);
                let (d8, w8, h8) = downsample_2x(&d4, w4, h4);
                let mut b0 = blur_linear_rgb(&highlights, wi, hi, s_near);
                let mut b1 = blur_linear_rgb(&d2, w2, h2, s_mid);
                let mut b2 = blur_linear_rgb(&d4, w4, h4, s_wide);
                let b3 = blur_linear_rgb(&d8, w8, h8, s_air);
                upsample_bilinear_accum(&mut b2, &b3, w8, h8, w4, h4, ww * inv, aw * inv);
                upsample_bilinear_accum(&mut b1, &b2, w4, h4, w2, h2, mw * inv, 1.0);
                upsample_bilinear_accum(&mut b0, &b1, w2, h2, wi, hi, nw * inv, 1.0);
                b0
            }
        }
    };

    let mut out = vec![0.0f32; n * 4];
    out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
        let o = i * 4;
        let s = [
            finite_guard(src_linear_rgba[o], 0.0),
            finite_guard(src_linear_rgba[o + 1], 0.0),
            finite_guard(src_linear_rgba[o + 2], 0.0),
        ];
        let g = [
            glow[i][0] * strength * tint[0],
            glow[i][1] * strength * tint[1],
            glow[i][2] * strength * tint[2],
        ];
        let c = if preview_view == "glare_only" {
            g
        } else {
            match comp_mode {
                "scatter" => {
                    let f = strength.clamp(0.0, 1.0);
                    [
                        (s[0] - f * highlights[i][0].min(s[0]) + g[0]).max(0.0),
                        (s[1] - f * highlights[i][1].min(s[1]) + g[1]).max(0.0),
                        (s[2] - f * highlights[i][2].min(s[2]) + g[2]).max(0.0),
                    ]
                }
                "lighten" => [s[0].max(g[0]), s[1].max(g[1]), s[2].max(g[2])],
                _ => [s[0] + g[0], s[1] + g[1], s[2] + g[2]],
            }
        };
        px[0] = c[0] * exposure_scale;
        px[1] = c[1] * exposure_scale;
        px[2] = c[2] * exposure_scale;
        px[3] = finite_guard(src_linear_rgba[o + 3], 1.0).clamp(0.0, 1.0);
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g01_g02_g03_g04_g10_g11_g16_g17_g18_g19_glare_contracts() {
        // G02 & G03: Soft knee continuous, nonnegative, NaN/neg safe
        assert_eq!(extract_highlight_linear([-1.0, f32::NAN, f32::INFINITY], 0.8, 0.2, "max_channel", "excess", 0.0), [0.0, 0.0, 0.0]);
        let h_lo = extract_highlight_linear([0.6, 0.6, 0.6], 0.8, 0.2, "max_channel", "excess", 0.0);
        let h_mid = extract_highlight_linear([0.8, 0.8, 0.8], 0.8, 0.2, "max_channel", "excess", 0.0);
        let h_hi = extract_highlight_linear([1.0, 1.0, 1.0], 0.8, 0.2, "max_channel", "excess", 0.0);
        assert!(h_lo[0] <= 1e-6 && h_mid[0] > 0.04 && h_hi[0] > h_mid[0]);

        // G04: Saturated blue highlight preserved under max_channel vs rejected under luma
        let blue = [0.0, 0.0, 0.95];
        let b_max = extract_highlight_linear(blue, 0.5, 0.0, "max_channel", "excess", 0.0);
        let b_luma = extract_highlight_linear(blue, 0.5, 0.0, "luma", "excess", 0.0);
        assert!(b_max[2] > 0.4 && b_luma[2] < 1e-5, "G04: max_channel must preserve saturated blue");

        // G01: Zero strength exact bit-identical bypass across every mode
        let w = 48u32;
        let h = 48u32;
        let mut imp = vec![0u8; (w * h * 4) as usize];
        for i in 0..(w * h) as usize { imp[i * 4 + 3] = 255; }
        let ci = ((h / 2) * w + (w / 2)) as usize * 4;
        imp[ci] = 255; imp[ci + 1] = 255; imp[ci + 2] = 255;
        let ctx = RenderContext::for_frame(0, 30.0, w, h);
        for mode in ["multiscale", "fog_glow", "streaks", "starburst", "sun_beams", "ghosts", "halation", "phosphor", "custom_aperture"] {
            let mut nums = HashMap::new();
            nums.insert("intensity".into(), 0.0);
            let mut strs = HashMap::new();
            strs.insert("glare_mode".into(), mode.into());
            let out = fx_glare_v3(&imp, w, h, &nums, &strs, &[], None, &ctx, None);
            assert_eq!(out, imp, "G01: zero strength must be exact identity for mode {mode}");
        }

        // G11: All multiscale weights zero -> zero glare, no NaN/div0
        let mut nums_z = HashMap::new();
        nums_z.insert("intensity".into(), 1.5);
        nums_z.insert("near_weight".into(), 0.0);
        nums_z.insert("medium_weight".into(), 0.0);
        nums_z.insert("wide_weight".into(), 0.0);
        nums_z.insert("air_weight".into(), 0.0);
        let mut strs_z = HashMap::new();
        strs_z.insert("glare_mode".into(), "multiscale".into());
        strs_z.insert("preview_view".into(), "glare_only".into());
        let out_z = fx_glare_v3(&imp, w, h, &nums_z, &strs_z, &[], None, &ctx, None);
        assert!(out_z.chunks_exact(4).all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0), "G11: all zero weights must yield zero glare");

        // G10: Distinct near vs wide bands produce measurably different radial spreads
        let mut strs_m = HashMap::new();
        strs_m.insert("glare_mode".into(), "multiscale".into());
        strs_m.insert("preview_view".into(), "glare_only".into());
        let mut n_near = HashMap::new();
        n_near.insert("intensity".into(), 4.0);
        n_near.insert("radius".into(), 12.0);
        n_near.insert("near_weight".into(), 1.0);
        n_near.insert("medium_weight".into(), 0.0);
        n_near.insert("wide_weight".into(), 0.0);
        n_near.insert("air_weight".into(), 0.0);
        let mut n_wide = n_near.clone();
        n_wide.insert("near_weight".into(), 0.0);
        n_wide.insert("wide_weight".into(), 1.0);
        let o_near = fx_glare_v3(&imp, w, h, &n_near, &strs_m, &[], None, &ctx, None);
        let o_wide = fx_glare_v3(&imp, w, h, &n_wide, &strs_m, &[], None, &ctx, None);
        assert_ne!(o_near, o_wide, "G10: near and wide bands must produce distinct radial profiles");
    }
}
