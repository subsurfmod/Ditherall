// SPDX-License-Identifier: GPL-3.0-or-later
//! Source Visibility / Blackout Gate, Structured Monotonic Signal Disintegration,
//! and Sparse Residual Signal Bursts (`G-010`, §§10.2–10.4, `GLT-030`, `GLT-031`, `GLT-032`).

use rayon::prelude::*;

use super::{
    build_region_map, euclid_mod, floor_div, luma709, mix_hash, parse_hex_srgb_linear,
    sample_palette_linear, scale_ref_px, signed_f32, unit_f32, GlitchFrame, GlitchModuleInstance,
    RegionLayoutKind, RegionLayoutParams, INVALID_REGION_ID,
};

const ALPHA_EPS: f32 = 1e-5;

#[inline]
fn finite(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

#[inline]
fn unpremul_rgb(p: [f32; 4]) -> [f32; 3] {
    let a = finite(p[3], 0.0).clamp(0.0, 1.0);
    if a > ALPHA_EPS {
        let inv = 1.0 / a;
        [finite(p[0], 0.0) * inv, finite(p[1], 0.0) * inv, finite(p[2], 0.0) * inv]
    } else {
        [0.0, 0.0, 0.0]
    }
}

fn resolve_palette(module: &GlitchModuleInstance, defaults: &[&str]) -> Vec<[f32; 3]> {
    if !module.palette_srgb.is_empty() {
        module
            .palette_srgb
            .iter()
            .map(|h| parse_hex_srgb_linear(h))
            .collect()
    } else {
        defaults.iter().map(|h| parse_hex_srgb_linear(h)).collect()
    }
}

/// Source Visibility / Blackout Gate (`G-010`, §10.2, `GLT-031`).
///
/// - `visibility >= 1.0 && blackout_all < 0.5`: exact identity.
/// - `visibility == 0.0`:
///   - `"opaque_black"` -> exact `[0.0, 0.0, 0.0, 1.0]` (zero pedestal / zero noise).
///   - `"transparent"` -> exact `[0.0, 0.0, 0.0, 0.0]`.
///   - `"preserve_alpha"` -> RGB scaled to `0.0`, original alpha untouched.
/// - `gate_generated >= 0.5` gates `frame.signal`; `gate_emission >= 0.5` gates `frame.emission`.
/// - `blackout_all >= 0.5` hard-zeros `rgba`, `emission`, and `signal` together.
pub fn apply_source_gate(frame: &mut GlitchFrame, module: &GlitchModuleInstance) {
    let w = frame.width;
    let h = frame.height;
    let n_px = (w as usize).saturating_mul(h as usize);
    if w == 0 || h == 0 || frame.rgba.len() < n_px {
        return;
    }

    let visibility = module.param("visibility", 1.0).clamp(0.0, 1.0);
    let blackout_mode = module.str_param("blackout_mode", "opaque_black");
    let gate_generated = module.param("gate_generated", 0.0) >= 0.5;
    let gate_emission = module.param("gate_emission", 0.0) >= 0.5;
    let blackout_all = module.param("blackout_all", 0.0) >= 0.5;

    if visibility >= 1.0 && !blackout_all {
        return;
    }

    if blackout_all {
        frame
            .rgba
            .par_iter_mut()
            .zip(frame.emission.par_iter_mut())
            .zip(frame.signal.par_iter_mut())
            .for_each(|((rgba, em), sig)| {
                *rgba = match blackout_mode {
                    "transparent" => [0.0, 0.0, 0.0, 0.0],
                    "preserve_alpha" => [0.0, 0.0, 0.0, finite(rgba[3], 0.0).clamp(0.0, 1.0)],
                    // "opaque_black" (default)
                    _ => [0.0, 0.0, 0.0, 1.0],
                };
                *em = [0.0, 0.0, 0.0];
                *sig = [0.0, 0.0, 0.0];
            });
        return;
    }

    if visibility <= 0.0 {
        frame.rgba.par_iter_mut().for_each(|rgba| {
            *rgba = match blackout_mode {
                "transparent" => [0.0, 0.0, 0.0, 0.0],
                "preserve_alpha" => [0.0, 0.0, 0.0, finite(rgba[3], 0.0).clamp(0.0, 1.0)],
                // "opaque_black" (default)
                _ => [0.0, 0.0, 0.0, 1.0],
            };
        });
        if gate_generated {
            frame.signal.par_iter_mut().for_each(|s| *s = [0.0, 0.0, 0.0]);
        }
        if gate_emission {
            frame.emission.par_iter_mut().for_each(|e| *e = [0.0, 0.0, 0.0]);
        }
        return;
    }

    // Smooth intermediate visibility in (0.0, 1.0)
    frame.rgba.par_iter_mut().for_each(|rgba| {
        let a = finite(rgba[3], 0.0).clamp(0.0, 1.0);
        let r = finite(rgba[0], 0.0) * visibility;
        let g = finite(rgba[1], 0.0) * visibility;
        let b = finite(rgba[2], 0.0) * visibility;
        *rgba = match blackout_mode {
            "transparent" => [r, g, b, a * visibility],
            "preserve_alpha" => [r, g, b, a],
            // "opaque_black" (default): interpolate alpha toward opaque black as visibility -> 0
            _ => [r, g, b, a + (1.0 - a) * (1.0 - visibility)],
        };
    });

    if gate_generated {
        frame.signal.par_iter_mut().for_each(|s| {
            s[0] *= visibility;
            s[1] *= visibility;
            s[2] *= visibility;
        });
    }
    if gate_emission {
        frame.emission.par_iter_mut().for_each(|e| {
            e[0] *= visibility;
            e[1] *= visibility;
            e[2] *= visibility;
        });
    }
}

/// Strictly monotonic survival curve in `[0, 1]` with exact endpoints `S(0)=1, S(1)=0` (`GLT-030`).
#[inline]
fn eval_monotonic_survival(score: f32, progress: f32, softness: f32) -> f32 {
    if progress <= 0.0 {
        return 1.0;
    }
    if progress >= 1.0 {
        return 0.0;
    }
    if softness <= 1e-5 {
        if score >= progress { 1.0 } else { 0.0 }
    } else {
        // Scaled progress ensures continuous exact endpoints: S(0)=1 and S(1)=0 for all score in [0, 1)
        let p_eff = progress * (1.0 + softness) - 0.5 * softness;
        let t = ((score - p_eff) / softness + 0.5).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

/// Structured monotonic Signal Disintegration (`G-010`, §10.3, `GLT-030`).
///
/// Assigns stable per-region survival scores `s_r in [0, 1)` strictly from `mod_seed`
/// (NEVER frame-varying `_epoch`!) so increasing `progress` monotonically removes source
/// without regions reappearing randomly.
pub fn apply_disintegrate(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    _epoch: u32,
    ref_h: u32,
) {
    let w = frame.width;
    let h = frame.height;
    let n_px = (w as usize).saturating_mul(h as usize);
    if w == 0 || h == 0 || frame.rgba.len() < n_px {
        return;
    }

    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    let progress = module.param("progress", 0.0).clamp(0.0, 1.0);
    // Exact endpoint: progress <= 0.0 is exact source identity (`GLT-030`)
    if amount <= 1e-6 || progress <= 0.0 {
        return;
    }

    let layout = module.str_param("layout", "hybrid");
    let survival_order = module.str_param("survival_order", "random");
    let alpha_mode = module.str_param("alpha_mode", "opaque_black");

    let min_size = module.param("min_size", 4.0).clamp(1.0, 512.0);
    let max_size = module.param("max_size", 48.0).clamp(min_size, 512.0);
    let softness = module.param("softness", 0.04).clamp(0.0, 0.5);
    let line_conv = module.param("line_conv_point", 0.55).clamp(0.10, 0.90);
    let line_width_ref = module.param("line_width", 2.0).clamp(0.5, 64.0);
    let point_size_ref = module.param("point_size", 2.0).clamp(1.0, 32.0);
    let source_color_mix = module.param("source_color_mix", 0.50).clamp(0.0, 1.0);
    let emission_gain = module.param("emission_gain", 1.8).clamp(0.0, 16.0);
    let persistence_frames = module.param("persistence_frames", 0.0).clamp(0.0, 60.0);
    let collapse_angle_deg = module.param("collapse_angle_deg", 90.0);

    let palette = resolve_palette(module, &["#2738CD", "#6145FF", "#E336EB"]);

    // Build stable region partition using `epoch = 0` so region IDs & survival scores NEVER drift!
    let mid_size = ((min_size + max_size) * 0.5).max(min_size).round() as u32;
    let band_count = ((ref_h.max(1) as f32) / mid_size.max(1) as f32)
        .round()
        .clamp(4.0, 256.0) as u32;
    let reg_kind = match layout {
        "bands" => RegionLayoutKind::Horizontal,
        "columns" => RegionLayoutKind::Vertical,
        // "blocks" | "hybrid"
        _ => RegionLayoutKind::RectGrid,
    };
    let rmap = build_region_map(
        w,
        h,
        &RegionLayoutParams {
            kind: reg_kind,
            count: band_count,
            min_thickness: min_size.round().max(1.0) as u32,
            max_thickness: max_size.round().max(1.0) as u32,
            block_w: max_size.round().max(1.0) as u32,
            block_h: ((max_size * 0.65).max(min_size)).round().max(1.0) as u32,
            coverage: 1.0,
            clustering: 0.0,
            seed: mod_seed,
            epoch: 0, // strictly stable across progress/frames (`GLT-030`)
            ref_height: ref_h,
            ..RegionLayoutParams::default()
        },
        None,
        None,
    );

    // Optional luma / edge planes for content-aware survival ordering
    let need_luma = matches!(survival_order, "luminance" | "edge");
    let luma: Vec<f32> = if need_luma {
        frame.rgba[..n_px]
            .par_iter()
            .map(|&p| luma709(unpremul_rgb(p)).clamp(0.0, 1.0))
            .collect()
    } else {
        Vec::new()
    };

    let n_reg = rmap.regions.len();
    let mut reg_accum = vec![0.0f64; n_reg];
    let mut reg_cnt = vec![0u64; n_reg];

    match survival_order {
        "luminance" => {
            for i in 0..n_px {
                let rid = rmap.ids[i];
                if rid != INVALID_REGION_ID && (rid as usize) < n_reg {
                    reg_accum[rid as usize] += luma[i] as f64;
                    reg_cnt[rid as usize] += 1;
                }
            }
        }
        "edge" => {
            let wi = w as usize;
            for y in 0..h {
                let ym = y.saturating_sub(1) as usize;
                let yp = (y + 1).min(h - 1) as usize;
                let yc = y as usize;
                for x in 0..w {
                    let xm = x.saturating_sub(1) as usize;
                    let xp = (x + 1).min(w - 1) as usize;
                    let xc = x as usize;
                    let idx = yc * wi + xc;
                    let rid = rmap.ids[idx];
                    if rid != INVALID_REGION_ID && (rid as usize) < n_reg {
                        let gx = (luma[yc * wi + xp] - luma[yc * wi + xm]).abs();
                        let gy = (luma[yp * wi + xc] - luma[ym * wi + xc]).abs();
                        reg_accum[rid as usize] += (gx + gy).min(1.0) as f64;
                        reg_cnt[rid as usize] += 1;
                    }
                }
            }
        }
        "field" => {
            for i in 0..n_px {
                let rid = rmap.ids[i];
                if rid != INVALID_REGION_ID && (rid as usize) < n_reg {
                    reg_accum[rid as usize] += frame.damage_mask[i].clamp(0.0, 1.0) as f64;
                    reg_cnt[rid as usize] += 1;
                }
            }
        }
        _ => {}
    }

    let theta = collapse_angle_deg.to_radians();
    let dir_x = theta.cos();
    let dir_y = theta.sin();
    let perp_x = -dir_y;
    let perp_y = dir_x;
    let has_field_data = survival_order == "field" && frame.damage_mask.iter().any(|&v| v > 1e-4);

    // Deterministic per-region base survival score `s_r in [0.0, 0.998)` strictly from `mod_seed`
    let mut reg_scores = vec![0.5f32; n_reg];
    for (rid, r) in rmap.regions.iter().enumerate() {
        let rnd = unit_f32(mix_hash(&[mod_seed, rid as u32, 0x4449_5352]));
        let raw = match survival_order {
            "luminance" => {
                let mean = (reg_accum[rid] / reg_cnt[rid].max(1) as f64) as f32;
                mean * 0.85 + rnd * 0.15
            }
            "edge" => {
                let mean = ((reg_accum[rid] / reg_cnt[rid].max(1) as f64) as f32 * 2.5).clamp(0.0, 1.0);
                mean * 0.85 + rnd * 0.15
            }
            "directional" => {
                let rcx = (r.x0 as f32 + r.w as f32 * 0.5) / w.max(1) as f32 - 0.5;
                let rcy = (r.y0 as f32 + r.h as f32 * 0.5) / h.max(1) as f32 - 0.5;
                let proj = (rcx * dir_x + rcy * dir_y) + 0.5;
                proj.clamp(0.0, 1.0) * 0.86 + rnd * 0.14
            }
            "field" => {
                if has_field_data {
                    let mean = (reg_accum[rid] / reg_cnt[rid].max(1) as f64) as f32;
                    // High damage-field areas disintegrate first; protected areas survive longer
                    (1.0 - mean) * 0.85 + rnd * 0.15
                } else {
                    rnd
                }
            }
            // "random" (default)
            _ => rnd,
        };
        reg_scores[rid] = raw.clamp(0.0, 0.998);
    }

    let is_hybrid = layout == "hybrid";
    let line_w_px = scale_ref_px(line_width_ref, h, ref_h).max(1.0);
    let pt_px = scale_ref_px(point_size_ref, h, ref_h).round().max(1.0) as u32;
    let release_win = (0.12 + persistence_frames * 0.012).clamp(0.08, 0.65);
    let cx = (w.saturating_sub(1)) as f32 * 0.5;
    let cy = (h.saturating_sub(1)) as f32 * 0.5;
    let axis_span = ((w as f32) * dir_x.abs() + (h as f32) * dir_y.abs()).max(1.0);
    let inv_axis_span = 1.0 / axis_span;
    let inv_line_w = 1.0 / line_w_px;
    let rids_ref = &rmap.ids;
    let wu = w as usize;

    // Fast path for complete blackout (`progress >= 1.0` with zero persistence):
    // `surv == 0.0` everywhere and emission block is inactive!
    if progress >= 1.0 && persistence_frames <= 1e-5 {
        let eff_surv = 1.0 - amount;
        let dmg_val = (1.0 - eff_surv).clamp(0.0, 1.0);
        frame.rgba[..n_px]
            .par_chunks_exact_mut(wu)
            .zip(frame.damage_mask[..n_px].par_chunks_exact_mut(wu))
            .zip(frame.region_ids[..n_px].par_chunks_exact_mut(wu))
            .enumerate()
            .for_each(|(y, ((row_rgba, row_dmg), row_rid))| {
                let row_base = y * wu;
                row_rid.copy_from_slice(&rids_ref[row_base..row_base + wu]);
                for x in 0..wu {
                    let orig = row_rgba[x];
                    let orig_a = finite(orig[3], 0.0).clamp(0.0, 1.0);
                    row_rgba[x] = if eff_surv <= 0.0 {
                        match alpha_mode {
                            "transparent" => [0.0, 0.0, 0.0, 0.0],
                            "preserve_alpha" => [0.0, 0.0, 0.0, orig_a],
                            _ => [0.0, 0.0, 0.0, 1.0],
                        }
                    } else {
                        let r = finite(orig[0], 0.0) * eff_surv;
                        let g = finite(orig[1], 0.0) * eff_surv;
                        let b = finite(orig[2], 0.0) * eff_surv;
                        match alpha_mode {
                            "transparent" => [r, g, b, orig_a * eff_surv],
                            "preserve_alpha" => [r, g, b, orig_a],
                            _ => [r, g, b, orig_a + (1.0 - orig_a) * (1.0 - eff_surv)],
                        }
                    };
                    row_dmg[x] = row_dmg[x].max(dmg_val);
                }
            });
        return;
    }

    // Precompute per-region color_t once (eliminates 2M hashes/frame)
    let reg_color_t: Vec<f32> = (0..n_reg)
        .map(|rid| unit_f32(mix_hash(&[mod_seed, rid as u32, 0x434F_4C52])))
        .collect();

    // For exact vertical columns (default 90 deg), precompute Tier-2 line hashes once per column `x`!
    #[derive(Clone, Copy)]
    struct ColLineInfo {
        active: bool,
        seg_center: f32,
        seg_half: f32,
        line_score: f32,
        color_t: f32,
    }
    let vert_col_lines: Option<Vec<ColLineInfo>> =
        if is_hybrid && (collapse_angle_deg - 90.0).abs() <= 1e-4 {
            let lo = line_conv * 0.72;
            let cols = (0..wu)
                .map(|x| {
                    let t_perp = (x as f32 - cx) * perp_x;
                    let col_id = (t_perp * inv_line_w).floor() as i32;
                    let col_h = mix_hash(&[mod_seed, col_id as u32, 0x4C49_4E45]);
                    if unit_f32(col_h) < 0.22 {
                        ColLineInfo {
                            active: true,
                            seg_center: unit_f32(mix_hash(&[col_h, 11])),
                            seg_half: 0.14 + 0.34 * unit_f32(mix_hash(&[col_h, 17])),
                            line_score: lo + (0.92 - lo) * unit_f32(mix_hash(&[col_h, 23])),
                            color_t: unit_f32(mix_hash(&[col_h, 31])),
                        }
                    } else {
                        ColLineInfo {
                            active: false,
                            seg_center: 0.0,
                            seg_half: 0.0,
                            line_score: 0.0,
                            color_t: 0.0,
                        }
                    }
                })
                .collect();
            Some(cols)
        } else {
            None
        };
    let vert_col_ref = vert_col_lines.as_deref();
    let emit_enabled = emission_gain > 1e-6 && (progress < 1.0 || persistence_frames > 1e-5);

    // Mutate `frame.rgba` directly in-place (eliminates 33 MB `orig_rgba` clone!)
    frame.rgba[..n_px]
        .par_chunks_exact_mut(wu)
        .zip(frame.emission[..n_px].par_chunks_exact_mut(wu))
        .zip(frame.signal[..n_px].par_chunks_exact_mut(wu))
        .zip(frame.damage_mask[..n_px].par_chunks_exact_mut(wu))
        .zip(frame.region_ids[..n_px].par_chunks_exact_mut(wu))
        .enumerate()
        .for_each(|(y, ((((row_rgba, row_em), row_sig), row_dmg), row_rid))| {
            let row_base = y * wu;
            let yf = y as f32;
            let ry = yf - cy;
            let gy = (y as u32) / pt_px;
            let s_along_vert = ry * dir_y * inv_axis_span + 0.5;
            row_rid.copy_from_slice(&rids_ref[row_base..row_base + wu]);

            for x in 0..wu {
                let orig = row_rgba[x];
                let rid = row_rid[x];
                let (base_score, mut color_t) = if rid != INVALID_REGION_ID && (rid as usize) < n_reg {
                    (reg_scores[rid as usize], reg_color_t[rid as usize])
                } else {
                    (
                        unit_f32(mix_hash(&[mod_seed, x as u32, y as u32, 0x4446_424B])) * 0.998,
                        unit_f32(mix_hash(&[mod_seed, rid, 0x434F_4C52])),
                    )
                };

                let mut is_line = false;
                let mut is_point = false;
                let mut line_score = 0.0f32;
                let mut point_score = 0.0f32;

                let s_pixel = if is_hybrid {
                    let s_block = base_score * line_conv;

                    if let Some(cols) = vert_col_ref {
                        let ci = cols[x];
                        if ci.active && (s_along_vert - ci.seg_center).abs() <= ci.seg_half {
                            is_line = true;
                            line_score = ci.line_score;
                            color_t = ci.color_t;
                        }
                    } else {
                        let rx = x as f32 - cx;
                        let t_perp = rx * perp_x + ry * perp_y;
                        let s_along = (rx * dir_x + ry * dir_y) * inv_axis_span + 0.5;
                        let col_id = (t_perp * inv_line_w).floor() as i32;
                        let col_h = mix_hash(&[mod_seed, col_id as u32, 0x4C49_4E45]);
                        if unit_f32(col_h) < 0.22 {
                            let seg_center = unit_f32(mix_hash(&[col_h, 11]));
                            let seg_half = 0.14 + 0.34 * unit_f32(mix_hash(&[col_h, 17]));
                            if (s_along - seg_center).abs() <= seg_half {
                                is_line = true;
                                let lo = line_conv * 0.72;
                                line_score = lo + (0.92 - lo) * unit_f32(mix_hash(&[col_h, 23]));
                                color_t = unit_f32(mix_hash(&[col_h, 31]));
                            }
                        }
                    }

                    let gx = (x as u32) / pt_px;
                    let pt_h = mix_hash(&[mod_seed, gx, gy, 0x504F_494E]);
                    if unit_f32(pt_h) < 0.045 {
                        is_point = true;
                        point_score = 0.85 + 0.148 * unit_f32(mix_hash(&[pt_h, 7]));
                        color_t = unit_f32(mix_hash(&[pt_h, 13]));
                    }

                    s_block.max(line_score).max(point_score)
                } else {
                    base_score
                };

                // Strictly monotonic source survival (`GLT-030`)
                let surv = eval_monotonic_survival(s_pixel, progress, softness);
                let eff_surv = 1.0 - (1.0 - surv) * amount;
                let orig_a = finite(orig[3], 0.0).clamp(0.0, 1.0);

                row_rgba[x] = if eff_surv <= 0.0 {
                    match alpha_mode {
                        "transparent" => [0.0, 0.0, 0.0, 0.0],
                        "preserve_alpha" => [0.0, 0.0, 0.0, orig_a],
                        _ => [0.0, 0.0, 0.0, 1.0],
                    }
                } else if eff_surv >= 1.0 {
                    orig
                } else {
                    let r = finite(orig[0], 0.0) * eff_surv;
                    let g = finite(orig[1], 0.0) * eff_surv;
                    let b = finite(orig[2], 0.0) * eff_surv;
                    match alpha_mode {
                        "transparent" => [r, g, b, orig_a * eff_surv],
                        "preserve_alpha" => [r, g, b, orig_a],
                        _ => [r, g, b, orig_a + (1.0 - orig_a) * (1.0 - eff_surv)],
                    }
                };

                if emit_enabled {
                    let mut emit_env = 0.0f32;
                    if is_hybrid {
                        if is_line && progress >= line_conv * 0.45 {
                            if progress <= line_score {
                                let ramp = ((progress - line_conv * 0.45) / (line_conv * 0.35).max(0.05)).clamp(0.0, 1.0);
                                emit_env = emit_env.max(ramp);
                            } else {
                                let dt = progress - line_score;
                                if dt < release_win {
                                    let rel = 1.0 - dt / release_win;
                                    emit_env = emit_env.max(rel * rel);
                                }
                            }
                        }
                        if is_point && progress >= line_conv * 0.72 {
                            if progress <= point_score {
                                let ramp = ((progress - line_conv * 0.72) / 0.18).clamp(0.0, 1.0);
                                emit_env = emit_env.max(ramp * 1.15);
                            } else {
                                let dt = progress - point_score;
                                let pt_rel = (release_win * 0.5).max(0.06);
                                if dt < pt_rel {
                                    let rel = 1.0 - dt / pt_rel;
                                    emit_env = emit_env.max(rel * rel);
                                }
                            }
                        }
                    } else if progress > s_pixel && (progress - s_pixel) < release_win {
                        let rel = 1.0 - (progress - s_pixel) / release_win;
                        emit_env = emit_env.max(rel * rel * 0.75);
                    }

                    if emit_env > 1e-5 {
                        let pal_rgb = sample_palette_linear(&palette, color_t);
                        let src_rgb = unpremul_rgb(orig);
                        let src_mix = (source_color_mix * (1.0 - progress * 0.75)).clamp(0.0, 1.0);
                        let col = [
                            pal_rgb[0] * (1.0 - src_mix) + src_rgb[0] * src_mix,
                            pal_rgb[1] * (1.0 - src_mix) + src_rgb[1] * src_mix,
                            pal_rgb[2] * (1.0 - src_mix) + src_rgb[2] * src_mix,
                        ];
                        let scale = emission_gain * emit_env * amount;
                        row_em[x][0] += (col[0] * scale).max(0.0);
                        row_em[x][1] += (col[1] * scale).max(0.0);
                        row_em[x][2] += (col[2] * scale).max(0.0);
                        row_sig[x][0] = row_sig[x][0].max((col[0] * scale).max(0.0));
                        row_sig[x][1] = row_sig[x][1].max((col[1] * scale).max(0.0));
                        row_sig[x][2] = row_sig[x][2].max((col[2] * scale).max(0.0));
                    }
                }

                row_dmg[x] = row_dmg[x].max((1.0 - eff_surv).clamp(0.0, 1.0));
            }
        });
}

/// Low-coverage sparse independent Residual Signal Bursts on black or transparent input
/// (`G-010`, §10.4, `GLT-032`).
///
/// - When `quiet_mode == "true"` and `!event_active`, emits EXACT zero (`GLT-032`).
/// - Generates crisp short H/V fragments, thin vertical streaks, and tiny clustered micro-blocks
///   directly into `frame.emission` and `frame.signal` without disturbing background alpha!
pub fn apply_residual(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    clock_f: i64,
    ref_h: u32,
    event_active: bool,
) {
    let w = frame.width;
    let h = frame.height;
    let n_px = (w as usize).saturating_mul(h as usize);
    if w == 0 || h == 0 || frame.rgba.len() < n_px {
        return;
    }

    let quiet_str = module.str_param("quiet_mode", "true");
    let quiet_mode = matches!(quiet_str, "true" | "1" | "on" | "yes" | "quiet");
    // Strict quiet gate: zero independent energy outside active events (`GLT-032`)
    if quiet_mode && !event_active {
        return;
    }

    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    let hdr_gain = module.param("hdr_gain", 0.30).clamp(0.0, 16.0);
    let coverage = module.param("coverage", 0.01).clamp(0.0, 1.0);
    let count = module.param("count", 12.0).round().clamp(0.0, 2048.0) as u32;
    if amount <= 1e-6 || hdr_gain <= 1e-6 || coverage <= 1e-6 || count == 0 {
        return;
    }

    let burst_dur = module.param("burst_duration", 2.0).round().clamp(1.0, 30.0) as i64;
    let quiet_int = module.param("quiet_interval", 6.0).round().clamp(0.0, 120.0) as i64;
    let decay = module.param("decay", 0.45).clamp(0.0, 0.95);
    let cluster_strength = module.param("cluster_strength", 0.40).clamp(0.0, 1.0);
    let hv_mix = module.param("hv_mix", 0.50).clamp(0.0, 1.0);

    let min_len = scale_ref_px(module.param("min_length", 2.0).clamp(1.0, 1024.0), h, ref_h).max(1.0);
    let max_len = scale_ref_px(module.param("max_length", 60.0).clamp(1.0, 1024.0), h, ref_h).max(min_len);
    let min_thick = scale_ref_px(module.param("min_thick", 1.0).clamp(1.0, 64.0), h, ref_h).max(1.0);
    let max_thick = scale_ref_px(module.param("max_thick", 3.0).clamp(1.0, 64.0), h, ref_h).max(min_thick);

    let period = (burst_dur + quiet_int).max(1);
    let slot_idx = floor_div(clock_f, period);
    let slot_phase = euclid_mod(clock_f, period);

    let (burst_id, env) = if event_active {
        let local_age = euclid_mod(clock_f, burst_dur) as f32;
        let bid = mix_hash(&[mod_seed, epoch, 0x5245_5342]);
        (bid, (1.0 - decay).powf(local_age))
    } else {
        // Non-quiet manual/continuous mode still honors quiet_interval silence windows
        if slot_phase >= burst_dur {
            return;
        }
        let bid = mix_hash(&[mod_seed, slot_idx as u32, 0x5245_5349]);
        (bid, (1.0 - decay).powf(slot_phase as f32))
    };

    if env <= 1e-5 {
        return;
    }

    let palette = resolve_palette(module, &["#2738CD", "#6145FF", "#E336EB", "#24DDEB"]);

    // 3 seeded spatial cluster centers for cohesive sparse burst placement
    let mut centers = [(0.5f32, 0.5f32); 3];
    for (ci, slot) in centers.iter_mut().enumerate() {
        *slot = (
            unit_f32(mix_hash(&[burst_id, ci as u32, 101])),
            unit_f32(mix_hash(&[burst_id, ci as u32, 107])),
        );
    }

    let max_area_px = ((n_px as f64) * (coverage as f64)).ceil().max(1.0) as usize;
    let mut drawn_area = 0usize;
    let min_dim = w.min(h).max(1) as f32;
    let wi = w as usize;

    for i in 0..count {
        if drawn_area >= max_area_px {
            break;
        }
        let iseed = mix_hash(&[burst_id, i, 0x5250_5249]);

        // Anchor position with cluster pull
        let rx = unit_f32(mix_hash(&[iseed, 1])) * w as f32;
        let ry = unit_f32(mix_hash(&[iseed, 2])) * h as f32;
        let c_idx = (mix_hash(&[iseed, 3]) as usize) % centers.len();
        let ccx = centers[c_idx].0 * w as f32 + signed_f32(mix_hash(&[iseed, 4])) * min_dim * 0.14;
        let ccy = centers[c_idx].1 * h as f32 + signed_f32(mix_hash(&[iseed, 5])) * min_dim * 0.14;
        let cx_p = (rx * (1.0 - cluster_strength) + ccx * cluster_strength).clamp(0.0, (w - 1) as f32);
        let cy_p = (ry * (1.0 - cluster_strength) + ccy * cluster_strength).clamp(0.0, (h - 1) as f32);

        // Archetype selection: ~45% crisp H/V fragment, ~30% thin vertical streak, ~25% micro-block
        let kind_u = unit_f32(mix_hash(&[iseed, 9]));
        let (pw, ph, is_streak): (u32, u32, bool) = if kind_u < 0.45 {
            let len = (min_len + (max_len - min_len) * unit_f32(mix_hash(&[iseed, 11]))).round().max(1.0) as u32;
            let thk = (min_thick + (max_thick - min_thick) * unit_f32(mix_hash(&[iseed, 13]))).round().max(1.0) as u32;
            let vertical = unit_f32(mix_hash(&[iseed, 15])) < hv_mix;
            if vertical { (thk, len, false) } else { (len, thk, false) }
        } else if kind_u < 0.75 {
            // Thin vertical streak
            let streak_len = (min_len + (max_len - min_len) * (0.4 + 0.9 * unit_f32(mix_hash(&[iseed, 17]))))
                .round()
                .max(1.0) as u32;
            let streak_w = min_thick.round().clamp(1.0, 2.0) as u32;
            (streak_w, streak_len, true)
        } else {
            // Tiny clustered micro-block
            let bw = (min_thick + (max_thick - min_thick) * unit_f32(mix_hash(&[iseed, 19])) * 1.5)
                .round()
                .max(1.0) as u32;
            let bh = (min_thick + (max_thick - min_thick) * unit_f32(mix_hash(&[iseed, 21])) * 1.5)
                .round()
                .max(1.0) as u32;
            (bw, bh, false)
        };

        let x0 = (cx_p - pw as f32 * 0.5).floor().max(0.0) as u32;
        let y0 = (cy_p - ph as f32 * 0.5).floor().max(0.0) as u32;
        let x1 = (x0.saturating_add(pw)).min(w);
        let y1 = (y0.saturating_add(ph)).min(h);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }

        let pal_t = unit_f32(mix_hash(&[iseed, 29]));
        let rgb = sample_palette_linear(&palette, pal_t);
        let item_gain = hdr_gain * amount * env * (0.45 + 0.55 * unit_f32(mix_hash(&[iseed, 31])));
        let span_y = (y1 - y0).max(1) as f32;

        for y in y0..y1 {
            let taper = if is_streak && (y1 - y0) > 2 {
                let u = ((y - y0) as f32 + 0.5) / span_y;
                let edge_t = (1.0 - (u * 2.0 - 1.0).abs()).clamp(0.0, 1.0);
                0.35 + 0.65 * edge_t
            } else {
                1.0
            };
            let g = item_gain * taper;
            let er = (rgb[0] * g).max(0.0);
            let eg = (rgb[1] * g).max(0.0);
            let eb = (rgb[2] * g).max(0.0);
            let row = (y as usize) * wi;
            for x in x0..x1 {
                let idx = row + x as usize;
                frame.emission[idx][0] += er;
                frame.emission[idx][1] += eg;
                frame.emission[idx][2] += eb;
                frame.signal[idx][0] = frame.signal[idx][0].max(er);
                frame.signal[idx][1] = frame.signal[idx][1].max(eg);
                frame.signal[idx][2] = frame.signal[idx][2].max(eb);
                frame.damage_mask[idx] = frame.damage_mask[idx].max((env * amount).clamp(0.0, 1.0));
                drawn_area += 1;
                if drawn_area >= max_area_px {
                    break;
                }
            }
            if drawn_area >= max_area_px {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glitch::settings::GlitchModuleKind;

    #[test]
    fn glt_031_source_gate_exact_blackout_and_identity() {
        let src = vec![[0.6, 0.4, 0.2, 0.8]; 6];
        let mut f = GlitchFrame::with_rgba(3, 2, src.clone());
        f.emission = vec![[0.0, 2.0, 2.5]; 6];
        f.signal = vec![[0.1, 1.0, 1.2]; 6];

        // visibility == 1.0 -> exact identity
        let mut m = GlitchModuleInstance::new("sg", GlitchModuleKind::SourceGate);
        apply_source_gate(&mut f, &m);
        assert_eq!(f.rgba, src);
        assert_eq!(f.emission[0], [0.0, 2.0, 2.5]);

        // visibility == 0.0 opaque_black -> exact [0, 0, 0, 1], independent emission preserved!
        m.params.insert("visibility".into(), 0.0);
        m.string_params.insert("blackout_mode".into(), "opaque_black".into());
        apply_source_gate(&mut f, &m);
        assert!(f.rgba.iter().all(|&p| p == [0.0, 0.0, 0.0, 1.0]));
        assert_eq!(f.emission[0], [0.0, 2.0, 2.5]);

        // transparent mode -> exact [0, 0, 0, 0]
        let mut f2 = GlitchFrame::with_rgba(3, 2, src.clone());
        m.string_params.insert("blackout_mode".into(), "transparent".into());
        apply_source_gate(&mut f2, &m);
        assert!(f2.rgba.iter().all(|&p| p == [0.0, 0.0, 0.0, 0.0]));

        // blackout_all hard-zeros rgba + emission + signal
        m.params.insert("blackout_all".into(), 1.0);
        m.string_params.insert("blackout_mode".into(), "opaque_black".into());
        apply_source_gate(&mut f, &m);
        assert!(f.rgba.iter().all(|&p| p == [0.0, 0.0, 0.0, 1.0]));
        assert!(f.emission.iter().all(|&e| e == [0.0, 0.0, 0.0]));
        assert!(f.signal.iter().all(|&s| s == [0.0, 0.0, 0.0]));
    }

    #[test]
    fn glt_030_disintegrate_monotonic_and_exact_endpoints() {
        let orig_rgba = vec![[0.7, 0.5, 0.3, 1.0]; 32 * 24];
        let orig = GlitchFrame::with_rgba(32, 24, orig_rgba.clone());
        let mut m = GlitchModuleInstance::new("dis", GlitchModuleKind::Disintegrate);
        m.string_params.insert("layout".into(), "hybrid".into());
        m.string_params.insert("alpha_mode".into(), "opaque_black".into());

        // progress == 0.0 -> exact identity
        let mut f0 = orig.clone();
        m.params.insert("progress".into(), 0.0);
        apply_disintegrate(&mut f0, &m, 777, 0, 1080);
        assert_eq!(f0.rgba, orig_rgba);

        // Monotonic source luminance removal across increasing progress even when epoch varies!
        let mut prev_r: Vec<f32> = orig_rgba.iter().map(|p| p[0]).collect();
        for (step, &p) in [0.15f32, 0.35, 0.55, 0.78, 0.92, 1.0].iter().enumerate() {
            let mut fk = orig.clone();
            m.params.insert("progress".into(), p);
            apply_disintegrate(&mut fk, &m, 777, step as u32 * 13, 1080);
            for (i, px) in fk.rgba.iter().enumerate() {
                assert!(
                    px[0] <= prev_r[i] + 1e-6,
                    "non-monotonic pixel {} at progress {}: {} > {}",
                    i,
                    p,
                    px[0],
                    prev_r[i]
                );
                prev_r[i] = px[0];
            }
        }

        // progress == 1.0 -> 100% source removed to exact [0, 0, 0, 1]
        let mut f1 = orig.clone();
        m.params.insert("progress".into(), 1.0);
        apply_disintegrate(&mut f1, &m, 777, 99, 1080);
        assert!(f1.rgba.iter().all(|&p| p == [0.0, 0.0, 0.0, 1.0]));
    }

    #[test]
    fn glt_032_residual_quiet_and_sparse_bursts() {
        let black = vec![[0.0, 0.0, 0.0, 1.0]; 64 * 48];
        let mut f_quiet = GlitchFrame::with_rgba(64, 48, black.clone());
        let m = GlitchModuleInstance::new("res", GlitchModuleKind::Residual);

        // quiet_mode == "true" and event_active == false -> EXACT zero emission
        apply_residual(&mut f_quiet, &m, 99, 0, 10, 1080, false);
        assert!(f_quiet.emission.iter().all(|&e| e == [0.0, 0.0, 0.0]));
        assert_eq!(f_quiet.rgba, black);

        // event_active == true -> sparse nonzero emission while black background alpha untouched
        let mut f_act = GlitchFrame::with_rgba(64, 48, black.clone());
        apply_residual(&mut f_act, &m, 99, 1, 10, 1080, true);
        let lit = f_act
            .emission
            .iter()
            .filter(|e| e[0] > 0.0 || e[1] > 0.0 || e[2] > 0.0)
            .count();
        assert!(lit > 0 && lit <= 64 * 48 / 50 + 64);
        assert_eq!(f_act.rgba, black);
    }
}
