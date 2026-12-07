// SPDX-License-Identifier: GPL-3.0-or-later
//! Temporal fragmentation, deterministic history sampling, checkpointing,
//! stateful ping-pong packet-loss propagation, and block error concealment
//! (`G-015`, `G-016`, `G-017`, §§6.2–6.3, §§11.1–11.3).

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};

use rayon::prelude::*;

use super::region::{
    build_region_map, scale_ref_px, RegionLayoutKind, RegionLayoutParams, INVALID_REGION_ID,
};
use super::settings::MAX_HISTORY_DELAY_FRAMES;
use super::{
    euclid_mod, floor_div, linear_to_srgb_u8, mix_hash, parse_edge, parse_filter, sample_rgba_f32,
    signed_f32, srgb_u8_to_linear, unit_f32, GlitchFrame, GlitchModuleInstance, SampleFilter,
};
use crate::signal_fx::{LayerTemporalState, DEFAULT_HISTORY_BUDGET_BYTES};

/// Hard upper bound on un-checkpointed packet-loss replay steps so extreme frame indices remain bounded (`GLT-064`).
const MAX_PACKET_LOSS_REPLAY_STEPS: i64 = 512;

/// Convert a straight sRGB `u8` RGBA slice into premultiplied scene-linear `f32` pixels (guards zero-alpha RGB sentinel).
#[inline]
pub(crate) fn u8_srgb_to_linear_premul(rgba8: &[u8], n_px: usize) -> Vec<[f32; 4]> {
    let mut out = vec![[0.0f32; 4]; n_px];
    let avail_px = (rgba8.len() / 4).min(n_px);
    out[..avail_px]
        .par_iter_mut()
        .zip(rgba8[..avail_px * 4].par_chunks_exact(4))
        .for_each(|(dst, px)| {
            let a = px[3] as f32 * (1.0 / 255.0);
            *dst = [
                srgb_u8_to_linear(px[0]) * a,
                srgb_u8_to_linear(px[1]) * a,
                srgb_u8_to_linear(px[2]) * a,
                a,
            ];
        });
    out
}

/// Convert premultiplied scene-linear `f32` pixels into straight sRGB `u8` RGBA for ring/checkpoint storage.
#[inline]
pub(crate) fn linear_premul_to_u8_srgb(rgba: &[[f32; 4]]) -> Vec<u8> {
    let mut out = vec![0u8; rgba.len() * 4];
    out.par_chunks_exact_mut(4)
        .zip(rgba.par_iter())
        .for_each(|(dst, &p)| {
            let a = p[3].clamp(0.0, 1.0);
            let (sr, sg, sb) = if a > 1e-5 {
                let inv_a = 1.0 / a;
                (p[0].max(0.0) * inv_a, p[1].max(0.0) * inv_a, p[2].max(0.0) * inv_a)
            } else {
                (0.0, 0.0, 0.0)
            };
            dst[0] = linear_to_srgb_u8(sr);
            dst[1] = linear_to_srgb_u8(sg);
            dst[2] = linear_to_srgb_u8(sb);
            dst[3] = (a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        });
    out
}

/// Zero-copy borrowed reference to a historical frame (`f32` linear premul, `u8` sRGB straight, or transparent).
/// Avoids allocating & converting entire 1080p historical frames when only damaged/selected pixels are sampled.
#[derive(Clone, Copy)]
enum RefFrame<'a> {
    F32(&'a [[f32; 4]]),
    U8(&'a [u8]),
    Transparent,
}

impl<'a> RefFrame<'a> {
    #[inline]
    fn pixel(&self, idx: usize) -> [f32; 4] {
        match *self {
            RefFrame::F32(s) => s[idx],
            RefFrame::U8(bytes) => {
                let o = idx * 4;
                let a = bytes[o + 3] as f32 * (1.0 / 255.0);
                [
                    srgb_u8_to_linear(bytes[o]) * a,
                    srgb_u8_to_linear(bytes[o + 1]) * a,
                    srgb_u8_to_linear(bytes[o + 2]) * a,
                    a,
                ]
            }
            RefFrame::Transparent => [0.0; 4],
        }
    }
}

/// Zero-copy exact lookup of a single integer frame index from `history` or `temporal_state`.
fn lookup_exact_ref<'a>(
    history: Option<&'a HashMap<i64, Vec<[f32; 4]>>>,
    temporal_state: Option<&'a LayerTemporalState>,
    frame_idx: i64,
    w: u32,
    h: u32,
) -> Option<RefFrame<'a>> {
    let n = (w as usize).saturating_mul(h as usize);
    if n == 0 {
        return Some(RefFrame::Transparent);
    }
    if let Some(hist) = history {
        if let Some(buf) = hist.get(&frame_idx) {
            if buf.len() == n {
                return Some(RefFrame::F32(buf.as_slice()));
            }
        }
    }
    if let Some(st) = temporal_state {
        if st.w == w && st.h == h && frame_idx >= 0 {
            let expected_bytes = n * 4;
            for (fi, _, bytes) in st.ring.iter().rev() {
                if *fi as i64 == frame_idx && bytes.len() == expected_bytes {
                    return Some(RefFrame::U8(bytes.as_slice()));
                }
            }
            if let Some((fi, ref bytes)) = st.prev_input {
                if fi as i64 == frame_idx && bytes.len() == expected_bytes {
                    return Some(RefFrame::U8(bytes.as_slice()));
                }
            }
            if let Some((fi, ref bytes)) = st.prev_prev_input {
                if fi as i64 == frame_idx && bytes.len() == expected_bytes {
                    return Some(RefFrame::U8(bytes.as_slice()));
                }
            }
            if let Some((fi, ref bytes)) = st.held_frame {
                if fi as i64 == frame_idx && bytes.len() == expected_bytes {
                    return Some(RefFrame::U8(bytes.as_slice()));
                }
            }
        }
    }
    None
}

/// Zero-copy history resolver matching `sample_history_frame` boundary semantics using pre-collected `avail`.
fn resolve_history_ref<'a>(
    history: Option<&'a HashMap<i64, Vec<[f32; 4]>>>,
    temporal_state: Option<&'a LayerTemporalState>,
    avail: &[i64],
    target_frame: i64,
    current_frame: i64,
    fallback_rgba: &'a [[f32; 4]],
    w: u32,
    h: u32,
    boundary: &str,
    loop_period: u32,
) -> Option<RefFrame<'a>> {
    let n = (w as usize).saturating_mul(h as usize);
    if n == 0 {
        return Some(RefFrame::Transparent);
    }
    let eff_target = if boundary == "wrap" && loop_period > 0 {
        euclid_mod(target_frame, loop_period as i64)
    } else {
        target_frame
    };
    if let Some(exact) = lookup_exact_ref(history, temporal_state, eff_target, w, h) {
        return Some(exact);
    }
    if eff_target == current_frame && fallback_rgba.len() == n {
        return Some(RefFrame::F32(fallback_rgba));
    }
    match boundary {
        "bypass" => None,
        "transparent" => Some(RefFrame::Transparent),
        "clamp" => {
            if avail.is_empty() {
                if fallback_rgba.len() == n {
                    Some(RefFrame::F32(fallback_rgba))
                } else {
                    None
                }
            } else {
                let best_f = *avail
                    .iter()
                    .min_by_key(|&&f| ((f - eff_target).abs(), f))
                    .unwrap();
                lookup_exact_ref(history, temporal_state, best_f, w, h)
            }
        }
        _ => {
            if avail.is_empty() {
                if fallback_rgba.len() == n {
                    Some(RefFrame::F32(fallback_rgba))
                } else {
                    None
                }
            } else {
                let chosen = if eff_target <= avail[0] {
                    avail[0]
                } else if eff_target >= *avail.last().unwrap() {
                    *avail.last().unwrap()
                } else {
                    match avail.binary_search(&eff_target) {
                        Ok(i) => avail[i],
                        Err(ins) => avail[ins.saturating_sub(1)],
                    }
                };
                lookup_exact_ref(history, temporal_state, chosen, w, h)
            }
        }
    }
}

/// Compute the maximum number of `u8` RGBA frames that fit inside `DEFAULT_HISTORY_BUDGET_BYTES` (`GLT-064`).
#[inline]
pub(crate) fn ring_budget_cap(w: u32, h: u32, requested: usize) -> usize {
    let frame_bytes = (w as usize)
        .saturating_mul(h as usize)
        .saturating_mul(4)
        .max(1);
    let max_by_mem = (DEFAULT_HISTORY_BUDGET_BYTES / frame_bytes).clamp(2, 64);
    requested.clamp(2, 64).min(max_by_mem)
}

/// Exact lookup of a single integer frame index from `history` first, then `temporal_state` (`ring`, `prev_input`, `prev_prev_input`).
fn lookup_exact_frame(
    history: Option<&HashMap<i64, Vec<[f32; 4]>>>,
    temporal_state: Option<&LayerTemporalState>,
    frame_idx: i64,
    w: u32,
    h: u32,
) -> Option<Vec<[f32; 4]>> {
    let n = (w as usize).saturating_mul(h as usize);
    if n == 0 {
        return Some(Vec::new());
    }
    if let Some(hist) = history {
        if let Some(buf) = hist.get(&frame_idx) {
            if buf.len() == n {
                return Some(buf.clone());
            }
        }
    }
    if let Some(st) = temporal_state {
        if st.w == w && st.h == h && frame_idx >= 0 {
            let expected_bytes = n * 4;
            for (fi, _, bytes) in st.ring.iter().rev() {
                if *fi as i64 == frame_idx && bytes.len() == expected_bytes {
                    return Some(u8_srgb_to_linear_premul(bytes, n));
                }
            }
            if let Some((fi, ref bytes)) = st.prev_input {
                if fi as i64 == frame_idx && bytes.len() == expected_bytes {
                    return Some(u8_srgb_to_linear_premul(bytes, n));
                }
            }
            if let Some((fi, ref bytes)) = st.prev_prev_input {
                if fi as i64 == frame_idx && bytes.len() == expected_bytes {
                    return Some(u8_srgb_to_linear_premul(bytes, n));
                }
            }
            if let Some((fi, ref bytes)) = st.held_frame {
                if fi as i64 == frame_idx && bytes.len() == expected_bytes {
                    return Some(u8_srgb_to_linear_premul(bytes, n));
                }
            }
        }
    }
    None
}

/// Collect sorted unique available frame indices across `history` and `temporal_state` matching `(w, h)`.
fn collect_available_frames(
    history: Option<&HashMap<i64, Vec<[f32; 4]>>>,
    temporal_state: Option<&LayerTemporalState>,
    w: u32,
    h: u32,
) -> Vec<i64> {
    let n = (w as usize).saturating_mul(h as usize);
    let expected_bytes = n * 4;
    let mut frames = Vec::new();
    if let Some(hist) = history {
        for (&f, buf) in hist {
            if buf.len() == n {
                frames.push(f);
            }
        }
    }
    if let Some(st) = temporal_state {
        if st.w == w && st.h == h {
            for (fi, _, bytes) in &st.ring {
                if bytes.len() == expected_bytes {
                    frames.push(*fi as i64);
                }
            }
            if let Some((fi, ref bytes)) = st.prev_input {
                if bytes.len() == expected_bytes {
                    frames.push(fi as i64);
                }
            }
            if let Some((fi, ref bytes)) = st.prev_prev_input {
                if bytes.len() == expected_bytes {
                    frames.push(fi as i64);
                }
            }
            if let Some((fi, ref bytes)) = st.held_frame {
                if bytes.len() == expected_bytes {
                    frames.push(fi as i64);
                }
            }
        }
    }
    frames.sort_unstable();
    frames.dedup();
    frames
}

/// Shared deterministic history frame lookup (`G-015`, §11.1).
///
/// Checks `history` map first (exact frame lookup), then falls back to `temporal_state.ring`
/// (converting `u8` sRGB ring entries to premultiplied scene-linear `f32`).
/// Supports boundary policies: `"hold"`, `"clamp"`, `"transparent"`, `"wrap"` (within explicit
/// `loop_period`), and `"bypass"`.
pub fn sample_history_frame(
    history: Option<&HashMap<i64, Vec<[f32; 4]>>>,
    temporal_state: Option<&LayerTemporalState>,
    target_frame: i64,
    current_frame: i64,
    fallback_rgba: &[[f32; 4]],
    w: u32,
    h: u32,
    boundary: &str,
    loop_period: u32,
) -> Option<Vec<[f32; 4]>> {
    let n = (w as usize).saturating_mul(h as usize);
    if n == 0 {
        return Some(Vec::new());
    }

    let eff_target = if boundary == "wrap" && loop_period > 0 {
        euclid_mod(target_frame, loop_period as i64)
    } else {
        target_frame
    };

    // 1. Exact frame match in history or temporal_state
    if let Some(exact) = lookup_exact_frame(history, temporal_state, eff_target, w, h) {
        return Some(exact);
    }

    // 2. If asking for the current frame itself and it isn't stored in history yet, use fallback_rgba
    if eff_target == current_frame && fallback_rgba.len() == n {
        return Some(fallback_rgba.to_vec());
    }

    // 3. Apply explicit boundary policy when exact frame is absent
    match boundary {
        "bypass" => None,
        "transparent" => Some(vec![[0.0f32; 4]; n]),
        "clamp" => {
            let avail = collect_available_frames(history, temporal_state, w, h);
            if avail.is_empty() {
                if fallback_rgba.len() == n {
                    Some(fallback_rgba.to_vec())
                } else {
                    None
                }
            } else {
                // Clamp to nearest available frame (tie-breaking toward earlier frame)
                let best_f = *avail
                    .iter()
                    .min_by_key(|&&f| ((f - eff_target).abs(), f))
                    .unwrap();
                lookup_exact_frame(history, temporal_state, best_f, w, h)
            }
        }
        // "hold", "wrap" fallback (when loop_period == 0 or wrapped frame absent), or default
        _ => {
            let avail = collect_available_frames(history, temporal_state, w, h);
            if avail.is_empty() {
                if fallback_rgba.len() == n {
                    Some(fallback_rgba.to_vec())
                } else {
                    None
                }
            } else {
                // Hold first/last or latest sample <= eff_target (never fabricates future frames)
                let chosen = if eff_target <= avail[0] {
                    avail[0]
                } else if eff_target >= *avail.last().unwrap() {
                    *avail.last().unwrap()
                } else {
                    match avail.binary_search(&eff_target) {
                        Ok(i) => avail[i],
                        Err(ins) => avail[ins.saturating_sub(1)],
                    }
                };
                lookup_exact_frame(history, temporal_state, chosen, w, h)
            }
        }
    }
}

/// Optional fractional-frame linear temporal lookup built on top of `sample_history_frame` (§11.1).
pub fn sample_history_frame_linear(
    history: Option<&HashMap<i64, Vec<[f32; 4]>>>,
    temporal_state: Option<&LayerTemporalState>,
    target_frame_f: f32,
    current_frame: i64,
    fallback_rgba: &[[f32; 4]],
    w: u32,
    h: u32,
    boundary: &str,
    loop_period: u32,
) -> Option<Vec<[f32; 4]>> {
    let f0 = target_frame_f.floor() as i64;
    let alpha = (target_frame_f - f0 as f32).clamp(0.0, 1.0);
    if alpha <= 1e-4 {
        return sample_history_frame(
            history,
            temporal_state,
            f0,
            current_frame,
            fallback_rgba,
            w,
            h,
            boundary,
            loop_period,
        );
    }
    if alpha >= 0.9999 {
        return sample_history_frame(
            history,
            temporal_state,
            f0 + 1,
            current_frame,
            fallback_rgba,
            w,
            h,
            boundary,
            loop_period,
        );
    }
    let a = sample_history_frame(
        history,
        temporal_state,
        f0,
        current_frame,
        fallback_rgba,
        w,
        h,
        boundary,
        loop_period,
    )?;
    let b = sample_history_frame(
        history,
        temporal_state,
        f0 + 1,
        current_frame,
        fallback_rgba,
        w,
        h,
        boundary,
        loop_period,
    )?;
    let n = a.len().min(b.len());
    let inv = 1.0 - alpha;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        out.push([
            a[i][0] * inv + b[i][0] * alpha,
            a[i][1] * inv + b[i][1] * alpha,
            a[i][2] * inv + b[i][2] * alpha,
            a[i][3] * inv + b[i][3] * alpha,
        ]);
    }
    Some(out)
}

/// Cached integer-frame history fetcher for a single module execution pass.
struct HistoryCache<'a> {
    history: Option<&'a HashMap<i64, Vec<[f32; 4]>>>,
    temporal_state: Option<&'a LayerTemporalState>,
    current_frame: i64,
    fallback_rgba: &'a [[f32; 4]],
    w: u32,
    h: u32,
    boundary: &'a str,
    loop_period: u32,
    entries: HashMap<i64, Option<Vec<[f32; 4]>>>,
}

impl<'a> HistoryCache<'a> {
    fn new(
        history: Option<&'a HashMap<i64, Vec<[f32; 4]>>>,
        temporal_state: Option<&'a LayerTemporalState>,
        current_frame: i64,
        fallback_rgba: &'a [[f32; 4]],
        w: u32,
        h: u32,
        boundary: &'a str,
        loop_period: u32,
    ) -> Self {
        Self {
            history,
            temporal_state,
            current_frame,
            fallback_rgba,
            w,
            h,
            boundary,
            loop_period,
            entries: HashMap::new(),
        }
    }

    fn get(&mut self, target_frame: i64) -> Option<&Vec<[f32; 4]>> {
        if !self.entries.contains_key(&target_frame) {
            let val = sample_history_frame(
                self.history,
                self.temporal_state,
                target_frame,
                self.current_frame,
                self.fallback_rgba,
                self.w,
                self.h,
                self.boundary,
                self.loop_period,
            );
            self.entries.insert(target_frame, val);
        }
        self.entries.get(&target_frame).and_then(|o| o.as_ref())
    }
}

// ============================================================================
// Temporal Fragmentation (`G-016`, §§11.1–11.2, `GLT-026`, `GLT-050`)
// ============================================================================

/// Apply Temporal Fragmentation across a shared `RegionMap` with per-region delays,
/// deterministic freeze anchors, stepped/cyclic offsets, channel-specific RGB delays,
/// and nearest/linear/flow temporal interpolation.
pub fn apply_time_fragments(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    ref_h: u32,
    clock_f: i64,
    history: Option<&HashMap<i64, Vec<[f32; 4]>>>,
    temporal_state: Option<&mut LayerTemporalState>,
    warnings: &mut Vec<String>,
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

    let mode = module.str_param("mode", "fixed_delay");
    let boundary = module.str_param("boundary", "hold");
    let temporal_interp = module.str_param("temporal_interp", "nearest");
    let delay_map = module.str_param("delay_map", "random");
    let layout_str = module.str_param("layout", "rect_grid");
    let edge = parse_edge(module.str_param("edge_mode", "clamp"));
    let filter = parse_filter(module.str_param("sampling", "linear"));

    let max_budget = MAX_HISTORY_DELAY_FRAMES as f32;
    let delay_min = module.param("delay_min", 1.0).clamp(0.0, max_budget);
    let delay_max = module
        .param("delay_max", 6.0)
        .clamp(delay_min, max_budget);
    let hold_duration = module
        .param("hold_duration", 4.0)
        .round()
        .clamp(1.0, max_budget) as i64;
    let coverage = module.param("coverage", 0.20).clamp(0.0, 1.0);
    let feedback_mix = module.param("feedback_mix", 0.0).clamp(0.0, 1.0);
    let feather_px = scale_ref_px(module.param("feather", 0.0).max(0.0), h, ref_h);
    let loop_period = module.param("loop_period", 0.0).round().max(0.0) as u32;

    let orig = frame.rgba.clone();

    // Check available history before mutating temporal_state ring
    let avail = collect_available_frames(history, temporal_state.as_deref(), w, h);
    let has_distinct_history = avail.iter().any(|&f| f != clock_f);
    let has_any_history_map = history.map(|hmap| !hmap.is_empty()).unwrap_or(false);

    // Anchor region epoch to freeze window in freeze mode so frozen regions stay coherent across hold_duration
    let eff_epoch = if mode == "freeze" && module.str_param("random_mode", "event") != "static" {
        floor_div(clock_f, hold_duration) as u32
    } else {
        epoch
    };

    let layout_kind = RegionLayoutKind::from_str(layout_str);
    let need_luma = delay_map == "luma"
        || matches!(
            layout_kind,
            RegionLayoutKind::AdaptiveQuadtree | RegionLayoutKind::LumaEdge
        );
    let luma_guide: Option<Vec<f32>> = if need_luma {
        Some(frame.compute_luma_plane())
    } else {
        None
    };
    let rparams = RegionLayoutParams {
        kind: layout_kind,
        count: module.param("count", 20.0).round().clamp(1.0, 512.0) as u32,
        min_thickness: module
            .param("min_thickness", 8.0)
            .round()
            .clamp(1.0, 512.0) as u32,
        max_thickness: module
            .param("max_thickness", 40.0)
            .round()
            .clamp(1.0, 512.0) as u32,
        block_w: module.param("block_w", 40.0).round().clamp(1.0, 2048.0) as u32,
        block_h: module.param("block_h", 24.0).round().clamp(1.0, 2048.0) as u32,
        angle_deg: module.param("angle_deg", 0.0),
        center_x: module.param("center_x", 0.5),
        center_y: module.param("center_y", 0.5),
        coverage,
        clustering: module.param("clustering", 0.35).clamp(0.0, 1.0),
        exact_area_budget: module.param("exact_area_budget", 0.0) > 0.5,
        seed: mod_seed,
        epoch: eff_epoch,
        ref_height: ref_h.max(1),
    };
    let rmap = build_region_map(w, h, &rparams, luma_guide.as_deref(), None);
    frame.region_ids.copy_from_slice(&rmap.ids);

    // If no historical frames exist at all (e.g. still image or frame 0 with no history),
    // report clear diagnostic warning and keep clean hold/bypass without inventing random frames!
    if !has_distinct_history {
        warnings.push(format!(
            "TimeFragments module '{}': no distinct historical frames available at frame {} \
             (still image or unpopulated history); temporal delay is inactive (boundary='{}')",
            module.id, clock_f, boundary
        ));
        if !has_any_history_map {
            // Still record current frame into temporal_state ring so subsequent video frames build history
            if let Some(st) = temporal_state {
                if clock_f >= 0 {
                    let cap = ring_budget_cap(w, h, delay_max.ceil() as usize + 4);
                    let in_u8 = linear_premul_to_u8_srgb(&orig);
                    st.record_ring_input(clock_f as u32, clock_f as f64 / 30.0, &in_u8, w, h, cap);
                }
            }
            return;
        }
    }

    // Compute per-region average luma if delay_map == "luma"
    let region_luma: Vec<f32> = if delay_map == "luma" {
        let lg = luma_guide.as_deref().unwrap();
        let mut sums = vec![0.0f64; rmap.regions.len()];
        let mut cnts = vec![0u64; rmap.regions.len()];
        for i in 0..n {
            let rid = rmap.ids[i];
            if rid != INVALID_REGION_ID && (rid as usize) < sums.len() {
                sums[rid as usize] += lg[i] as f64;
                cnts[rid as usize] += 1;
            }
        }
        sums.iter()
            .zip(cnts.iter())
            .map(|(&s, &c)| {
                if c > 0 {
                    (s / c as f64) as f32
                } else {
                    0.5
                }
            })
            .collect()
    } else {
        Vec::new()
    };

    // Resolve per-region target time(s) as `[r_target, g_target, b_target]`
    let explicit_r_delay = module.params.get("r_delay").copied().filter(|v| v.is_finite());
    let explicit_g_delay = module.params.get("g_delay").copied().filter(|v| v.is_finite());
    let explicit_b_delay = module.params.get("b_delay").copied().filter(|v| v.is_finite());

    let mut region_targets: Vec<[f32; 3]> = vec![[clock_f as f32; 3]; rmap.regions.len()];
    let mut unique_pairs: Vec<(i64, i64)> = Vec::new();
    let span = (delay_max - delay_min).max(0.0);

    for r in &rmap.regions {
        if !r.selected {
            continue;
        }
        let u_base = match delay_map {
            "luma" => region_luma.get(r.id as usize).copied().unwrap_or(0.5),
            "manual" => 1.0,
            _ => unit_f32(mix_hash(&[mod_seed, eff_epoch, r.id, 0x5446_444C])),
        };
        let raw_delay = delay_min + u_base * span;

        let targets = match mode {
            "freeze" => {
                // Anchored deterministically to floor_div(clock_f, hold_duration) * hold_duration
                let anchor = floor_div(clock_f, hold_duration) * hold_duration;
                let tf = anchor as f32;
                [tf, tf, tf]
            }
            "stepped" => {
                let d_int = raw_delay.round() as i64;
                let stepped = floor_div(clock_f - d_int, hold_duration) * hold_duration;
                let tf = stepped as f32;
                [tf, tf, tf]
            }
            "cyclic" => {
                let phase = unit_f32(mix_hash(&[mod_seed, r.id, 0x4359_434C]));
                let cyc_period = (hold_duration * 2).max(2);
                let pos = euclid_mod(
                    clock_f + (phase * cyc_period as f32).round() as i64,
                    cyc_period,
                ) as f32
                    / cyc_period as f32;
                // Triangle wave in [0, 1] for smooth cyclic delay sweep
                let tri = if pos <= 0.5 { pos * 2.0 } else { (1.0 - pos) * 2.0 };
                let d = delay_min + tri * span;
                let tf = clock_f as f32 - d;
                [tf, tf, tf]
            }
            "channel_specific" => {
                // Distinct R, G, B delays per region (deterministic stratified permutation when span >= 2)
                let perm = mix_hash(&[mod_seed, eff_epoch, r.id, 0x4348_504D]) % 6;
                let slots: [f32; 3] = match perm {
                    0 => [0.0, 1.0, 2.0],
                    1 => [0.0, 2.0, 1.0],
                    2 => [1.0, 0.0, 2.0],
                    3 => [1.0, 2.0, 0.0],
                    4 => [2.0, 0.0, 1.0],
                    _ => [2.0, 1.0, 0.0],
                };
                let dr = explicit_r_delay
                    .map(|v| v.abs().clamp(0.0, max_budget))
                    .unwrap_or_else(|| {
                        let sub = unit_f32(mix_hash(&[mod_seed, eff_epoch, r.id, 0x4348_5200]));
                        delay_min + ((slots[0] + sub * 0.85) / 2.85) * span
                    });
                let dg = explicit_g_delay
                    .map(|v| v.abs().clamp(0.0, max_budget))
                    .unwrap_or_else(|| {
                        let sub = unit_f32(mix_hash(&[mod_seed, eff_epoch, r.id, 0x4348_4700]));
                        delay_min + ((slots[1] + sub * 0.85) / 2.85) * span
                    });
                let db = explicit_b_delay
                    .map(|v| v.abs().clamp(0.0, max_budget))
                    .unwrap_or_else(|| {
                        let sub = unit_f32(mix_hash(&[mod_seed, eff_epoch, r.id, 0x4348_4200]));
                        delay_min + ((slots[2] + sub * 0.85) / 2.85) * span
                    });
                [
                    clock_f as f32 - dr,
                    clock_f as f32 - dg,
                    clock_f as f32 - db,
                ]
            }
            // "fixed_delay" / "fixed" / default
            _ => {
                let tf = clock_f as f32 - raw_delay;
                [tf, tf, tf]
            }
        };

        let snapped = if temporal_interp == "nearest" {
            [
                targets[0].round(),
                targets[1].round(),
                targets[2].round(),
            ]
        } else {
            targets
        };
        region_targets[r.id as usize] = snapped;

        if temporal_interp == "flow" {
            let count = if mode == "channel_specific" { 3 } else { 1 };
            for &tf in &snapped[..count] {
                let f0 = tf.floor() as i64;
                let alpha = tf - f0 as f32;
                if alpha > 1e-4 && alpha < 0.9999 {
                    let pair = (f0, f0 + 1);
                    if !unique_pairs.contains(&pair) {
                        unique_pairs.push(pair);
                    }
                }
            }
        }
    }

    let wi = w as usize;
    // Borrow historical frames zero-copy for nearest/linear interpolation; only materialize f32 when flow needs it!
    {
        let prev_fb: Option<RefFrame<'_>> = if feedback_mix > 1e-5 {
            temporal_state.as_deref().and_then(|st| {
                if st.w == w && st.h == h && clock_f >= 0 {
                    st.prev_output_before(clock_f as u32, n * 4).map(RefFrame::U8)
                } else {
                    None
                }
            })
        } else {
            None
        };

        if temporal_interp != "flow" {
            let mut ref_frames: HashMap<i64, Option<RefFrame<'_>>> = HashMap::new();
            for r in &rmap.regions {
                if !r.selected {
                    continue;
                }
                let tgts = region_targets[r.id as usize];
                let count = if mode == "channel_specific" { 3 } else { 1 };
                for &tf in &tgts[..count] {
                    let f0 = tf.floor() as i64;
                    ref_frames.entry(f0).or_insert_with(|| {
                        resolve_history_ref(
                            history,
                            temporal_state.as_deref(),
                            &avail,
                            f0,
                            clock_f,
                            &orig,
                            w,
                            h,
                            boundary,
                            loop_period,
                        )
                    });
                    let alpha = tf - f0 as f32;
                    if temporal_interp != "nearest" && alpha > 1e-4 {
                        ref_frames.entry(f0 + 1).or_insert_with(|| {
                            resolve_history_ref(
                                history,
                                temporal_state.as_deref(),
                                &avail,
                                f0 + 1,
                                clock_f,
                                &orig,
                                w,
                                h,
                                boundary,
                                loop_period,
                            )
                        });
                    }
                }
            }

            let sample_at_time_ref = |tf: f32, i: usize| -> Option<[f32; 4]> {
                let f0 = tf.floor() as i64;
                let alpha = (tf - f0 as f32).clamp(0.0, 1.0);
                if temporal_interp == "nearest" || alpha <= 1e-4 {
                    let b0 = ref_frames.get(&f0).and_then(|o| o.as_ref())?;
                    return Some(b0.pixel(i));
                }
                if alpha >= 0.9999 {
                    let b1 = ref_frames.get(&(f0 + 1)).and_then(|o| o.as_ref())?;
                    return Some(b1.pixel(i));
                }
                let b0 = ref_frames.get(&f0).and_then(|o| o.as_ref())?.pixel(i);
                let b1 = ref_frames.get(&(f0 + 1)).and_then(|o| o.as_ref())?.pixel(i);
                let inv = 1.0 - alpha;
                Some([
                    b0[0] * inv + b1[0] * alpha,
                    b0[1] * inv + b1[1] * alpha,
                    b0[2] * inv + b1[2] * alpha,
                    b0[3] * inv + b1[3] * alpha,
                ])
            };

            frame
                .rgba
                .par_chunks_exact_mut(wi)
                .zip(frame.damage_mask.par_chunks_exact_mut(wi))
                .enumerate()
                .for_each(|(y_u, (rgba_row, dmg_row))| {
                    let y = y_u as u32;
                    let row = y_u * wi;
                    for x_u in 0..wi {
                        let i = row + x_u;
                        let rid = rmap.ids[i];
                        if rid == INVALID_REGION_ID {
                            continue;
                        }
                        let Some(reg) = rmap.regions.get(rid as usize) else {
                            continue;
                        };
                        if !reg.selected {
                            continue;
                        }
                        let tgts = region_targets[rid as usize];
                        let sampled_opt = if mode == "channel_specific" {
                            match (
                                sample_at_time_ref(tgts[0], i),
                                sample_at_time_ref(tgts[1], i),
                                sample_at_time_ref(tgts[2], i),
                            ) {
                                (Some(sr), Some(sg), Some(sb)) => {
                                    let a_out = sr[3].max(sg[3]).max(sb[3]).clamp(0.0, 1.0);
                                    Some([sr[0], sg[1], sb[2], a_out])
                                }
                                _ => None,
                            }
                        } else {
                            sample_at_time_ref(tgts[0], i)
                        };

                        let Some(mut delayed) = sampled_opt else {
                            continue;
                        };

                        if let Some(fb) = prev_fb {
                            let fbc = fb.pixel(i);
                            let inv_f = 1.0 - feedback_mix;
                            delayed = [
                                delayed[0] * inv_f + fbc[0] * feedback_mix,
                                delayed[1] * inv_f + fbc[1] * feedback_mix,
                                delayed[2] * inv_f + fbc[2] * feedback_mix,
                                delayed[3] * inv_f + fbc[3] * feedback_mix,
                            ];
                        }

                        let fw = rmap.feather_weight(x_u as u32, y, feather_px);
                        let w_eff = (amount * fw).clamp(0.0, 1.0);
                        let cur = orig[i];
                        rgba_row[x_u] = [
                            cur[0] + (delayed[0] - cur[0]) * w_eff,
                            cur[1] + (delayed[1] - cur[1]) * w_eff,
                            cur[2] + (delayed[2] - cur[2]) * w_eff,
                            cur[3] + (delayed[3] - cur[3]) * w_eff,
                        ];
                        dmg_row[x_u] = dmg_row[x_u].max(w_eff);
                    }
                });
        } else {
            let mut cache = HistoryCache::new(
                history,
                temporal_state.as_deref(),
                clock_f,
                &orig,
                w,
                h,
                boundary,
                loop_period,
            );
            for r in &rmap.regions {
                if !r.selected {
                    continue;
                }
                let tgts = region_targets[r.id as usize];
                let count = if mode == "channel_specific" { 3 } else { 1 };
                for &tf in &tgts[..count] {
                    let f0 = tf.floor() as i64;
                    let _ = cache.get(f0);
                    let alpha = tf - f0 as f32;
                    if alpha > 1e-4 {
                        let _ = cache.get(f0 + 1);
                    }
                }
            }
            let cached_frames = cache.entries;

            // Precompute optical flow maps for fractional-frame flow interpolation when requested
            let flow_bs: u32 = 16u32.min(w.max(h)).max(1);
            let mut flow_cache: HashMap<(i64, i64), (u32, u32, Vec<[f32; 3]>)> = HashMap::new();
            for &(f0, f1) in &unique_pairs {
                let b0_opt = cached_frames.get(&f0).and_then(|o| o.as_ref());
                let b1_opt = cached_frames.get(&f1).and_then(|o| o.as_ref());
                if let (Some(b0), Some(b1)) = (b0_opt, b1_opt) {
                    let flow = super::motion::estimate_block_flow(b0, b1, w, h, flow_bs, 12);
                    flow_cache.insert((f0, f1), flow);
                }
            }

            let sample_at_time = |tf: f32, x: u32, y: u32, i: usize| -> Option<[f32; 4]> {
                let f0 = tf.floor() as i64;
                let alpha = (tf - f0 as f32).clamp(0.0, 1.0);
                if alpha <= 1e-4 {
                    let b0 = cached_frames.get(&f0).and_then(|o| o.as_ref())?;
                    return Some(b0[i]);
                }
                if alpha >= 0.9999 {
                    let b1 = cached_frames.get(&(f0 + 1)).and_then(|o| o.as_ref())?;
                    return Some(b1[i]);
                }
                let b0 = cached_frames.get(&f0).and_then(|o| o.as_ref())?;
                let b1 = cached_frames.get(&(f0 + 1)).and_then(|o| o.as_ref())?;
                let inv = 1.0 - alpha;
                let c_lin = [
                    b0[i][0] * inv + b1[i][0] * alpha,
                    b0[i][1] * inv + b1[i][1] * alpha,
                    b0[i][2] * inv + b1[i][2] * alpha,
                    b0[i][3] * inv + b1[i][3] * alpha,
                ];
                if let Some((gw, gh, ref grid)) = flow_cache.get(&(f0, f0 + 1)) {
                    if *gw > 0 && *gh > 0 {
                        let gx = (x / flow_bs).min(*gw - 1);
                        let gy = (y / flow_bs).min(*gh - 1);
                        let [vx, vy, conf] = grid[(gy * *gw + gx) as usize];
                        if conf > 0.05 {
                            let eff_filter = if filter == SampleFilter::Nearest {
                                SampleFilter::Linear
                            } else {
                                filter
                            };
                            let c0 = sample_rgba_f32(
                                b0,
                                w,
                                h,
                                x as f32 - alpha * vx,
                                y as f32 - alpha * vy,
                                eff_filter,
                                edge,
                            );
                            let c1 = sample_rgba_f32(
                                b1,
                                w,
                                h,
                                x as f32 + inv * vx,
                                y as f32 + inv * vy,
                                eff_filter,
                                edge,
                            );
                            let cf = [
                                c0[0] * inv + c1[0] * alpha,
                                c0[1] * inv + c1[1] * alpha,
                                c0[2] * inv + c1[2] * alpha,
                                c0[3] * inv + c1[3] * alpha,
                            ];
                            let w_c = conf.clamp(0.0, 1.0);
                            return Some([
                                c_lin[0] * (1.0 - w_c) + cf[0] * w_c,
                                c_lin[1] * (1.0 - w_c) + cf[1] * w_c,
                                c_lin[2] * (1.0 - w_c) + cf[2] * w_c,
                                c_lin[3] * (1.0 - w_c) + cf[3] * w_c,
                            ]);
                        }
                    }
                }
                Some(c_lin)
            };

            frame
                .rgba
                .par_chunks_exact_mut(wi)
                .zip(frame.damage_mask.par_chunks_exact_mut(wi))
                .enumerate()
                .for_each(|(y_u, (rgba_row, dmg_row))| {
                    let y = y_u as u32;
                    let row = y_u * wi;
                    for x_u in 0..wi {
                        let x = x_u as u32;
                        let i = row + x_u;
                        let rid = rmap.ids[i];
                        if rid == INVALID_REGION_ID {
                            continue;
                        }
                        let Some(reg) = rmap.regions.get(rid as usize) else {
                            continue;
                        };
                        if !reg.selected {
                            continue;
                        }
                        let tgts = region_targets[rid as usize];
                        let sampled_opt = if mode == "channel_specific" {
                            match (
                                sample_at_time(tgts[0], x, y, i),
                                sample_at_time(tgts[1], x, y, i),
                                sample_at_time(tgts[2], x, y, i),
                            ) {
                                (Some(sr), Some(sg), Some(sb)) => {
                                    let a_out = sr[3].max(sg[3]).max(sb[3]).clamp(0.0, 1.0);
                                    Some([sr[0], sg[1], sb[2], a_out])
                                }
                                _ => None,
                            }
                        } else {
                            sample_at_time(tgts[0], x, y, i)
                        };

                        let Some(mut delayed) = sampled_opt else {
                            continue;
                        };

                        if let Some(fb) = prev_fb {
                            let fbc = fb.pixel(i);
                            let inv_f = 1.0 - feedback_mix;
                            delayed = [
                                delayed[0] * inv_f + fbc[0] * feedback_mix,
                                delayed[1] * inv_f + fbc[1] * feedback_mix,
                                delayed[2] * inv_f + fbc[2] * feedback_mix,
                                delayed[3] * inv_f + fbc[3] * feedback_mix,
                            ];
                        }

                        let fw = rmap.feather_weight(x, y, feather_px);
                        let w_eff = (amount * fw).clamp(0.0, 1.0);
                        let cur = orig[i];
                        rgba_row[x_u] = [
                            cur[0] + (delayed[0] - cur[0]) * w_eff,
                            cur[1] + (delayed[1] - cur[1]) * w_eff,
                            cur[2] + (delayed[2] - cur[2]) * w_eff,
                            cur[3] + (delayed[3] - cur[3]) * w_eff,
                        ];
                        dmg_row[x_u] = dmg_row[x_u].max(w_eff);
                    }
                });
        }
    }

    // Record pre-module input into temporal_state ring (with memory budget cap) and optional feedback output
    if let Some(st) = temporal_state {
        if clock_f >= 0 {
            let cap = ring_budget_cap(w, h, delay_max.ceil() as usize + 4);
            let in_u8 = linear_premul_to_u8_srgb(&orig);
            let prev_last = st.last_frame_idx;
            st.record_ring_input(clock_f as u32, clock_f as f64 / 30.0, &in_u8, w, h, cap);
            if feedback_mix > 1e-5 {
                // Restore last_frame_idx temporarily so commit_io sees true same-frame vs advance state
                st.last_frame_idx = prev_last;
                let out_u8 = linear_premul_to_u8_srgb(&frame.rgba);
                st.commit_io(clock_f as u32, Some(in_u8), Some(out_u8));
            }
        }
    }
}

// ============================================================================
// Stateful Ping-Pong Packet-Loss Propagation & Concealment (`G-017`, §§6.2–6.3)
// ============================================================================

/// Per-block packet-loss state stored inside a ping-pong `PacketLossGrid` (§6.2).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockLossState {
    pub damaged: bool,
    pub age: u32,
    pub remaining_ttl: u32,
    pub strength: f32,
    /// `0=none, 1=dropout, 2=freeze, 3=displace, 4=conceal`
    pub mode: u8,
    pub reference_frame: i64,
    pub vector: [f32; 2],
    pub event_id: u32,
    pub recovered_recently: bool,
}

/// Complete ping-pong block grid snapshot for deterministic simulation & checkpointing.
#[derive(Clone, Debug)]
pub struct PacketLossGrid {
    pub cols: u32,
    pub rows: u32,
    pub last_frame: i64,
    pub blocks: Vec<BlockLossState>,
}

impl PacketLossGrid {
    pub fn new(cols: u32, rows: u32, last_frame: i64) -> Self {
        let total = (cols as usize).saturating_mul(rows as usize);
        Self {
            cols,
            rows,
            last_frame,
            blocks: vec![BlockLossState::default(); total],
        }
    }

    /// Fraction of blocks currently marked `damaged`.
    pub fn damaged_fraction(&self) -> f32 {
        if self.blocks.is_empty() {
            return 0.0;
        }
        let cnt = self.blocks.iter().filter(|b| b.damaged).count();
        cnt as f32 / self.blocks.len() as f32
    }
}

const FOUR_NEIGHBORS: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
const EIGHT_NEIGHBORS: [(i32, i32); 8] = [
    (-1, 0),
    (1, 0),
    (0, -1),
    (0, 1),
    (-1, -1),
    (1, -1),
    (-1, 1),
    (1, 1),
];

/// Advance a `PacketLossGrid` by exactly one frame using STRICT ping-pong semantics (`GLT-016`, §6.2).
///
/// - Reads ONLY immutable `prev.blocks` and writes a brand-new `next.blocks` (never in-place!).
/// - Strictly 1-hop propagation per step over valid finite-boundary 4- or 8-neighbors (no wrap).
/// - Existing damaged blocks decrement `remaining_ttl`, decay `strength *= decay`, increment `age`,
///   and set `recovered_recently = true` upon TTL expiry (`remaining_ttl == 0`).
/// - Deterministically enforces `max_coverage`, and hard `resync` clears all damage cleanly.
pub fn step_packet_loss_ping_pong(
    prev: &PacketLossGrid,
    frame_idx: i64,
    mod_seed: u32,
    inject_cov: f32,
    prop_prob: f32,
    eight_neighbors: bool,
    ttl_min: u32,
    ttl_max: u32,
    decay: f32,
    max_coverage: f32,
    dir_bias: [f32; 2],
    resync: bool,
) -> PacketLossGrid {
    let cols = prev.cols;
    let rows = prev.rows;
    let total = (cols as usize).saturating_mul(rows as usize);
    if cols == 0 || rows == 0 || prev.blocks.len() != total {
        return PacketLossGrid::new(cols, rows, frame_idx);
    }

    // Hard resync clears all damage cleanly (§6.2)
    if resync {
        return PacketLossGrid::new(cols, rows, frame_idx);
    }

    let inject_cov = if inject_cov.is_finite() {
        inject_cov.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let prop_prob = if prop_prob.is_finite() {
        prop_prob.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let decay = if decay.is_finite() {
        decay.clamp(0.0, 1.0)
    } else {
        0.75
    };
    let max_cov = if max_coverage.is_finite() {
        max_coverage.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let dbx = if dir_bias[0].is_finite() {
        dir_bias[0].clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let dby = if dir_bias[1].is_finite() {
        dir_bias[1].clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let t_min = ttl_min.max(1);
    let t_max = ttl_max.max(t_min);
    let ttl_span = (t_max - t_min) + 1;
    let f_u32 = frame_idx as u32;

    let neighbors: &[(i32, i32)] = if eight_neighbors {
        &EIGHT_NEIGHBORS
    } else {
        &FOUR_NEIGHBORS
    };

    let mut next_blocks = vec![BlockLossState::default(); total];
    let mut was_existing = vec![false; total];

    for by in 0..rows {
        for bx in 0..cols {
            let idx = (by * cols + bx) as usize;
            let old = &prev.blocks[idx];

            if old.damaged {
                let next_ttl = old.remaining_ttl.saturating_sub(1);
                let next_str = old.strength * decay;
                let next_age = old.age.saturating_add(1);
                if next_ttl == 0 || next_str <= 1e-4 {
                    next_blocks[idx] = BlockLossState {
                        damaged: false,
                        age: 0,
                        remaining_ttl: 0,
                        strength: 0.0,
                        mode: 0,
                        reference_frame: old.reference_frame,
                        vector: [0.0, 0.0],
                        event_id: old.event_id,
                        recovered_recently: true,
                    };
                } else {
                    was_existing[idx] = true;
                    next_blocks[idx] = BlockLossState {
                        damaged: true,
                        age: next_age,
                        remaining_ttl: next_ttl,
                        strength: next_str,
                        mode: old.mode,
                        reference_frame: old.reference_frame,
                        vector: old.vector,
                        event_id: old.event_id,
                        recovered_recently: false,
                    };
                }
                continue;
            }

            // Healthy block: evaluate strictly 1-hop propagation from immutable `prev.blocks` only
            let mut prod_survive = 1.0f32;
            let mut best_parent: Option<&BlockLossState> = None;
            let mut best_parent_p = -1.0f32;
            let mut has_damaged_nb = false;

            if prop_prob > 0.0 {
                for &(ox, oy) in neighbors {
                    let nx = bx as i32 + ox;
                    let ny = by as i32 + oy;
                    if nx < 0 || nx >= cols as i32 || ny < 0 || ny >= rows as i32 {
                        continue; // Finite map boundary — NO wrap!
                    }
                    let nb = &prev.blocks[(ny as u32 * cols + nx as u32) as usize];
                    if !nb.damaged {
                        continue;
                    }
                    has_damaged_nb = true;
                    let dist = ((ox * ox + oy * oy) as f32).sqrt();
                    // Propagation direction is FROM neighbor TO current block: (-ox, -oy)
                    let pdx = -(ox as f32) / dist;
                    let pdy = -(oy as f32) / dist;
                    let bias = (1.0 + pdx * dbx + pdy * dby).clamp(0.0, 2.0);
                    let p_nb = (prop_prob * nb.strength * bias).clamp(0.0, 1.0);
                    prod_survive *= 1.0 - p_nb;
                    if p_nb > best_parent_p {
                        best_parent_p = p_nb;
                        best_parent = Some(nb);
                    }
                }
            }

            let p_prop = if has_damaged_nb {
                (1.0 - prod_survive).clamp(0.0, 1.0)
            } else {
                0.0
            };

            let r_prop = unit_f32(mix_hash(&[mod_seed, f_u32, bx, by, 0x5052_4F50]));
            if p_prop > 0.0 && r_prop < p_prop {
                let parent = best_parent.unwrap();
                let ttl = t_min + (mix_hash(&[mod_seed, f_u32, bx, by, 0x5454_4C50]) % ttl_span);
                let child_str = if decay > 0.0 {
                    (parent.strength * decay).clamp(0.15, 1.0)
                } else {
                    parent.strength.clamp(0.15, 1.0)
                };
                let jx = signed_f32(mix_hash(&[mod_seed, f_u32, bx, by, 0x504A_5801])) * 2.0;
                let jy = signed_f32(mix_hash(&[mod_seed, f_u32, bx, by, 0x504A_5902])) * 2.0;
                next_blocks[idx] = BlockLossState {
                    damaged: true,
                    age: 0,
                    remaining_ttl: ttl,
                    strength: child_str,
                    mode: if parent.mode != 0 { parent.mode } else { 4 },
                    reference_frame: parent.reference_frame,
                    vector: [parent.vector[0] + jx, parent.vector[1] + jy],
                    event_id: parent.event_id,
                    recovered_recently: false,
                };
                continue;
            }

            // Fresh deterministic injection on healthy block
            if inject_cov > 0.0 {
                let r_inj = unit_f32(mix_hash(&[mod_seed, f_u32, bx, by, 0x494E_4A45]));
                if r_inj < inject_cov {
                    let ttl =
                        t_min + (mix_hash(&[mod_seed, f_u32, bx, by, 0x5454_4C49]) % ttl_span);
                    let mode = 1 + (mix_hash(&[mod_seed, f_u32, bx, by, 0x4D4F_4445]) % 4) as u8;
                    let vx =
                        signed_f32(mix_hash(&[mod_seed, f_u32, bx, by, 0x5658_0001])) * 16.0;
                    let vy =
                        signed_f32(mix_hash(&[mod_seed, f_u32, bx, by, 0x5659_0002])) * 8.0;
                    next_blocks[idx] = BlockLossState {
                        damaged: true,
                        age: 0,
                        remaining_ttl: ttl,
                        strength: 1.0,
                        mode,
                        reference_frame: frame_idx.saturating_sub(1),
                        vector: [vx, vy],
                        event_id: f_u32,
                        recovered_recently: false,
                    };
                }
            }
        }
    }

    // Deterministically enforce `max_coverage` cap
    let max_damaged = if max_cov >= 0.9999 {
        total
    } else {
        (max_cov * total as f32).floor().max(0.0) as usize
    };
    let mut damaged_indices: Vec<usize> = next_blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| if b.damaged { Some(i) } else { None })
        .collect();
    if damaged_indices.len() > max_damaged {
        // Keep existing damaged blocks before newly spawned ones, ordered by strength and stable hash
        damaged_indices.sort_by(|&a, &b| {
            was_existing[b]
                .cmp(&was_existing[a])
                .then_with(|| next_blocks[b].strength.total_cmp(&next_blocks[a].strength))
                .then_with(|| {
                    let ha = mix_hash(&[mod_seed, f_u32, a as u32, 0x4341_5000]);
                    let hb = mix_hash(&[mod_seed, f_u32, b as u32, 0x4341_5000]);
                    ha.cmp(&hb)
                })
                .then_with(|| a.cmp(&b))
        });
        for &drop_idx in &damaged_indices[max_damaged..] {
            next_blocks[drop_idx] = BlockLossState::default();
        }
    }

    PacketLossGrid {
        cols,
        rows,
        last_frame: frame_idx,
        blocks: next_blocks,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct PacketLossSimKey {
    cols: u32,
    rows: u32,
    mod_seed: u32,
    inject_cov_bits: u32,
    prop_prob_bits: u32,
    eight_neighbors: bool,
    ttl_min: u32,
    ttl_max: u32,
    decay_bits: u32,
    max_cov_bits: u32,
    resync_interval: i64,
    dir_bias_x_bits: u32,
    dir_bias_y_bits: u32,
    origin_f: i64,
}

const PACKET_LOSS_CACHE_CAP: usize = 16;

fn packet_loss_grid_cache() -> &'static Mutex<VecDeque<(PacketLossSimKey, PacketLossGrid)>> {
    static CACHE: OnceLock<Mutex<VecDeque<(PacketLossSimKey, PacketLossGrid)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(PACKET_LOSS_CACHE_CAP)))
}

/// Deterministically reconstruct the `PacketLossGrid` at `target_frame` from frame `0`
/// (or latest `resync_interval` boundary) so direct seeks match sequential playback bit-for-bit (`GLT-050`, `GLT-051`).
pub fn simulate_packet_loss_to_frame(
    cols: u32,
    rows: u32,
    target_frame: i64,
    mod_seed: u32,
    module: &GlitchModuleInstance,
    reset_now: bool,
) -> PacketLossGrid {
    if cols == 0 || rows == 0 || reset_now || target_frame < 0 {
        return PacketLossGrid::new(cols, rows, target_frame);
    }

    let inject_cov = module.param("coverage", 0.12).clamp(0.0, 1.0);
    let prop_prob = module.param("prop_prob", 0.18).clamp(0.0, 1.0);
    let eight_neighbors = matches!(
        module.str_param("topology", "four_neighbor"),
        "eight_neighbor" | "8" | "moore"
    );
    let max_ttl_cap = MAX_HISTORY_DELAY_FRAMES as f32;
    let ttl_min = module.param("ttl_min", 2.0).round().clamp(1.0, max_ttl_cap) as u32;
    let ttl_max = module
        .param("ttl_max", 8.0)
        .round()
        .clamp(ttl_min as f32, max_ttl_cap) as u32;
    let decay = module.param("decay", 0.75).clamp(0.0, 1.0);
    let max_coverage = module.param("max_coverage", 0.60).clamp(0.0, 1.0);
    let resync_interval = module.param("resync_interval", 0.0).round().max(0.0) as i64;
    let dir_bias = [
        module.param("dir_bias_x", 0.0),
        module.param("dir_bias_y", 0.0),
    ];

    // If resync_interval is active, jump straight to the latest resync boundary!
    let origin_f = if resync_interval > 0 {
        let boundary_f = floor_div(target_frame, resync_interval) * resync_interval;
        if boundary_f > 0 && target_frame == boundary_f {
            return PacketLossGrid::new(cols, rows, target_frame);
        }
        if boundary_f > 0 {
            (boundary_f + 1).max(target_frame.saturating_sub(MAX_PACKET_LOSS_REPLAY_STEPS))
        } else {
            0
        }
    } else if target_frame > MAX_PACKET_LOSS_REPLAY_STEPS {
        target_frame - MAX_PACKET_LOSS_REPLAY_STEPS
    } else {
        0
    };

    let key = PacketLossSimKey {
        cols,
        rows,
        mod_seed,
        inject_cov_bits: inject_cov.to_bits(),
        prop_prob_bits: prop_prob.to_bits(),
        eight_neighbors,
        ttl_min,
        ttl_max,
        decay_bits: decay.to_bits(),
        max_cov_bits: max_coverage.to_bits(),
        resync_interval,
        dir_bias_x_bits: dir_bias[0].to_bits(),
        dir_bias_y_bits: dir_bias[1].to_bits(),
        origin_f,
    };

    // Look up an exact or earlier state sharing identical `(key, origin_f)` so sequential playback
    // advances O(1) steps while preserving bit-for-bit random-seek determinism (`GLT-050`, `GLT-051`)!
    let mut best_cached: Option<PacketLossGrid> = None;
    if let Ok(guard) = packet_loss_grid_cache().lock() {
        for (k, g) in guard.iter() {
            if *k == key && g.last_frame <= target_frame {
                if g.last_frame == target_frame {
                    return g.clone();
                }
                if best_cached
                    .as_ref()
                    .map(|b| g.last_frame > b.last_frame)
                    .unwrap_or(true)
                {
                    best_cached = Some(g.clone());
                }
            }
        }
    }

    let (mut grid, step_start) = match best_cached {
        Some(g) => {
            let next_f = g.last_frame + 1;
            (g, next_f)
        }
        None => (PacketLossGrid::new(cols, rows, origin_f - 1), origin_f),
    };

    for f in step_start..=target_frame {
        let is_resync = resync_interval > 0 && f > 0 && euclid_mod(f, resync_interval) == 0;
        grid = step_packet_loss_ping_pong(
            &grid,
            f,
            mod_seed,
            inject_cov,
            prop_prob,
            eight_neighbors,
            ttl_min,
            ttl_max,
            decay,
            max_coverage,
            dir_bias,
            is_resync,
        );
    }

    if let Ok(mut guard) = packet_loss_grid_cache().lock() {
        if let Some(pos) = guard.iter().position(|(k, _)| *k == key) {
            guard.remove(pos);
        } else if guard.len() >= PACKET_LOSS_CACHE_CAP {
            guard.pop_front();
        }
        guard.push_back((key, grid.clone()));
    }
    grid
}

/// Verify stateful loop convergence of packet-loss propagation over `loop_period` frames (`GLT-059`, §11.3).
/// Returns `(converged, iterations_run)` using isolated pre-roll state.
pub fn check_packet_loss_loop_convergence(
    cols: u32,
    rows: u32,
    loop_period: u32,
    mod_seed: u32,
    module: &GlitchModuleInstance,
    max_iterations: u32,
) -> (bool, u32) {
    if cols == 0 || rows == 0 || loop_period == 0 {
        return (true, 0);
    }
    let inject_cov = module.param("coverage", 0.12).clamp(0.0, 1.0);
    let prop_prob = module.param("prop_prob", 0.18).clamp(0.0, 1.0);
    let eight_neighbors = matches!(
        module.str_param("topology", "four_neighbor"),
        "eight_neighbor" | "8" | "moore"
    );
    let max_ttl_cap = MAX_HISTORY_DELAY_FRAMES as f32;
    let ttl_min = module.param("ttl_min", 2.0).round().clamp(1.0, max_ttl_cap) as u32;
    let ttl_max = module
        .param("ttl_max", 8.0)
        .round()
        .clamp(ttl_min as f32, max_ttl_cap) as u32;
    let decay = module.param("decay", 0.75).clamp(0.0, 1.0);
    let max_coverage = module.param("max_coverage", 0.60).clamp(0.0, 1.0);
    let resync_interval = module.param("resync_interval", 0.0).round().max(0.0) as i64;
    let dir_bias = [
        module.param("dir_bias_x", 0.0),
        module.param("dir_bias_y", 0.0),
    ];

    let max_it = max_iterations.clamp(1, 32);
    let mut grid = PacketLossGrid::new(cols, rows, -1);
    let mut prev_boundary: Option<Vec<BlockLossState>> = None;

    for iter in 1..=max_it {
        let base_f = (iter as i64 - 1) * (loop_period as i64);
        for f in 0..(loop_period as i64) {
            let abs_f = base_f + f;
            let is_resync =
                resync_interval > 0 && abs_f > 0 && euclid_mod(abs_f, resync_interval) == 0;
            grid = step_packet_loss_ping_pong(
                &grid,
                f,
                mod_seed,
                inject_cov,
                prop_prob,
                eight_neighbors,
                ttl_min,
                ttl_max,
                decay,
                max_coverage,
                dir_bias,
                is_resync,
            );
        }
        if let Some(ref prev_b) = prev_boundary {
            let same = prev_b.len() == grid.blocks.len()
                && prev_b.iter().zip(grid.blocks.iter()).all(|(a, b)| {
                    a.damaged == b.damaged
                        && a.remaining_ttl == b.remaining_ttl
                        && (a.strength - b.strength).abs() <= 1e-4
                });
            if same {
                return (true, iter);
            }
        }
        prev_boundary = Some(grid.blocks.clone());
    }
    (false, max_it)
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

/// Find the nearest healthy block `(nbx, nby)` in Euclidean grid distance, with deterministic tie-breaking.
fn find_nearest_healthy_block(grid: &PacketLossGrid, bx: u32, by: u32) -> Option<(u32, u32)> {
    let cols = grid.cols as i32;
    let rows = grid.rows as i32;
    let max_r = cols.max(rows);
    let mut best: Option<(i32, u32, u32)> = None;

    for r in 1..=max_r {
        if let Some((best_d2, _, _)) = best {
            if r * r > best_d2 {
                break;
            }
        }
        let x_lo = (bx as i32 - r).max(0);
        let x_hi = (bx as i32 + r).min(cols - 1);
        let y_lo = (by as i32 - r).max(0);
        let y_hi = (by as i32 + r).min(rows - 1);

        for ny in y_lo..=y_hi {
            for nx in x_lo..=x_hi {
                // Only inspect perimeter of Chebyshev ring `r`
                if (nx - bx as i32).abs() != r && (ny - by as i32).abs() != r {
                    continue;
                }
                let idx = (ny as u32 * grid.cols + nx as u32) as usize;
                if !grid.blocks[idx].damaged {
                    let dx = nx - bx as i32;
                    let dy = ny - by as i32;
                    let d2 = dx * dx + dy * dy;
                    let cand = (d2, ny as u32, nx as u32);
                    if best.map(|b| cand < b).unwrap_or(true) {
                        best = Some(cand);
                    }
                }
            }
        }
    }
    best.map(|(_, ny, nx)| (nx, ny))
}

/// Apply Packet-Loss Propagation and Concealment (`G-017`, §§6.2–6.3, `GLT-016`, `GLT-017`).
///
/// Renders all 5 concealment modes (`"none"`, `"nearest_neighbor"`, `"previous_valid"`,
/// `"directional_interp"`, `"motion_compensated"`), populates `frame.block_state`,
/// `frame.damage_mask`, and `frame.region_ids`, and records input history into `temporal_state`.
pub fn apply_packet_loss(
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

    let bw_ref = module.param("block_w", 32.0).round().clamp(1.0, 2048.0) as u32;
    let bh_ref = module.param("block_h", 16.0).round().clamp(1.0, 2048.0) as u32;
    let ref_h_safe = ref_h.max(1);
    let ref_w = ((w as f64 / h.max(1) as f64) * ref_h_safe as f64)
        .round()
        .max(1.0) as u32;
    let cols = ref_w.div_ceil(bw_ref).clamp(1, 256).min(w);
    let rows = ref_h_safe.div_ceil(bh_ref).clamp(1, 256).min(h);

    let conceal_mode = module.str_param("conceal_mode", "previous_valid");
    let dropout_fill = module.str_param("dropout_fill", "black");
    let boundary = module.str_param("boundary", "hold");
    let loop_period = module.param("loop_period", 0.0).round().max(0.0) as u32;
    let edge = parse_edge(module.str_param("edge_mode", "clamp"));
    let filter = parse_filter(module.str_param("sampling", "linear"));

    let grid = simulate_packet_loss_to_frame(cols, rows, clock_f, mod_seed, module, reset_now);
    let orig = frame.rgba.clone();

    // Check whether any real historical frame exists and whether any healthy block exists
    let avail = collect_available_frames(history, temporal_state.as_deref(), w, h);
    let has_any_history = !avail.is_empty();
    let any_healthy = grid.blocks.iter().any(|b| !b.damaged);
    let need_history_lookup = (has_any_history || boundary == "transparent")
        && match conceal_mode {
            "none" => false,
            "nearest_neighbor" | "directional_interp" => !any_healthy,
            _ => true,
        };

    let fallback_pixel = |orig_px: [f32; 4]| -> [f32; 4] {
        if dropout_fill == "transparent" {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            [0.0, 0.0, 0.0, orig_px[3]]
        }
    };

    let wi = w as usize;
    let is_motion_comp = conceal_mode == "motion_compensated";

    {
        // Zero-copy borrowed reference map for all non-filtered modes (0 MB allocated vs 400 MB!),
        // plus on-demand f32 map ONLY when `motion_compensated` requires filtered subpixel sampling.
        let mut ref_frames: HashMap<i64, Option<RefFrame<'_>>> = HashMap::new();
        let mut f32_frames: HashMap<i64, Option<Vec<[f32; 4]>>> = HashMap::new();

        if need_history_lookup {
            if is_motion_comp {
                let mut cache = HistoryCache::new(
                    history,
                    temporal_state.as_deref(),
                    clock_f,
                    &orig,
                    w,
                    h,
                    boundary,
                    loop_period,
                );
                for blk in &grid.blocks {
                    if blk.damaged {
                        let _ = cache.get(blk.reference_frame);
                    }
                }
                f32_frames = cache.entries;
            } else {
                for blk in &grid.blocks {
                    if blk.damaged {
                        ref_frames.entry(blk.reference_frame).or_insert_with(|| {
                            resolve_history_ref(
                                history,
                                temporal_state.as_deref(),
                                &avail,
                                blk.reference_frame,
                                clock_f,
                                &orig,
                                w,
                                h,
                                boundary,
                                loop_period,
                            )
                        });
                    }
                }
            }
        }

        // Partition frame buffers into strictly disjoint per-block-row mutable slices for parallel rendering
        let mut bands: Vec<(
            u32,
            u32,
            u32,
            &mut [[f32; 4]],
            &mut [u32],
            &mut [u8],
            &mut [f32],
            &mut [[f32; 2]],
            &mut [[f32; 2]],
        )> = Vec::with_capacity(rows as usize);

        let mut rest_rgba = frame.rgba.as_mut_slice();
        let mut rest_rid = frame.region_ids.as_mut_slice();
        let mut rest_bst = frame.block_state.as_mut_slice();
        let mut rest_dmg = frame.damage_mask.as_mut_slice();
        let mut rest_disp = frame.displacement.as_mut_slice();
        let mut rest_flow = frame.flow_debug.as_mut_slice();
        let mut cur_y = 0u32;

        for by in 0..rows {
            let (y0, y1) = block_span(by, rows, h);
            let bh = y1.saturating_sub(y0);
            if bh == 0 {
                continue;
            }
            let skip = ((y0 - cur_y) as usize) * wi;
            let take = (bh as usize) * wi;
            let (_, r1) = rest_rgba.split_at_mut(skip);
            let (s_rgba, r2) = r1.split_at_mut(take);
            rest_rgba = r2;
            let (_, i1) = rest_rid.split_at_mut(skip);
            let (s_rid, i2) = i1.split_at_mut(take);
            rest_rid = i2;
            let (_, b1) = rest_bst.split_at_mut(skip);
            let (s_bst, b2) = b1.split_at_mut(take);
            rest_bst = b2;
            let (_, d1) = rest_dmg.split_at_mut(skip);
            let (s_dmg, d2) = d1.split_at_mut(take);
            rest_dmg = d2;
            let (_, p1) = rest_disp.split_at_mut(skip);
            let (s_disp, p2) = p1.split_at_mut(take);
            rest_disp = p2;
            let (_, f1) = rest_flow.split_at_mut(skip);
            let (s_flow, f2) = f1.split_at_mut(take);
            rest_flow = f2;
            cur_y = y1;
            bands.push((by, y0, y1, s_rgba, s_rid, s_bst, s_dmg, s_disp, s_flow));
        }

        bands.into_par_iter().for_each(
            |(by, y0, y1, s_rgba, s_rid, s_bst, s_dmg, s_disp, s_flow)| {
                let bh = y1 - y0;
                for bx in 0..cols {
                    let (x0, x1) = block_span(bx, cols, w);
                    let bw = x1.saturating_sub(x0);
                    if bw == 0 {
                        continue;
                    }
                    let bidx = (by * cols + bx) as usize;
                    let blk = &grid.blocks[bidx];

                    if !blk.damaged {
                        let st_code = if blk.recovered_recently { 3u8 } else { 0u8 };
                        for ly in 0..bh {
                            let lrow = (ly as usize) * wi;
                            for x in x0..x1 {
                                let li = lrow + x as usize;
                                s_rid[li] = bidx as u32;
                                s_bst[li] = st_code;
                            }
                        }
                        continue;
                    }

                    let ref_frame_opt: Option<RefFrame<'_>> =
                        if need_history_lookup && !is_motion_comp {
                            ref_frames.get(&blk.reference_frame).and_then(|o| *o)
                        } else {
                            None
                        };
                    let ref_f32_opt: Option<&[[f32; 4]]> = if need_history_lookup && is_motion_comp
                    {
                        f32_frames
                            .get(&blk.reference_frame)
                            .and_then(|o| o.as_deref())
                    } else {
                        None
                    };

                    // Precompute neighbor lookups once per damaged block
                    let nearest_healthy = if conceal_mode == "nearest_neighbor"
                        || conceal_mode == "directional_interp"
                        || (conceal_mode == "previous_valid" && ref_frame_opt.is_none())
                    {
                        find_nearest_healthy_block(&grid, bx, by)
                    } else {
                        None
                    };

                    let (left_edge_x, right_edge_x, top_edge_y, bot_edge_y) =
                        if conceal_mode == "directional_interp" {
                            let mut lx: Option<u32> = None;
                            for cx in (0..bx).rev() {
                                if !grid.blocks[(by * cols + cx) as usize].damaged {
                                    let (_, cx1) = block_span(cx, cols, w);
                                    if cx1 > 0 {
                                        lx = Some(cx1 - 1);
                                    }
                                    break;
                                }
                            }
                            let mut rx: Option<u32> = None;
                            for cx in (bx + 1)..cols {
                                if !grid.blocks[(by * cols + cx) as usize].damaged {
                                    let (cx0, _) = block_span(cx, cols, w);
                                    if cx0 < w {
                                        rx = Some(cx0);
                                    }
                                    break;
                                }
                            }
                            let mut ty: Option<u32> = None;
                            for cy in (0..by).rev() {
                                if !grid.blocks[(cy * cols + bx) as usize].damaged {
                                    let (_, cy1) = block_span(cy, rows, h);
                                    if cy1 > 0 {
                                        ty = Some(cy1 - 1);
                                    }
                                    break;
                                }
                            }
                            let mut by_edge: Option<u32> = None;
                            for cy in (by + 1)..rows {
                                if !grid.blocks[(cy * cols + bx) as usize].damaged {
                                    let (cy0, _) = block_span(cy, rows, h);
                                    if cy0 < h {
                                        by_edge = Some(cy0);
                                    }
                                    break;
                                }
                            }
                            (lx, rx, ty, by_edge)
                        } else {
                            (None, None, None, None)
                        };

                    // Precompute nearest healthy block bounds once per damaged block
                    let nh_bounds = nearest_healthy.map(|(nbx, nby)| {
                        let (nx0, nx1) = block_span(nbx, cols, w);
                        let (ny0, ny1) = block_span(nby, rows, h);
                        (nx0, nx1.saturating_sub(nx0).max(1), ny0, ny1.saturating_sub(ny0).max(1))
                    });

                    let mvx = scale_ref_px(blk.vector[0], h, ref_h_safe);
                    let mvy = scale_ref_px(blk.vector[1], h, ref_h_safe);
                    let dmg_w = (amount * blk.strength.clamp(0.2, 1.0)).clamp(0.0, 1.0);
                    let eff_filter = if filter == SampleFilter::Nearest {
                        SampleFilter::Linear
                    } else {
                        filter
                    };

                    for y in y0..y1 {
                        let ly = y - y0;
                        let grow = (y as usize) * wi;
                        let lrow = (ly as usize) * wi;
                        let nh_sy = nh_bounds.map(|(_, _, ny0, nh)| {
                            (ny0 + ((ly as u64 * nh as u64) / bh as u64) as u32).min(h - 1) as usize
                                * wi
                        });

                        for x in x0..x1 {
                            let i = grow + x as usize;
                            let li = lrow + x as usize;
                            let lx = x - x0;
                            let cur = orig[i];
                            s_rid[li] = bidx as u32;

                            let (concealed, st_code): ([f32; 4], u8) = match conceal_mode {
                                "none" => (fallback_pixel(cur), 1),
                                "nearest_neighbor" => {
                                    if let (Some((nx0, nw, _, _)), Some(sy_row)) =
                                        (nh_bounds, nh_sy)
                                    {
                                        let sx = (nx0 + ((lx as u64 * nw as u64) / bw as u64) as u32)
                                            .min(w - 1) as usize;
                                        (orig[sy_row + sx], 2)
                                    } else if let Some(rf) = ref_frame_opt {
                                        (rf.pixel(i), 2)
                                    } else {
                                        (fallback_pixel(cur), 1)
                                    }
                                }
                                "previous_valid" => {
                                    if let Some(rf) = ref_frame_opt {
                                        (rf.pixel(i), 2)
                                    } else if let (Some((nx0, nw, _, _)), Some(sy_row)) =
                                        (nh_bounds, nh_sy)
                                    {
                                        let sx = (nx0 + ((lx as u64 * nw as u64) / bw as u64) as u32)
                                            .min(w - 1) as usize;
                                        (orig[sy_row + sx], 2)
                                    } else {
                                        (fallback_pixel(cur), 1)
                                    }
                                }
                                "directional_interp" => {
                                    let horiz: Option<([f32; 4], f32)> =
                                        match (left_edge_x, right_edge_x) {
                                            (Some(ex0), Some(ex1)) => {
                                                let c0 = orig[grow + ex0 as usize];
                                                let c1 = orig[grow + ex1 as usize];
                                                let d0 = x.saturating_sub(ex0) as f32;
                                                let d1 = ex1.saturating_sub(x) as f32;
                                                let span_d = (d0 + d1).max(1.0);
                                                let t = (d0 / span_d).clamp(0.0, 1.0);
                                                Some((
                                                    [
                                                        c0[0] + (c1[0] - c0[0]) * t,
                                                        c0[1] + (c1[1] - c0[1]) * t,
                                                        c0[2] + (c1[2] - c0[2]) * t,
                                                        c0[3] + (c1[3] - c0[3]) * t,
                                                    ],
                                                    1.0 / span_d,
                                                ))
                                            }
                                            (Some(ex0), None) => {
                                                let d0 = x.saturating_sub(ex0).max(1) as f32;
                                                Some((orig[grow + ex0 as usize], 1.0 / d0))
                                            }
                                            (None, Some(ex1)) => {
                                                let d1 = ex1.saturating_sub(x).max(1) as f32;
                                                Some((orig[grow + ex1 as usize], 1.0 / d1))
                                            }
                                            (None, None) => None,
                                        };

                                    let vert: Option<([f32; 4], f32)> =
                                        match (top_edge_y, bot_edge_y) {
                                            (Some(ey0), Some(ey1)) => {
                                                let c0 = orig[(ey0 as usize) * wi + x as usize];
                                                let c1 = orig[(ey1 as usize) * wi + x as usize];
                                                let d0 = y.saturating_sub(ey0) as f32;
                                                let d1 = ey1.saturating_sub(y) as f32;
                                                let span_d = (d0 + d1).max(1.0);
                                                let t = (d0 / span_d).clamp(0.0, 1.0);
                                                Some((
                                                    [
                                                        c0[0] + (c1[0] - c0[0]) * t,
                                                        c0[1] + (c1[1] - c0[1]) * t,
                                                        c0[2] + (c1[2] - c0[2]) * t,
                                                        c0[3] + (c1[3] - c0[3]) * t,
                                                    ],
                                                    1.0 / span_d,
                                                ))
                                            }
                                            (Some(ey0), None) => {
                                                let d0 = y.saturating_sub(ey0).max(1) as f32;
                                                Some((
                                                    orig[(ey0 as usize) * wi + x as usize],
                                                    1.0 / d0,
                                                ))
                                            }
                                            (None, Some(ey1)) => {
                                                let d1 = ey1.saturating_sub(y).max(1) as f32;
                                                Some((
                                                    orig[(ey1 as usize) * wi + x as usize],
                                                    1.0 / d1,
                                                ))
                                            }
                                            (None, None) => None,
                                        };

                                    match (horiz, vert) {
                                        (Some((ch, wh)), Some((cv, wv))) => {
                                            let inv = 1.0 / (wh + wv).max(1e-6);
                                            (
                                                [
                                                    (ch[0] * wh + cv[0] * wv) * inv,
                                                    (ch[1] * wh + cv[1] * wv) * inv,
                                                    (ch[2] * wh + cv[2] * wv) * inv,
                                                    (ch[3] * wh + cv[3] * wv) * inv,
                                                ],
                                                2,
                                            )
                                        }
                                        (Some((ch, _)), None) => (ch, 2),
                                        (None, Some((cv, _))) => (cv, 2),
                                        (None, None) => {
                                            if let (Some((nx0, nw, _, _)), Some(sy_row)) =
                                                (nh_bounds, nh_sy)
                                            {
                                                let sx = (nx0
                                                    + ((lx as u64 * nw as u64) / bw as u64) as u32)
                                                    .min(w - 1)
                                                    as usize;
                                                (orig[sy_row + sx], 2)
                                            } else if let Some(rf) = ref_frame_opt {
                                                (rf.pixel(i), 2)
                                            } else {
                                                (fallback_pixel(cur), 1)
                                            }
                                        }
                                    }
                                }
                                "motion_compensated" => {
                                    let src_buf = ref_f32_opt.unwrap_or(&orig);
                                    let c = sample_rgba_f32(
                                        src_buf,
                                        w,
                                        h,
                                        x as f32 - mvx,
                                        y as f32 - mvy,
                                        eff_filter,
                                        edge,
                                    );
                                    s_disp[li] = [mvx, mvy];
                                    s_flow[li] = [mvx, mvy];
                                    (c, 2)
                                }
                                _ => {
                                    if let Some(rf) = ref_frame_opt {
                                        (rf.pixel(i), 2)
                                    } else {
                                        (fallback_pixel(cur), 1)
                                    }
                                }
                            };

                            s_rgba[li] = [
                                cur[0] + (concealed[0] - cur[0]) * amount,
                                cur[1] + (concealed[1] - cur[1]) * amount,
                                cur[2] + (concealed[2] - cur[2]) * amount,
                                cur[3] + (concealed[3] - cur[3]) * amount,
                            ];
                            s_bst[li] = st_code;
                            s_dmg[li] = s_dmg[li].max(dmg_w);
                        }
                    }
                }
            },
        );
    }

    // Record pre-module input frame into temporal_state ring under history memory budget
    if let Some(st) = temporal_state {
        if clock_f >= 0 {
            let ttl_max = module.param("ttl_max", 8.0).round().clamp(1.0, 64.0) as usize;
            let cap = ring_budget_cap(w, h, ttl_max + 4);
            let in_u8 = linear_premul_to_u8_srgb(&orig);
            st.record_ring_input(clock_f as u32, clock_f as f64 / 30.0, &in_u8, w, h, cap);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glitch::settings::GlitchModuleKind;

    fn solid_buf(w: u32, h: u32, rgba: [f32; 4]) -> Vec<[f32; 4]> {
        vec![rgba; (w * h) as usize]
    }

    #[test]
    fn glt_016_packet_loss_one_hop_ttl_recovery_and_no_wrap() {
        // 5x5 grid with a single damaged block at the top-left corner (0, 0)
        let mut grid = PacketLossGrid::new(5, 5, 0);
        grid.blocks[0] = BlockLossState {
            damaged: true,
            age: 0,
            remaining_ttl: 2,
            strength: 1.0,
            mode: 2,
            reference_frame: 0,
            vector: [0.0, 0.0],
            event_id: 1,
            recovered_recently: false,
        };

        // Step 1: prop_prob = 1.0, 4-neighbors, inject = 0.0
        let g1 = step_packet_loss_ping_pong(
            &grid,
            1,
            1234,
            0.0,
            1.0,
            false,
            2,
            2,
            0.75,
            1.0,
            [0.0, 0.0],
            false,
        );
        // (0,0) still damaged with ttl=1, age=1, strength=0.75
        assert!(g1.blocks[0].damaged);
        assert_eq!(g1.blocks[0].remaining_ttl, 1);
        assert_eq!(g1.blocks[0].age, 1);
        assert!((g1.blocks[0].strength - 0.75).abs() < 1e-6);
        // Exact 1-hop 4-neighbors (1,0) and (0,1) infected
        assert!(g1.blocks[1].damaged);
        assert!(g1.blocks[5].damaged);
        // Diagonal (1,1) and 2-hop (2,0) NOT infected in 1 step; NO boundary wrap to (4,0) or (0,4)!
        assert!(!g1.blocks[6].damaged);
        assert!(!g1.blocks[2].damaged);
        assert!(!g1.blocks[4].damaged);
        assert!(!g1.blocks[20].damaged);

        // Step 2: (0,0) expires -> recovered_recently == true, damaged == false
        let g2 = step_packet_loss_ping_pong(
            &g1,
            2,
            1234,
            0.0,
            0.0,
            false,
            2,
            2,
            0.75,
            1.0,
            [0.0, 0.0],
            false,
        );
        assert!(!g2.blocks[0].damaged);
        assert!(g2.blocks[0].recovered_recently);

        // Hard resync clears all damage cleanly
        let g_resync = step_packet_loss_ping_pong(
            &g2,
            3,
            1234,
            0.5,
            1.0,
            true,
            2,
            4,
            0.75,
            1.0,
            [0.0, 0.0],
            true,
        );
        assert!(g_resync.blocks.iter().all(|b| !b.damaged));
    }

    #[test]
    fn glt_017_all_damaged_fallback_and_concealment_modes() {
        let w = 16;
        let h = 16;
        let mut hist = HashMap::new();
        hist.insert(0i64, solid_buf(w, h, [0.1, 0.8, 0.2, 1.0]));
        hist.insert(1i64, solid_buf(w, h, [0.9, 0.1, 0.1, 1.0]));

        for mode in [
            "none",
            "nearest_neighbor",
            "previous_valid",
            "directional_interp",
            "motion_compensated",
        ] {
            let mut m = GlitchModuleInstance::new("pl_all", GlitchModuleKind::PacketLoss);
            m.string_params.insert("conceal_mode".into(), mode.into());
            m.params.insert("coverage".into(), 1.0);
            m.params.insert("max_coverage".into(), 1.0);
            m.params.insert("block_w".into(), 540.0);
            m.params.insert("block_h".into(), 540.0);

            // Without history (100% damaged, no neighbor, no history) -> deterministic fallback, no panic/NaN
            let mut f_no_hist = GlitchFrame::with_rgba(w, h, solid_buf(w, h, [0.8, 0.6, 0.4, 1.0]));
            apply_packet_loss(&mut f_no_hist, &m, 77, 1080, 1, None, None, false);
            assert!(f_no_hist
                .rgba
                .iter()
                .all(|p| p.iter().all(|v| v.is_finite())));

            // With history -> previous_valid recovers frame 0 cleanly
            let mut f_hist = GlitchFrame::with_rgba(w, h, solid_buf(w, h, [0.9, 0.1, 0.1, 1.0]));
            apply_packet_loss(&mut f_hist, &m, 77, 1080, 1, Some(&hist), None, false);
            if mode == "previous_valid" {
                assert!((f_hist.rgba[0][1] - 0.8).abs() < 1e-5);
                assert_eq!(f_hist.block_state[0], 2);
            }
        }
    }

    #[test]
    fn glt_050_direct_seek_matches_sequential_packet_loss_and_time_fragments() {
        let mut m_pl = GlitchModuleInstance::new("pl_seek", GlitchModuleKind::PacketLoss);
        m_pl.params.insert("coverage".into(), 0.25);
        m_pl.params.insert("prop_prob".into(), 0.35);
        m_pl.params.insert("resync_interval".into(), 10.0);

        // Sequential stepping 0..=14 vs direct simulate_packet_loss_to_frame(14)
        let mut seq = PacketLossGrid::new(12, 8, -1);
        for f in 0..=14 {
            let resync = f > 0 && f % 10 == 0;
            seq = step_packet_loss_ping_pong(
                &seq,
                f,
                999,
                0.25,
                0.35,
                false,
                2,
                8,
                0.75,
                0.60,
                [0.0, 0.0],
                resync,
            );
        }
        let direct = simulate_packet_loss_to_frame(12, 8, 14, 999, &m_pl, false);
        assert_eq!(seq.blocks, direct.blocks);

        // TimeFragments freeze anchor & channel_specific determinism
        let w = 17;
        let h = 13;
        let mut hist = HashMap::new();
        for f in 0..=10 {
            let v = f as f32 / 10.0;
            hist.insert(f, solid_buf(w, h, [v, 1.0 - v, (v * 0.5), 1.0]));
        }
        let mut m_tf = GlitchModuleInstance::new("tf_freeze", GlitchModuleKind::TimeFragments);
        m_tf.string_params.insert("mode".into(), "freeze".into());
        m_tf.params.insert("coverage".into(), 1.0);
        m_tf.params.insert("hold_duration".into(), 4.0);

        let mut f6 = GlitchFrame::with_rgba(w, h, hist[&6].clone());
        let mut warn = Vec::new();
        apply_time_fragments(&mut f6, &m_tf, 42, 0, 1080, 6, Some(&hist), None, &mut warn);
        // Freeze anchor for frame 6 with hold_duration=4 is frame 4!
        assert!((f6.rgba[0][0] - 0.4).abs() < 1e-5);
    }

    #[test]
    fn glt_007_tiny_and_odd_dimensions_no_panic() {
        let mut m_tf = GlitchModuleInstance::new("tf_tiny", GlitchModuleKind::TimeFragments);
        m_tf.string_params
            .insert("mode".into(), "channel_specific".into());
        m_tf.params.insert("coverage".into(), 1.0);
        let mut m_pl = GlitchModuleInstance::new("pl_tiny", GlitchModuleKind::PacketLoss);
        m_pl.string_params
            .insert("conceal_mode".into(), "directional_interp".into());
        m_pl.params.insert("coverage".into(), 0.5);

        for &(w, h) in &[(1, 1), (1, 17), (17, 1), (97, 65)] {
            let mut f = GlitchFrame::with_rgba(w, h, solid_buf(w, h, [0.3, 0.4, 0.5, 1.0]));
            let mut warnings = Vec::new();
            apply_time_fragments(&mut f, &m_tf, 5, 0, 1080, 2, None, None, &mut warnings);
            assert!(!warnings.is_empty());
            apply_packet_loss(&mut f, &m_pl, 5, 1080, 2, None, None, false);
        }
    }
}
