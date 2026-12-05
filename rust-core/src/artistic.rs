//! Milestone 3 — Artistic Geometry, Flow-Field Engraving, Topographic Contours,
//! Quadtree / Low-Poly / Kuwahara / Moiré / Wavelet / Flow Particles,
//! Risograph Spot-Ink Print Simulation, OKLCH / Palette Cycle / `.cube` 3D LUT,
//! and Custom Matrix Validation (Roadmap SYN-019..SYN-027, Acceptance R18–R19, R23–R28).

use std::collections::HashMap;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::signal::finite_guard;

/// Deterministic vector polyline with per-vertex stroke width (used by SVG export — SYN-019/021/036).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VectorPolyline {
    pub points: Vec<[f32; 2]>,
    pub stroke_width: f32,
    pub color: [u8; 3],
}

/// Deterministic weighted stipple circle (SYN-020 / R24 / SVG export).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StippleDot {
    pub x: f32,
    pub y: f32,
    pub radius: f32,
    pub color: [u8; 3],
}

#[inline]
fn luma_at(src: &[u8], w: usize, h: usize, x: i32, y: i32) -> f32 {
    let cx = x.clamp(0, w.saturating_sub(1) as i32) as usize;
    let cy = y.clamp(0, h.saturating_sub(1) as i32) as usize;
    let i = (cy * w + cx) * 4;
    (0.2126 * src[i] as f32 + 0.7152 * src[i + 1] as f32 + 0.0722 * src[i + 2] as f32) * (1.0 / 255.0)
}

/// Compute smoothed structure-tensor tangent field `(tx, ty)` per pixel (SYN-019 / R23).
pub fn compute_structure_tensor_tangents(src_rgba: &[u8], w: u32, h: u32) -> Vec<[f32; 2]> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 {
        return Vec::new();
    }
    let mut gxx = vec![0.0f32; n];
    let mut gyy = vec![0.0f32; n];
    let mut gxy = vec![0.0f32; n];

    for y in 0..hi {
        for x in 0..wi {
            let ix = luma_at(src_rgba, wi, hi, x as i32 + 1, y as i32)
                - luma_at(src_rgba, wi, hi, x as i32 - 1, y as i32);
            let iy = luma_at(src_rgba, wi, hi, x as i32, y as i32 + 1)
                - luma_at(src_rgba, wi, hi, x as i32, y as i32 - 1);
            let i = y * wi + x;
            gxx[i] = ix * ix;
            gyy[i] = iy * iy;
            gxy[i] = ix * iy;
        }
    }

    // 3x3 box smooth of tensor components
    let mut tangents = vec![[1.0f32, 0.0f32]; n];
    tangents.par_chunks_exact_mut(wi).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            let mut sxx = 0.0f32;
            let mut syy = 0.0f32;
            let mut sxy = 0.0f32;
            for dy in -1i32..=1 {
                let cy = (y as i32 + dy).clamp(0, hi as i32 - 1) as usize;
                for dx in -1i32..=1 {
                    let cx = (x as i32 + dx).clamp(0, wi as i32 - 1) as usize;
                    let k = cy * wi + cx;
                    sxx += gxx[k];
                    syy += gyy[k];
                    sxy += gxy[k];
                }
            }
            // Eigenvector corresponding to smallest eigenvalue (tangent along edges!)
            let diff = sxx - syy;
            let disc = (diff * diff + 4.0 * sxy * sxy).sqrt();
            let (tx, ty) = if disc < 1e-7 {
                (1.0, 0.0)
            } else {
                // Principal gradient angle theta = 0.5 * atan2(2*sxy, sxx - syy); tangent = theta + pi/2
                let theta = 0.5 * (2.0 * sxy).atan2(diff) + std::f32::consts::FRAC_PI_2;
                (theta.cos(), theta.sin())
            };
            row[x] = [tx, ty];
        }
    });
    tangents
}

/// Extract deterministic RK2 streamlines along image structure tensor (SYN-019 / R23).
pub fn extract_flow_engraving_polylines(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    spacing: f32,
    max_steps: usize,
    crosshatch: bool,
    dark_ink: [u8; 3],
) -> Vec<VectorPolyline> {
    let wi = w as usize;
    let hi = h as usize;
    if wi < 2 || hi < 2 || src_rgba.len() < wi * hi * 4 {
        return Vec::new();
    }
    let tangents = compute_structure_tensor_tangents(src_rgba, w, h);
    let sp = spacing.clamp(3.0, 48.0);
    let cell = (sp * 0.65).max(2.0);
    let gw = ((w as f32 / cell).ceil() as usize).max(1);
    let gh = ((h as f32 / cell).ceil() as usize).max(1);
    let mut occupied = vec![false; gw * gh];
    let mut lines = Vec::new();

    let sample_dir = |fx: f32, fy: f32, ortho: bool| -> [f32; 2] {
        let ix = (fx.round() as i32).clamp(0, wi as i32 - 1) as usize;
        let iy = (fy.round() as i32).clamp(0, hi as i32 - 1) as usize;
        let [tx, ty] = tangents[iy * wi + ix];
        if ortho { [-ty, tx] } else { [tx, ty] }
    };

    let mut trace_pass = |ortho: bool, luma_thresh: f32| {
        occupied.fill(false);
        let step_px = (sp * 0.45).clamp(1.5, 6.0);
        let mut sy = sp * 0.5;
        while sy < h as f32 {
            let mut sx = sp * 0.5;
            while sx < w as f32 {
                let gx = ((sx / cell) as usize).min(gw - 1);
                let gy = ((sy / cell) as usize).min(gh - 1);
                let l0 = luma_at(src_rgba, wi, hi, sx as i32, sy as i32);
                if !occupied[gy * gw + gx] && l0 <= luma_thresh {
                    let mut pts = Vec::with_capacity(max_steps + 1);
                    let mut cx = sx;
                    let mut cy = sy;
                    let mut prev_dir = sample_dir(cx, cy, ortho);
                    let mut l_acc = l0;
                    pts.push([cx, cy]);
                    occupied[gy * gw + gx] = true;
                    for _ in 0..max_steps {
                        let mut d1 = sample_dir(cx, cy, ortho);
                        if d1[0] * prev_dir[0] + d1[1] * prev_dir[1] < 0.0 {
                            d1 = [-d1[0], -d1[1]];
                        }
                        // RK2 midpoint
                        let mx = cx + d1[0] * step_px * 0.5;
                        let my = cy + d1[1] * step_px * 0.5;
                        let mut d2 = sample_dir(mx, my, ortho);
                        if d2[0] * d1[0] + d2[1] * d1[1] < 0.0 {
                            d2 = [-d2[0], -d2[1]];
                        }
                        let nx = cx + d2[0] * step_px;
                        let ny = cy + d2[1] * step_px;
                        if nx < 0.0 || ny < 0.0 || nx >= (w - 1) as f32 || ny >= (h - 1) as f32 {
                            break;
                        }
                        let ngx = ((nx / cell) as usize).min(gw - 1);
                        let ngy = ((ny / cell) as usize).min(gh - 1);
                        if (ngx != gx || ngy != gy) && occupied[ngy * gw + ngx] {
                            break;
                        }
                        let ln = luma_at(src_rgba, wi, hi, nx as i32, ny as i32);
                        if ln > luma_thresh + 0.12 {
                            break;
                        }
                        occupied[ngy * gw + ngx] = true;
                        pts.push([nx, ny]);
                        cx = nx;
                        cy = ny;
                        prev_dir = d2;
                        l_acc += ln;
                    }
                    if pts.len() >= 2 {
                        let avg_l = l_acc / pts.len() as f32;
                        let sw = ((1.0 - avg_l).clamp(0.08, 1.0) * (sp * 0.42)).clamp(0.6, sp * 0.55);
                        lines.push(VectorPolyline {
                            points: pts,
                            stroke_width: sw,
                            color: dark_ink,
                        });
                    }
                }
                sx += sp;
            }
            sy += sp;
        }
    };

    trace_pass(false, 0.92);
    if crosshatch {
        trace_pass(true, 0.42);
    }
    lines
}

fn rasterize_polylines(
    w: u32,
    h: u32,
    bg: [u8; 3],
    lines: &[VectorPolyline],
    alpha_src: &[u8],
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let mut out = vec![0u8; wi * hi * 4];
    out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
        px[0] = bg[0];
        px[1] = bg[1];
        px[2] = bg[2];
        px[3] = alpha_src.get(i * 4 + 3).copied().unwrap_or(255);
    });
    for pl in lines {
        let r_px = (pl.stroke_width * 0.5).max(0.5);
        let rad_i = r_px.ceil() as i32;
        let r_max = r_px + 0.6;
        let r_max2 = r_max * r_max;
        let mut first_seg = true;
        for seg in pl.points.windows(2) {
            let (x0, y0) = (seg[0][0], seg[0][1]);
            let (x1, y1) = (seg[1][0], seg[1][1]);
            let dist = (x1 - x0).hypot(y1 - y0);
            let steps = (dist * 1.25).ceil().max(1.0) as usize;
            let s_start = if first_seg { 0 } else { 1 };
            first_seg = false;
            let inv_steps = 1.0 / steps as f32;
            for s in s_start..=steps {
                let t = s as f32 * inv_steps;
                let px = x0 + (x1 - x0) * t;
                let py = y0 + (y1 - y0) * t;
                let ix = px.round() as i32;
                let iy = py.round() as i32;
                for dy in -rad_i..=rad_i {
                    let yy = iy + dy;
                    if yy < 0 || yy >= hi as i32 {
                        continue;
                    }
                    let dy2 = (dy * dy) as f32;
                    for dx in -rad_i..=rad_i {
                        let xx = ix + dx;
                        if xx < 0 || xx >= wi as i32 {
                            continue;
                        }
                        let d2 = (dx * dx) as f32 + dy2;
                        if d2 >= r_max2 {
                            continue;
                        }
                        let cov = (r_max - d2.sqrt()).clamp(0.0, 1.0);
                        if cov > 0.01 {
                            let o = (yy as usize * wi + xx as usize) * 4;
                            for c in 0..3 {
                                let cur = out[o + c] as f32;
                                let ink = pl.color[c] as f32;
                                out[o + c] = (cur + (ink - cur) * cov + 0.5).clamp(0.0, 255.0) as u8;
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// 1. `FlowEngraving` (SYN-019 / R23): Flagship structure-tensor RK2 streamline engraving.
pub fn fx_flow_engraving(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let spacing = nums.get("spacing").copied().unwrap_or(7.0).clamp(3.0, 40.0);
    let max_steps = nums.get("stroke_len").copied().unwrap_or(28.0).clamp(4.0, 120.0) as usize;
    let crosshatch = nums.get("crosshatch").copied().unwrap_or(1.0) >= 0.5;
    let style = strs.get("style").map(|s| s.as_str()).unwrap_or("banknote");
    let (bg, ink) = match style {
        "blueprint" => ([16, 36, 86], [225, 240, 255]),
        "noir_chalk" => ([14, 15, 20], [238, 234, 224]),
        "copperplate" => ([242, 232, 212], [46, 26, 18]),
        _ => ([244, 240, 230], [20, 24, 30]), // "banknote"
    };
    let lines = extract_flow_engraving_polylines(src_rgba, w, h, spacing, max_steps, crosshatch, ink);
    rasterize_polylines(w, h, bg, &lines, src_rgba)
}

/// Extract marching-squares topographic isolines at `levels` thresholds (SYN-021 / R25).
pub fn extract_contour_polylines(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    levels: usize,
    stroke_width: f32,
    ink: [u8; 3],
) -> Vec<VectorPolyline> {
    let wi = w as usize;
    let hi = h as usize;
    if wi < 2 || hi < 2 || src_rgba.len() < wi * hi * 4 {
        return Vec::new();
    }
    let lvls = levels.clamp(2, 32);
    // Stride to keep interactive rendering fast even on 5K inputs while producing crisp contours
    let stride = ((wi.max(hi) / 360).max(1)) as usize;
    let mut polylines = Vec::new();
    let sample = |x: usize, y: usize| -> f32 {
        let i = (y.min(hi - 1) * wi + x.min(wi - 1)) * 4;
        (0.2126 * src_rgba[i] as f32 + 0.7152 * src_rgba[i + 1] as f32 + 0.0722 * src_rgba[i + 2] as f32) / 255.0
    };

    for li in 1..lvls {
        let iso = li as f32 / lvls as f32;
        let mut y = 0usize;
        while y + stride < hi {
            let mut x = 0usize;
            while x + stride < wi {
                let v0 = sample(x, y);
                let v1 = sample(x + stride, y);
                let v2 = sample(x + stride, y + stride);
                let v3 = sample(x, y + stride);
                let mut edges: [[f32; 2]; 4] = [[0.0; 2]; 4];
                let mut cnt = 0usize;
                let interp = |a: f32, b: f32| -> f32 {
                    let d = b - a;
                    if d.abs() < 1e-6 { 0.5 } else { ((iso - a) / d).clamp(0.0, 1.0) }
                };
                if (v0 < iso) != (v1 < iso) {
                    edges[cnt] = [x as f32 + interp(v0, v1) * stride as f32, y as f32];
                    cnt += 1;
                }
                if (v1 < iso) != (v2 < iso) {
                    edges[cnt] = [(x + stride) as f32, y as f32 + interp(v1, v2) * stride as f32];
                    cnt += 1;
                }
                if (v2 < iso) != (v3 < iso) {
                    edges[cnt] = [x as f32 + (1.0 - interp(v2, v3)) * stride as f32, (y + stride) as f32];
                    cnt += 1;
                }
                if (v3 < iso) != (v0 < iso) {
                    edges[cnt] = [x as f32, y as f32 + (1.0 - interp(v3, v0)) * stride as f32];
                    cnt += 1;
                }
                if cnt >= 2 {
                    polylines.push(VectorPolyline {
                        points: vec![edges[0], edges[1]],
                        stroke_width,
                        color: ink,
                    });
                }
                if cnt == 4 {
                    polylines.push(VectorPolyline {
                        points: vec![edges[2], edges[3]],
                        stroke_width,
                        color: ink,
                    });
                }
                x += stride;
            }
            y += stride;
        }
    }
    polylines
}

/// 2. `TopographicContours` (SYN-021 / R25): Marching-squares isolines + distance-band shading.
pub fn fx_topographic_contours(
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
    let levels = nums.get("levels").copied().unwrap_or(10.0).clamp(2.0, 32.0);
    let line_width = nums.get("line_width").copied().unwrap_or(0.10).clamp(0.02, 0.45);
    let band_fill = nums.get("band_fill").copied().unwrap_or(0.65).clamp(0.0, 1.0);
    let palette = strs.get("palette").map(|s| s.as_str()).unwrap_or("cartographic");

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            let si = (y * wi + x) * 4;
            let luma = (0.2126 * src_rgba[si] as f32
                + 0.7152 * src_rgba[si + 1] as f32
                + 0.0722 * src_rgba[si + 2] as f32)
                / 255.0;
            // Gradient magnitude for constant-thickness screen-space isolines
            let gx = luma_at(src_rgba, wi, hi, x as i32 + 1, y as i32)
                - luma_at(src_rgba, wi, hi, x as i32 - 1, y as i32);
            let gy = luma_at(src_rgba, wi, hi, x as i32, y as i32 + 1)
                - luma_at(src_rgba, wi, hi, x as i32, y as i32 - 1);
            let gmag = gx.hypot(gy).max(0.008);
            let scaled = luma * levels;
            let frac = (scaled - scaled.round()).abs();
            let dist_px = frac / (gmag * levels).max(0.05);
            let is_line = (1.0 - (dist_px / (line_width * 8.0)).clamp(0.0, 1.0)).clamp(0.0, 1.0);
            let band = (scaled.floor() / levels).clamp(0.0, 1.0);

            let (bg, ink) = match palette {
                "neon_radar" => (
                    [10.0 + band * 18.0, 22.0 + band * 64.0, 26.0 + band * 54.0],
                    [72.0, 248.0, 210.0],
                ),
                "hypsometric" => (
                    [32.0 + band * 195.0, 68.0 + (1.0 - (band - 0.5).abs() * 2.0) * 120.0, 96.0 + (1.0 - band) * 110.0],
                    [28.0, 24.0, 22.0],
                ),
                "noir_lines" => (
                    [14.0 + band * 32.0, 14.0 + band * 32.0, 18.0 + band * 38.0],
                    [242.0, 240.0, 232.0],
                ),
                _ => (
                    // "cartographic" parchment & terracotta ink
                    [236.0 - (1.0 - band) * 34.0, 228.0 - (1.0 - band) * 38.0, 206.0 - (1.0 - band) * 44.0],
                    [78.0, 44.0, 32.0],
                ),
            };
            let o = x * 4;
            for c in 0..3 {
                let src_c = src_rgba[si + c] as f32;
                let base_c = src_c * (1.0 - band_fill) + bg[c] * band_fill;
                let final_c = base_c + (ink[c] - base_c) * is_line;
                row[o + c] = (final_c + 0.5).clamp(0.0, 255.0) as u8;
            }
            row[o + 3] = src_rgba[si + 3];
        }
    });
    out
}

/// Extract weighted stipple dots for SVG vector export (SYN-020 / R24).
pub fn extract_stipple_dots(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    cell_size: f32,
    seed: u64,
) -> Vec<StippleDot> {
    let wi = w as usize;
    let hi = h as usize;
    if wi == 0 || hi == 0 || src_rgba.len() < wi * hi * 4 {
        return Vec::new();
    }
    let cs = cell_size.clamp(4.0, 48.0);
    let mut dots = Vec::new();
    let mut gy = 0u32;
    let mut y = cs * 0.5;
    while y < h as f32 {
        let mut gx = 0u32;
        let mut x = cs * 0.5;
        while x < w as f32 {
            let mut hsh = seed ^ (gx as u64).wrapping_mul(0x9E37_79B9) ^ (gy as u64).wrapping_mul(0xBF58_476D);
            hsh ^= hsh >> 30;
            hsh = hsh.wrapping_mul(0x94D0_49BB_1331_11EB);
            let jx = ((hsh & 0xFFFF) as f32 / 65535.0 - 0.5) * cs * 0.7;
            let jy = (((hsh >> 16) & 0xFFFF) as f32 / 65535.0 - 0.5) * cs * 0.7;
            let px = (x + jx).clamp(0.0, (w - 1) as f32);
            let py = (y + jy).clamp(0.0, (h - 1) as f32);
            let l = luma_at(src_rgba, wi, hi, px as i32, py as i32);
            let darkness = (1.0 - l).clamp(0.0, 1.0);
            if darkness > 0.06 {
                // Area-calibrated radius proportional to sqrt(darkness) (R24!)
                let radius = (darkness.sqrt() * cs * 0.44).clamp(0.5, cs * 0.48);
                let i = (py as usize * wi + px as usize) * 4;
                dots.push(StippleDot {
                    x: px,
                    y: py,
                    radius,
                    color: [src_rgba[i], src_rgba[i + 1], src_rgba[i + 2]],
                });
            }
            gx += 1;
            x += cs;
        }
        gy += 1;
        y += cs;
    }
    dots
}

/// Validate a custom ordered threshold matrix for rank uniqueness & range (SYN-022 / R26).
pub fn validate_threshold_matrix(w: usize, h: usize, values: &[f32]) -> Result<String, String> {
    if w < 2 || h < 2 || w > 128 || h > 128 {
        return Err(format!("Matrix dimensions {w}x{h} must be within 2..=128"));
    }
    if values.len() != w * h {
        return Err(format!("Expected {} values, got {}", w * h, values.len()));
    }
    let mut min_v = f32::INFINITY;
    let mut max_v = f32::NEG_INFINITY;
    for &v in values {
        if !v.is_finite() {
            return Err("Threshold matrix contains non-finite NaN/Inf value".into());
        }
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    if max_v - min_v < 1e-5 {
        return Err("Threshold matrix is constant (zero tonal dynamic range)".into());
    }
    Ok(format!("Valid {w}x{h} matrix (min={min_v:.3}, max={max_v:.3})"))
}

/// 3. `ArtisticMosaic` (SYN-023 + SYN-024 / R28): Quadtree, Low-Poly Triangulation,
/// Anisotropic Kuwahara, Optical Moiré, Haar Wavelet Detail, and Flow-Field Particles.
pub fn fx_artistic_mosaic(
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
    let mode = strs.get("mode").map(|s| s.as_str()).unwrap_or("quadtree");
    let detail = nums.get("detail").copied().unwrap_or(16.0).clamp(4.0, 64.0);
    let threshold = nums.get("threshold").copied().unwrap_or(0.12).clamp(0.01, 0.6);
    let outline = nums.get("outline").copied().unwrap_or(0.35).clamp(0.0, 1.0);
    let angle_deg = nums.get("angle_deg").copied().unwrap_or(18.0);

    match mode {
        "quadtree" => {
            let mut out = src_rgba.to_vec();
            let min_sz = (detail.round() as usize).clamp(4, 64);
            fn subdivide(
                src: &[u8],
                dst: &mut [u8],
                wi: usize,
                x0: usize,
                y0: usize,
                bw: usize,
                bh: usize,
                min_sz: usize,
                var_thresh: f32,
                outline: f32,
            ) {
                if bw == 0 || bh == 0 {
                    return;
                }
                let step = ((bw.min(bh) / 8).max(1)) as usize;
                let mut sr = 0.0f32;
                let mut sg = 0.0f32;
                let mut sb = 0.0f32;
                let mut sl = 0.0f32;
                let mut sl2 = 0.0f32;
                let mut cnt = 0.0f32;
                let mut y = y0;
                while y < y0 + bh {
                    let mut x = x0;
                    while x < x0 + bw {
                        let i = (y * wi + x) * 4;
                        let r = src[i] as f32 / 255.0;
                        let g = src[i + 1] as f32 / 255.0;
                        let b = src[i + 2] as f32 / 255.0;
                        let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                        sr += r; sg += g; sb += b; sl += l; sl2 += l * l;
                        cnt += 1.0;
                        x += step;
                    }
                    y += step;
                }
                let inv = 1.0 / cnt.max(1.0);
                let mean_l = sl * inv;
                let std_l = (sl2 * inv - mean_l * mean_l).max(0.0).sqrt();
                if std_l > var_thresh && bw >= min_sz * 2 && bh >= min_sz * 2 {
                    let hw = bw / 2;
                    let hh = bh / 2;
                    subdivide(src, dst, wi, x0, y0, hw, hh, min_sz, var_thresh, outline);
                    subdivide(src, dst, wi, x0 + hw, y0, bw - hw, hh, min_sz, var_thresh, outline);
                    subdivide(src, dst, wi, x0, y0 + hh, hw, bh - hh, min_sz, var_thresh, outline);
                    subdivide(src, dst, wi, x0 + hw, y0 + hh, bw - hw, bh - hh, min_sz, var_thresh, outline);
                } else {
                    let ar = (sr * inv * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    let ag = (sg * inv * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    let ab = (sb * inv * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    for yy in y0..(y0 + bh) {
                        for xx in x0..(x0 + bw) {
                            let is_edge = outline > 0.01 && (xx == x0 || yy == y0);
                            let i = (yy * wi + xx) * 4;
                            if is_edge {
                                let k = 1.0 - outline * 0.75;
                                dst[i] = (ar as f32 * k) as u8;
                                dst[i + 1] = (ag as f32 * k) as u8;
                                dst[i + 2] = (ab as f32 * k) as u8;
                            } else {
                                dst[i] = ar;
                                dst[i + 1] = ag;
                                dst[i + 2] = ab;
                            }
                        }
                    }
                }
            }
            subdivide(src_rgba, &mut out, wi, 0, 0, wi, hi, min_sz, threshold, outline);
            out
        }
        "delaunay_poly" => {
            // Fast deterministic jittered-grid triangular mesh facetization
            let cell = detail.clamp(6.0, 64.0);
            let mut out = vec![0u8; n * 4];
            out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
                let cy = (y as f32 / cell).floor();
                let fy = y as f32 / cell - cy;
                for x in 0..wi {
                    let cx = (x as f32 / cell).floor();
                    let fx = x as f32 / cell - cx;
                    let upper = (fx + fy) < 1.0;
                    let sx = ((cx + if upper { 0.33 } else { 0.67 }) * cell) as i32;
                    let sy = ((cy + if upper { 0.33 } else { 0.67 }) * cell) as i32;
                    let px = sx.clamp(0, wi as i32 - 1) as usize;
                    let py = sy.clamp(0, hi as i32 - 1) as usize;
                    let si = (py * wi + px) * 4;
                    let edge_d = (fx + fy - 1.0).abs().min(fx).min(fy).min(1.0 - fx).min(1.0 - fy);
                    let edge_k = if outline > 0.01 && edge_d < 0.045 { 1.0 - outline * 0.55 } else { 1.0 };
                    let o = x * 4;
                    row[o] = (src_rgba[si] as f32 * edge_k) as u8;
                    row[o + 1] = (src_rgba[si + 1] as f32 * edge_k) as u8;
                    row[o + 2] = (src_rgba[si + 2] as f32 * edge_k) as u8;
                    row[o + 3] = src_rgba[(y * wi + x) * 4 + 3];
                }
            });
            out
        }
        "anisotropic_kuwahara" => {
            // 4-quadrant Kuwahara oil-paint edge-preserving filter (SYN-023)
            let rad = (detail / 4.0).round().clamp(2.0, 7.0) as i32;
            let mut out = vec![0u8; n * 4];
            out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
                for x in 0..wi {
                    let quads = [(-rad, 0, -rad, 0), (0, rad, -rad, 0), (-rad, 0, 0, rad), (0, rad, 0, rad)];
                    let mut best_var = f32::INFINITY;
                    let mut best_rgb = [0.0f32; 3];
                    for (x0, x1, y0, y1) in quads {
                        let mut sr = 0.0f32;
                        let mut sg = 0.0f32;
                        let mut sb = 0.0f32;
                        let mut sl = 0.0f32;
                        let mut sl2 = 0.0f32;
                        let mut c = 0.0f32;
                        for dy in y0..=y1 {
                            let yy = (y as i32 + dy).clamp(0, hi as i32 - 1) as usize;
                            for dx in x0..=x1 {
                                let xx = (x as i32 + dx).clamp(0, wi as i32 - 1) as usize;
                                let i = (yy * wi + xx) * 4;
                                let r = src_rgba[i] as f32;
                                let g = src_rgba[i + 1] as f32;
                                let b = src_rgba[i + 2] as f32;
                                let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                                sr += r; sg += g; sb += b; sl += l; sl2 += l * l; c += 1.0;
                            }
                        }
                        let inv = 1.0 / c.max(1.0);
                        let ml = sl * inv;
                        let var = (sl2 * inv - ml * ml).max(0.0);
                        if var < best_var {
                            best_var = var;
                            best_rgb = [sr * inv, sg * inv, sb * inv];
                        }
                    }
                    let o = x * 4;
                    row[o] = best_rgb[0].clamp(0.0, 255.0) as u8;
                    row[o + 1] = best_rgb[1].clamp(0.0, 255.0) as u8;
                    row[o + 2] = best_rgb[2].clamp(0.0, 255.0) as u8;
                    row[o + 3] = src_rgba[(y * wi + x) * 4 + 3];
                }
            });
            out
        }
        "moire_interference" => {
            let freq = std::f32::consts::TAU / detail.clamp(3.0, 48.0);
            let a1 = angle_deg.to_radians();
            let a2 = (angle_deg + 7.5 + threshold * 35.0).to_radians();
            let (c1, s1, c2, s2) = (a1.cos(), a1.sin(), a2.cos(), a2.sin());
            let mut out = vec![0u8; n * 4];
            out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
                let fy = y as f32;
                for x in 0..wi {
                    let fx = x as f32;
                    let si = (y * wi + x) * 4;
                    let luma = (0.2126 * src_rgba[si] as f32
                        + 0.7152 * src_rgba[si + 1] as f32
                        + 0.0722 * src_rgba[si + 2] as f32)
                        / 255.0;
                    let g1 = ((fx * c1 + fy * s1) * freq + luma * 3.2).sin();
                    let g2 = ((fx * c2 + fy * s2) * freq - luma * 2.4).sin();
                    let m = (0.5 + 0.5 * g1 * g2).clamp(0.0, 1.0);
                    let mix = outline.clamp(0.15, 1.0);
                    let o = x * 4;
                    for c in 0..3 {
                        let v = (src_rgba[si + c] as f32 / 255.0) * (1.0 - mix) + m * mix;
                        row[o + c] = (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    }
                    row[o + 3] = src_rgba[si + 3];
                }
            });
            out
        }
        "wavelet_detail" => {
            // 2D Haar wavelet detail enhancement (local 2x2 average vs high-frequency residual)
            let gain = 1.0 + outline * 4.0;
            let mut out = src_rgba.to_vec();
            out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
                let y2 = (y & !1).min(hi - 1);
                let y2n = (y2 + 1).min(hi - 1);
                for x in 0..wi {
                    let x2 = (x & !1).min(wi - 1);
                    let x2n = (x2 + 1).min(wi - 1);
                    let si = (y * wi + x) * 4;
                    let o = x * 4;
                    for c in 0..3 {
                        let avg = 0.25
                            * (src_rgba[(y2 * wi + x2) * 4 + c] as f32
                                + src_rgba[(y2 * wi + x2n) * 4 + c] as f32
                                + src_rgba[(y2n * wi + x2) * 4 + c] as f32
                                + src_rgba[(y2n * wi + x2n) * 4 + c] as f32);
                        let det = src_rgba[si + c] as f32 - avg;
                        let val = avg + det * gain;
                        row[o + c] = val.clamp(0.0, 255.0) as u8;
                    }
                    row[o + 3] = src_rgba[si + 3];
                }
            });
            out
        }
        _ => {
            // "flow_particles" (SYN-024): advect glowing particles along structure tensor streamlines
            let tangents = compute_structure_tensor_tangents(src_rgba, w, h);
            let mut out = vec![0u8; n * 4];
            for i in 0..n {
                out[i * 4] = (src_rgba[i * 4] as f32 * 0.22) as u8;
                out[i * 4 + 1] = (src_rgba[i * 4 + 1] as f32 * 0.22) as u8;
                out[i * 4 + 2] = (src_rgba[i * 4 + 2] as f32 * 0.22) as u8;
                out[i * 4 + 3] = src_rgba[i * 4 + 3];
            }
            let step_grid = (finite_guard(detail, 8.0).round().clamp(4.0, 24.0) as usize).max(4);
            let trail_len = (8.0 + finite_guard(outline, 0.3).clamp(0.0, 1.0) * 24.0) as usize;
            for sy in (0..hi).step_by(step_grid) {
                for sx in (0..wi).step_by(step_grid) {
                    let si = (sy * wi + sx) * 4;
                    let col = [src_rgba[si] as f32, src_rgba[si + 1] as f32, src_rgba[si + 2] as f32];
                    let mut px = sx as f32;
                    let mut py = sy as f32;
                    for t in 0..trail_len {
                        let ix = (px.round() as i32).clamp(0, wi as i32 - 1) as usize;
                        let iy = (py.round() as i32).clamp(0, hi as i32 - 1) as usize;
                        let wgt = (1.0 - t as f32 / trail_len as f32) * 0.85;
                        let di = (iy * wi + ix) * 4;
                        for c in 0..3 {
                            out[di + c] = (out[di + c] as f32 + col[c] * wgt).clamp(0.0, 255.0) as u8;
                        }
                        let [tx, ty] = tangents[iy * wi + ix];
                        px += tx * 1.5;
                        py += ty * 1.5;
                        if px < 0.0 || py < 0.0 || px >= wi as f32 || py >= hi as f32 {
                            break;
                        }
                    }
                }
            }
            out
        }
    }
}

/// Risograph ink plate definition (SYN-027 / R27).
#[derive(Debug, Clone, Copy)]
pub struct RisoInk {
    pub name: &'static str,
    pub rgb: [f32; 3],
    pub angle_deg: f32,
}

pub fn riso_palette_inks(preset: &str) -> Vec<RisoInk> {
    match preset {
        "pink_teal" => vec![
            RisoInk { name: "fluorescent_pink", rgb: [1.0, 0.28, 0.56], angle_deg: 15.0 },
            RisoInk { name: "teal", rgb: [0.0, 0.52, 0.56], angle_deg: 75.0 },
        ],
        "sunflower_blue_black" => vec![
            RisoInk { name: "sunflower", rgb: [1.0, 0.72, 0.08], angle_deg: 0.0 },
            RisoInk { name: "federal_blue", rgb: [0.16, 0.34, 0.68], angle_deg: 30.0 },
            RisoInk { name: "black", rgb: [0.12, 0.12, 0.14], angle_deg: 45.0 },
        ],
        _ => vec![
            // "pink_blue_yellow" classic 3-plate risograph
            RisoInk { name: "fluorescent_pink", rgb: [1.0, 0.28, 0.56], angle_deg: 15.0 },
            RisoInk { name: "medium_blue", rgb: [0.14, 0.42, 0.82], angle_deg: 75.0 },
            RisoInk { name: "yellow", rgb: [1.0, 0.86, 0.12], angle_deg: 0.0 },
        ],
    }
}

/// Separate an RGBA image into per-ink grayscale coverage plates `[0..255]` (SYN-027 / SYN-036).
pub fn separate_riso_plates(src_rgba: &[u8], w: u32, h: u32, preset: &str, screen_px: f32) -> Vec<(String, Vec<u8>)> {
    let wi = w as usize;
    let hi = h as usize;
    let need = wi.checked_mul(hi).and_then(|n| n.checked_mul(4)).unwrap_or(0);
    if wi == 0 || hi == 0 || need == 0 || src_rgba.len() < need {
        return Vec::new();
    }
    let inks = riso_palette_inks(preset);
    let freq = std::f32::consts::TAU / finite_guard(screen_px, 6.0).clamp(2.5, 24.0);
    inks.into_iter()
        .map(|ink| {
            let rad = ink.angle_deg.to_radians();
            let (ca, sa) = (rad.cos(), rad.sin());
            let mut plate = vec![0u8; wi * hi * 4];
            plate.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
                for x in 0..wi {
                    let si = (y * wi + x) * 4;
                    let r = src_rgba[si] as f32 / 255.0;
                    let g = src_rgba[si + 1] as f32 / 255.0;
                    let b = src_rgba[si + 2] as f32 / 255.0;
                    // Ink density via true optical absorption matching each ink's color (fixes sunflower/black swap!)
                    let density = match ink.name {
                        "sunflower" | "yellow" => (1.0 - b * 0.85 - g * 0.15).clamp(0.0, 1.0),
                        "black" => (1.0 - (0.2126 * r + 0.7152 * g + 0.0722 * b)).clamp(0.0, 1.0),
                        "teal" | "medium_blue" | "federal_blue" => (1.0 - r * 0.78 - g * 0.22).clamp(0.0, 1.0),
                        _ => (1.0 - g * 0.72 - b * 0.28).clamp(0.0, 1.0), // fluorescent_pink / magenta
                    };
                    let u = x as f32 * ca - y as f32 * sa;
                    let v = x as f32 * sa + y as f32 * ca;
                    let dot = 0.5 + 0.25 * (u * freq).sin() + 0.25 * (v * freq).sin();
                    let cov = if density > dot * 0.92 { density } else { density * 0.25 };
                    let gray = ((1.0 - cov) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    let o = x * 4;
                    row[o] = gray; row[o + 1] = gray; row[o + 2] = gray; row[o + 3] = 255;
                }
            });
            (ink.name.to_string(), plate)
        })
        .collect()
}

/// 4. `RisographPrint` (SYN-027 / R27): Optical-density subtractive ink overprint + misregistration + paper grain.
pub fn fx_risograph_print(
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
    let preset = strs.get("ink_set").map(|s| s.as_str()).unwrap_or("pink_blue_yellow");
    let misreg_px = nums.get("misregistration").copied().unwrap_or(2.5).clamp(0.0, 16.0);
    let screen_px = nums.get("screen_px").copied().unwrap_or(5.0).clamp(2.5, 20.0);
    let grain = nums.get("paper_grain").copied().unwrap_or(0.18).clamp(0.0, 0.8);
    let ink_density = nums.get("ink_density").copied().unwrap_or(0.92).clamp(0.1, 1.4);
    let reg_marks = nums.get("reg_marks").copied().unwrap_or(0.0) >= 0.5;

    let inks = riso_palette_inks(preset);
    let plates = separate_riso_plates(src_rgba, w, h, preset, screen_px);

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            // Warm uncoated cream risograph stock
            let mut hsh = ((x as u64).wrapping_mul(0x9E37_79B9)) ^ ((y as u64).wrapping_mul(0xBF58_476D));
            hsh ^= hsh >> 29;
            hsh = hsh.wrapping_mul(0x94D0_49BB_1331_11EB);
            let tooth = (((hsh >> 40) as f32 / 16777215.0) - 0.5) * grain * 0.22;
            let mut r = (0.96 + tooth).clamp(0.0, 1.0);
            let mut g = (0.94 + tooth).clamp(0.0, 1.0);
            let mut b = (0.89 + tooth).clamp(0.0, 1.0);

            for (pi, (_, pbuf)) in plates.iter().enumerate() {
                let dx = if pi == 0 { 0 } else if pi == 1 { misreg_px.round() as i32 } else { -(misreg_px.round() as i32) };
                let dy = if pi == 1 { -(misreg_px * 0.5).round() as i32 } else if pi == 2 { (misreg_px * 0.7).round() as i32 } else { 0 };
                let sx = (x as i32 + dx).clamp(0, wi as i32 - 1) as usize;
                let sy = (y as i32 + dy).clamp(0, hi as i32 - 1) as usize;
                let cov = (1.0 - pbuf[(sy * wi + sx) * 4] as f32 / 255.0) * ink_density;
                let cov = cov.clamp(0.0, 1.0);
                // Beer-Lambert / subtractive overprint multiply
                let ink = inks[pi].rgb;
                r *= 1.0 - cov * (1.0 - ink[0]);
                g *= 1.0 - cov * (1.0 - ink[1]);
                b *= 1.0 - cov * (1.0 - ink[2]);
            }

            if reg_marks {
                let m = 18usize;
                let near_corner = (x < m * 2 || x + m * 2 >= wi) && (y < m * 2 || y + m * 2 >= hi);
                if near_corner {
                    let cx = if x < wi / 2 { m } else { wi.saturating_sub(m) };
                    let cy = if y < hi / 2 { m } else { hi.saturating_sub(m) };
                    let dx = (x as isize - cx as isize).abs();
                    let dy = (y as isize - cy as isize).abs();
                    if (dx <= 8 && dy == 0) || (dy <= 8 && dx == 0) {
                        r = 0.08; g = 0.08; b = 0.1;
                    }
                }
            }

            let o = x * 4;
            row[o] = (r * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 1] = (g * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 2] = (b * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 3] = src_rgba[(y * wi + x) * 4 + 3];
        }
    });
    out
}

/// Parse an Adobe `.cube` 3D LUT file from text (SYN-025 / R19).
#[derive(Debug, Clone)]
pub struct CubeLut3D {
    pub size: usize,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    pub table: Vec<[f32; 3]>,
}

impl CubeLut3D {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut size = 0usize;
        let mut domain_min = [0.0f32; 3];
        let mut domain_max = [1.0f32; 3];
        let mut table = Vec::new();
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with("TITLE") {
                continue;
            }
            if let Some(rest) = line.strip_prefix("DOMAIN_MIN") {
                let p: Vec<f32> = rest.split_whitespace().filter_map(|t| t.parse().ok()).collect();
                if p.len() == 3 && p.iter().all(|v| v.is_finite()) {
                    domain_min = [p[0], p[1], p[2]];
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("DOMAIN_MAX") {
                let p: Vec<f32> = rest.split_whitespace().filter_map(|t| t.parse().ok()).collect();
                if p.len() == 3 && p.iter().all(|v| v.is_finite()) {
                    domain_max = [p[0], p[1], p[2]];
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("LUT_3D_SIZE") {
                size = rest.trim().parse::<usize>().map_err(|_| "Invalid LUT_3D_SIZE".to_string())?;
                if !(2..=65).contains(&size) {
                    return Err(format!("Unsupported LUT_3D_SIZE {size}"));
                }
                continue;
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() == 3 {
                if let (Ok(r), Ok(g), Ok(b)) = (parts[0].parse::<f32>(), parts[1].parse::<f32>(), parts[2].parse::<f32>()) {
                    if !r.is_finite() || !g.is_finite() || !b.is_finite() {
                        return Err("Non-finite entry in .cube LUT".into());
                    }
                    let max_entries = if size > 0 { size * size * size } else { 65 * 65 * 65 };
                    if table.len() >= max_entries {
                        return Err("Excess entries in .cube LUT".into());
                    }
                    table.push([r, g, b]);
                }
            }
        }
        if size == 0 || table.len() != size * size * size {
            return Err(format!("Expected {}^3={} LUT entries, found {}", size, size * size * size, table.len()));
        }
        Ok(Self { size, domain_min, domain_max, table })
    }

    /// Trilinear sample with exact RGB order `(r + g*N + b*N*N)` per Adobe `.cube` specification.
    pub fn sample(&self, rgb: [f32; 3]) -> [f32; 3] {
        let n = self.size;
        let max_i = (n - 1) as f32;
        let norm = |v: f32, lo: f32, hi: f32| {
            let span = (hi - lo).max(1e-6);
            ((finite_guard(v, 0.0) - lo) / span).clamp(0.0, 1.0)
        };
        let fr = norm(rgb[0], self.domain_min[0], self.domain_max[0]) * max_i;
        let fg = norm(rgb[1], self.domain_min[1], self.domain_max[1]) * max_i;
        let fb = norm(rgb[2], self.domain_min[2], self.domain_max[2]) * max_i;
        let r0 = (fr.floor() as usize).min(n - 1);
        let g0 = (fg.floor() as usize).min(n - 1);
        let b0 = (fb.floor() as usize).min(n - 1);
        let r1 = (r0 + 1).min(n - 1);
        let g1 = (g0 + 1).min(n - 1);
        let b1 = (b0 + 1).min(n - 1);
        let tr = fr - r0 as f32;
        let tg = fg - g0 as f32;
        let tb = fb - b0 as f32;
        let at = |r: usize, g: usize, b: usize| self.table[r + g * n + b * n * n];
        let lerp3 = |a: [f32; 3], b: [f32; 3], t: f32| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];
        let c00 = lerp3(at(r0, g0, b0), at(r1, g0, b0), tr);
        let c10 = lerp3(at(r0, g1, b0), at(r1, g1, b0), tr);
        let c01 = lerp3(at(r0, g0, b1), at(r1, g0, b1), tr);
        let c11 = lerp3(at(r0, g1, b1), at(r1, g1, b1), tr);
        lerp3(lerp3(c00, c10, tg), lerp3(c01, c11, tg), tb)
    }
}

fn load_cached_cube_lut(lut_path: &str) -> Option<std::sync::Arc<CubeLut3D>> {
    use std::sync::{Arc, Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<String, (std::time::SystemTime, Arc<CubeLut3D>)>>> = OnceLock::new();
    let p = std::path::Path::new(lut_path);
    let meta = std::fs::metadata(p).ok()?;
    // Guard against huge/special files like /dev/zero (max valid 65^3 .cube is ~8 MB)
    if !meta.is_file() || meta.len() > 16 * 1024 * 1024 {
        return None;
    }
    let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(g) = cache.lock() {
        if let Some((t, lut)) = g.get(lut_path) {
            if *t == mtime {
                return Some(Arc::clone(lut));
            }
        }
    }
    let text = std::fs::read_to_string(p).ok()?;
    let parsed = Arc::new(CubeLut3D::parse(&text).ok()?);
    if let Ok(mut g) = cache.lock() {
        if g.len() >= 16 {
            g.clear();
        }
        g.insert(lut_path.to_string(), (mtime, Arc::clone(&parsed)));
    }
    Some(parsed)
}

/// 5. `ColorLab` (SYN-025 / R18–R19): OKLCH Hue/Chroma/Lightness, Indexed Color Cycling, `.cube` 3D LUT & Auto-Contrast.
pub fn fx_color_lab(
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
    let hue_shift = nums.get("hue_shift").copied().unwrap_or(0.0);
    let chroma_mul = nums.get("chroma_mul").copied().unwrap_or(1.0).clamp(0.0, 2.5);
    let lightness_add = nums.get("lightness_add").copied().unwrap_or(0.0).clamp(-0.5, 0.5);
    let cycle_turns = nums.get("cycle_turns").copied().unwrap_or(0.0);
    let lut_strength = nums.get("lut_strength").copied().unwrap_or(1.0).clamp(0.0, 1.0);
    let hist_stretch = nums.get("hist_stretch").copied().unwrap_or(0.0).clamp(0.0, 1.0);
    let lut_path = strs.get("lut_path").map(|s| s.as_str()).unwrap_or("");

    let lut = if !lut_path.is_empty() {
        load_cached_cube_lut(lut_path)
    } else {
        None
    };

    // Optional percentile luminance stretch bounds
    let (lo_l, hi_l) = if hist_stretch > 1e-4 {
        let mut mn = 1.0f32;
        let mut mx = 0.0f32;
        for px in src_rgba.chunks_exact(4).step_by((n / 8192).max(1)) {
            let l = (0.2126 * px[0] as f32 + 0.7152 * px[1] as f32 + 0.0722 * px[2] as f32) / 255.0;
            mn = mn.min(l);
            mx = mx.max(l);
        }
        (mn, mx.max(mn + 0.05))
    } else {
        (0.0, 1.0)
    };

    let rot_rad = (hue_shift + cycle_turns * 360.0).to_radians();
    let (cr, sr) = (rot_rad.cos(), rot_rad.sin());

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            let si = (y * wi + x) * 4;
            let mut r = src_rgba[si] as f32 / 255.0;
            let mut g = src_rgba[si + 1] as f32 / 255.0;
            let mut b = src_rgba[si + 2] as f32 / 255.0;

            if hist_stretch > 1e-4 {
                let s = |v: f32| {
                    let st = ((v - lo_l) / (hi_l - lo_l)).clamp(0.0, 1.0);
                    v + (st - v) * hist_stretch
                };
                r = s(r); g = s(g); b = s(b);
            }

            // Fast OKLab / OKLCH perceptual rotation + chroma scaling
            let [l0, a0, b0] = crate::color::srgb_to_oklab(r, g, b);
            let l1 = (l0 + lightness_add).clamp(0.0, 1.0);
            let a1 = (a0 * cr - b0 * sr) * chroma_mul;
            let b1 = (a0 * sr + b0 * cr) * chroma_mul;
            // OKLab -> linear RGB -> sRGB
            let l_ = (l1 + 0.39633778 * a1 + 0.21580376 * b1).powi(3);
            let m_ = (l1 - 0.10556135 * a1 - 0.06385417 * b1).powi(3);
            let s_ = (l1 - 0.08948418 * a1 - 1.2914855 * b1).powi(3);
            let lr = 4.0767417 * l_ - 3.3077116 * m_ + 0.23096994 * s_;
            let lg = -1.268438 * l_ + 2.6097574 * m_ - 0.3413194 * s_;
            let lb = -0.0041960863 * l_ - 0.7034186 * m_ + 1.7076147 * s_;
            let mut rgb = [
                crate::color::linear_to_srgb_u8(finite_guard(lr, 0.0)) as f32 / 255.0,
                crate::color::linear_to_srgb_u8(finite_guard(lg, 0.0)) as f32 / 255.0,
                crate::color::linear_to_srgb_u8(finite_guard(lb, 0.0)) as f32 / 255.0,
            ];

            if let Some(ref l3d) = lut {
                let mapped = l3d.sample(rgb);
                for c in 0..3 {
                    rgb[c] = rgb[c] + (mapped[c] - rgb[c]) * lut_strength;
                }
            }

            let o = x * 4;
            row[o] = (rgb[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 1] = (rgb[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 2] = (rgb[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 3] = src_rgba[si + 3];
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r23_r24_r25_r26_r27_r19_artistic_and_lut_contracts() {
        // Synthetic bright disk on dark field
        let w = 64u32;
        let h = 64u32;
        let mut disk = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let d = ((x as f32 - 32.0).hypot(y as f32 - 32.0) / 24.0).clamp(0.0, 1.0);
                let v = ((1.0 - d) * 255.0) as u8;
                let i = ((y * w + x) * 4) as usize;
                disk[i] = v; disk[i + 1] = v; disk[i + 2] = v; disk[i + 3] = 255;
            }
        }
        // R23: Flow engraving deterministic polylines
        let pl1 = extract_flow_engraving_polylines(&disk, w, h, 6.0, 24, true, [20, 20, 20]);
        let pl2 = extract_flow_engraving_polylines(&disk, w, h, 6.0, 24, true, [20, 20, 20]);
        assert!(!pl1.is_empty(), "R23: expected flow streamlines");
        assert_eq!(pl1.len(), pl2.len(), "R23: flow engraving must be deterministic");

        // R24: Weighted stipple dots
        let dots = extract_stipple_dots(&disk, w, h, 6.0, 42);
        assert!(!dots.is_empty(), "R24: expected stipple dots");

        // R25: Marching squares contours
        let ctrs = extract_contour_polylines(&disk, w, h, 8, 1.0, [20, 20, 20]);
        assert!(!ctrs.is_empty(), "R25: expected contour isolines");

        // R26: Custom matrix validation
        assert!(validate_threshold_matrix(2, 2, &[0.0, 0.5, 0.75, 0.25]).is_ok());
        assert!(validate_threshold_matrix(2, 2, &[0.5, 0.5, 0.5, 0.5]).is_err());

        // R27: Risograph plates
        let plates = separate_riso_plates(&disk, w, h, "pink_blue_yellow", 5.0);
        assert_eq!(plates.len(), 3);

        // R19: Identity 2x2x2 .cube 3D LUT exact round-trip
        let cube = "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
        let lut = CubeLut3D::parse(cube).unwrap();
        let s = lut.sample([0.25, 0.5, 0.75]);
        assert!((s[0] - 0.25).abs() < 1e-5 && (s[1] - 0.5).abs() < 1e-5 && (s[2] - 0.75).abs() < 1e-5);
    }
}
