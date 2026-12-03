//! Keyframe animation & non-destructive video editing model.
//! Evaluated purely per frame so it runs identically in real-time Love2D preview
//! and multi-threaded Rayon video export (`h264_nvenc`, `libx264`, `gif`, `webp`, `png_seq`).

use crate::config::RenderConfig;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Easing {
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    Step,
    /// Cubic Bezier easing with monotonic X time handles `[x1, y1, x2, y2]` solved via Newton/bisection.
    Bezier,
}

impl Default for Easing {
    fn default() -> Self {
        Easing::EaseInOut
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Keyframe {
    pub frame: u32,
    pub value: f32,
    #[serde(default)]
    pub easing: Easing,
    /// Monotonic cubic Bezier control points `[x1, y1, x2, y2]` (x1, x2 in `[0,1]`).
    #[serde(default = "default_bezier_handles")]
    pub bezier: [f32; 4],
}

fn default_bezier_handles() -> [f32; 4] {
    [0.42, 0.0, 0.58, 1.0]
}

/// Solve cubic Bezier `x(u) = target_x` for `u in [0, 1]` with constrained monotonic handles,
/// then evaluate `y(u)` (Doc 3 §8 — never treating `u` directly as `target_x`!).
pub fn eval_cubic_bezier_easing(target_x: f32, handles: [f32; 4]) -> f32 {
    let x1 = handles[0].clamp(0.0, 1.0);
    let y1 = handles[1].clamp(-2.0, 3.0);
    let x2 = handles[2].clamp(0.0, 1.0);
    let y2 = handles[3].clamp(-2.0, 3.0);
    let tx = target_x.clamp(0.0, 1.0);
    if tx <= 0.0 {
        return 0.0;
    }
    if tx >= 1.0 {
        return 1.0;
    }
    let bez = |u: f32, p1: f32, p2: f32| -> f32 {
        let inv = 1.0 - u;
        3.0 * inv * inv * u * p1 + 3.0 * inv * u * u * p2 + u * u * u
    };
    let dbez = |u: f32, p1: f32, p2: f32| -> f32 {
        let inv = 1.0 - u;
        3.0 * inv * inv * p1 + 6.0 * inv * u * (p2 - p1) + 3.0 * u * u * (1.0 - p2)
    };
    // Safeguarded Newton-Raphson + bisection bracket
    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    let mut u = tx;
    for _ in 0..12 {
        let x = bez(u, x1, x2) - tx;
        if x.abs() < 1e-6 {
            break;
        }
        if x < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
        let dx = dbez(u, x1, x2);
        if dx.abs() > 1e-5 {
            let next = u - x / dx;
            u = if next > lo && next < hi { next } else { 0.5 * (lo + hi) };
        } else {
            u = 0.5 * (lo + hi);
        }
    }
    bez(u, y1, y2)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyframeTrack {
    /// Parameter key, e.g. "dither.spread", "adjust.pixel_scale", "effects.scanlines"
    pub param: String,
    #[serde(default)]
    pub keyframes: Vec<Keyframe>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CutRange {
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoEditSettings {
    /// Playback / export speed multiplier (0.25..4.0)
    pub speed: f32,
    /// Reverse playback / export
    pub reverse: bool,
    /// Fade-in duration in output frames
    pub fade_in_frames: u32,
    /// Fade-out duration in output frames
    pub fade_out_frames: u32,
    /// Normalized crop margins (0.0..0.45)
    pub crop_left: f32,
    pub crop_right: f32,
    pub crop_top: f32,
    pub crop_bottom: f32,
    /// Skipped / deleted source frame intervals `[start, end)`
    pub cuts: Vec<CutRange>,
}

impl Default for VideoEditSettings {
    fn default() -> Self {
        Self {
            speed: 1.0,
            reverse: false,
            fade_in_frames: 0,
            fade_out_frames: 0,
            crop_left: 0.0,
            crop_right: 0.0,
            crop_top: 0.0,
            crop_bottom: 0.0,
            cuts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TimelineSettings {
    pub tracks: Vec<KeyframeTrack>,
    pub edit: VideoEditSettings,
}

impl KeyframeTrack {
    pub fn evaluate(&self, frame: u32) -> Option<f32> {
        if self.keyframes.is_empty() {
            return None;
        }
        // Keyframes may arrive unsorted from JSON; find surrounding keys safely
        let mut sorted: Vec<&Keyframe> = self.keyframes.iter().collect();
        sorted.sort_by_key(|k| k.frame);

        if frame <= sorted[0].frame {
            return Some(sorted[0].value);
        }
        let last = sorted[sorted.len() - 1];
        if frame >= last.frame {
            return Some(last.value);
        }

        for pair in sorted.windows(2) {
            let a = pair[0];
            let b = pair[1];
            if frame >= a.frame && frame <= b.frame {
                if b.frame == a.frame {
                    return Some(b.value);
                }
                let raw_t = (frame - a.frame) as f32 / (b.frame - a.frame) as f32;
                let t = match a.easing {
                    Easing::Linear => raw_t,
                    Easing::EaseIn => raw_t * raw_t * raw_t,
                    Easing::EaseOut => {
                        let inv = 1.0 - raw_t;
                        1.0 - inv * inv * inv
                    }
                    Easing::EaseInOut => {
                        if raw_t < 0.5 {
                            4.0 * raw_t * raw_t * raw_t
                        } else {
                            let inv = -2.0 * raw_t + 2.0;
                            1.0 - (inv * inv * inv) * 0.5
                        }
                    }
                    Easing::Step => {
                        if frame >= b.frame { 1.0 } else { 0.0 }
                    }
                    Easing::Bezier => eval_cubic_bezier_easing(raw_t, a.bezier),
                };
                return Some(a.value + (b.value - a.value) * t);
            }
        }
        Some(last.value)
    }

    /// Split a keyframe track at `split_frame`, inserting exact evaluated boundary keys so both
    /// halves preserve visual continuity (Doc 3 §7.2 / §8 / V12).
    /// When `rebase_right` is true, right-half frames are shifted by `-split_frame` (clip-local mode).
    pub fn split_at(&self, split_frame: u32, rebase_right: bool) -> (KeyframeTrack, KeyframeTrack) {
        let mut sorted = self.keyframes.clone();
        sorted.sort_by_key(|k| k.frame);
        let boundary_val = self.evaluate(split_frame);

        let mut left: Vec<Keyframe> = sorted.iter().filter(|k| k.frame < split_frame).cloned().collect();
        let mut right: Vec<Keyframe> = sorted
            .iter()
            .filter(|k| k.frame > split_frame)
            .cloned()
            .map(|mut k| {
                if rebase_right {
                    k.frame = k.frame.saturating_sub(split_frame);
                }
                k
            })
            .collect();

        if let Some(exact) = sorted.iter().find(|k| k.frame == split_frame) {
            left.push(exact.clone());
            let mut r0 = exact.clone();
            if rebase_right {
                r0.frame = 0;
            }
            right.insert(0, r0);
        } else if let Some(bv) = boundary_val {
            left.push(Keyframe {
                frame: split_frame,
                value: bv,
                easing: Easing::Linear,
                bezier: default_bezier_handles(),
            });
            right.insert(
                0,
                Keyframe {
                    frame: if rebase_right { 0 } else { split_frame },
                    value: bv,
                    easing: Easing::Linear,
                    bezier: default_bezier_handles(),
                },
            );
        }

        (
            KeyframeTrack {
                param: self.param.clone(),
                keyframes: left,
            },
            KeyframeTrack {
                param: self.param.clone(),
                keyframes: right,
            },
        )
    }

    /// Rescale clip-local keyframes when clip duration changes via rate stretch (Doc 3 §8 / V12).
    pub fn rescale_duration(&mut self, old_dur: u32, new_dur: u32) {
        if old_dur == 0 || new_dur == 0 || old_dur == new_dur {
            return;
        }
        let ratio = new_dur as f64 / old_dur as f64;
        for k in &mut self.keyframes {
            k.frame = ((k.frame as f64) * ratio).round().max(0.0) as u32;
        }
        // Deduplicate colliding frames keeping the later key
        self.keyframes.sort_by_key(|k| k.frame);
        let mut dedup: Vec<Keyframe> = Vec::with_capacity(self.keyframes.len());
        for k in self.keyframes.drain(..) {
            if let Some(last) = dedup.last_mut() {
                if last.frame == k.frame {
                    *last = k;
                    continue;
                }
            }
            dedup.push(k);
        }
        self.keyframes = dedup;
    }
}

/// Evaluate all keyframe tracks at `frame` and return an effective `RenderConfig`.
pub fn evaluate_config_at_frame(base: &RenderConfig, frame: u32) -> RenderConfig {
    if base.timeline.tracks.is_empty() {
        return base.clone();
    }
    let mut cfg = base.clone();
    for track in &base.timeline.tracks {
        let Some(v) = track.evaluate(frame) else { continue };
        match track.param.as_str() {
            // Dither parameters
            "dither.spread" => cfg.dither.spread = v.clamp(0.0, 2.0),
            "dither.error_strength" => cfg.dither.error_strength = v.clamp(0.0, 1.5),
            "dither.threshold_bias" => cfg.dither.threshold_bias = v.clamp(-0.5, 0.5),
            "dither.noise_jitter" => cfg.dither.noise_jitter = v.clamp(0.0, 0.5),
            "dither.halftone_cell" => cfg.dither.halftone_cell = v.clamp(2.0, 32.0),
            "dither.halftone_angle" => cfg.dither.halftone_angle = v.clamp(0.0, 360.0),
            "dither.pattern_scale" => cfg.dither.pattern_scale = v.round().clamp(1.0, 8.0) as u32,
            // Adjust parameters
            "adjust.pixel_scale" => cfg.adjust.pixel_scale = v.round().clamp(1.0, 16.0) as u32,
            "adjust.exposure" => cfg.adjust.exposure = v.clamp(-2.0, 2.0),
            "adjust.brightness" => cfg.adjust.brightness = v.clamp(-1.0, 1.0),
            "adjust.contrast" => cfg.adjust.contrast = v.clamp(-1.0, 2.0),
            "adjust.gamma" => cfg.adjust.gamma = v.clamp(0.2, 3.0),
            "adjust.highlights" => cfg.adjust.highlights = v.clamp(-1.0, 1.0),
            "adjust.shadows" => cfg.adjust.shadows = v.clamp(-1.0, 1.0),
            "adjust.saturation" => cfg.adjust.saturation = v.clamp(-1.0, 2.0),
            "adjust.hue_shift" => cfg.adjust.hue_shift = v.clamp(-180.0, 180.0),
            "adjust.temperature" => cfg.adjust.temperature = v.clamp(-1.0, 1.0),
            "adjust.tint" => cfg.adjust.tint = v.clamp(-1.0, 1.0),
            "adjust.sharpen" => cfg.adjust.sharpen = v.clamp(0.0, 2.0),
            "adjust.blur" => cfg.adjust.blur = v.clamp(0.0, 10.0),
            "adjust.sobel_edge_mix" => cfg.adjust.sobel_edge_mix = v.clamp(0.0, 1.0),
            // Post-FX parameters
            "effects.scanlines" => cfg.effects.scanlines = v.clamp(0.0, 1.0),
            "effects.crt_curvature" => cfg.effects.crt_curvature = v.clamp(0.0, 0.5),
            "effects.bloom" => cfg.effects.bloom = v.clamp(0.0, 1.5),
            "effects.bloom_threshold" => cfg.effects.bloom_threshold = v.clamp(0.1, 0.98),
            "effects.chromatic_aberration" => cfg.effects.chromatic_aberration = v.clamp(0.0, 16.0),
            "effects.pixel_grid" => cfg.effects.pixel_grid = v.clamp(0.0, 1.0),
            "effects.vignette" => cfg.effects.vignette = v.clamp(0.0, 1.0),
            "effects.film_grain" => cfg.effects.film_grain = v.clamp(0.0, 0.5),
            "effects.effect_mix" => cfg.effects.effect_mix = v.clamp(0.0, 1.0),
            _ => {}
        }
    }
    cfg
}

/// Crop an RGBA8 image using normalized margins `[0..0.45]`.
pub fn apply_crop(src: &[u8], w: u32, h: u32, edit: &VideoEditSettings) -> (Vec<u8>, u32, u32) {
    let cl = edit.crop_left.clamp(0.0, 0.45);
    let cr = edit.crop_right.clamp(0.0, 0.45);
    let ct = edit.crop_top.clamp(0.0, 0.45);
    let cb = edit.crop_bottom.clamp(0.0, 0.45);
    if cl < 1e-4 && cr < 1e-4 && ct < 1e-4 && cb < 1e-4 {
        return (src.to_vec(), w, h);
    }

    let x0 = ((w as f32 * cl).round() as u32).min(w.saturating_sub(2));
    let x1 = (w as f32 * (1.0 - cr)).round().clamp((x0 + 2) as f32, w as f32) as u32;
    let y0 = ((h as f32 * ct).round() as u32).min(h.saturating_sub(2));
    let y1 = (h as f32 * (1.0 - cb)).round().clamp((y0 + 2) as f32, h as f32) as u32;

    let nw = (x1 - x0).max(2);
    let nh = (y1 - y0).max(2);
    let mut dst = vec![0u8; (nw as usize) * (nh as usize) * 4];
    for y in 0..nh {
        let src_off = (((y0 + y) * w + x0) * 4) as usize;
        let dst_off = ((y * nw) * 4) as usize;
        let row_len = (nw as usize) * 4;
        dst[dst_off..dst_off + row_len].copy_from_slice(&src[src_off..src_off + row_len]);
    }
    (dst, nw, nh)
}

/// Check if a source frame lies inside a deleted cut range.
pub fn is_frame_cut(frame: u32, cuts: &[CutRange]) -> bool {
    cuts.iter().any(|c| frame >= c.start && frame < c.end)
}

/// Build the exact ordered list of source frame indices to render for an edit
/// (applying trim In/Out, cut ranges, speed multiplier, and reverse).
pub fn build_edit_frame_schedule(
    start_frame: u32,
    end_frame: u32,
    edit: &VideoEditSettings,
) -> Vec<u32> {
    let mut kept: Vec<u32> = Vec::new();
    for f in start_frame..end_frame {
        if !is_frame_cut(f, &edit.cuts) {
            kept.push(f);
        }
    }
    if kept.is_empty() {
        return vec![start_frame];
    }

    let speed = edit.speed.clamp(0.25, 4.0);
    let out_len = ((kept.len() as f32) / speed).round().max(1.0) as usize;
    let mut schedule = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = ((i as f32) * speed).floor() as usize;
        let idx = pos.min(kept.len() - 1);
        schedule.push(kept[idx]);
    }
    if edit.reverse {
        schedule.reverse();
    }
    schedule
}

/// Apply smooth black fade-in / fade-out on rendered RGBA pixels.
pub fn apply_fade(rgba: &mut [u8], out_idx: u32, total_out: u32, fade_in: u32, fade_out: u32) {
    let mut gain = 1.0f32;
    if fade_in > 0 && out_idx < fade_in {
        gain = gain.min(out_idx as f32 / fade_in as f32);
    }
    if fade_out > 0 && total_out > 0 {
        let rem = total_out.saturating_sub(1).saturating_sub(out_idx);
        if rem < fade_out {
            gain = gain.min(rem as f32 / fade_out as f32);
        }
    }
    if gain >= 0.999 {
        return;
    }
    let g = gain.clamp(0.0, 1.0);
    rgba.par_chunks_exact_mut(4).for_each(|px| {
        px[0] = (px[0] as f32 * g).round() as u8;
        px[1] = (px[1] as f32 * g).round() as u8;
        px[2] = (px[2] as f32 * g).round() as u8;
    });
}
