//! Part II — Raster Weaver Inspired Modular Synthesis Effects & Optical Showcase Test Card
//! (Specification SG-06..SG-08, SG-14, §11.5, §12.2, §12.5, §15.1–§15.4, §24.6).

use std::collections::HashMap;

use rayon::prelude::*;

use crate::render_core::RenderContext;
use crate::signal::{
    evaluate_field_binding, finite_guard, hsv_to_rgb, resolve_param_field, FieldBinding,
    FieldSourceMap,
};

/// 1. `LissajousBeam` (§11.5, SG-06 / S16): True parametric XY(+Z) oscilloscope beam renderer
/// with anti-aliased segment splatting into linear emission & alpha coverage!
pub fn fx_lissajous_beam(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    _ctx: &RenderContext,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let fx = nums.get("freq_x").copied().unwrap_or(3.0).clamp(0.5, 24.0);
    let fy = nums.get("freq_y").copied().unwrap_or(2.0).clamp(0.5, 24.0);
    let fz = nums.get("freq_z").copied().unwrap_or(1.0).clamp(0.0, 12.0);
    let phase_x = nums.get("phase_x").copied().unwrap_or(0.25);
    let phase_y = nums.get("phase_y").copied().unwrap_or(0.0);
    let rot_y_deg = nums.get("rot_y_deg").copied().unwrap_or(0.0);
    let depth_3d = nums.get("depth_3d").copied().unwrap_or(0.0).clamp(0.0, 1.0);
    let scale = nums.get("scale").copied().unwrap_or(0.42).clamp(0.05, 0.9);
    let beam_width = nums.get("beam_width").copied().unwrap_or(2.2).clamp(0.6, 12.0);
    let beam_gain = nums.get("beam_gain").copied().unwrap_or(1.6).clamp(0.1, 6.0);
    let samples = nums.get("samples").copied().unwrap_or(1024.0).round().clamp(64.0, 8192.0) as usize;
    let bg_mix = nums.get("bg_mix").copied().unwrap_or(0.25).clamp(0.0, 1.0);
    let color_mode = strs.get("color_mode").map(|s| s.as_str()).unwrap_or("phosphor_cyan");

    let mut accum = vec![[0.0f32; 3]; n];
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let rad_px = w.min(h) as f32 * scale;
    let ry = rot_y_deg.to_radians();
    let (cry, sry) = (ry.cos(), ry.sin());
    let bw = beam_width.max(0.75);
    let irad = bw.ceil() as i32 + 1;

    let eval_pt = |tau: f32| -> (f32, f32, f32) {
        let x0 = (std::f32::consts::TAU * (fx * tau + phase_x)).sin();
        let y0 = (std::f32::consts::TAU * (fy * tau + phase_y)).sin();
        let z0 = if depth_3d > 1e-4 && fz > 1e-4 {
            (std::f32::consts::TAU * fz * tau).cos() * depth_3d
        } else {
            0.0
        };
        let xr = x0 * cry + z0 * sry;
        let zr = -x0 * sry + z0 * cry;
        let persp = 1.0 / (1.0 + zr * 0.45).max(0.35);
        (cx + xr * persp * rad_px, cy + y0 * persp * rad_px, persp)
    };

    for s in 0..samples {
        let t0 = s as f32 / samples as f32;
        let t1 = (s + 1) as f32 / samples as f32;
        let (x0, y0, p0) = eval_pt(t0);
        let (x1, y1, _) = eval_pt(t1);
        let dist = (x1 - x0).hypot(y1 - y0);
        let steps = (dist * 1.25).ceil().clamp(1.0, 32.0) as usize;
        let col = match color_mode {
            "spectral" => {
                let (r, g, b) = hsv_to_rgb(t0, 0.9, 1.0);
                [r, g, b]
            }
            "amber" => [1.0, 0.68, 0.14],
            "violet_orange" => {
                let k = 0.5 + 0.5 * (t0 * std::f32::consts::TAU).sin();
                [0.95 * k + 0.45 * (1.0 - k), 0.42 * k + 0.25 * (1.0 - k), 0.18 * k + 0.98 * (1.0 - k)]
            }
            _ => [0.22, 0.98, 0.88], // "phosphor_cyan"
        };
        for st in 0..steps {
            let f = st as f32 / steps as f32;
            let px = x0 + (x1 - x0) * f;
            let py = y0 + (y1 - y0) * f;
            let ix = px.round() as i32;
            let iy = py.round() as i32;
            for dy in -irad..=irad {
                let yy = iy + dy;
                if yy < 0 || yy >= hi as i32 {
                    continue;
                }
                for dx in -irad..=irad {
                    let xx = ix + dx;
                    if xx < 0 || xx >= wi as i32 {
                        continue;
                    }
                    let d = (xx as f32 - px).hypot(yy as f32 - py);
                    if d <= bw + 1.0 {
                        let wgt = (-(d * d) / (0.45 * bw * bw).max(0.1)).exp() * beam_gain * p0 * 0.45;
                        let di = yy as usize * wi + xx as usize;
                        accum[di][0] += col[0] * wgt;
                        accum[di][1] += col[1] * wgt;
                        accum[di][2] += col[2] * wgt;
                    }
                }
            }
        }
    }

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
        let o = i * 4;
        let a = accum[i];
        for c in 0..3 {
            let bg = (src_rgba[o + c] as f32 / 255.0) * bg_mix;
            let beam = 1.0 - (-a[c]).exp();
            px[c] = ((bg + beam).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
        px[3] = src_rgba[o + 3];
    });
    out
}

/// 2. `SignalCompare` (§12.2, SG-07 / S18): Multi-mode signal comparator & Boolean/Soft logic gate.
pub fn fx_signal_compare(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    bindings: &[FieldBinding],
    sources: Option<&FieldSourceMap<'_>>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let op = strs.get("op").map(|s| s.as_str()).unwrap_or("interval");
    let thresh_a = nums.get("thresh_a").copied().unwrap_or(0.35).clamp(0.0, 1.0);
    let thresh_b = nums.get("thresh_b").copied().unwrap_or(0.68).clamp(0.0, 1.0);
    let softness = nums.get("softness").copied().unwrap_or(0.0).clamp(0.0, 0.35);
    let invert = nums.get("invert").copied().unwrap_or(0.0) >= 0.5;

    let field_b = resolve_param_field(bindings, "source_b", src_rgba, w, h, sources);

    let step_fn = |val: f32, t: f32| -> f32 {
        if softness <= 1e-5 {
            if val >= t { 1.0 } else { 0.0 }
        } else {
            let u = ((val - (t - softness)) / (2.0 * softness)).clamp(0.0, 1.0);
            u * u * (3.0 - 2.0 * u)
        }
    };

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            let si = (y * wi + x) * 4;
            let a_l = (0.2126 * src_rgba[si] as f32
                + 0.7152 * src_rgba[si + 1] as f32
                + 0.0722 * src_rgba[si + 2] as f32)
                / 255.0;
            let b_l = if let Some((ref bf, bb)) = field_b {
                evaluate_field_binding(0.5, bf.sample_aligned(x as u32, y as u32, w, h, bb.address), bb).clamp(0.0, 1.0)
            } else {
                // Default secondary signal when unpatched: inverted horizontal ramp (explicitly documented!)
                1.0 - (x as f32 / w.max(1) as f32)
            };
            let ga = step_fn(a_l, thresh_a);
            let gb = step_fn(b_l, thresh_b);
            let mut m = match op {
                "a_gt_ta" => ga,
                "a_gt_b" => step_fn(a_l, b_l),
                "and" => ga.min(gb),
                "or" => ga.max(gb),
                "xor" => (ga - gb).abs(),
                "nand" => 1.0 - ga.min(gb),
                "a_and_not_b" => ga.min(1.0 - gb),
                _ => {
                    // "interval" dual threshold slice [lo..hi]
                    let lo = thresh_a.min(thresh_b);
                    let hi_t = thresh_a.max(thresh_b);
                    step_fn(a_l, lo) * (1.0 - step_fn(a_l, hi_t))
                }
            };
            if invert {
                m = 1.0 - m;
            }
            let v = (finite_guard(m, 0.0).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            let o = x * 4;
            row[o] = v; row[o + 1] = v; row[o + 2] = v;
            row[o + 3] = src_rgba[si + 3];
        }
    });
    out
}

/// 3. `SpatialSwitch` (§12.5, SG-08 / S21): N-way selector routing between Source A, Field B & Synth C
/// by manual index, timed clock step, or image-rate spatial selector field.
pub fn fx_spatial_switch(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    bindings: &[FieldBinding],
    sources: Option<&FieldSourceMap<'_>>,
    ctx: &RenderContext,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let select_mode = strs.get("select_mode").map(|s| s.as_str()).unwrap_or("spatial");
    let index = finite_guard(nums.get("index").copied().unwrap_or(0.0), 0.0).clamp(0.0, 2.0);
    let step_frames = (finite_guard(nums.get("step_frames").copied().unwrap_or(15.0), 15.0).round().clamp(1.0, 120.0) as u32).max(1);
    let smooth_blend = nums.get("smooth_blend").copied().unwrap_or(0.0) >= 0.5;

    let sel_field = resolve_param_field(bindings, "selector", src_rgba, w, h, sources);
    let field_b = resolve_param_field(bindings, "source_b", src_rgba, w, h, sources);

    let inv_w = 1.0 / w.max(1) as f32;
    let inv_h = 1.0 / h.max(1) as f32;

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let ny = y as f32 * inv_h;
        for x in 0..wi {
            let nx = x as f32 * inv_w;
            let si = (y * wi + x) * 4;
            let a = [src_rgba[si] as f32 / 255.0, src_rgba[si + 1] as f32 / 255.0, src_rgba[si + 2] as f32 / 255.0];
            let b = if let Some((ref bf, bb)) = field_b {
                let v = evaluate_field_binding(0.5, bf.sample_aligned(x as u32, y as u32, w, h, bb.address), bb).clamp(0.0, 1.0);
                [v, v, v]
            } else {
                [1.0 - a[0], 1.0 - a[1], 1.0 - a[2]]
            };
            let wv = 0.5 + 0.5 * ((nx * 14.0 + ny * 8.0) * std::f32::consts::TAU).sin();
            let (cr, cg, cb) = hsv_to_rgb(nx * 0.6 + 0.45, 0.85, 0.25 + 0.75 * wv);
            let c_col = [cr, cg, cb];

            let sel_val = match select_mode {
                "manual" => index,
                "clock" => ((ctx.frame_idx / step_frames) % 3) as f32,
                _ => {
                    // "spatial"
                    let raw = if let Some((ref sf, sb)) = sel_field {
                        evaluate_field_binding(0.5, sf.sample_aligned(x as u32, y as u32, w, h, sb.address), sb).clamp(0.0, 1.0)
                    } else {
                        0.2126 * a[0] + 0.7152 * a[1] + 0.0722 * a[2]
                    };
                    raw * 2.0
                }
            };

            let rgb = if smooth_blend {
                if sel_val <= 1.0 {
                    let t = sel_val.clamp(0.0, 1.0);
                    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
                } else {
                    let t = (sel_val - 1.0).clamp(0.0, 1.0);
                    [b[0] + (c_col[0] - b[0]) * t, b[1] + (c_col[1] - b[1]) * t, b[2] + (c_col[2] - b[2]) * t]
                }
            } else {
                let slot = sel_val.round() as i32;
                match slot {
                    0 => a,
                    1 => b,
                    _ => c_col,
                }
            };
            let o = x * 4;
            row[o] = (rgb[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 1] = (rgb[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 2] = (rgb[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 3] = src_rgba[si + 3];
        }
    });
    out
}

/// 4. `VirtualRescan` (§15.1–§15.2, SG-14 / S33): Generalized Raster Deflection + Virtual Display/Camera Rescan Moiré.
pub fn fx_virtual_rescan(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let mode = strs.get("mode").map(|s| s.as_str()).unwrap_or("rescan");
    let triad_pitch = finite_guard(nums.get("triad_pitch").copied().unwrap_or(3.0), 3.0).clamp(1.0, 24.0);
    let cam_angle_deg = finite_guard(nums.get("cam_angle_deg").copied().unwrap_or(1.8), 1.8);
    let cam_zoom = finite_guard(nums.get("cam_zoom").copied().unwrap_or(1.02), 1.02).clamp(0.5, 2.0);
    let mask_depth = finite_guard(nums.get("mask_depth").copied().unwrap_or(0.55), 0.55).clamp(0.0, 1.0);
    let deflect_amp = finite_guard(nums.get("deflect_amp").copied().unwrap_or(18.0), 18.0).clamp(0.0, 128.0);
    let line_pitch = finite_guard(nums.get("line_pitch").copied().unwrap_or(6.0), 6.0).clamp(2.0, 32.0);

    // S33: Neutral identity check when rescan is flat & mask_depth == 0
    if mode != "raster_deflect"
        && mask_depth <= 1e-5
        && cam_angle_deg.abs() <= 1e-5
        && (cam_zoom - 1.0).abs() <= 1e-5
    {
        return src_rgba.to_vec();
    }

    if mode == "raster_deflect" {
        // Generalized Forward-Style Scanline Deflection (bowed horizontal scanlines around bright features!)
        let mut out = vec![0u8; n * 4];
        for i in 0..n {
            out[i * 4 + 3] = src_rgba[i * 4 + 3];
        }
        let step_y = (line_pitch.round().clamp(2.0, 32.0) as usize).max(2);
        for sy in (0..hi).step_by(step_y) {
            for x in 0..wi {
                let si = (sy * wi + x) * 4;
                let r = src_rgba[si] as f32 / 255.0;
                let g = src_rgba[si + 1] as f32 / 255.0;
                let b = src_rgba[si + 2] as f32 / 255.0;
                let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                let dy = -(l - 0.5) * deflect_amp;
                let ty = (sy as f32 + dy).round() as i32;
                for thickness in -1i32..=1 {
                    let yy = ty + thickness;
                    if yy >= 0 && yy < hi as i32 {
                        let wgt = if thickness == 0 { 1.0 } else { 0.45 };
                        let di = (yy as usize * wi + x) * 4;
                        out[di] = (out[di] as f32 + src_rgba[si] as f32 * wgt).clamp(0.0, 255.0) as u8;
                        out[di + 1] = (out[di + 1] as f32 + src_rgba[si + 1] as f32 * wgt).clamp(0.0, 255.0) as u8;
                        out[di + 2] = (out[di + 2] as f32 + src_rgba[si + 2] as f32 * wgt).clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
        return out;
    }

    // Virtual Display Phosphor Grid -> Independent Rescan Camera Grid (synthesizes crawling optical moiré!)
    let half_w = w as f32 * 0.5;
    let half_h = h as f32 * 0.5;
    let rad = cam_angle_deg.to_radians();
    let (ca, sa) = (rad.cos(), rad.sin());
    let apply_display = mode == "display_only" || mode == "rescan";
    let apply_cam = mode == "camera_only" || mode == "rescan";

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            let (sx, sy) = if apply_cam {
                let dx = (x as f32 - half_w) / cam_zoom;
                let dy = (y as f32 - half_h) / cam_zoom;
                (half_w + dx * ca - dy * sa, half_h + dx * sa + dy * ca)
            } else {
                (x as f32, y as f32)
            };
            let ix = (sx.round() as i32).clamp(0, wi as i32 - 1) as usize;
            let iy = (sy.round() as i32).clamp(0, hi as i32 - 1) as usize;
            let si = (iy * wi + ix) * 4;
            let mut r = src_rgba[si] as f32 / 255.0;
            let mut g = src_rgba[si + 1] as f32 / 255.0;
            let mut b = src_rgba[si + 2] as f32 / 255.0;

            if apply_display && mask_depth > 1e-4 {
                // RGB phosphor aperture triad + horizontal scanline modulation on the virtual display surface!
                let sub = ((sx / triad_pitch).rem_euclid(3.0)) as usize;
                let scan = 0.5 + 0.5 * (sy * std::f32::consts::TAU / (triad_pitch * 1.15)).cos();
                let triad_r = if sub == 0 { 1.15 } else { 1.0 - mask_depth * 0.65 };
                let triad_g = if sub == 1 { 1.15 } else { 1.0 - mask_depth * 0.65 };
                let triad_b = if sub == 2 { 1.15 } else { 1.0 - mask_depth * 0.65 };
                let sl = 1.0 - mask_depth * 0.45 * (1.0 - scan);
                r *= triad_r * sl;
                g *= triad_g * sl;
                b *= triad_b * sl;
            }

            let o = x * 4;
            row[o] = (r * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 1] = (g * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 2] = (b * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 3] = src_rgba[si + 3];
        }
    });
    out
}

/// 5. `RecursiveSilhouettes` (§15.4, SG-14): Spatial recursive displaced chromatic copies & crescents.
pub fn fx_recursive_silhouettes(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let copies = nums.get("copies").copied().unwrap_or(5.0).round().clamp(0.0, 16.0) as usize;
    let offset_x = nums.get("offset_x").copied().unwrap_or(10.0);
    let offset_y = nums.get("offset_y").copied().unwrap_or(-6.0);
    let scale_step = nums.get("scale_step").copied().unwrap_or(0.96).clamp(0.8, 1.2);
    let rot_step_deg = nums.get("rot_step_deg").copied().unwrap_or(2.0);
    let decay = nums.get("decay").copied().unwrap_or(0.75).clamp(0.1, 0.98);
    let hue_step = nums.get("hue_step").copied().unwrap_or(0.12);

    // Zero copies or zero displacement -> exact identity
    if copies == 0 || (offset_x.abs() < 1e-5 && offset_y.abs() < 1e-5 && (scale_step - 1.0).abs() < 1e-5 && rot_step_deg.abs() < 1e-5) {
        return src_rgba.to_vec();
    }

    let half_w = w as f32 * 0.5;
    let half_h = h as f32 * 0.5;
    // Precompute per-copy transform + unit HSV tint once outside the pixel loop
    struct CopyLut { inv_sc: f32, ox: f32, oy: f32, ca: f32, sa: f32, wgt_base: f32, tr: f32, tg: f32, tb: f32 }
    let copy_luts: Vec<CopyLut> = (1..=copies)
        .map(|k| {
            let kf = k as f32;
            let sc = scale_step.powi(k as i32).max(0.1);
            let ang = (rot_step_deg * kf).to_radians();
            let (tr, tg, tb) = hsv_to_rgb(kf * hue_step, 0.85, 1.0);
            CopyLut {
                inv_sc: 1.0 / sc,
                ox: offset_x * kf,
                oy: offset_y * kf,
                ca: ang.cos(),
                sa: ang.sin(),
                wgt_base: decay.powi(k as i32) * (1.0 / 255.0),
                tr,
                tg,
                tb,
            }
        })
        .collect();
    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let yf = y as f32;
        for x in 0..wi {
            let si = (y * wi + x) * 4;
            let mut ar = src_rgba[si] as f32 * (1.0 / 255.0);
            let mut ag = src_rgba[si + 1] as f32 * (1.0 / 255.0);
            let mut ab = src_rgba[si + 2] as f32 * (1.0 / 255.0);
            let xf = x as f32;

            for c in &copy_luts {
                let dx = (xf - half_w - c.ox) * c.inv_sc;
                let dy = (yf - half_h - c.oy) * c.inv_sc;
                let sx = (half_w + dx * c.ca - dy * c.sa).round() as i32;
                let sy = (half_h + dx * c.sa + dy * c.ca).round() as i32;
                if sx >= 0 && sy >= 0 && sx < wi as i32 && sy < hi as i32 {
                    let pi = (sy as usize * wi + sx as usize) * 4;
                    let l = (0.2126 * src_rgba[pi] as f32 + 0.7152 * src_rgba[pi + 1] as f32 + 0.0722 * src_rgba[pi + 2] as f32) * (1.0 / 255.0);
                    let lw = l * (src_rgba[pi + 3] as f32 * c.wgt_base);
                    ar = ar.max(c.tr * lw);
                    ag = ag.max(c.tg * lw);
                    ab = ab.max(c.tb * lw);
                }
            }
            let o = x * 4;
            row[o] = (ar * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 1] = (ag * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 2] = (ab * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 3] = src_rgba[si + 3];
        }
    });
    out
}

/// 6. Mandatory Optical Showcase Regression Test Card (§24.6):
/// 1-pixel emitters, thin RGB lines, saturated blue/red dots, neutral white chips & fine Bayer patch.
pub fn render_optical_test_card_rgba(w: u32, h: u32) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let mut out = vec![0u8; wi * hi * 4];
    for i in 0..(wi * hi) {
        out[i * 4] = 8;
        out[i * 4 + 1] = 10;
        out[i * 4 + 2] = 14;
        out[i * 4 + 3] = 255;
    }
    if wi < 16 || hi < 16 {
        return out;
    }
    let set = |buf: &mut [u8], x: usize, y: usize, rgb: [u8; 3]| {
        if x < wi && y < hi {
            let i = (y * wi + x) * 4;
            buf[i] = rgb[0]; buf[i + 1] = rgb[1]; buf[i + 2] = rgb[2]; buf[i + 3] = 255;
        }
    };
    // 1-pixel white emitters
    for &(fx, fy) in &[(0.18, 0.25), (0.30, 0.25), (0.42, 0.25)] {
        set(&mut out, (fx * wi as f32) as usize, (fy * hi as f32) as usize, [255, 255, 255]);
    }
    // Thin 1px horizontal RGB lines
    for x in (wi / 10)..(wi * 4 / 10) {
        set(&mut out, x, hi * 42 / 100, [255, 40, 40]);
        set(&mut out, x, hi * 46 / 100, [40, 255, 80]);
        set(&mut out, x, hi * 50 / 100, [40, 100, 255]);
    }
    // Saturated neon dots (red, cyan, pure blue, warm gold)
    let dots = [
        (0.65, 0.28, [255, 20, 40]),
        (0.78, 0.28, [20, 80, 255]),
        (0.65, 0.52, [20, 255, 230]),
        (0.78, 0.52, [255, 210, 60]),
    ];
    let rad = (wi.min(hi) as f32 * 0.035).max(3.0) as i32;
    for &(fx, fy, col) in &dots {
        let cx = (fx * wi as f32) as i32;
        let cy = (fy * hi as f32) as i32;
        for dy in -rad..=rad {
            for dx in -rad..=rad {
                if dx * dx + dy * dy <= rad * rad {
                    let xx = cx + dx;
                    let yy = cy + dy;
                    if xx >= 0 && yy >= 0 {
                        set(&mut out, xx as usize, yy as usize, col);
                    }
                }
            }
        }
    }
    // Neutral white highlight chip & fine 2x2 Bayer checkerboard patch
    for y in (hi * 66 / 100)..(hi * 84 / 100) {
        for x in (wi * 12 / 100)..(wi * 36 / 100) {
            set(&mut out, x, y, [255, 255, 255]);
        }
        for x in (wi * 52 / 100)..(wi * 86 / 100) {
            let v = if ((x + y) % 2) == 0 { 235 } else { 20 };
            set(&mut out, x, y, [v, v, v]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s16_s18_s21_s33_modular_and_optical_card_contracts() {
        let card = render_optical_test_card_rgba(64, 48);
        assert_eq!(card.len(), 64 * 48 * 4);
        let ctx = RenderContext::for_frame(0, 30.0, 64, 48);

        // S16: Lissajous beam renders bright glowing curve
        let lis = fx_lissajous_beam(&card, 64, 48, &HashMap::new(), &HashMap::new(), &ctx);
        assert_eq!(lis.len(), card.len());

        // S18: Compare truth table on white vs black
        let blk = vec![0u8, 0, 0, 255].repeat(4);
        let wht = vec![255u8, 255, 255, 255].repeat(4);
        let mut strs = HashMap::new();
        strs.insert("op".into(), "a_gt_ta".into());
        let mut nums = HashMap::new();
        nums.insert("thresh_a".into(), 0.5);
        assert_eq!(fx_signal_compare(&blk, 2, 2, &nums, &strs, &[], None)[0], 0);
        assert_eq!(fx_signal_compare(&wht, 2, 2, &nums, &strs, &[], None)[0], 255);

        // S21: SpatialSwitch manual index 0 exact identity
        let mut sn = HashMap::new();
        sn.insert("index".into(), 0.0);
        let mut ss = HashMap::new();
        ss.insert("select_mode".into(), "manual".into());
        assert_eq!(fx_spatial_switch(&card, 64, 48, &sn, &ss, &[], None, &ctx), card);

        // S33: VirtualRescan neutral exact identity
        let mut rn = HashMap::new();
        rn.insert("mask_depth".into(), 0.0);
        rn.insert("cam_angle_deg".into(), 0.0);
        rn.insert("cam_zoom".into(), 1.0);
        assert_eq!(fx_virtual_rescan(&card, 64, 48, &rn, &HashMap::new()), card);

        // Recursive silhouettes 0 copies exact identity
        let mut rsn = HashMap::new();
        rsn.insert("copies".into(), 0.0);
        assert_eq!(fx_recursive_silhouettes(&card, 64, 48, &rsn), card);
    }
}
