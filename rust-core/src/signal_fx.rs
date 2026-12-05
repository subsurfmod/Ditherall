//! Modular Signal, Analog, Generative & Temporal Video/Dither FX Passes
//! All passes are Rayon-parallelized and reusable as both Dither Engine modes
//! and composable/keyframeable Video Timeline FX Layers.

use crate::adjust::separable_box_blur;
use crate::color::luma_rec709;
use crate::krita::krita_noise_2d;
use crate::palette::CompiledPalette;
use rayon::prelude::*;
use std::collections::{HashMap, VecDeque};
use std::f32::consts::PI;

pub const DEFAULT_HISTORY_BUDGET_BYTES: usize = 120 * 1024 * 1024;

/// Snapshot checkpoint of a layer's temporal state at frame `frame_idx` for deterministic
/// random-access seek & range-export preroll replay (Doc 3 §10.2, V14/V15).
#[derive(Clone)]
pub struct LayerCheckpoint {
    pub frame_idx: u32,
    pub w: u32,
    pub h: u32,
    pub prev_input: Option<(u32, Vec<u8>)>,
    pub prev_output: Option<(u32, Vec<u8>)>,
    pub prev_prev_input: Option<(u32, Vec<u8>)>,
    pub prev_prev_output: Option<(u32, Vec<u8>)>,
    pub rd_a: Vec<f32>,
    pub rd_b: Vec<f32>,
    pub rd_gw: usize,
    pub rd_gh: usize,
    pub rd_last_frame: Option<u32>,
    pub held_frame: Option<(u32, Vec<u8>)>,
    pub ring_tail: Vec<(u32, f64, Vec<u8>)>,
}

impl LayerCheckpoint {
    pub fn memory_bytes(&self) -> usize {
        self.prev_input.as_ref().map(|(_, b)| b.len()).unwrap_or(0)
            + self.prev_output.as_ref().map(|(_, b)| b.len()).unwrap_or(0)
            + self.prev_prev_input.as_ref().map(|(_, b)| b.len()).unwrap_or(0)
            + self.prev_prev_output.as_ref().map(|(_, b)| b.len()).unwrap_or(0)
            + self.held_frame.as_ref().map(|(_, b)| b.len()).unwrap_or(0)
            + self.ring_tail.iter().map(|(_, _, b)| b.len()).sum::<usize>()
            + (self.rd_a.len() + self.rd_b.len()) * std::mem::size_of::<f32>()
    }
}

/// Per-layer temporal state (Audit §2.2 / §7.8 / §7.9 / §7.10, Doc 3 §10.2):
/// Isolated by `layer_id`, never cross-contaminating stacked temporal layers,
/// idempotent on same-frame slider re-renders, checkpointed for seek/range equivalence,
/// and strictly bounded in total bytes.
#[derive(Default)]
pub struct LayerTemporalState {
    pub w: u32,
    pub h: u32,
    pub last_frame_idx: Option<u32>,
    /// Ring buffer of `(frame_idx, time_seconds, rgba8)` captured immediately before this layer runs.
    pub ring: VecDeque<(u32, f64, Vec<u8>)>,
    /// Separate previous INPUT frame (for optical flow / block motion estimation).
    pub prev_input: Option<(u32, Vec<u8>)>,
    /// Separate previous OUTPUT frame (for recursive feedback smear / datamosh / video feedback).
    pub prev_output: Option<(u32, Vec<u8>)>,
    /// Committed input/output from the frame strictly BEFORE `last_frame_idx`, guaranteeing
    /// same-frame re-renders NEVER double-advance recursive temporal state (QA-033!).
    pub prev_prev_input: Option<(u32, Vec<u8>)>,
    pub prev_prev_output: Option<(u32, Vec<u8>)>,
    /// Persistent Gray-Scott live chemical fields (A, B) for stateful Reaction-Diffusion.
    pub rd_a: Vec<f32>,
    pub rd_b: Vec<f32>,
    pub rd_gw: usize,
    pub rd_gh: usize,
    pub rd_last_frame: Option<u32>,
    /// Periodic checkpoints for bounded seek replay (kept under total history byte budget).
    pub checkpoints: VecDeque<LayerCheckpoint>,
    /// Frame hold cached frame `(held_frame_idx, rgba8)`.
    pub held_frame: Option<(u32, Vec<u8>)>,
}

impl LayerTemporalState {
    pub fn clear(&mut self) {
        self.ring.clear();
        self.prev_input = None;
        self.prev_output = None;
        self.prev_prev_input = None;
        self.prev_prev_output = None;
        self.rd_a.clear();
        self.rd_b.clear();
        self.rd_gw = 0;
        self.rd_gh = 0;
        self.rd_last_frame = None;
        self.last_frame_idx = None;
        self.checkpoints.clear();
        self.held_frame = None;
    }

    /// Save a checkpoint at `frame_idx` (e.g. every 15 frames) for deterministic seek replay.
    pub fn save_checkpoint(&mut self, frame_idx: u32, max_checkpoints: usize) {
        if self.checkpoints.back().map(|c| c.frame_idx) == Some(frame_idx) {
            return;
        }
        while self.checkpoints.len() >= max_checkpoints.max(1) {
            self.checkpoints.pop_front();
        }
        let ring_skip = self.ring.len().saturating_sub(8);
        self.checkpoints.push_back(LayerCheckpoint {
            frame_idx,
            w: self.w,
            h: self.h,
            prev_input: self.prev_input.clone(),
            prev_output: self.prev_output.clone(),
            prev_prev_input: self.prev_prev_input.clone(),
            prev_prev_output: self.prev_prev_output.clone(),
            rd_a: self.rd_a.clone(),
            rd_b: self.rd_b.clone(),
            rd_gw: self.rd_gw,
            rd_gh: self.rd_gh,
            rd_last_frame: self.rd_last_frame,
            held_frame: self.held_frame.clone(),
            ring_tail: self.ring.iter().skip(ring_skip).cloned().collect(),
        });
    }

    /// Restore the nearest checkpoint with `cp.frame_idx <= target_frame` and matching dims.
    /// Returns the restored checkpoint's `frame_idx` so caller can replay `(cp_frame + 1)..=target_frame`.
    pub fn restore_nearest_checkpoint(&mut self, target_frame: u32, w: u32, h: u32) -> Option<u32> {
        let best = self
            .checkpoints
            .iter()
            .rev()
            .find(|c| c.frame_idx <= target_frame && c.w == w && c.h == h)
            .cloned()?;
        let cf = best.frame_idx;
        self.w = best.w;
        self.h = best.h;
        self.last_frame_idx = Some(cf);
        self.prev_input = best.prev_input;
        self.prev_output = best.prev_output;
        self.prev_prev_input = best.prev_prev_input;
        self.prev_prev_output = best.prev_prev_output;
        self.rd_a = best.rd_a;
        self.rd_b = best.rd_b;
        self.rd_gw = best.rd_gw;
        self.rd_gh = best.rd_gh;
        self.rd_last_frame = best.rd_last_frame;
        self.held_frame = best.held_frame;
        self.ring = best.ring_tail.into_iter().collect();
        Some(cf)
    }

    /// Previous input strictly prior to `frame_idx` (safe across repeated same-frame renders!).
    pub fn prev_input_before(&self, frame_idx: u32, expected_len: usize) -> Option<&[u8]> {
        if let Some((f, ref b)) = self.prev_input {
            if f < frame_idx && b.len() == expected_len {
                return Some(b.as_slice());
            }
        }
        if let Some((f, ref b)) = self.prev_prev_input {
            if f < frame_idx && b.len() == expected_len {
                return Some(b.as_slice());
            }
        }
        None
    }

    /// Previous output strictly prior to `frame_idx` (safe across repeated same-frame renders!).
    pub fn prev_output_before(&self, frame_idx: u32, expected_len: usize) -> Option<&[u8]> {
        if let Some((f, ref b)) = self.prev_output {
            if f < frame_idx && b.len() == expected_len {
                return Some(b.as_slice());
            }
        }
        if let Some((f, ref b)) = self.prev_prev_output {
            if f < frame_idx && b.len() == expected_len {
                return Some(b.as_slice());
            }
        }
        None
    }

    /// Commit current frame's input/output without double-advancing on repeated same-frame renders.
    pub fn commit_io(&mut self, frame_idx: u32, input: Option<Vec<u8>>, output: Option<Vec<u8>>) {
        let same_frame = self.last_frame_idx == Some(frame_idx);
        if !same_frame {
            if self.prev_input.is_some() {
                self.prev_prev_input = self.prev_input.take();
            }
            if self.prev_output.is_some() {
                self.prev_prev_output = self.prev_output.take();
            }
        }
        if let Some(inp) = input {
            self.prev_input = Some((frame_idx, inp));
        }
        if let Some(out) = output {
            self.prev_output = Some((frame_idx, out));
        }
        self.last_frame_idx = Some(frame_idx);
    }

    /// Number of buffered frames currently held by this layer (for UI temporal status feedback).
    pub fn buffered_frames(&self) -> usize {
        if !self.ring.is_empty() {
            return self.ring.len();
        }
        let mut cnt = 0usize;
        if self.prev_output.is_some() || self.prev_input.is_some() || self.held_frame.is_some() || self.rd_last_frame.is_some() {
            cnt += 1;
        }
        if self.prev_prev_output.is_some() || self.prev_prev_input.is_some() {
            cnt += 1;
        }
        cnt
    }

    pub fn memory_bytes(&self) -> usize {
        let ring_b: usize = self.ring.iter().map(|(_, _, b)| b.len()).sum();
        let pi_b = self.prev_input.as_ref().map(|(_, b)| b.len()).unwrap_or(0);
        let po_b = self.prev_output.as_ref().map(|(_, b)| b.len()).unwrap_or(0);
        let ppi_b = self.prev_prev_input.as_ref().map(|(_, b)| b.len()).unwrap_or(0);
        let ppo_b = self.prev_prev_output.as_ref().map(|(_, b)| b.len()).unwrap_or(0);
        let rd_b = (self.rd_a.len() + self.rd_b.len()) * std::mem::size_of::<f32>();
        let cp_b: usize = self.checkpoints.iter().map(|c| c.memory_bytes()).sum();
        let hf_b = self.held_frame.as_ref().map(|(_, b)| b.len()).unwrap_or(0);
        ring_b + pi_b + po_b + ppi_b + ppo_b + rd_b + cp_b + hf_b
    }

    /// Record pre-layer input frame into this layer's ring buffer.
    /// - Dimension mismatch or backward seek resets state cleanly.
    /// - Re-rendering the exact same `frame_idx` NEVER mutates history (slider tweak idempotency!).
    pub fn record_ring_input(
        &mut self,
        frame_idx: u32,
        time_seconds: f64,
        rgba: &[u8],
        w: u32,
        h: u32,
        max_frames: usize,
    ) {
        if self.w != w || self.h != h {
            self.clear();
            self.w = w;
            self.h = h;
        }
        if let Some(last) = self.last_frame_idx {
            if frame_idx < last {
                // Backward seek -> reset temporal state cleanly for deterministic replay
                self.clear();
                self.w = w;
                self.h = h;
            } else if frame_idx == last && !self.ring.is_empty() {
                return;
            }
        }
        let cap = max_frames.clamp(2, 64);
        while self.ring.len() >= cap {
            self.ring.pop_front();
        }
        self.ring.push_back((frame_idx, time_seconds, rgba.to_vec()));
        self.last_frame_idx = Some(frame_idx);
    }

    /// Prepare dimension & seek check without mutating ring (for Datamosh & Live RD).
    pub fn check_frame_reset(&mut self, frame_idx: u32, w: u32, h: u32) {
        if self.w != w || self.h != h {
            self.clear();
            self.w = w;
            self.h = h;
        } else if let Some(last) = self.last_frame_idx {
            if frame_idx < last {
                self.clear();
                self.w = w;
                self.h = h;
            }
        }
    }
}

/// Canonical stateful-temporal effect predicate shared by preview seek and offline export (`BUG-006`, `A25`, `A26`).
pub fn effect_layer_is_temporal(
    l: &crate::nle::EffectLayer,
    base_cfg: &crate::config::RenderConfig,
) -> bool {
    if !l.enabled {
        return false;
    }
    match l.kind {
        crate::nle::EffectKind::SlitScan
        | crate::nle::EffectKind::Datamosh
        | crate::nle::EffectKind::VideoFeedback
        | crate::nle::EffectKind::RgbTimeSplit
        | crate::nle::EffectKind::FrameHold
        | crate::nle::EffectKind::TemporalEcho
        | crate::nle::EffectKind::TimeDisplacement
        | crate::nle::EffectKind::OpticalFlowFx => true,
        crate::nle::EffectKind::ReactionDiffusion => {
            l.string_params.get("sim_mode").map(|s| s.as_str()) == Some("gray_scott_live")
        }
        crate::nle::EffectKind::Bloom => {
            l.string_params.get("glare_mode").map(|s| s.as_str()) == Some("phosphor")
                && l.params.get("persistence").copied().unwrap_or(0.0) > 1e-4
        }
        crate::nle::EffectKind::Dither => {
            let algo = l.dither_config.as_ref().unwrap_or(base_cfg).dither.algorithm;
            matches!(
                algo,
                crate::config::Algorithm::DatamoshSmear | crate::config::Algorithm::SlitScanTime
            )
        }
        crate::nle::EffectKind::AdvancedGlitch => l
            .glitch_group
            .as_ref()
            .map(|g| {
                g.modules
                    .iter()
                    .any(|m| m.enabled && (m.kind.is_stateful() || m.kind.uses_history()))
            })
            .unwrap_or(false),
        _ => false,
    }
}

/// True when any procedural driver OR effect animated channel references audio analysis (`A56`).
pub fn nle_has_audio_drivers(proj: &crate::nle::NleProject) -> bool {
    if !proj.procedural_drivers.is_empty() {
        return true;
    }
    let fx_has_audio = |fx: &crate::nle::EffectLayer| {
        fx.animated_channels.iter().any(|ch| {
            ch.enabled
                && matches!(
                    ch.driver,
                    Some(crate::animation::MotionDriver::AudioEnvelope { .. })
                )
        })
    };
    if proj.effect_layers.iter().any(fx_has_audio)
        || proj.image_effect_layers.iter().any(fx_has_audio)
        || proj.tracks.iter().any(|t| {
            t.effects.iter().any(fx_has_audio)
                || t.clips.iter().any(|c| c.effects.iter().any(fx_has_audio))
        })
    {
        return true;
    }
    fn walk_layers(layers: &[crate::compositor::ImageLayer], pred: &dyn Fn(&crate::nle::EffectLayer) -> bool) -> bool {
        for l in layers {
            if l.effects.iter().any(pred) {
                return true;
            }
            if let crate::compositor::ImageLayerContent::Group { children } = &l.content {
                if walk_layers(children, pred) {
                    return true;
                }
            }
        }
        false
    }
    if let Some(ref doc) = proj.image_doc {
        if doc.master_fx.iter().any(fx_has_audio) || walk_layers(&doc.layers, &fx_has_audio) {
            return true;
        }
    }
    proj.compositions
        .iter()
        .any(|c| c.master_fx.iter().any(fx_has_audio) || walk_layers(&c.layers, &fx_has_audio))
}

/// Multi-layer temporal state store with strict global memory budget (exact byte accounting).
pub struct LayerHistoryStore {
    pub layers: HashMap<u64, LayerTemporalState>,
    pub budget_bytes: usize,
}

impl Default for LayerHistoryStore {
    fn default() -> Self {
        Self {
            layers: HashMap::new(),
            budget_bytes: DEFAULT_HISTORY_BUDGET_BYTES,
        }
    }
}

impl LayerHistoryStore {
    pub fn with_budget(budget_bytes: usize) -> Self {
        Self {
            layers: HashMap::new(),
            budget_bytes: budget_bytes.max(1024 * 1024),
        }
    }

    pub fn clear(&mut self) {
        self.layers.clear();
    }

    pub fn clear_layer(&mut self, layer_id: u64) {
        self.layers.remove(&layer_id);
    }

    pub fn get_or_create(&mut self, layer_id: u64) -> &mut LayerTemporalState {
        self.layers.entry(layer_id).or_default()
    }

    pub fn total_bytes(&self) -> usize {
        self.layers.values().map(|s| s.memory_bytes()).sum()
    }

    pub fn layer_frame_counts(&self) -> HashMap<u64, usize> {
        self.layers
            .iter()
            .map(|(&id, st)| (id, st.buffered_frames()))
            .collect()
    }

    /// Evict oldest ring frames, checkpoints, and oversized prev buffers until memory fits under `budget_bytes`.
    pub fn enforce_budget(&mut self) {
        let mut total = self.total_bytes();
        while total > self.budget_bytes {
            // 1. Pop oldest ring frame from layer with largest ring (> 2 frames)
            let victim = self
                .layers
                .iter()
                .filter(|(_, st)| st.ring.len() > 2)
                .max_by_key(|(_, st)| st.ring.len())
                .map(|(&id, _)| id);
            if let Some(id) = victim {
                if let Some(st) = self.layers.get_mut(&id) {
                    if let Some((_, _, popped)) = st.ring.pop_front() {
                        total = total.saturating_sub(popped.len());
                        continue;
                    }
                }
            }
            // 2. Evict oldest checkpoint if checkpoints exceed budget
            let ck_victim = self
                .layers
                .iter()
                .filter(|(_, st)| !st.checkpoints.is_empty())
                .max_by_key(|(_, st)| st.checkpoints.len())
                .map(|(&id, _)| id);
            if let Some(id) = ck_victim {
                if let Some(st) = self.layers.get_mut(&id) {
                    if !st.checkpoints.is_empty() {
                        st.checkpoints.remove(0);
                        total = self.total_bytes();
                        continue;
                    }
                }
            }
            // 3. Evict largest layer entry if still over budget (> 1 layer)
            if self.layers.len() > 1 {
                if let Some((&id, _)) = self.layers.iter().max_by_key(|(_, st)| st.memory_bytes()) {
                    self.layers.remove(&id);
                    total = self.total_bytes();
                    continue;
                }
            }
            break;
        }
    }
}

/// Legacy single-slot temporal ring buffer (kept intact for existing callers & legacy tests).
#[derive(Default)]
pub struct TemporalHistory {
    pub w: u32,
    pub h: u32,
    pub last_frame_idx: Option<u32>,
    pub ring: VecDeque<Vec<u8>>,
    pub mosh_buf: Option<Vec<u8>>,
}

impl TemporalHistory {
    pub fn clear(&mut self) {
        self.ring.clear();
        self.mosh_buf = None;
        self.last_frame_idx = None;
    }

    pub fn push_frame(&mut self, frame_idx: u32, rgba: &[u8], w: u32, h: u32) {
        if self.w != w || self.h != h {
            self.clear();
            self.w = w;
            self.h = h;
        }
        // Only append when frame advances or changes (avoid flooding ring on same-frame slider tweaks)
        if self.last_frame_idx == Some(frame_idx) && !self.ring.is_empty() {
            return;
        }
        let frame_bytes = rgba.len().max(1);
        let cap = (120 * 1024 * 1024 / frame_bytes).clamp(8, 48);
        while self.ring.len() >= cap {
            self.ring.pop_front();
        }
        self.ring.push_back(rgba.to_vec());
        self.last_frame_idx = Some(frame_idx);
    }
}

#[inline]
fn sample_clamped(src: &[u8], w: i32, h: i32, x: i32, y: i32) -> [u8; 4] {
    let cx = x.clamp(0, w - 1) as usize;
    let cy = y.clamp(0, h - 1) as usize;
    let o = (cy * w as usize + cx) * 4;
    [src[o], src[o + 1], src[o + 2], src[o + 3]]
}

#[inline]
fn palette_dark_light(palette: Option<&CompiledPalette>) -> ([u8; 3], [u8; 3]) {
    if let Some(p) = palette {
        if p.srgb_u8.len() >= 2 {
            let mut dark = p.srgb_u8[0];
            let mut light = p.srgb_u8[0];
            let mut min_l = 1e9f32;
            let mut max_l = -1e9f32;
            for &c in &p.srgb_u8 {
                let l = luma_rec709(c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0);
                if l < min_l { min_l = l; dark = c; }
                if l > max_l { max_l = l; light = c; }
            }
            return (dark, light);
        }
    }
    ([8, 10, 12], [238, 242, 245])
}

/// 1. Modulation Effect (Signal / Wave Distortion)
/// - `warp < 0.05`: sharp oscillating horizontal scanlines `step(threshold, sin(y * freq + L * amp))`
/// - `warp >= 0.05 && warp < 1.05`: UV-warped wave distortion
/// - `warp >= 1.05`: Vertical Contour Modulation (glowing vertical phosphor scanlines bent horizontally
///   by luminance + sinusoidal FM ripple, fading cleanly to dark obsidian in shadows!)
pub fn fx_modulation_wave(
    src: &[u8],
    w: u32,
    h: u32,
    freq: f32,
    amp: f32,
    threshold: f32,
    warp: f32,
    frame_idx: u32,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    fx_modulation_wave_ex(src, w, h, freq, amp, threshold, warp, frame_idx, None, palette)
}

pub fn fx_modulation_wave_ex(
    src: &[u8],
    w: u32,
    h: u32,
    freq: f32,
    amp: f32,
    threshold: f32,
    warp: f32,
    frame_idx: u32,
    phase_turns: Option<f32>,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    let mut out = vec![0u8; src.len()];
    let wi = w as i32;
    let hi = h as i32;
    let row_bytes = (w as usize) * 4;
    let (dark, light) = palette_dark_light(palette);
    let phase = match phase_turns {
        Some(pt) => pt.rem_euclid(1.0) * std::f32::consts::TAU,
        None => (frame_idx as f32) * 0.14,
    };

    if warp >= 1.05 {
        // Vertical Contour Modulation (luminous phosphor vertical scanlines warped by brightness)
        let line_freq = (freq * 1.45).clamp(0.18, 2.2); // radians/px -> ~5..14px line spacing
        let disp_amp = (amp * 0.85).clamp(2.0, 28.0);
        let ripple_freq = (freq * 0.35).clamp(0.05, 0.6);
        let cutoff = (threshold * 0.32).clamp(0.03, 0.45);

        out.par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(|(y, dst_row)| {
                let yf = y as f32;
                let srow = &src[y * row_bytes..(y + 1) * row_bytes];
                for x in 0..wi {
                    let o = (x as usize) * 4;
                    let l = luma_rec709(
                        srow[o] as f32 / 255.0,
                        srow[o + 1] as f32 / 255.0,
                        srow[o + 2] as f32 / 255.0,
                    );
                    if l <= cutoff {
                        dst_row[o] = dark[0];
                        dst_row[o + 1] = dark[1];
                        dst_row[o + 2] = dark[2];
                        dst_row[o + 3] = srow[o + 3];
                        continue;
                    }
                    // Normalized subject brightness with soft stippled falloff near shadow edge
                    let norm_l = ((l - cutoff) / (1.0 - cutoff).max(0.05)).clamp(0.0, 1.0);
                    let fm_ripple = (yf * ripple_freq + l * disp_amp * 0.55 + phase).sin() * (disp_amp * 0.38);
                    let carrier = ((x as f32) * line_freq - norm_l * disp_amp + fm_ripple).sin() * 0.5 + 0.5;
                    // Line thickness & threshold track brightness; shadows break cleanly into fine dots
                    let dither_n = (krita_noise_2d(x / 2, y as i32 / 2, 0x51A1_C0DE) - 0.5) * 0.24 * (1.0 - norm_l);
                    let duty = (0.72 - norm_l * 0.48 + dither_n).clamp(0.16, 0.92);
                    let edge = ((carrier - duty) * 7.5 + 0.5).clamp(0.0, 1.0);
                    let intensity = edge * (0.28 + 0.72 * norm_l.powf(0.75));
                    dst_row[o] = (dark[0] as f32 * (1.0 - intensity) + light[0] as f32 * intensity) as u8;
                    dst_row[o + 1] = (dark[1] as f32 * (1.0 - intensity) + light[1] as f32 * intensity) as u8;
                    dst_row[o + 2] = (dark[2] as f32 * (1.0 - intensity) + light[2] as f32 * intensity) as u8;
                    dst_row[o + 3] = srow[o + 3];
                }
            });
        return out;
    }

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let yf = y as f32;
            let srow = &src[y * row_bytes..(y + 1) * row_bytes];
            for x in 0..wi {
                let o = (x as usize) * 4;
                let l = luma_rec709(
                    srow[o] as f32 / 255.0,
                    srow[o + 1] as f32 / 255.0,
                    srow[o + 2] as f32 / 255.0,
                );
                let wave = (yf * freq + l * amp + phase).sin() * 0.5 + 0.5;
                if warp > 0.05 {
                    let dx = ((wave - 0.5) * warp * 36.0).round() as i32;
                    let dy = (((x as f32 * freq * 0.5 + l * amp + phase).cos()) * warp * 12.0).round() as i32;
                    let px = sample_clamped(src, wi, hi, x + dx, y as i32 + dy);
                    dst_row[o..o + 4].copy_from_slice(&px);
                } else {
                    let on = wave >= threshold.clamp(0.05, 0.95);
                    let col = if on { light } else { dark };
                    dst_row[o] = col[0];
                    dst_row[o + 1] = col[1];
                    dst_row[o + 2] = col[2];
                    dst_row[o + 3] = srow[o + 3];
                }
            }
        });
    out
}

/// 2. Rutt/Etra Scanline Displacement (3D Terrain)
/// Renders horizontal scanline strips displaced upward by `luminance * elevation`
/// in back-to-front painter's order with horizon occlusion + optional phosphor glow.
pub fn fx_rutt_etra(
    src: &[u8],
    w: u32,
    h: u32,
    line_spacing: f32,
    elevation: f32,
    thickness: f32,
    glow: f32,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    fx_rutt_etra_ex(src, w, h, line_spacing, elevation, thickness, glow, 0.0, palette)
}

pub fn fx_rutt_etra_ex(
    src: &[u8],
    w: u32,
    h: u32,
    line_spacing: f32,
    elevation: f32,
    thickness: f32,
    glow: f32,
    phase_turns: impl Into<Option<f32>>,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let (dark, light) = palette_dark_light(palette);
    let mut out = vec![0u8; src.len()];
    for (px, spx) in out.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
        px[0] = dark[0];
        px[1] = dark[1];
        px[2] = dark[2];
        px[3] = spx[3];
    }

    let step = line_spacing.round().clamp(2.0, 20.0) as usize;
    let step_f = line_spacing.clamp(2.0, 20.0);
    let pt = phase_turns.into().unwrap_or(0.0).rem_euclid(1.0);
    let phase_px = ((pt * step_f).round() as i32).rem_euclid(step as i32);
    let elev_px = elevation.clamp(0.0, 2.0) * (hi as f32) * 0.14;
    let half_t = (thickness.clamp(0.5, 4.0) * 0.5).max(0.5);
    let mut horizon = vec![hi as f32; wi];

    // Draw front-to-back (bottom to top) so foreground ridges naturally occlude background scanlines!
    let mut sy_i = (hi as i32) - 1 - phase_px;
    while sy_i >= 0 {
        let sy = sy_i as usize;
        let mut prev_y: Option<f32> = None;
        for x in 0..wi {
            let so = (sy * wi + x) * 4;
            let r = src[so] as f32 / 255.0;
            let g = src[so + 1] as f32 / 255.0;
            let b = src[so + 2] as f32 / 255.0;
            let l = luma_rec709(r, g, b);
            let py = (sy as f32) - l * elev_px;

            // Connect vertically with previous pixel along the scanline for crisp continuous vector slopes
            let y_lo = prev_y.map(|p| p.min(py)).unwrap_or(py) - half_t;
            let y_hi = prev_y.map(|p| p.max(py)).unwrap_or(py) + half_t;
            prev_y = Some(py);

            if l < 0.04 {
                continue;
            }
            // Horizon-line hidden-surface occlusion: skip points behind closer (lower) ridges
            if py > horizon[x] - 0.5 {
                continue;
            }
            horizon[x] = py;

            let yi0 = (y_lo.floor() as i32).clamp(0, hi as i32 - 1) as usize;
            let yi1 = (y_hi.ceil() as i32).clamp(0, hi as i32 - 1) as usize;
            // Tint line with source chroma mixed with palette highlight
            let br = (0.35 + 0.65 * l).clamp(0.0, 1.0);
            let lr = if palette.is_some() {
                light[0] as f32 * br
            } else {
                (r * 0.55 + light[0] as f32 / 255.0 * 0.45) * 255.0 * br
            };
            let lg = if palette.is_some() {
                light[1] as f32 * br
            } else {
                (g * 0.55 + light[1] as f32 / 255.0 * 0.45) * 255.0 * br
            };
            let lb = if palette.is_some() {
                light[2] as f32 * br
            } else {
                (b * 0.55 + light[2] as f32 / 255.0 * 0.45) * 255.0 * br
            };

            for dy in yi0..=yi1 {
                let dist = if (dy as f32) < y_lo + half_t {
                    (y_lo + half_t - dy as f32).max(0.0)
                } else if (dy as f32) > y_hi - half_t {
                    (dy as f32 - (y_hi - half_t)).max(0.0)
                } else {
                    0.0
                };
                let cov = (1.0 - dist / (half_t + 0.6)).clamp(0.0, 1.0);
                let doff = (dy * wi + x) * 4;
                out[doff] = (out[doff] as f32 * (1.0 - cov) + lr * cov).clamp(0.0, 255.0) as u8;
                out[doff + 1] = (out[doff + 1] as f32 * (1.0 - cov) + lg * cov).clamp(0.0, 255.0) as u8;
                out[doff + 2] = (out[doff + 2] as f32 * (1.0 - cov) + lb * cov).clamp(0.0, 255.0) as u8;
            }
        }
        sy_i -= step as i32;
    }

    if glow > 0.03 {
        fx_bloom(&out, w, h, 0.28, glow * 1.15, 4)
    } else {
        out
    }
}

/// 3. Chroma / Luma Delay (VHS Analog Bleed)
/// Splits RGB -> YUV, applies resolution-aware horizontal chroma blur + asymmetric rightward VHS smear,
/// plus subtle analog luma edge-ringing, and recombines back to RGB.
pub fn fx_chroma_delay(
    src: &[u8],
    w: u32,
    _h: u32,
    shift: f32,
    blur_radius: f32,
    chroma_gain: f32,
) -> Vec<u8> {
    let wi = w as i32;
    let row_bytes = (w as usize) * 4;
    let res_scale = (w as f32 / 360.0).clamp(0.75, 4.0);
    let r = (blur_radius * res_scale * 1.15).round().clamp(2.0, 48.0) as i32;
    let sh = (shift * res_scale * 1.35).round().clamp(-64.0, 64.0) as i32;
    let gain = (chroma_gain * 1.15).clamp(0.2, 3.0);
    let mut out = vec![0u8; src.len()];

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let srow = &src[y * row_bytes..(y + 1) * row_bytes];
            let mut u_row = vec![0.0f32; w as usize];
            let mut v_row = vec![0.0f32; w as usize];
            let mut y_row = vec![0.0f32; w as usize];
            for x in 0..w as usize {
                let o = x * 4;
                let rf = srow[o] as f32 / 255.0;
                let gf = srow[o + 1] as f32 / 255.0;
                let bf = srow[o + 2] as f32 / 255.0;
                let yv = 0.299 * rf + 0.587 * gf + 0.114 * bf;
                y_row[x] = yv;
                u_row[x] = -0.14713 * rf - 0.28886 * gf + 0.436 * bf;
                v_row[x] = 0.615 * rf - 0.51499 * gf - 0.10001 * bf;
            }
            // Asymmetric VHS chroma low-pass filter (trailing rightward smear)
            let alpha = (1.0 / (r as f32 * 0.55 + 1.0)).clamp(0.03, 0.5);
            let mut u_sm = vec![0.0f32; w as usize];
            let mut v_sm = vec![0.0f32; w as usize];
            let mut au = u_row[0];
            let mut av = v_row[0];
            for x in 0..w as usize {
                au = au * (1.0 - alpha) + u_row[x] * alpha;
                av = av * (1.0 - alpha) + v_row[x] * alpha;
                u_sm[x] = au;
                v_sm[x] = av;
            }
            for x in 0..wi {
                let cx = (x - sh).clamp(0, wi - 1);
                let x0 = (cx - r / 2).clamp(0, wi - 1);
                let x1 = (cx + r / 2).clamp(0, wi - 1);
                let mut su = 0.0f32;
                let mut sv = 0.0f32;
                let cnt = (x1 - x0 + 1).max(1) as f32;
                for sx in x0..=x1 {
                    su += u_sm[sx as usize];
                    sv += v_sm[sx as usize];
                }
                let u = (su / cnt) * gain;
                let v = (sv / cnt) * gain;
                // Subtle VHS luminance overshoot ringing on sharp horizontal transitions
                let xl = (x - 2).clamp(0, wi - 1) as usize;
                let y_ring = (y_row[x as usize] - y_row[xl]) * 0.22;
                let yv = (y_row[x as usize] + y_ring).clamp(0.0, 1.0);

                let rf = (yv + 1.13983 * v).clamp(0.0, 1.0);
                let gf = (yv - 0.39465 * u - 0.58060 * v).clamp(0.0, 1.0);
                let bf = (yv + 2.03211 * u).clamp(0.0, 1.0);
                let o = (x as usize) * 4;
                dst_row[o] = (rf * 255.0).round() as u8;
                dst_row[o + 1] = (gf * 255.0).round() as u8;
                dst_row[o + 2] = (bf * 255.0).round() as u8;
                dst_row[o + 3] = srow[o + 3];
            }
        });
    out
}

/// 4. FM / AM Radio Waveform
/// Modulates both pulse-width thickness (AM/PWM) and carrier phase (FM) by luminance.
pub fn fx_fm_am_wave(
    src: &[u8],
    w: u32,
    h: u32,
    freq: f32,
    phase_mod: f32,
    pwm_mix: f32,
    vertical: bool,
    frame_idx: u32,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    fx_fm_am_wave_ex(src, w, h, freq, phase_mod, pwm_mix, vertical, frame_idx, None, palette)
}

pub fn fx_fm_am_wave_ex(
    src: &[u8],
    w: u32,
    h: u32,
    freq: f32,
    phase_mod: f32,
    pwm_mix: f32,
    vertical: bool,
    frame_idx: u32,
    phase_turns: Option<f32>,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    let mut out = vec![0u8; src.len()];
    let row_bytes = (w as usize) * 4;
    let (dark, light) = palette_dark_light(palette);
    let t_phase = match phase_turns {
        Some(pt) => pt.rem_euclid(1.0) * std::f32::consts::TAU,
        None => (frame_idx as f32) * 0.16,
    };

    // Precompute cumulative luminance phase integral along carrier axis for true FM frequency modulation!
    let mut phase_map = vec![0.0f32; (w as usize) * (h as usize)];
    if vertical {
        for y in 0..h as usize {
            let mut acc = 0.0f32;
            for x in 0..w as usize {
                let o = (y * w as usize + x) * 4;
                let l = luma_rec709(src[o] as f32 / 255.0, src[o + 1] as f32 / 255.0, src[o + 2] as f32 / 255.0);
                acc += freq * (0.25 + phase_mod * l);
                phase_map[y * w as usize + x] = acc;
            }
        }
    } else {
        for x in 0..w as usize {
            let mut acc = 0.0f32;
            for y in 0..h as usize {
                let o = (y * w as usize + x) * 4;
                let l = luma_rec709(src[o] as f32 / 255.0, src[o + 1] as f32 / 255.0, src[o + 2] as f32 / 255.0);
                acc += freq * (0.25 + phase_mod * l);
                phase_map[y * w as usize + x] = acc;
            }
        }
    }

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let srow = &src[y * row_bytes..(y + 1) * row_bytes];
            for x in 0..w as usize {
                let o = x * 4;
                let l = luma_rec709(srow[o] as f32 / 255.0, srow[o + 1] as f32 / 255.0, srow[o + 2] as f32 / 255.0);
                let ph = phase_map[y * w as usize + x] + t_phase;
                let carrier = ph.sin() * 0.5 + 0.5;
                // AM / Pulse-Width threshold driven by brightness
                let duty = 0.5 * (1.0 - pwm_mix) + (1.0 - l) * pwm_mix;
                let cov = ((carrier - duty) * 6.0 + 0.5).clamp(0.0, 1.0);
                dst_row[o] = (dark[0] as f32 * (1.0 - cov) + light[0] as f32 * cov) as u8;
                dst_row[o + 1] = (dark[1] as f32 * (1.0 - cov) + light[1] as f32 * cov) as u8;
                dst_row[o + 2] = (dark[2] as f32 * (1.0 - cov) + light[2] as f32 * cov) as u8;
                dst_row[o + 3] = srow[o + 3];
            }
        });
    out
}

/// 5. Variable-Width Line Engraving (Woodcut / Banknote)
/// `mode == 0`: parallel/angled lines at `angle_deg`; `mode >= 1`: concentric circular rings.
/// Compares `abs(fract(coord * line_count) - 0.5)` against pixel luminance.
pub fn fx_line_engraving(
    src: &[u8],
    w: u32,
    h: u32,
    line_count: f32,
    angle_deg: f32,
    concentric: bool,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    fx_line_engraving_ex(src, w, h, line_count, angle_deg, concentric, 0.0, palette)
}

pub fn fx_line_engraving_ex(
    src: &[u8],
    w: u32,
    h: u32,
    line_count: f32,
    angle_deg: f32,
    concentric: bool,
    phase_turns: impl Into<Option<f32>>,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    let pt = phase_turns.into().unwrap_or(0.0).rem_euclid(1.0);
    let mut out = vec![0u8; src.len()];
    let row_bytes = (w as usize) * 4;
    let (dark, light) = palette_dark_light(palette);
    let fw = w.max(1) as f32;
    let fh = h.max(1) as f32;
    let rad = angle_deg.to_radians();
    let ca = rad.cos();
    let sa = rad.sin();
    let lc = line_count.clamp(10.0, 320.0);

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let srow = &src[y * row_bytes..(y + 1) * row_bytes];
            let uy = y as f32 / fh;
            for x in 0..w as usize {
                let o = x * 4;
                let ux = x as f32 / fw;
                let l = luma_rec709(srow[o] as f32 / 255.0, srow[o + 1] as f32 / 255.0, srow[o + 2] as f32 / 255.0);
                let coord = if concentric {
                    let dx = (ux - 0.5) * (fw / fh);
                    let dy = uy - 0.5;
                    (dx * dx + dy * dy).sqrt()
                } else {
                    ux * sa + uy * ca
                };
                // Banknote engraving: exact `(coord * lineCount + pt).rem_euclid(1.0)` vs luma
                let f = (coord * lc + pt).rem_euclid(1.0);
                let dist = (f - 0.5).abs() * 2.0; // 0 at line center, 1 at gap
                // Darker luminance -> wider dark ink stroke (dist < 1 - l)
                let ink_width = (1.0 - l).clamp(0.0, 1.0);
                let col = if dist < ink_width { dark } else { light };
                dst_row[o] = col[0];
                dst_row[o + 1] = col[1];
                dst_row[o + 2] = col[2];
                dst_row[o + 3] = srow[o + 3];
            }
        });
    out
}

/// 6. Weighted Voronoi / Stippling (Secord 2002 density-weighted Lloyd relaxation)
/// Relaxes jittered sites toward dark image density centroids so dots pack densely in shadows
/// with organic blue-noise spacing and clear out cleanly in bright highlights!
pub fn fx_voronoi_stipple(
    src: &[u8],
    w: u32,
    h: u32,
    cell_size: f32,
    stipple_only: bool,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    let cs = cell_size.round().clamp(3.0, 40.0) as i32;
    let gx = ((w as i32 + cs - 1) / cs).max(1) as usize;
    let gy = ((h as i32 + cs - 1) / cs).max(1) as usize;
    let (dark, light) = palette_dark_light(palette);

    // 1. Seed each cell at its density-weighted centroid (Secord 2002 fast local relaxation)
    let mut seeds = vec![(0.0f32, 0.0f32, [0u8; 3], 0.5f32); gx * gy];
    for cy in 0..gy {
        for cx in 0..gx {
            let x0 = (cx as i32 * cs).clamp(0, w as i32 - 1) as usize;
            let y0 = (cy as i32 * cs).clamp(0, h as i32 - 1) as usize;
            let x1 = ((cx as i32 + 1) * cs).min(w as i32) as usize;
            let y1 = ((cy as i32 + 1) * cs).min(h as i32) as usize;
            let mut sum = [0u32; 3];
            let mut cnt = 0u32;
            let mut w_sum = 0.0f32;
            let mut wx_sum = 0.0f32;
            let mut wy_sum = 0.0f32;
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let o = (yy * w as usize + xx) * 4;
                    sum[0] += src[o] as u32;
                    sum[1] += src[o + 1] as u32;
                    sum[2] += src[o + 2] as u32;
                    let l = luma_rec709(src[o] as f32 / 255.0, src[o + 1] as f32 / 255.0, src[o + 2] as f32 / 255.0);
                    let density = (1.0 - l).powf(1.6) + 0.02;
                    w_sum += density;
                    wx_sum += xx as f32 * density;
                    wy_sum += yy as f32 * density;
                    cnt += 1;
                }
            }
            let c = cnt.max(1);
            let avg = [(sum[0] / c) as u8, (sum[1] / c) as u8, (sum[2] / c) as u8];
            let l = luma_rec709(avg[0] as f32 / 255.0, avg[1] as f32 / 255.0, avg[2] as f32 / 255.0);
            let rx = (krita_noise_2d(cx as i32, cy as i32, 0xA11C_E001) - 0.5) * cs as f32 * 0.45;
            let ry = (krita_noise_2d(cx as i32, cy as i32, 0xB22D_F002) - 0.5) * cs as f32 * 0.45;
            let px = (wx_sum / w_sum.max(1e-4) + rx).clamp(0.0, w.saturating_sub(1) as f32);
            let py = (wy_sum / w_sum.max(1e-4) + ry).clamp(0.0, h.saturating_sub(1) as f32);
            seeds[cy * gx + cx] = (px, py, avg, l);
        }
    }

    // 2. One density-aware repulsion pass to eliminate regular grid rows
    let prev_seeds = seeds.clone();
    let min_sep = cs as f32 * 0.65;
    for cy in 0..gy {
        for cx in 0..gx {
            let (mut sx, mut sy, avg, l) = prev_seeds[cy * gx + cx];
            for ny in cy.saturating_sub(1)..=(cy + 1).min(gy - 1) {
                for nx in cx.saturating_sub(1)..=(cx + 1).min(gx - 1) {
                    if nx == cx && ny == cy { continue; }
                    let (ox, oy, _, _) = prev_seeds[ny * gx + nx];
                    let dx = sx - ox;
                    let dy = sy - oy;
                    let d = (dx * dx + dy * dy).sqrt().max(0.1);
                    if d < min_sep {
                        let push = (min_sep - d) * 0.25 / d;
                        sx += dx * push;
                        sy += dy * push;
                    }
                }
            }
            seeds[cy * gx + cx] = (
                sx.clamp(0.0, w.saturating_sub(1) as f32),
                sy.clamp(0.0, h.saturating_sub(1) as f32),
                avg,
                l,
            );
        }
    }

    let mut out = vec![0u8; src.len()];
    let row_bytes = (w as usize) * 4;
    let cs_f = cs as f32;

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let cy = ((y as i32) / cs).clamp(0, gy as i32 - 1);
            for x in 0..w as usize {
                let cx = ((x as i32) / cs).clamp(0, gx as i32 - 1);
                let mut best_d2 = 1e12f32;
                let mut best_col = [0u8; 3];
                let mut best_l = 0.5f32;

                for ny in (cy - 1).max(0)..=(cy + 1).min(gy as i32 - 1) {
                    for nx in (cx - 1).max(0)..=(cx + 1).min(gx as i32 - 1) {
                        let (sx, sy, scol, sl) = seeds[ny as usize * gx + nx as usize];
                        let dx = x as f32 - sx;
                        let dy = y as f32 - sy;
                        let d2 = dx * dx + dy * dy;
                        if d2 < best_d2 {
                            best_d2 = d2;
                            best_col = scol;
                            best_l = sl;
                        }
                    }
                }

                let o = x * 4;
                if stipple_only {
                    // Pure clean paper white in highlights (l > 0.93); rich organic dot packing in shadows!
                    let dot_r = if best_l > 0.93 {
                        0.0
                    } else {
                        ((1.0 - best_l).clamp(0.0, 1.0)).powf(0.62) * cs_f * 0.56
                    };
                    let col = if best_d2 <= dot_r * dot_r { dark } else { light };
                    dst_row[o] = col[0];
                    dst_row[o + 1] = col[1];
                    dst_row[o + 2] = col[2];
                } else if let Some(pal) = palette {
                    let idx = pal.nearest_index([
                        best_col[0] as f32 / 255.0,
                        best_col[1] as f32 / 255.0,
                        best_col[2] as f32 / 255.0,
                    ]);
                    let q = pal.srgb_u8[idx];
                    dst_row[o] = q[0];
                    dst_row[o + 1] = q[1];
                    dst_row[o + 2] = q[2];
                } else {
                    dst_row[o] = best_col[0];
                    dst_row[o + 1] = best_col[1];
                    dst_row[o + 2] = best_col[2];
                }
                dst_row[o + 3] = src[y * row_bytes + o + 3];
            }
        });
    out
}

/// 7. Pixel Sorting
/// Isolates contiguous spans within `[low_thresh, high_thresh]` luminance along rows or columns
/// and sorts them darkest -> brightest (or reversed).
pub fn fx_pixel_sort(
    src: &[u8],
    w: u32,
    h: u32,
    low_thresh: f32,
    high_thresh: f32,
    vertical: bool,
    reverse: bool,
) -> Vec<u8> {
    let mut out = src.to_vec();
    let wi = w as usize;
    let hi = h as usize;
    let lo = low_thresh.min(high_thresh).clamp(0.0, 0.99);
    let hi_t = low_thresh.max(high_thresh).clamp(0.01, 1.0);
    let px_luma = |p: &[u8; 4]| -> f32 {
        luma_rec709(p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0)
    };

    if !vertical {
        let row_bytes = wi * 4;
        out.par_chunks_exact_mut(row_bytes).for_each(|row| {
            let mut x = 0usize;
            let mut span: Vec<([u8; 4], f32)> = Vec::new();
            while x < wi {
                let p = [row[x * 4], row[x * 4 + 1], row[x * 4 + 2], row[x * 4 + 3]];
                let l = px_luma(&p);
                if l >= lo && l <= hi_t {
                    let start = x;
                    span.clear();
                    while x < wi {
                        let q = [row[x * 4], row[x * 4 + 1], row[x * 4 + 2], row[x * 4 + 3]];
                        let ql = px_luma(&q);
                        if ql < lo || ql > hi_t {
                            break;
                        }
                        span.push((q, ql));
                        x += 1;
                    }
                    if span.len() > 1 {
                        if reverse {
                            span.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
                        } else {
                            span.sort_unstable_by(|a, b| a.1.total_cmp(&b.1));
                        }
                        for (i, (q, _)) in span.iter().enumerate() {
                            let o = (start + i) * 4;
                            row[o..o + 4].copy_from_slice(q);
                        }
                    }
                } else {
                    x += 1;
                }
            }
        });
    } else {
        // Vertical column sort (parallel across columns into column slices, then copy back)
        let cols: Vec<Vec<[u8; 4]>> = (0..wi)
            .into_par_iter()
            .map(|x| {
                let mut col = Vec::with_capacity(hi);
                for y in 0..hi {
                    let o = (y * wi + x) * 4;
                    col.push([src[o], src[o + 1], src[o + 2], src[o + 3]]);
                }
                let mut y = 0usize;
                let mut span: Vec<([u8; 4], f32)> = Vec::new();
                while y < hi {
                    let l = px_luma(&col[y]);
                    if l >= lo && l <= hi_t {
                        let start = y;
                        span.clear();
                        while y < hi {
                            let ql = px_luma(&col[y]);
                            if ql < lo || ql > hi_t {
                                break;
                            }
                            span.push((col[y], ql));
                            y += 1;
                        }
                        if span.len() > 1 {
                            if reverse {
                                span.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
                            } else {
                                span.sort_unstable_by(|a, b| a.1.total_cmp(&b.1));
                            }
                            for (i, (q, _)) in span.iter().enumerate() {
                                col[start + i] = *q;
                            }
                        }
                    } else {
                        y += 1;
                    }
                }
                col
            })
            .collect();

        for (x, col) in cols.iter().enumerate() {
            for (y, q) in col.iter().enumerate() {
                let o = (y * wi + x) * 4;
                out[o..o + 4].copy_from_slice(q);
            }
        }
    }
    out
}

/// 8. JPEG / DCT 8x8 Block Quantization
/// Real separable 8x8 2D DCT + JPEG quantization matrix + inverse 2D DCT with optional 4:2:0 chroma subsampling.
const JPEG_LUMA_Q: [f32; 64] = [
    16., 11., 10., 16., 24., 40., 51., 61.,
    12., 12., 14., 19., 26., 58., 60., 55.,
    14., 13., 16., 24., 40., 57., 69., 56.,
    14., 17., 22., 29., 51., 87., 80., 62.,
    18., 22., 37., 56., 68., 109., 103., 77.,
    24., 35., 55., 64., 81., 104., 113., 92.,
    49., 64., 78., 87., 103., 121., 120., 101.,
    72., 92., 95., 98., 112., 100., 103., 99.,
];

fn dct8_table() -> [[f32; 8]; 8] {
    let mut t = [[0.0f32; 8]; 8];
    for k in 0..8 {
        let alpha = if k == 0 { (1.0f32 / 8.0).sqrt() } else { (2.0f32 / 8.0).sqrt() };
        for n in 0..8 {
            t[k][n] = alpha * (PI * (2 * n + 1) as f32 * k as f32 / 16.0).cos();
        }
    }
    t
}

fn quantize_block_8x8(block: &mut [f32; 64], cos_t: &[[f32; 8]; 8], q_scale: f32) {
    let mut tmp = [0.0f32; 64];
    let mut freq = [0.0f32; 64];
    // 1D DCT rows
    for r in 0..8 {
        for k in 0..8 {
            let mut s = 0.0f32;
            for n in 0..8 {
                s += block[r * 8 + n] * cos_t[k][n];
            }
            tmp[r * 8 + k] = s;
        }
    }
    // 1D DCT cols + quantize
    for c in 0..8 {
        for k in 0..8 {
            let mut s = 0.0f32;
            for n in 0..8 {
                s += tmp[n * 8 + c] * cos_t[k][n];
            }
            let q = (JPEG_LUMA_Q[k * 8 + c] * q_scale).max(1.0);
            freq[k * 8 + c] = (s / q).round() * q;
        }
    }
    // Inverse 1D DCT cols
    for c in 0..8 {
        for n in 0..8 {
            let mut s = 0.0f32;
            for k in 0..8 {
                s += freq[k * 8 + c] * cos_t[k][n];
            }
            tmp[n * 8 + c] = s;
        }
    }
    // Inverse 1D DCT rows
    for r in 0..8 {
        for n in 0..8 {
            let mut s = 0.0f32;
            for k in 0..8 {
                s += tmp[r * 8 + k] * cos_t[k][n];
            }
            block[r * 8 + n] = s;
        }
    }
}

pub fn fx_jpeg_dct(src: &[u8], w: u32, h: u32, quant: f32, chroma_sub: f32) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    // Scale macroblock visibility to resolution: 8x8 at <=480p, 16x16 chroma subsampling at higher res
    let bx_cnt = (wi + 7) / 8;
    let by_cnt = (hi + 7) / 8;
    let cos_t = dct8_table();
    let y_q = (quant * 2.6).clamp(0.5, 36.0);
    let c_q = y_q * (2.2 + chroma_sub.clamp(0.0, 6.0) * 2.4);

    let block_rows: Vec<Vec<u8>> = (0..by_cnt)
        .into_par_iter()
        .map(|by| {
            let rh = ((by + 1) * 8).min(hi) - by * 8;
            let mut strip = vec![0u8; rh * wi * 4];
            for bx in 0..bx_cnt {
                let mut yb = [0.0f32; 64];
                let mut cbb = [0.0f32; 64];
                let mut crb = [0.0f32; 64];
                let mut cb_avg = 0.0f32;
                let mut cr_avg = 0.0f32;
                for ly in 0..8 {
                    let sy = (by * 8 + ly).min(hi - 1);
                    for lx in 0..8 {
                        let sx = (bx * 8 + lx).min(wi - 1);
                        let o = (sy * wi + sx) * 4;
                        let r = src[o] as f32;
                        let g = src[o + 1] as f32;
                        let b = src[o + 2] as f32;
                        yb[ly * 8 + lx] = 0.299 * r + 0.587 * g + 0.114 * b - 128.0;
                        let cb = -0.168736 * r - 0.331264 * g + 0.5 * b;
                        let cr = 0.5 * r - 0.418688 * g - 0.081312 * b;
                        cbb[ly * 8 + lx] = cb;
                        crb[ly * 8 + lx] = cr;
                        cb_avg += cb;
                        cr_avg += cr;
                    }
                }
                quantize_block_8x8(&mut yb, &cos_t, y_q);
                // Heavy chroma subsampling blend (authentic 4:2:0 / 4:1:0 crunchy JPEG chroma blocks)
                if chroma_sub > 1.2 {
                    let flat_cb = ((cb_avg / 64.0) / (c_q * 0.45).max(1.0)).round() * (c_q * 0.45).max(1.0);
                    let flat_cr = ((cr_avg / 64.0) / (c_q * 0.45).max(1.0)).round() * (c_q * 0.45).max(1.0);
                    let sub_mix = ((chroma_sub - 1.2) / 3.5).clamp(0.0, 0.85);
                    quantize_block_8x8(&mut cbb, &cos_t, c_q);
                    quantize_block_8x8(&mut crb, &cos_t, c_q);
                    for k in 0..64 {
                        cbb[k] = cbb[k] * (1.0 - sub_mix) + flat_cb * sub_mix;
                        crb[k] = crb[k] * (1.0 - sub_mix) + flat_cr * sub_mix;
                    }
                } else {
                    quantize_block_8x8(&mut cbb, &cos_t, c_q);
                    quantize_block_8x8(&mut crb, &cos_t, c_q);
                }

                for ly in 0..rh {
                    for lx in 0..8 {
                        let sx = bx * 8 + lx;
                        if sx >= wi { break; }
                        let yv = yb[ly * 8 + lx] + 128.0;
                        let cb = cbb[ly * 8 + lx];
                        let cr = crb[ly * 8 + lx];
                        let r = (yv + 1.402 * cr).clamp(0.0, 255.0) as u8;
                        let g = (yv - 0.344136 * cb - 0.714136 * cr).clamp(0.0, 255.0) as u8;
                        let b = (yv + 1.772 * cb).clamp(0.0, 255.0) as u8;
                        let so = (ly * wi + sx) * 4;
                        strip[so] = r;
                        strip[so + 1] = g;
                        strip[so + 2] = b;
                        strip[so + 3] = src[((by * 8 + ly) * wi + sx) * 4 + 3];
                    }
                }
            }
            strip
        })
        .collect();

    let mut out = Vec::with_capacity(src.len());
    for strip in block_rows {
        out.extend_from_slice(&strip);
    }
    out
}

/// 9. Bit-Plane Slicing & Bitwise XOR / AND
/// `mode == 0`: slice bit-plane `bit` (0..7); `mode == 1`: bitwise XOR across `(x, y)`; `mode == 2`: bitwise AND mask.
pub fn fx_bitplane_xor(
    src: &[u8],
    w: u32,
    _h: u32,
    bit_plane: u8,
    xor_scale: f32,
    mode: u8,
    frame_idx: u32,
) -> Vec<u8> {
    let mut out = vec![0u8; src.len()];
    let row_bytes = (w as usize) * 4;
    let bit = bit_plane.min(7);
    let mask = 1u8 << bit;
    let sc = xor_scale.clamp(0.25, 8.0);
    let f_off = (frame_idx * 3) as u32;

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let srow = &src[y * row_bytes..(y + 1) * row_bytes];
            let ys = ((y as f32 * sc) as u32).wrapping_add(f_off);
            for x in 0..w as usize {
                let o = x * 4;
                let xs = (x as f32 * sc) as u32;
                let pat = ((xs ^ ys) & 0xFF) as u8;
                match mode {
                    0 => {
                        // Pure bit-plane slice (bit 0..7) amplified to 0 or 255 per channel
                        dst_row[o] = if (srow[o] & mask) != 0 { 255 } else { 0 };
                        dst_row[o + 1] = if (srow[o + 1] & mask) != 0 { 255 } else { 0 };
                        dst_row[o + 2] = if (srow[o + 2] & mask) != 0 { 255 } else { 0 };
                    }
                    1 => {
                        // Bitwise XOR with (x ^ y) fractal pattern shifted by bit_plane
                        let p = pat.rotate_left(bit as u32);
                        dst_row[o] = srow[o] ^ p;
                        dst_row[o + 1] = srow[o + 1] ^ p.wrapping_mul(3);
                        dst_row[o + 2] = srow[o + 2] ^ p.wrapping_mul(5);
                    }
                    _ => {
                        // Bitwise AND / Munching squares mask
                        let keep = !((1u8 << bit).saturating_sub(1));
                        let m = (pat | keep) & 0xFF;
                        dst_row[o] = srow[o] & m;
                        dst_row[o + 1] = srow[o + 1] & (m ^ 0x55);
                        dst_row[o + 2] = srow[o + 2] & (m ^ 0xAA);
                    }
                }
                dst_row[o + 3] = srow[o + 3];
            }
        });
    out
}

/// 10. Reaction-Diffusion (Turing Patterns — Local Activation / Lateral Inhibition PDE)
/// Multi-pass ping-pong activator-inhibitor diffusion guided by input luminance & edges.
/// Converges in 8-20 passes into razor-sharp organic coral / fingerprint Turing labyrinths
/// that faithfully trace portrait/video contours and shading!
pub fn fx_reaction_diffusion(
    src: &[u8],
    w: u32,
    h: u32,
    iterations: u32,
    feed: f32,
    kill: f32,
    edge_guide: f32,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    // Crisp internal simulation grid (~420px max) for fine intricate coral/fingerprint ridges at real-time speed!
    let target_max = 420u32;
    let scale = (w.max(h) as f32 / target_max as f32).max(1.0);
    let gw = ((w as f32 / scale).round() as usize).max(32);
    let gh = ((h as f32 / scale).round() as usize).max(32);
    let n = gw * gh;

    let mut luma = vec![0.0f32; n];
    for y in 0..gh {
        let sy = ((y as u32 * h) / gh as u32).min(h - 1) as usize;
        for x in 0..gw {
            let sx = ((x as u32 * w) / gw as u32).min(w - 1) as usize;
            let o = (sy * w as usize + sx) * 4;
            luma[y * gw + x] = luma_rec709(src[o] as f32 / 255.0, src[o + 1] as f32 / 255.0, src[o + 2] as f32 / 255.0);
        }
    }

    // Fast separable 1D box blur over scalar f32 grid
    let blur_f32 = |inp: &[f32], r: i32| -> Vec<f32> {
        let mut tmp = vec![0.0f32; n];
        let mut out = vec![0.0f32; n];
        let gwi = gw as i32;
        let ghi = gh as i32;
        tmp.par_chunks_exact_mut(gw).enumerate().for_each(|(y, row)| {
            let srow = &inp[y * gw..(y + 1) * gw];
            for x in 0..gwi {
                let x0 = (x - r).max(0) as usize;
                let x1 = (x + r).min(gwi - 1) as usize;
                let mut s = 0.0f32;
                for sx in x0..=x1 { s += srow[sx]; }
                row[x as usize] = s / (x1 - x0 + 1) as f32;
            }
        });
        out.par_chunks_exact_mut(gw).enumerate().for_each(|(y, row)| {
            let yi = y as i32;
            let y0 = (yi - r).max(0) as usize;
            let y1 = (yi + r).min(ghi - 1) as usize;
            let inv = 1.0 / (y1 - y0 + 1) as f32;
            for x in 0..gw {
                let mut s = 0.0f32;
                for sy in y0..=y1 { s += tmp[sy * gw + x]; }
                row[x] = s * inv;
            }
        });
        out
    };

    // Seed activator field from inverted luminance + fine high-frequency blue-noise nuclei
    let mut u = vec![0.0f32; n];
    for y in 0..gh {
        for x in 0..gw {
            let i = y * gw + x;
            let rnd = (krita_noise_2d(x as i32, y as i32, 0x7051_B101) - 0.5) * 0.42;
            u[i] = ((1.0 - luma[i]) * 0.72 + 0.14 + rnd).clamp(0.0, 1.0);
        }
    }

    let passes = (iterations / 2).clamp(6, 18);
    let r_act = 2i32;
    let r_inh = if feed > 0.045 { 4i32 } else { 5i32 };
    let react_step = (1.35 + (kill - 0.055) * 14.0).clamp(0.8, 2.2);
    let guide_w = (0.14 * edge_guide).clamp(0.02, 0.35);

    for _ in 0..passes {
        let act = blur_f32(&u, r_act);
        let inh = blur_f32(&u, r_inh);
        u.par_iter_mut().enumerate().for_each(|(i, val)| {
            // Turing local activation minus lateral inhibition + gentle image tone guidance
            let diff = act[i] - inh[i];
            let target = (1.0 - luma[i]) - 0.5;
            *val = (*val + diff * react_step + target * guide_w).clamp(0.0, 1.0);
        });
    }

    let (dark, light) = palette_dark_light(palette);
    let mut out = vec![0u8; src.len()];
    let row_bytes = (w as usize) * 4;
    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let fy = (y as f32 / h.max(1) as f32) * (gh - 1) as f32;
            let y0 = (fy.floor() as usize).min(gh - 1);
            let y1 = (y0 + 1).min(gh - 1);
            let wy = fy - y0 as f32;
            for x in 0..w as usize {
                let fx = (x as f32 / w.max(1) as f32) * (gw - 1) as f32;
                let x0 = (fx.floor() as usize).min(gw - 1);
                let x1 = (x0 + 1).min(gw - 1);
                let wx = fx - x0 as f32;
                let u00 = u[y0 * gw + x0];
                let u10 = u[y0 * gw + x1];
                let u01 = u[y1 * gw + x0];
                let u11 = u[y1 * gw + x1];
                let uv = (u00 * (1.0 - wx) + u10 * wx) * (1.0 - wy) + (u01 * (1.0 - wx) + u11 * wx) * wy;
                let lv = luma[y0 * gw + x0];
                // Crisp organic Turing coral/fingerprint contour, fading to pure paper in bright highlights
                let ink = if lv > 0.94 {
                    0.0
                } else {
                    ((uv - (0.36 + lv * 0.28)) * 12.0 + 0.5).clamp(0.0, 1.0)
                };
                let t = 1.0 - ink;
                let o = x * 4;
                dst_row[o] = (dark[0] as f32 * (1.0 - t) + light[0] as f32 * t) as u8;
                dst_row[o + 1] = (dark[1] as f32 * (1.0 - t) + light[1] as f32 * t) as u8;
                dst_row[o + 2] = (dark[2] as f32 * (1.0 - t) + light[2] as f32 * t) as u8;
                dst_row[o + 3] = src[y * row_bytes + o + 3];
            }
        });
    out
}

/// 11. Datamoshing / Optical Flow Macroblock Smear
/// Uses authentic 16x16 MPEG-style macroblock motion-vector displacement across the persistent feedback buffer!
pub fn fx_datamosh(
    src: &[u8],
    w: u32,
    h: u32,
    smear: f32,
    flow_scale: f32,
    decay: f32,
    history: Option<&mut TemporalHistory>,
) -> Vec<u8> {
    let total_bytes = (w as usize) * (h as usize) * 4;
    if w == 0 || h == 0 || src.len() < total_bytes {
        return src.to_vec();
    }
    let src = &src[..total_bytes];
    let wi = w as i32;
    let hi = h as i32;
    let row_bytes = (w as usize) * 4;
    let mix = smear.clamp(0.05, 0.98);
    let fsc = flow_scale.clamp(2.0, 48.0);
    let refresh = decay.clamp(0.02, 0.85);

    let (prev_ref, is_live_feedback): (&[u8], bool) = match history {
        Some(ref hst) => match hst.mosh_buf {
            Some(ref b) if b.len() == total_bytes => (b.as_slice(), true),
            _ => (src, false),
        },
        None => (src, false),
    };

    // Compute per-16x16 macroblock motion vectors (classic I-frame drop P-frame block drag!)
    let bsz = 16i32;
    let mb_w = ((wi + bsz - 1) / bsz).max(1) as usize;
    let mb_h = ((hi + bsz - 1) / bsz).max(1) as usize;
    let mut mv = vec![(0i32, 0i32, 0.0f32); mb_w * mb_h];

    for by in 0..mb_h {
        for bx in 0..mb_w {
            // QA-006: safely clamp block sample center inside [0, wi-1] x [0, hi-1] for 1x1 / 2x2 images!
            let cx = (bx as i32 * bsz + bsz / 2).clamp(0, (wi - 1).max(0));
            let cy = (by as i32 * bsz + bsz / 2).clamp(0, (hi - 1).max(0));
            let o = (cy as usize * w as usize + cx as usize) * 4;
            let cur_l = luma_rec709(src[o] as f32 / 255.0, src[o + 1] as f32 / 255.0, src[o + 2] as f32 / 255.0);
            let prev_l = luma_rec709(prev_ref[o] as f32 / 255.0, prev_ref[o + 1] as f32 / 255.0, prev_ref[o + 2] as f32 / 255.0);
            let dt = cur_l - prev_l;
            let px_r = sample_clamped(src, wi, hi, cx + 6, cy);
            let px_l = sample_clamped(src, wi, hi, cx - 6, cy);
            let px_d = sample_clamped(src, wi, hi, cx, cy + 6);
            let px_u = sample_clamped(src, wi, hi, cx, cy - 6);
            let gx = luma_rec709(px_r[0] as f32 / 255.0, px_r[1] as f32 / 255.0, px_r[2] as f32 / 255.0)
                - luma_rec709(px_l[0] as f32 / 255.0, px_l[1] as f32 / 255.0, px_l[2] as f32 / 255.0);
            let gy = luma_rec709(px_d[0] as f32 / 255.0, px_d[1] as f32 / 255.0, px_d[2] as f32 / 255.0)
                - luma_rec709(px_u[0] as f32 / 255.0, px_u[1] as f32 / 255.0, px_u[2] as f32 / 255.0);
            let gain = if is_live_feedback {
                (if dt.abs() > 0.015 { dt.signum() * (0.4 + dt.abs() * 2.5) } else { 0.45 }) * fsc * 1.4
            } else {
                // On still images, project strong directional macroblock drag along dominant image edges!
                fsc * 2.8
            };
            let dx = (gx * gain).round().clamp(-96.0, 96.0) as i32;
            let dy = (gy * gain).round().clamp(-96.0, 96.0) as i32;
            mv[by * mb_w + bx] = (dx, dy, dt.abs());
        }
    }

    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let yi = y as i32;
            let by = ((yi / bsz) as usize).min(mb_h - 1);
            // QA-005: index current row `src_row` instead of row 0 `src[o + ..]`!
            let src_row = &src[y * row_bytes..(y + 1) * row_bytes];
            for x in 0..wi {
                let bx = ((x / bsz) as usize).min(mb_w - 1);
                let (dx, dy, m_mag) = mv[by * mb_w + bx];
                let o = (x as usize) * 4;
                let smeared = sample_clamped(prev_ref, wi, hi, x - dx, yi - dy);
                let sm_alpha = smeared[3] as f32 / 255.0;
                let base_keep = if is_live_feedback {
                    (mix * (1.0 - refresh * m_mag)).clamp(0.0, 0.98)
                } else {
                    mix
                };
                // Guard against hidden RGB under alpha == 0 bleeding from transparent regions
                let keep_old = base_keep * sm_alpha;
                for ch in 0..3 {
                    dst_row[o + ch] = (smeared[ch] as f32 * keep_old + src_row[o + ch] as f32 * (1.0 - keep_old)) as u8;
                }
                dst_row[o + 3] = src_row[o + 3];
            }
        });

    if let Some(hst) = history {
        hst.mosh_buf = Some(out.clone());
    }
    out
}

/// 12. Slit-Scan / Time Displacement
/// Samples past video frames from the 30-48 frame ring buffer using a gradient map:
/// `map_mode == 0`: vertical linear sweep; `1`: sine wave ripples; `2`: radial circle ripples.
pub fn fx_slit_scan(
    src: &[u8],
    w: u32,
    h: u32,
    depth: f32,
    map_mode: u8,
    freq: f32,
    history: Option<&TemporalHistory>,
) -> Vec<u8> {
    let row_bytes = (w as usize) * 4;
    let fh = h.max(1) as f32;
    let fw = w.max(1) as f32;
    let frames_avail = history.map(|h| h.ring.len()).unwrap_or(0);

    // If we have a real temporal ring buffer with >= 2 frames, sample across past frames!
    if let Some(hst) = history {
        if frames_avail >= 2 && hst.w == w && hst.h == h {
            let max_lag = ((depth.clamp(1.0, 48.0) as usize).min(frames_avail - 1)).max(1);
            let mut out = vec![0u8; src.len()];
            out.par_chunks_exact_mut(row_bytes)
                .enumerate()
                .for_each(|(y, dst_row)| {
                    let ny = y as f32 / fh;
                    for x in 0..w as usize {
                        let nx = x as f32 / fw;
                        let grad = match map_mode {
                            0 => ny,
                            1 => (ny * freq * 6.28318 + (nx * 3.14159).sin()).sin() * 0.5 + 0.5,
                            _ => {
                                let dx = (nx - 0.5) * (fw / fh);
                                let dy = ny - 0.5;
                                ((dx * dx + dy * dy).sqrt() * freq * 2.0).clamp(0.0, 1.0)
                            }
                        };
                        let lag = ((grad * max_lag as f32).round() as usize).min(frames_avail - 1);
                        let frame_ref = &hst.ring[frames_avail - 1 - lag];
                        let o = x * 4;
                        let fo = y * row_bytes + o;
                        dst_row[o..o + 4].copy_from_slice(&frame_ref[fo..fo + 4]);
                    }
                });
            return out;
        }
    }

    // Single-image fallback: unmistakable slit-scan ribbon wave displacement proportional to resolution!
    let wi = w as i32;
    let hi = h as i32;
    let amp = ((depth / 48.0).clamp(0.1, 1.5) * fw * 0.14).max(12.0);
    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let ny = y as f32 / fh;
            for x in 0..wi {
                let nx = x as f32 / fw;
                let off = match map_mode {
                    0 => (((ny - 0.5) * 2.0).powi(3) * amp * 1.4) as i32,
                    1 => ((ny * freq * 6.28318).sin() * amp) as i32,
                    _ => {
                        let dx = (nx - 0.5) * (fw / fh);
                        let dy = ny - 0.5;
                        (((dx * dx + dy * dy).sqrt() * freq * 6.28318).sin() * amp) as i32
                    }
                };
                let px = sample_clamped(src, wi, hi, x + off, y as i32);
                let o = (x as usize) * 4;
                dst_row[o..o + 4].copy_from_slice(&px);
            }
        });
    out
}

/// 13. Dedicated Bloom Glow (Video & Image Effect Layer)
/// Extracts highlights above `threshold`, applies multi-radius separable glow blur, and screen-adds back.
pub fn fx_bloom(
    src: &[u8],
    w: u32,
    h: u32,
    threshold: f32,
    intensity: f32,
    radius: i32,
) -> Vec<u8> {
    let inten = intensity.clamp(0.0, 3.0);
    if inten <= 0.005 {
        return src.to_vec();
    }
    let thresh = threshold.clamp(0.0, 0.98);
    let mut bright = vec![0u8; src.len()];
    bright
        .par_chunks_exact_mut(4)
        .zip(src.par_chunks_exact(4))
        .for_each(|(b, s)| {
            let l = luma_rec709(s[0] as f32 / 255.0, s[1] as f32 / 255.0, s[2] as f32 / 255.0);
            let k = ((l - thresh) / (1.0 - thresh).max(0.05)).clamp(0.0, 1.0);
            b[0] = (s[0] as f32 * k) as u8;
            b[1] = (s[1] as f32 * k) as u8;
            b[2] = (s[2] as f32 * k) as u8;
            b[3] = 255;
        });

    let r1 = radius.clamp(1, 12);
    let blur1 = separable_box_blur(&bright, w, h, r1);
    let blur2 = separable_box_blur(&blur1, w, h, (r1 * 2).min(12));

    let mut out = src.to_vec();
    out.par_chunks_exact_mut(4)
        .zip(blur1.par_chunks_exact(4))
        .zip(blur2.par_chunks_exact(4))
        .for_each(|((d, b1), b2)| {
            for ch in 0..3 {
                let glow = (b1[ch] as f32 * 0.55 + b2[ch] as f32 * 0.45) * inten;
                d[ch] = (d[ch] as f32 + glow).clamp(0.0, 255.0) as u8;
            }
        });
    out
}
