// SPDX-License-Identifier: GPL-3.0-or-later
//! Raster Addressing, Synchronization Failure & Virtual Display Failure (`G-022`, §12, `GLT-037`).
//!
//! - `apply_raster_damage`: Exact integer line addressing, scanline repeat, raster skip,
//!   vertical roll, correlated H-sync loss (`dx = A*noise1D + B*sin + jump`), pixel jump,
//!   subpixel clock jitter, exact integer row-parity interlace (`top_first` / `bottom_first`),
//!   exact-identity Rec.709 chroma phase rotation, luma-neutral crosstalk, zero-DC directional
//!   oscillatory edge ringing overshoot, and scanline dropouts.
//! - `apply_display_failure`: Scene-linear virtual rescan adapting `modular::fx_virtual_rescan`,
//!   stationary output-screen-space aperture/slot/shadow phosphor masks, rolling shutter,
//!   barrel curvature, Broken LCD column address repeat & independent RGB column mute,
//!   display gain, and jitter.

use rayon::prelude::*;

use super::{
    mix_hash, parse_edge, parse_filter, resolve_coord, sample_rgba_f32, scale_ref_px, signed_f32,
    unit_f32, EdgePolicy, GlitchFrame, GlitchModuleInstance, SampleFilter,
};

const KR: f32 = 0.2126;
const KG: f32 = 0.7152;
const KB: f32 = 0.0722;

#[inline]
fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

#[inline]
fn rgb_to_ycbcr(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let y = KR * r + KG * g + KB * b;
    let cb = (b - y) / (2.0 * (1.0 - KB));
    let cr = (r - y) / (2.0 * (1.0 - KR));
    (y, cb, cr)
}

#[inline]
fn ycbcr_to_rgb(y: f32, cb: f32, cr: f32) -> (f32, f32, f32) {
    let r = y + 2.0 * (1.0 - KR) * cr;
    let b = y + 2.0 * (1.0 - KB) * cb;
    let g = (y - KR * r - KB * b) / KG;
    (r, g, b)
}

/// Smooth 1-D value noise in `[-1.0, 1.0]` across scanline `y` at knot spacing `scale`.
#[inline]
fn noise1d_row(y: u32, scale: f32, seed: u32, epoch: u32) -> f32 {
    let s = scale.max(1.0);
    let pos = y as f32 / s;
    let i0 = pos.floor() as u32;
    let i1 = i0.wrapping_add(1);
    let frac = pos - pos.floor();
    let t = frac * frac * (3.0 - 2.0 * frac);
    let n0 = signed_f32(mix_hash(&[seed, epoch, i0, 0x4E31_4430]));
    let n1 = signed_f32(mix_hash(&[seed, epoch, i1, 0x4E31_4430]));
    n0 + (n1 - n0) * t
}

/// Apply raster addressing, synchronization loss, interlace parity, chroma phase, crosstalk,
/// directional oscillatory ringing, and scanline dropout (`G-022`, §12, `GLT-037`).
pub fn apply_raster_damage(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    clock_f: i64,
    ref_h: u32,
) {
    let w = frame.width;
    let h = frame.height;
    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    if w == 0 || h == 0 || amount <= 1e-6 {
        return;
    }

    let size_units = module.str_param("size_units", "reference_px");
    let px_scale = if size_units == "px" {
        1.0
    } else {
        scale_ref_px(1.0, h, ref_h)
    };

    let field_order = module.str_param("field_order", "top_first");
    let filter = parse_filter(module.str_param("sampling", "nearest"));
    let edge = parse_edge(module.str_param("edge_mode", "clamp"));

    let line_offset = module.param("line_offset", 0.0);
    let line_jitter = module.param("line_jitter", 0.0);
    let pixel_jump = module.param("pixel_jump", 0.0);
    let scanline_repeat = module.param("scanline_repeat", 0.0).max(0.0);
    let raster_skip = module.param("raster_skip", 0.0).max(0.0);
    let vertical_roll = module.param("vertical_roll", 0.0);
    let hsync_amp = module.param("hsync_amp", 8.0);
    let hsync_freq = module.param("hsync_freq", 4.0);
    let hsync_tear = module.param("hsync_tear", 0.20).clamp(0.0, 1.0);
    let clock_jitter = module.param("clock_jitter", 0.0);
    let chroma_phase_deg = module.param("chroma_phase_deg", 0.0);
    let crosstalk = module.param("crosstalk", 0.0).clamp(-1.0, 1.0);
    let ringing = module.param("ringing", 0.0).clamp(0.0, 4.0);
    let ringing_freq = module.param("ringing_freq", 0.35).clamp(0.05, 0.50);
    let dropout_cov = module.param("dropout_cov", 0.0).clamp(0.0, 1.0);
    let interlace_enable = module.param("interlace_enable", 0.0) >= 0.5;
    let interlace_offset = module.param("interlace_offset", 0.0);
    let interlace_x_offset = module.param("interlace_x_offset", 0.0);

    let interlace_active =
        interlace_enable && (interlace_offset.abs() > 1e-6 || interlace_x_offset.abs() > 1e-6);

    // Exact neutral identity bypass — zero pedestal, zero rounding drift!
    if line_offset.abs() <= 1e-6
        && line_jitter.abs() <= 1e-6
        && pixel_jump.abs() <= 1e-6
        && scanline_repeat <= 1e-6
        && raster_skip <= 1e-6
        && vertical_roll.abs() <= 1e-6
        && hsync_amp.abs() <= 1e-6
        && clock_jitter.abs() <= 1e-6
        && chroma_phase_deg.abs() <= 1e-6
        && crosstalk.abs() <= 1e-6
        && ringing <= 1e-6
        && dropout_cov <= 1e-6
        && !interlace_active
    {
        return;
    }

    let orig = frame.rgba.clone();
    let wi = w as usize;
    let h_f = h.max(1) as f32;

    let hsync_amp_px = hsync_amp * px_scale;
    let line_jitter_px = line_jitter * px_scale;
    let pixel_jump_px = pixel_jump * px_scale;
    let clock_jitter_px = clock_jitter * px_scale;
    let noise_scale = (h_f / 24.0).max(2.0);
    let tear_band_h = (h / 12).max(2);
    let hsync_phase = (clock_f as f32) * 0.05;

    let roll_rows: i32 = if vertical_roll.abs() <= 1e-6 {
        0
    } else if vertical_roll.abs() <= 1.0 {
        (vertical_roll * h_f).round() as i32
    } else {
        vertical_roll.round() as i32
    };
    let line_off_i = line_offset.round() as i32;
    let interlace_dy_i = interlace_offset.round() as i32;
    let interlace_dx_f = interlace_x_offset * px_scale;

    let chroma_rad = chroma_phase_deg.to_radians();
    let (cos_c, sin_c) = (chroma_rad.cos(), chroma_rad.sin());
    let has_chroma = chroma_phase_deg.abs() > 1e-6;
    let has_xtalk = crosstalk.abs() > 1e-6;
    let has_ring = ringing > 1e-6;

    // Precompute causal damped oscillatory ringing kernel (8 taps, finite support)
    // Convolved with horizontal first difference so DC/flat response is EXACTLY zero!
    const RING_TAPS: usize = 8;
    let mut ring_weights = [0.0f32; RING_TAPS];
    if has_ring {
        for (m, slot) in ring_weights.iter_mut().enumerate() {
            let mf = m as f32;
            *slot = (-0.45 * mf).exp() * (std::f32::consts::TAU * ringing_freq * mf).cos();
        }
    }

    let seg_w = (w / 12).clamp(4, 64);
    let drop_seg_w = (w / 16).clamp(4, 96);

    // Process scanlines directly in-place in parallel (eliminates per-row Vec allocations & serial copy-back!)
    frame
        .rgba
        .par_chunks_exact_mut(wi)
        .zip(frame.displacement.par_chunks_exact_mut(wi))
        .zip(frame.damage_mask.par_chunks_exact_mut(wi))
        .enumerate()
        .for_each(|(y_us, ((row_rgba, row_disp), row_dmg))| {
            let y = y_us as u32;

            // --- 1. Exact Integer Row Addressing (repeat, skip, offset, roll, jitter, interlace parity) ---
            let mut iy = y as i32;

            if scanline_repeat > 1e-6 {
                if scanline_repeat >= 1.5 {
                    let rep = scanline_repeat.round().clamp(2.0, h_f.max(2.0)) as i32;
                    iy = (iy / rep) * rep;
                } else {
                    let band = y / 4;
                    if unit_f32(mix_hash(&[mod_seed, epoch, band, 0x5245_5054])) < scanline_repeat {
                        iy = (band * 4) as i32;
                    }
                }
            }

            if raster_skip > 1e-6 {
                if raster_skip >= 1.0 {
                    let skip_n = raster_skip.round() as i32;
                    let group_h = 8i32;
                    iy += (iy / group_h) * skip_n;
                } else {
                    let band = y / 4;
                    if unit_f32(mix_hash(&[mod_seed, epoch, band, 0x534B_4950])) < raster_skip {
                        iy += 2;
                    }
                }
            }

            iy += line_off_i + roll_rows;

            if line_jitter_px.abs() > 1e-6 {
                let lj = (signed_f32(mix_hash(&[mod_seed, epoch, y, 0x4C4A_4954])) * line_jitter_px)
                    .round() as i32;
                iy += lj;
            }

            // Exact integer output line parity interlace (never depends on buffer memory orientation! `GLT-037`)
            let mut row_interlace_dx = 0.0f32;
            if interlace_active {
                let is_even = (y & 1) == 0;
                let is_secondary = match field_order {
                    "bottom_first" => is_even,
                    _ => !is_even,
                };
                if is_secondary {
                    iy += interlace_dy_i;
                    row_interlace_dx = interlace_dx_f;
                }
            }

            let resolved_y = resolve_coord(iy, h, edge);
            let dy_actual = iy as f32 - y as f32;

            // --- 2. Correlated Horizontal Sync Loss: dx(y,t) = A*noise1D + B*sin + jump ---
            let dx_hsync = if hsync_amp_px.abs() > 1e-6 {
                let n1d = noise1d_row(y, noise_scale, mod_seed, epoch);
                let sin_v = (std::f32::consts::TAU * (hsync_freq * (y as f32 / h_f) + hsync_phase))
                    .sin();
                let band = y / tear_band_h;
                let jump = if hsync_tear > 1e-6
                    && unit_f32(mix_hash(&[mod_seed, epoch, band, 0x5445_4152])) < hsync_tear
                {
                    signed_f32(mix_hash(&[mod_seed, epoch, band, 0x4A55_4D50])) * hsync_amp_px * 1.35
                } else {
                    0.0
                };
                hsync_amp_px * (0.35 * n1d + 0.65 * sin_v) + jump
            } else {
                0.0
            };

            let row_dropout_hit = dropout_cov > 1e-6
                && unit_f32(mix_hash(&[mod_seed, epoch, y, 0x4452_4F50])) < (dropout_cov * 1.4).min(1.0);

            let use_filter = if clock_jitter_px.abs() > 1e-6 {
                SampleFilter::Linear
            } else {
                filter
            };

            if has_ring && wi > 1 {
                // Sample spatial row into scratch buffer when causal ringing needs neighbor taps
                let mut sampled = vec![[0.0f32; 4]; wi];
                let mut row_dx = vec![0.0f32; wi];
                for x in 0..wi {
                    let mut dx = dx_hsync + row_interlace_dx;
                    if pixel_jump_px.abs() > 1e-6 {
                        let seg = (x as u32) / seg_w;
                        if unit_f32(mix_hash(&[mod_seed, epoch, y, seg, 0x504A_4D50])) < 0.35 {
                            dx += signed_f32(mix_hash(&[mod_seed, epoch, y, seg, 0x504A_5641]))
                                * pixel_jump_px;
                        }
                    }
                    if clock_jitter_px.abs() > 1e-6 {
                        let cj =
                            signed_f32(mix_hash(&[mod_seed, epoch, (x as u32) / 2, y, 0x434C_4B4A]))
                                * clock_jitter_px;
                        dx += cj;
                    }
                    row_dx[x] = dx;
                    row_disp[x][0] += dx * amount;
                    row_disp[x][1] += dy_actual * amount;
                    sampled[x] = match resolved_y {
                        None => [0.0f32; 4],
                        Some(uy) => {
                            if dx.abs() <= 1e-6 {
                                orig[(uy as usize) * wi + x]
                            } else {
                                sample_rgba_f32(&orig, w, h, x as f32 + dx, uy as f32, use_filter, edge)
                            }
                        }
                    };
                }

                let mut diffs = vec![[0.0f32; 3]; wi];
                for x in 1..wi {
                    diffs[x] = [
                        sampled[x][0] - sampled[x - 1][0],
                        sampled[x][1] - sampled[x - 1][1],
                        sampled[x][2] - sampled[x - 1][2],
                    ];
                }
                let scale_r = ringing * 0.45;
                for x in 0..wi {
                    let mut osc = [0.0f32; 3];
                    for (m, &wt) in ring_weights.iter().enumerate() {
                        if x >= m {
                            let d = diffs[x - m];
                            osc[0] += d[0] * wt;
                            osc[1] += d[1] * wt;
                            osc[2] += d[2] * wt;
                        }
                    }
                    let mut px = [
                        sampled[x][0] + osc[0] * scale_r,
                        sampled[x][1] + osc[1] * scale_r,
                        sampled[x][2] + osc[2] * scale_r,
                        sampled[x][3],
                    ];
                    if has_chroma {
                        let (yv, cb, cr) = rgb_to_ycbcr(px[0], px[1], px[2]);
                        let cb2 = cb * cos_c - cr * sin_c;
                        let cr2 = cb * sin_c + cr * cos_c;
                        let (r2, g2, b2) = ycbcr_to_rgb(yv, cb2, cr2);
                        px[0] = r2;
                        px[1] = g2;
                        px[2] = b2;
                    }
                    if has_xtalk {
                        let k = crosstalk * 0.35;
                        let (r, g, b) = (px[0], px[1], px[2]);
                        px[0] = r + k * (g - b);
                        px[1] = g + k * (b - r);
                        px[2] = b + k * (r - g);
                    }
                    let mut dropped = false;
                    if row_dropout_hit {
                        let seg = (x as u32) / drop_seg_w;
                        if unit_f32(mix_hash(&[mod_seed, epoch, y, seg, 0x4452_5347])) < dropout_cov
                        {
                            px[0] = 0.0;
                            px[1] = 0.0;
                            px[2] = 0.0;
                            dropped = true;
                        }
                    }
                    let o = orig[y_us * wi + x];
                    let r_out = finite_or(px[0], o[0]).max(0.0);
                    let g_out = finite_or(px[1], o[1]).max(0.0);
                    let b_out = finite_or(px[2], o[2]).max(0.0);
                    let a_out = finite_or(px[3], o[3]).clamp(0.0, 1.0);
                    row_rgba[x] = [
                        o[0] + (r_out - o[0]) * amount,
                        o[1] + (g_out - o[1]) * amount,
                        o[2] + (b_out - o[2]) * amount,
                        o[3] + (a_out - o[3]) * amount,
                    ];
                    let changed = dropped
                        || row_dx[x].abs() > 1e-4
                        || dy_actual.abs() > 1e-4
                        || has_chroma
                        || has_xtalk
                        || ((r_out - sampled[x][0]).abs()
                            + (g_out - sampled[x][1]).abs()
                            + (b_out - sampled[x][2]).abs())
                            > 1e-4;
                    if changed {
                        row_dmg[x] = row_dmg[x].max(amount);
                    }
                }
            } else {
                // Zero-allocation single-pass fast path when ringing is disabled!
                for x in 0..wi {
                    let mut dx = dx_hsync + row_interlace_dx;
                    if pixel_jump_px.abs() > 1e-6 {
                        let seg = (x as u32) / seg_w;
                        if unit_f32(mix_hash(&[mod_seed, epoch, y, seg, 0x504A_4D50])) < 0.35 {
                            dx += signed_f32(mix_hash(&[mod_seed, epoch, y, seg, 0x504A_5641]))
                                * pixel_jump_px;
                        }
                    }
                    if clock_jitter_px.abs() > 1e-6 {
                        let cj =
                            signed_f32(mix_hash(&[mod_seed, epoch, (x as u32) / 2, y, 0x434C_4B4A]))
                                * clock_jitter_px;
                        dx += cj;
                    }
                    row_disp[x][0] += dx * amount;
                    row_disp[x][1] += dy_actual * amount;
                    let mut px = match resolved_y {
                        None => [0.0f32; 4],
                        Some(uy) => {
                            if dx.abs() <= 1e-6 {
                                orig[(uy as usize) * wi + x]
                            } else {
                                sample_rgba_f32(&orig, w, h, x as f32 + dx, uy as f32, use_filter, edge)
                            }
                        }
                    };
                    if has_chroma {
                        let (yv, cb, cr) = rgb_to_ycbcr(px[0], px[1], px[2]);
                        let cb2 = cb * cos_c - cr * sin_c;
                        let cr2 = cb * sin_c + cr * cos_c;
                        let (r2, g2, b2) = ycbcr_to_rgb(yv, cb2, cr2);
                        px[0] = r2;
                        px[1] = g2;
                        px[2] = b2;
                    }
                    if has_xtalk {
                        let k = crosstalk * 0.35;
                        let (r, g, b) = (px[0], px[1], px[2]);
                        px[0] = r + k * (g - b);
                        px[1] = g + k * (b - r);
                        px[2] = b + k * (r - g);
                    }
                    let mut dropped = false;
                    if row_dropout_hit {
                        let seg = (x as u32) / drop_seg_w;
                        if unit_f32(mix_hash(&[mod_seed, epoch, y, seg, 0x4452_5347])) < dropout_cov
                        {
                            px[0] = 0.0;
                            px[1] = 0.0;
                            px[2] = 0.0;
                            dropped = true;
                        }
                    }
                    let o = orig[y_us * wi + x];
                    let r_out = finite_or(px[0], o[0]).max(0.0);
                    let g_out = finite_or(px[1], o[1]).max(0.0);
                    let b_out = finite_or(px[2], o[2]).max(0.0);
                    let a_out = finite_or(px[3], o[3]).clamp(0.0, 1.0);
                    row_rgba[x] = [
                        o[0] + (r_out - o[0]) * amount,
                        o[1] + (g_out - o[1]) * amount,
                        o[2] + (b_out - o[2]) * amount,
                        o[3] + (a_out - o[3]) * amount,
                    ];
                    let changed = dropped
                        || dx.abs() > 1e-4
                        || dy_actual.abs() > 1e-4
                        || has_chroma
                        || has_xtalk;
                    if changed {
                        row_dmg[x] = row_dmg[x].max(amount);
                    }
                }
            }
        });
}

/// Apply Virtual Display Failure: scene-linear virtual rescan (adapting `modular::fx_virtual_rescan`),
/// stationary screen-space aperture/slot/shadow mask, rolling shutter, curvature, Broken LCD column
/// address repeat & independent RGB column mute, display gain, and jitter (`G-022`, §12).
pub fn apply_display_failure(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    clock_f: i64,
    ref_h: u32,
) {
    let w = frame.width;
    let h = frame.height;
    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    if w == 0 || h == 0 || amount <= 1e-6 {
        return;
    }

    let mask_type = module.str_param("mask_type", "aperture");
    let edge = parse_edge(module.str_param("edge_mode", "clamp"));

    let grid_pitch = module.param("grid_pitch", 3.0).clamp(1.0, 32.0);
    let mask_depth = module.param("mask_depth", 0.35).clamp(0.0, 1.0);
    let rolling_shutter = module.param("rolling_shutter", 0.0).clamp(-1.0, 1.0);
    let curvature = module.param("curvature", 0.0).clamp(0.0, 1.0);
    let column_repeat_cov = module.param("column_repeat_cov", 0.0).clamp(0.0, 1.0);
    let column_width = module.param("column_width", 2.0).round().clamp(1.0, 64.0) as u32;
    let rgb_col_mute = module.param("rgb_col_mute", 0.0).clamp(0.0, 1.0);
    let display_gain = module.param("display_gain", 1.0).clamp(0.0, 8.0);
    let jitter_px = scale_ref_px(module.param("jitter_px", 0.0).clamp(0.0, 64.0), h, ref_h);
    let cam_angle_deg = module.param("cam_angle_deg", 0.0);
    let cam_zoom = module.param("cam_zoom", 1.0).clamp(0.5, 2.0);

    // Exact neutral identity bypass
    if mask_depth <= 1e-6
        && rolling_shutter.abs() <= 1e-6
        && curvature <= 1e-6
        && column_repeat_cov <= 1e-6
        && rgb_col_mute <= 1e-6
        && (display_gain - 1.0).abs() <= 1e-6
        && jitter_px <= 1e-6
        && cam_angle_deg.abs() <= 1e-6
        && (cam_zoom - 1.0).abs() <= 1e-6
    {
        return;
    }

    let orig = frame.rgba.clone();
    let wi = w as usize;
    let wf = w as f32;
    let hf = h as f32;
    let half_w = wf * 0.5;
    let half_h = hf * 0.5;
    let cam_rad = cam_angle_deg.to_radians();
    let (ca, sa) = (cam_rad.cos(), cam_rad.sin());
    let has_cam_xf = cam_angle_deg.abs() > 1e-5 || (cam_zoom - 1.0).abs() > 1e-5;
    let shutter_phase = 1.0 + 0.25 * ((clock_f as f32) * 0.35).sin();

    // Precompute Broken LCD column descriptors (deterministic per column group)
    let n_cols = w.div_ceil(column_width) as usize;
    let mut col_repeat_src: Vec<Option<u32>> = vec![None; n_cols];
    let mut col_mute_mask: Vec<[bool; 3]> = vec![[false; 3]; n_cols];
    for cg in 0..n_cols {
        if column_repeat_cov > 1e-6
            && unit_f32(mix_hash(&[mod_seed, epoch, cg as u32, 0x4352_4550])) < column_repeat_cov
        {
            // Stuck column address repeats from a nearby source column
            let delta = (signed_f32(mix_hash(&[mod_seed, epoch, cg as u32, 0x4352_4458])) * 6.0)
                .round() as i32;
            let src_x = ((cg as u32 * column_width) as i32 + delta).clamp(0, w as i32 - 1) as u32;
            col_repeat_src[cg] = Some(src_x);
        }
        if rgb_col_mute > 1e-6 {
            for ch in 0..3usize {
                if unit_f32(mix_hash(&[mod_seed, epoch, cg as u32, ch as u32, 0x434D_5554]))
                    < rgb_col_mute
                {
                    col_mute_mask[cg][ch] = true;
                }
            }
        }
    }

    frame
        .rgba
        .par_chunks_exact_mut(wi)
        .zip(frame.damage_mask.par_chunks_exact_mut(wi))
        .enumerate()
        .for_each(|(y_us, (row_rgba, row_dmg))| {
            let y = y_us as u32;

            let v_norm = ((y as f32 + 0.5) / hf) * 2.0 - 1.0;
            let shutter_dx = if rolling_shutter.abs() > 1e-6 {
                rolling_shutter * (v_norm * 0.5) * (wf * 0.12) * shutter_phase
            } else {
                0.0
            };
            let row_jit_x = if jitter_px > 1e-6 {
                signed_f32(mix_hash(&[mod_seed, epoch, y, 0x444A_4954])) * jitter_px
            } else {
                0.0
            };
            let row_jit_y = if jitter_px > 1e-6 {
                signed_f32(mix_hash(&[mod_seed, epoch, y, 0x444A_5932])) * (jitter_px * 0.25)
            } else {
                0.0
            };

            for x_us in 0..wi {
                let x = x_us as u32;
                let mut sx = x as f32;
                let mut sy = y as f32;
                let mut out_of_bezel = false;

                // 1. Virtual rescan camera rotation / zoom (adapting `modular::fx_virtual_rescan`)
                if has_cam_xf {
                    let dx = (sx - half_w) / cam_zoom;
                    let dy = (sy - half_h) / cam_zoom;
                    sx = half_w + dx * ca - dy * sa;
                    sy = half_h + dx * sa + dy * ca;
                }

                // 2. CRT barrel curvature
                if curvature > 1e-6 {
                    let u = ((sx + 0.5) / wf) * 2.0 - 1.0;
                    let v = ((sy + 0.5) / hf) * 2.0 - 1.0;
                    let r2 = u * u + v * v;
                    let k = 1.0 + curvature * 0.28 * r2;
                    let ku = u * k;
                    let kv = v * k;
                    if ku.abs() > 1.0 || kv.abs() > 1.0 {
                        out_of_bezel = true;
                    } else {
                        sx = (ku * 0.5 + 0.5) * wf - 0.5;
                        sy = (kv * 0.5 + 0.5) * hf - 0.5;
                    }
                }

                // 3. Rolling shutter skew + scan jitter
                sx += shutter_dx + row_jit_x;
                sy += row_jit_y;

                // 4. Broken LCD column address repeat (in output display column coordinates)
                let cg = (x / column_width) as usize;
                let mut lcd_damaged = false;
                if let Some(rep_x) = col_repeat_src[cg] {
                    sx = rep_x as f32;
                    lcd_damaged = true;
                }

                let mut px = if out_of_bezel {
                    match edge {
                        EdgePolicy::Transparent => [0.0, 0.0, 0.0, 0.0],
                        _ => [0.0, 0.0, 0.0, 1.0],
                    }
                } else if (sx - x as f32).abs() <= 1e-6 && (sy - y as f32).abs() <= 1e-6 {
                    orig[y_us * wi + x_us]
                } else {
                    sample_rgba_f32(&orig, w, h, sx, sy, SampleFilter::Linear, edge)
                };

                // 5. Broken LCD independent RGB column mute
                let mute = col_mute_mask[cg];
                if mute[0] || mute[1] || mute[2] {
                    lcd_damaged = true;
                    for ch in 0..3usize {
                        if mute[ch] {
                            px[ch] = 0.0;
                        }
                    }
                }

                // 6. Stationary Output Screen-Space Aperture / Slot / Shadow Phosphor Mask (§12)
                // Strictly keyed to output `(x, y)` so mask phase never drifts when content moves!
                if mask_depth > 1e-6 && !out_of_bezel {
                    let xf = x as f32;
                    let yf = y as f32;
                    let (mr, mg, mb) = match mask_type {
                        "slot" => {
                            let col_idx = (xf / grid_pitch).floor() as i32;
                            let sub = col_idx.rem_euclid(3) as usize;
                            let y_phase = yf + if (col_idx & 1) != 0 { grid_pitch * 0.5 } else { 0.0 };
                            let brick_v = (y_phase / (grid_pitch * 1.5)).fract();
                            let slot_gap = if brick_v < 0.14 { 1.0 - mask_depth * 0.72 } else { 1.0 };
                            let hi = 1.0 + mask_depth * 0.18;
                            let lo = 1.0 - mask_depth * 0.65;
                            let tr = [
                                if sub == 0 { hi } else { lo },
                                if sub == 1 { hi } else { lo },
                                if sub == 2 { hi } else { lo },
                            ];
                            (tr[0] * slot_gap, tr[1] * slot_gap, tr[2] * slot_gap)
                        }
                        "shadow" => {
                            let row_idx = (yf / grid_pitch).floor() as i32;
                            let stagger = if (row_idx & 1) != 0 { grid_pitch * 1.5 } else { 0.0 };
                            let x_st = xf + stagger;
                            let sub = (x_st / grid_pitch).floor().rem_euclid(3.0) as usize;
                            let fx = (x_st / grid_pitch).fract() - 0.5;
                            let fy = (yf / grid_pitch).fract() - 0.5;
                            let r2 = (fx * fx + fy * fy).min(0.5);
                            let dot = 1.0 - mask_depth * (r2 * 1.25).clamp(0.0, 0.85);
                            let hi = 1.0 + mask_depth * 0.16;
                            let lo = 1.0 - mask_depth * 0.62;
                            (
                                (if sub == 0 { hi } else { lo }) * dot,
                                (if sub == 1 { hi } else { lo }) * dot,
                                (if sub == 2 { hi } else { lo }) * dot,
                            )
                        }
                        // "aperture" (default Trinitron vertical grille + scanline modulation)
                        _ => {
                            let sub = (xf / grid_pitch).rem_euclid(3.0) as usize;
                            let scan = 0.5
                                + 0.5
                                    * (yf * std::f32::consts::TAU / (grid_pitch * 1.15)).cos();
                            let hi = 1.0 + mask_depth * 0.15;
                            let lo = 1.0 - mask_depth * 0.65;
                            let sl = 1.0 - mask_depth * 0.42 * (1.0 - scan);
                            (
                                (if sub == 0 { hi } else { lo }) * sl,
                                (if sub == 1 { hi } else { lo }) * sl,
                                (if sub == 2 { hi } else { lo }) * sl,
                            )
                        }
                    };
                    px[0] *= mr;
                    px[1] *= mg;
                    px[2] *= mb;
                }

                // 7. Display gain (preserves linear HDR > 1.0 cleanly!)
                if (display_gain - 1.0).abs() > 1e-6 && !out_of_bezel {
                    px[0] *= display_gain;
                    px[1] *= display_gain;
                    px[2] *= display_gain;
                }

                let o = orig[y_us * wi + x_us];
                let r_out = finite_or(px[0], o[0]).max(0.0);
                let g_out = finite_or(px[1], o[1]).max(0.0);
                let b_out = finite_or(px[2], o[2]).max(0.0);
                let a_out = finite_or(px[3], o[3]).clamp(0.0, 1.0);

                row_rgba[x_us] = [
                    o[0] + (r_out - o[0]) * amount,
                    o[1] + (g_out - o[1]) * amount,
                    o[2] + (b_out - o[2]) * amount,
                    o[3] + (a_out - o[3]) * amount,
                ];
                let dmg_v = if lcd_damaged || out_of_bezel || mask_depth > 1e-6 {
                    amount
                } else {
                    amount * 0.5
                };
                row_dmg[x_us] = row_dmg[x_us].max(dmg_v);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glitch::settings::GlitchModuleKind;

    fn make_row_label_frame(w: u32, h: u32) -> GlitchFrame {
        let mut rgba = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            let id = y as f32;
            for x in 0..w {
                rgba.push([id, x as f32, 0.5, 1.0]);
            }
        }
        GlitchFrame::with_rgba(w, h, rgba)
    }

    fn neutral_raster_mod() -> GlitchModuleInstance {
        let mut m = GlitchModuleInstance::new("rst_neutral", GlitchModuleKind::RasterDamage);
        m.params.insert("hsync_amp".into(), 0.0);
        m.params.insert("hsync_tear".into(), 0.0);
        m.params.insert("line_offset".into(), 0.0);
        m.params.insert("interlace_enable".into(), 0.0);
        m.params.insert("interlace_offset".into(), 0.0);
        m
    }

    #[test]
    fn glt_037_raster_neutral_identity_and_edge_modes() {
        let orig = make_row_label_frame(8, 15);
        let mut f = orig.clone();
        let m = neutral_raster_mod();
        apply_raster_damage(&mut f, &m, 42, 0, 0, 15);
        assert_eq!(f.rgba, orig.rgba, "Neutral raster must be exact identity with zero pedestal");

        // Exact line_offset = +2 under wrap vs clamp vs transparent
        for (edge_s, expected_last) in [("wrap", 1.0f32), ("clamp", 14.0f32), ("transparent", 0.0f32)] {
            let mut fr = orig.clone();
            let mut ml = neutral_raster_mod();
            ml.params.insert("line_offset".into(), 2.0);
            ml.string_params.insert("edge_mode".into(), edge_s.into());
            apply_raster_damage(&mut fr, &ml, 42, 0, 0, 15);
            assert!((fr.rgba[0][0] - 2.0).abs() < 1e-5, "Row 0 should read row 2 under {edge_s}");
            let last_px = fr.rgba[14 * 8];
            assert!(
                (last_px[0] - expected_last).abs() < 1e-5,
                "Row 14 under {edge_s}: expected {expected_last}, got {}",
                last_px[0]
            );
            if edge_s == "transparent" {
                assert_eq!(last_px[3], 0.0);
            }
        }
    }

    #[test]
    fn glt_037_interlace_exact_integer_parity_even_and_odd_heights() {
        for &h in &[16u32, 15u32] {
            let orig = make_row_label_frame(6, h);

            // top_first: even rows unchanged, odd rows shifted by +2 (wrap)
            let mut f_top = orig.clone();
            let mut m = neutral_raster_mod();
            m.params.insert("interlace_enable".into(), 1.0);
            m.params.insert("interlace_offset".into(), 2.0);
            m.string_params.insert("field_order".into(), "top_first".into());
            m.string_params.insert("edge_mode".into(), "wrap".into());
            apply_raster_damage(&mut f_top, &m, 1, 0, 0, h);
            for y in 0..h {
                let got = f_top.rgba[(y * 6) as usize][0];
                let exp = if y % 2 == 0 { y } else { (y + 2) % h } as f32;
                assert!((got - exp).abs() < 1e-5, "top_first h={h} y={y}: got {got}, exp {exp}");
            }

            // bottom_first: odd rows unchanged, even rows shifted by +2 (wrap)
            let mut f_bot = orig.clone();
            m.string_params.insert("field_order".into(), "bottom_first".into());
            apply_raster_damage(&mut f_bot, &m, 1, 0, 0, h);
            for y in 0..h {
                let got = f_bot.rgba[(y * 6) as usize][0];
                let exp = if y % 2 == 1 { y } else { (y + 2) % h } as f32;
                assert!((got - exp).abs() < 1e-5, "bottom_first h={h} y={y}: got {got}, exp {exp}");
            }
        }
    }

    #[test]
    fn raster_chroma_phase_reversal_and_zero_dc_ringing() {
        // Chroma phase +35 deg followed by -35 deg restores original RGB cleanly
        let mut f = GlitchFrame::with_rgba(4, 4, vec![[0.7, 0.3, 0.2, 1.0]; 16]);
        let orig = f.clone();
        let mut m = neutral_raster_mod();
        m.params.insert("chroma_phase_deg".into(), 35.0);
        apply_raster_damage(&mut f, &m, 1, 0, 0, 4);
        m.params.insert("chroma_phase_deg".into(), -35.0);
        apply_raster_damage(&mut f, &m, 1, 0, 0, 4);
        for (a, b) in orig.rgba.iter().zip(&f.rgba) {
            assert!((a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4 && (a[2] - b[2]).abs() < 1e-4);
        }

        // Ringing on flat DC must be exact zero; on sharp step must overshoot > 1.0!
        let mut flat = GlitchFrame::with_rgba(16, 4, vec![[0.5, 0.5, 0.5, 1.0]; 64]);
        let flat_orig = flat.clone();
        let mut mr = neutral_raster_mod();
        mr.params.insert("ringing".into(), 1.5);
        apply_raster_damage(&mut flat, &mr, 1, 0, 0, 4);
        assert_eq!(flat.rgba, flat_orig.rgba, "Ringing must have exact zero DC response");

        let mut step_px = vec![[0.1, 0.1, 0.1, 1.0]; 16 * 4];
        for y in 0..4 {
            for x in 8..16 {
                step_px[y * 16 + x] = [0.9, 0.9, 0.9, 1.0];
            }
        }
        let mut step = GlitchFrame::with_rgba(16, 4, step_px);
        apply_raster_damage(&mut step, &mr, 1, 0, 0, 4);
        assert!(step.rgba[8][0] > 0.95, "Ringing must create directional overshoot right after step edge");
    }

    #[test]
    fn display_failure_stationary_mask_and_neutral_bypass() {
        let mut f = GlitchFrame::with_rgba(16, 16, vec![[0.5, 0.5, 0.5, 1.0]; 256]);
        let orig = f.clone();
        let mut mn = GlitchModuleInstance::new("disp_n", GlitchModuleKind::DisplayFailure);
        mn.params.insert("mask_depth".into(), 0.0);
        apply_display_failure(&mut f, &mn, 7, 0, 0, 16);
        assert_eq!(f.rgba, orig.rgba);

        // Stationary screen-space mask: identical mask modulation at output (x,y) across epochs/frames
        let mut md = GlitchModuleInstance::new("disp_m", GlitchModuleKind::DisplayFailure);
        md.params.insert("mask_depth".into(), 0.6);
        md.params.insert("grid_pitch".into(), 3.0);
        let mut f1 = orig.clone();
        let mut f2 = orig.clone();
        apply_display_failure(&mut f1, &md, 7, 0, 0, 16);
        apply_display_failure(&mut f2, &md, 7, 5, 12, 16);
        assert_eq!(f1.rgba, f2.rgba, "Screen-space phosphor mask must remain stationary");

        // 1x1 safety with all features enabled
        let mut tiny = GlitchFrame::with_rgba(1, 1, vec![[0.5, 0.4, 0.3, 1.0]]);
        md.params.insert("curvature".into(), 0.5);
        md.params.insert("rolling_shutter".into(), 0.4);
        md.params.insert("column_repeat_cov".into(), 0.8);
        md.params.insert("rgb_col_mute".into(), 0.5);
        md.params.insert("jitter_px".into(), 4.0);
        apply_display_failure(&mut tiny, &md, 7, 1, 2, 1080);
        assert!(tiny.rgba[0].iter().all(|v| v.is_finite()));
    }
}
