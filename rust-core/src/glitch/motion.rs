// SPDX-License-Identifier: GPL-3.0-or-later
//! Block-matching optical flow with occlusion/flat-region confidence and
//! deterministic Motion-Vector / Artistic Datamosh (`G-018`, §11.4, `GLT-038`, `GLT-050`, `GLT-054`).

use std::collections::HashMap;

use rayon::prelude::*;

use super::region::scale_ref_px;
use super::temporal::{
    linear_premul_to_u8_srgb, ring_budget_cap, sample_history_frame, u8_srgb_to_linear_premul,
};
use super::{
    euclid_mod, floor_div, mix_hash, parse_edge, parse_filter, sample_rgba_f32, signed_f32,
    unit_f32, EdgePolicy, GlitchFrame, GlitchModuleInstance, SampleFilter,
};
use crate::signal_fx::LayerTemporalState;

/// Upper bound on un-checkpointed motion replay frames for deterministic seek (`GLT-064`).
const MAX_MOTION_REPLAY_STEPS: i64 = 64;

/// Scene-cut mean per-channel difference threshold (`cross_cut == "reset"`).
const SCENE_CUT_DIFF_THRESHOLD: f32 = 0.45;

/// Perceptual monotone HDR-safe RGB feature map in `[0, 2)` for SAD block matching.
#[inline]
fn feat_rgb(p: [f32; 4]) -> [f32; 3] {
    #[inline]
    fn tone(x: f32) -> f32 {
        let c = if x.is_finite() { x.max(0.0) } else { 0.0 };
        if c <= 1.0 {
            c.sqrt()
        } else {
            1.0 + (c - 1.0) / (1.0 + (c - 1.0))
        }
    }
    [tone(p[0]), tone(p[1]), tone(p[2])]
}

/// Coarse-to-fine block-matching SAD optical flow (`G-018`, `GLT-038`, §11.4).
///
/// Returns `(grid_w, grid_h, Vec<[vx, vy, confidence]>)` in backward-gather convention:
/// `prev_pos = cur_pos - v`, so a foreground object translating `+8 px` right from
/// `prev -> cur` reports `vx ≈ +8.0` and `sample(prev, p - v)` aligns with the object.
///
/// `confidence` in `[0, 1]` combines match fidelity, local texture variance, and
/// best-vs-second-best SAD margin so occluded, flat, and ambiguous blocks report low confidence.
pub fn estimate_block_flow(
    prev_rgba: &[[f32; 4]],
    cur_rgba: &[[f32; 4]],
    w: u32,
    h: u32,
    block_size: u32,
    search_radius: i32,
) -> (u32, u32, Vec<[f32; 3]>) {
    let n = (w as usize).saturating_mul(h as usize);
    if w == 0 || h == 0 || prev_rgba.len() < n || cur_rgba.len() < n {
        return (0, 0, Vec::new());
    }

    let bs = block_size.clamp(1, 64).min(w.max(h)).max(1);
    let sr = search_radius.clamp(0, 64);
    let gw = w.div_ceil(bs).max(1);
    let gh = h.div_ceil(bs).max(1);

    let prev_f: Vec<[f32; 3]> = prev_rgba[..n].par_iter().map(|&p| feat_rgb(p)).collect();
    let cur_f: Vec<[f32; 3]> = cur_rgba[..n].par_iter().map(|&p| feat_rgb(p)).collect();
    let wi = w as i32;
    let hi = h as i32;

    let sample_step = if bs <= 8 {
        1u32
    } else if bs <= 20 {
        2u32
    } else {
        (bs / 8).max(2)
    };

    let eval_sad = |x0: u32, x1: u32, y0: u32, y1: u32, vx: i32, vy: i32| -> f32 {
        let mut sum = 0.0f32;
        let mut cnt = 0u32;
        let mut y = y0;
        while y < y1 {
            let py = y as i32 - vy;
            let row_c = (y as usize) * (w as usize);
            let py_oob = py < 0 || py >= hi;
            let py_c = py.clamp(0, hi - 1) as usize;
            let row_p = py_c * (w as usize);
            let mut x = x0;
            while x < x1 {
                let px = x as i32 - vx;
                let px_oob = px < 0 || px >= wi;
                let cf = cur_f[row_c + x as usize];
                let pf = prev_f[row_p + px.clamp(0, wi - 1) as usize];
                let mut diff =
                    ((cf[0] - pf[0]).abs() + (cf[1] - pf[1]).abs() + (cf[2] - pf[2]).abs())
                        * (1.0 / 3.0);
                if px_oob || py_oob {
                    // Penalize out-of-bounds gather so disoccluded borders do not falsely win
                    diff += 0.35;
                }
                sum += diff;
                cnt += 1;
                x += sample_step;
            }
            y += sample_step;
        }
        sum / cnt.max(1) as f32
    };

    let grid: Vec<[f32; 3]> = (0..(gw * gh))
        .into_par_iter()
        .map(|gi| {
            let gx = gi % gw;
            let gy = gi / gw;
            let x0 = gx * bs;
            let x1 = (x0 + bs).min(w);
            let y0 = gy * bs;
            let y1 = (y0 + bs).min(h);

            // Compute local texture variance in `cur` block
            let mut mean = [0.0f32; 3];
            let mut cnt = 0u32;
            let mut y = y0;
            while y < y1 {
                let row = (y as usize) * (w as usize);
                let mut x = x0;
                while x < x1 {
                    let c = cur_f[row + x as usize];
                    mean[0] += c[0];
                    mean[1] += c[1];
                    mean[2] += c[2];
                    cnt += 1;
                    x += sample_step;
                }
                y += sample_step;
            }
            let inv_cnt = 1.0 / cnt.max(1) as f32;
            mean[0] *= inv_cnt;
            mean[1] *= inv_cnt;
            mean[2] *= inv_cnt;

            let mut var = 0.0f32;
            let mut y = y0;
            while y < y1 {
                let row = (y as usize) * (w as usize);
                let mut x = x0;
                while x < x1 {
                    let c = cur_f[row + x as usize];
                    let d0 = c[0] - mean[0];
                    let d1 = c[1] - mean[1];
                    let d2 = c[2] - mean[2];
                    var += (d0 * d0 + d1 * d1 + d2 * d2) * (1.0 / 3.0);
                    x += sample_step;
                }
                y += sample_step;
            }
            var *= inv_cnt;

            // Flat / textureless block: motion is inherently ambiguous -> zero vector, zero confidence
            if var <= 1e-6 || sr == 0 {
                return [0.0, 0.0, 0.0];
            }

            // Stage 1: Coarse search (step 2 when sr > 4, exhaustive step 1 otherwise)
            let coarse_step = if sr > 4 { 2 } else { 1 };
            let mut top3: [(f32, i32, i32); 3] = [
                (f32::INFINITY, 0, 0),
                (f32::INFINITY, 0, 0),
                (f32::INFINITY, 0, 0),
            ];
            let mut coarse_records: Vec<(f32, i32, i32)> = Vec::new();

            let consider = |sad: f32, vx: i32, vy: i32, top: &mut [(f32, i32, i32); 3]| {
                // Tiny deterministic tie-breaker preferring smaller displacement magnitude
                let score = sad + 1e-5 * (vx.abs() + vy.abs()) as f32;
                if score < top[0].0 {
                    top[2] = top[1];
                    top[1] = top[0];
                    top[0] = (score, vx, vy);
                } else if score < top[1].0 {
                    top[2] = top[1];
                    top[1] = (score, vx, vy);
                } else if score < top[2].0 {
                    top[2] = (score, vx, vy);
                }
            };

            let sad_zero = eval_sad(x0, x1, y0, y1, 0, 0);
            consider(sad_zero, 0, 0, &mut top3);
            coarse_records.push((sad_zero, 0, 0));

            let mut vy = -sr;
            while vy <= sr {
                let mut vx = -sr;
                while vx <= sr {
                    if vx != 0 || vy != 0 {
                        let sad = eval_sad(x0, x1, y0, y1, vx, vy);
                        consider(sad, vx, vy, &mut top3);
                        coarse_records.push((sad, vx, vy));
                    }
                    vx += coarse_step;
                }
                vy += coarse_step;
            }

            // Stage 2: Fine 1-px refinement around top coarse candidates
            let mut best_vx = top3[0].1;
            let mut best_vy = top3[0].2;
            let mut best_sad = eval_sad(x0, x1, y0, y1, best_vx, best_vy);
            let mut best_score = best_sad + 1e-5 * (best_vx.abs() + best_vy.abs()) as f32;

            if coarse_step > 1 {
                for &(cscore, cvx, cvy) in &top3 {
                    if !cscore.is_finite() || cvx.abs() > sr || cvy.abs() > sr {
                        continue;
                    }
                    for dy in -2..=2 {
                        let ny = cvy + dy;
                        if ny < -sr || ny > sr {
                            continue;
                        }
                        for dx in -2..=2 {
                            let nx = cvx + dx;
                            if nx < -sr || nx > sr {
                                continue;
                            }
                            let sad = eval_sad(x0, x1, y0, y1, nx, ny);
                            let score = sad + 1e-5 * (nx.abs() + ny.abs()) as f32;
                            if score < best_score {
                                best_score = score;
                                best_sad = sad;
                                best_vx = nx;
                                best_vy = ny;
                            }
                        }
                    }
                }
            }

            // Compute second-best SAD among distant candidates (Chebyshev distance >= 2 from winner)
            let mut second_sad = f32::INFINITY;
            for &(sad, vx, vy) in &coarse_records {
                if (vx - best_vx).abs().max((vy - best_vy).abs()) >= 2 && sad < second_sad {
                    second_sad = sad;
                }
            }
            if !second_sad.is_finite() {
                second_sad = sad_zero;
            }

            // Evaluate axis-aligned ±2 neighbors around winner for 1D-edge vs flat/periodic discrimination
            let sad_xp = eval_sad(x0, x1, y0, y1, (best_vx + 2).min(sr), best_vy);
            let sad_xm = eval_sad(x0, x1, y0, y1, (best_vx - 2).max(-sr), best_vy);
            let sad_yp = eval_sad(x0, x1, y0, y1, best_vx, (best_vy + 2).min(sr));
            let sad_ym = eval_sad(x0, x1, y0, y1, best_vx, (best_vy - 2).max(-sr));
            let x_ring = 0.5 * (sad_xp + sad_xm);
            let y_ring = 0.5 * (sad_yp + sad_ym);
            let x_margin = ((x_ring - best_sad) / (x_ring + 0.02)).clamp(0.0, 1.0);
            let y_margin = ((y_ring - best_sad) / (y_ring + 0.02)).clamp(0.0, 1.0);

            // Genuine confidence combining texture variance, match fidelity, and SAD uniqueness margin
            let var_conf = (var / (var + 0.0005)).clamp(0.0, 1.0);
            let match_conf = (1.0 - best_sad / 0.24).clamp(0.0, 1.0);
            let margin_2d = ((second_sad - best_sad) / (second_sad + 0.02)).clamp(0.0, 1.0);
            let zero_diff = ((sad_zero - best_sad) / (sad_zero + 0.02)).clamp(0.0, 1.0);
            let margin_conf = margin_2d.max(0.70 * zero_diff * x_margin.max(y_margin));

            let confidence = (var_conf * match_conf * margin_conf.sqrt()).clamp(0.0, 1.0);

            // Optional sub-pixel parabolic refinement when not already an exact integer match
            let mut out_vx = best_vx as f32;
            let mut out_vy = best_vy as f32;
            if best_sad > 1e-5 && best_vx > -sr && best_vx < sr {
                let sm = eval_sad(x0, x1, y0, y1, best_vx - 1, best_vy);
                let sp = eval_sad(x0, x1, y0, y1, best_vx + 1, best_vy);
                let denom = sm - 2.0 * best_sad + sp;
                if denom > 1e-5 && best_sad < sm && best_sad < sp {
                    out_vx += (0.5 * (sm - sp) / denom).clamp(-0.5, 0.5);
                }
            }
            if best_sad > 1e-5 && best_vy > -sr && best_vy < sr {
                let sm = eval_sad(x0, x1, y0, y1, best_vx, best_vy - 1);
                let sp = eval_sad(x0, x1, y0, y1, best_vx, best_vy + 1);
                let denom = sm - 2.0 * best_sad + sp;
                if denom > 1e-5 && best_sad < sm && best_sad < sp {
                    out_vy += (0.5 * (sm - sp) / denom).clamp(-0.5, 0.5);
                }
            }

            [out_vx, out_vy, confidence]
        })
        .collect();

    (gw, gh, grid)
}

/// Deterministic mean per-channel difference in `[0, 1]` between two linear frames for scene-cut detection.
fn mean_frame_diff(a: &[[f32; 4]], b: &[[f32; 4]]) -> f32 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }
    let stride = (n / 4096).max(1);
    let mut sum = 0.0f64;
    let mut cnt = 0u64;
    let mut i = 0usize;
    while i < n {
        let pa = a[i];
        let pb = b[i];
        let dr = (pa[0].clamp(0.0, 1.0) - pb[0].clamp(0.0, 1.0)).abs();
        let dg = (pa[1].clamp(0.0, 1.0) - pb[1].clamp(0.0, 1.0)).abs();
        let db = (pa[2].clamp(0.0, 1.0) - pb[2].clamp(0.0, 1.0)).abs();
        sum += ((dr + dg + db) * (1.0 / 3.0)) as f64;
        cnt += 1;
        i += stride;
    }
    (sum / cnt.max(1) as f64) as f32
}

#[inline]
fn block_span(idx: u32, count: u32, extent: u32) -> (u32, u32) {
    let c0 = ((idx as f64 / count.max(1) as f64) * extent as f64).floor() as u32;
    let c1 = if idx + 1 >= count {
        extent
    } else {
        (((idx + 1) as f64 / count.max(1) as f64) * extent as f64).floor() as u32
    };
    (c0.min(extent), c1.clamp(c0.min(extent), extent))
}

struct MotionStepParams<'a> {
    mode: &'a str,
    cross_cut: &'a str,
    cols: u32,
    rows: u32,
    amount: f32,
    coverage: f32,
    vector_gain: f32,
    angle_rad: f32,
    quant_px: f32,
    jitter_px: f32,
    residual_gain: f32,
    retention: f32,
    confidence_thresh: f32,
    hold_frames: i64,
    freeze_vectors: bool,
    filter: SampleFilter,
    edge: EdgePolicy,
    flow_bs: u32,
    search_r: i32,
}

/// Execute one deterministic recurrence step of Motion Damage from `(prev_input, prev_processed)` to `cur_input`.
/// Optionally writes `flow_debug`, `damage_mask`, `displacement`, and `region_ids` when rendering the final target frame.
#[allow(clippy::too_many_arguments)]
fn run_motion_step(
    prev_input: &[[f32; 4]],
    prev_processed: &[[f32; 4]],
    cur_input: &[[f32; 4]],
    w: u32,
    h: u32,
    step_frame: i64,
    mod_seed: u32,
    p: &MotionStepParams<'_>,
    frozen_flow: Option<&(u32, u32, Vec<[f32; 3]>)>,
    mut debug_out: Option<(&mut Vec<[f32; 2]>, &mut Vec<f32>, &mut Vec<[f32; 2]>, &mut Vec<u32>)>,
) -> Vec<[f32; 4]> {
    let n = (w as usize).saturating_mul(h as usize);
    if n == 0 || cur_input.len() != n {
        return cur_input.to_vec();
    }

    // Scene-cut detection: reset prediction cleanly on hard cut unless cross_cut == "continue"
    if p.cross_cut != "continue" && mean_frame_diff(prev_input, cur_input) > SCENE_CUT_DIFF_THRESHOLD
    {
        if let Some((ref mut flow_dbg, _, _, _)) = debug_out {
            flow_dbg.fill([0.0, 0.0]);
        }
        return cur_input.to_vec();
    }

    let is_mv_mode = p.mode == "motion_vector";
    let owned_flow = if is_mv_mode && frozen_flow.is_none() {
        Some(estimate_block_flow(
            prev_input,
            cur_input,
            w,
            h,
            p.flow_bs,
            p.search_r,
        ))
    } else {
        None
    };
    let flow_ref = if is_mv_mode {
        frozen_flow.or(owned_flow.as_ref())
    } else {
        None
    };

    let (sin_a, cos_a) = p.angle_rad.sin_cos();
    let vec_epoch = if p.freeze_vectors {
        floor_div(step_frame, (p.hold_frames * 4).max(8)) as u32
    } else {
        floor_div(step_frame, p.hold_frames.max(1)) as u32
    };

    let mut out = cur_input.to_vec();
    let wi = w as usize;

    // Partition block rows into strictly disjoint horizontal bands for safe parallel execution
    let mut bands: Vec<(
        u32,
        u32,
        u32,
        &mut [[f32; 4]],
        Option<(&mut [[f32; 2]], &mut [f32], &mut [[f32; 2]], &mut [u32])>,
    )> = Vec::with_capacity(p.rows as usize);

    let mut rest_out = out.as_mut_slice();
    let mut rest_dbg = debug_out.map(|(f, dm, dp, ri)| {
        (
            f.as_mut_slice(),
            dm.as_mut_slice(),
            dp.as_mut_slice(),
            ri.as_mut_slice(),
        )
    });
    let mut cur_y = 0u32;

    for by in 0..p.rows {
        let (y0, y1) = block_span(by, p.rows, h);
        if y1 <= y0 {
            continue;
        }
        let skip = ((y0 - cur_y) as usize) * wi;
        let take = ((y1 - y0) as usize) * wi;
        let (_, o1) = rest_out.split_at_mut(skip);
        let (s_out, o2) = o1.split_at_mut(take);
        rest_out = o2;

        let dbg_band = if let Some((rf, rdm, rdp, rri)) = rest_dbg.take() {
            let (_, f1) = rf.split_at_mut(skip);
            let (sf, f2) = f1.split_at_mut(take);
            let (_, dm1) = rdm.split_at_mut(skip);
            let (sdm, dm2) = dm1.split_at_mut(take);
            let (_, dp1) = rdp.split_at_mut(skip);
            let (sdp, dp2) = dp1.split_at_mut(take);
            let (_, ri1) = rri.split_at_mut(skip);
            let (sri, ri2) = ri1.split_at_mut(take);
            rest_dbg = Some((f2, dm2, dp2, ri2));
            Some((sf, sdm, sdp, sri))
        } else {
            None
        };
        cur_y = y1;
        bands.push((by, y0, y1, s_out, dbg_band));
    }

    bands
        .into_par_iter()
        .for_each(|(by, y0, y1, s_out, mut dbg_band)| {
            for bx in 0..p.cols {
                let (x0, x1) = block_span(bx, p.cols, w);
                if x1 <= x0 {
                    continue;
                }
                let bid = by * p.cols + bx;
                let r_sel = unit_f32(mix_hash(&[mod_seed, vec_epoch, bid, 0x4D44_5345]));
                let selected = p.coverage >= 0.9999 || (p.coverage > 0.0 && r_sel < p.coverage);

                let (v_base, conf) = if let Some((gw, gh, ref fgrid)) = flow_ref {
                    if *gw > 0 && *gh > 0 {
                        let cx = (x0 + x1) / 2;
                        let cy = (y0 + y1) / 2;
                        let gx = (cx / p.flow_bs).min(*gw - 1);
                        let gy = (cy / p.flow_bs).min(*gh - 1);
                        let [fx, fy, fc] = fgrid[(gy * *gw + gx) as usize];
                        ([fx, fy], fc)
                    } else {
                        ([0.0, 0.0], 0.0)
                    }
                } else {
                    ([0.0, 0.0], 1.0)
                };

                let conf_ok = !is_mv_mode || conf >= p.confidence_thresh;

                let corr_x =
                    signed_f32(mix_hash(&[mod_seed, vec_epoch, bid, 0x4D56_5831])) * p.jitter_px;
                let corr_y =
                    signed_f32(mix_hash(&[mod_seed, vec_epoch, bid, 0x4D56_5932])) * p.jitter_px;

                let rot_x = v_base[0] * cos_a - v_base[1] * sin_a;
                let rot_y = v_base[0] * sin_a + v_base[1] * cos_a;
                let mut vx_p = p.vector_gain * rot_x + corr_x;
                let mut vy_p = p.vector_gain * rot_y + corr_y;

                if p.quant_px > 0.001 {
                    let q = p.quant_px.max(0.5);
                    vx_p = (vx_p / q).round() * q;
                    vy_p = (vy_p / q).round() * q;
                }

                if !selected || !conf_ok {
                    if let Some((ref mut flow_dbg, _, _, ref mut reg_ids)) = dbg_band {
                        let dbg_v = if is_mv_mode && conf_ok {
                            v_base
                        } else {
                            [0.0, 0.0]
                        };
                        for y in y0..y1 {
                            let lrow = ((y - y0) as usize) * wi;
                            for x in x0..x1 {
                                let li = lrow + x as usize;
                                reg_ids[li] = bid;
                                flow_dbg[li] = dbg_v;
                            }
                        }
                    }
                    continue;
                }

                let m = p.amount;
                let inv_m = 1.0 - m;
                let v_ref = if is_mv_mode { v_base } else { [0.0, 0.0] };

                for y in y0..y1 {
                    let row = (y as usize) * wi;
                    let lrow = ((y - y0) as usize) * wi;
                    for x in x0..x1 {
                        let i = row + x as usize;
                        let li = lrow + x as usize;
                        let cur = cur_input[i];

                        let pred = sample_rgba_f32(
                            prev_processed,
                            w,
                            h,
                            x as f32 - vx_p,
                            y as f32 - vy_p,
                            p.filter,
                            p.edge,
                        );
                        let prev_ref = sample_rgba_f32(
                            prev_input,
                            w,
                            h,
                            x as f32 - v_ref[0],
                            y as f32 - v_ref[1],
                            p.filter,
                            p.edge,
                        );

                        let mut damaged = [0.0f32; 4];
                        for ch in 0..3 {
                            let resid = cur[ch] - prev_ref[ch];
                            damaged[ch] =
                                (pred[ch] * p.retention + p.residual_gain * resid).max(0.0);
                        }
                        damaged[3] = (pred[3] * p.retention + cur[3] * (1.0 - p.retention))
                            .clamp(0.0, 1.0);

                        s_out[li] = [
                            inv_m * cur[0] + m * damaged[0],
                            inv_m * cur[1] + m * damaged[1],
                            inv_m * cur[2] + m * damaged[2],
                            inv_m * cur[3] + m * damaged[3],
                        ];

                        if let Some((
                            ref mut flow_dbg,
                            ref mut dmg_mask,
                            ref mut disp,
                            ref mut reg_ids,
                        )) = dbg_band
                        {
                            reg_ids[li] = bid;
                            flow_dbg[li] = [vx_p, vy_p];
                            disp[li] = [vx_p, vy_p];
                            dmg_mask[li] = dmg_mask[li].max(m);
                        }
                    }
                }
            }
        });

    out
}

/// Apply Motion-Vector / Artistic Datamosh (`G-018`, §11.4, `GLT-038`, `GLT-050`, `GLT-054`).
///
/// - Supports `"artistic"` (procedural block vectors + previous-frame reuse + residual) and
///   `"motion_vector"` (optical flow + rotation/gain/quantization/jitter + occlusion confidence fallback).
/// - Deterministic resync every `resync_interval` frames or when `reset_now` is true.
/// - Scene-cut detection (`cross_cut == "reset"` vs `"continue"`).
/// - Deterministically replays from `history` on direct seeks so seek matches sequential play bit-for-bit.
/// - Populates `frame.flow_debug`, `frame.damage_mask`, `frame.displacement`, and `frame.region_ids`.
pub fn apply_motion_damage(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    ref_h: u32,
    clock_f: i64,
    history: Option<&HashMap<i64, Vec<[f32; 4]>>>,
    temporal_state: Option<&mut LayerTemporalState>,
    reset_now: bool,
) {
    let w = frame.width;
    let h = frame.height;
    let n = (w as usize).saturating_mul(h as usize);
    if w == 0 || h == 0 || frame.rgba.len() != n {
        return;
    }

    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    if amount <= 1e-5 {
        return;
    }

    let mode = module.str_param("mode", "artistic");
    let cross_cut = module.str_param("cross_cut", "reset");
    let filter = parse_filter(module.str_param("sampling", "nearest"));
    let edge = parse_edge(module.str_param("edge_mode", "clamp"));
    let boundary = module.str_param("boundary", "hold");
    let loop_period = module.param("loop_period", 0.0).round().max(0.0) as u32;

    let bw_ref = module.param("block_w", 32.0).round().clamp(1.0, 2048.0) as u32;
    let bh_ref = module.param("block_h", 16.0).round().clamp(1.0, 2048.0) as u32;
    let ref_h_safe = ref_h.max(1);
    let ref_w = ((w as f64 / h.max(1) as f64) * ref_h_safe as f64)
        .round()
        .max(1.0) as u32;
    let cols = ref_w.div_ceil(bw_ref).clamp(1, 256).min(w);
    let rows = ref_h_safe.div_ceil(bh_ref).clamp(1, 256).min(h);

    let coverage = module.param("coverage", 0.18).clamp(0.0, 1.0);
    let vector_gain = module.param("vector_gain", 1.4).clamp(0.0, 8.0);
    let angle_rad = module
        .param("vector_angle_deg", 0.0)
        .clamp(-180.0, 180.0)
        .to_radians();
    let quant_raw = module.param("vector_quant", 0.0).max(0.0);
    let quant_px = if quant_raw > 0.0 {
        scale_ref_px(quant_raw, h, ref_h_safe).max(0.5)
    } else {
        0.0
    };
    let jitter_px = scale_ref_px(module.param("vector_jitter", 8.0).max(0.0), h, ref_h_safe);
    let residual_gain = module.param("residual_gain", 0.35).clamp(-2.0, 4.0);
    let retention = module.param("retention", 0.75).clamp(0.0, 1.0);
    let confidence_thresh = module.param("confidence_thresh", 0.30).clamp(0.0, 1.0);
    let resync_interval = module.param("resync_interval", 0.0).round().max(0.0) as i64;
    let hold_frames = module.param("hold_frames", 2.0).round().clamp(1.0, 120.0) as i64;
    let freeze_vectors = module.param("freeze_vectors", 0.0) > 0.5;

    let flow_bs = (scale_ref_px(bw_ref as f32, h, ref_h_safe).round() as u32)
        .clamp(8, 32)
        .min(w.max(h))
        .max(1);
    let search_r = (scale_ref_px(16.0, h, ref_h_safe).round() as i32).clamp(12, 24);

    let orig = frame.rgba.clone();

    // Hard resync on target frame restores exact clean input!
    let is_target_resync =
        reset_now || (resync_interval > 0 && clock_f > 0 && euclid_mod(clock_f, resync_interval) == 0);
    if is_target_resync {
        frame.flow_debug.fill([0.0, 0.0]);
        if let Some(st) = temporal_state {
            if clock_f >= 0 {
                let in_u8 = linear_premul_to_u8_srgb(&orig);
                let cap = ring_budget_cap(w, h, 8);
                let prev_last = st.last_frame_idx;
                st.record_ring_input(clock_f as u32, clock_f as f64 / 30.0, &in_u8, w, h, cap);
                st.last_frame_idx = prev_last;
                st.commit_io(clock_f as u32, Some(in_u8.clone()), Some(in_u8));
            }
        }
        return;
    }

    let step_params = MotionStepParams {
        mode,
        cross_cut,
        cols,
        rows,
        amount,
        coverage,
        vector_gain,
        angle_rad,
        quant_px,
        jitter_px,
        residual_gain,
        retention,
        confidence_thresh,
        hold_frames,
        freeze_vectors,
        filter,
        edge,
        flow_bs,
        search_r,
    };

    // Path A: Deterministic pure-f32 replay from `history` map (bit-identical across direct seek & sequential play! `GLT-050`)
    if let Some(hist) = history {
        let mut prior_keys: Vec<i64> = hist
            .iter()
            .filter_map(|(&k, v)| if k < clock_f && v.len() == n { Some(k) } else { None })
            .collect();
        prior_keys.sort_unstable();

        if !prior_keys.is_empty() {
            // Determine deterministic replay start frame (resync boundary or earliest bounded frame)
            let min_start = if resync_interval > 0 {
                let resync_f = floor_div(clock_f, resync_interval) * resync_interval;
                resync_f.max(clock_f.saturating_sub(MAX_MOTION_REPLAY_STEPS))
            } else {
                clock_f.saturating_sub(MAX_MOTION_REPLAY_STEPS)
            };

            let start_f = prior_keys
                .iter()
                .copied()
                .find(|&k| k >= min_start)
                .unwrap_or(*prior_keys.last().unwrap());

            let init_buf = sample_history_frame(
                Some(hist),
                None,
                start_f,
                clock_f,
                &orig,
                w,
                h,
                boundary,
                loop_period,
            )
            .unwrap_or_else(|| orig.clone());

            let mut prev_input = init_buf.clone();
            let mut prev_processed = init_buf;

            // Optional deterministic frozen anchor flow when `freeze_vectors` is enabled
            let mut cached_frozen: Option<(i64, (u32, u32, Vec<[f32; 3]>))> = None;

            for f in (start_f + 1)..=clock_f {
                let is_final = f == clock_f;
                // Fetch input frame `f` (skipping holes if history is sparse, always running final `clock_f`)
                let cur_buf_opt = if is_final {
                    Some(orig.clone())
                } else {
                    hist.get(&f).filter(|v| v.len() == n).cloned()
                };
                let Some(cur_buf) = cur_buf_opt else {
                    continue;
                };

                let is_resync = resync_interval > 0 && f > 0 && euclid_mod(f, resync_interval) == 0;
                if is_resync {
                    prev_input = cur_buf.clone();
                    prev_processed = cur_buf;
                    continue;
                }

                let frozen_ref = if mode == "motion_vector" && freeze_vectors {
                    let anchor_f = floor_div(f, hold_frames) * hold_frames;
                    let need_compute = cached_frozen.as_ref().map(|(af, _)| *af != anchor_f).unwrap_or(true);
                    if need_compute {
                        let (a_prev, a_cur): (&[[f32; 4]], &[[f32; 4]]) = if anchor_f > start_f {
                            let ac = hist
                                .get(&anchor_f)
                                .filter(|v| v.len() == n)
                                .map(|v| v.as_slice())
                                .unwrap_or(&cur_buf);
                            let ap = hist
                                .get(&(anchor_f - 1))
                                .filter(|v| v.len() == n)
                                .map(|v| v.as_slice())
                                .unwrap_or(&prev_input);
                            (ap, ac)
                        } else {
                            let ap = hist
                                .get(&start_f)
                                .filter(|v| v.len() == n)
                                .map(|v| v.as_slice())
                                .unwrap_or(&prev_input);
                            let ac = hist
                                .get(&(start_f + 1))
                                .filter(|v| v.len() == n)
                                .map(|v| v.as_slice())
                                .unwrap_or(&cur_buf);
                            (ap, ac)
                        };
                        let fl = estimate_block_flow(a_prev, a_cur, w, h, flow_bs, search_r);
                        cached_frozen = Some((anchor_f, fl));
                    }
                    cached_frozen.as_ref().map(|(_, fl)| fl)
                } else {
                    None
                };

                let next_out = if is_final {
                    run_motion_step(
                        &prev_input,
                        &prev_processed,
                        &cur_buf,
                        w,
                        h,
                        f,
                        mod_seed,
                        &step_params,
                        frozen_ref,
                        Some((
                            &mut frame.flow_debug,
                            &mut frame.damage_mask,
                            &mut frame.displacement,
                            &mut frame.region_ids,
                        )),
                    )
                } else {
                    run_motion_step(
                        &prev_input,
                        &prev_processed,
                        &cur_buf,
                        w,
                        h,
                        f,
                        mod_seed,
                        &step_params,
                        frozen_ref,
                        None,
                    )
                };

                prev_input = cur_buf;
                prev_processed = next_out;
            }

            frame.rgba = prev_processed;

            // Keep temporal_state synchronized for UI diagnostics when provided
            if let Some(st) = temporal_state {
                if clock_f >= 0 {
                    let in_u8 = linear_premul_to_u8_srgb(&orig);
                    let out_u8 = linear_premul_to_u8_srgb(&frame.rgba);
                    let cap = ring_budget_cap(w, h, 8);
                    let prev_last = st.last_frame_idx;
                    st.record_ring_input(clock_f as u32, clock_f as f64 / 30.0, &in_u8, w, h, cap);
                    st.last_frame_idx = prev_last;
                    st.commit_io(clock_f as u32, Some(in_u8), Some(out_u8));
                    if (clock_f as u32) % 15 == 0 {
                        st.save_checkpoint(clock_f as u32, 16);
                    }
                }
            }
            return;
        }
    }

    // Path B: Stateful live fallback via `LayerTemporalState` (same-frame idempotent, backward-seek safe)
    if let Some(st) = temporal_state {
        if clock_f >= 0 {
            let cf_u32 = clock_f as u32;
            let expected_bytes = n * 4;
            if st.w != w || st.h != h {
                st.clear();
                st.w = w;
                st.h = h;
            } else if st.last_frame_idx.map(|lf| cf_u32 < lf).unwrap_or(false) {
                // Backward seek -> restore nearest checkpoint <= cf_u32 or reset cleanly
                if st.restore_nearest_checkpoint(cf_u32, w, h).is_none() {
                    st.clear();
                    st.w = w;
                    st.h = h;
                }
            }

            let prev_in_opt = st
                .prev_input_before(cf_u32, expected_bytes)
                .map(|b| u8_srgb_to_linear_premul(b, n));
            let prev_out_opt = st
                .prev_output_before(cf_u32, expected_bytes)
                .map(|b| u8_srgb_to_linear_premul(b, n));

            if let Some(prev_in) = prev_in_opt {
                let prev_proc = prev_out_opt.unwrap_or_else(|| prev_in.clone());
                let out = run_motion_step(
                    &prev_in,
                    &prev_proc,
                    &orig,
                    w,
                    h,
                    clock_f,
                    mod_seed,
                    &step_params,
                    None,
                    Some((
                        &mut frame.flow_debug,
                        &mut frame.damage_mask,
                        &mut frame.displacement,
                        &mut frame.region_ids,
                    )),
                );
                frame.rgba = out;
            }

            let in_u8 = linear_premul_to_u8_srgb(&orig);
            let out_u8 = linear_premul_to_u8_srgb(&frame.rgba);
            let cap = ring_budget_cap(w, h, 8);
            let prev_last = st.last_frame_idx;
            st.record_ring_input(cf_u32, clock_f as f64 / 30.0, &in_u8, w, h, cap);
            st.last_frame_idx = prev_last;
            st.commit_io(cf_u32, Some(in_u8), Some(out_u8));
            if cf_u32 % 15 == 0 {
                st.save_checkpoint(cf_u32, 16);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glitch::settings::GlitchModuleKind;

    /// Build a textured foreground block translating by `(dx, dy)` on a dark background,
    /// plus an optional occluded patch that appears only in `cur`.
    fn make_translating_scene(
        w: u32,
        h: u32,
        obj_x: i32,
        obj_y: i32,
        obj_sz: i32,
        occluder: Option<(i32, i32, i32)>,
    ) -> Vec<[f32; 4]> {
        let mut buf = vec![[0.02, 0.02, 0.03, 1.0]; (w * h) as usize];
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let lx = x - obj_x;
                let ly = y - obj_y;
                if lx >= 0 && lx < obj_sz && ly >= 0 && ly < obj_sz {
                    // Rich 2D non-periodic texture inside moving object
                    let checker = ((lx / 3) ^ (ly / 3)) & 1;
                    let gx = lx as f32 / obj_sz.max(1) as f32;
                    let gy = ly as f32 / obj_sz.max(1) as f32;
                    let c = if checker == 0 { 0.85 } else { 0.25 };
                    buf[(y as u32 * w + x as u32) as usize] = [c * gx + 0.1, c * gy + 0.1, c, 1.0];
                }
                if let Some((ox, oy, osz)) = occluder {
                    if x >= ox && x < ox + osz && y >= oy && y < oy + osz {
                        // Brand-new high-contrast stripe occluder with no match in prev
                        let s = if ((x + y) & 1) == 0 { 1.0 } else { 0.0 };
                        buf[(y as u32 * w + x as u32) as usize] = [s, 1.0 - s, 0.0, 1.0];
                    }
                }
            }
        }
        buf
    }

    #[test]
    fn glt_038_block_flow_known_translation_and_occlusion_confidence() {
        let w = 96;
        let h = 64;
        // Foreground object moves +8 px right from prev -> cur
        let prev = make_translating_scene(w, h, 16, 16, 32, None);
        let cur = make_translating_scene(w, h, 24, 16, 32, Some((64, 16, 16)));

        let (gw, gh, flow) = estimate_block_flow(&prev, &cur, w, h, 16, 12);
        assert_eq!(gw, 6);
        assert_eq!(gh, 4);

        // Block covering x=32..48, y=16..32 (gx=2, gy=1) is fully inside the shifted textured object
        let obj_v = flow[(1 * gw + 2) as usize];
        assert!(
            (obj_v[0] - 8.0).abs() <= 0.5 && obj_v[1].abs() <= 0.5,
            "expected vx≈+8, vy≈0, got {:?}",
            obj_v
        );
        assert!(
            obj_v[2] >= 0.70,
            "expected high confidence on moving textured block, got {}",
            obj_v[2]
        );

        // Flat background block (gx=0, gy=0) -> zero confidence
        let flat_v = flow[0];
        assert!(flat_v[2] < 0.05, "expected flat block low conf, got {:?}", flat_v);

        // Newly occluded block at x=64..80, y=16..32 (gx=4, gy=1) -> low confidence!
        let occ_v = flow[(1 * gw + 4) as usize];
        assert!(
            occ_v[2] < 0.30,
            "expected occluded block confidence < 0.30, got {:?}",
            occ_v
        );
    }

    #[test]
    fn glt_050_motion_damage_seek_equivalence_resync_and_scene_cut() {
        let w = 64;
        let h = 48;
        let mut hist = HashMap::new();
        for f in 0..=6i64 {
            hist.insert(f, make_translating_scene(w, h, 8 + (f as i32) * 4, 8, 24, None));
        }

        let mut m = GlitchModuleInstance::new("md_test", GlitchModuleKind::MotionDamage);
        m.string_params.insert("mode".into(), "motion_vector".into());
        m.params.insert("coverage".into(), 1.0);
        m.params.insert("vector_gain".into(), 1.5);
        m.params.insert("vector_jitter".into(), 4.0);
        m.params.insert("retention".into(), 0.80);
        m.params.insert("resync_interval".into(), 0.0);

        // Sequential playback 0..=5 with temporal_state
        let mut st_seq = LayerTemporalState::default();
        let mut last_seq = GlitchFrame::with_rgba(w, h, hist[&0].clone());
        for f in 0..=5i64 {
            let mut cur = GlitchFrame::with_rgba(w, h, hist[&f].clone());
            apply_motion_damage(&mut cur, &m, 42, 1080, f, Some(&hist), Some(&mut st_seq), false);
            last_seq = cur;
        }

        // Direct seek to frame 5 with no prior temporal state
        let mut direct = GlitchFrame::with_rgba(w, h, hist[&5].clone());
        apply_motion_damage(&mut direct, &m, 42, 1080, 5, Some(&hist), None, false);
        assert_eq!(last_seq.rgba, direct.rgba);

        // Hard reset_now restores exact clean input
        let mut reset_f = GlitchFrame::with_rgba(w, h, hist[&5].clone());
        apply_motion_damage(&mut reset_f, &m, 42, 1080, 5, Some(&hist), None, true);
        assert_eq!(reset_f.rgba, hist[&5]);

        // Scene cut: black -> white with cross_cut == "reset" resets cleanly; "continue" smears!
        let mut cut_hist = HashMap::new();
        cut_hist.insert(0i64, vec![[0.05, 0.05, 0.05, 1.0]; (w * h) as usize]);
        cut_hist.insert(1i64, vec![[0.95, 0.95, 0.95, 1.0]; (w * h) as usize]);
        let mut m_cut = GlitchModuleInstance::new("md_cut", GlitchModuleKind::MotionDamage);
        m_cut.string_params.insert("mode".into(), "artistic".into());
        m_cut.string_params.insert("cross_cut".into(), "reset".into());
        m_cut.params.insert("coverage".into(), 1.0);

        let mut f_reset = GlitchFrame::with_rgba(w, h, cut_hist[&1].clone());
        apply_motion_damage(&mut f_reset, &m_cut, 7, 1080, 1, Some(&cut_hist), None, false);
        assert_eq!(f_reset.rgba, cut_hist[&1]);

        m_cut.string_params.insert("cross_cut".into(), "continue".into());
        let mut f_cont = GlitchFrame::with_rgba(w, h, cut_hist[&1].clone());
        apply_motion_damage(&mut f_cont, &m_cut, 7, 1080, 1, Some(&cut_hist), None, false);
        assert!(f_cont.rgba[0][0] < 0.85, "continue cross-cut should carry prediction");
    }

    #[test]
    fn glt_007_motion_odd_and_tiny_dimensions_no_panic() {
        let mut m = GlitchModuleInstance::new("md_tiny", GlitchModuleKind::MotionDamage);
        m.string_params.insert("mode".into(), "motion_vector".into());
        m.params.insert("coverage".into(), 1.0);
        for &(w, h) in &[(1, 1), (1, 17), (17, 1), (97, 65)] {
            let p0 = vec![[0.2, 0.4, 0.6, 1.0]; (w * h) as usize];
            let p1 = vec![[0.3, 0.5, 0.7, 1.0]; (w * h) as usize];
            let (gw, gh, fl) = estimate_block_flow(&p0, &p1, w, h, 16, 8);
            assert_eq!(fl.len(), (gw * gh) as usize);
            let mut hist = HashMap::new();
            hist.insert(0i64, p0);
            hist.insert(1i64, p1.clone());
            let mut f = GlitchFrame::with_rgba(w, h, p1);
            apply_motion_damage(&mut f, &m, 9, 1080, 1, Some(&hist), None, false);
            assert!(f.rgba.iter().all(|px| px.iter().all(|v| v.is_finite())));
        }
    }
}
