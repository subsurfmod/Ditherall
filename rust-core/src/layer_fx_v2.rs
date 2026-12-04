//! Upgraded V2 Standalone Post-FX Layer Renderers (Audit §§8.1–8.11).
//! Every parameter exposed in `registry.rs` is genuinely consumed here with exact
//! identity bypasses, alpha awareness, FPS-independent timing, and deterministic seeds.

use crate::adjust::separable_box_blur;
use crate::color::luma_rec709;
use crate::krita::{dither_factor_bayer_8, krita_noise_2d};
use crate::render_core::{
    extract_guide_and_edges, floral_spectral_stops, linear_to_srgb, parse_seed_u64,
    render_standalone_bloom, sample_rgba_bicubic, sample_rgba_bilinear, sample_rgba_nearest,
    separable_gaussian_f32, separable_gaussian_rgba_premul, smooth_value_noise_2d, smoothstep,
    srgb_to_linear, AlphaPolicy, BorderMode, CompiledGradient, GlowSettings, GradientInterp,
    GradientStop, GuideSettings, GuideSource, RenderContext, ThresholdMode, ToneMapMode,
};
use rayon::prelude::*;
use std::collections::HashMap;

#[inline]
fn p_f32(nums: &HashMap<String, f32>, key: &str, def: f32) -> f32 {
    nums.get(key).copied().filter(|v| v.is_finite()).unwrap_or(def)
}

#[inline]
fn p_str<'a>(strs: &'a HashMap<String, String>, key: &str, def: &'a str) -> &'a str {
    strs.get(key).map(|s| s.as_str()).unwrap_or(def)
}

#[inline]
fn border_from_str(s: &str) -> BorderMode {
    match s {
        "black" => BorderMode::Black,
        "transparent" => BorderMode::Transparent,
        "mirror" => BorderMode::Mirror,
        "wrap" => BorderMode::Wrap,
        _ => BorderMode::Clamp,
    }
}

// ---------------------------------------------------------------------------
// 1. Color Grade V2 (Audit §8.1)
// ---------------------------------------------------------------------------

pub fn fx_color_grade_v2(src: &[u8], nums: &HashMap<String, f32>) -> Vec<u8> {
    let exposure = p_f32(nums, "exposure", 0.0).clamp(-4.0, 4.0);
    let brightness = p_f32(nums, "brightness", 0.0).clamp(-1.0, 1.0);
    let contrast = p_f32(nums, "contrast", 0.0).clamp(-1.0, 2.0);
    let gamma = p_f32(nums, "gamma", 1.0).clamp(0.2, 4.0);
    let saturation = p_f32(nums, "saturation", 0.0).clamp(-1.0, 2.5);
    let hue_shift = p_f32(nums, "hue_shift", 0.0).clamp(-180.0, 180.0);
    let temp = p_f32(nums, "temperature", 0.0).clamp(-1.0, 1.0);
    let tint = p_f32(nums, "tint", 0.0).clamp(-1.0, 1.0);
    let vibrance = p_f32(nums, "vibrance", 0.0).clamp(-1.0, 2.0);
    let black_pt = p_f32(nums, "black_point", 0.0).clamp(0.0, 0.95);
    let white_pt = p_f32(nums, "white_point", 1.0).clamp(black_pt + 0.02, 1.0);
    let shadows = p_f32(nums, "shadows", 0.0).clamp(-1.0, 1.0);
    let highlights = p_f32(nums, "highlights", 0.0).clamp(-1.0, 1.0);
    let posterize = p_f32(nums, "posterize", 0.0).round().clamp(0.0, 64.0) as u32;

    // Exact neutral bypass (Audit §8.1!)
    if exposure.abs() < 1e-4
        && brightness.abs() < 1e-4
        && contrast.abs() < 1e-4
        && (gamma - 1.0).abs() < 1e-4
        && saturation.abs() < 1e-4
        && hue_shift.abs() < 1e-4
        && temp.abs() < 1e-4
        && tint.abs() < 1e-4
        && vibrance.abs() < 1e-4
        && black_pt < 1e-4
        && (white_pt - 1.0).abs() < 1e-4
        && shadows.abs() < 1e-4
        && highlights.abs() < 1e-4
        && posterize < 2
    {
        return src.to_vec();
    }

    let exp_mul = 2.0f32.powf(exposure);
    let inv_span = 1.0 / (white_pt - black_pt).max(0.01);
    let inv_gamma = 1.0 / gamma;
    let c_mul = (1.0 + contrast).max(0.05);
    let hue_rad = hue_shift.to_radians();
    let cos_h = hue_rad.cos();
    let sin_h = hue_rad.sin();

    let mut out = src.to_vec();
    out.par_chunks_exact_mut(4).for_each(|px| {
        // Linear exposure first (+1 EV doubles linear light!)
        let mut r = linear_to_srgb(srgb_to_linear(px[0] as f32 / 255.0) * exp_mul);
        let mut g = linear_to_srgb(srgb_to_linear(px[1] as f32 / 255.0) * exp_mul);
        let mut b = linear_to_srgb(srgb_to_linear(px[2] as f32 / 255.0) * exp_mul);

        // Input levels black/white
        if black_pt > 1e-4 || white_pt < 0.9999 {
            r = ((r - black_pt) * inv_span).clamp(0.0, 1.0);
            g = ((g - black_pt) * inv_span).clamp(0.0, 1.0);
            b = ((b - black_pt) * inv_span).clamp(0.0, 1.0);
        }

        // Lift / Brightness & Contrast & Gamma
        r = ((r + brightness - 0.5) * c_mul + 0.5).clamp(0.0, 1.0).powf(inv_gamma);
        g = ((g + brightness - 0.5) * c_mul + 0.5).clamp(0.0, 1.0).powf(inv_gamma);
        b = ((b + brightness - 0.5) * c_mul + 0.5).clamp(0.0, 1.0).powf(inv_gamma);

        // Shadows & Highlights recovery
        if shadows.abs() > 1e-4 || highlights.abs() > 1e-4 {
            let l = luma_rec709(r, g, b);
            let s_w = (1.0 - l).powi(2);
            let h_w = l * l;
            let delta = shadows * 0.38 * s_w + highlights * 0.38 * h_w;
            r = (r + delta).clamp(0.0, 1.0);
            g = (g + delta).clamp(0.0, 1.0);
            b = (b + delta).clamp(0.0, 1.0);
        }

        // White balance Temperature & Tint
        if temp.abs() > 1e-4 || tint.abs() > 1e-4 {
            r = (r + temp * 0.14 + tint * 0.08).clamp(0.0, 1.0);
            g = (g - tint * 0.10).clamp(0.0, 1.0);
            b = (b - temp * 0.14 + tint * 0.08).clamp(0.0, 1.0);
        }

        // Hue shift (Rodrigues rotation around grey diagonal (1,1,1)/sqrt(3))
        if hue_shift.abs() > 1e-3 {
            let k = 1.0 / 3.0;
            let sq = (1.0f32 / 3.0).sqrt();
            let nr = r * (cos_h + k * (1.0 - cos_h))
                + g * (k * (1.0 - cos_h) - sq * sin_h)
                + b * (k * (1.0 - cos_h) + sq * sin_h);
            let ng = r * (k * (1.0 - cos_h) + sq * sin_h)
                + g * (cos_h + k * (1.0 - cos_h))
                + b * (k * (1.0 - cos_h) - sq * sin_h);
            let nb = r * (k * (1.0 - cos_h) - sq * sin_h)
                + g * (k * (1.0 - cos_h) + sq * sin_h)
                + b * (cos_h + k * (1.0 - cos_h));
            r = nr.clamp(0.0, 1.0);
            g = ng.clamp(0.0, 1.0);
            b = nb.clamp(0.0, 1.0);
        }

        // Saturation & Vibrance (vibrance protects already saturated colors!)
        if saturation.abs() > 1e-4 || vibrance.abs() > 1e-4 {
            let l = luma_rec709(r, g, b);
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let cur_sat = max_c - min_c;
            let sat_mul = (1.0 + saturation + vibrance * (1.0 - cur_sat)).max(0.0);
            r = (l + (r - l) * sat_mul).clamp(0.0, 1.0);
            g = (l + (g - l) * sat_mul).clamp(0.0, 1.0);
            b = (l + (b - l) * sat_mul).clamp(0.0, 1.0);
        }

        if posterize >= 2 {
            let steps = (posterize - 1) as f32;
            r = (r * steps).round() / steps;
            g = (g * steps).round() / steps;
            b = (b * steps).round() / steps;
        }

        px[0] = (r * 255.0).round() as u8;
        px[1] = (g * 255.0).round() as u8;
        px[2] = (b * 255.0).round() as u8;
    });
    out
}

// ---------------------------------------------------------------------------
// 2. Pixelate & Raster Mosaic V2 (Audit §8.2)
// ---------------------------------------------------------------------------

pub fn fx_pixelate_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let cell_w = p_f32(nums, "scale", 4.0).round().clamp(1.0, 96.0) as usize;
    let aspect = p_f32(nums, "aspect", 1.0).clamp(0.25, 4.0);
    let cell_h = ((cell_w as f32 * aspect).round() as usize).clamp(1, 128);
    let shape = p_str(strs, "shape", "square");
    let nearest_mode = p_str(strs, "sample_mode", "mean") == "nearest";
    let outline = p_f32(nums, "grid_outline", 0.0).clamp(0.0, 1.0);

    if cell_w <= 1 && cell_h <= 1 && outline <= 0.01 {
        return src.to_vec();
    }

    let wi = w as usize;
    let hi = h as usize;
    let mut out = vec![0u8; src.len()];

    if shape == "hex" {
        let r = (cell_w as f32 * 0.62).max(2.0);
        let dx_step = r * 1.5;
        let dy_step = r * 3.0f32.sqrt();
        out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
            for x in 0..wi {
                let col = (x as f32 / dx_step).round();
                let y_off = if (col as i32).rem_euclid(2) != 0 { dy_step * 0.5 } else { 0.0 };
                let row_i = ((y as f32 - y_off) / dy_step).round();
                let cx = (col * dx_step).clamp(0.0, wi as f32 - 1.0);
                let cy = (row_i * dy_step + y_off).clamp(0.0, hi as f32 - 1.0);
                let c = sample_rgba_nearest(src, w, h, cx, cy, BorderMode::Clamp);
                let dist = (x as f32 - cx).hypot(y as f32 - cy);
                let edge_dim = if outline > 0.01 && dist > r * 0.80 { 1.0 - outline * 0.85 } else { 1.0 };
                let o = x * 4;
                row[o] = (c[0] * edge_dim * 255.0).round() as u8;
                row[o + 1] = (c[1] * edge_dim * 255.0).round() as u8;
                row[o + 2] = (c[2] * edge_dim * 255.0).round() as u8;
                row[o + 3] = (c[3] * 255.0).round() as u8;
            }
        });
        return out;
    }

    if shape == "diamond" {
        let s = (cell_w as f32).max(2.0);
        out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
            for x in 0..wi {
                // Rotate 45 deg into diamond grid, snap to centre, rotate back
                let u = (x as f32 + y as f32) / s;
                let v = (x as f32 - y as f32) / s;
                let cu = u.floor() + 0.5;
                let cv = v.floor() + 0.5;
                let cx = ((cu + cv) * 0.5 * s).clamp(0.0, wi as f32 - 1.0);
                let cy = ((cu - cv) * 0.5 * s).clamp(0.0, hi as f32 - 1.0);
                let c = sample_rgba_nearest(src, w, h, cx, cy, BorderMode::Clamp);
                let edge = (u - cu).abs().max((v - cv).abs());
                let dim = if outline > 0.01 && edge > 0.42 { 1.0 - outline * 0.85 } else { 1.0 };
                let o = x * 4;
                row[o] = (c[0] * dim * 255.0).round() as u8;
                row[o + 1] = (c[1] * dim * 255.0).round() as u8;
                row[o + 2] = (c[2] * dim * 255.0).round() as u8;
                row[o + 3] = (c[3] * 255.0).round() as u8;
            }
        });
        return out;
    }

    // Square / Rectangular cell mosaic with exact area-mean or center-nearest sampling
    let gx = (wi + cell_w - 1) / cell_w;
    let gy = (hi + cell_h - 1) / cell_h;
    let mut cells = vec![[0u8; 4]; gx * gy];
    for by in 0..gy {
        let y0 = by * cell_h;
        let y1 = (y0 + cell_h).min(hi);
        for bx in 0..gx {
            let x0 = bx * cell_w;
            let x1 = (x0 + cell_w).min(wi);
            if nearest_mode {
                let cx = (x0 + x1) / 2;
                let cy = (y0 + y1) / 2;
                let o = (cy * wi + cx) * 4;
                cells[by * gx + bx] = [src[o], src[o + 1], src[o + 2], src[o + 3]];
            } else {
                let mut sum = [0u64; 4];
                let mut cnt = 0u64;
                for yy in y0..y1 {
                    for xx in x0..x1 {
                        let o = (yy * wi + xx) * 4;
                        sum[0] += src[o] as u64;
                        sum[1] += src[o + 1] as u64;
                        sum[2] += src[o + 2] as u64;
                        sum[3] += src[o + 3] as u64;
                        cnt += 1;
                    }
                }
                let c = cnt.max(1);
                cells[by * gx + bx] = [(sum[0] / c) as u8, (sum[1] / c) as u8, (sum[2] / c) as u8, (sum[3] / c) as u8];
            }
        }
    }

    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let by = y / cell_h;
        let on_y = outline > 0.01 && cell_h >= 3 && (y % cell_h) == 0;
        for x in 0..wi {
            let bx = x / cell_w;
            let on_x = outline > 0.01 && cell_w >= 3 && (x % cell_w) == 0;
            let col = cells[by * gx + bx];
            let dim = if on_x || on_y { 1.0 - outline * 0.85 } else { 1.0 };
            let o = x * 4;
            row[o] = (col[0] as f32 * dim).round() as u8;
            row[o + 1] = (col[1] as f32 * dim).round() as u8;
            row[o + 2] = (col[2] as f32 * dim).round() as u8;
            row[o + 3] = col[3];
        }
    });
    out
}

// ---------------------------------------------------------------------------
// 3. CRT & Scanlines V2 (Phosphor Masks, Gaussian Beam, Convergence, Halation — Audit §8.3)
// ---------------------------------------------------------------------------

pub fn fx_crt_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
) -> Vec<u8> {
    let scanlines = p_f32(nums, "scanlines", 0.45).clamp(0.0, 1.0);
    let pitch = p_f32(nums, "pitch", 3.0).clamp(1.5, 12.0);
    let curvature = p_f32(nums, "curvature", 0.12).clamp(0.0, 0.70);
    let bloom = p_f32(nums, "bloom", 0.35).clamp(0.0, 2.5);
    let mask_type = p_str(strs, "mask_type", "aperture_grille");
    let mask_str = p_f32(nums, "mask_strength", 0.22).clamp(0.0, 1.0);
    let mask_pitch = p_f32(nums, "mask_pitch", 3.0).clamp(2.0, 12.0);
    let beam_w = p_f32(nums, "beam_width", 0.72).clamp(0.25, 1.5);
    let conv_x = p_f32(nums, "convergence_x", 0.6).clamp(-8.0, 8.0);
    let conv_y = p_f32(nums, "convergence_y", 0.0).clamp(-8.0, 8.0);
    let corner_r = p_f32(nums, "corner_radius", 0.04).clamp(0.0, 0.25);
    let vignette = p_f32(nums, "vignette", 0.25).clamp(0.0, 1.0);
    let phase_turns = p_f32(nums, "phase_turns", 0.0);

    if scanlines < 1e-4 && curvature < 1e-4 && bloom < 1e-4 && (mask_type == "none" || mask_str < 1e-4)
        && conv_x.abs() < 1e-3 && conv_y.abs() < 1e-3 && corner_r < 1e-4 && vignette < 1e-4
    {
        return src.to_vec();
    }

    let wi = w as usize;
    let hi = h as usize;
    let fw = wi.max(1) as f32;
    let fh = hi.max(1) as f32;

    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let ny = (y as f32 + 0.5) / fh * 2.0 - 1.0;
        for x in 0..wi {
            let nx = (x as f32 + 0.5) / fw * 2.0 - 1.0;
            // Barrel distortion
            let r2 = nx * nx + ny * ny;
            let k = 1.0 + curvature * 0.42 * r2;
            let u = (nx * k) * 0.5 + 0.5;
            let v = (ny * k) * 0.5 + 0.5;
            let o = x * 4;

            if u < 0.0 || u > 1.0 || v < 0.0 || v > 1.0 {
                row[o] = 0; row[o + 1] = 0; row[o + 2] = 0; row[o + 3] = 255;
                continue;
            }
            // Bezel corner rounded rectangle mask
            let mut bezel = 1.0f32;
            if corner_r > 1e-4 {
                let bx = (u - 0.5).abs() - (0.5 - corner_r);
                let by = (v - 0.5).abs() - (0.5 - corner_r);
                let dist_corner = bx.max(0.0).hypot(by.max(0.0)) - corner_r;
                bezel = 1.0 - smoothstep(-0.008, 0.004, dist_corner);
            }

            let sx = u * (fw - 1.0);
            let sy = v * (fh - 1.0);
            // RGB beam convergence offsets
            let cr = sample_rgba_bilinear(src, w, h, sx - conv_x, sy - conv_y, BorderMode::Clamp);
            let cg = sample_rgba_bilinear(src, w, h, sx, sy, BorderMode::Clamp);
            let cb = sample_rgba_bilinear(src, w, h, sx + conv_x, sy + conv_y, BorderMode::Clamp);
            let mut rgb = [srgb_to_linear(cr[0]), srgb_to_linear(cg[1]), srgb_to_linear(cb[2])];

            // Brightness-dependent Gaussian CRT scan beam (with seamless continuous phase_turns roll!)
            if scanlines > 1e-4 {
                let phase = (sy / pitch - phase_turns).rem_euclid(1.0) - 0.5;
                let lum = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
                let sigma = (0.18 + 0.24 * lum.sqrt()) * beam_w;
                let beam = (-0.5 * (phase / sigma.max(0.06)).powi(2)).exp();
                let scan_mul = (1.0 - scanlines) + scanlines * (beam * 1.25).min(1.25);
                rgb[0] *= scan_mul;
                rgb[1] *= scan_mul;
                rgb[2] *= scan_mul;
            }

            // Procedural Phosphor Mask in display space (with energy compensation!)
            if mask_type != "none" && mask_str > 1e-4 {
                let tri = ((x as f32 / mask_pitch).rem_euclid(1.0) * 3.0).floor() as usize % 3;
                let mut m_rgb = [1.0 - mask_str; 3];
                match mask_type {
                    "slot_mask" => {
                        let stagger = if ((x as f32 / mask_pitch).floor() as i32) & 1 != 0 { 0.5 } else { 0.0 };
                        let slot_y = (y as f32 / (mask_pitch * 1.5) + stagger).rem_euclid(1.0);
                        let slot_gap = if slot_y < 0.18 { 1.0 - mask_str * 0.85 } else { 1.0 };
                        m_rgb[tri] = 1.0 + mask_str * 0.45;
                        for c in 0..3 { m_rgb[c] *= slot_gap; }
                    }
                    "shadow_dot" => {
                        let row_stagger = if ((y as f32 / mask_pitch).floor() as i32) & 1 != 0 { 1.5 } else { 0.0 };
                        let tri_d = (((x as f32 + row_stagger) / mask_pitch).rem_euclid(1.0) * 3.0).floor() as usize % 3;
                        let vy = (y as f32 / mask_pitch).rem_euclid(1.0) - 0.5;
                        let dot_v = (1.0 - vy.abs() * 1.4).clamp(0.35, 1.0);
                        m_rgb[tri_d] = (1.0 + mask_str * 0.55) * dot_v;
                    }
                    _ => {
                        // Aperture grille (Trinitron vertical phosphor stripes)
                        m_rgb[tri] = 1.0 + mask_str * 0.50;
                    }
                }
                rgb[0] *= m_rgb[0];
                rgb[1] *= m_rgb[1];
                rgb[2] *= m_rgb[2];
            }

            // Tube edge vignette
            let vig = if vignette > 1e-4 {
                (1.0 - vignette * 0.55 * r2).clamp(0.15, 1.0)
            } else {
                1.0
            };

            row[o] = (linear_to_srgb(rgb[0] * vig * bezel) * 255.0).round() as u8;
            row[o + 1] = (linear_to_srgb(rgb[1] * vig * bezel) * 255.0).round() as u8;
            row[o + 2] = (linear_to_srgb(rgb[2] * vig * bezel) * 255.0).round() as u8;
            row[o + 3] = (cg[3] * 255.0).round() as u8;
        }
    });

    if bloom > 0.02 {
        let cfg = GlowSettings {
            enabled: true,
            threshold_mode: ThresholdMode::MaxChannel,
            threshold: 0.30,
            knee: 0.25,
            strength: bloom,
            near_radius_px: 2.0,
            medium_radius_px: 7.0,
            wide_radius_px: 18.0,
            near_weight: 0.60,
            medium_weight: 0.30,
            wide_weight: 0.10,
            exposure_ev: 0.0,
            tonemap: ToneMapMode::Shoulder,
            tint: [255, 255, 255],
        };
        return render_standalone_bloom(&out, w, h, &cfg, ctx.length_scale(true), AlphaPolicy::Preserve, false);
    }
    out
}

// ---------------------------------------------------------------------------
// 4. Chromatic Shift V2 (Linear / Radial / Tangential + Border Mode — Audit §8.4)
// ---------------------------------------------------------------------------

pub fn fx_chromatic_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let amount = p_f32(nums, "amount", 4.0).clamp(-48.0, 48.0);
    let g_off = p_f32(nums, "green_offset", 0.0).clamp(-24.0, 24.0);
    if amount.abs() < 1e-4 && g_off.abs() < 1e-4 {
        return src.to_vec();
    }
    let mode = p_str(strs, "mode", "linear");
    let angle = p_f32(nums, "angle_deg", 0.0).to_radians();
    let cx = p_f32(nums, "center_x", 0.5).clamp(0.0, 1.0) * w as f32;
    let cy = p_f32(nums, "center_y", 0.5).clamp(0.0, 1.0) * h as f32;
    let border = border_from_str(p_str(strs, "border", "clamp"));
    let wi = w as usize;
    let max_r = (w as f32).hypot(h as f32) * 0.5;
    let (sa, ca) = angle.sin_cos();

    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let yf = y as f32;
        for x in 0..wi {
            let xf = x as f32;
            let (dx, dy) = match mode {
                "radial" => {
                    let vx = xf - cx;
                    let vy = yf - cy;
                    let r_norm = (vx.hypot(vy) / max_r.max(1.0)).clamp(0.0, 1.5);
                    let len = vx.hypot(vy).max(1e-4);
                    (vx / len * amount * r_norm * r_norm * 2.2, vy / len * amount * r_norm * r_norm * 2.2)
                }
                "tangential" => {
                    let vx = xf - cx;
                    let vy = yf - cy;
                    let r_norm = (vx.hypot(vy) / max_r.max(1.0)).clamp(0.0, 1.5);
                    let len = vx.hypot(vy).max(1e-4);
                    (-vy / len * amount * r_norm * 1.8, vx / len * amount * r_norm * 1.8)
                }
                _ => (amount * ca, amount * sa),
            };
            let gdx = g_off * ca;
            let gdy = g_off * sa;
            let cr = sample_rgba_bilinear(src, w, h, xf + dx, yf + dy, border);
            let cg = sample_rgba_bilinear(src, w, h, xf + gdx, yf + gdy, border);
            let cb = sample_rgba_bilinear(src, w, h, xf - dx, yf - dy, border);
            let o = x * 4;
            row[o] = (cr[0] * 255.0).round() as u8;
            row[o + 1] = (cg[1] * 255.0).round() as u8;
            row[o + 2] = (cb[2] * 255.0).round() as u8;
            row[o + 3] = src[(y * wi + x) * 4 + 3];
        }
    });
    out
}

// ---------------------------------------------------------------------------
// 5. Glitch Slice V2 (Horizontal / Vertical / 2D Blocks + Shift/Repeat/Swap — Audit §8.5)
// ---------------------------------------------------------------------------

pub fn fx_glitch_slice_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
) -> Vec<u8> {
    let intensity = p_f32(nums, "intensity", 0.45).clamp(0.0, 1.0);
    if intensity <= 0.002 {
        return src.to_vec();
    }
    let slices = p_f32(nums, "slices", 18.0).round().clamp(2.0, 128.0) as usize;
    let rgb_split = p_f32(nums, "rgb_split", 6.0).clamp(0.0, 48.0);
    let direction = p_str(strs, "direction", "horizontal");
    let slice_op = p_str(strs, "slice_op", "shift");
    let lock_seed = p_f32(nums, "lock_seed", 0.0) >= 0.5;
    let base_seed = parse_seed_u64(p_str(strs, "seed", "77"), 77);
    let seed = if lock_seed {
        base_seed
    } else {
        base_seed ^ (ctx.frame_idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
    };

    let wi = w as usize;
    let hi = h as usize;
    let mut out = vec![0u8; src.len()];
    let max_shift = (wi.max(hi) as f32 * 0.18 * intensity).max(2.0);

    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            let (band_id, sec_id) = match direction {
                "vertical" => ((x * slices / wi.max(1)) as i32, 0i32),
                "blocks" => ((y * slices / hi.max(1)) as i32, (x * (slices / 2).max(2) / wi.max(1)) as i32),
                _ => ((y * slices / hi.max(1)) as i32, 0i32),
            };
            let trigger = krita_noise_2d(band_id, sec_id, seed);
            let o = x * 4;
            if trigger > (1.0 - intensity * 0.72) {
                let shift = (krita_noise_2d(band_id + 17, sec_id + 31, seed ^ 0x55AA) - 0.5) * 2.0 * max_shift;
                let split = (krita_noise_2d(band_id + 53, sec_id + 7, seed ^ 0xAA55) - 0.5) * 2.0 * rgb_split;
                let (sx, sy) = match (direction, slice_op) {
                    ("vertical", "repeat") => (x as f32, ((y / 8) * 8) as f32),
                    ("vertical", "swap") => (
                        ((x as f32 + shift * 2.0).rem_euclid(wi as f32)),
                        y as f32,
                    ),
                    ("vertical", _) => (x as f32, y as f32 + shift),
                    (_, "repeat") => (((x / 12) * 12) as f32 + shift * 0.25, y as f32),
                    (_, "swap") => (
                        x as f32 + shift * 0.5,
                        (y as f32 + shift).rem_euclid(hi as f32),
                    ),
                    _ => (x as f32 + shift, y as f32),
                };
                let cr = sample_rgba_nearest(src, w, h, sx + split, sy, BorderMode::Wrap);
                let cg = sample_rgba_nearest(src, w, h, sx, sy, BorderMode::Wrap);
                let cb = sample_rgba_nearest(src, w, h, sx - split, sy, BorderMode::Wrap);
                row[o] = (cr[0] * 255.0) as u8;
                row[o + 1] = (cg[1] * 255.0) as u8;
                row[o + 2] = (cb[2] * 255.0) as u8;
                row[o + 3] = (cg[3] * 255.0) as u8;
            } else {
                let si = (y * wi + x) * 4;
                row[o..o + 4].copy_from_slice(&src[si..si + 4]);
            }
        }
    });
    out
}

// ---------------------------------------------------------------------------
// 6. VHS Analog Warp V2 (Seconds-Based Tracking, Head-Switch, Dropouts — Audit §8.6)
// ---------------------------------------------------------------------------

pub fn fx_vhs_warp_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
) -> Vec<u8> {
    let wave_amp = p_f32(nums, "wave_amp", 6.0).clamp(0.0, 40.0);
    let wave_freq = p_f32(nums, "wave_freq", 0.04).clamp(0.002, 0.35);
    let tracking = p_f32(nums, "tracking", 0.35).clamp(0.0, 1.0);
    let chroma_bleed = p_f32(nums, "chroma_bleed", 4.0).clamp(0.0, 32.0);
    let head_switch = p_f32(nums, "head_switch", 0.25).clamp(0.0, 1.0);
    let dropouts = p_f32(nums, "dropouts", 0.15).clamp(0.0, 1.0);
    let band_speed = p_f32(nums, "band_speed", 0.18).clamp(-2.0, 2.0);
    let seed = parse_seed_u64(p_str(strs, "seed", "1989"), 1989);

    if wave_amp < 1e-4 && tracking < 1e-4 && chroma_bleed < 1e-4 && head_switch < 1e-4 && dropouts < 1e-4 {
        return src.to_vec();
    }

    let wi = w as usize;
    let hi = h as usize;
    let t = ctx.time_seconds as f32;
    let track_pos = (t * band_speed).rem_euclid(1.0) * hi as f32;
    let phase = t * 5.2;
    let frame_salt = seed ^ ((t * 24.0).floor() as i64 as u64).wrapping_mul(0xBF58_476D);

    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let yf = y as f32;
        let mut dx = (yf * wave_freq + phase).sin() * wave_amp;
        // Bottom-of-frame VHS head switching skew (Audit §8.6!)
        let bottom_frac = (yf / hi.max(1) as f32 - 0.92) / 0.08;
        if head_switch > 0.01 && bottom_frac > 0.0 {
            dx += bottom_frac * bottom_frac * head_switch * 26.0;
        }
        // Rolling tracking band in seconds (not frame count!)
        let band_h = (hi as f32 * 0.045 * tracking).max(2.0);
        let in_track = tracking > 0.02 && (yf - track_pos).abs() < band_h;
        if in_track {
            dx += (krita_noise_2d(y as i32, 3, frame_salt) - 0.5) * 32.0 * tracking;
        }
        // Horizontal white dropout streak trigger per scanline
        let drop_row = dropouts > 0.01 && krita_noise_2d(y as i32, 91, frame_salt ^ 0xD00D) > (1.0 - dropouts * 0.06);
        let drop_x0 = (krita_noise_2d(y as i32, 11, frame_salt) * wi as f32) as usize;
        let drop_len = (16.0 + krita_noise_2d(y as i32, 23, frame_salt) * 80.0 * dropouts) as usize;

        for x in 0..wi {
            let sx = x as f32 + dx;
            let base = sample_rgba_bilinear(src, w, h, sx, yf, BorderMode::Clamp);
            let bleed_c = if chroma_bleed > 0.1 {
                sample_rgba_bilinear(src, w, h, sx + chroma_bleed, yf, BorderMode::Clamp)
            } else {
                base
            };
            // Blend chroma difference only so neutral grayscale stays neutral!
            let y_base = luma_rec709(base[0], base[1], base[2]);
            let y_bleed = luma_rec709(bleed_c[0], bleed_c[1], bleed_c[2]);
            let mut r = (y_base + (base[0] - y_base) * 0.55 + (bleed_c[0] - y_bleed) * 0.45).clamp(0.0, 1.0);
            let mut g = (y_base + (base[1] - y_base) * 0.55 + (bleed_c[1] - y_bleed) * 0.45).clamp(0.0, 1.0);
            let mut b = (y_base + (base[2] - y_base) * 0.55 + (bleed_c[2] - y_bleed) * 0.45).clamp(0.0, 1.0);

            if in_track && krita_noise_2d(x as i32, y as i32, frame_salt) > (0.94 - tracking * 0.25) {
                r = 0.96; g = 0.96; b = 0.94;
            }
            if drop_row && x >= drop_x0 && x < drop_x0 + drop_len {
                let fade = 1.0 - (x - drop_x0) as f32 / drop_len.max(1) as f32;
                r = (r + fade * 0.85).min(1.0);
                g = (g + fade * 0.85).min(1.0);
                b = (b + fade * 0.85).min(1.0);
            }
            let o = x * 4;
            row[o] = (r * 255.0).round() as u8;
            row[o + 1] = (g * 255.0).round() as u8;
            row[o + 2] = (b * 255.0).round() as u8;
            row[o + 3] = (base[3] * 255.0).round() as u8;
        }
    });
    out
}

// ---------------------------------------------------------------------------
// 7. Sobel / Scharr / Prewitt / Laplacian Edge V2 (Audit §8.7)
// ---------------------------------------------------------------------------

pub fn fx_sobel_edge_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let strength = p_f32(nums, "strength", 0.65).clamp(0.0, 1.0);
    if strength <= 1e-4 {
        return src.to_vec();
    }
    let op = p_str(strs, "operator", "sobel");
    let thresh = p_f32(nums, "threshold", 0.10).clamp(0.0, 0.95);
    let pre_blur = p_f32(nums, "pre_blur", 0.0).clamp(0.0, 8.0);
    let display = p_str(strs, "display", "ink_overlay");
    let invert = p_f32(nums, "invert", 0.0) >= 0.5;

    let wi = w as usize;
    let hi = h as usize;
    let mut luma: Vec<f32> = (0..wi * hi)
        .map(|i| {
            let o = i * 4;
            luma_rec709(src[o] as f32 / 255.0, src[o + 1] as f32 / 255.0, src[o + 2] as f32 / 255.0)
        })
        .collect();
    if pre_blur >= 0.25 {
        luma = separable_gaussian_f32(&luma, w, h, pre_blur);
    }

    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let yi = y as i32;
        let at = |xx: i32, yy: i32| -> f32 {
            luma[(yy.clamp(0, hi as i32 - 1) as usize) * wi + (xx.clamp(0, wi as i32 - 1) as usize)]
        };
        for x in 0..wi {
            let xi = x as i32;
            let (gx, gy, mag) = match op {
                "scharr" => {
                    let gx = (-3.0 * at(xi - 1, yi - 1) - 10.0 * at(xi - 1, yi) - 3.0 * at(xi - 1, yi + 1)
                        + 3.0 * at(xi + 1, yi - 1) + 10.0 * at(xi + 1, yi) + 3.0 * at(xi + 1, yi + 1)) / 16.0;
                    let gy = (-3.0 * at(xi - 1, yi - 1) - 10.0 * at(xi, yi - 1) - 3.0 * at(xi + 1, yi - 1)
                        + 3.0 * at(xi - 1, yi + 1) + 10.0 * at(xi, yi + 1) + 3.0 * at(xi + 1, yi + 1)) / 16.0;
                    (gx, gy, gx.hypot(gy) * 2.2)
                }
                "prewitt" => {
                    let gx = (-at(xi - 1, yi - 1) - at(xi - 1, yi) - at(xi - 1, yi + 1)
                        + at(xi + 1, yi - 1) + at(xi + 1, yi) + at(xi + 1, yi + 1)) / 3.0;
                    let gy = (-at(xi - 1, yi - 1) - at(xi, yi - 1) - at(xi + 1, yi - 1)
                        + at(xi - 1, yi + 1) + at(xi, yi + 1) + at(xi + 1, yi + 1)) / 3.0;
                    (gx, gy, gx.hypot(gy) * 2.0)
                }
                "laplacian" => {
                    let lap = (-4.0 * at(xi, yi)
                        + at(xi - 1, yi) + at(xi + 1, yi) + at(xi, yi - 1) + at(xi, yi + 1)).abs();
                    (lap, 0.0, lap * 2.5)
                }
                _ => {
                    let gx = (-at(xi - 1, yi - 1) - 2.0 * at(xi - 1, yi) - at(xi - 1, yi + 1)
                        + at(xi + 1, yi - 1) + 2.0 * at(xi + 1, yi) + at(xi + 1, yi + 1)) / 4.0;
                    let gy = (-at(xi - 1, yi - 1) - 2.0 * at(xi, yi - 1) - at(xi + 1, yi - 1)
                        + at(xi - 1, yi + 1) + 2.0 * at(xi, yi + 1) + at(xi + 1, yi + 1)) / 4.0;
                    (gx, gy, gx.hypot(gy) * 2.0)
                }
            };
            let mut e = ((mag - thresh) / (1.0 - thresh).max(0.05)).clamp(0.0, 1.0);
            if invert {
                e = 1.0 - e;
            }
            let o = x * 4;
            let si = (y * wi + x) * 4;
            match display {
                "white_on_black" => {
                    let v = (e * strength * 255.0).round() as u8;
                    row[o] = v; row[o + 1] = v; row[o + 2] = v;
                }
                "black_on_white" => {
                    let v = ((1.0 - e * strength) * 255.0).round() as u8;
                    row[o] = v; row[o + 1] = v; row[o + 2] = v;
                }
                "direction_rgb" => {
                    let ang = gy.atan2(gx);
                    let r = ((0.5 + 0.5 * ang.cos()) * e * strength * 255.0).round() as u8;
                    let g = ((0.5 + 0.5 * ang.sin()) * e * strength * 255.0).round() as u8;
                    let b = ((1.0 - 0.5 * ang.cos()) * e * strength * 255.0).round() as u8;
                    row[o] = r; row[o + 1] = g; row[o + 2] = b;
                }
                _ => {
                    let keep = 1.0 - e * strength;
                    row[o] = (src[si] as f32 * keep).round() as u8;
                    row[o + 1] = (src[si + 1] as f32 * keep).round() as u8;
                    row[o + 2] = (src[si + 2] as f32 * keep).round() as u8;
                }
            }
            row[o + 3] = src[si + 3];
        }
    });
    out
}

// ---------------------------------------------------------------------------
// 8. Blur & Unsharp Mask Sharpen V2 (Alpha-Premultiplied Gaussian — Audit §8.8)
// ---------------------------------------------------------------------------

pub fn fx_blur_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let radius = p_f32(nums, "radius", 2.0).clamp(0.0, 48.0);
    if radius < 0.15 {
        return src.to_vec();
    }
    let kernel = p_str(strs, "kernel", "gaussian");
    let aniso = p_f32(nums, "anisotropy", 1.0).clamp(0.1, 4.0);
    let angle = p_f32(nums, "angle_deg", 0.0).to_radians();

    match kernel {
        "box" => separable_box_blur(src, w, h, radius.round().clamp(1.0, 24.0) as i32),
        "motion" => {
            let wi = w as usize;
            let taps = (radius.round() as i32).clamp(2, 24);
            let (sa, ca) = angle.sin_cos();
            let mut out = vec![0u8; src.len()];
            out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
                for x in 0..wi {
                    let mut acc = [0.0f32; 4];
                    let cnt = (taps * 2 + 1) as f32;
                    for d in -taps..=taps {
                        let df = d as f32 * (radius / taps as f32);
                        let c = sample_rgba_bilinear(src, w, h, x as f32 + df * ca, y as f32 + df * sa, BorderMode::Clamp);
                        for ch in 0..4 { acc[ch] += c[ch]; }
                    }
                    let o = x * 4;
                    for ch in 0..4 { row[o + ch] = (acc[ch] / cnt * 255.0).round() as u8; }
                }
            });
            out
        }
        "radial" => {
            let wi = w as usize;
            let cx = w as f32 * 0.5;
            let cy = h as f32 * 0.5;
            let samples = 12usize;
            let step_str = (radius / 180.0).clamp(0.002, 0.25);
            let mut out = vec![0u8; src.len()];
            out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
                let dy = y as f32 - cy;
                for x in 0..wi {
                    let dx = x as f32 - cx;
                    let mut acc = [0.0f32; 4];
                    for s in 0..samples {
                        let scale = 1.0 - step_str * (s as f32 / (samples - 1) as f32);
                        let c = sample_rgba_bilinear(src, w, h, cx + dx * scale, cy + dy * scale, BorderMode::Clamp);
                        for ch in 0..4 { acc[ch] += c[ch]; }
                    }
                    let o = x * 4;
                    for ch in 0..4 { row[o + ch] = (acc[ch] / samples as f32 * 255.0).round() as u8; }
                }
            });
            out
        }
        _ => {
            // Alpha-aware premultiplied separable Gaussian blur (Audit §8.8!)
            let sx = radius * aniso.sqrt();
            let sy = radius / aniso.sqrt();
            separable_gaussian_rgba_premul(src, w, h, sx, sy)
        }
    }
}

pub fn fx_sharpen_v2(src: &[u8], w: u32, h: u32, nums: &HashMap<String, f32>) -> Vec<u8> {
    let amount = p_f32(nums, "amount", 0.8).clamp(0.0, 4.0);
    if amount <= 0.005 {
        return src.to_vec();
    }
    let radius = p_f32(nums, "radius", 1.2).clamp(0.3, 12.0);
    let thresh = p_f32(nums, "threshold", 0.02).clamp(0.0, 0.5);
    let halo_lim = p_f32(nums, "halo_limit", 0.35).clamp(0.05, 1.0);
    let luma_only = p_f32(nums, "luma_only", 1.0) >= 0.5;

    let blurred = separable_gaussian_rgba_premul(src, w, h, radius, radius);
    let mut out = src.to_vec();
    out.par_chunks_exact_mut(4)
        .zip(blurred.par_chunks_exact(4))
        .for_each(|(px, bl)| {
            if luma_only {
                let ls = luma_rec709(px[0] as f32 / 255.0, px[1] as f32 / 255.0, px[2] as f32 / 255.0);
                let lb = luma_rec709(bl[0] as f32 / 255.0, bl[1] as f32 / 255.0, bl[2] as f32 / 255.0);
                let diff = ls - lb;
                if diff.abs() > thresh {
                    let delta = (diff * amount).clamp(-halo_lim, halo_lim);
                    for ch in 0..3 {
                        let v = (px[ch] as f32 / 255.0 + delta).clamp(0.0, 1.0);
                        px[ch] = (v * 255.0).round() as u8;
                    }
                }
            } else {
                for ch in 0..3 {
                    let s = px[ch] as f32 / 255.0;
                    let b = bl[ch] as f32 / 255.0;
                    let diff = s - b;
                    if diff.abs() > thresh {
                        let delta = (diff * amount).clamp(-halo_lim, halo_lim);
                        px[ch] = ((s + delta).clamp(0.0, 1.0) * 255.0).round() as u8;
                    }
                }
            }
        });
    out
}

// ---------------------------------------------------------------------------
// 9. Vignette & Film Grain V2 (Audit §8.9)
// ---------------------------------------------------------------------------

pub fn fx_vignette_v2(src: &[u8], w: u32, h: u32, nums: &HashMap<String, f32>) -> Vec<u8> {
    let strength = p_f32(nums, "strength", 0.45).clamp(-2.0, 2.0);
    if strength.abs() <= 1e-4 {
        return src.to_vec();
    }
    let feather = p_f32(nums, "feather", 0.55).clamp(0.05, 1.5);
    let roundness = p_f32(nums, "roundness", 2.0).clamp(1.0, 6.0);
    let cx = p_f32(nums, "center_x", 0.5).clamp(0.0, 1.0);
    let cy = p_f32(nums, "center_y", 0.5).clamp(0.0, 1.0);
    let radius = p_f32(nums, "radius", 0.80).clamp(0.10, 1.8);

    let wi = w as usize;
    let fw = w.max(1) as f32;
    let fh = h.max(1) as f32;
    let mut out = src.to_vec();
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let ny = ((y as f32 + 0.5) / fh - cy) * 2.0;
        for x in 0..wi {
            let nx = ((x as f32 + 0.5) / fw - cx) * 2.0;
            let d = (nx.abs().powf(roundness) + ny.abs().powf(roundness)).powf(1.0 / roundness);
            let mask = smoothstep(radius - feather * 0.5, radius + feather, d);
            // Linear exposure attenuation 2^(-EV * mask) (Audit §8.9!)
            let gain = 2.0f32.powf(-strength * 2.4 * mask);
            let o = x * 4;
            row[o] = (linear_to_srgb(srgb_to_linear(row[o] as f32 / 255.0) * gain) * 255.0).round() as u8;
            row[o + 1] = (linear_to_srgb(srgb_to_linear(row[o + 1] as f32 / 255.0) * gain) * 255.0).round() as u8;
            row[o + 2] = (linear_to_srgb(srgb_to_linear(row[o + 2] as f32 / 255.0) * gain) * 255.0).round() as u8;
        }
    });
    out
}

pub fn fx_film_grain_v2(
    src: &[u8],
    w: u32,
    _h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
) -> Vec<u8> {
    let amount = p_f32(nums, "amount", 0.18).clamp(0.0, 0.8);
    if amount <= 0.001 {
        return src.to_vec();
    }
    let size_px = p_f32(nums, "size_px", 1.2).clamp(0.5, 8.0);
    let chroma_mix = p_f32(nums, "chroma_mix", 0.15).clamp(0.0, 1.0);
    let shadow_guard = p_f32(nums, "shadow_protect", 0.25).clamp(0.0, 1.0);
    let motion = p_str(strs, "motion", "cadence24");
    let loop_period = p_f32(nums, "loop_period_frames", 150.0).round().clamp(2.0, 36000.0) as u64;
    let base_seed = parse_seed_u64(p_str(strs, "seed", "35"), 35);
    let tick: u64 = match motion {
        "locked" => 0,
        "periodic" => (ctx.frame_idx as u64) % loop_period,
        "every_frame" => ctx.frame_idx as u64,
        _ => (ctx.time_seconds * 24.0).floor() as i64 as u64, // Authentic 24Hz film gate cadence!
    };
    let seed = base_seed ^ tick.wrapping_mul(0x9E37_79B9_7F4A_7C15);

    let wi = w as usize;
    let inv_sz = 1.0 / size_px;
    let mut out = src.to_vec();
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let fy = y as f32 * inv_sz;
        for x in 0..wi {
            let fx = x as f32 * inv_sz;
            let o = x * 4;
            let r0 = row[o] as f32 / 255.0;
            let g0 = row[o + 1] as f32 / 255.0;
            let b0 = row[o + 2] as f32 / 255.0;
            let l = luma_rec709(r0, g0, b0);
            // Midtone-peaked photographic grain visibility
            let response = (1.0 - shadow_guard) + shadow_guard * (4.0 * l * (1.0 - l));
            let mono = smooth_value_noise_2d(fx, fy, seed);
            let nr = if chroma_mix > 0.01 {
                mono * (1.0 - chroma_mix) + smooth_value_noise_2d(fx + 19.3, fy + 7.1, seed ^ 0x111) * chroma_mix
            } else {
                mono
            };
            let ng = if chroma_mix > 0.01 {
                mono * (1.0 - chroma_mix) + smooth_value_noise_2d(fx + 43.7, fy + 29.5, seed ^ 0x222) * chroma_mix
            } else {
                mono
            };
            let nb = if chroma_mix > 0.01 {
                mono * (1.0 - chroma_mix) + smooth_value_noise_2d(fx + 71.1, fy + 53.9, seed ^ 0x333) * chroma_mix
            } else {
                mono
            };
            let amp = amount * response;
            row[o] = ((r0 + nr * amp).clamp(0.0, 1.0) * 255.0).round() as u8;
            row[o + 1] = ((g0 + ng * amp).clamp(0.0, 1.0) * 255.0).round() as u8;
            row[o + 2] = ((b0 + nb * amp).clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    });
    out
}

// ---------------------------------------------------------------------------
// 10. Multi-Stop Gradient / Duotone Remap V2 (Audit §8.10)
// ---------------------------------------------------------------------------

pub fn fx_duotone_gradient_v2(
    src: &[u8],
    w: u32,
    h: u32,
    col_a: [u8; 3],
    col_b: [u8; 3],
    gradient: &[GradientStop],
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let contrast = p_f32(nums, "contrast", 0.20).clamp(-0.8, 2.0);
    let use_grad = p_f32(nums, "use_gradient", 0.0) >= 0.5 && !gradient.is_empty();
    let invert = p_f32(nums, "invert", 0.0) >= 0.5;
    let dither_mix = p_f32(nums, "dither_mix", 0.0).clamp(0.0, 1.0);
    let interp = match p_str(strs, "interp", "ok_lab") {
        "linear_rgb" => GradientInterp::LinearRgb,
        "stepped" => GradientInterp::Stepped,
        _ => GradientInterp::OkLab,
    };
    let guide_src = match p_str(strs, "guide_source", "luma709") {
        "luma_linear" => GuideSource::LumaLinear,
        "red" => GuideSource::Red,
        "green" => GuideSource::Green,
        "blue" => GuideSource::Blue,
        "edge_mag" => GuideSource::EdgeMag,
        _ => GuideSource::Luma709,
    };

    let stops = if use_grad {
        gradient.to_vec()
    } else if !gradient.is_empty() && p_f32(nums, "use_gradient", 0.0) > 0.0 {
        gradient.to_vec()
    } else {
        vec![
            GradientStop { position: 0.0, srgb: col_a },
            GradientStop { position: 1.0, srgb: col_b },
        ]
    };
    let default_stops = floral_spectral_stops();
    let lut = CompiledGradient::compile(if stops.is_empty() { &default_stops } else { &stops }, interp);

    let gcfg = GuideSettings {
        source: guide_src,
        black: 0.0,
        white: 1.0,
        gamma: 1.0,
        blur_px: 0.0,
        invert,
        edge_mix: 0.0,
    };
    let (guide, _) = extract_guide_and_edges(src, w, h, &gcfg, 1.0, false);

    let cm = (1.0 + contrast).max(0.1);
    let wi = w as usize;
    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            let i = y * wi + x;
            let mut t = ((guide[i] - 0.5) * cm + 0.5).clamp(0.0, 1.0);
            if dither_mix > 0.01 {
                let b = (dither_factor_bayer_8(x as i32, y as i32) - 0.5) * 0.045 * dither_mix;
                t = (t + b).clamp(0.0, 1.0);
            }
            let c_lin = lut.sample_linear(t);
            let o = x * 4;
            row[o] = (linear_to_srgb(c_lin[0]) * 255.0).round() as u8;
            row[o + 1] = (linear_to_srgb(c_lin[1]) * 255.0).round() as u8;
            row[o + 2] = (linear_to_srgb(c_lin[2]) * 255.0).round() as u8;
            row[o + 3] = src[i * 4 + 3];
        }
    });
    out
}

// ---------------------------------------------------------------------------
// 11. Transform & Crop V2 (Rotation, Scale X/Y, Flips, Nearest/Bilinear/Bicubic — Audit §8.11)
// ---------------------------------------------------------------------------

pub fn fx_transform_v2(
    src: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let scale = p_f32(nums, "scale", 1.0).clamp(0.05, 16.0);
    let sx_m = p_f32(nums, "scale_x", 1.0).clamp(0.05, 8.0) * scale;
    let sy_m = p_f32(nums, "scale_y", 1.0).clamp(0.05, 8.0) * scale;
    let rot_deg = p_f32(nums, "rotation_deg", 0.0);
    let pan_x = p_f32(nums, "pan_x", 0.0);
    let pan_y = p_f32(nums, "pan_y", 0.0);
    let flip_h = p_f32(nums, "flip_h", 0.0) >= 0.5;
    let flip_v = p_f32(nums, "flip_v", 0.0) >= 0.5;
    let cl = p_f32(nums, "crop_l", 0.0).clamp(0.0, 0.45);
    let cr = p_f32(nums, "crop_r", 0.0).clamp(0.0, 0.45);
    let ct = p_f32(nums, "crop_t", 0.0).clamp(0.0, 0.45);
    let cb = p_f32(nums, "crop_b", 0.0).clamp(0.0, 0.45);

    if (sx_m - 1.0).abs() < 1e-4
        && (sy_m - 1.0).abs() < 1e-4
        && rot_deg.abs() < 1e-4
        && pan_x.abs() < 1e-4
        && pan_y.abs() < 1e-4
        && !flip_h
        && !flip_v
        && cl < 1e-4
        && cr < 1e-4
        && ct < 1e-4
        && cb < 1e-4
    {
        return src.to_vec();
    }

    let filter = p_str(strs, "filter", "bilinear");
    let border = border_from_str(p_str(strs, "border", "transparent"));
    let wi = w as usize;
    let fw = w.max(1) as f32;
    let fh = h.max(1) as f32;
    let cx = fw * 0.5;
    let cy = fh * 0.5;
    let inv_sx = (if flip_h { -1.0 } else { 1.0 }) / sx_m;
    let inv_sy = (if flip_v { -1.0 } else { 1.0 }) / sy_m;
    let (sr, cr_a) = (-rot_deg.to_radians()).sin_cos();

    let x_min = (fw * cl) as usize;
    let x_max = (fw * (1.0 - cr)) as usize;
    let y_min = (fh * ct) as usize;
    let y_max = (fh * (1.0 - cb)) as usize;
    let fill_a = if border == BorderMode::Transparent { 0u8 } else { 255u8 };

    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        if y < y_min || y >= y_max {
            for x in 0..wi { row[x * 4 + 3] = fill_a; }
            return;
        }
        let dy = (y as f32 + 0.5) - cy - pan_y * fh;
        for x in 0..wi {
            let o = x * 4;
            if x < x_min || x >= x_max {
                row[o + 3] = fill_a;
                continue;
            }
            let dx = (x as f32 + 0.5) - cx - pan_x * fw;
            let rx = (dx * cr_a - dy * sr) * inv_sx + cx - 0.5;
            let ry = (dx * sr + dy * cr_a) * inv_sy + cy - 0.5;
            let c = match filter {
                "nearest" => sample_rgba_nearest(src, w, h, rx + 0.5, ry + 0.5, border),
                "bicubic" => sample_rgba_bicubic(src, w, h, rx, ry, border),
                _ => sample_rgba_bilinear(src, w, h, rx, ry, border),
            };
            row[o] = (c[0] * 255.0).round() as u8;
            row[o + 1] = (c[1] * 255.0).round() as u8;
            row[o + 2] = (c[2] * 255.0).round() as u8;
            row[o + 3] = (c[3] * 255.0).round() as u8;
        }
    });
    out
}
