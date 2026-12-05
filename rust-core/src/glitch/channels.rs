// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent Channel Desynchronization and Signal Saturation / Overload (`G-008`, §9,
//! `GLT-021`, `GLT-025`, `GLT-026`, `GLT-027`, `GLT-028`).

use std::collections::HashMap;

use rayon::prelude::*;

use super::{
    build_region_map, luma709, parse_edge, parse_filter, sample_rgba_f32, scale_ref_px,
    GlitchFrame, GlitchModuleInstance, RegionLayoutKind, RegionLayoutParams,
};
use crate::signal::fold_signal;

const ALPHA_EPS: f32 = 1e-5;
const KR_709: f32 = 0.2126;
const KG_709: f32 = 0.7152;
const KB_709: f32 = 0.0722;

#[inline]
fn finite(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

/// Sanitize premultiplied RGBA so zero-alpha hidden RGB sentinel pixels can NEVER leak
/// across bilinear taps or shifted channel gathers (`GLT-027`).
#[inline]
fn sanitize_premul(p: [f32; 4]) -> [f32; 4] {
    let a = finite(p[3], 0.0).clamp(0.0, 1.0);
    if a <= ALPHA_EPS {
        [0.0, 0.0, 0.0, 0.0]
    } else {
        [
            finite(p[0], 0.0),
            finite(p[1], 0.0),
            finite(p[2], 0.0),
            a,
        ]
    }
}

/// Guarded unpremultiplication (`GLT-027`).
#[inline]
fn unpremul_rgb(p: [f32; 4]) -> [f32; 3] {
    if p[3] > ALPHA_EPS {
        let inv = 1.0 / p[3];
        [p[0] * inv, p[1] * inv, p[2] * inv]
    } else {
        [0.0, 0.0, 0.0]
    }
}

/// Exact analytical BT.709 RGB -> YCbCr conversion in the working linear domain
/// (zero implicit gamma/display conversion, preserves HDR values cleanly).
#[inline]
fn bt709_rgb_to_ycbcr(rgb: [f32; 3]) -> [f32; 3] {
    let y = KR_709 * rgb[0] + KG_709 * rgb[1] + KB_709 * rgb[2];
    let cb = 0.5 * (rgb[2] - y) / (1.0 - KB_709);
    let cr = 0.5 * (rgb[0] - y) / (1.0 - KR_709);
    [y, cb, cr]
}

/// Exact analytical inverse BT.709 YCbCr -> RGB conversion.
#[inline]
fn bt709_ycbcr_to_rgb(ycc: [f32; 3]) -> [f32; 3] {
    let y = ycc[0];
    let cb = ycc[1];
    let cr = ycc[2];
    let r = y + 2.0 * (1.0 - KR_709) * cr;
    let g = y
        - (2.0 * KB_709 * (1.0 - KB_709) / KG_709) * cb
        - (2.0 * KR_709 * (1.0 - KR_709) / KG_709) * cr;
    let b = y + 2.0 * (1.0 - KB_709) * cb;
    [r, g, b]
}

/// Resolve a delayed source buffer from `history` at `clock_f + delay` with deterministic
/// hold-first / hold-last / nearest boundary fallback (`GLT-026`, §11.1).
fn resolve_delayed_buf<'a>(
    current: &'a [[f32; 4]],
    n_px: usize,
    clock_f: i64,
    delay_frames: i64,
    history: Option<&'a HashMap<i64, Vec<[f32; 4]>>>,
) -> &'a [[f32; 4]] {
    if delay_frames == 0 {
        return current;
    }
    let Some(hist) = history else {
        return current;
    };
    let target = clock_f.saturating_add(delay_frames);
    if let Some(buf) = hist.get(&target) {
        if buf.len() >= n_px {
            return &buf[..n_px];
        }
    }
    // Hold boundary: find valid keys and clamp to [min_key, max_key] (or nearest available key)
    let mut min_k: Option<i64> = None;
    let mut max_k: Option<i64> = None;
    let mut best_k: Option<i64> = None;
    let mut best_dist: u128 = u128::MAX;
    for (&k, buf) in hist {
        if buf.len() < n_px {
            continue;
        }
        min_k = Some(min_k.map_or(k, |m| m.min(k)));
        max_k = Some(max_k.map_or(k, |m| m.max(k)));
        let dist = k.abs_diff(target) as u128;
        if dist < best_dist || (dist == best_dist && best_k.map_or(true, |bk| k < bk)) {
            best_dist = dist;
            best_k = Some(k);
        }
    }
    if let (Some(mn), Some(mx)) = (min_k, max_k) {
        if target <= mn {
            if let Some(buf) = hist.get(&mn) {
                return &buf[..n_px];
            }
        } else if target >= mx {
            // If current frame sits beyond max history key and target is at/after clock_f, hold current
            if clock_f > mx && target >= clock_f {
                return current;
            }
            if let Some(buf) = hist.get(&mx) {
                return &buf[..n_px];
            }
        } else if let Some(bk) = best_k {
            if let Some(buf) = hist.get(&bk) {
                return &buf[..n_px];
            }
        }
    }
    current
}

#[inline]
fn quantize_channel(v: f32, bits: f32, signed: bool) -> f32 {
    if bits <= 0.0 {
        return v;
    }
    let levels = (2.0f32.powf(bits.clamp(1.0, 16.0)) - 1.0).max(1.0);
    if signed {
        ((v + 0.5) * levels).round() / levels - 0.5
    } else {
        (v * levels).round() / levels
    }
}

/// Independent per-channel spatial, temporal, gain/bias, mute/invert, quantization,
/// and 3×3 cross-talk matrix desynchronization (`G-008`, §9.1, `GLT-025`, `GLT-026`, `GLT-027`).
pub fn apply_channel_desync(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    ref_h: u32,
    clock_f: i64,
    history: Option<&HashMap<i64, Vec<[f32; 4]>>>,
) {
    let w = frame.width;
    let h = frame.height;
    let n_px = (w as usize).saturating_mul(h as usize);
    if w == 0 || h == 0 || frame.rgba.len() < n_px {
        return;
    }

    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    let coverage = module.param("coverage", 1.0).clamp(0.0, 1.0);
    if amount <= 1e-6 || coverage <= 1e-6 {
        return;
    }

    let is_abs_px = matches!(module.str_param("size_units", "reference_px"), "absolute_px" | "px");
    let to_px = |v: f32| -> f32 {
        if is_abs_px {
            v
        } else {
            scale_ref_px(v, h, ref_h)
        }
    };

    let domain_ycbcr = matches!(module.str_param("color_domain", "rgb"), "ycbcr" | "yuv");
    let alpha_policy = module.str_param("alpha_policy", "follow_source");
    let filter = parse_filter(module.str_param("sampling", "nearest"));
    let edge = parse_edge(module.str_param("edge_mode", "clamp"));

    let dx = [
        to_px(module.param("r_dx", -2.0)),
        to_px(module.param("g_dx", 0.0)),
        to_px(module.param("b_dx", 2.0)),
    ];
    let dy = [
        to_px(module.param("r_dy", 0.0)),
        to_px(module.param("g_dy", 0.0)),
        to_px(module.param("b_dy", 0.0)),
    ];
    let scale = [
        module.param("r_scale", 1.0).clamp(0.125, 8.0),
        module.param("g_scale", 1.0).clamp(0.125, 8.0),
        module.param("b_scale", 1.0).clamp(0.125, 8.0),
    ];
    let raw_pix = [
        module.param("r_pixelate", 1.0).max(1.0),
        module.param("g_pixelate", 1.0).max(1.0),
        module.param("b_pixelate", 1.0).max(1.0),
    ];
    let pix = [
        if raw_pix[0] > 1.0001 { to_px(raw_pix[0]).max(1.0) } else { 1.0 },
        if raw_pix[1] > 1.0001 { to_px(raw_pix[1]).max(1.0) } else { 1.0 },
        if raw_pix[2] > 1.0001 { to_px(raw_pix[2]).max(1.0) } else { 1.0 },
    ];
    let delay = [
        module.param("r_delay", 0.0).round().clamp(-120.0, 120.0) as i64,
        module.param("g_delay", 0.0).round().clamp(-120.0, 120.0) as i64,
        module.param("b_delay", 0.0).round().clamp(-120.0, 120.0) as i64,
    ];
    let gain = [
        module.param("r_gain", 1.0),
        module.param("g_gain", 1.0),
        module.param("b_gain", 1.0),
    ];
    let bias = [
        module.param("r_bias", 0.0),
        module.param("g_bias", 0.0),
        module.param("b_bias", 0.0),
    ];
    let mute = [
        module.param("r_mute", 0.0) >= 0.5,
        module.param("g_mute", 0.0) >= 0.5,
        module.param("b_mute", 0.0) >= 0.5,
    ];
    let invert = [
        module.param("r_invert", 0.0) >= 0.5,
        module.param("g_invert", 0.0) >= 0.5,
        module.param("b_invert", 0.0) >= 0.5,
    ];
    let quant_bits = module.param("quant_bits", 0.0).clamp(0.0, 16.0);

    // Optional independent alpha transform parameters (used when alpha_policy == "independent")
    let a_dx = to_px(module.param("a_dx", 0.0));
    let a_dy = to_px(module.param("a_dy", 0.0));
    let a_scale = module.param("a_scale", 1.0).clamp(0.125, 8.0);
    let a_delay = module.param("a_delay", 0.0).round().clamp(-120.0, 120.0) as i64;

    let mat = [
        [
            module.param("m00", 1.0),
            module.param("m01", 0.0),
            module.param("m02", 0.0),
        ],
        [
            module.param("m10", 0.0),
            module.param("m11", 1.0),
            module.param("m12", 0.0),
        ],
        [
            module.param("m20", 0.0),
            module.param("m21", 0.0),
            module.param("m22", 1.0),
        ],
    ];

    let is_identity_mat = (mat[0][0] - 1.0).abs() <= 1e-6
        && mat[0][1].abs() <= 1e-6
        && mat[0][2].abs() <= 1e-6
        && mat[1][0].abs() <= 1e-6
        && (mat[1][1] - 1.0).abs() <= 1e-6
        && mat[1][2].abs() <= 1e-6
        && mat[2][0].abs() <= 1e-6
        && mat[2][1].abs() <= 1e-6
        && (mat[2][2] - 1.0).abs() <= 1e-6;

    let is_neutral = is_identity_mat
        && quant_bits <= 0.0
        && (0..3).all(|c| {
            dx[c].abs() <= 1e-6
                && dy[c].abs() <= 1e-6
                && (scale[c] - 1.0).abs() <= 1e-6
                && pix[c] <= 1.0001
                && delay[c] == 0
                && (gain[c] - 1.0).abs() <= 1e-6
                && bias[c].abs() <= 1e-6
                && !mute[c]
                && !invert[c]
        })
        && (alpha_policy != "independent"
            || (a_dx.abs() <= 1e-6
                && a_dy.abs() <= 1e-6
                && (a_scale - 1.0).abs() <= 1e-6
                && a_delay == 0));

    // Zero offsets + identity matrix + unity gains + zero delays = exact identity!
    if is_neutral {
        return;
    }

    // Optional region mask (`region_only >= 0.5` or `coverage < 1.0`)
    let region_only = module.param("region_only", 0.0) >= 0.5;
    let region_mask: Option<Vec<f32>> = if region_only {
        let has_damage = frame.damage_mask.iter().any(|&v| v > 1e-4);
        if has_damage {
            Some(
                frame
                    .damage_mask
                    .iter()
                    .map(|&v| v.clamp(0.0, 1.0))
                    .collect(),
            )
        } else {
            let fallback_cov = if coverage >= 0.999 { 0.35 } else { coverage };
            let rmap = build_region_map(
                w,
                h,
                &RegionLayoutParams {
                    kind: RegionLayoutKind::RectGrid,
                    block_w: 32,
                    block_h: 16,
                    coverage: fallback_cov,
                    clustering: 0.55,
                    seed: mod_seed,
                    epoch,
                    ref_height: ref_h,
                    ..RegionLayoutParams::default()
                },
                None,
                None,
            );
            Some(
                (0..n_px)
                    .into_par_iter()
                    .map(|i| {
                        let x = (i as u32) % w;
                        let y = (i as u32) / w;
                        if rmap.is_selected_px(x, y) { 1.0 } else { 0.0 }
                    })
                    .collect(),
            )
        }
    } else if coverage < 0.999 {
        let rmap = build_region_map(
            w,
            h,
            &RegionLayoutParams {
                kind: RegionLayoutKind::RectGrid,
                block_w: 32,
                block_h: 16,
                coverage,
                clustering: 0.45,
                seed: mod_seed,
                epoch,
                ref_height: ref_h,
                ..RegionLayoutParams::default()
            },
            None,
            None,
        );
        Some(
            (0..n_px)
                .into_par_iter()
                .map(|i| {
                    let x = (i as u32) % w;
                    let y = (i as u32) / w;
                    if rmap.is_selected_px(x, y) { 1.0 } else { 0.0 }
                })
                .collect(),
        )
    } else {
        None
    };

    // `sample_rgba_f32` already sanitizes every texel on read (`sanitize_premul_texel`),
    // avoiding a full-frame ~226 MB clone on high-MP images (`GLT-027`).
    let cur_raw = &frame.rgba[..n_px];
    let buf_r = resolve_delayed_buf(cur_raw, n_px, clock_f, delay[0], history);
    let buf_g = resolve_delayed_buf(cur_raw, n_px, clock_f, delay[1], history);
    let buf_b = resolve_delayed_buf(cur_raw, n_px, clock_f, delay[2], history);
    let buf_a = resolve_delayed_buf(cur_raw, n_px, clock_f, a_delay, history);
    let bufs = [buf_r, buf_g, buf_b];

    let cx = (w.saturating_sub(1)) as f32 * 0.5;
    let cy = (h.saturating_sub(1)) as f32 * 0.5;
    let max_x = (w.saturating_sub(1)) as f32;
    let max_y = (h.saturating_sub(1)) as f32;

    let sample_coord = |x: f32, y: f32, sc: f32, ddx: f32, ddy: f32, cell: f32| -> (f32, f32) {
        let mut qx = if (sc - 1.0).abs() > 1e-6 {
            cx + (x - cx) / sc
        } else {
            x
        } + ddx;
        let mut qy = if (sc - 1.0).abs() > 1e-6 {
            cy + (y - cy) / sc
        } else {
            y
        } + ddy;
        if cell > 1.0001 {
            qx = (((qx / cell).floor() + 0.5) * cell - 0.5).clamp(0.0, max_x);
            qy = (((qy / cell).floor() + 0.5) * cell - 0.5).clamp(0.0, max_y);
        }
        (qx, qy)
    };

    let mut out_rgba = vec![[0.0f32; 4]; n_px];
    let avg_dx = (dx[0] + dx[1] + dx[2]) * (1.0 / 3.0);
    let avg_dy = (dy[0] + dy[1] + dy[2]) * (1.0 / 3.0);

    let orig_slice = &frame.rgba[..n_px];
    let mask_ref = region_mask.as_deref();

    out_rgba
        .par_chunks_exact_mut(w as usize)
        .zip(frame.damage_mask.par_chunks_exact_mut(w as usize))
        .zip(frame.displacement.par_chunks_exact_mut(w as usize))
        .enumerate()
        .for_each(|(y, ((row_out, row_dmg), row_disp))| {
            let yf = y as f32;
            let row_base = y * w as usize;
            for x in 0..w as usize {
                let idx = row_base + x;
                let orig = orig_slice[idx];
                let m = mask_ref.map_or(1.0, |rm| rm[idx]);
                let wet = amount * m;
                if wet <= 1e-6 {
                    row_out[x] = orig;
                    continue;
                }
                let xf = x as f32;

                let mut sampled = [[0.0f32; 4]; 3];
                for c in 0..3 {
                    let (qx, qy) = sample_coord(xf, yf, scale[c], dx[c], dy[c], pix[c]);
                    sampled[c] = sample_rgba_f32(bufs[c], w, h, qx, qy, filter, edge);
                }

                // Resolve output alpha under declared alpha policy (`GLT-027`, §9.1)
                let src_a = sanitize_premul(orig)[3];
                let a_out = match alpha_policy {
                    "union_shifted" | "union" => {
                        sampled[0][3].max(sampled[1][3]).max(sampled[2][3]).clamp(0.0, 1.0)
                    }
                    "independent" => {
                        let (aqx, aqy) = sample_coord(xf, yf, a_scale, a_dx, a_dy, 1.0);
                        sample_rgba_f32(buf_a, w, h, aqx, aqy, filter, edge)[3].clamp(0.0, 1.0)
                    }
                    // "follow_source" (default)
                    _ => src_a,
                };

                let dst_px = if a_out <= ALPHA_EPS {
                    [0.0, 0.0, 0.0, 0.0]
                } else {
                    // Extract per-channel straight values in RGB or BT.709 YCbCr,
                    // weighting partial shifted coverage cleanly so transparent edges never pop.
                    let mut vals = [0.0f32; 3];
                    for c in 0..3 {
                        let sc_a = sampled[c][3];
                        let cov_w = if sc_a <= ALPHA_EPS {
                            0.0
                        } else {
                            (sc_a / a_out).min(1.0)
                        };
                        let straight_rgb = unpremul_rgb(sampled[c]);
                        let raw_v = if domain_ycbcr {
                            bt709_rgb_to_ycbcr(straight_rgb)[c] * cov_w
                        } else {
                            straight_rgb[c] * cov_w
                        };
                        let is_signed_ch = domain_ycbcr && c > 0;
                        let mut v = if mute[c] {
                            0.0
                        } else {
                            let mut t = raw_v;
                            if invert[c] {
                                t = if is_signed_ch { -t } else { (1.0 - t).max(0.0) };
                            }
                            t = gain[c] * t + bias[c];
                            if quant_bits > 0.0 {
                                t = quantize_channel(t, quant_bits, is_signed_ch);
                            }
                            t
                        };
                        if !v.is_finite() {
                            v = 0.0;
                        }
                        vals[c] = v;
                    }

                    // Apply 3x3 cross-talk matrix strictly AFTER per-channel gain/bias (`GLT-025`)
                    let mixed = [
                        mat[0][0] * vals[0] + mat[0][1] * vals[1] + mat[0][2] * vals[2],
                        mat[1][0] * vals[0] + mat[1][1] * vals[1] + mat[1][2] * vals[2],
                        mat[2][0] * vals[0] + mat[2][1] * vals[1] + mat[2][2] * vals[2],
                    ];

                    let linear_rgb = if domain_ycbcr {
                        bt709_ycbcr_to_rgb(mixed)
                    } else {
                        mixed
                    };

                    let r = finite(linear_rgb[0], 0.0).max(0.0);
                    let g = finite(linear_rgb[1], 0.0).max(0.0);
                    let b = finite(linear_rgb[2], 0.0).max(0.0);
                    [r * a_out, g * a_out, b * a_out, a_out]
                };

                if wet >= 0.9999 {
                    row_out[x] = dst_px;
                } else {
                    row_out[x] = [
                        orig[0] + (dst_px[0] - orig[0]) * wet,
                        orig[1] + (dst_px[1] - orig[1]) * wet,
                        orig[2] + (dst_px[2] - orig[2]) * wet,
                        orig[3] + (dst_px[3] - orig[3]) * wet,
                    ];
                }
                if !region_only {
                    row_dmg[x] = row_dmg[x].max(wet);
                }
                row_disp[x][0] += avg_dx * wet;
                row_disp[x][1] += avg_dy * wet;
            }
        });

    frame.rgba = out_rgba;
}

#[inline]
fn shape_overload_scalar(x: f32, shaper: &str, gain: f32, bias: f32, rail: f32, allow_signed: bool) -> f32 {
    let z = finite(gain * x + bias, 0.0);
    let r = rail.clamp(0.05, 64.0);
    let out = match shaper {
        "none" => {
            if allow_signed {
                z.clamp(-64.0, 64.0)
            } else {
                z.clamp(0.0, 64.0)
            }
        }
        "hard_clip" | "hard" => {
            if allow_signed {
                z.clamp(-r, r)
            } else {
                z.clamp(0.0, r)
            }
        }
        "fold" => {
            let f = fold_signal(z / r) * r;
            if allow_signed { f } else { f.abs() }
        }
        "custom" => {
            let u = if allow_signed { z.abs() / r } else { z.max(0.0) / r };
            // Smooth cubic-knee saturator bounded strictly by `r`
            let y = r * (u / (1.0 + u.powf(1.5)).powf(1.0 / 1.5));
            if allow_signed && z < 0.0 { -y } else { y }
        }
        // "soft_clip" | "soft" (default)
        _ => {
            let s = r * (z / r).tanh();
            if allow_signed { s } else { s.max(0.0) }
        }
    };
    finite(out, 0.0)
}

#[inline]
fn shape_overload_rgb(
    x: [f32; 3],
    shaper: &str,
    gain: f32,
    bias: f32,
    rail: f32,
    chroma_gain: f32,
    white_core: f32,
    luma_floor: f32,
    allow_signed: bool,
) -> [f32; 3] {
    let mut y = [
        shape_overload_scalar(x[0], shaper, gain, bias, rail, allow_signed),
        shape_overload_scalar(x[1], shaper, gain, bias, rail, allow_signed),
        shape_overload_scalar(x[2], shaper, gain, bias, rail, allow_signed),
    ];

    if luma_floor > 1e-6 && !allow_signed {
        y[0] = y[0].max(luma_floor);
        y[1] = y[1].max(luma_floor);
        y[2] = y[2].max(luma_floor);
    }

    if (chroma_gain - 1.0).abs() > 1e-6 {
        let lum = luma709(y);
        for c in 0..3 {
            let v = lum + (y[c] - lum) * chroma_gain;
            y[c] = if allow_signed { finite(v, 0.0) } else { finite(v, 0.0).max(0.0) };
        }
    }

    // White core activates ONLY at high energy so saturated cyan retains hue & internal texture (§9.2)
    if white_core > 1e-6 && !allow_signed {
        let peak = y[0].max(y[1]).max(y[2]);
        let r = rail.clamp(0.05, 64.0);
        let knee_lo = (r * 0.35).max(0.85);
        let knee_hi = r.max(knee_lo + 0.5);
        if peak > knee_lo {
            let t = ((peak - knee_lo) / (knee_hi - knee_lo)).clamp(0.0, 1.0);
            let core_w = (t * t * (3.0 - 2.0 * t)) * white_core;
            y[0] += (peak - y[0]) * core_w;
            y[1] += (peak - y[1]) * core_w;
            y[2] += (peak - y[2]) * core_w;
        }
    }

    if shaper != "none" && !allow_signed {
        let r = rail.clamp(0.05, 64.0);
        y[0] = y[0].clamp(0.0, r);
        y[1] = y[1].clamp(0.0, r);
        y[2] = y[2].clamp(0.0, r);
    }

    y
}

/// Nonlinear Signal Saturation & Overload preserving HDR over-range emission (`G-008`, §9.2,
/// `GLT-021`, `GLT-028`).
pub fn apply_overload(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    ref_h: u32,
) {
    let w = frame.width;
    let h = frame.height;
    let n_px = (w as usize).saturating_mul(h as usize);
    if w == 0 || h == 0 || frame.rgba.len() < n_px {
        return;
    }

    // Exact bypass when amount <= 0 or severity <= 0 (NEVER evaluates tanh on bypass! `GLT-028`)
    let amount = module.param("amount", 1.0);
    let severity = module.param("severity", 0.35);
    let coverage = module.param("coverage", 0.50).clamp(0.0, 1.0);
    if amount <= 0.0 || severity <= 0.0 || coverage <= 0.0 {
        return;
    }
    let wet = amount.clamp(0.0, 1.0);

    let target = module.str_param("target", "injected");
    let shaper = module.str_param("shaper", "soft_clip");
    let gain = module.param("gain", 3.0).clamp(0.0, 64.0);
    let rail = module.param("rail", 4.0).clamp(0.05, 64.0);
    let bias = module.param("bias", 0.0).clamp(-4.0, 4.0);
    let chroma_gain = module.param("chroma_gain", 1.2).clamp(0.0, 4.0);
    let white_core = module.param("white_core", 0.35).clamp(0.0, 1.0);
    let luma_floor = module.param("luma_floor", 0.0).clamp(0.0, 1.0);
    let source_attenuation = module.param("source_attenuation", 0.25).clamp(0.0, 1.0);
    let emission_mix = module.param("emission_mix", 1.0).clamp(0.0, 1.0);

    let region_mask: Option<Vec<f32>> = if coverage < 0.999 {
        let rmap = build_region_map(
            w,
            h,
            &RegionLayoutParams {
                kind: RegionLayoutKind::RectGrid,
                block_w: 48,
                block_h: 24,
                coverage,
                clustering: 0.55,
                seed: mod_seed,
                epoch,
                ref_height: ref_h,
                ..RegionLayoutParams::default()
            },
            None,
            None,
        );
        Some(
            (0..n_px)
                .map(|i| {
                    let x = (i as u32) % w;
                    let y = (i as u32) / w;
                    if rmap.is_selected_px(x, y) { 1.0 } else { 0.0 }
                })
                .collect(),
        )
    } else {
        None
    };

    let mask_ref = region_mask.as_deref();

    frame
        .rgba
        .par_iter_mut()
        .zip(frame.emission.par_iter_mut())
        .zip(frame.signal.par_iter_mut())
        .zip(frame.damage_mask.par_iter_mut())
        .enumerate()
        .for_each(|(i, (((rgba, em), sig), dmg))| {
            let m = mask_ref.map_or(1.0, |rm| rm[i]);
            let eff = wet * m;
            if eff <= 1e-6 {
                return;
            }

            let clean = sanitize_premul(*rgba);
            let a = clean[3];

            match target {
                "source" => {
                    if a <= ALPHA_EPS {
                        *rgba = [0.0, 0.0, 0.0, 0.0];
                        return;
                    }
                    let src_rgb = unpremul_rgb(clean);
                    let shaped = shape_overload_rgb(
                        src_rgb,
                        shaper,
                        gain,
                        bias,
                        rail,
                        chroma_gain,
                        white_core,
                        luma_floor,
                        false,
                    );
                    let blended = [
                        src_rgb[0] + (shaped[0] - src_rgb[0]) * eff,
                        src_rgb[1] + (shaped[1] - src_rgb[1]) * eff,
                        src_rgb[2] + (shaped[2] - src_rgb[2]) * eff,
                    ];
                    // Split over-range HDR excess into emission cleanly (zero double-counting!)
                    let mut excess = [0.0f32; 3];
                    let mut base = [0.0f32; 3];
                    let att = 1.0 - source_attenuation * eff;
                    for c in 0..3 {
                        let ex = (blended[c] - 1.0).max(0.0) * emission_mix;
                        excess[c] = ex * a;
                        base[c] = (blended[c] - ex).max(0.0) * att;
                    }
                    *rgba = [base[0] * a, base[1] * a, base[2] * a, a];
                    em[0] = (em[0] + excess[0]).max(0.0);
                    em[1] = (em[1] + excess[1]).max(0.0);
                    em[2] = (em[2] + excess[2]).max(0.0);
                    *sig = shaped;
                    *dmg = dmg.max(eff);
                }
                "combined" => {
                    let src_rgb = unpremul_rgb(clean);
                    let comb = [src_rgb[0] + em[0], src_rgb[1] + em[1], src_rgb[2] + em[2]];
                    let shaped = shape_overload_rgb(
                        comb,
                        shaper,
                        gain,
                        bias,
                        rail,
                        chroma_gain,
                        white_core,
                        luma_floor,
                        false,
                    );
                    let out_comb = [
                        comb[0] + (shaped[0] - comb[0]) * eff,
                        comb[1] + (shaped[1] - comb[1]) * eff,
                        comb[2] + (shaped[2] - comb[2]) * eff,
                    ];
                    let att = 1.0 - source_attenuation * eff;
                    if a > ALPHA_EPS {
                        let base_rgb = [
                            out_comb[0].min(1.0) * att,
                            out_comb[1].min(1.0) * att,
                            out_comb[2].min(1.0) * att,
                        ];
                        *rgba = [base_rgb[0] * a, base_rgb[1] * a, base_rgb[2] * a, a];
                        for c in 0..3 {
                            let rem = (out_comb[c] - base_rgb[c] * a).max(0.0);
                            em[c] = em[c] + (rem - em[c]) * (eff * emission_mix);
                        }
                    } else {
                        *rgba = [0.0, 0.0, 0.0, 0.0];
                        for c in 0..3 {
                            em[c] = em[c] + (out_comb[c] - em[c]) * (eff * emission_mix);
                        }
                    }
                    *sig = shaped;
                    *dmg = dmg.max(eff);
                }
                "field" => {
                    let sig_max = sig[0].abs().max(sig[1].abs()).max(sig[2].abs());
                    let in_f = if sig_max > 1e-6 { *sig } else { *em };
                    let shaped = shape_overload_rgb(
                        in_f,
                        shaper,
                        gain,
                        bias,
                        rail,
                        chroma_gain,
                        white_core,
                        luma_floor,
                        true,
                    );
                    for c in 0..3 {
                        sig[c] = sig[c] + (shaped[c] - sig[c]) * eff;
                        if emission_mix > 0.0 {
                            let pos_e = shaped[c].max(0.0);
                            em[c] = em[c] + (pos_e - em[c]) * (eff * emission_mix);
                        }
                    }
                    if source_attenuation > 0.0 && a > ALPHA_EPS {
                        let att = 1.0 - source_attenuation * eff;
                        rgba[0] = clean[0] * att;
                        rgba[1] = clean[1] * att;
                        rgba[2] = clean[2] * att;
                        rgba[3] = a;
                    }
                    if sig_max > 1e-6 || bias.abs() > 1e-6 {
                        *dmg = dmg.max(eff);
                    }
                }
                // "injected" | "injection" (default)
                _ => {
                    let em_energy = em[0].max(em[1]).max(em[2]);
                    let sig_energy = sig[0].max(sig[1]).max(sig[2]);
                    let in_inj = if em_energy > 1e-6 { *em } else { *sig };
                    let has_inj = em_energy > 1e-6 || sig_energy > 1e-6;
                    if has_inj || bias > 1e-6 || luma_floor > 1e-6 {
                        let shaped = shape_overload_rgb(
                            in_inj,
                            shaper,
                            gain,
                            bias,
                            rail,
                            chroma_gain,
                            white_core,
                            luma_floor,
                            false,
                        );
                        let em_w = eff * emission_mix;
                        for c in 0..3 {
                            em[c] = (em[c] + (shaped[c] - em[c]) * em_w).max(0.0);
                            sig[c] = sig[c] + (shaped[c] - sig[c]) * eff;
                        }
                        *dmg = dmg.max(eff);
                    }
                    if source_attenuation > 0.0 {
                        let att = 1.0 - source_attenuation * eff;
                        if a > ALPHA_EPS {
                            rgba[0] = clean[0] * att;
                            rgba[1] = clean[1] * att;
                            rgba[2] = clean[2] * att;
                            rgba[3] = a;
                        } else {
                            *rgba = [0.0, 0.0, 0.0, 0.0];
                        }
                    }
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glitch::settings::GlitchModuleKind;

    #[test]
    fn glt_025_channel_identity_and_crosstalk_matrix() {
        let rgba = vec![[0.8, 0.3, 0.1, 1.0]; 16];
        let mut frame = GlitchFrame::with_rgba(4, 4, rgba.clone());
        let mut m = GlitchModuleInstance::new("ch1", GlitchModuleKind::ChannelDesync);
        m.params.insert("r_dx".into(), 0.0);
        m.params.insert("g_dx".into(), 0.0);
        m.params.insert("b_dx".into(), 0.0);

        // Identity in RGB and YCbCr
        apply_channel_desync(&mut frame, &m, 11, 0, 1080, 0, None);
        assert_eq!(frame.rgba, rgba);

        m.string_params.insert("color_domain".into(), "ycbcr".into());
        apply_channel_desync(&mut frame, &m, 11, 0, 1080, 0, None);
        assert_eq!(frame.rgba, rgba);

        // Channel swap R <-> B with gain applied BEFORE matrix
        m.string_params.insert("color_domain".into(), "rgb".into());
        m.params.insert("r_gain".into(), 0.5);
        m.params.insert("b_bias".into(), 0.1);
        m.params.insert("m00".into(), 0.0);
        m.params.insert("m02".into(), 1.0);
        m.params.insert("m20".into(), 1.0);
        m.params.insert("m22".into(), 0.0);
        apply_channel_desync(&mut frame, &m, 11, 0, 1080, 0, None);
        let p = frame.rgba[0];
        assert!((p[0] - 0.2).abs() < 1e-5); // old B*1 + 0.1 = 0.2
        assert!((p[1] - 0.3).abs() < 1e-5);
        assert!((p[2] - 0.4).abs() < 1e-5); // old R*0.5 = 0.4
    }

    #[test]
    fn glt_026_channel_temporal_delays_and_hold_boundary() {
        let mut hist = HashMap::new();
        hist.insert(0, vec![[0.1, 0.0, 0.0, 1.0]; 4]);
        hist.insert(1, vec![[0.2, 0.5, 0.0, 1.0]; 4]);
        hist.insert(2, vec![[0.3, 0.6, 0.9, 1.0]; 4]);
        let mut frame = GlitchFrame::with_rgba(2, 2, vec![[0.9, 0.8, 0.7, 1.0]; 4]);
        let mut m = GlitchModuleInstance::new("ch_t", GlitchModuleKind::ChannelDesync);
        m.params.insert("r_dx".into(), 0.0);
        m.params.insert("b_dx".into(), 0.0);
        m.params.insert("r_delay".into(), -5.0); // before history start -> hold frame 0
        m.params.insert("g_delay".into(), 0.0);  // current frame
        m.params.insert("b_delay".into(), -1.0); // frame 2 when clock_f=3
        apply_channel_desync(&mut frame, &m, 7, 0, 1080, 3, Some(&hist));
        let p = frame.rgba[0];
        assert!((p[0] - 0.1).abs() < 1e-5);
        assert!((p[1] - 0.8).abs() < 1e-5);
        assert!((p[2] - 0.9).abs() < 1e-5);
    }

    #[test]
    fn glt_027_zero_alpha_sentinel_never_bleeds() {
        // Hidden RGB sentinel [1.0, 0.0, 1.0] under alpha=0.0 next to opaque white
        let mut rgba = vec![[1.0, 0.0, 1.0, 0.0]; 4];
        rgba[1] = [1.0, 1.0, 1.0, 1.0];
        let mut frame = GlitchFrame::with_rgba(4, 1, rgba);
        let mut m = GlitchModuleInstance::new("ch_a", GlitchModuleKind::ChannelDesync);
        m.string_params.insert("size_units".into(), "absolute_px".into());
        m.string_params.insert("sampling".into(), "linear".into());
        m.params.insert("r_dx".into(), -0.5);
        m.params.insert("g_dx".into(), 0.0);
        m.params.insert("b_dx".into(), 0.5);
        apply_channel_desync(&mut frame, &m, 1, 0, 1080, 0, None);
        // Zero-alpha pixels must stay pure zero with zero hidden RGB leakage
        assert_eq!(frame.rgba[0], [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(frame.rgba[2], [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(frame.rgba[3], [0.0, 0.0, 0.0, 0.0]);
        // Pixel 1's R channel must NOT pick up the hidden magenta sentinel from pixel 0
        assert!(frame.rgba[1][0] <= 0.501);
        assert!(frame.rgba[1][2] <= 0.501);
    }

    #[test]
    fn glt_028_overload_bypass_hdr_and_fold() {
        let mut frame = GlitchFrame::with_rgba(3, 3, vec![[0.2, 0.4, 0.6, 1.0]; 9]);
        frame.emission = vec![[0.05, 1.2, 1.5]; 9];
        let orig_rgba = frame.rgba.clone();
        let orig_em = frame.emission.clone();

        // Bypass when severity == 0 or amount == 0 (never evaluates tanh!)
        let mut m = GlitchModuleInstance::new("ov", GlitchModuleKind::Overload);
        m.params.insert("severity".into(), 0.0);
        apply_overload(&mut frame, &m, 9, 0, 1080);
        assert_eq!(frame.rgba, orig_rgba);
        assert_eq!(frame.emission, orig_em);

        // Active HDR soft clip preserves > 1.0 emission cleanly up to rail=6.0
        m.params.insert("severity".into(), 1.0);
        m.params.insert("coverage".into(), 1.0);
        m.params.insert("gain".into(), 3.0);
        m.params.insert("rail".into(), 6.0);
        m.params.insert("chroma_gain".into(), 1.0);
        m.params.insert("white_core".into(), 0.25);
        m.params.insert("source_attenuation".into(), 0.5);
        apply_overload(&mut frame, &m, 9, 0, 1080);
        assert!(frame.emission[0][2] > 2.5 && frame.emission[0][2] <= 6.0);
        assert!(frame.emission[0][2] > frame.emission[0][0]); // cyan retains hue
        assert!((frame.rgba[0][2] - 0.3).abs() < 1e-5); // independent source attenuation

        // Fold mode stays finite and bounded by rail
        m.string_params.insert("shaper".into(), "fold".into());
        m.params.insert("gain".into(), 20.0);
        m.params.insert("rail".into(), 3.5);
        apply_overload(&mut frame, &m, 9, 0, 1080);
        for e in &frame.emission {
            for &c in e {
                assert!(c.is_finite() && c >= 0.0 && c <= 3.5 + 1e-4);
            }
        }
    }
}
