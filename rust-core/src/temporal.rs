//! Milestone 4 — Temporal History, Recursive Feedback, Time Displacement,
//! Optical Flow + Occlusion Check, Honest Loop Certification,
//! Spring/ADSR/Randomization Controls, and Pure-Rust Radix-2 FFT Audio Analysis
//! (Roadmap SYN-028..SYN-035, Acceptance R15, R29–R38).

use std::collections::HashMap;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::render_core::RenderContext;
use crate::signal::{evaluate_field_binding, finite_guard, hsv_to_rgb, resolve_param_field, FieldBinding, FieldSourceMap};
use crate::signal_fx::LayerTemporalState;

/// Helper: push input frame into isolated `LayerTemporalState::ring` idempotently for `frame_idx`.
fn push_ring_idempotent(st: &mut LayerTemporalState, w: u32, h: u32, ctx: &RenderContext, src_rgba: &[u8], max_ring: usize) {
    if st.w != w || st.h != h {
        st.clear();
        st.w = w;
        st.h = h;
    }
    if st.ring.back().map(|(f, _, _)| *f) == Some(ctx.frame_idx) {
        return;
    }
    if st.last_frame_idx.map(|lf| ctx.frame_idx < lf).unwrap_or(false) {
        // Non-monotonic seek backward -> reset ring so future frames never leak into past!
        st.ring.clear();
    }
    while st.ring.len() >= max_ring.max(2) {
        st.ring.pop_front();
    }
    st.ring.push_back((ctx.frame_idx, ctx.time_seconds, src_rgba.to_vec()));
    st.last_frame_idx = Some(ctx.frame_idx);
}

/// 1. `TemporalEcho` (SYN-028 + SYN-029 / R15, R31, R32):
/// Isolated per-instance history ring: Echo, Accumulate, Temporal Median, Pixel Age,
/// Motion Freeze, Shutter Blend, and Explicit Recursive Feedback with half-life & finite guard.
pub fn fx_temporal_echo(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
    state: Option<&mut LayerTemporalState>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let mode = strs.get("mode").map(|s| s.as_str()).unwrap_or("echo");
    let decay = finite_guard(nums.get("decay").copied().unwrap_or(0.75), 0.75).clamp(0.0, 0.98);
    let delay_frames = (finite_guard(nums.get("delay_frames").copied().unwrap_or(1.0), 1.0).round().clamp(1.0, 24.0) as usize).max(1);
    let window_frames = (finite_guard(nums.get("window_frames").copied().unwrap_or(6.0), 6.0).round().clamp(2.0, 24.0) as usize).max(2);
    let gain = finite_guard(nums.get("feedback_gain").copied().unwrap_or(0.82), 0.82).clamp(0.0, 0.99);
    let motion_thresh = finite_guard(nums.get("motion_thresh").copied().unwrap_or(0.08), 0.08).clamp(0.01, 0.5);

    // R15: zero feedback/decay in recursive_feedback or echo must be exact identity
    if (mode == "recursive_feedback" && gain <= 1e-6) || (mode == "echo" && decay <= 1e-6) {
        return src_rgba.to_vec();
    }

    let Some(st) = state else {
        return src_rgba.to_vec();
    };
    if mode != "recursive_feedback" {
        push_ring_idempotent(st, w, h, ctx, src_rgba, window_frames.max(delay_frames + 2));
        if st.ring.len() <= 1 {
            return src_rgba.to_vec();
        }
    }

    let mut out = vec![0u8; n * 4];
    match mode {
        "recursive_feedback" => {
            // Reset ring cleanly on resize or backward seek
            if st.w != w || st.h != h
                || st.ring.back().map(|(f, _, _)| ctx.frame_idx < *f).unwrap_or(false)
            {
                st.ring.clear();
                st.prev_output = None;
                st.prev_prev_output = None;
                st.w = w;
                st.h = h;
            }
            let is_same_frame = st.prev_output.as_ref().map(|(f, _)| *f == ctx.frame_idx).unwrap_or(false);
            // Tap recursive OUTPUT history at `delay_frames` frames ago (never raw input!)
            let prev_buf: Option<&[u8]> = if delay_frames > 1 {
                let base_len = if is_same_frame { st.ring.len().saturating_sub(1) } else { st.ring.len() };
                if base_len >= delay_frames {
                    st.ring.get(base_len - delay_frames).map(|(_, _, b)| b.as_slice())
                } else if is_same_frame {
                    st.prev_prev_output.as_ref().map(|(_, b)| b.as_slice())
                } else {
                    st.prev_output.as_ref().map(|(_, b)| b.as_slice())
                }
            } else if is_same_frame {
                st.prev_prev_output.as_ref().map(|(_, b)| b.as_slice())
            } else {
                st.prev_output.as_ref().map(|(_, b)| b.as_slice())
            };
            if let Some(prev) = prev_buf {
                if prev.len() == n * 4 {
                    out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                        let o = i * 4;
                        for c in 0..3 {
                            let s = src_rgba[o + c] as f32 / 255.0;
                            let p = prev[o + c] as f32 / 255.0;
                            let v = finite_guard(s * (1.0 - gain * 0.5) + p * gain, s);
                            // Soft rail clamp prevents divergence (R31)
                            let soft = (v / (1.0 + v.max(0.0) * 0.15)).clamp(0.0, 1.0);
                            px[c] = (soft * 255.0 + 0.5) as u8;
                        }
                        px[3] = src_rgba[o + 3];
                    });
                } else {
                    out.copy_from_slice(src_rgba);
                }
            } else {
                out.copy_from_slice(src_rgba);
            }
            if !is_same_frame {
                st.prev_prev_output = st.prev_output.take();
                st.prev_output = Some((ctx.frame_idx, out.clone()));
                st.ring.push_back((ctx.frame_idx, ctx.time_seconds, out.clone()));
                let cap = delay_frames.max(window_frames) + 2;
                while st.ring.len() > cap {
                    st.ring.pop_front();
                }
            }
        }
        "median" => {
            let frames: Vec<&[u8]> = st.ring.iter().map(|(_, _, b)| b.as_slice()).collect();
            let k = frames.len();
            out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let o = i * 4;
                for c in 0..3 {
                    let mut vals = [0u8; 24];
                    for (fi, fb) in frames.iter().take(24).enumerate() {
                        vals[fi] = fb[o + c];
                    }
                    let slice = &mut vals[..k.min(24)];
                    slice.sort_unstable();
                    px[c] = slice[slice.len() / 2];
                }
                px[3] = src_rgba[o + 3];
            });
        }
        "motion_freeze" => {
            let frames: Vec<&[u8]> = st.ring.iter().map(|(_, _, b)| b.as_slice()).collect();
            out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let o = i * 4;
                let mut best = [src_rgba[o], src_rgba[o + 1], src_rgba[o + 2]];
                let mut best_l = 0.2126 * best[0] as f32 + 0.7152 * best[1] as f32 + 0.0722 * best[2] as f32;
                for (fi, fb) in frames.iter().enumerate() {
                    let age = (frames.len() - 1 - fi) as i32;
                    let wgt = decay.powi(age);
                    let r = (fb[o] as f32 * wgt) as u8;
                    let g = (fb[o + 1] as f32 * wgt) as u8;
                    let b = (fb[o + 2] as f32 * wgt) as u8;
                    let l = 0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32;
                    if l > best_l {
                        best_l = l;
                        best = [r, g, b];
                    }
                }
                px[0] = best[0]; px[1] = best[1]; px[2] = best[2]; px[3] = src_rgba[o + 3];
            });
        }
        "pixel_age" => {
            let frames: Vec<&[u8]> = st.ring.iter().map(|(_, _, b)| b.as_slice()).collect();
            let nf = frames.len();
            out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let o = i * 4;
                let mut age = 0usize;
                for fi in (1..nf).rev() {
                    let dr = (frames[fi][o] as i32 - frames[fi - 1][o] as i32).abs();
                    let dg = (frames[fi][o + 1] as i32 - frames[fi - 1][o + 1] as i32).abs();
                    let db = (frames[fi][o + 2] as i32 - frames[fi - 1][o + 2] as i32).abs();
                    if (dr + dg + db) as f32 / 765.0 > motion_thresh {
                        break;
                    }
                    age += 1;
                }
                let norm_age = (age as f32 / (nf.saturating_sub(1).max(1)) as f32).clamp(0.0, 1.0);
                let (r, g, b) = hsv_to_rgb(0.62 - norm_age * 0.55, 0.85, 0.25 + 0.75 * (1.0 - norm_age * 0.6));
                px[0] = (r * 255.0 + 0.5) as u8;
                px[1] = (g * 255.0 + 0.5) as u8;
                px[2] = (b * 255.0 + 0.5) as u8;
                px[3] = src_rgba[o + 3];
            });
        }
        "shutter_blend" | "accumulate" => {
            let frames: Vec<&[u8]> = st.ring.iter().map(|(_, _, b)| b.as_slice()).collect();
            let inv = 1.0 / frames.len().max(1) as f32;
            out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let o = i * 4;
                let (mut sr, mut sg, mut sb) = (0.0f32, 0.0f32, 0.0f32);
                for fb in &frames {
                    sr += fb[o] as f32;
                    sg += fb[o + 1] as f32;
                    sb += fb[o + 2] as f32;
                }
                px[0] = (sr * inv + 0.5).clamp(0.0, 255.0) as u8;
                px[1] = (sg * inv + 0.5).clamp(0.0, 255.0) as u8;
                px[2] = (sb * inv + 0.5).clamp(0.0, 255.0) as u8;
                px[3] = src_rgba[o + 3];
            });
        }
        _ => {
            // "echo": exponentially weighted history trail
            let frames: Vec<&[u8]> = st.ring.iter().map(|(_, _, b)| b.as_slice()).collect();
            let nf = frames.len();
            let mut weights = Vec::with_capacity(nf);
            let mut wsum = 0.0f32;
            for fi in 0..nf {
                let age = (nf - 1 - fi) as i32;
                let wgt = decay.powi(age);
                weights.push(wgt);
                wsum += wgt;
            }
            let inv_w = 1.0 / wsum.max(1e-5);
            out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let o = i * 4;
                let (mut sr, mut sg, mut sb) = (0.0f32, 0.0f32, 0.0f32);
                for (fi, fb) in frames.iter().enumerate() {
                    let wgt = weights[fi];
                    sr += fb[o] as f32 * wgt;
                    sg += fb[o + 1] as f32 * wgt;
                    sb += fb[o + 2] as f32 * wgt;
                }
                px[0] = (sr * inv_w + 0.5).clamp(0.0, 255.0) as u8;
                px[1] = (sg * inv_w + 0.5).clamp(0.0, 255.0) as u8;
                px[2] = (sb * inv_w + 0.5).clamp(0.0, 255.0) as u8;
                px[3] = src_rgba[o + 3];
            });
        }
    }
    out
}

/// 2. `TimeDisplacement` (SYN-030 / R29): Spatial Time-Map pulling per-pixel frame lag from history ring.
pub fn fx_time_displacement(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    bindings: &[FieldBinding],
    sources: Option<&FieldSourceMap<'_>>,
    ctx: &RenderContext,
    state: Option<&mut LayerTemporalState>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let max_lag = nums.get("max_lag").copied().unwrap_or(16.0).round().clamp(1.0, 48.0) as usize;
    let map_kind = strs.get("map_kind").map(|s| s.as_str()).unwrap_or("wave");
    let freq = nums.get("freq").copied().unwrap_or(2.0).clamp(0.25, 16.0);
    let invert = nums.get("invert").copied().unwrap_or(0.0) >= 0.5;

    let Some(st) = state else {
        return src_rgba.to_vec();
    };
    push_ring_idempotent(st, w, h, ctx, src_rgba, max_lag + 1);
    let nf = st.ring.len();
    if nf <= 1 {
        return src_rgba.to_vec();
    }

    let field_map = resolve_param_field(bindings, "time_map", src_rgba, w, h, sources);
    let frames: Vec<&[u8]> = st.ring.iter().map(|(_, _, b)| b.as_slice()).collect();
    let inv_w = 1.0 / w.max(1) as f32;
    let inv_h = 1.0 / h.max(1) as f32;

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let ny = y as f32 * inv_h;
        for x in 0..wi {
            let nx = x as f32 * inv_w;
            let o = x * 4;
            let si = (y * wi + x) * 4;
            let mut t_norm = if let Some((ref tf, tb)) = field_map {
                evaluate_field_binding(0.5, tf.sample_aligned(x as u32, y as u32, w, h, tb.address), tb).clamp(0.0, 1.0)
            } else {
                match map_kind {
                    "horizontal" => nx,
                    "vertical" => ny,
                    "radial" => ((nx - 0.5).hypot(ny - 0.5) * 1.414).clamp(0.0, 1.0),
                    "luma" => (0.2126 * src_rgba[si] as f32 + 0.7152 * src_rgba[si + 1] as f32 + 0.0722 * src_rgba[si + 2] as f32) / 255.0,
                    _ => 0.5 + 0.5 * ((ny * freq) * std::f32::consts::TAU).sin(),
                }
            };
            if invert {
                t_norm = 1.0 - t_norm;
            }
            let lag_f = t_norm * (nf - 1) as f32;
            let idx_hi = (nf - 1).saturating_sub(lag_f.floor() as usize);
            let idx_lo = idx_hi.saturating_sub(1);
            let frac = lag_f - lag_f.floor();
            let fa = frames[idx_hi];
            let fb = frames[idx_lo];
            for c in 0..4 {
                let va = fa[si + c] as f32;
                let vb = fb[si + c] as f32;
                row[o + c] = (va + (vb - va) * frac + 0.5).clamp(0.0, 255.0) as u8;
            }
        }
    });
    out
}

/// 3. `OpticalFlowFx` (SYN-031 / R30): Fast block-matching forward/backward optical flow with occlusion reset.
pub fn fx_optical_flow(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
    state: Option<&mut LayerTemporalState>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let mode = strs.get("mode").map(|s| s.as_str()).unwrap_or("flow_feedback");
    let strength = finite_guard(nums.get("strength").copied().unwrap_or(0.85), 0.85).clamp(0.0, 3.0);
    let block_sz = (finite_guard(nums.get("block_size").copied().unwrap_or(12.0), 12.0).round().clamp(6.0, 32.0) as usize).max(6);
    let search_r = (finite_guard(nums.get("search_radius").copied().unwrap_or(6.0), 6.0).round().clamp(2.0, 14.0) as i32).max(2);

    let Some(st) = state else {
        return src_rgba.to_vec();
    };
    let backward_seek = st.prev_input.as_ref().map(|(f, _)| ctx.frame_idx < *f).unwrap_or(false);
    if st.w != w || st.h != h || backward_seek {
        st.clear();
        st.w = w;
        st.h = h;
    }
    let is_same_frame = st.prev_input.as_ref().map(|(f, _)| *f == ctx.frame_idx).unwrap_or(false);
    let prev_in = if is_same_frame {
        st.prev_prev_input.as_ref().map(|(_, b)| b.as_slice())
    } else {
        st.prev_input.as_ref().map(|(_, b)| b.as_slice())
    };
    let prev_out = if is_same_frame {
        st.prev_prev_output.as_ref().map(|(_, b)| b.as_slice())
    } else {
        st.prev_output.as_ref().map(|(_, b)| b.as_slice())
    };

    let Some(prev) = prev_in else {
        st.prev_input = Some((ctx.frame_idx, src_rgba.to_vec()));
        st.prev_output = Some((ctx.frame_idx, src_rgba.to_vec()));
        return src_rgba.to_vec();
    };
    if prev.len() != n * 4 {
        return src_rgba.to_vec();
    }

    // Coarse grid block-matching motion field `(vx, vy, conf)`
    let gw = (wi + block_sz - 1) / block_sz;
    let gh = (hi + block_sz - 1) / block_sz;
    let luma = |buf: &[u8], x: i32, y: i32| -> f32 {
        let cx = x.clamp(0, wi as i32 - 1) as usize;
        let cy = y.clamp(0, hi as i32 - 1) as usize;
        let i = (cy * wi + cx) * 4;
        0.2126 * buf[i] as f32 + 0.7152 * buf[i + 1] as f32 + 0.0722 * buf[i + 2] as f32
    };

    let grid: Vec<[f32; 3]> = (0..(gw * gh))
        .into_par_iter()
        .map(|gi| {
            let bx = (gi % gw) * block_sz + block_sz / 2;
            let by = (gi / gw) * block_sz + block_sz / 2;
            let mut best_dx = 0i32;
            let mut best_dy = 0i32;
            let mut best_sad = f32::INFINITY;
            for dy in (-search_r..=search_r).step_by(2) {
                for dx in (-search_r..=search_r).step_by(2) {
                    let mut sad = 0.0f32;
                    for oy in [-2i32, 0, 2] {
                        for ox in [-2i32, 0, 2] {
                            let c = luma(src_rgba, bx as i32 + ox, by as i32 + oy);
                            let p = luma(prev, bx as i32 + ox + dx, by as i32 + oy + dy);
                            sad += (c - p).abs();
                        }
                    }
                    if sad < best_sad {
                        best_sad = sad;
                        best_dx = dx;
                        best_dy = dy;
                    }
                }
            }
            // Occlusion confidence: high SAD => reset / occluded
            let conf = (1.0 - (best_sad / (9.0 * 65.0))).clamp(0.0, 1.0);
            [best_dx as f32, best_dy as f32, conf]
        })
        .collect();

    let fb_base = prev_out.filter(|b| b.len() == n * 4).unwrap_or(prev);
    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let gy = (y / block_sz).min(gh - 1);
        for x in 0..wi {
            let gx = (x / block_sz).min(gw - 1);
            let [vx, vy, conf] = grid[gy * gw + gx];
            let o = x * 4;
            let si = (y * wi + x) * 4;
            match mode {
                "flow_visualize" => {
                    let ang = vy.atan2(vx) / std::f32::consts::TAU;
                    let mag = (vx.hypot(vy) / (search_r as f32).max(1.0) * strength).clamp(0.0, 1.0);
                    let (r, g, b) = hsv_to_rgb(ang, 0.9, mag * conf);
                    row[o] = (r * 255.0 + 0.5) as u8;
                    row[o + 1] = (g * 255.0 + 0.5) as u8;
                    row[o + 2] = (b * 255.0 + 0.5) as u8;
                    row[o + 3] = src_rgba[si + 3];
                }
                "motion_warp" => {
                    let sx = (x as f32 + vx * strength * conf).clamp(0.0, (wi - 1) as f32) as usize;
                    let sy = (y as f32 + vy * strength * conf).clamp(0.0, (hi - 1) as f32) as usize;
                    let pi = (sy * wi + sx) * 4;
                    row[o..o + 4].copy_from_slice(&src_rgba[pi..pi + 4]);
                }
                _ => {
                    // "flow_feedback" / "motion_dither": advect previous output along motion vector, resetting on occlusion!
                    let sx = (x as f32 + vx * strength).clamp(0.0, (wi - 1) as f32) as usize;
                    let sy = (y as f32 + vy * strength).clamp(0.0, (hi - 1) as f32) as usize;
                    let pi = (sy * wi + sx) * 4;
                    let mix = (0.72 * conf * strength.min(1.0)).clamp(0.0, 0.92);
                    for c in 0..3 {
                        let cur = src_rgba[si + c] as f32;
                        let adv = fb_base[pi + c] as f32;
                        row[o + c] = (cur * (1.0 - mix) + adv * mix + 0.5).clamp(0.0, 255.0) as u8;
                    }
                    row[o + 3] = src_rgba[si + 3];
                }
            }
        }
    });

    if !is_same_frame {
        st.prev_prev_input = st.prev_input.take();
        st.prev_input = Some((ctx.frame_idx, src_rgba.to_vec()));
        st.prev_prev_output = st.prev_output.take();
        st.prev_output = Some((ctx.frame_idx, out.clone()));
    }
    out
}

/// 4. Honest Loop Certification (SYN-032 / R33–R34).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopCertification {
    ExactSeamless,
    ApproximateSeamless,
    NotCertified,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopCertReport {
    pub status: LoopCertification,
    pub max_channel_diff: u8,
    pub mean_abs_error: f64,
    pub psnr_db: f64,
    pub note: String,
}

pub fn certify_loop_frames(first_rgba: &[u8], wrap_rgba: &[u8]) -> LoopCertReport {
    if first_rgba.is_empty() || first_rgba.len() != wrap_rgba.len() {
        return LoopCertReport {
            status: LoopCertification::NotCertified,
            max_channel_diff: 255,
            mean_abs_error: 255.0,
            psnr_db: 0.0,
            note: "Frame buffers empty or mismatched".into(),
        };
    }
    let mut max_d = 0u8;
    let mut sum_abs = 0u64;
    let mut sum_sq = 0u64;
    let n = first_rgba.len() as f64;
    for (&a, &b) in first_rgba.iter().zip(wrap_rgba.iter()) {
        let d = a.abs_diff(b);
        if d > max_d {
            max_d = d;
        }
        sum_abs += d as u64;
        sum_sq += (d as u64) * (d as u64);
    }
    let mae = sum_abs as f64 / n;
    let mse = sum_sq as f64 / n;
    let psnr = if mse <= 1e-12 {
        99.9
    } else {
        10.0 * (255.0 * 255.0 / mse).log10()
    };
    let (status, note) = if max_d == 0 {
        (LoopCertification::ExactSeamless, "Bit-exact seamless loop closure (max diff = 0)".into())
    } else if psnr >= 34.0 && mae <= 3.5 {
        (
            LoopCertification::ApproximateSeamless,
            format!("Near-seamless loop (PSNR {psnr:.1} dB, MAE {mae:.2})"),
        )
    } else {
        (
            LoopCertification::NotCertified,
            format!("Loop seam detected (PSNR {psnr:.1} dB, MAE {mae:.2}, max diff {max_d})"),
        )
    };
    LoopCertReport {
        status,
        max_channel_diff: max_d,
        mean_abs_error: mae,
        psnr_db: psnr,
        note,
    }
}

/// 5. Spring Physics, ADSR Envelope & Seeded Deterministic Randomization (SYN-033..034 / R35–R36, R38).
pub fn eval_spring_step(pos: f32, vel: f32, target: f32, stiffness: f32, damping: f32, dt: f32) -> (f32, f32) {
    let dt = dt.clamp(1e-4, 0.1);
    let force = -stiffness * (pos - target) - damping * vel;
    let new_vel = finite_guard(vel + force * dt, 0.0);
    let new_pos = finite_guard(pos + new_vel * dt, target);
    (new_pos, new_vel)
}

pub fn eval_adsr_envelope(t: f32, a: f32, d: f32, s: f32, r: f32, gate_dur: f32) -> f32 {
    if t < 0.0 || !t.is_finite() {
        return 0.0;
    }
    let a = finite_guard(a, 0.01).max(1e-4);
    let d = finite_guard(d, 0.01).max(1e-4);
    let s = finite_guard(s, 0.7).clamp(0.0, 1.0);
    let r = finite_guard(r, 0.01).max(1e-4);
    let gate_dur = finite_guard(gate_dur, 0.0).max(0.0);
    let eval_active = |x: f32| -> f32 {
        if x < a {
            (x / a).clamp(0.0, 1.0)
        } else {
            let td = x - a;
            if td < d {
                1.0 + (s - 1.0) * (td / d).clamp(0.0, 1.0)
            } else {
                s
            }
        }
    };
    if t < gate_dur {
        eval_active(t)
    } else {
        // Release continuously from the actual envelope level at `gate_dur` (no jump when gate_dur < a + d!)
        let start_lvl = eval_active(gate_dur.max(0.0));
        let tr = t - gate_dur;
        (start_lvl * (1.0 - (tr / r).clamp(0.0, 1.0))).clamp(0.0, 1.0)
    }
}

pub fn seeded_random_param(seed: u64, param_hash: u64, min_v: f32, max_v: f32) -> f32 {
    let mut h = seed ^ param_hash.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^= h >> 30;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 27;
    let u = ((h >> 40) as f32) * (1.0 / 16777215.0);
    min_v + (max_v - min_v) * u
}

/// 6. Pure-Rust Radix-2 Cooley-Tukey FFT Audio Spectrum & Onset Analyzer (SYN-035 / R37).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioSpectrumFrame {
    pub rms: f32,
    pub sub_bass: f32,
    pub bass: f32,
    pub mid: f32,
    pub high: f32,
    pub spectral_centroid_hz: f32,
    pub onset_flux: f32,
}

fn fft_radix2_inplace(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    if n <= 1 {
        return;
    }
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let ang = -std::f32::consts::TAU / len as f32;
        let wlen_r = ang.cos();
        let wlen_i = ang.sin();
        for i in (0..n).step_by(len) {
            let mut wr = 1.0f32;
            let mut wi = 0.0f32;
            for k in 0..(len / 2) {
                let u_r = re[i + k];
                let u_i = im[i + k];
                let v_r = re[i + k + len / 2] * wr - im[i + k + len / 2] * wi;
                let v_i = re[i + k + len / 2] * wi + im[i + k + len / 2] * wr;
                re[i + k] = u_r + v_r;
                im[i + k] = u_i + v_i;
                re[i + k + len / 2] = u_r - v_r;
                im[i + k + len / 2] = u_i - v_i;
                let next_wr = wr * wlen_r - wi * wlen_i;
                wi = wr * wlen_i + wi * wlen_r;
                wr = next_wr;
            }
        }
        len <<= 1;
    }
}

pub fn analyze_audio_spectrum(samples: &[f32], sample_rate: f32, prev_mags: Option<&[f32]>) -> (AudioSpectrumFrame, Vec<f32>) {
    let n = samples.len().next_power_of_two().clamp(64, 2048);
    let mut re = vec![0.0f32; n];
    let mut im = vec![0.0f32; n];
    let mut sq_sum = 0.0f32;
    let take_n = samples.len().min(n);
    for i in 0..take_n {
        let s = finite_guard(samples[i], 0.0);
        sq_sum += s * s;
        // Hann window
        let win = 0.5 * (1.0 - (std::f32::consts::TAU * i as f32 / (n - 1).max(1) as f32).cos());
        re[i] = s * win;
    }
    let rms = (sq_sum / take_n.max(1) as f32).sqrt();
    fft_radix2_inplace(&mut re, &mut im);

    let bins = n / 2;
    let bin_hz = sample_rate.max(8000.0) / n as f32;
    let mut mags = vec![0.0f32; bins];
    let (mut sub_e, mut bass_e, mut mid_e, mut high_e) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let (mut sub_c, mut bass_c, mut mid_c, mut high_c) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let (mut cent_num, mut cent_den) = (0.0f32, 0.0f32);
    let mut flux = 0.0f32;

    for b in 1..bins {
        let m = re[b].hypot(im[b]) / (n as f32 * 0.25);
        mags[b] = m;
        let hz = b as f32 * bin_hz;
        cent_num += hz * m;
        cent_den += m;
        if hz < 80.0 { sub_e += m; sub_c += 1.0; }
        else if hz < 250.0 { bass_e += m; bass_c += 1.0; }
        else if hz < 2000.0 { mid_e += m; mid_c += 1.0; }
        else { high_e += m; high_c += 1.0; }
        if let Some(pm) = prev_mags.and_then(|p| p.get(b)) {
            flux += (m - *pm).max(0.0);
        }
    }

    let frame = AudioSpectrumFrame {
        rms,
        sub_bass: (sub_e / sub_c.max(1.0)).clamp(0.0, 2.0),
        bass: (bass_e / bass_c.max(1.0)).clamp(0.0, 2.0),
        mid: (mid_e / mid_c.max(1.0)).clamp(0.0, 2.0),
        high: (high_e / high_c.max(1.0)).clamp(0.0, 2.0),
        spectral_centroid_hz: if cent_den > 1e-6 { cent_num / cent_den } else { 0.0 },
        onset_flux: flux / bins.max(1) as f32,
    };
    (frame, mags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r15_r31_r33_r37_temporal_loop_and_fft_contracts() {
        // R15: zero recursive feedback gain == exact identity
        let src = vec![90u8, 140, 210, 255].repeat(16 * 16);
        let ctx = RenderContext::for_frame(0, 30.0, 16, 16);
        let mut st = LayerTemporalState::default();
        let mut nums = HashMap::new();
        nums.insert("feedback_gain".into(), 0.0);
        let mut strs = HashMap::new();
        strs.insert("mode".into(), "recursive_feedback".into());
        let out = fx_temporal_echo(&src, 16, 16, &nums, &strs, &ctx, Some(&mut st));
        assert_eq!(out, src, "R15: zero feedback gain must be identity");

        // R33/R34: Loop certification exact vs mismatched
        let rep_ok = certify_loop_frames(&src, &src);
        assert_eq!(rep_ok.status, LoopCertification::ExactSeamless);
        let diff_buf = vec![10u8, 20, 30, 255].repeat(16 * 16);
        let rep_bad = certify_loop_frames(&src, &diff_buf);
        assert_eq!(rep_bad.status, LoopCertification::NotCertified);

        // R37: Pure-tone 440 Hz sine FFT must peak strongly in mid band with centroid ~440 Hz
        let sr = 44100.0f32;
        let samples: Vec<f32> = (0..1024)
            .map(|i| (std::f32::consts::TAU * 440.0 * i as f32 / sr).sin())
            .collect();
        let (spec, _) = analyze_audio_spectrum(&samples, sr, None);
        assert!(spec.mid > spec.bass * 3.0 && spec.mid > spec.high * 3.0, "R37: 440Hz must dominate mid band");
        assert!((spec.spectral_centroid_hz - 440.0).abs() < 60.0, "R37: expected centroid ~440 Hz, got {}", spec.spectral_centroid_hz);
    }
}
