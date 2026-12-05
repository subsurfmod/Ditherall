// SPDX-License-Identifier: GPL-3.0-or-later
//! Two-Source Glitch Transitions & Handle Resolution (`G-025`, §15.1, `GLT-041`, `GLT-060`).
//!
//! Supports all 11 two-source glitch transitions:
//! `digital_breakdown`, `packet_loss`, `channel_swap`, `datamosh_cut`, `signal_reboot`,
//! `raster_collapse`, `pixel_streaming`, `frequency_dissolve`, `bit_plane_transition`,
//! `fragment_reconstruction`, `interface_hack`.
//!
//! Strict endpoint guarantee (`GLT-041`): when `preserve_endpoints >= 0.5`,
//! `progress <= 0.0` returns exact `frame_a` and `progress >= 1.0` returns exact `frame_b`
//! (bit-for-bit in `u8`, exact linear float copy including alpha & HDR in `f32`).

use std::collections::VecDeque;

use crate::dsp::{enforce_hermitian_symmetry, C64};
use crate::gpu_fft::fft_2d_gpu_or_cpu;

use super::glyphs::{apply_diagnostics, apply_fragment_reveal};
use super::region::{
    build_region_map, scale_ref_px, RegionLayoutKind, RegionLayoutParams, INVALID_REGION_ID,
};
use super::settings::{GlitchGroup, GlitchModuleInstance, GlitchModuleKind, OutputView};
use super::{
    execute_glitch_group_f32, hash32, luma709, mix_hash, parse_hex_srgb_linear, sample_rgba_f32,
    signed_f32, unit_f32, EdgePolicy, GlitchExecContext, GlitchFrame, SampleFilter,
};

/// Explicit insufficient-handle resolver (`GLT-060`, §15.1).
///
/// Guarantees no out-of-bounds reads and never silently alters clip duration:
/// - `"freeze"`: clamps to nearest available boundary frame `[avail_min, avail_max]`.
/// - `"shorten"`: clamps requested frame strictly inside available handle `[avail_min, avail_max]`.
/// - `"fade"`: clamps to valid boundary frame `[avail_min, avail_max]` so caller can fade opacity cleanly.
/// - `"error"`: returns `Err(...)` whenever `req_frame` falls outside `[avail_min, avail_max]`.
pub fn resolve_handle_frame(
    req_frame: i64,
    avail_min: i64,
    avail_max: i64,
    policy: &str,
) -> Result<i64, String> {
    if avail_min > avail_max {
        return Err(format!(
            "Invalid media handle range: avail_min ({avail_min}) > avail_max ({avail_max})"
        ));
    }
    match policy {
        "freeze" | "shorten" | "fade" => Ok(req_frame.clamp(avail_min, avail_max)),
        "error" => {
            if req_frame < avail_min || req_frame > avail_max {
                Err(format!(
                    "Insufficient media handle: requested frame {req_frame} outside available range [{avail_min}, {avail_max}]"
                ))
            } else {
                Ok(req_frame)
            }
        }
        other => Err(format!(
            "Unsupported transition handle policy '{other}'; expected freeze, shorten, fade, or error"
        )),
    }
}

#[inline]
fn smoothstep01(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn lerp_rgba(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

/// Align `frame_b` to `(w, h)` safely (direct slice borrow copy if dimensions match, clean bilinear resample otherwise).
fn align_frame_b_rgba(frame_b: &GlitchFrame, w: u32, h: u32) -> Vec<[f32; 4]> {
    let n = (w as usize) * (h as usize);
    if frame_b.width == w && frame_b.height == h && frame_b.rgba.len() >= n {
        return frame_b.rgba[..n].to_vec();
    }
    if frame_b.width == 0 || frame_b.height == 0 || frame_b.rgba.is_empty() {
        return vec![[0.0; 4]; n];
    }
    let mut out = vec![[0.0f32; 4]; n];
    let sx_scale = frame_b.width as f32 / w.max(1) as f32;
    let sy_scale = frame_b.height as f32 / h.max(1) as f32;
    for y in 0..h {
        let sy = (y as f32 + 0.5) * sy_scale - 0.5;
        let row = (y * w) as usize;
        for x in 0..w {
            let sx = (x as f32 + 0.5) * sx_scale - 0.5;
            out[row + x as usize] = sample_rgba_f32(
                &frame_b.rgba,
                frame_b.width,
                frame_b.height,
                sx,
                sy,
                SampleFilter::Linear,
                EdgePolicy::Clamp,
            );
        }
    }
    out
}

fn copy_exact_b_into_a(frame_a: &mut GlitchFrame, frame_b: &GlitchFrame) {
    let w = frame_a.width;
    let h = frame_a.height;
    let n = (w as usize) * (h as usize);
    if frame_b.width == w && frame_b.height == h && frame_b.rgba.len() >= n {
        frame_a.rgba[..n].copy_from_slice(&frame_b.rgba[..n]);
        if frame_b.emission.len() >= n {
            frame_a.emission[..n].copy_from_slice(&frame_b.emission[..n]);
        }
    } else {
        frame_a.rgba = align_frame_b_rgba(frame_b, w, h);
    }
}

/// Evaluate any of the 11 two-source glitch transitions in scene-linear HDR `f32` (`G-025`, `GLT-041`).
pub fn apply_glitch_transition_f32(
    frame_a: &mut GlitchFrame,
    frame_b: &GlitchFrame,
    module: &GlitchModuleInstance,
    progress: f32,
    mod_seed: u32,
    ref_h: u32,
) {
    let w = frame_a.width;
    let h = frame_a.height;
    if w == 0 || h == 0 {
        return;
    }

    let p = progress.clamp(0.0, 1.0);
    let preserve_endpoints = module.param("preserve_endpoints", 1.0) >= 0.5;

    // Strict exact endpoints (`GLT-041`) — preserves exact float values, alpha, and HDR!
    if preserve_endpoints {
        if p <= 0.0 {
            return;
        }
        if p >= 1.0 {
            copy_exact_b_into_a(frame_a, frame_b);
            return;
        }
    }

    let transition_type = module.str_param("transition_type", "digital_breakdown");
    let severity = module.param("severity", 0.65).clamp(0.0, 2.0);
    let direction_deg = module.param("direction_deg", 0.0);
    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    let accent = module
        .palette_srgb
        .first()
        .map(|hex| parse_hex_srgb_linear(hex))
        .unwrap_or([0.018, 0.723, 0.831]);

    // Envelope strictly reaches 0.0 at p=0 and p=1, peaking at 1.0 at p=0.5
    let env = (p * std::f32::consts::PI).sin().clamp(0.0, 1.0);
    let env_sev = (env * severity * amount).clamp(0.0, 2.0);
    let wi = w as usize;
    let hi = h as usize;
    let n_px = wi * hi;

    let buf_a = frame_a.rgba.clone();
    let buf_b = align_frame_b_rgba(frame_b, w, h);
    let mut out = vec![[0.0f32; 4]; n_px];

    match transition_type {
        // 1. Digital Breakdown: stable displaced regions + frontier cyan/accent burst injection
        "digital_breakdown" => {
            let rparams = RegionLayoutParams {
                kind: RegionLayoutKind::RectGrid,
                block_w: 36,
                block_h: 18,
                coverage: 1.0,
                clustering: 0.45,
                seed: mix_hash(&[mod_seed, 0x4442_524B]),
                epoch: 0,
                ref_height: ref_h,
                ..RegionLayoutParams::default()
            };
            let rmap = build_region_map(w, h, &rparams, None, None);
            let max_disp = scale_ref_px(44.0, h, ref_h) * env_sev;
            let frontier_w = (0.14 + 0.10 * severity).clamp(0.05, 0.35);
            let rad = direction_deg.to_radians();
            let dir_x = rad.cos();
            let dir_y = rad.sin();
            let dir_weight = if direction_deg.abs() > 1e-3 { 0.35 } else { 0.0 };

            for y in 0..hi {
                let row = y * wi;
                let ny = (y as f32 + 0.5) / h.max(1) as f32 - 0.5;
                for x in 0..wi {
                    let i = row + x;
                    let rid = rmap.ids[i];
                    let base_score = if rid != INVALID_REGION_ID {
                        rmap.regions
                            .get(rid as usize)
                            .map(|r| r.score)
                            .unwrap_or(0.5)
                    } else {
                        0.5
                    };
                    let nx = (x as f32 + 0.5) / w.max(1) as f32 - 0.5;
                    let dir_proj = ((nx * dir_x + ny * dir_y) + 0.5).clamp(0.0, 1.0);
                    let score = (base_score * (1.0 - dir_weight) + dir_proj * dir_weight).clamp(0.0, 1.0);
                    let dist = (p - score).abs();
                    let in_frontier = dist < frontier_w;
                    let (r_dx, r_dy) = if in_frontier {
                        let local = 1.0 - dist / frontier_w;
                        let mag = signed_f32(mix_hash(&[mod_seed, rid, 0x4442_5831])) * max_disp * local;
                        (mag * dir_x, mag * dir_y)
                    } else {
                        (0.0, 0.0)
                    };

                    let use_b = score < p;
                    let src_buf = if use_b { &buf_b } else { &buf_a };
                    let mut px = if r_dx.abs() > 0.25 || r_dy.abs() > 0.25 {
                        sample_rgba_f32(
                            src_buf,
                            w,
                            h,
                            x as f32 + r_dx,
                            y as f32 + r_dy,
                            SampleFilter::Nearest,
                            EdgePolicy::Clamp,
                        )
                    } else {
                        src_buf[i]
                    };

                    if in_frontier && env_sev > 1e-4 {
                        let burst = (1.0 - dist / frontier_w) * env_sev;
                        let strip_hit =
                            unit_f32(mix_hash(&[mod_seed, rid, (y as u32) / 3, 0x4255_5253]))
                                < (0.35 * burst).min(0.85);
                        if strip_hit {
                            let mix_c = (0.65 * burst).clamp(0.0, 0.9);
                            px[0] = px[0] * (1.0 - mix_c) + accent[0] * mix_c;
                            px[1] = px[1] * (1.0 - mix_c) + accent[1] * mix_c;
                            px[2] = px[2] * (1.0 - mix_c) + accent[2] * mix_c;
                            let em = burst * 1.1;
                            frame_a.emission[i][0] += accent[0] * em;
                            frame_a.emission[i][1] += accent[1] * em;
                            frame_a.emission[i][2] += accent[2] * em;
                        }
                        frame_a.damage_mask[i] = frame_a.damage_mask[i].max(burst.min(1.0));
                    }
                    out[i] = px;
                }
            }
        }

        // 2. Packet Loss: propagating BFS macroblock failure wave from epicenters A -> damaged -> B
        "packet_loss" => {
            let bw = scale_ref_px(32.0, h, ref_h).round().clamp(4.0, w.max(4) as f32) as usize;
            let bh = scale_ref_px(16.0, h, ref_h).round().clamp(4.0, h.max(4) as f32) as usize;
            let cols = wi.div_ceil(bw);
            let rows = hi.div_ceil(bh);
            let nb = cols * rows;

            // Deterministic BFS propagation wave from 4 seeded packet-drop epicenters
            let mut dist_grid = vec![f32::INFINITY; nb];
            let mut queue: VecDeque<usize> = VecDeque::new();
            let n_seeds = 4usize.min(nb).max(1);
            for s in 0..n_seeds {
                let bx = (hash32(mix_hash(&[mod_seed, s as u32, 11])) as usize) % cols;
                let by = (hash32(mix_hash(&[mod_seed, s as u32, 23])) as usize) % rows;
                let bi = by * cols + bx;
                dist_grid[bi] = 0.0;
                queue.push_back(bi);
            }
            let rad = direction_deg.to_radians();
            let (dir_x, dir_y) = (rad.cos(), rad.sin());
            while let Some(cur) = queue.pop_front() {
                let cx = cur % cols;
                let cy = cur / cols;
                let cd = dist_grid[cur];
                let nbrs: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
                for &(dx, dy) in &nbrs {
                    let nx = cx as i32 + dx;
                    let ny = cy as i32 + dy;
                    if nx >= 0 && nx < cols as i32 && ny >= 0 && ny < rows as i32 {
                        let ni = ny as usize * cols + nx as usize;
                        let dir_pen = 1.0 - 0.35 * (dx as f32 * dir_x + dy as f32 * dir_y);
                        let jitter =
                            0.65 + 0.70 * unit_f32(mix_hash(&[mod_seed, ni as u32, 0x504B_5457]));
                        let cand = cd + dir_pen * jitter;
                        if cand < dist_grid[ni] {
                            dist_grid[ni] = cand;
                            queue.push_back(ni);
                        }
                    }
                }
            }
            let max_d = dist_grid
                .iter()
                .copied()
                .filter(|d| d.is_finite())
                .fold(1.0f32, f32::max);
            let shift_px = scale_ref_px(24.0, h, ref_h) * env_sev;

            for y in 0..hi {
                let by = (y / bh).min(rows - 1);
                let row = y * wi;
                for x in 0..wi {
                    let bx = (x / bw).min(cols - 1);
                    let bi = by * cols + bx;
                    let score = (dist_grid[bi] / max_d).clamp(0.0, 0.999);
                    let i = row + x;
                    let delta = p - score;
                    if delta < -0.10 {
                        out[i] = buf_a[i];
                        frame_a.block_state[i] = 0; // healthy A
                    } else if delta < 0.08 {
                        // Damaged/concealed frontier: shifted block + slight chroma glitch
                        let dx = signed_f32(mix_hash(&[mod_seed, bi as u32, 1])) * shift_px;
                        let dy = signed_f32(mix_hash(&[mod_seed, bi as u32, 2])) * shift_px * 0.5;
                        let mut px = sample_rgba_f32(
                            &buf_a,
                            w,
                            h,
                            x as f32 + dx,
                            y as f32 + dy,
                            SampleFilter::Nearest,
                            EdgePolicy::Clamp,
                        );
                        let mix_b = smoothstep01(-0.10, 0.08, delta);
                        px = lerp_rgba(px, buf_b[i], mix_b * 0.5);
                        if (bi & 3) == 0 {
                            px[2] = (px[2] + accent[2] * 0.25 * env_sev).max(0.0);
                        }
                        out[i] = px;
                        frame_a.block_state[i] = if delta < 0.0 { 1 } else { 2 };
                        frame_a.damage_mask[i] = frame_a.damage_mask[i].max(env_sev.min(1.0));
                    } else {
                        out[i] = buf_b[i];
                        frame_a.block_state[i] = 3; // recovered B
                    }
                }
            }
        }

        // 3. Channel Swap: independent RGB region/time thresholds + channel spatial shift
        "channel_swap" => {
            let strip_h = scale_ref_px(18.0, h, ref_h).round().clamp(2.0, h.max(2) as f32) as usize;
            let ch_dx = scale_ref_px(18.0, h, ref_h) * env_sev;
            let stagger = (0.16 * severity).clamp(0.04, 0.28);

            for y in 0..hi {
                let strip = (y / strip_h) as u32;
                let row = y * wi;
                let strip_bias =
                    (unit_f32(mix_hash(&[mod_seed, strip, 0x4348_5357])) - 0.5) * 0.35 * env;
                for x in 0..wi {
                    let i = row + x;
                    let mut px = [0.0f32; 4];
                    for ch in 0..3usize {
                        let ch_off = (ch as f32 - 1.0) * stagger;
                        let thr = (0.5 + strip_bias + ch_off).clamp(0.02, 0.98);
                        let dx = (ch as f32 - 1.0) * ch_dx;
                        let sa = sample_rgba_f32(
                            &buf_a,
                            w,
                            h,
                            x as f32 - dx,
                            y as f32,
                            SampleFilter::Linear,
                            EdgePolicy::Clamp,
                        )[ch];
                        let sb = sample_rgba_f32(
                            &buf_b,
                            w,
                            h,
                            x as f32 + dx,
                            y as f32,
                            SampleFilter::Linear,
                            EdgePolicy::Clamp,
                        )[ch];
                        let m = smoothstep01(thr - 0.12, thr + 0.12, p);
                        px[ch] = sa + (sb - sa) * m;
                    }
                    px[3] = buf_a[i][3] + (buf_b[i][3] - buf_a[i][3]) * p;
                    out[i] = px;
                    frame_a.damage_mask[i] = frame_a.damage_mask[i].max(env_sev.min(1.0));
                }
            }
        }

        // 4. Datamosh Cut: retain warped A motion along B's block gradients while B residual enters
        "datamosh_cut" => {
            let bw = scale_ref_px(16.0, h, ref_h).round().clamp(2.0, w.max(2) as f32) as usize;
            let bh = scale_ref_px(16.0, h, ref_h).round().clamp(2.0, h.max(2) as f32) as usize;
            let cols = wi.div_ceil(bw);
            let rows = hi.div_ceil(bh);
            let mut block_mv = vec![[0.0f32; 2]; cols * rows];
            let disp_scale = scale_ref_px(38.0, h, ref_h) * env_sev;

            for by in 0..rows {
                let y0 = by * bh;
                let y1 = (y0 + bh).min(hi);
                for bx in 0..cols {
                    let x0 = bx * bw;
                    let x1 = (x0 + bw).min(wi);
                    let mut gx_sum = 0.0f32;
                    let mut gy_sum = 0.0f32;
                    let mut cnt = 0.0f32;
                    for y in y0..y1 {
                        let ym = y.saturating_sub(1);
                        let yp = (y + 1).min(hi - 1);
                        for x in x0..x1 {
                            let xm = x.saturating_sub(1);
                            let xp = (x + 1).min(wi - 1);
                            let lb_r = luma709([buf_b[y * wi + xp][0], buf_b[y * wi + xp][1], buf_b[y * wi + xp][2]]);
                            let lb_l = luma709([buf_b[y * wi + xm][0], buf_b[y * wi + xm][1], buf_b[y * wi + xm][2]]);
                            let lb_d = luma709([buf_b[yp * wi + x][0], buf_b[yp * wi + x][1], buf_b[yp * wi + x][2]]);
                            let lb_u = luma709([buf_b[ym * wi + x][0], buf_b[ym * wi + x][1], buf_b[ym * wi + x][2]]);
                            gx_sum += lb_r - lb_l;
                            gy_sum += lb_d - lb_u;
                            cnt += 1.0;
                        }
                    }
                    let inv = 1.0 / cnt.max(1.0);
                    block_mv[by * cols + bx] = [gx_sum * inv * disp_scale, gy_sum * inv * disp_scale];
                }
            }

            let mix_b = smoothstep01(0.20, 0.92, p);
            let res_inject = smoothstep01(0.08, 0.55, p) * (1.0 - mix_b) * env_sev * 0.65;
            for y in 0..hi {
                let by = (y / bh).min(rows - 1);
                let ym = y.saturating_sub(1);
                let yp = (y + 1).min(hi - 1);
                let row = y * wi;
                for x in 0..wi {
                    let bx = (x / bw).min(cols - 1);
                    let mv = block_mv[by * cols + bx];
                    let i = row + x;
                    let warped_a = sample_rgba_f32(
                        &buf_a,
                        w,
                        h,
                        x as f32 + mv[0],
                        y as f32 + mv[1],
                        SampleFilter::Linear,
                        EdgePolicy::Clamp,
                    );
                    // High-frequency spatial residual of B entering while A smears
                    let xm = x.saturating_sub(1);
                    let xp = (x + 1).min(wi - 1);
                    let mut mosh = warped_a;
                    for ch in 0..3usize {
                        let b_blur = 0.25
                            * (buf_b[y * wi + xm][ch]
                                + buf_b[y * wi + xp][ch]
                                + buf_b[ym * wi + x][ch]
                                + buf_b[yp * wi + x][ch]);
                        let b_res = buf_b[i][ch] - b_blur;
                        mosh[ch] = (mosh[ch] + b_res * res_inject).max(0.0);
                    }
                    out[i] = lerp_rgba(mosh, buf_b[i], mix_b);
                    frame_a.flow_debug[i] = mv;
                    frame_a.damage_mask[i] = frame_a.damage_mask[i].max(env_sev.min(1.0));
                }
            }
        }

        // 5. Signal Reboot: A collapse/blackout -> sparse residual interval -> B Fragment Reveal
        "signal_reboot" => {
            if p < 0.38 {
                // Stage 1: A vertical collapse + blackout fade + interference bands
                let t = (p / 0.38).clamp(0.0, 1.0);
                let vis = (1.0 - smoothstep01(0.25, 1.0, t)).clamp(0.0, 1.0);
                let pivot_y = hi as f32 * 0.45;
                for y in 0..hi {
                    let row = y * wi;
                    let band_hit = unit_f32(mix_hash(&[mod_seed, (y as u32) / 6, 0x5242_5431]))
                        < (0.35 * t * severity).min(0.9);
                    for x in 0..wi {
                        let i = row + x;
                        let sy = (y as f32) * (1.0 - t * 0.85) + pivot_y * (t * 0.85);
                        let mut px = sample_rgba_f32(
                            &buf_a,
                            w,
                            h,
                            x as f32,
                            sy,
                            SampleFilter::Linear,
                            EdgePolicy::Clamp,
                        );
                        px[0] *= vis;
                        px[1] *= vis;
                        px[2] *= vis;
                        if band_hit {
                            let em = (1.0 - t) * t * 3.5 * severity;
                            px[0] += accent[0] * em * 0.5;
                            px[1] += accent[1] * em * 0.5;
                            px[2] += accent[2] * em * 0.5;
                            frame_a.emission[i][0] += accent[0] * em;
                            frame_a.emission[i][1] += accent[1] * em;
                            frame_a.emission[i][2] += accent[2] * em;
                        }
                        out[i] = px;
                        frame_a.damage_mask[i] = frame_a.damage_mask[i].max(t);
                    }
                }
            } else if p <= 0.52 {
                // Stage 2: Blackout with sparse residual ticks
                for y in 0..hi {
                    let row = y * wi;
                    for x in 0..wi {
                        let i = row + x;
                        out[i] = [0.0, 0.0, 0.0, buf_a[i][3].max(buf_b[i][3])];
                        let cell_x = (x as u32) / 16;
                        let cell_y = (y as u32) / 3;
                        if unit_f32(mix_hash(&[mod_seed, cell_x, cell_y, 0x5245_5349]))
                            < (0.015 * severity).min(0.15)
                        {
                            let g = 0.75 * severity;
                            out[i][0] = accent[0] * g;
                            out[i][1] = accent[1] * g;
                            out[i][2] = accent[2] * g;
                            frame_a.emission[i][0] += accent[0] * g;
                            frame_a.emission[i][1] += accent[1] * g;
                            frame_a.emission[i][2] += accent[2] * g;
                        }
                        frame_a.damage_mask[i] = 1.0;
                    }
                }
            } else {
                // Stage 3: B Fragment Reveal using our canonical `apply_fragment_reveal`
                let rev_p = ((p - 0.52) / 0.48).clamp(0.0, 1.0);
                let mut temp_b = GlitchFrame::with_rgba(w, h, buf_b.clone());
                let mut rev_mod = GlitchModuleInstance::new("reboot_reveal", GlitchModuleKind::FragmentReveal);
                rev_mod.params.insert("progress".into(), rev_p);
                rev_mod.params.insert("init_dx".into(), 26.0 * severity);
                rev_mod.params.insert("emission_gain".into(), 1.6 * severity * (1.0 - rev_p));
                rev_mod.params.insert("preserve_final".into(), 1.0);
                rev_mod.string_params.insert("hidden_fill".into(), "black".into());
                if !module.palette_srgb.is_empty() {
                    rev_mod.palette_srgb = module.palette_srgb.clone();
                }
                apply_fragment_reveal(&mut temp_b, &rev_mod, mod_seed, 0, 0, ref_h);
                out = temp_b.rgba;
                for i in 0..n_px {
                    frame_a.emission[i][0] += temp_b.emission[i][0];
                    frame_a.emission[i][1] += temp_b.emission[i][1];
                    frame_a.emission[i][2] += temp_b.emission[i][2];
                    frame_a.damage_mask[i] = frame_a.damage_mask[i].max(temp_b.damage_mask[i]);
                }
            }
        }

        // 6. Raster Collapse: A collapses toward axis at p=0.5, B expands cleanly in reverse
        "raster_collapse" => {
            let vertical_collapse = (direction_deg.to_radians().cos().abs()) >= 0.5;
            let (src_buf, phase) = if p < 0.5 {
                (&buf_a, p * 2.0)
            } else {
                (&buf_b, (1.0 - p) * 2.0)
            };
            let primary_scale = (1.0 - phase * 0.96).max(0.02);
            let sec_scale = if phase > 0.72 {
                (1.0 - (phase - 0.72) / 0.28 * 0.88).max(0.05)
            } else {
                1.0
            };
            let flash = if phase > 0.70 {
                ((phase - 0.70) / 0.30) * severity
            } else {
                0.0
            };
            let cx = w as f32 * 0.5;
            let cy = h as f32 * 0.5;
            let (sx_s, sy_s) = if vertical_collapse {
                (sec_scale, primary_scale)
            } else {
                (primary_scale, sec_scale)
            };
            let jitter_amp = scale_ref_px(10.0, h, ref_h) * phase * severity;

            for y in 0..hi {
                let row = y * wi;
                let jit = signed_f32(mix_hash(&[mod_seed, y as u32, 0x5243_4F4C])) * jitter_amp;
                let ny = (y as f32 - cy) / sy_s + cy;
                for x in 0..wi {
                    let i = row + x;
                    let nx = (x as f32 - cx) / sx_s + cx + jit;
                    if ny >= 0.0 && ny < h as f32 && nx >= 0.0 && nx < w as f32 {
                        let mut px = sample_rgba_f32(
                            src_buf,
                            w,
                            h,
                            nx,
                            ny,
                            SampleFilter::Linear,
                            EdgePolicy::Clamp,
                        );
                        if flash > 1e-4 {
                            px[0] += accent[0] * flash * 0.8 + flash * 0.35;
                            px[1] += accent[1] * flash * 0.8 + flash * 0.35;
                            px[2] += accent[2] * flash * 0.8 + flash * 0.35;
                            frame_a.emission[i][0] += accent[0] * flash;
                            frame_a.emission[i][1] += accent[1] * flash;
                            frame_a.emission[i][2] += accent[2] * flash;
                        }
                        out[i] = px;
                    } else {
                        out[i] = [0.0, 0.0, 0.0, src_buf[i][3]];
                    }
                    frame_a.damage_mask[i] = frame_a.damage_mask[i].max(phase);
                }
            }
        }

        // 7. Pixel Streaming: directional strips stretch out from sweeping pivot and resolve into B
        "pixel_streaming" => {
            let horiz = direction_deg.to_radians().cos().abs() >= 0.5;
            let strip_sz = scale_ref_px(8.0, h, ref_h).round().clamp(1.0, 64.0) as usize;
            let stretch = (env * (0.55 + 0.45 * severity)).clamp(0.0, 0.98);

            for y in 0..hi {
                let row = y * wi;
                for x in 0..wi {
                    let i = row + x;
                    let strip_id = if horiz { (y / strip_sz) as u32 } else { (x / strip_sz) as u32 };
                    let bias = (unit_f32(mix_hash(&[mod_seed, strip_id, 0x5053_5452])) - 0.5) * 0.25;
                    let local_p = (p + bias * env).clamp(0.0, 1.0);
                    let use_b = if horiz {
                        (x as f32 / wi.max(1) as f32) < local_p
                    } else {
                        (y as f32 / hi.max(1) as f32) < local_p
                    };
                    let src_buf = if use_b { &buf_b } else { &buf_a };
                    let (sx, sy) = if horiz {
                        let piv_x = (local_p * (wi - 1) as f32).clamp(0.0, (wi - 1) as f32);
                        (x as f32 * (1.0 - stretch) + piv_x * stretch, y as f32)
                    } else {
                        let piv_y = (local_p * (hi - 1) as f32).clamp(0.0, (hi - 1) as f32);
                        (x as f32, y as f32 * (1.0 - stretch) + piv_y * stretch)
                    };
                    out[i] = sample_rgba_f32(
                        src_buf,
                        w,
                        h,
                        sx,
                        sy,
                        SampleFilter::Linear,
                        EdgePolicy::Clamp,
                    );
                    frame_a.damage_mask[i] = frame_a.damage_mask[i].max(stretch);
                }
            }
        }

        // 8. Frequency Dissolve: spectral bands progressively swap A -> B with exact Hermitian symmetry
        "frequency_dissolve" => {
            let max_dim = 256usize;
            let scale_down = if wi > max_dim || hi > max_dim {
                (wi.max(hi) as f32 / max_dim as f32).ceil() as usize
            } else {
                1
            };
            let fw = (wi / scale_down).max(1);
            let fh = (hi / scale_down).max(1);
            let fn_px = fw * fh;

            let mut rec_planes = [vec![0.0f32; fn_px], vec![0.0f32; fn_px], vec![0.0f32; fn_px]];
            let dir_flip = direction_deg.to_radians().cos() < 0.0;

            for ch in 0..3usize {
                let mut pa = Vec::with_capacity(fn_px);
                let mut pb = Vec::with_capacity(fn_px);
                for y in 0..fh {
                    let sy = (y * hi / fh).min(hi - 1);
                    for x in 0..fw {
                        let sx = (x * wi / fw).min(wi - 1);
                        pa.push(C64::new(buf_a[sy * wi + sx][ch] as f64, 0.0));
                        pb.push(C64::new(buf_b[sy * wi + sx][ch] as f64, 0.0));
                    }
                }
                let (fa, _) = fft_2d_gpu_or_cpu(&pa, fw, fh, false);
                let (fb, _) = fft_2d_gpu_or_cpu(&pb, fw, fh, false);
                let mut f_out = vec![C64::default(); fn_px];

                for v in 0..fh {
                    let sv = if v <= fh / 2 { v as f64 } else { v as f64 - fh as f64 };
                    let fv = sv / fh.max(1) as f64;
                    for u in 0..fw {
                        let su = if u <= fw / 2 { u as f64 } else { u as f64 - fw as f64 };
                        let fu = su / fw.max(1) as f64;
                        let r = (fu.hypot(fv) / std::f64::consts::FRAC_1_SQRT_2).clamp(0.0, 1.0);
                        let band_pos = if dir_flip { 1.0 - r } else { r };
                        // DC bin (0,0) crossfades smoothly across [0,1] so flat/low-contrast images
                        // never snap early; AC bins sweep radially with exact Hermitian symmetry.
                        let w_b = if u == 0 && v == 0 {
                            smoothstep01(0.0, 1.0, p) as f64
                        } else {
                            smoothstep01(
                                (band_pos as f32) * 0.80,
                                (band_pos as f32) * 0.80 + 0.20,
                                p,
                            ) as f64
                        };
                        let idx = v * fw + u;
                        f_out[idx] = C64::new(
                            fa[idx].re * (1.0 - w_b) + fb[idx].re * w_b,
                            fa[idx].im * (1.0 - w_b) + fb[idx].im * w_b,
                        );
                    }
                }

                enforce_hermitian_symmetry(&mut f_out, fw, fh);
                let (inv, _) = fft_2d_gpu_or_cpu(&f_out, fw, fh, true);
                for i in 0..fn_px {
                    rec_planes[ch][i] = inv[i].re as f32;
                }
            }

            for y in 0..hi {
                let fy = (y * fh / hi).min(fh - 1);
                let row = y * wi;
                for x in 0..wi {
                    let fx = (x * fw / wi).min(fw - 1);
                    let fi = fy * fw + fx;
                    let i = row + x;
                    out[i] = [
                        rec_planes[0][fi].max(0.0),
                        rec_planes[1][fi].max(0.0),
                        rec_planes[2][fi].max(0.0),
                        buf_a[i][3] + (buf_b[i][3] - buf_a[i][3]) * p,
                    ];
                    frame_a.damage_mask[i] = frame_a.damage_mask[i].max(env);
                }
            }
        }

        // 9. Bit-plane Transition: progressive integer plane swap with exact HDR residual & endpoints
        "bit_plane_transition" => {
            let depth: u32 = 8;
            let full_mask: u32 = (1u32 << depth) - 1;
            let max_f = full_mask as f32;
            let inv_f = 1.0 / max_f;
            let bw = 16usize;
            let bh = 16usize;

            for y in 0..hi {
                let by = (y / bh) as u32;
                let row = y * wi;
                for x in 0..wi {
                    let bx = (x / bw) as u32;
                    let i = row + x;
                    let pa = buf_a[i];
                    let pb = buf_b[i];
                    let jitter =
                        (unit_f32(mix_hash(&[mod_seed, bx, by, 0x4250_5452])) - 0.5) * 0.25 * severity * env;
                    let local_p = (p + jitter).clamp(0.0, 1.0);

                    // Select which integer bit planes come from B vs A at `local_p`
                    let mut mask_b = 0u32;
                    for k in 0..depth {
                        let plane_rank = ((depth - 1 - k) as f32 + 0.5) / depth as f32;
                        if local_p >= plane_rank {
                            mask_b |= 1u32 << k;
                        }
                    }

                    let mut px = [0.0f32; 4];
                    for ch in 0..3usize {
                        let ba = pa[ch].clamp(0.0, 1.0);
                        let res_a = pa[ch] - ba;
                        let bb = pb[ch].clamp(0.0, 1.0);
                        let res_b = pb[ch] - bb;
                        let qa = (ba * max_f + 0.5).clamp(0.0, max_f) as u32;
                        let qb = (bb * max_f + 0.5).clamp(0.0, max_f) as u32;
                        let q_out = ((qa & !mask_b) | (qb & mask_b)) & full_mask;
                        px[ch] = (q_out as f32 * inv_f) + (res_a + (res_b - res_a) * p);
                    }
                    px[3] = pa[3] + (pb[3] - pa[3]) * p;
                    out[i] = px;
                    frame_a.damage_mask[i] = frame_a.damage_mask[i].max(env);
                }
            }
        }

        // 10. Fragment Reconstruction: deterministic region ordering settling into B
        "fragment_reconstruction" => {
            let rparams = RegionLayoutParams {
                kind: RegionLayoutKind::RectGrid,
                block_w: 32,
                block_h: 16,
                coverage: 1.0,
                clustering: 0.35,
                seed: mix_hash(&[mod_seed, 0x4652_4543]),
                epoch: 0,
                ref_height: ref_h,
                ..RegionLayoutParams::default()
            };
            let rmap = build_region_map(w, h, &rparams, None, None);
            let max_dx = scale_ref_px(32.0, h, ref_h) * severity;

            for y in 0..hi {
                let row = y * wi;
                for x in 0..wi {
                    let i = row + x;
                    let rid = rmap.ids[i];
                    let score = if rid != INVALID_REGION_ID {
                        rmap.regions.get(rid as usize).map(|r| r.score).unwrap_or(0.5)
                    } else {
                        0.5
                    };
                    if score < p {
                        let settle = ((p - score) / 0.22).clamp(0.0, 1.0);
                        let unset = 1.0 - settle * settle * (3.0 - 2.0 * settle);
                        let dx = signed_f32(mix_hash(&[mod_seed, rid, 0x4652_5831])) * max_dx * unset;
                        let mut px = if dx.abs() > 0.25 {
                            sample_rgba_f32(
                                &buf_b,
                                w,
                                h,
                                x as f32 + dx,
                                y as f32,
                                SampleFilter::Nearest,
                                EdgePolicy::Clamp,
                            )
                        } else {
                            buf_b[i]
                        };
                        if unset > 0.02 {
                            let tw = (0.55 * unset * severity).clamp(0.0, 0.85);
                            px[0] = px[0] * (1.0 - tw) + accent[0] * tw;
                            px[1] = px[1] * (1.0 - tw) + accent[1] * tw;
                            px[2] = px[2] * (1.0 - tw) + accent[2] * tw;
                            frame_a.emission[i][0] += accent[0] * unset * severity;
                            frame_a.emission[i][1] += accent[1] * unset * severity;
                            frame_a.emission[i][2] += accent[2] * unset * severity;
                            frame_a.damage_mask[i] = frame_a.damage_mask[i].max(unset);
                        }
                        out[i] = px;
                    } else {
                        out[i] = buf_a[i];
                    }
                }
            }
        }

        // 11. Interface Hack: procedural diagnostic HUD graphics layered dynamically between A & B
        "interface_hack" => {
            let strip_h = scale_ref_px(14.0, h, ref_h).round().clamp(2.0, h.max(2) as f32) as usize;
            let shift_x = scale_ref_px(20.0, h, ref_h) * env_sev;

            for y in 0..hi {
                let strip = (y / strip_h) as u32;
                let thresh = unit_f32(mix_hash(&[mod_seed, strip, 0x4948_4143]));
                let use_b = thresh < p;
                let src_buf = if use_b { &buf_b } else { &buf_a };
                let dx = if (p - thresh).abs() < 0.16 {
                    signed_f32(mix_hash(&[mod_seed, strip, 0x4948_4458])) * shift_x
                } else {
                    0.0
                };
                let row = y * wi;
                for x in 0..wi {
                    let i = row + x;
                    out[i] = if dx.abs() > 0.25 {
                        sample_rgba_f32(
                            src_buf,
                            w,
                            h,
                            x as f32 + dx,
                            y as f32,
                            SampleFilter::Nearest,
                            EdgePolicy::Clamp,
                        )
                    } else {
                        src_buf[i]
                    };
                }
            }

            frame_a.rgba = out;
            if env_sev > 1e-4 {
                let mut diag_mod = GlitchModuleInstance::new("ihack_hud", GlitchModuleKind::Diagnostics);
                diag_mod.string_params.insert("component".into(), "hud_bundle".into());
                diag_mod.string_params.insert("label".into(), "TRANSITION::SYNC".into());
                diag_mod.params.insert("amount".into(), env_sev.clamp(0.0, 1.0));
                diag_mod.params.insert("size".into(), 0.52);
                diag_mod.params.insert("progress".into(), p);
                diag_mod.params.insert("emission_gain".into(), 1.2 * env_sev);
                if !module.palette_srgb.is_empty() {
                    diag_mod.palette_srgb = module.palette_srgb.clone();
                }
                apply_diagnostics(frame_a, &diag_mod, mod_seed, (p * 30.0) as u32, (p * 30.0) as i64, ref_h);
            }
            return;
        }

        // Safe fallback: smooth linear crossfade
        _ => {
            for i in 0..n_px {
                out[i] = lerp_rgba(buf_a[i], buf_b[i], p);
            }
        }
    }

    frame_a.rgba = out;
}

/// Evaluate a two-source glitch transition on `u8` RGBA frames (`G-025`, `GLT-041`).
///
/// Guarantees exact bit-for-bit endpoints (`p <= 0` returns exact `frame_a`, `p >= 1` returns exact `frame_b`).
#[allow(clippy::too_many_arguments)]
pub fn apply_glitch_transition_u8(
    frame_a: &[u8],
    frame_b: &[u8],
    w: u32,
    h: u32,
    progress: f32,
    transition_type: &str,
    severity: f32,
    seed: u32,
    direction_deg: f32,
    color: [u8; 3],
    custom_group: Option<&GlitchGroup>,
) -> Vec<u8> {
    let len = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if len == 0 || frame_a.len() < len || frame_b.len() < len {
        return frame_b.to_vec();
    }

    let p = progress.clamp(0.0, 1.0);
    let preserve_endpoints = custom_group
        .and_then(|g| {
            g.modules
                .iter()
                .find(|m| m.kind == GlitchModuleKind::Transition && m.enabled)
                .map(|m| m.param("preserve_endpoints", 1.0) >= 0.5)
        })
        .unwrap_or(true);

    // Strict bit-for-bit exact endpoints (`GLT-041`) — zero sRGB/linear roundtrip!
    if preserve_endpoints {
        if p <= 0.0 {
            return frame_a[..len].to_vec();
        }
        if p >= 1.0 {
            return frame_b[..len].to_vec();
        }
    }

    let mut fa = GlitchFrame::from_u8_srgb(&frame_a[..len], w, h);
    let fb = GlitchFrame::from_u8_srgb(&frame_b[..len], w, h);

    if let Some(group) = custom_group {
        let mut ctx = GlitchExecContext {
            secondary_b: Some(&fb),
            transition_progress: Some(p),
            prefer_gpu: false,
            ..GlitchExecContext::default()
        };
        let (out_f, _) = execute_glitch_group_f32(&fa, group, &mut ctx);
        return out_f.render_view_to_u8(OutputView::Combined, None);
    }

    let mut tr_mod = GlitchModuleInstance::new("glitch_transition_u8", GlitchModuleKind::Transition);
    tr_mod
        .string_params
        .insert("transition_type".into(), transition_type.to_string());
    tr_mod.params.insert("progress".into(), p);
    tr_mod.params.insert("severity".into(), severity);
    tr_mod.params.insert("direction_deg".into(), direction_deg);
    tr_mod.params.insert("preserve_endpoints".into(), 1.0);
    tr_mod.palette_srgb = vec![format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2])];

    apply_glitch_transition_f32(&mut fa, &fb, &tr_mod, p, seed, h.max(1));
    fa.render_view_to_u8(OutputView::Combined, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_11: [&str; 11] = [
        "digital_breakdown",
        "packet_loss",
        "channel_swap",
        "datamosh_cut",
        "signal_reboot",
        "raster_collapse",
        "pixel_streaming",
        "frequency_dissolve",
        "bit_plane_transition",
        "fragment_reconstruction",
        "interface_hack",
    ];

    #[test]
    fn glt_041_all_11_transitions_exact_endpoints_f32_and_u8() {
        let (w, h) = (16u32, 16u32);
        let n = (w * h) as usize;
        // Include HDR > 1.0 and partial alpha to verify exact float preservation at endpoints
        let rgba_a: Vec<[f32; 4]> = (0..n)
            .map(|i| [1.75, (i % 16) as f32 / 16.0, 0.1, 0.9])
            .collect();
        let rgba_b: Vec<[f32; 4]> = (0..n)
            .map(|i| [0.15, 0.6, 2.25 + (i / 16) as f32 * 0.01, 0.75])
            .collect();
        let frame_a_orig = GlitchFrame::with_rgba(w, h, rgba_a);
        let frame_b = GlitchFrame::with_rgba(w, h, rgba_b);

        let u8_a: Vec<u8> = (0..n * 4).map(|i| ((i * 13 + 7) % 256) as u8).collect();
        let u8_b: Vec<u8> = (0..n * 4).map(|i| ((i * 29 + 19) % 256) as u8).collect();

        for tt in ALL_11 {
            let mut m = GlitchModuleInstance::new("tr", GlitchModuleKind::Transition);
            m.string_params.insert("transition_type".into(), tt.into());
            m.params.insert("preserve_endpoints".into(), 1.0);
            m.params.insert("severity".into(), 0.75);

            // f32 exact endpoint p=0.0 -> exact A
            let mut fa0 = frame_a_orig.clone();
            apply_glitch_transition_f32(&mut fa0, &frame_b, &m, 0.0, 42, h);
            assert_eq!(fa0.rgba, frame_a_orig.rgba, "f32 p=0 endpoint mismatch for {tt}");

            // f32 exact endpoint p=1.0 -> exact B
            let mut fa1 = frame_a_orig.clone();
            apply_glitch_transition_f32(&mut fa1, &frame_b, &m, 1.0, 42, h);
            assert_eq!(fa1.rgba, frame_b.rgba, "f32 p=1 endpoint mismatch for {tt}");

            // f32 midpoint p=0.5 -> finite & valid
            let mut fa_mid = frame_a_orig.clone();
            apply_glitch_transition_f32(&mut fa_mid, &frame_b, &m, 0.5, 42, h);
            assert!(
                fa_mid.rgba.iter().all(|p| p.iter().all(|v| v.is_finite())),
                "Non-finite pixel at midpoint for {tt}"
            );

            // u8 bit-for-bit endpoints
            let out0 = apply_glitch_transition_u8(&u8_a, &u8_b, w, h, 0.0, tt, 0.7, 42, 0.0, [36, 221, 235], None);
            assert_eq!(out0, u8_a, "u8 p=0 endpoint mismatch for {tt}");
            let out1 = apply_glitch_transition_u8(&u8_a, &u8_b, w, h, 1.0, tt, 0.7, 42, 0.0, [36, 221, 235], None);
            assert_eq!(out1, u8_b, "u8 p=1 endpoint mismatch for {tt}");
            let out_m = apply_glitch_transition_u8(&u8_a, &u8_b, w, h, 0.5, tt, 0.7, 42, 0.0, [36, 221, 235], None);
            assert_eq!(out_m.len(), u8_a.len());
        }

        // Mixed clip sizes & 1x1 safety
        let mut tiny_a = GlitchFrame::with_rgba(1, 1, vec![[0.2, 0.3, 0.4, 1.0]]);
        let big_b = GlitchFrame::with_rgba(7, 5, vec![[0.8, 0.7, 0.6, 1.0]; 35]);
        let m = GlitchModuleInstance::new("tr_tiny", GlitchModuleKind::Transition);
        apply_glitch_transition_f32(&mut tiny_a, &big_b, &m, 0.5, 7, 1080);
        assert!(tiny_a.rgba[0].iter().all(|v| v.is_finite()));
    }

    #[test]
    fn glt_060_resolve_handle_frame_policies() {
        for pol in ["freeze", "shorten", "fade", "error"] {
            assert_eq!(resolve_handle_frame(5, 0, 10, pol), Ok(5));
        }
        assert_eq!(resolve_handle_frame(-3, 0, 10, "freeze"), Ok(0));
        assert_eq!(resolve_handle_frame(25, 0, 10, "freeze"), Ok(10));
        assert_eq!(resolve_handle_frame(-3, 0, 10, "shorten"), Ok(0));
        assert_eq!(resolve_handle_frame(25, 0, 10, "fade"), Ok(10));
        assert!(resolve_handle_frame(-1, 0, 10, "error").is_err());
        assert!(resolve_handle_frame(11, 0, 10, "error").is_err());
        assert!(resolve_handle_frame(5, 10, 0, "freeze").is_err());
        assert!(resolve_handle_frame(5, 0, 10, "invalid_policy").is_err());
    }
}
