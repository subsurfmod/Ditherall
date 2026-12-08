//! Unified Typed Animation Engine, Cubic Bezier Time-Solver, Procedural Drivers,
//! Sandboxed Expression Evaluator, Seamless Loop Verifier & Motion Presets
//! (Studio Redesign Part I §7 & Part II §§7–8, V1-001..V1-007, ENG-01..ENG-03).

use crate::audio::AudioAnalysisFrame;
use crate::config::{Algorithm, RenderConfig};
use crate::krita::CustomThresholdPattern;
use crate::modulation::{normalize_spectral_param_id, SpectralSettings};
use crate::nle::{apply_effect_layers_v2, EffectKind, EffectLayer};
use crate::render_core::{GradientStop, RenderContext};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::f64::consts::{PI, TAU};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TimeDomain {
    #[default]
    Composition,
    Sequence,
    ClipLocal,
    Source,
    LoopLocal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    #[default]
    None,
    Cycle,
    CycleOffset,
    PingPong,
    Hold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum KeyInterp {
    Hold,
    #[default]
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    Bezier,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WaveKind {
    #[default]
    Sine,
    Cosine,
    Triangle,
    Saw,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChannelCombine {
    #[default]
    Replace,
    Add,
    Multiply,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CurveKey {
    pub frame: f64,
    pub value: f64,
    pub interp: KeyInterp,
    /// Outgoing tangent handle in normalized segment space `(0..1, free y)`
    pub out_tx: f64,
    pub out_ty: f64,
    /// Incoming tangent handle in normalized segment space `(0..1, free y)`
    pub in_tx: f64,
    pub in_ty: f64,
}

impl Default for CurveKey {
    fn default() -> Self {
        Self {
            frame: 0.0,
            value: 0.0,
            interp: KeyInterp::Linear,
            out_tx: 0.33,
            out_ty: 0.0,
            in_tx: 0.67,
            in_ty: 1.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MotionDriver {
    /// Exact modular rational phase loop: `frame 0` and virtual `frame N` match bit-for-bit!
    PhaseLoop {
        period_frames: u32,
        signed_cycles: i32,
        #[serde(default)]
        offset_turns: f64,
        /// Output multiplier (`1.0` for turns, `TAU` for radians, `360.0` for degrees)
        #[serde(default = "default_one_f64")]
        scale: f64,
        /// When true, wraps into `[0, scale)`; when false, returns continuous unwrapped ramp.
        #[serde(default = "default_true_anim")]
        wrap: bool,
    },
    LinearDrift {
        velocity_per_sec: f64,
        #[serde(default)]
        offset: f64,
    },
    Oscillator {
        #[serde(default)]
        wave: WaveKind,
        period_frames: u32,
        #[serde(default = "default_one_i32")]
        cycles: i32,
        amplitude: f64,
        #[serde(default)]
        offset: f64,
        #[serde(default)]
        phase_turns: f64,
    },
    /// Closed-circle periodic harmonic noise guaranteed to close seamlessly at `frame 0 == frame N`!
    PeriodicNoise {
        period_frames: u32,
        seed: u64,
        amplitude: f64,
        #[serde(default)]
        offset: f64,
        #[serde(default = "default_harmonics")]
        harmonics: u32,
    },
    /// Deterministic audio-band envelope driven by timeline audio analysis.
    AudioEnvelope {
        /// "rms" | "bass" | "mid" | "treble" | "peak"
        #[serde(default = "default_band")]
        band: String,
        depth: f64,
        #[serde(default)]
        offset: f64,
    },
    /// Pick-whip parameter link referencing another layer's evaluated parameter.
    LinkParam {
        source_layer_id: u64,
        source_param: String,
        #[serde(default = "default_one_f64")]
        scale: f64,
        #[serde(default)]
        offset: f64,
    },
    /// Pure-Rust sandboxed math expression (`time`, `local_time`, `frame`, `period`, `loop_t`, `base`, `sin`, `cos`, `mix`, `clamp`, `noise_periodic`).
    Expression {
        source: String,
        #[serde(default = "default_period")]
        period_frames: u32,
    },
}

fn default_one_f64() -> f64 { 1.0 }
fn default_one_i32() -> i32 { 1 }
fn default_true_anim() -> bool { true }
fn default_harmonics() -> u32 { 3 }
fn default_band() -> String { "bass".into() }
fn default_period() -> u32 { 150 }

/// Blender-like F-Curve modifier attached in ordered stack to any `AnimatedChannel` (§5).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FCurveModifierKind {
    /// Polynomial generator: `c0 + c1 * t + c2 * t^2` (where `t` is time in seconds).
    Generator {
        #[serde(default)]
        c0: f64,
        #[serde(default = "default_one_f64")]
        c1: f64,
        #[serde(default)]
        c2: f64,
        #[serde(default)]
        additive: bool,
    },
    /// Periodic wave generator (`sine`, `cosine`, `triangle`, `saw`, `square`).
    Function {
        #[serde(default)]
        wave: WaveKind,
        #[serde(default = "default_one_f64")]
        amplitude: f64,
        #[serde(default = "default_period")]
        period_frames: u32,
        #[serde(default = "default_one_i32")]
        cycles: i32,
        #[serde(default)]
        phase_turns: f64,
        #[serde(default)]
        offset: f64,
        #[serde(default = "default_true_anim")]
        additive: bool,
    },
    /// Keyframe cycle repeat before/after curve range (finite or infinite; `0` = infinite).
    Cycles {
        #[serde(default)]
        before_mode: RepeatMode,
        #[serde(default)]
        after_mode: RepeatMode,
        #[serde(default)]
        count_before: u32,
        #[serde(default)]
        count_after: u32,
    },
    /// Deterministic seeded fractal noise; optional `periodic: true` closes seamlessly over `period_frames`.
    Noise {
        #[serde(default = "default_seed_u64")]
        seed: u64,
        #[serde(default = "default_noise_scale")]
        scale_frames: f64,
        #[serde(default = "default_one_f64")]
        strength: f64,
        #[serde(default)]
        offset: f64,
        #[serde(default = "default_harmonics")]
        octaves: u32,
        #[serde(default)]
        periodic: bool,
        #[serde(default = "default_period")]
        period_frames: u32,
        #[serde(default = "default_true_anim")]
        additive: bool,
    },
    /// Envelope scaling around `reference` with bounded `[min_val, max_val]`.
    Envelope {
        #[serde(default)]
        reference: f64,
        #[serde(default = "default_neg_one_f64")]
        min_val: f64,
        #[serde(default = "default_one_f64")]
        max_val: f64,
    },
    /// Hard value clamping limits.
    Limits {
        #[serde(default)]
        use_min: bool,
        #[serde(default)]
        min_val: f64,
        #[serde(default)]
        use_max: bool,
        #[serde(default = "default_one_f64")]
        max_val: f64,
    },
    /// Hold / stepped frame quantization (e.g. 2s / 3s / retro stop-motion cadence).
    Stepped {
        #[serde(default = "default_step_frames")]
        step_frames: f64,
        #[serde(default)]
        offset_frames: f64,
        #[serde(default)]
        start_frame: Option<f64>,
        #[serde(default)]
        end_frame: Option<f64>,
    },
    /// Sandboxed math expression evaluated with the selected property's real `base`, `frame`, `time`, `loop_t`, `seed`.
    Expression {
        source: String,
        #[serde(default = "default_period")]
        period_frames: u32,
        #[serde(default)]
        additive: bool,
    },
}

fn default_seed_u64() -> u64 { 42 }
fn default_noise_scale() -> f64 { 12.0 }
fn default_neg_one_f64() -> f64 { -1.0 }
fn default_step_frames() -> f64 { 2.0 }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FCurveModifier {
    pub enabled: bool,
    /// Blend factor `0.0..=1.0` applied cleanly over modifier output (`0.0` = exact identity).
    pub influence: f64,
    /// Optional active frame window `[restrict_start, restrict_end]` checked BEFORE time quantization.
    pub restrict_start: Option<f64>,
    pub restrict_end: Option<f64>,
    #[serde(flatten)]
    pub kind: FCurveModifierKind,
}

impl Default for FCurveModifier {
    fn default() -> Self {
        Self {
            enabled: true,
            influence: 1.0,
            restrict_start: None,
            restrict_end: None,
            kind: FCurveModifierKind::Limits {
                use_min: false,
                min_val: 0.0,
                use_max: false,
                max_val: 1.0,
            },
        }
    }
}

/// Unified typed parameter animation channel attached to any `EffectLayer`.
/// Supports flat params (`"glow_strength"`, `"phase_turns"`, `"opacity"`, `"mask.cx"`),
/// gradient stop channels (`"gradient.0.position"`, `"dither.spectral.gradient.0.r"`), AND
/// all 48 nested Spectral / Dither paths (`"dither.spread"`, `"dither.spectral.phase_offset_rad"`, etc.).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AnimatedChannel {
    /// Typed parameter path (e.g. `"phase_turns"`, `"dither.spectral.phase_offset_rad"`, `"dither.spectral.glow.strength"`, `"opacity"`).
    pub path: String,
    pub enabled: bool,
    pub domain: TimeDomain,
    #[serde(alias = "repeat_mode")]
    pub repeat: RepeatMode,
    pub combine: ChannelCombine,
    pub keys: Vec<CurveKey>,
    pub driver: Option<MotionDriver>,
    /// Ordered Blender-like F-Curve modifier stack evaluated cleanly after key/driver sampling (§5).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modifiers: Vec<FCurveModifier>,
    pub clamp_min: Option<f64>,
    pub clamp_max: Option<f64>,
    /// Populated during non-strict migration/mode-switch when channel is temporarily incompatible
    /// with the active algorithm or mode (preserved without evaluation; cleared when compatible again — ENG-01).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orphan_reason: Option<String>,
}

impl Default for AnimatedChannel {
    fn default() -> Self {
        Self {
            path: String::new(),
            enabled: true,
            domain: TimeDomain::Composition,
            repeat: RepeatMode::None,
            combine: ChannelCombine::Replace,
            keys: Vec::new(),
            driver: None,
            modifiers: Vec::new(),
            clamp_min: None,
            clamp_max: None,
            orphan_reason: None,
        }
    }
}

/// Authoritative multi-domain animation evaluation context shared across NLE, Compositions,
/// Inspector readouts, Curve Editor batch sampling, and Seamless Loop validation (V1-005 / V1-007).
#[derive(Debug, Clone)]
pub struct AnimationEvalContext<'a> {
    pub sequence_frame: f64,
    pub clip_local_frame: Option<f64>,
    pub source_frame: Option<f64>,
    pub comp_local_frame: Option<f64>,
    pub loop_start_frame: u32,
    pub loop_period_frames: Option<u32>,
    pub fps: f64,
    pub seed: u64,
    pub audio: Option<AudioAnalysisFrame>,
    pub prior_values: &'a HashMap<String, f64>,
}

impl<'a> AnimationEvalContext<'a> {
    pub fn for_sequence_frame(
        sequence_frame: f64,
        fps: f64,
        seed: u64,
        prior_values: &'a HashMap<String, f64>,
    ) -> Self {
        Self {
            sequence_frame,
            clip_local_frame: None,
            source_frame: None,
            comp_local_frame: None,
            loop_start_frame: 0,
            loop_period_frames: None,
            fps: if fps.is_finite() && fps > 0.1 { fps } else { 30.0 },
            seed,
            audio: None,
            prior_values,
        }
    }

    /// Resolve the true signed/subframe coordinate for the requested `TimeDomain` (V1-007).
    #[inline]
    pub fn frame_for_domain(&self, domain: TimeDomain) -> f64 {
        match domain {
            TimeDomain::Sequence => self.sequence_frame,
            TimeDomain::ClipLocal => self.clip_local_frame.unwrap_or(self.sequence_frame),
            TimeDomain::Source => self
                .source_frame
                .or(self.clip_local_frame)
                .unwrap_or(self.sequence_frame),
            TimeDomain::Composition => self.comp_local_frame.unwrap_or(self.sequence_frame),
            TimeDomain::LoopLocal => {
                let rel = self.sequence_frame - (self.loop_start_frame as f64);
                if let Some(pf) = self.loop_period_frames {
                    if pf > 0 && (rel < 0.0 || rel > pf as f64) {
                        return rel.rem_euclid(pf as f64);
                    }
                }
                rel
            }
        }
    }

    #[inline]
    pub fn safe_fps(&self) -> f64 {
        if self.fps.is_finite() && self.fps > 0.1 {
            self.fps
        } else {
            30.0
        }
    }
}

/// Authoritative curve sample returned by `sample_layer_channel_curve` for Value Graph,
/// Speed Graph, and Inspector live readouts (V1-005).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CurveSamplePoint {
    pub frame: f64,
    pub domain_frame: f64,
    pub base: f64,
    pub evaluated: f64,
    pub derivative: f64,
}

// ---------------------------------------------------------------------------
// 1. Exact Modular Loop Phase Math (Part II §7.7)
// ---------------------------------------------------------------------------

/// Exact integer-modular phase in `[0.0, 1.0)` with zero floating-point drift across arbitrary
/// frame counts or rational rates. Guarantees `loop_phase_turns(start, ...) == loop_phase_turns(start + N, ...)`.
pub fn loop_phase_turns(
    frame: i64,
    start: i64,
    period_frames: i64,
    cycles: i64,
    initial_turns: f64,
) -> Result<f64, String> {
    if period_frames <= 0 || !initial_turns.is_finite() {
        return Err("Invalid loop period or initial phase".into());
    }
    let n = i128::from(period_frames);
    let j = (i128::from(frame) - i128::from(start)).rem_euclid(n);
    let step = (j * i128::from(cycles)).rem_euclid(n);
    Ok((initial_turns + (step as f64) / (n as f64)).rem_euclid(1.0))
}

/// Unwrapped continuous phase turns (for Curve Editor / Speed Graph display).
pub fn unwrapped_loop_phase_turns(
    frame: i64,
    start: i64,
    period_frames: i64,
    cycles: i64,
    initial_turns: f64,
) -> f64 {
    if period_frames <= 0 {
        return initial_turns;
    }
    initial_turns + ((frame - start) as f64) * (cycles as f64) / (period_frames as f64)
}

#[inline]
fn eval_phase_turns_continuous(
    sample_frame: f64,
    start: i64,
    period_frames: i64,
    cycles: i64,
    initial_turns: f64,
    wrap: bool,
) -> f64 {
    if period_frames <= 0 || !sample_frame.is_finite() || !initial_turns.is_finite() {
        return 0.0;
    }
    let nearest = sample_frame.round();
    if (sample_frame - nearest).abs() <= 1e-9 {
        let fi = nearest as i64;
        if wrap {
            loop_phase_turns(fi, start, period_frames, cycles, initial_turns).unwrap_or(0.0)
        } else {
            unwrapped_loop_phase_turns(fi, start, period_frames, cycles, initial_turns)
        }
    } else {
        let raw = initial_turns
            + ((sample_frame - start as f64) * (cycles as f64)) / (period_frames as f64);
        if wrap {
            raw.rem_euclid(1.0)
        } else {
            raw
        }
    }
}

/// Closed-circle deterministic periodic noise in `[-1, 1]` evaluated on a unit circle
/// `(cos(TAU*u), sin(TAU*u))` so `u=0` and `u=1` are 100% bit-identical!
pub fn eval_periodic_noise(u_turns: f64, seed: u64, harmonics: u32) -> f64 {
    let h_cnt = harmonics.clamp(1, 8);
    let mut sum = 0.0f64;
    let mut amp_sum = 0.0f64;
    let mut amp = 1.0f64;
    for k in 1..=h_cnt {
        let mut h = seed ^ (k as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^= h >> 30;
        h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h ^= h >> 27;
        let phi = ((h & 0xFFFF_FFFF) as f64 / (u32::MAX as f64)) * TAU;
        let angle = TAU * (k as f64) * u_turns.rem_euclid(1.0) + phi;
        sum += amp * angle.sin();
        amp_sum += amp;
        amp *= 0.55;
    }
    if amp_sum > 1e-9 { sum / amp_sum } else { 0.0 }
}

// ---------------------------------------------------------------------------
// 2. Cubic Bezier Time-Solver & Repeat Modes (Part I §7.1 & Part II §7.5, V1-006)
// ---------------------------------------------------------------------------

/// Solve cubic Bezier `x(t_param) = u` for `t_param in [0, 1]` where `P0=(0,0), P1=(x1,y1), P2=(x2,y2), P3=(1,1)`
/// on monotone clamped `tx in [0, 1]` using 8 Newton-Raphson iterations + bracketed bisection fallback,
/// then evaluate `y(t_param)` with `(out_tx, out_ty)` and `(in_tx, in_ty)`!
pub fn eval_cubic_bezier_time(u_target: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    if !u_target.is_finite() {
        return 0.0;
    }
    let u = u_target.clamp(0.0, 1.0);
    if u <= 0.0 {
        return 0.0;
    }
    if u >= 1.0 {
        return 1.0;
    }
    let x1 = if x1.is_finite() { x1.clamp(0.0, 1.0) } else { 1.0 / 3.0 };
    let x2 = if x2.is_finite() { x2.clamp(0.0, 1.0) } else { 2.0 / 3.0 };
    let y1 = if y1.is_finite() { y1 } else { 0.0 };
    let y2 = if y2.is_finite() { y2 } else { 1.0 };

    if (x1 - y1).abs() < 1e-12 && (x2 - y2).abs() < 1e-12 {
        return u;
    }

    let bx = |s: f64| -> f64 {
        let m = 1.0 - s;
        3.0 * m * m * s * x1 + 3.0 * m * s * s * x2 + s * s * s
    };
    let dbx = |s: f64| -> f64 {
        let m = 1.0 - s;
        3.0 * m * m * x1 + 6.0 * m * s * (x2 - x1) + 3.0 * s * s * (1.0 - x2)
    };
    let by = |s: f64| -> f64 {
        let m = 1.0 - s;
        3.0 * m * m * s * y1 + 3.0 * m * s * s * y2 + s * s * s
    };

    let mut lo = 0.0f64;
    let mut hi = 1.0f64;
    let mut s = u;

    // 8 Newton-Raphson iterations guarded by monotone bracket `[lo, hi]`
    for _ in 0..8 {
        let err = bx(s) - u;
        if err.abs() < 1e-9 {
            return by(s);
        }
        if err < 0.0 {
            lo = s;
        } else {
            hi = s;
        }
        let d = dbx(s);
        if d.abs() > 1e-6 {
            let cand = s - err / d;
            if cand > lo && cand < hi {
                s = cand;
                continue;
            }
        }
        s = 0.5 * (lo + hi);
    }

    // Bisection fallback for vertical-tangent / zero-slope handles (`dbx ≈ 0`)
    for _ in 0..20 {
        let err = bx(s) - u;
        if err.abs() < 1e-9 || (hi - lo) < 1e-11 {
            break;
        }
        if err < 0.0 {
            lo = s;
        } else {
            hi = s;
        }
        s = 0.5 * (lo + hi);
    }
    by(s)
}

/// Evaluate a single keyframe segment `[a, b]` at `frame` using true solved cubic Bezier / easing.
pub fn eval_segment(a: &CurveKey, b: &CurveKey, frame: f64) -> f64 {
    let dt = b.frame - a.frame;
    if dt <= 1e-9 {
        return b.value;
    }
    let u = ((frame - a.frame) / dt).clamp(0.0, 1.0);
    let e = match a.interp {
        KeyInterp::Hold => 0.0,
        KeyInterp::Linear => u,
        KeyInterp::EaseIn => eval_cubic_bezier_time(u, 0.42, 0.0, 1.0, 1.0),
        KeyInterp::EaseOut => eval_cubic_bezier_time(u, 0.0, 0.0, 0.58, 1.0),
        KeyInterp::EaseInOut => eval_cubic_bezier_time(u, 0.42, 0.0, 0.58, 1.0),
        KeyInterp::Bezier => eval_cubic_bezier_time(u, a.out_tx, a.out_ty, b.in_tx, b.in_ty),
    };
    a.value + (b.value - a.value) * e
}

/// Deterministic seek-independent 1D value noise in `[-1, 1]` (non-periodic).
pub fn eval_deterministic_noise_1d(t: f64, seed: u64, octaves: u32) -> f64 {
    let hash_i = |i: i64, s: u64| -> f64 {
        let mut h = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ s;
        h ^= h >> 30;
        h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h ^= h >> 27;
        h = h.wrapping_mul(0x94D0_49BB_1331_11EB);
        h ^= h >> 31;
        ((h & 0xFFFF_FFFF) as f64 / (u32::MAX as f64)) * 2.0 - 1.0
    };
    let octs = octaves.clamp(1, 6);
    let mut sum = 0.0;
    let mut amp_sum = 0.0;
    let mut amp = 1.0;
    let mut freq = 1.0;
    for k in 0..octs {
        let x = t * freq;
        let i0 = x.floor() as i64;
        let frac = x - (i0 as f64);
        let u = frac * frac * (3.0 - 2.0 * frac);
        let s = seed ^ (k as u64).wrapping_mul(0x517C_C1B7_2722_0A95);
        let v0 = hash_i(i0, s);
        let v1 = hash_i(i0 + 1, s);
        sum += amp * (v0 + (v1 - v0) * u);
        amp_sum += amp;
        amp *= 0.5;
        freq *= 2.0;
    }
    if amp_sum > 1e-9 { sum / amp_sum } else { 0.0 }
}

/// Evaluate a sorted keyframe curve with independent before/after repeat modes and finite repeat counts (A10).
pub fn eval_curve_value_ex(
    keys: &[CurveKey],
    before_mode: RepeatMode,
    after_mode: RepeatMode,
    count_before: u32,
    count_after: u32,
    frame: f64,
) -> Option<f64> {
    if keys.is_empty() {
        return None;
    }
    let mut sorted: Vec<&CurveKey> = keys.iter().collect();
    sorted.sort_by(|a, b| a.frame.total_cmp(&b.frame));
    if sorted.len() == 1 {
        return Some(sorted[0].value);
    }
    let first = sorted[0];
    let last = sorted[sorted.len() - 1];
    let span = (last.frame - first.frame).max(0.0);

    let (eff_f, cycle_offset_val) = if span <= 1e-6 {
        (first.frame, 0.0)
    } else if frame < first.frame || frame > last.frame {
        let is_before = frame < first.frame;
        let mode = if is_before { before_mode } else { after_mode };
        let max_cnt = if is_before { count_before } else { count_after };
        let clamped_frame = if max_cnt > 0 {
            let max_span = span * (max_cnt as f64);
            if is_before {
                frame.max(first.frame - max_span)
            } else {
                frame.min(last.frame + max_span)
            }
        } else {
            frame
        };
        match mode {
            RepeatMode::None | RepeatMode::Hold => (clamped_frame.clamp(first.frame, last.frame), 0.0),
            RepeatMode::Cycle => {
                if !is_before && max_cnt > 0 && frame >= last.frame + span * (max_cnt as f64) {
                    (last.frame, 0.0)
                } else if is_before && max_cnt > 0 && frame <= first.frame - span * (max_cnt as f64) {
                    (first.frame, 0.0)
                } else {
                    let rel = (clamped_frame - first.frame).rem_euclid(span);
                    (first.frame + rel, 0.0)
                }
            }
            RepeatMode::CycleOffset => {
                let cyc = ((clamped_frame - first.frame) / span).floor();
                let rel = (clamped_frame - first.frame) - cyc * span;
                (first.frame + rel, cyc * (last.value - first.value))
            }
            RepeatMode::PingPong => {
                let two_span = 2.0 * span;
                let rel = (clamped_frame - first.frame).rem_euclid(two_span);
                if rel <= span {
                    (first.frame + rel, 0.0)
                } else {
                    (first.frame + (two_span - rel), 0.0)
                }
            }
        }
    } else {
        (frame, 0.0)
    };

    if eff_f <= first.frame {
        return Some(first.value + cycle_offset_val);
    }
    if eff_f >= last.frame {
        return Some(last.value + cycle_offset_val);
    }

    for pair in sorted.windows(2) {
        let a = pair[0];
        let b = pair[1];
        if eff_f >= a.frame && eff_f <= b.frame {
            return Some(eval_segment(a, b, eff_f) + cycle_offset_val);
        }
    }
    Some(last.value + cycle_offset_val)
}

/// Evaluate a sorted keyframe curve with symmetric repeat modes (`None`, `Cycle`, `CycleOffset`, `PingPong`, `Hold`).
pub fn eval_curve_value(keys: &[CurveKey], repeat: RepeatMode, frame: f64) -> Option<f64> {
    eval_curve_value_ex(keys, repeat, repeat, 0, 0, frame)
}

/// Evaluate both Value and instantaneous Speed (dValue / dFrame) for Value Graph & Speed Graph views!
pub fn eval_curve_value_and_speed(keys: &[CurveKey], repeat: RepeatMode, frame: f64) -> Option<(f64, f64)> {
    let v = eval_curve_value(keys, repeat, frame)?;
    let eps = 0.05;
    let v_prev = eval_curve_value(keys, repeat, frame - eps).unwrap_or(v);
    let v_next = eval_curve_value(keys, repeat, frame + eps).unwrap_or(v);
    Some((v, (v_next - v_prev) / (2.0 * eps)))
}

// ---------------------------------------------------------------------------
// 3. Pure-Rust Sandboxed Expression Evaluator + Cross-Channel Vars (ST-21, ENG-03)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Tok {
    Num(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    LParen,
    RParen,
    Comma,
}

fn tokenize_expr(src: &str) -> Result<Vec<Tok>, String> {
    if src.len() > 512 {
        return Err("Expression exceeds 512-character safety limit".into());
    }
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && i + 1 < bytes.len() && (bytes[i + 1] as char).is_ascii_digit()) {
            let start = i;
            let mut seen_dot = c == '.';
            i += 1;
            while i < bytes.len() {
                let ch = bytes[i] as char;
                if ch.is_ascii_digit() {
                    i += 1;
                } else if ch == '.' && !seen_dot {
                    seen_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            let num: f64 = src[start..i]
                .parse()
                .map_err(|_| format!("Invalid number '{}'", &src[start..i]))?;
            out.push(Tok::Num(num));
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                let ch = bytes[i] as char;
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
                    i += 1;
                } else {
                    break;
                }
            }
            let ident = &src[start..i];
            if ident.ends_with('.') || ident.contains("..") {
                return Err(format!("Malformed identifier '{ident}' in expression"));
            }
            out.push(Tok::Ident(ident.to_string()));
            continue;
        }
        match c {
            '+' => out.push(Tok::Plus),
            '-' => out.push(Tok::Minus),
            '*' => out.push(Tok::Star),
            '/' => out.push(Tok::Slash),
            '%' => out.push(Tok::Percent),
            '^' => out.push(Tok::Caret),
            '(' => out.push(Tok::LParen),
            ')' => out.push(Tok::RParen),
            ',' => out.push(Tok::Comma),
            _ => return Err(format!("Unexpected character '{c}' in expression")),
        }
        i += 1;
    }
    Ok(out)
}

fn is_builtin_expr_var(name: &str) -> bool {
    matches!(
        name,
        "time"
            | "local_time"
            | "frame"
            | "period"
            | "loop_t"
            | "base"
            | "seed"
            | "pi"
            | "PI"
            | "tau"
            | "TAU"
            | "audio_rms"
            | "audio_bass"
            | "audio_mid"
            | "audio_treble"
            | "audio_high"
            | "audio_onset"
            | "audio_peak"
    )
}

fn extract_expr_var_refs(src: &str) -> Result<Vec<String>, String> {
    let toks = tokenize_expr(src)?;
    if toks.is_empty() {
        return Err("Empty expression".into());
    }
    let mut refs = Vec::new();
    for (idx, tok) in toks.iter().enumerate() {
        if let Tok::Ident(name) = tok {
            let is_call = matches!(toks.get(idx + 1), Some(Tok::LParen));
            if !is_call && !is_builtin_expr_var(name) && !refs.contains(name) {
                refs.push(name.clone());
            }
        }
    }
    Ok(refs)
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ExprEnv {
    pub time: f64,
    pub local_time: f64,
    pub frame: f64,
    pub period: f64,
    pub loop_t: f64,
    pub base: f64,
    pub seed: u64,
}

struct ExprParser<'a> {
    toks: &'a [Tok],
    pos: usize,
    env: ExprEnv,
    audio: Option<AudioAnalysisFrame>,
    vars: Option<&'a HashMap<String, f64>>,
    steps: usize,
    depth: usize,
}

impl<'a> ExprParser<'a> {
    fn check_budget(&mut self) -> Result<(), String> {
        self.steps += 1;
        if self.steps > 256 {
            return Err("Expression evaluation step budget exceeded (256 ops)".into());
        }
        if self.depth > 32 {
            return Err("Expression recursion depth limit exceeded (32)".into());
        }
        Ok(())
    }

    fn parse_add(&mut self) -> Result<f64, String> {
        self.check_budget()?;
        let mut lhs = self.parse_mul()?;
        while let Some(tok) = self.toks.get(self.pos) {
            match tok {
                Tok::Plus => {
                    self.pos += 1;
                    lhs += self.parse_mul()?;
                }
                Tok::Minus => {
                    self.pos += 1;
                    lhs -= self.parse_mul()?;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self) -> Result<f64, String> {
        self.check_budget()?;
        let mut lhs = self.parse_pow()?;
        while let Some(tok) = self.toks.get(self.pos) {
            match tok {
                Tok::Star => {
                    self.pos += 1;
                    lhs *= self.parse_pow()?;
                }
                Tok::Slash => {
                    self.pos += 1;
                    let rhs = self.parse_pow()?;
                    if rhs.abs() < 1e-12 {
                        return Err("Division by zero in expression".into());
                    }
                    lhs /= rhs;
                }
                Tok::Percent => {
                    self.pos += 1;
                    let rhs = self.parse_pow()?;
                    if rhs.abs() < 1e-12 {
                        return Err("Modulo by zero in expression".into());
                    }
                    lhs = lhs.rem_euclid(rhs);
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_pow(&mut self) -> Result<f64, String> {
        self.check_budget()?;
        let base = self.parse_unary()?;
        if matches!(self.toks.get(self.pos), Some(Tok::Caret)) {
            self.pos += 1;
            let exp = self.parse_unary()?;
            return Ok(base.powf(exp));
        }
        Ok(base)
    }

    fn parse_unary(&mut self) -> Result<f64, String> {
        self.check_budget()?;
        match self.toks.get(self.pos) {
            Some(Tok::Minus) => {
                self.pos += 1;
                Ok(-self.parse_unary()?)
            }
            Some(Tok::Plus) => {
                self.pos += 1;
                self.parse_unary()
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<f64, String> {
        self.check_budget()?;
        self.depth += 1;
        let res = match self.toks.get(self.pos).cloned() {
            Some(Tok::Num(n)) => {
                self.pos += 1;
                Ok(n)
            }
            Some(Tok::LParen) => {
                self.pos += 1;
                let v = self.parse_add()?;
                if !matches!(self.toks.get(self.pos), Some(Tok::RParen)) {
                    Err("Expected ')' in expression".into())
                } else {
                    self.pos += 1;
                    Ok(v)
                }
            }
            Some(Tok::Ident(name)) => {
                self.pos += 1;
                if matches!(self.toks.get(self.pos), Some(Tok::LParen)) {
                    self.pos += 1;
                    let mut args = Vec::new();
                    if !matches!(self.toks.get(self.pos), Some(Tok::RParen)) {
                        loop {
                            args.push(self.parse_add()?);
                            if matches!(self.toks.get(self.pos), Some(Tok::Comma)) {
                                self.pos += 1;
                            } else {
                                break;
                            }
                        }
                    }
                    if !matches!(self.toks.get(self.pos), Some(Tok::RParen)) {
                        self.depth -= 1;
                        return Err(format!("Expected ')' after call to '{name}'"));
                    }
                    self.pos += 1;
                    self.eval_func(&name, &args)
                } else {
                    self.eval_var(&name)
                }
            }
            _ => Err("Unexpected end of expression".into()),
        };
        self.depth -= 1;
        res
    }

    fn eval_var(&self, name: &str) -> Result<f64, String> {
        let af = self.audio.unwrap_or_default();
        match name {
            "time" => Ok(self.env.time),
            "local_time" => Ok(self.env.local_time),
            "frame" => Ok(self.env.frame),
            "period" => Ok(self.env.period),
            "loop_t" => Ok(self.env.loop_t),
            "base" => Ok(self.env.base),
            "seed" => Ok((self.env.seed & 0xFFFF_FFFF) as f64),
            "pi" | "PI" => Ok(PI),
            "tau" | "TAU" => Ok(TAU),
            "audio_rms" => Ok(af.rms as f64),
            "audio_bass" => Ok(af.bass as f64),
            "audio_mid" => Ok(af.mid as f64),
            "audio_treble" | "audio_high" => Ok(af.high as f64),
            "audio_onset" => Ok(af.onset as f64),
            "audio_peak" => Ok(af.peak as f64),
            _ => {
                if let Some(vars) = self.vars {
                    if let Some(&v) = vars.get(name) {
                        return Ok(v);
                    }
                }
                Err(format!("Unknown expression variable '{name}'"))
            }
        }
    }

    fn eval_func(&self, name: &str, args: &[f64]) -> Result<f64, String> {
        let need = |n: usize| -> Result<(), String> {
            if args.len() != n {
                Err(format!("Function '{name}' expects {n} argument(s), got {}", args.len()))
            } else {
                Ok(())
            }
        };
        match name {
            "sin" => { need(1)?; Ok(args[0].sin()) }
            "cos" => { need(1)?; Ok(args[0].cos()) }
            "tan" => { need(1)?; Ok(args[0].tan()) }
            "abs" => { need(1)?; Ok(args[0].abs()) }
            "floor" => { need(1)?; Ok(args[0].floor()) }
            "ceil" => { need(1)?; Ok(args[0].ceil()) }
            "round" => { need(1)?; Ok(args[0].round()) }
            "sqrt" => { need(1)?; Ok(args[0].max(0.0).sqrt()) }
            "fract" => { need(1)?; Ok(args[0].rem_euclid(1.0)) }
            "min" => { need(2)?; Ok(args[0].min(args[1])) }
            "max" => { need(2)?; Ok(args[0].max(args[1])) }
            "clamp" => { need(3)?; Ok(args[0].clamp(args[1].min(args[2]), args[1].max(args[2]))) }
            "mix" | "lerp" => { need(3)?; Ok(args[0] + (args[1] - args[0]) * args[2]) }
            "smoothstep" => {
                need(3)?;
                let span = (args[1] - args[0]).max(1e-9);
                let x = ((args[2] - args[0]) / span).clamp(0.0, 1.0);
                Ok(x * x * (3.0 - 2.0 * x))
            }
            "noise_periodic" => {
                let u = args.first().copied().unwrap_or(self.env.loop_t);
                let s = args.get(1).copied().map(|v| v as u64).unwrap_or(self.env.seed);
                Ok(eval_periodic_noise(u, s, 3))
            }
            _ => Err(format!("Unsupported sandboxed function '{name}'")),
        }
    }
}

/// Parse & evaluate a sandboxed expression with optional resolved property map.
pub fn eval_sandboxed_expression_with_vars(
    source: &str,
    env: ExprEnv,
    audio: Option<AudioAnalysisFrame>,
    vars: Option<&HashMap<String, f64>>,
) -> Result<f64, String> {
    let toks = tokenize_expr(source)?;
    if toks.is_empty() {
        return Err("Empty expression".into());
    }
    let mut p = ExprParser {
        toks: &toks,
        pos: 0,
        env,
        audio,
        vars,
        steps: 0,
        depth: 0,
    };
    let val = p.parse_add()?;
    if p.pos != toks.len() {
        return Err("Trailing tokens in expression".into());
    }
    if !val.is_finite() {
        return Err("Expression evaluated to NaN/Infinity".into());
    }
    Ok(val)
}

/// Parse & evaluate a sandboxed expression safely. Returns finite f64 or readable error.
pub fn eval_sandboxed_expression(source: &str, env: ExprEnv) -> Result<f64, String> {
    eval_sandboxed_expression_with_vars(source, env, None, None)
}

// ---------------------------------------------------------------------------
// 4. Unified Channel Evaluation (5 Time Domains + Exact Time-Modifier Influence)
// ---------------------------------------------------------------------------

#[inline]
fn eval_wave_sample(wave: WaveKind, u: f64) -> f64 {
    let u = u.rem_euclid(1.0);
    match wave {
        WaveKind::Sine => (u * TAU).sin(),
        WaveKind::Cosine => (u * TAU).cos(),
        WaveKind::Triangle => {
            if u < 0.25 { u * 4.0 }
            else if u < 0.75 { 2.0 - u * 4.0 }
            else { u * 4.0 - 4.0 }
        }
        WaveKind::Saw => 2.0 * u - 1.0,
        WaveKind::Square => if u < 0.5 { 1.0 } else { -1.0 },
    }
}

type RepeatSpec = (RepeatMode, RepeatMode, u32, u32);

fn eval_base_curve_and_driver(
    ch: &AnimatedChannel,
    base_value: f64,
    sample_frame: f64,
    repeat_spec: RepeatSpec,
    ctx: &AnimationEvalContext<'_>,
) -> f64 {
    let fps = ctx.safe_fps();
    let seq_time_sec = ctx.sequence_frame / fps;
    let local_time_sec = sample_frame / fps;

    // 1. Manual keyframe curve (or base value when no manual keys exist — A09)
    let mut val = if !ch.keys.is_empty() {
        eval_curve_value_ex(
            &ch.keys,
            repeat_spec.0,
            repeat_spec.1,
            repeat_spec.2,
            repeat_spec.3,
            sample_frame,
        )
        .unwrap_or(base_value)
    } else {
        base_value
    };

    // 2. Procedural driver / expression evaluation
    if let Some(ref drv) = ch.driver {
        let drv_val = match drv {
            MotionDriver::PhaseLoop {
                period_frames,
                signed_cycles,
                offset_turns,
                scale,
                wrap,
            } => {
                let pf = (*period_frames).max(1) as i64;
                let turns = eval_phase_turns_continuous(
                    sample_frame,
                    0,
                    pf,
                    *signed_cycles as i64,
                    *offset_turns,
                    *wrap,
                );
                turns * (*scale)
            }
            MotionDriver::LinearDrift { velocity_per_sec, offset } => {
                local_time_sec * velocity_per_sec + offset
            }
            MotionDriver::Oscillator {
                wave,
                period_frames,
                cycles,
                amplitude,
                offset,
                phase_turns,
            } => {
                let pf = (*period_frames).max(1) as i64;
                let u = eval_phase_turns_continuous(
                    sample_frame,
                    0,
                    pf,
                    *cycles as i64,
                    *phase_turns,
                    true,
                );
                offset + amplitude * eval_wave_sample(*wave, u)
            }
            MotionDriver::PeriodicNoise {
                period_frames,
                seed: dseed,
                amplitude,
                offset,
                harmonics,
            } => {
                let pf = (*period_frames).max(1) as i64;
                let u = eval_phase_turns_continuous(sample_frame, 0, pf, 1, 0.0, true);
                offset + amplitude * eval_periodic_noise(u, ctx.seed ^ *dseed, *harmonics)
            }
            MotionDriver::AudioEnvelope { band, depth, offset } => {
                let af = ctx.audio.unwrap_or_default();
                let raw = match band.as_str() {
                    "rms" => af.rms,
                    "mid" => af.mid,
                    "treble" | "high" => af.high,
                    "onset" => af.onset,
                    "peak" => af.peak,
                    _ => af.bass,
                } as f64;
                offset + raw * depth
            }
            MotionDriver::LinkParam {
                source_layer_id,
                source_param,
                scale,
                offset,
            } => {
                let key_colon = format!("{source_layer_id}:{source_param}");
                let key_layer = format!("layer_{source_layer_id}.{source_param}");
                let src_v = ctx
                    .prior_values
                    .get(&key_colon)
                    .or_else(|| ctx.prior_values.get(&key_layer))
                    .or_else(|| ctx.prior_values.get(source_param))
                    .copied()
                    .unwrap_or(0.0);
                offset + src_v * scale
            }
            MotionDriver::Expression { source, period_frames } => {
                let pf_u = if *period_frames > 0 {
                    *period_frames
                } else {
                    ctx.loop_period_frames.unwrap_or(150).max(1)
                };
                let pf = pf_u.max(1) as f64;
                let env = ExprEnv {
                    time: seq_time_sec,
                    local_time: local_time_sec,
                    frame: sample_frame,
                    period: pf / fps,
                    loop_t: sample_frame.rem_euclid(pf) / pf,
                    base: val,
                    seed: ctx.seed,
                };
                eval_sandboxed_expression_with_vars(source, env, ctx.audio, Some(ctx.prior_values))
                    .unwrap_or(val)
            }
        };

        val = match ch.combine {
            ChannelCombine::Replace => drv_val,
            ChannelCombine::Add => val + drv_val,
            ChannelCombine::Multiply => val * drv_val,
        };
    }

    val
}

fn eval_modifier_stack_prefix(
    ch: &AnimatedChannel,
    base_value: f64,
    idx: usize,
    sample_frame: f64,
    raw_domain_frame: f64,
    repeat_spec: RepeatSpec,
    ctx: &AnimationEvalContext<'_>,
    frac_depth: u32,
) -> f64 {
    if idx == 0 {
        return eval_base_curve_and_driver(ch, base_value, sample_frame, repeat_spec, ctx);
    }
    let m = &ch.modifiers[idx - 1];
    // V1-006 CRITICAL: disabled, non-finite, or <= 0.0 influence MUST be 100% identity for ALL modifiers!
    if !m.enabled || !m.influence.is_finite() || m.influence <= 0.0 {
        return eval_modifier_stack_prefix(
            ch,
            base_value,
            idx - 1,
            sample_frame,
            raw_domain_frame,
            repeat_spec,
            ctx,
            frac_depth,
        );
    }
    // Check restrict_start / restrict_end on incoming `raw_domain_frame` BEFORE quantizing time!
    if let Some(rs) = m.restrict_start {
        if rs.is_finite() && raw_domain_frame < rs {
            return eval_modifier_stack_prefix(
                ch,
                base_value,
                idx - 1,
                sample_frame,
                raw_domain_frame,
                repeat_spec,
                ctx,
                frac_depth,
            );
        }
    }
    if let Some(re) = m.restrict_end {
        if re.is_finite() && raw_domain_frame > re {
            return eval_modifier_stack_prefix(
                ch,
                base_value,
                idx - 1,
                sample_frame,
                raw_domain_frame,
                repeat_spec,
                ctx,
                frac_depth,
            );
        }
    }

    let inf = m.influence.clamp(0.0, 1.0);
    let fps = ctx.safe_fps();

    match &m.kind {
        FCurveModifierKind::Stepped {
            step_frames,
            offset_frames,
            start_frame,
            end_frame,
        } => {
            let in_s = start_frame
                .filter(|s| s.is_finite())
                .map(|s| raw_domain_frame >= s)
                .unwrap_or(true);
            let in_e = end_frame
                .filter(|e| e.is_finite())
                .map(|e| raw_domain_frame <= e)
                .unwrap_or(true);
            if !in_s || !in_e {
                return eval_modifier_stack_prefix(
                    ch,
                    base_value,
                    idx - 1,
                    sample_frame,
                    raw_domain_frame,
                    repeat_spec,
                    ctx,
                    frac_depth,
                );
            }
            let st = if step_frames.is_finite() {
                step_frames.max(1e-6)
            } else {
                1.0
            };
            let off = if offset_frames.is_finite() {
                *offset_frames
            } else {
                0.0
            };
            let stepped_f = ((sample_frame - off) / st).floor() * st + off;
            if (inf - 1.0).abs() <= 1e-9 || frac_depth >= 8 {
                eval_modifier_stack_prefix(
                    ch,
                    base_value,
                    idx - 1,
                    stepped_f,
                    raw_domain_frame,
                    repeat_spec,
                    ctx,
                    frac_depth,
                )
            } else {
                let unmod = eval_modifier_stack_prefix(
                    ch,
                    base_value,
                    idx - 1,
                    sample_frame,
                    raw_domain_frame,
                    repeat_spec,
                    ctx,
                    frac_depth + 1,
                );
                let tmod = eval_modifier_stack_prefix(
                    ch,
                    base_value,
                    idx - 1,
                    stepped_f,
                    raw_domain_frame,
                    repeat_spec,
                    ctx,
                    frac_depth + 1,
                );
                unmod + (tmod - unmod) * inf
            }
        }
        FCurveModifierKind::Cycles {
            before_mode: bm,
            after_mode: am,
            count_before: cb,
            count_after: ca,
        } => {
            let cyc_repeat = (*bm, *am, *cb, *ca);
            if (inf - 1.0).abs() <= 1e-9 || frac_depth >= 8 {
                eval_modifier_stack_prefix(
                    ch,
                    base_value,
                    idx - 1,
                    sample_frame,
                    raw_domain_frame,
                    cyc_repeat,
                    ctx,
                    frac_depth,
                )
            } else {
                let unmod = eval_modifier_stack_prefix(
                    ch,
                    base_value,
                    idx - 1,
                    sample_frame,
                    raw_domain_frame,
                    repeat_spec,
                    ctx,
                    frac_depth + 1,
                );
                let tmod = eval_modifier_stack_prefix(
                    ch,
                    base_value,
                    idx - 1,
                    sample_frame,
                    raw_domain_frame,
                    cyc_repeat,
                    ctx,
                    frac_depth + 1,
                );
                unmod + (tmod - unmod) * inf
            }
        }
        _ => {
            let val = eval_modifier_stack_prefix(
                ch,
                base_value,
                idx - 1,
                sample_frame,
                raw_domain_frame,
                repeat_spec,
                ctx,
                frac_depth,
            );
            let t_sec = sample_frame / fps;
            let seq_t_sec = ctx.sequence_frame / fps;
            let target_v = match &m.kind {
                FCurveModifierKind::Generator { c0, c1, c2, additive } => {
                    let poly = c0 + c1 * t_sec + c2 * t_sec * t_sec;
                    if *additive { val + poly } else { poly }
                }
                FCurveModifierKind::Function {
                    wave,
                    amplitude,
                    period_frames,
                    cycles,
                    phase_turns,
                    offset,
                    additive,
                } => {
                    let pf = (*period_frames).max(1) as i64;
                    let u = eval_phase_turns_continuous(
                        sample_frame,
                        0,
                        pf,
                        *cycles as i64,
                        *phase_turns,
                        true,
                    );
                    let w = offset + amplitude * eval_wave_sample(*wave, u);
                    if *additive { val + w } else { w }
                }
                FCurveModifierKind::Noise {
                    seed: nseed,
                    scale_frames,
                    strength,
                    offset,
                    octaves,
                    periodic,
                    period_frames,
                    additive,
                } => {
                    let n = if *periodic {
                        let pf = (*period_frames).max(1) as i64;
                        let u = eval_phase_turns_continuous(sample_frame, 0, pf, 1, 0.0, true);
                        eval_periodic_noise(u, ctx.seed ^ *nseed, (*octaves).clamp(1, 8))
                    } else {
                        eval_deterministic_noise_1d(
                            sample_frame / scale_frames.max(0.25),
                            ctx.seed ^ *nseed,
                            *octaves,
                        )
                    };
                    let delta = offset + strength * n;
                    if *additive { val + delta } else { delta }
                }
                FCurveModifierKind::Envelope { reference, min_val, max_val } => {
                    let lo = min_val.min(*max_val);
                    let hi = min_val.max(*max_val);
                    let half = (hi - lo) * 0.5;
                    let mid = (hi + lo) * 0.5;
                    let norm = (val - *reference).clamp(-1.0, 1.0);
                    mid + norm * half
                }
                FCurveModifierKind::Limits { use_min, min_val, use_max, max_val } => {
                    let mut v = val;
                    if *use_min { v = v.max(*min_val); }
                    if *use_max { v = v.min(*max_val); }
                    v
                }
                FCurveModifierKind::Expression { source, period_frames, additive } => {
                    let pf_u = if *period_frames > 0 {
                        *period_frames
                    } else {
                        ctx.loop_period_frames.unwrap_or(150).max(1)
                    };
                    let pf = pf_u.max(1) as f64;
                    let env = ExprEnv {
                        time: seq_t_sec,
                        local_time: t_sec,
                        frame: sample_frame,
                        period: pf / fps,
                        loop_t: sample_frame.rem_euclid(pf) / pf,
                        base: val,
                        seed: ctx.seed,
                    };
                    match eval_sandboxed_expression_with_vars(
                        source,
                        env,
                        ctx.audio,
                        Some(ctx.prior_values),
                    ) {
                        Ok(ev) => if *additive { val + ev } else { ev },
                        Err(_) => val,
                    }
                }
                FCurveModifierKind::Stepped { .. } | FCurveModifierKind::Cycles { .. } => val,
            };
            val + (target_v - val) * inf
        }
    }
}

/// Evaluate a channel using the authoritative `AnimationEvalContext` (`ch.domain`, subframes,
/// cross-channel `prior_values`, audio, and exact modifier influence — V1-005 / V1-006 / V1-007).
pub fn eval_channel_ctx(
    ch: &AnimatedChannel,
    base_value: f64,
    ctx: &AnimationEvalContext<'_>,
) -> f64 {
    if !ch.enabled || ch.orphan_reason.is_some() {
        return base_value;
    }
    let domain_frame = ctx.frame_for_domain(ch.domain);
    let initial_repeat: RepeatSpec = (ch.repeat, ch.repeat, 0, 0);
    let mod_len = ch.modifiers.len().min(32);

    // Notice: if `Cycles` is placed BEFORE `Stepped` (`modifiers[0]=Cycles, modifiers[1]=Stepped`),
    // `Stepped` is at outer index 2 and quantizes `sample_frame` passed down into `Cycles` at index 1.
    // What if a user placed `Stepped` BEFORE `Cycles` (`modifiers[0]=Stepped, modifiers[1]=Cycles`)?
    // `Cycles` at index 2 passes `cyc_repeat` down into `Stepped` at index 1, which quantizes `sample_frame`
    // and evaluates the cycled curve! Both orders compose cleanly!
    let mut val = eval_modifier_stack_prefix(
        ch,
        base_value,
        mod_len,
        domain_frame,
        domain_frame,
        initial_repeat,
        ctx,
        0,
    );

    if let Some(lo) = ch.clamp_min {
        if lo.is_finite() {
            val = val.max(lo);
        }
    }
    if let Some(hi) = ch.clamp_max {
        if hi.is_finite() {
            val = val.min(hi);
        }
    }
    if val.is_finite() { val } else { base_value }
}

/// Backward-compatible single-frame wrapper delegating to `eval_channel_ctx`.
pub fn eval_channel(
    ch: &AnimatedChannel,
    base_value: f64,
    frame: u32,
    fps: f64,
    seed: u64,
    audio_frame: Option<AudioAnalysisFrame>,
    resolved_prev_layers: &HashMap<(u64, String), f64>,
) -> f64 {
    let mut prior = HashMap::with_capacity(resolved_prev_layers.len() * 2);
    for ((lid, k), &v) in resolved_prev_layers {
        prior.insert(format!("{lid}:{k}"), v);
        prior.entry(k.clone()).or_insert(v);
    }
    let ctx = AnimationEvalContext {
        sequence_frame: frame as f64,
        clip_local_frame: None,
        source_frame: None,
        comp_local_frame: None,
        loop_start_frame: 0,
        loop_period_frames: None,
        fps,
        seed,
        audio: audio_frame,
        prior_values: &prior,
    };
    eval_channel_ctx(ch, base_value, &ctx)
}

// ---------------------------------------------------------------------------
// 5. Canonical Alias Normalization, 48/48 Spectral + Complete Dither & Gradient
//    Path Bindings, Validation, Dependency Resolution & Batch Curve Sampling
// ---------------------------------------------------------------------------

fn parse_gradient_stop_subpath(sub: &str) -> Option<(&str, &'static str)> {
    let (tok, comp_raw) = sub.split_once('.')?;
    let canon_comp = match comp_raw.trim() {
        "position" | "pos" => "position",
        "r" | "red" => "r",
        "g" | "green" => "g",
        "b" | "blue" => "b",
        _ => return None,
    };
    if tok.trim().is_empty() {
        return None;
    }
    Some((tok.trim(), canon_comp))
}

fn resolve_gradient_stop_index(
    stops: &[GradientStop],
    stop_ids: Option<&[u64]>,
    tok: &str,
) -> Option<usize> {
    if stops.is_empty() {
        return None;
    }
    let lookup_id = |wanted_id: u64| -> Option<usize> {
        if wanted_id == 0 {
            return None;
        }
        if let Some(ids) = stop_ids {
            if ids.len() == stops.len() {
                if let Some(pos) = ids.iter().position(|&id| id == wanted_id) {
                    return Some(pos);
                }
            }
        }
        let idx1 = (wanted_id - 1) as usize;
        if idx1 < stops.len() {
            Some(idx1)
        } else {
            None
        }
    };

    if let Some(id_str) = tok
        .strip_prefix("id:")
        .or_else(|| tok.strip_prefix("id_"))
        .or_else(|| tok.strip_prefix("stop_"))
        .or_else(|| tok.strip_prefix('#'))
    {
        let id_num: u64 = id_str.parse().ok()?;
        return lookup_id(id_num);
    }

    let raw_num: usize = tok.parse().ok()?;
    if raw_num < stops.len() {
        return Some(raw_num);
    }
    lookup_id(raw_num as u64)
}

fn canonical_nested_spectral_subpath(raw_srest: &str) -> Option<&'static str> {
    let cid = normalize_spectral_param_id(raw_srest)?;
    let nested = match cid {
        "glow_strength" => "glow.strength",
        "glow_threshold" => "glow.threshold",
        "glow_knee" => "glow.knee",
        "exposure_ev" => "glow.exposure_ev",
        other => other,
    };
    Some(nested)
}

fn canonical_dither_subpath(raw_rest: &str) -> Option<&'static str> {
    match raw_rest.trim() {
        "pixel_scale" | "adjust.pixel_scale" => Some("adjust.pixel_scale"),
        "spread" => Some("spread"),
        "spread_mul" => Some("spread_mul"),
        "bias_add" => Some("bias_add"),
        "threshold_bias" => Some("threshold_bias"),
        "jitter" | "noise_jitter" => Some("noise_jitter"),
        "alpha_threshold" | "alpha_clip" => Some("alpha_clip"),
        "error_strength" => Some("error_strength"),
        "error_clamp" | "error_limit" => Some("error_limit"),
        "pattern_scale" => Some("pattern_scale"),
        "pattern_offset_x" => Some("pattern_offset_x"),
        "pattern_offset_y" => Some("pattern_offset_y"),
        "temporal_stability" => Some("temporal_stability"),
        "riemersma_history" | "riemersma_queue" => Some("riemersma_queue"),
        "riemersma_ratio" => Some("riemersma_ratio"),
        "halftone_cell" => Some("halftone_cell"),
        "halftone_angle" => Some("halftone_angle"),
        "halftone_softness" => Some("halftone_softness"),
        "halftone_dot_gain" => Some("halftone_dot_gain"),
        "halftone_aspect" => Some("halftone_aspect"),
        "cmyk_gcr" => Some("cmyk_gcr"),
        "cmyk_max_ink" | "cmyk_ink_limit" => Some("cmyk_ink_limit"),
        "cmyk_offset_x" => Some("cmyk_offset_x"),
        "cmyk_offset_y" => Some("cmyk_offset_y"),
        "ascii_cell_size" => Some("ascii_cell_size"),
        "phase_turns" => Some("phase_turns"),
        "adjust.exposure" => Some("adjust.exposure"),
        "adjust.brightness" => Some("adjust.brightness"),
        "adjust.contrast" => Some("adjust.contrast"),
        "adjust.gamma" => Some("adjust.gamma"),
        "adjust.highlights" => Some("adjust.highlights"),
        "adjust.shadows" => Some("adjust.shadows"),
        "adjust.saturation" => Some("adjust.saturation"),
        "adjust.hue_deg" | "adjust.hue_shift" => Some("adjust.hue_shift"),
        "adjust.temperature" => Some("adjust.temperature"),
        "adjust.tint" => Some("adjust.tint"),
        "adjust.sharpen" => Some("adjust.sharpen"),
        "adjust.blur_radius" | "adjust.blur" => Some("adjust.blur"),
        "adjust.edge_outline" | "adjust.sobel_edge_mix" => Some("adjust.sobel_edge_mix"),
        _ => None,
    }
}

/// Normalize any parameter path or alias into its single canonical path for `layer`
/// so aliases (e.g. `dither.spectral.glow_strength` vs `dither.spectral.glow.strength`,
/// `dither.pixel_scale` vs `dither.adjust.pixel_scale`, `gradient.0.pos` vs `gradient.0.position`)
/// never create duplicate channels (V1-001 / ENG-01).
pub fn normalize_channel_path_for_layer(layer: &EffectLayer, path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed == "opacity" || trimmed == "params.opacity" {
        return "opacity".into();
    }
    if let Some(mrest) = trimmed.strip_prefix("mask.") {
        return format!("mask.{}", mrest.trim());
    }
    let no_params = trimmed.strip_prefix("params.").unwrap_or(trimmed);
    if let Some(grest) = no_params.strip_prefix("gradient.") {
        if let Some((tok, comp)) = parse_gradient_stop_subpath(grest) {
            let stop_ids = layer
                .spectral_config
                .as_ref()
                .map(|s| s.resolved_stop_ids());
            if let Some(idx) = resolve_gradient_stop_index(&layer.gradient, stop_ids.as_deref(), tok) {
                return format!("gradient.{idx}.{comp}");
            }
            return format!("gradient.{tok}.{comp}");
        }
    }
    if let Some(raw_rest) = trimmed.strip_prefix("dither.") {
        let rest = raw_rest.strip_prefix("dither.").unwrap_or(raw_rest);
        if let Some(srest) = rest.strip_prefix("spectral.") {
            if let Some(grest) = srest.strip_prefix("gradient.") {
                if let Some((tok, comp)) = parse_gradient_stop_subpath(grest) {
                    let default_spec = SpectralSettings::preset_floral_spectral();
                    let sp = layer
                        .dither_config
                        .as_ref()
                        .and_then(|dc| dc.dither.spectral.as_ref())
                        .unwrap_or(&default_spec);
                    let ids = sp.resolved_stop_ids();
                    if let Some(idx) = resolve_gradient_stop_index(&sp.gradient, Some(&ids), tok) {
                        return format!("dither.spectral.gradient.{idx}.{comp}");
                    }
                    return format!("dither.spectral.gradient.{tok}.{comp}");
                }
            }
            if let Some(canon_sp) = canonical_nested_spectral_subpath(srest) {
                return format!("dither.spectral.{canon_sp}");
            }
            return format!("dither.spectral.{}", srest.trim());
        }
        if let Some(canon_d) = canonical_dither_subpath(rest) {
            if canon_d == "spread_mul" || canon_d == "bias_add" {
                return format!("dither.{canon_d}");
            }
            return format!("dither.{canon_d}");
        }
        return format!("dither.{}", rest.trim());
    }

    if layer.kind == EffectKind::SpectralPhosphor {
        if let Some(cid) = normalize_spectral_param_id(no_params) {
            return cid.to_string();
        }
    }
    if layer.kind == EffectKind::AdvancedGlitch {
        if no_params == "master_mix" || no_params == "seed" || no_params == "preview_ref_frame" {
            return no_params.to_string();
        }
        if let Some(mid) = no_params.strip_prefix("macro.") {
            return format!("macro.{}", mid.trim());
        }
        if let Some(mid) = no_params.strip_prefix("macro_") {
            if layer
                .glitch_group
                .as_ref()
                .map(|g| g.macros.iter().any(|m| m.id == mid.trim()))
                .unwrap_or(false)
            {
                return format!("macro.{}", mid.trim());
            }
        }
        if let Some(rest) = no_params.strip_prefix("mod.") {
            if let Some((mod_id, param_id)) = rest.split_once('.') {
                return format!("mod.{}.{}", mod_id.trim(), param_id.trim());
            }
        }
        if let Some(rest) = no_params.strip_prefix("evt.") {
            if let Some((track_id, field)) = rest.split_once('.') {
                return format!("evt.{}.{}", track_id.trim(), field.trim());
            }
        }
    }
    no_params.to_string()
}

fn effect_kind_name(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::Dither => "Dither",
        EffectKind::SpectralPhosphor => "SpectralPhosphor",
        EffectKind::ColorGrade => "ColorGrade",
        EffectKind::Pixelate => "Pixelate",
        EffectKind::CrtScanlines => "CrtScanlines",
        EffectKind::ChromaticAberration => "ChromaticAberration",
        EffectKind::GlitchSlice => "GlitchSlice",
        EffectKind::VhsWarp => "VhsWarp",
        EffectKind::VhsOverlay => "VhsOverlay",
        EffectKind::ScreenShake => "ScreenShake",
        EffectKind::SobelEdge => "SobelEdge",
        EffectKind::Blur => "Blur",
        EffectKind::Sharpen => "Sharpen",
        EffectKind::Vignette => "Vignette",
        EffectKind::FilmGrain => "FilmGrain",
        EffectKind::DuotoneMap => "DuotoneMap",
        EffectKind::Transform => "Transform",
        EffectKind::Bloom => "Bloom",
        EffectKind::ModulationWave => "ModulationWave",
        EffectKind::RuttEtra => "RuttEtra",
        EffectKind::ChromaDelay => "ChromaDelay",
        EffectKind::FmAmWave => "FmAmWave",
        EffectKind::Engraving => "Engraving",
        EffectKind::VoronoiStipple => "VoronoiStipple",
        EffectKind::PixelSort => "PixelSort",
        EffectKind::JpegDct => "JpegDct",
        EffectKind::BitPlaneXor => "BitPlaneXor",
        EffectKind::ReactionDiffusion => "ReactionDiffusion",
        EffectKind::Datamosh => "Datamosh",
        EffectKind::SlitScan => "SlitScan",
        EffectKind::VideoFeedback => "VideoFeedback",
        EffectKind::RgbTimeSplit => "RgbTimeSplit",
        EffectKind::FrameHold => "FrameHold",
        EffectKind::SignalOscillator => "SignalOscillator",
        EffectKind::Wavefolder => "Wavefolder",
        EffectKind::SignalColorEncoder => "SignalColorEncoder",
        EffectKind::SignalMixer => "SignalMixer",
        EffectKind::AnalogFilter => "AnalogFilter",
        EffectKind::AnalogCircuitBend => "AnalogCircuitBend",
        EffectKind::CompositeVideo => "CompositeVideo",
        EffectKind::GeometricWarp => "GeometricWarp",
        EffectKind::SignalKeyer => "SignalKeyer",
        EffectKind::FlowEngraving => "FlowEngraving",
        EffectKind::TopographicContours => "TopographicContours",
        EffectKind::ArtisticMosaic => "ArtisticMosaic",
        EffectKind::RisographPrint => "RisographPrint",
        EffectKind::ColorLab => "ColorLab",
        EffectKind::TemporalEcho => "TemporalEcho",
        EffectKind::TimeDisplacement => "TimeDisplacement",
        EffectKind::OpticalFlowFx => "OpticalFlowFx",
        EffectKind::FrequencyProcessor => "FrequencyProcessor",
        EffectKind::BitPlaneProcessor => "BitPlaneProcessor",
        EffectKind::CustomKernel => "CustomKernel",
        EffectKind::TransferFunction => "TransferFunction",
        EffectKind::WaveletProcessor => "WaveletProcessor",
        EffectKind::MorphologyLab => "MorphologyLab",
        EffectKind::HistogramLab => "HistogramLab",
        EffectKind::DctDpcmLab => "DctDpcmLab",
        EffectKind::MathExpression => "MathExpression",
        EffectKind::LissajousBeam => "LissajousBeam",
        EffectKind::SignalCompare => "SignalCompare",
        EffectKind::SpatialSwitch => "SpatialSwitch",
        EffectKind::VirtualRescan => "VirtualRescan",
        EffectKind::RecursiveSilhouettes => "RecursiveSilhouettes",
        EffectKind::AdvancedGlitch => "AdvancedGlitch",
        EffectKind::Blackwall => "Blackwall",
        EffectKind::ElectronicMaterial => "ElectronicMaterial",
        EffectKind::ModulationStudio => "ModulationStudio",
        EffectKind::Unknown => "Unknown",
    }
}

fn read_gradient_stop_component(stop: &GradientStop, comp: &str) -> Option<(f64, f64, f64)> {
    match comp {
        "position" => Some((stop.position as f64, 0.0, 1.0)),
        "r" => Some((stop.srgb[0] as f64, 0.0, 255.0)),
        "g" => Some((stop.srgb[1] as f64, 0.0, 255.0)),
        "b" => Some((stop.srgb[2] as f64, 0.0, 255.0)),
        _ => None,
    }
}

fn write_gradient_stop_component(stop: &mut GradientStop, comp: &str, value: f64) {
    if !value.is_finite() {
        return;
    }
    match comp {
        "position" => stop.position = (value as f32).clamp(0.0, 1.0),
        "r" => stop.srgb[0] = value.round().clamp(0.0, 255.0) as u8,
        "g" => stop.srgb[1] = value.round().clamp(0.0, 255.0) as u8,
        "b" => stop.srgb[2] = value.round().clamp(0.0, 255.0) as u8,
        _ => {}
    }
}

pub fn read_layer_param_path(layer: &EffectLayer, path: &str) -> Option<f64> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == "opacity" || trimmed == "params.opacity" {
        return Some(layer.opacity as f64);
    }
    if let Some(rest) = trimmed.strip_prefix("mask.") {
        return match rest.trim() {
            "cx" => Some(layer.mask.cx as f64),
            "cy" => Some(layer.mask.cy as f64),
            "rx" => Some(layer.mask.rx as f64),
            "ry" => Some(layer.mask.ry as f64),
            "low" => Some(layer.mask.low as f64),
            "high" => Some(layer.mask.high as f64),
            "feather" => Some(layer.mask.feather as f64),
            _ => None,
        };
    }

    let no_params = trimmed.strip_prefix("params.").unwrap_or(trimmed);
    if let Some(grest) = no_params.strip_prefix("gradient.") {
        let (tok, comp) = parse_gradient_stop_subpath(grest)?;
        let stop_ids = layer.spectral_config.as_ref().map(|s| s.resolved_stop_ids());
        let idx = resolve_gradient_stop_index(&layer.gradient, stop_ids.as_deref(), tok)?;
        return read_gradient_stop_component(&layer.gradient[idx], comp).map(|(v, _, _)| v);
    }

    if let Some(raw_rest) = trimmed.strip_prefix("dither.") {
        if layer.kind != EffectKind::Dither {
            return None;
        }
        let rest = raw_rest.strip_prefix("dither.").unwrap_or(raw_rest);
        let default_dc = RenderConfig::default();
        let dc = layer.dither_config.as_ref().unwrap_or(&default_dc);

        if let Some(srest) = rest.strip_prefix("spectral.") {
            let default_sp = SpectralSettings::preset_floral_spectral();
            let sp = dc.dither.spectral.as_ref().unwrap_or(&default_sp);
            if let Some(grest) = srest.strip_prefix("gradient.") {
                let (tok, comp) = parse_gradient_stop_subpath(grest)?;
                let ids = sp.resolved_stop_ids();
                let idx = resolve_gradient_stop_index(&sp.gradient, Some(&ids), tok)?;
                return read_gradient_stop_component(&sp.gradient[idx], comp).map(|(v, _, _)| v);
            }
            return sp.read_numeric_param(srest).map(|(v, _, _)| v);
        }

        let canon_d = canonical_dither_subpath(rest)?;
        return match canon_d {
            "spread" => Some(dc.dither.spread as f64),
            "spread_mul" => Some(layer.params.get("spread_mul").copied().unwrap_or(1.0) as f64),
            "bias_add" => Some(layer.params.get("bias_add").copied().unwrap_or(0.0) as f64),
            "threshold_bias" => Some(dc.dither.threshold_bias as f64),
            "phase_turns" => Some(dc.dither.phase_turns as f64),
            "halftone_angle" => Some(dc.dither.halftone_angle as f64),
            "halftone_cell" => Some(dc.dither.halftone_cell as f64),
            "halftone_softness" => Some(dc.dither.halftone_softness as f64),
            "halftone_dot_gain" => Some(dc.dither.halftone_dot_gain as f64),
            "halftone_aspect" => Some(dc.dither.halftone_aspect as f64),
            "cmyk_gcr" => Some(dc.dither.cmyk_gcr as f64),
            "cmyk_ink_limit" => Some(dc.dither.cmyk_ink_limit as f64),
            "cmyk_offset_x" => Some(dc.dither.cmyk_offset_x as f64),
            "cmyk_offset_y" => Some(dc.dither.cmyk_offset_y as f64),
            "ascii_cell_size" => Some(dc.dither.ascii_cell_size as f64),
            "error_strength" => Some(dc.dither.error_strength as f64),
            "error_limit" => Some(dc.dither.error_limit as f64),
            "noise_jitter" => Some(dc.dither.noise_jitter as f64),
            "alpha_clip" => Some(dc.dither.alpha_clip as f64),
            "temporal_stability" => Some(dc.dither.temporal_stability as f64),
            "riemersma_queue" => Some(dc.dither.riemersma_queue as f64),
            "riemersma_ratio" => Some(dc.dither.riemersma_ratio as f64),
            "pattern_scale" => Some(dc.dither.pattern_scale as f64),
            "pattern_offset_x" => Some(dc.dither.pattern_offset_x as f64),
            "pattern_offset_y" => Some(dc.dither.pattern_offset_y as f64),
            "adjust.pixel_scale" => Some(dc.adjust.pixel_scale as f64),
            "adjust.exposure" => Some(dc.adjust.exposure as f64),
            "adjust.brightness" => Some(dc.adjust.brightness as f64),
            "adjust.contrast" => Some(dc.adjust.contrast as f64),
            "adjust.gamma" => Some(dc.adjust.gamma as f64),
            "adjust.highlights" => Some(dc.adjust.highlights as f64),
            "adjust.shadows" => Some(dc.adjust.shadows as f64),
            "adjust.saturation" => Some(dc.adjust.saturation as f64),
            "adjust.hue_shift" => Some(dc.adjust.hue_shift as f64),
            "adjust.temperature" => Some(dc.adjust.temperature as f64),
            "adjust.tint" => Some(dc.adjust.tint as f64),
            "adjust.sharpen" => Some(dc.adjust.sharpen as f64),
            "adjust.blur" => Some(dc.adjust.blur as f64),
            "adjust.sobel_edge_mix" => Some(dc.adjust.sobel_edge_mix as f64),
            _ => None,
        };
    }

    if layer.kind == EffectKind::SpectralPhosphor {
        if let Some(cid) = normalize_spectral_param_id(no_params) {
            if let Some(&v) = layer.params.get(cid) {
                return Some(v as f64);
            }
            if let Some(ref sp) = layer.spectral_config {
                if let Some((v, _, _)) = sp.read_numeric_param(cid) {
                    return Some(v);
                }
            }
            return SpectralSettings::preset_floral_spectral()
                .read_numeric_param(cid)
                .map(|(v, _, _)| v);
        }
    }

    if layer.kind == EffectKind::AdvancedGlitch {
        if no_params == "master_mix" {
            return Some(
                layer
                    .glitch_group
                    .as_ref()
                    .map(|g| g.master_mix as f64)
                    .or_else(|| layer.params.get("master_mix").copied().map(|v| v as f64))
                    .unwrap_or(1.0),
            );
        }
        if no_params == "seed" {
            return Some(
                layer
                    .glitch_group
                    .as_ref()
                    .map(|g| g.seed as f64)
                    .or_else(|| layer.params.get("seed").copied().map(|v| v as f64))
                    .unwrap_or(4287.0),
            );
        }
        if no_params == "preview_ref_frame" {
            return Some(
                layer
                    .glitch_group
                    .as_ref()
                    .map(|g| g.preview_ref_frame as f64)
                    .or_else(|| layer.params.get("preview_ref_frame").copied().map(|v| v as f64))
                    .unwrap_or(0.0),
            );
        }
        if let Some(mid) = no_params
            .strip_prefix("macro.")
            .or_else(|| no_params.strip_prefix("macro_"))
        {
            if let Some(ref g) = layer.glitch_group {
                if let Some(m) = g.macros.iter().find(|x| x.id == mid.trim()) {
                    return Some(m.value as f64);
                }
            }
            return None;
        }
        if let Some(rest) = no_params.strip_prefix("mod.") {
            if let Some((mod_id, param_id)) = rest.split_once('.') {
                if let Some(ref g) = layer.glitch_group {
                    if let Some(m) = g.modules.iter().find(|m| m.id == mod_id.trim()) {
                        let pid = param_id.trim();
                        if pid == "seed_offset" {
                            return Some(m.seed_offset as f64);
                        }
                        return m.params.get(pid).copied().map(|v| v as f64);
                    }
                }
            }
            return None;
        }
        if let Some(rest) = no_params.strip_prefix("evt.") {
            if let Some((track_id, field)) = rest.split_once('.') {
                if field.trim() == "peak" {
                    if let Some(ref g) = layer.glitch_group {
                        if let Some(tr) = g.event_tracks.iter().find(|t| t.id == track_id.trim()) {
                            return Some(tr.default_peak as f64);
                        }
                    }
                }
            }
            return None;
        }
    }

    if let Some(&v) = layer.params.get(no_params) {
        return Some(v as f64);
    }
    let kind_str = effect_kind_name(layer.kind);
    for sc in crate::registry::cached_effect_schemas() {
        if sc.kind == kind_str {
            for p in &sc.params {
                if p.id == no_params && matches!(p.kind.as_str(), "float" | "int") {
                    return p.default_num.map(|d| d as f64);
                }
            }
            break;
        }
    }
    None
}

pub fn write_layer_param_path(layer: &mut EffectLayer, path: &str, value: f64) {
    if !value.is_finite() {
        return;
    }
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return;
    }
    let vf = value as f32;
    if trimmed == "opacity" || trimmed == "params.opacity" {
        layer.opacity = vf.clamp(0.0, 1.0);
        return;
    }
    if let Some(rest) = trimmed.strip_prefix("mask.") {
        match rest.trim() {
            "cx" => layer.mask.cx = vf.clamp(0.0, 1.0),
            "cy" => layer.mask.cy = vf.clamp(0.0, 1.0),
            "rx" => layer.mask.rx = vf.clamp(0.01, 1.0),
            "ry" => layer.mask.ry = vf.clamp(0.01, 1.0),
            "low" => layer.mask.low = vf.clamp(0.0, 1.0),
            "high" => layer.mask.high = vf.clamp(0.0, 1.0),
            "feather" => layer.mask.feather = vf.clamp(0.0, 1.0),
            _ => {}
        }
        return;
    }

    let no_params = trimmed.strip_prefix("params.").unwrap_or(trimmed);
    if let Some(grest) = no_params.strip_prefix("gradient.") {
        if let Some((tok, comp)) = parse_gradient_stop_subpath(grest) {
            let stop_ids = layer.spectral_config.as_ref().map(|s| s.resolved_stop_ids());
            if let Some(idx) = resolve_gradient_stop_index(&layer.gradient, stop_ids.as_deref(), tok) {
                write_gradient_stop_component(&mut layer.gradient[idx], comp, value);
                if layer.kind == EffectKind::SpectralPhosphor {
                    let sp = layer
                        .spectral_config
                        .get_or_insert_with(SpectralSettings::preset_floral_spectral);
                    if idx < sp.gradient.len() {
                        write_gradient_stop_component(&mut sp.gradient[idx], comp, value);
                    } else {
                        sp.gradient = layer.gradient.clone();
                    }
                }
            }
        }
        return;
    }

    if let Some(raw_rest) = trimmed.strip_prefix("dither.") {
        // ENG-01: NEVER insert `dither.*` into generic `layer.params` (except Dither's own `spread_mul` / `bias_add`)!
        if layer.kind != EffectKind::Dither {
            return;
        }
        let rest = raw_rest.strip_prefix("dither.").unwrap_or(raw_rest);
        if let Some(srest) = rest.strip_prefix("spectral.") {
            let dc = layer.dither_config.get_or_insert_with(RenderConfig::default);
            let sp = dc
                .dither
                .spectral
                .get_or_insert_with(SpectralSettings::preset_floral_spectral);
            if let Some(grest) = srest.strip_prefix("gradient.") {
                if let Some((tok, comp)) = parse_gradient_stop_subpath(grest) {
                    let ids = sp.resolved_stop_ids();
                    if let Some(idx) = resolve_gradient_stop_index(&sp.gradient, Some(&ids), tok) {
                        write_gradient_stop_component(&mut sp.gradient[idx], comp, value);
                    }
                }
                return;
            }
            let _ = sp.write_numeric_param(srest, value);
            return;
        }

        let Some(canon_d) = canonical_dither_subpath(rest) else {
            return;
        };
        if canon_d == "spread_mul" {
            layer.params.insert("spread_mul".into(), vf.clamp(0.0, 4.0));
            return;
        }
        if canon_d == "bias_add" {
            layer.params.insert("bias_add".into(), vf.clamp(-0.5, 0.5));
            return;
        }
        let dc = layer.dither_config.get_or_insert_with(RenderConfig::default);
        match canon_d {
            "spread" => dc.dither.spread = vf.clamp(0.0, 4.0),
            "threshold_bias" => dc.dither.threshold_bias = vf.clamp(-0.5, 0.5),
            "phase_turns" => {
                dc.dither.phase_turns = vf;
                dc.dither.phase_override = true;
            }
            "halftone_angle" => dc.dither.halftone_angle = vf.rem_euclid(360.0),
            "halftone_cell" => dc.dither.halftone_cell = vf.clamp(2.0, 64.0),
            "halftone_softness" => dc.dither.halftone_softness = vf.clamp(0.0, 1.0),
            "halftone_dot_gain" => dc.dither.halftone_dot_gain = vf.clamp(-0.5, 0.5),
            "halftone_aspect" => dc.dither.halftone_aspect = vf.clamp(0.25, 4.0),
            "cmyk_gcr" => dc.dither.cmyk_gcr = vf.clamp(0.0, 1.0),
            "cmyk_ink_limit" => dc.dither.cmyk_ink_limit = vf.clamp(0.0, 4.0),
            "cmyk_offset_x" => dc.dither.cmyk_offset_x = vf.clamp(-64.0, 64.0),
            "cmyk_offset_y" => dc.dither.cmyk_offset_y = vf.clamp(-64.0, 64.0),
            "ascii_cell_size" => dc.dither.ascii_cell_size = (vf.round() as i32).clamp(4, 32) as u32,
            "error_strength" => dc.dither.error_strength = vf.clamp(0.0, 2.0),
            "error_limit" => dc.dither.error_limit = vf.clamp(0.2, 4.0),
            "noise_jitter" => dc.dither.noise_jitter = vf.clamp(0.0, 0.5),
            "alpha_clip" => dc.dither.alpha_clip = vf.clamp(0.0, 1.0),
            "temporal_stability" => dc.dither.temporal_stability = vf.clamp(0.0, 0.8),
            "riemersma_queue" => dc.dither.riemersma_queue = (vf.round() as i32).clamp(2, 128) as u32,
            "riemersma_ratio" => dc.dither.riemersma_ratio = vf.clamp(0.01, 0.99),
            "pattern_scale" => dc.dither.pattern_scale = (vf.round() as i32).clamp(1, 8) as u32,
            "pattern_offset_x" => dc.dither.pattern_offset_x = vf.round() as i32,
            "pattern_offset_y" => dc.dither.pattern_offset_y = vf.round() as i32,
            "adjust.pixel_scale" => dc.adjust.pixel_scale = (vf.round() as i32).clamp(1, 16) as u32,
            "adjust.exposure" => dc.adjust.exposure = vf.clamp(-4.0, 4.0),
            "adjust.brightness" => dc.adjust.brightness = vf.clamp(-1.0, 1.0),
            "adjust.contrast" => dc.adjust.contrast = vf.clamp(-1.0, 1.0),
            "adjust.gamma" => dc.adjust.gamma = vf.clamp(0.2, 3.0),
            "adjust.highlights" => dc.adjust.highlights = vf.clamp(-1.0, 1.0),
            "adjust.shadows" => dc.adjust.shadows = vf.clamp(-1.0, 1.0),
            "adjust.saturation" => dc.adjust.saturation = vf.clamp(-1.0, 2.0),
            "adjust.hue_shift" => dc.adjust.hue_shift = ((vf + 180.0).rem_euclid(360.0)) - 180.0,
            "adjust.temperature" => dc.adjust.temperature = vf.clamp(-1.0, 1.0),
            "adjust.tint" => dc.adjust.tint = vf.clamp(-1.0, 1.0),
            "adjust.sharpen" => dc.adjust.sharpen = vf.clamp(0.0, 2.0),
            "adjust.blur" => dc.adjust.blur = vf.clamp(0.0, 8.0),
            "adjust.sobel_edge_mix" => dc.adjust.sobel_edge_mix = vf.clamp(0.0, 1.0),
            _ => {}
        }
        return;
    }

    // V1-001: Keep BOTH `layer.params` AND `layer.spectral_config` synchronized for ALL 48 Spectral params!
    if layer.kind == EffectKind::SpectralPhosphor {
        if let Some(cid) = normalize_spectral_param_id(no_params) {
            let sp = layer
                .spectral_config
                .get_or_insert_with(|| {
                    let mut base = SpectralSettings::preset_floral_spectral();
                    base.apply_layer_overrides(&layer.params, &layer.string_params);
                    base
                });
            if let Some(stored) = sp.write_numeric_param(cid, value) {
                layer.params.insert(cid.to_string(), stored);
            }
            return;
        }
    }

    // GLT-069 / GLT-071 / GLT-072: Stable-ID AdvancedGlitch parameter addressing
    if layer.kind == EffectKind::AdvancedGlitch {
        if no_params == "master_mix" {
            let clamped = vf.clamp(0.0, 1.0);
            let g = layer.glitch_group.get_or_insert_with(crate::glitch::GlitchGroup::default);
            g.master_mix = clamped;
            layer.params.insert("master_mix".into(), clamped);
            return;
        }
        if no_params == "seed" {
            let s = vf.round().clamp(0.0, 16_777_215.0);
            let g = layer.glitch_group.get_or_insert_with(crate::glitch::GlitchGroup::default);
            g.seed = s as u32;
            layer.params.insert("seed".into(), s);
            return;
        }
        if no_params == "preview_ref_frame" {
            let f = vf.round().clamp(-10000.0, 100000.0);
            let g = layer.glitch_group.get_or_insert_with(crate::glitch::GlitchGroup::default);
            g.preview_ref_frame = f as i64;
            layer.params.insert("preview_ref_frame".into(), f);
            return;
        }
        if let Some(mid) = no_params
            .strip_prefix("macro.")
            .or_else(|| no_params.strip_prefix("macro_"))
        {
            let mid = mid.trim();
            if let Some(ref mut g) = layer.glitch_group {
                if let Some(m) = g.macros.iter_mut().find(|x| x.id == mid) {
                    let clamped = vf.clamp(0.0, 1.0);
                    m.value = clamped;
                    let pk = format!("macro_{mid}");
                    if layer.params.contains_key(&pk) {
                        layer.params.insert(pk, clamped);
                    }
                }
            }
            return;
        }
        if let Some(rest) = no_params.strip_prefix("mod.") {
            if let Some((mod_id, param_id)) = rest.split_once('.') {
                let mod_id = mod_id.trim();
                let pid = param_id.trim();
                if let Some(ref mut g) = layer.glitch_group {
                    if let Some(m) = g.modules.iter_mut().find(|m| m.id == mod_id) {
                        if pid == "seed_offset" {
                            m.seed_offset = vf.round().max(0.0) as u32;
                        } else if m.params.contains_key(pid) {
                            m.params.insert(pid.to_string(), vf);
                        }
                    }
                }
            }
            return;
        }
        if let Some(rest) = no_params.strip_prefix("evt.") {
            if let Some((track_id, field)) = rest.split_once('.') {
                if field.trim() == "peak" {
                    let tid = track_id.trim();
                    if let Some(ref mut g) = layer.glitch_group {
                        if let Some(tr) = g.event_tracks.iter_mut().find(|t| t.id == tid) {
                            tr.default_peak = vf.clamp(0.0, 10.0);
                        }
                    }
                }
            }
            return;
        }
    }

    // Only write known numeric schema parameters — never pollute `layer.params` with unknown keys!
    let kind_str = effect_kind_name(layer.kind);
    let mut valid_param: Option<&crate::registry::ParamSpec> = None;
    for sc in crate::registry::cached_effect_schemas() {
        if sc.kind == kind_str {
            for p in &sc.params {
                if p.id == no_params && matches!(p.kind.as_str(), "float" | "int") {
                    valid_param = Some(p);
                    break;
                }
            }
            break;
        }
    }
    let Some(pspec) = valid_param else {
        return;
    };

    let final_v = if no_params == "hue_shift" {
        ((vf + 180.0).rem_euclid(360.0)) - 180.0
    } else if pspec.kind == "int" {
        vf.round().clamp(pspec.hard_min, pspec.hard_max)
    } else {
        vf
    };
    layer.params.insert(no_params.to_string(), final_v);
}

#[inline]
fn is_periodic_wave_dither_algo(algo: Algorithm) -> bool {
    matches!(
        algo,
        Algorithm::RuttEtraScanline
            | Algorithm::FmAmWaveform
            | Algorithm::ModulationWave
            | Algorithm::LineEngraving
    )
}

#[inline]
fn is_pattern_origin_dither_algo(algo: Algorithm) -> bool {
    algo.info().supports_pattern
        || matches!(algo, Algorithm::Patterning2x2 | Algorithm::Patterning3x3)
}

#[inline]
fn is_halftone_param_dither_algo(algo: Algorithm) -> bool {
    algo.info().supports_halftone
        || matches!(
            algo,
            Algorithm::ModulationWave
                | Algorithm::RuttEtraScanline
                | Algorithm::ChromaLumaDelay
                | Algorithm::FmAmWaveform
                | Algorithm::LineEngraving
                | Algorithm::VoronoiStipple
                | Algorithm::PixelSort
                | Algorithm::JpegDctBlocks
                | Algorithm::BitPlaneXor
                | Algorithm::ReactionDiffusion
                | Algorithm::DatamoshSmear
                | Algorithm::SlitScanTime
        )
}

/// Strictly validate that `path` is a real numeric animatable property on `layer`
/// (rejecting unknown, non-numeric, or algorithm-incompatible paths — V1-001 / V1-002 / V1-003).
/// Returns `(base_value, min_opt, max_opt)` when valid.
pub fn validate_channel_path_for_layer(
    layer: &EffectLayer,
    path: &str,
) -> Result<(f64, Option<f64>, Option<f64>), String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("Animation channel path cannot be empty".into());
    }
    if trimmed == "opacity" || trimmed == "params.opacity" {
        return Ok((layer.opacity as f64, Some(0.0), Some(1.0)));
    }
    if let Some(rest) = trimmed.strip_prefix("mask.") {
        return match rest.trim() {
            "cx" | "cy" | "low" | "high" | "feather" => {
                Ok((read_layer_param_path(layer, trimmed).unwrap_or(0.5), Some(0.0), Some(1.0)))
            }
            "rx" | "ry" => {
                Ok((read_layer_param_path(layer, trimmed).unwrap_or(0.35), Some(0.01), Some(1.0)))
            }
            _ => Err(format!("Unknown mask animation path '{path}'")),
        };
    }

    let no_params = trimmed.strip_prefix("params.").unwrap_or(trimmed);
    if let Some(grest) = no_params.strip_prefix("gradient.") {
        if layer.gradient.is_empty() {
            return Err(format!(
                "Effect '{}' ({:?}) has no editable gradient stops for '{}'",
                layer.name, layer.kind, path
            ));
        }
        let Some((tok, comp)) = parse_gradient_stop_subpath(grest) else {
            return Err(format!(
                "Invalid gradient stop path '{}' (expected gradient.<idx_or_id>.position|r|g|b)",
                path
            ));
        };
        let stop_ids = layer.spectral_config.as_ref().map(|s| s.resolved_stop_ids());
        let Some(idx) = resolve_gradient_stop_index(&layer.gradient, stop_ids.as_deref(), tok) else {
            return Err(format!(
                "Gradient stop '{}' out of range (layer has {} stop(s))",
                tok,
                layer.gradient.len()
            ));
        };
        let (v, lo, hi) = read_gradient_stop_component(&layer.gradient[idx], comp)
            .ok_or_else(|| format!("Invalid gradient component '{comp}'"))?;
        return Ok((v, Some(lo), Some(hi)));
    }

    if let Some(raw_rest) = trimmed.strip_prefix("dither.") {
        if layer.kind != EffectKind::Dither {
            return Err(format!(
                "Path '{}' is only valid on Dither Engine effects (got {:?})",
                path, layer.kind
            ));
        }
        let rest = raw_rest.strip_prefix("dither.").unwrap_or(raw_rest);
        let algo = layer
            .dither_config
            .as_ref()
            .map(|dc| dc.dither.algorithm)
            .unwrap_or(Algorithm::KritaBlueNoise64);
        let ainfo = algo.info();

        if let Some(srest) = rest.strip_prefix("spectral.") {
            if algo != Algorithm::SpectralPhosphor {
                return Err(format!(
                    "Path '{}' requires Dither algorithm SpectralPhosphor (current algorithm: {:?})",
                    path, algo
                ));
            }
            let default_sp = SpectralSettings::preset_floral_spectral();
            let sp = layer
                .dither_config
                .as_ref()
                .and_then(|dc| dc.dither.spectral.as_ref())
                .unwrap_or(&default_sp);
            if let Some(grest) = srest.strip_prefix("gradient.") {
                let Some((tok, comp)) = parse_gradient_stop_subpath(grest) else {
                    return Err(format!(
                        "Invalid nested spectral gradient path '{}'",
                        path
                    ));
                };
                let ids = sp.resolved_stop_ids();
                let Some(idx) = resolve_gradient_stop_index(&sp.gradient, Some(&ids), tok) else {
                    return Err(format!(
                        "Spectral gradient stop '{}' out of range ({} stops)",
                        tok,
                        sp.gradient.len()
                    ));
                };
                let (v, lo, hi) = read_gradient_stop_component(&sp.gradient[idx], comp)
                    .ok_or_else(|| format!("Invalid gradient component '{comp}'"))?;
                return Ok((v, Some(lo), Some(hi)));
            }
            if let Some((base, lo, hi)) = sp.read_numeric_param(srest) {
                return Ok((base, Some(lo), Some(hi)));
            }
            return Err(format!("Unknown Dither/Spectral animation path '{path}'"));
        }

        let Some(canon_d) = canonical_dither_subpath(rest) else {
            return Err(format!("Unknown Dither animation path '{path}'"));
        };

        // V1-003 & V1-002: Strict algorithm-aware validation for Dither parameters!
        match canon_d {
            "phase_turns" => {
                if !is_periodic_wave_dither_algo(algo) {
                    return Err(format!(
                        "Path '{}' is only supported on periodic carrier/scanline algorithms (RuttEtraScanline, FmAmWaveform, ModulationWave, LineEngraving); current algorithm is {:?}",
                        path, algo
                    ));
                }
            }
            "spread" | "spread_mul" => {
                if !ainfo.uses_spread {
                    return Err(format!(
                        "Path '{}' is not consumed by Dither algorithm {:?}",
                        path, algo
                    ));
                }
            }
            "threshold_bias" | "noise_jitter" => {
                if matches!(algo, Algorithm::Bypass | Algorithm::SpectralPhosphor) {
                    return Err(format!(
                        "Path '{}' is not consumed by Dither algorithm {:?}",
                        path, algo
                    ));
                }
            }
            "alpha_clip" => {
                if !ainfo.supports_alpha_mode {
                    return Err(format!(
                        "Path '{}' is not supported on Dither algorithm {:?}",
                        path, algo
                    ));
                }
            }
            "error_strength" | "error_limit" => {
                if !ainfo.supports_error_strength {
                    return Err(format!(
                        "Path '{}' requires an error-diffusion algorithm (current algorithm: {:?})",
                        path, algo
                    ));
                }
            }
            "pattern_scale" | "pattern_offset_x" | "pattern_offset_y" => {
                if !is_pattern_origin_dither_algo(algo) {
                    return Err(format!(
                        "Path '{}' requires a periodic ordered/pattern matrix algorithm (current algorithm: {:?})",
                        path, algo
                    ));
                }
            }
            "temporal_stability" => {
                if !ainfo.supports_temporal {
                    return Err(format!(
                        "Path '{}' requires a temporal-dither algorithm (current algorithm: {:?})",
                        path, algo
                    ));
                }
            }
            "riemersma_queue" | "riemersma_ratio" => {
                if !ainfo.supports_riemersma {
                    return Err(format!(
                        "Path '{}' requires Dither algorithm RiemersmaHilbert (current algorithm: {:?})",
                        path, algo
                    ));
                }
            }
            "halftone_softness" | "halftone_dot_gain" | "halftone_aspect" => {
                if !ainfo.supports_halftone {
                    return Err(format!(
                        "Path '{}' requires a Halftone algorithm (HalftoneDot or CmykHalftone; current: {:?})",
                        path, algo
                    ));
                }
            }
            "halftone_cell" | "halftone_angle" => {
                if !is_halftone_param_dither_algo(algo) {
                    return Err(format!(
                        "Path '{}' is not supported on Dither algorithm {:?}",
                        path, algo
                    ));
                }
            }
            "cmyk_gcr" | "cmyk_ink_limit" | "cmyk_offset_x" | "cmyk_offset_y" => {
                if !ainfo.supports_cmyk {
                    return Err(format!(
                        "Path '{}' requires Dither algorithm CmykHalftone (current algorithm: {:?})",
                        path, algo
                    ));
                }
            }
            "ascii_cell_size" => {
                if !ainfo.supports_ascii {
                    return Err(format!(
                        "Path '{}' requires Dither algorithm AsciiMosaic (current algorithm: {:?})",
                        path, algo
                    ));
                }
            }
            _ => {}
        }

        let bounds: (Option<f64>, Option<f64>) = match canon_d {
            "spread" | "spread_mul" => (Some(0.0), Some(4.0)),
            "threshold_bias" | "bias_add" | "halftone_dot_gain" => (Some(-0.5), Some(0.5)),
            "phase_turns" => (None, None),
            "halftone_angle" => (Some(0.0), Some(360.0)),
            "halftone_cell" => (Some(2.0), Some(64.0)),
            "halftone_softness" | "cmyk_gcr" | "alpha_clip" | "adjust.sobel_edge_mix" => {
                (Some(0.0), Some(1.0))
            }
            "halftone_aspect" => (Some(0.25), Some(4.0)),
            "cmyk_ink_limit" => (Some(0.0), Some(4.0)),
            "cmyk_offset_x" | "cmyk_offset_y" => (Some(-64.0), Some(64.0)),
            "ascii_cell_size" => (Some(4.0), Some(32.0)),
            "error_strength" | "adjust.sharpen" => (Some(0.0), Some(2.0)),
            "error_limit" => (Some(0.2), Some(4.0)),
            "noise_jitter" => (Some(0.0), Some(0.5)),
            "temporal_stability" => (Some(0.0), Some(0.8)),
            "riemersma_queue" => (Some(2.0), Some(128.0)),
            "riemersma_ratio" => (Some(0.01), Some(0.99)),
            "pattern_scale" => (Some(1.0), Some(8.0)),
            "pattern_offset_x" | "pattern_offset_y" => (None, None),
            "adjust.pixel_scale" => (Some(1.0), Some(16.0)),
            "adjust.exposure" => (Some(-4.0), Some(4.0)),
            "adjust.brightness"
            | "adjust.contrast"
            | "adjust.highlights"
            | "adjust.shadows"
            | "adjust.temperature"
            | "adjust.tint" => (Some(-1.0), Some(1.0)),
            "adjust.gamma" => (Some(0.2), Some(3.0)),
            "adjust.saturation" => (Some(-1.0), Some(2.0)),
            "adjust.hue_shift" => (Some(-180.0), Some(180.0)),
            "adjust.blur" => (Some(0.0), Some(8.0)),
            _ => (None, None),
        };

        if let Some(base) = read_layer_param_path(layer, trimmed) {
            return Ok((base, bounds.0, bounds.1));
        }
        return Err(format!("Unknown Dither animation path '{path}'"));
    }

    if layer.kind == EffectKind::SpectralPhosphor {
        if let Some(cid) = normalize_spectral_param_id(no_params) {
            let default_sp = SpectralSettings::preset_floral_spectral();
            let sp = layer.spectral_config.as_ref().unwrap_or(&default_sp);
            if let Some((sp_val, lo, hi)) = sp.read_numeric_param(cid) {
                let base = layer.params.get(cid).copied().map(|v| v as f64).unwrap_or(sp_val);
                return Ok((base, Some(lo), Some(hi)));
            }
        }
    }

    if layer.kind == EffectKind::AdvancedGlitch {
        if no_params == "master_mix" {
            let base = layer
                .glitch_group
                .as_ref()
                .map(|g| g.master_mix as f64)
                .or_else(|| layer.params.get("master_mix").copied().map(|v| v as f64))
                .unwrap_or(1.0);
            return Ok((base, Some(0.0), Some(1.0)));
        }
        if no_params == "seed" {
            let base = layer
                .glitch_group
                .as_ref()
                .map(|g| g.seed as f64)
                .or_else(|| layer.params.get("seed").copied().map(|v| v as f64))
                .unwrap_or(4287.0);
            return Ok((base, Some(0.0), Some(16_777_215.0)));
        }
        if no_params == "preview_ref_frame" {
            let base = layer
                .glitch_group
                .as_ref()
                .map(|g| g.preview_ref_frame as f64)
                .or_else(|| layer.params.get("preview_ref_frame").copied().map(|v| v as f64))
                .unwrap_or(0.0);
            return Ok((base, Some(-1000.0), Some(100_000.0)));
        }
        if let Some(mid) = no_params
            .strip_prefix("macro.")
            .or_else(|| no_params.strip_prefix("macro_"))
        {
            let mid = mid.trim();
            if let Some(ref g) = layer.glitch_group {
                if let Some(m) = g.macros.iter().find(|x| x.id == mid) {
                    return Ok((m.value as f64, Some(0.0), Some(1.0)));
                }
            }
            return Err(format!(
                "Glitch macro '{}' not found on effect '{}'",
                mid, layer.name
            ));
        }
        if let Some(rest) = no_params.strip_prefix("mod.") {
            if let Some((mod_id, param_id)) = rest.split_once('.') {
                let mod_id = mod_id.trim();
                let pid = param_id.trim();
                if let Some(ref g) = layer.glitch_group {
                    if let Some(m) = g.modules.iter().find(|m| m.id == mod_id) {
                        if pid == "seed_offset" {
                            return Ok((m.seed_offset as f64, Some(0.0), Some(65535.0)));
                        }
                        if let Some(&v) = m.params.get(pid) {
                            let bounds: (Option<f64>, Option<f64>) = match pid {
                                "amount"
                                | "coverage"
                                | "clustering"
                                | "progress"
                                | "visibility"
                                | "white_core"
                                | "collapse"
                                | "decay"
                                | "retention"
                                | "variation"
                                | "flip_prob"
                                | "dup_prob"
                                | "fine_dropout"
                                | "coarse_hole_coverage"
                                | "length_frac"
                                | "density"
                                | "correlation"
                                | "anisotropy"
                                | "channel_corr"
                                | "source_attenuation"
                                | "emission_mix"
                                | "source_color_mix"
                                | "mask_depth"
                                | "cluster_prob"
                                | "reveal_progress"
                                | "temp_color_mix"
                                | "center_x"
                                | "center_y"
                                | "pos_x"
                                | "pos_y" => (Some(0.0), Some(1.0)),
                                _ => (None, None),
                            };
                            return Ok((v as f64, bounds.0, bounds.1));
                        }
                        return Err(format!(
                            "Glitch module '{}' has no numeric param '{}'",
                            mod_id, pid
                        ));
                    }
                }
                return Err(format!(
                    "Glitch module '{}' not found on effect '{}'",
                    mod_id, layer.name
                ));
            }
            return Err(format!(
                "Invalid glitch module animation path '{}' (expected mod.<module_id>.<param_id>)",
                path
            ));
        }
        if let Some(rest) = no_params.strip_prefix("evt.") {
            if let Some((track_id, field)) = rest.split_once('.') {
                let tid = track_id.trim();
                if field.trim() == "peak" {
                    if let Some(ref g) = layer.glitch_group {
                        if let Some(tr) = g.event_tracks.iter().find(|t| t.id == tid) {
                            return Ok((tr.default_peak as f64, Some(0.0), Some(4.0)));
                        }
                    }
                    return Err(format!(
                        "Glitch event track '{}' not found on effect '{}'",
                        tid, layer.name
                    ));
                }
            }
            return Err(format!(
                "Invalid glitch event track animation path '{}' (expected evt.<track_id>.peak)",
                path
            ));
        }
    }

    let kind_str = effect_kind_name(layer.kind);
    for sc in crate::registry::cached_effect_schemas() {
        if sc.kind == kind_str {
            for p in &sc.params {
                if p.id == no_params {
                    if matches!(p.kind.as_str(), "float" | "int") {
                        let base = layer
                            .params
                            .get(no_params)
                            .copied()
                            .or(p.default_num)
                            .unwrap_or(0.0) as f64;
                        return Ok((base, Some(p.min as f64), Some(p.max as f64)));
                    }
                    return Err(format!("Property '{no_params}' on {kind_str} is not numeric"));
                }
            }
            break;
        }
    }
    Err(format!(
        "Unknown property '{}' on effect '{}' ({:?})",
        path, layer.name, layer.kind
    ))
}

fn check_channel_numbers_and_bounds(ch: &AnimatedChannel) -> Result<(), String> {
    if let (Some(lo), Some(hi)) = (ch.clamp_min, ch.clamp_max) {
        if !lo.is_finite() || !hi.is_finite() || lo > hi {
            return Err(format!(
                "Invalid channel clamp bounds [{lo}, {hi}] on '{}'",
                ch.path
            ));
        }
    } else {
        if ch.clamp_min.map(|v| !v.is_finite()).unwrap_or(false)
            || ch.clamp_max.map(|v| !v.is_finite()).unwrap_or(false)
        {
            return Err(format!("Non-finite clamp bound on '{}'", ch.path));
        }
    }
    for (i, k) in ch.keys.iter().enumerate() {
        if !k.frame.is_finite()
            || !k.value.is_finite()
            || !k.out_tx.is_finite()
            || !k.out_ty.is_finite()
            || !k.in_tx.is_finite()
            || !k.in_ty.is_finite()
        {
            return Err(format!("Non-finite keyframe #{i} on '{}'", ch.path));
        }
    }
    if let Some(ref drv) = ch.driver {
        match drv {
            MotionDriver::PhaseLoop { period_frames, offset_turns, scale, .. } => {
                if *period_frames == 0 || !offset_turns.is_finite() || !scale.is_finite() {
                    return Err(format!("Invalid PhaseLoop driver parameters on '{}'", ch.path));
                }
            }
            MotionDriver::LinearDrift { velocity_per_sec, offset } => {
                if !velocity_per_sec.is_finite() || !offset.is_finite() {
                    return Err(format!("Non-finite LinearDrift parameters on '{}'", ch.path));
                }
            }
            MotionDriver::Oscillator { period_frames, amplitude, offset, phase_turns, .. } => {
                if *period_frames == 0
                    || !amplitude.is_finite()
                    || !offset.is_finite()
                    || !phase_turns.is_finite()
                {
                    return Err(format!("Invalid Oscillator driver parameters on '{}'", ch.path));
                }
            }
            MotionDriver::PeriodicNoise { period_frames, amplitude, offset, .. } => {
                if *period_frames == 0 || !amplitude.is_finite() || !offset.is_finite() {
                    return Err(format!("Invalid PeriodicNoise parameters on '{}'", ch.path));
                }
            }
            MotionDriver::AudioEnvelope { depth, offset, .. } => {
                if !depth.is_finite() || !offset.is_finite() {
                    return Err(format!("Non-finite AudioEnvelope parameters on '{}'", ch.path));
                }
            }
            MotionDriver::LinkParam { scale, offset, .. } => {
                if !scale.is_finite() || !offset.is_finite() {
                    return Err(format!("Non-finite LinkParam parameters on '{}'", ch.path));
                }
            }
            MotionDriver::Expression { .. } => {}
        }
    }
    for (mi, m) in ch.modifiers.iter().enumerate() {
        if !m.influence.is_finite() {
            return Err(format!(
                "Non-finite modifier influence on '{}' (modifier #{mi})",
                ch.path
            ));
        }
        if let (Some(rs), Some(re)) = (m.restrict_start, m.restrict_end) {
            if !rs.is_finite() || !re.is_finite() || rs > re {
                return Err(format!(
                    "Invalid modifier restrict range [{rs}, {re}] on '{}'",
                    ch.path
                ));
            }
        } else if m.restrict_start.map(|v| !v.is_finite()).unwrap_or(false)
            || m.restrict_end.map(|v| !v.is_finite()).unwrap_or(false)
        {
            return Err(format!("Non-finite modifier restrict bound on '{}'", ch.path));
        }
        match &m.kind {
            FCurveModifierKind::Generator { c0, c1, c2, .. } => {
                if !c0.is_finite() || !c1.is_finite() || !c2.is_finite() {
                    return Err(format!("Non-finite Generator coefficients on '{}'", ch.path));
                }
            }
            FCurveModifierKind::Function { amplitude, period_frames, phase_turns, offset, .. } => {
                if *period_frames == 0
                    || !amplitude.is_finite()
                    || !phase_turns.is_finite()
                    || !offset.is_finite()
                {
                    return Err(format!("Invalid Function modifier parameters on '{}'", ch.path));
                }
            }
            FCurveModifierKind::Noise { scale_frames, strength, offset, periodic, period_frames, .. } => {
                if !scale_frames.is_finite()
                    || !strength.is_finite()
                    || !offset.is_finite()
                    || (*periodic && *period_frames == 0)
                {
                    return Err(format!("Invalid Noise modifier parameters on '{}'", ch.path));
                }
            }
            FCurveModifierKind::Envelope { reference, min_val, max_val } => {
                if !reference.is_finite() || !min_val.is_finite() || !max_val.is_finite() {
                    return Err(format!("Non-finite Envelope modifier parameters on '{}'", ch.path));
                }
            }
            FCurveModifierKind::Limits { use_min, min_val, use_max, max_val } => {
                if !min_val.is_finite()
                    || !max_val.is_finite()
                    || (*use_min && *use_max && min_val > max_val)
                {
                    return Err(format!("Invalid Limits modifier bounds on '{}'", ch.path));
                }
            }
            FCurveModifierKind::Stepped { step_frames, offset_frames, start_frame, end_frame } => {
                if !step_frames.is_finite()
                    || *step_frames <= 0.0
                    || !offset_frames.is_finite()
                    || start_frame.map(|v| !v.is_finite()).unwrap_or(false)
                    || end_frame.map(|v| !v.is_finite()).unwrap_or(false)
                {
                    return Err(format!("Invalid Stepped modifier parameters on '{}'", ch.path));
                }
                if let (Some(s), Some(e)) = (*start_frame, *end_frame) {
                    if s > e {
                        return Err(format!(
                            "Invalid Stepped modifier range [{s}, {e}] on '{}'",
                            ch.path
                        ));
                    }
                }
            }
            FCurveModifierKind::Cycles { .. } | FCurveModifierKind::Expression { .. } => {}
        }
    }
    Ok(())
}

/// Collect `(raw_var_name, normalized_canon_path)` dependencies referenced by a channel's expressions / same-layer links.
fn collect_channel_same_layer_deps(
    layer: &EffectLayer,
    ch: &AnimatedChannel,
) -> Result<Vec<(String, String)>, String> {
    let mut deps = Vec::new();
    if let Some(ref drv) = ch.driver {
        match drv {
            MotionDriver::Expression { source, .. } => {
                for raw in extract_expr_var_refs(source)? {
                    let canon = normalize_channel_path_for_layer(layer, &raw);
                    deps.push((raw, canon));
                }
            }
            MotionDriver::LinkParam { source_layer_id, source_param, .. }
                if *source_layer_id == layer.id || *source_layer_id == 0 =>
            {
                let canon = normalize_channel_path_for_layer(layer, source_param);
                deps.push((source_param.clone(), canon));
            }
            _ => {}
        }
    }
    for m in &ch.modifiers {
        if let FCurveModifierKind::Expression { ref source, .. } = m.kind {
            for raw in extract_expr_var_refs(source)? {
                let canon = normalize_channel_path_for_layer(layer, &raw);
                deps.push((raw, canon));
            }
        }
    }
    Ok(deps)
}

fn validate_channel_expressions_for_layer(
    layer: &EffectLayer,
    ch: &AnimatedChannel,
    base: f64,
) -> Result<(), String> {
    let deps = collect_channel_same_layer_deps(layer, ch)?;
    let mut probe_vars = HashMap::new();
    for (raw, canon) in &deps {
        let (dep_base, _, _) = validate_channel_path_for_layer(layer, canon)
            .map_err(|_| format!("Unknown expression variable '{raw}' in channel '{}'", ch.path))?;
        probe_vars.insert(raw.clone(), dep_base);
        probe_vars.insert(canon.clone(), dep_base);
    }

    let check_src = |src: &str, period_frames: u32| -> Result<(), String> {
        let pf = period_frames.max(1) as f64;
        for sample_f in [0.0, 1.0, pf * 0.5] {
            let env = ExprEnv {
                time: sample_f / 30.0,
                local_time: sample_f / 30.0,
                frame: sample_f,
                period: pf / 30.0,
                loop_t: sample_f.rem_euclid(pf) / pf,
                base,
                seed: layer.id ^ 42,
            };
            eval_sandboxed_expression_with_vars(src, env, None, Some(&probe_vars))?;
        }
        Ok(())
    };

    if let Some(MotionDriver::Expression { ref source, period_frames }) = ch.driver {
        check_src(source, period_frames)?;
    }
    for m in &ch.modifiers {
        if let FCurveModifierKind::Expression { ref source, period_frames, .. } = m.kind {
            check_src(source, period_frames)?;
        }
    }
    Ok(())
}

/// Topologically sort active channel indices on `layer` so dependencies evaluate before dependents,
/// returning `Err(cycle_msg)` if a dependency cycle exists among same-layer channels!
fn topological_channel_order(
    layer: &EffectLayer,
    channels: &[AnimatedChannel],
) -> Result<Vec<usize>, (usize, String)> {
    let mut path_to_idx: HashMap<String, usize> = HashMap::new();
    for (i, ch) in channels.iter().enumerate() {
        if ch.enabled && ch.orphan_reason.is_none() && !ch.path.is_empty() {
            path_to_idx.insert(normalize_channel_path_for_layer(layer, &ch.path), i);
        }
    }

    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); channels.len()];
    for (i, ch) in channels.iter().enumerate() {
        if !ch.enabled || ch.orphan_reason.is_some() {
            continue;
        }
        if let Ok(deps) = collect_channel_same_layer_deps(layer, ch) {
            for (_, canon_dep) in deps {
                if let Some(&dep_idx) = path_to_idx.get(&canon_dep) {
                    if dep_idx == i {
                        return Err((
                            i,
                            format!(
                                "Self-referential cycle in animation channel '{}'",
                                ch.path
                            ),
                        ));
                    }
                    if !adj[i].contains(&dep_idx) {
                        adj[i].push(dep_idx);
                    }
                }
            }
        }
    }

    // 0 = unvisited, 1 = visiting, 2 = visited
    let mut state = vec![0u8; channels.len()];
    let mut order = Vec::with_capacity(channels.len());

    fn dfs(
        u: usize,
        adj: &[Vec<usize>],
        channels: &[AnimatedChannel],
        state: &mut [u8],
        order: &mut Vec<usize>,
    ) -> Result<(), (usize, String)> {
        state[u] = 1;
        for &dep in &adj[u] {
            if state[dep] == 1 {
                return Err((
                    u,
                    format!(
                        "Cyclic animation channel dependency detected between '{}' and '{}'",
                        channels[u].path, channels[dep].path
                    ),
                ));
            }
            if state[dep] == 0 {
                dfs(dep, adj, channels, state, order)?;
            }
        }
        state[u] = 2;
        order.push(u);
        Ok(())
    }

    for i in 0..channels.len() {
        if channels[i].enabled && channels[i].orphan_reason.is_none() && state[i] == 0 {
            dfs(i, &adj, channels, &mut state, &mut order)?;
        }
    }
    Ok(order)
}

/// Normalize aliases, deduplicate canonical paths (keeping the latest), validate path compatibility,
/// finite numbers/bounds, expressions, and dependency cycles on `layer` (ENG-01 / ENG-T04).
/// - When `strict_reject == true` (live edit): returns `Err(...)` without mutating `layer` on any error!
/// - When `strict_reject == false` (load/migration/mode switch): marks incompatible channels with
///   `orphan_reason = Some(...)` (preserved without evaluation), and clears `orphan_reason` when
///   algorithm/mode switches back and makes the path valid again!
pub fn validate_and_normalize_channels_for_layer(
    layer: &mut EffectLayer,
    strict_reject: bool,
) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();
    let mut normalized: Vec<AnimatedChannel> = layer.animated_channels.clone();
    for ch in &mut normalized {
        let canon = normalize_channel_path_for_layer(layer, &ch.path);
        if canon != ch.path {
            ch.path = canon;
        }
    }

    // Deduplicate channels targeting the same canonical path, keeping the LATEST occurrence!
    let mut seen_canon = HashSet::with_capacity(normalized.len());
    let mut deduped_rev = Vec::with_capacity(normalized.len());
    for ch in normalized.into_iter().rev() {
        if seen_canon.insert(ch.path.clone()) {
            deduped_rev.push(ch);
        } else {
            warnings.push(format!(
                "Deduplicated alias animation channel '{}' on '{}'",
                ch.path, layer.name
            ));
        }
    }
    deduped_rev.reverse();
    let mut candidate = deduped_rev;

    for ch in &mut candidate {
        if let Err(num_err) = check_channel_numbers_and_bounds(ch) {
            if strict_reject {
                return Err(num_err);
            }
            ch.orphan_reason = Some(num_err.clone());
            warnings.push(format!("Disabled invalid channel '{}': {}", ch.path, num_err));
            continue;
        }
        for m in &mut ch.modifiers {
            m.influence = m.influence.clamp(0.0, 1.0);
        }

        match validate_channel_path_for_layer(layer, &ch.path) {
            Ok((base, _, _)) => {
                if let Err(expr_err) = validate_channel_expressions_for_layer(layer, ch, base) {
                    if strict_reject {
                        return Err(expr_err);
                    }
                    ch.orphan_reason = Some(expr_err.clone());
                    warnings.push(format!(
                        "Orphaned channel '{}' due to expression error: {}",
                        ch.path, expr_err
                    ));
                } else {
                    // Clear `orphan_reason` when algorithm/mode switches back and makes path valid again!
                    ch.orphan_reason = None;
                }
            }
            Err(path_err) => {
                if strict_reject {
                    return Err(path_err);
                }
                ch.orphan_reason = Some(path_err.clone());
                warnings.push(format!("Orphaned channel '{}': {}", ch.path, path_err));
            }
        }
    }

    // Detect and reject/orphan dependency cycles across active same-layer channels
    loop {
        match topological_channel_order(layer, &candidate) {
            Ok(_) => break,
            Err((bad_idx, cyc_err)) => {
                if strict_reject {
                    return Err(cyc_err);
                }
                candidate[bad_idx].orphan_reason = Some(cyc_err.clone());
                warnings.push(cyc_err);
            }
        }
    }

    layer.animated_channels = candidate;
    Ok(warnings)
}

/// Return canonical paths of all currently active, valid, non-orphan `AnimatedChannel`s on `layer`.
pub fn active_channel_paths_for_layer(layer: &EffectLayer) -> HashSet<String> {
    let mut set = HashSet::new();
    for ch in &layer.animated_channels {
        if ch.enabled && ch.orphan_reason.is_none() && !ch.path.trim().is_empty() {
            let canon = normalize_channel_path_for_layer(layer, &ch.path);
            if validate_channel_path_for_layer(layer, &canon).is_ok() {
                set.insert(canon);
            }
        }
    }
    set
}

/// Returns `true` if `layer.animated_channels` has an active, valid channel owning `path`
/// (used to skip legacy `keyframes` / `ProceduralDriver` so properties are NEVER double-animated — ENG-03).
pub fn layer_has_active_channel(layer: &EffectLayer, path: &str) -> bool {
    let canon = normalize_channel_path_for_layer(layer, path);
    active_channel_paths_for_layer(layer).contains(&canon)
}

/// Apply all valid, non-orphan `AnimatedChannel`s on `layer` in topological dependency order using `ctx`,
/// enforcing explicit precedence over legacy `layer.keyframes` on the evaluated layer clone (ENG-01 / ENG-03 / V1-007).
pub fn apply_channels_to_layer_ctx(
    layer: &mut EffectLayer,
    ctx: &AnimationEvalContext<'_>,
    mut resolved_out: Option<&mut HashMap<String, f64>>,
) {
    if layer.animated_channels.is_empty() {
        return;
    }

    // Deduplicate alias collisions keeping the latest active channel
    let mut channels = layer.animated_channels.clone();
    let mut last_idx_for_canon: HashMap<String, usize> = HashMap::new();
    for (i, ch) in channels.iter().enumerate() {
        if ch.enabled && ch.orphan_reason.is_none() && !ch.path.trim().is_empty() {
            let canon = normalize_channel_path_for_layer(layer, &ch.path);
            last_idx_for_canon.insert(canon, i);
        }
    }
    for (i, ch) in channels.iter_mut().enumerate() {
        if ch.enabled && ch.orphan_reason.is_none() {
            let canon = normalize_channel_path_for_layer(layer, &ch.path);
            if last_idx_for_canon.get(&canon).copied() != Some(i) {
                ch.enabled = false;
            }
        }
    }

    let eval_order: Vec<usize> = match topological_channel_order(layer, &channels) {
        Ok(ord) => ord,
        Err(_) => (0..channels.len())
            .filter(|&i| channels[i].enabled && channels[i].orphan_reason.is_none())
            .collect(),
    };

    let mut local_vars: HashMap<String, f64> = ctx.prior_values.clone();
    let mut applied_canon_paths: HashSet<String> = HashSet::new();

    for idx in eval_order {
        let ch = &channels[idx];
        if !ch.enabled || ch.orphan_reason.is_some() || ch.path.trim().is_empty() {
            continue;
        }
        let canon_path = normalize_channel_path_for_layer(layer, &ch.path);
        // ENG-01: NEVER evaluate or write unknown/incompatible paths, NEVER fallback to 0.0!
        let Ok((base, _, _)) = validate_channel_path_for_layer(layer, &canon_path) else {
            continue;
        };

        // Populate any non-animated same-layer static parameter dependencies into `local_vars`
        if let Ok(deps) = collect_channel_same_layer_deps(layer, ch) {
            for (raw_dep, canon_dep) in deps {
                if !local_vars.contains_key(&canon_dep) {
                    if let Some(static_v) = read_layer_param_path(layer, &canon_dep) {
                        local_vars.insert(canon_dep, static_v);
                        local_vars.entry(raw_dep).or_insert(static_v);
                    }
                } else if let Some(&v) = local_vars.get(&canon_dep) {
                    local_vars.entry(raw_dep).or_insert(v);
                }
            }
        }

        let ch_ctx = AnimationEvalContext {
            sequence_frame: ctx.sequence_frame,
            clip_local_frame: ctx.clip_local_frame,
            source_frame: ctx.source_frame,
            comp_local_frame: ctx.comp_local_frame,
            loop_start_frame: ctx.loop_start_frame,
            loop_period_frames: ctx.loop_period_frames,
            fps: ctx.fps,
            seed: ctx.seed ^ layer.id,
            audio: ctx.audio,
            prior_values: &local_vars,
        };
        let evaluated_raw = eval_channel_ctx(ch, base, &ch_ctx);
        write_layer_param_path(layer, &canon_path, evaluated_raw);
        let stored_val = read_layer_param_path(layer, &canon_path).unwrap_or(evaluated_raw);

        local_vars.insert(canon_path.clone(), stored_val);
        local_vars.insert(ch.path.clone(), stored_val);
        local_vars.insert(format!("{}:{canon_path}", layer.id), stored_val);
        local_vars.insert(format!("{}:{}", layer.id, ch.path), stored_val);
        if let Some(ref mut out) = resolved_out {
            out.insert(canon_path.clone(), stored_val);
            out.insert(format!("{}:{canon_path}", layer.id), stored_val);
        }
        applied_canon_paths.insert(canon_path);
    }

    // ENG-03: Explicit precedence — strip legacy `keyframes` tracks overridden by active `animated_channels`
    // on this evaluated layer clone so `eval_opacity` / `evaluated_params` NEVER double-animate!
    if !applied_canon_paths.is_empty() && !layer.keyframes.is_empty() {
        let mut legacy_to_drop = Vec::new();
        for (i, tr) in layer.keyframes.iter().enumerate() {
            let tr_canon = normalize_channel_path_for_layer(layer, &tr.param);
            if applied_canon_paths.contains(&tr_canon) {
                legacy_to_drop.push(i);
            }
        }
        for i in legacy_to_drop.into_iter().rev() {
            layer.keyframes.remove(i);
        }
    }
}

/// Backward-compatible wrapper around `apply_channels_to_layer_ctx`.
pub fn apply_channels_to_layer(
    layer: &mut EffectLayer,
    frame: u32,
    fps: f64,
    seed: u64,
    audio_frame: Option<AudioAnalysisFrame>,
    resolved_cache: &mut HashMap<(u64, String), f64>,
) {
    if layer.animated_channels.is_empty() {
        return;
    }
    let mut prior = HashMap::with_capacity(resolved_cache.len() * 2);
    for ((lid, k), &v) in resolved_cache.iter() {
        prior.insert(format!("{lid}:{k}"), v);
        prior.entry(k.clone()).or_insert(v);
    }
    let ctx = AnimationEvalContext {
        sequence_frame: frame as f64,
        clip_local_frame: None,
        source_frame: None,
        comp_local_frame: None,
        loop_start_frame: 0,
        loop_period_frames: None,
        fps,
        seed,
        audio: audio_frame,
        prior_values: &prior,
    };
    let mut out_map = HashMap::new();
    apply_channels_to_layer_ctx(layer, &ctx, Some(&mut out_map));
    for (k, v) in out_map {
        if !k.contains(':') {
            resolved_cache.insert((layer.id, k), v);
        }
    }
}

/// Return the wrap period for modular/angular properties so Speed Graph derivatives unwrap cleanly across seams!
pub fn property_wrap_period(layer: &EffectLayer, path: &str) -> Option<f64> {
    let canon = normalize_channel_path_for_layer(layer, path);
    match canon.as_str() {
        "phase_turns" | "dither.phase_turns" => Some(1.0),
        "phase_offset_rad"
        | "fine_phase_offset_rad"
        | "dither.spectral.phase_offset_rad"
        | "dither.spectral.fine_phase_offset_rad"
        | "phase" => Some(TAU),
        "angle_deg"
        | "angle"
        | "hue_shift"
        | "hue_rot_deg"
        | "rotation_deg"
        | "dither.halftone_angle"
        | "dither.adjust.hue_shift"
        | "dither.spectral.angle_deg" => Some(360.0),
        _ => {
            for ch in &layer.animated_channels {
                if ch.enabled
                    && ch.orphan_reason.is_none()
                    && normalize_channel_path_for_layer(layer, &ch.path) == canon
                {
                    if let Some(MotionDriver::PhaseLoop { scale, wrap: true, .. }) = ch.driver {
                        let s = scale.abs();
                        if s > 1e-6 {
                            return Some(s);
                        }
                    }
                }
            }
            None
        }
    }
}

/// Sample a property's authoritative curve (`base`, `evaluated`, `domain_frame`, and unwrapped `derivative`)
/// across `sample_frames` using custom per-sample `AnimationEvalContext` builder (V1-005).
pub fn sample_layer_channel_curve_with<'a, F>(
    layer: &EffectLayer,
    path: &str,
    sample_frames: &[f64],
    mut make_ctx: F,
) -> Result<Vec<CurveSamplePoint>, String>
where
    F: FnMut(f64) -> AnimationEvalContext<'a>,
{
    let canon = normalize_channel_path_for_layer(layer, path);
    let (base, _, _) = validate_channel_path_for_layer(layer, &canon)?;
    let wrap_p = property_wrap_period(layer, &canon);

    let active_ch = layer
        .animated_channels
        .iter()
        .rev()
        .find(|c| {
            c.enabled
                && c.orphan_reason.is_none()
                && normalize_channel_path_for_layer(layer, &c.path) == canon
        })
        .cloned();

    let Some(ch) = active_ch else {
        let mut pts = Vec::with_capacity(sample_frames.len());
        for &f in sample_frames {
            let c = make_ctx(f);
            pts.push(CurveSamplePoint {
                frame: f,
                domain_frame: c.sequence_frame,
                base,
                evaluated: base,
                derivative: 0.0,
            });
        }
        return Ok(pts);
    };

    let eval_at = |seq_f: f64, make: &mut F| -> (f64, f64) {
        let c = make(seq_f);
        let dom_f = c.frame_for_domain(ch.domain);
        let mut scratch = layer.clone();
        apply_channels_to_layer_ctx(&mut scratch, &c, None);
        let val = read_layer_param_path(&scratch, &canon).unwrap_or(base);
        (dom_f, val)
    };

    let eps = 1e-2;
    let mut out = Vec::with_capacity(sample_frames.len());
    for &f in sample_frames {
        let (dom_f, ev) = eval_at(f, &mut make_ctx);
        let (_, v_prev) = eval_at(f - eps, &mut make_ctx);
        let (_, v_next) = eval_at(f + eps, &mut make_ctx);
        let dv = if let Some(p) = wrap_p {
            (v_next - v_prev + 0.5 * p).rem_euclid(p) - 0.5 * p
        } else {
            v_next - v_prev
        };
        out.push(CurveSamplePoint {
            frame: f,
            domain_frame: dom_f,
            base,
            evaluated: ev,
            derivative: dv / (2.0 * eps),
        });
    }
    Ok(out)
}

/// Authoritative batch curve sampler shifting `base_ctx` domain coordinates across `sample_frames` (V1-005).
pub fn sample_layer_channel_curve(
    layer: &EffectLayer,
    path: &str,
    sample_frames: &[f64],
    base_ctx: &AnimationEvalContext<'_>,
) -> Result<Vec<CurveSamplePoint>, String> {
    let ref_seq = base_ctx.sequence_frame;
    sample_layer_channel_curve_with(layer, path, sample_frames, |seq_f| {
        let delta = seq_f - ref_seq;
        AnimationEvalContext {
            sequence_frame: seq_f,
            clip_local_frame: base_ctx.clip_local_frame.map(|c0| c0 + delta),
            source_frame: base_ctx.source_frame.map(|s0| s0 + delta),
            comp_local_frame: base_ctx.comp_local_frame.map(|m0| m0 + delta),
            loop_start_frame: base_ctx.loop_start_frame,
            loop_period_frames: base_ctx.loop_period_frames,
            fps: base_ctx.fps,
            seed: base_ctx.seed,
            audio: base_ctx.audio,
            prior_values: base_ctx.prior_values,
        }
    })
}

// ---------------------------------------------------------------------------
// 6. Algorithm-Aware Seamless Motion Recipes (V1-003 & ENG-02 / ENG-T05)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MotionPresetSpec {
    pub id: String,
    pub name: String,
    pub description: String,
    pub target_kinds: Vec<String>,
    /// When `layer.kind == EffectKind::Dither`, non-empty `target_algorithms` restricts
    /// recipe compatibility strictly to these algorithms (rejecting all incompatible algorithms!).
    #[serde(default)]
    pub target_algorithms: Vec<Algorithm>,
    /// Required channel groups (`"path_a|path_b"` means at least one variant in that group MUST bind;
    /// every entry in `required_paths` must be satisfied so multi-property recipes NEVER partially apply!).
    #[serde(default)]
    pub required_paths: Vec<String>,
    pub exact_loop: bool,
    pub channels: Vec<AnimatedChannel>,
}

pub type MotionPreset = MotionPresetSpec;

fn pattern_scroll_tile_period(algo: Algorithm, pattern_scale: u32) -> f64 {
    let ps = pattern_scale.clamp(1, 8) as f64;
    let base_tile = match algo {
        Algorithm::Bayer2 | Algorithm::Patterning2x2 => 8.0,
        Algorithm::Patterning3x3 => 9.0,
        Algorithm::Bayer4
        | Algorithm::ClusteredDot4
        | Algorithm::DiagonalOrdered4
        | Algorithm::HorizontalLines4
        | Algorithm::VerticalLines4 => 8.0,
        Algorithm::Bayer8
        | Algorithm::ClusteredDot8
        | Algorithm::Crosshatch8
        | Algorithm::CustomPattern => 8.0,
        Algorithm::Bayer16 => 16.0,
        Algorithm::KritaBlueNoise64 | Algorithm::BlueNoiseTemporal => 64.0,
        _ => 8.0,
    };
    base_tile * ps
}

/// Strictly resolve a `MotionPreset` against `layer`, checking `target_kinds`, `target_algorithms`,
/// per-channel path validity, and all `required_paths` groups (NEVER partially applying or accepting a no-op! V1-003 / ENG-02).
pub fn resolve_recipe_for_layer(
    preset: &MotionPresetSpec,
    layer: &EffectLayer,
) -> Result<Vec<AnimatedChannel>, String> {
    let kind_str = effect_kind_name(layer.kind);
    if !preset.target_kinds.is_empty() && !preset.target_kinds.iter().any(|k| k == kind_str) {
        return Err(format!(
            "Recipe '{}' requires effect kind [{}], got {}",
            preset.name,
            preset.target_kinds.join(", "),
            kind_str
        ));
    }

    if layer.kind == EffectKind::Dither && !preset.target_algorithms.is_empty() {
        let algo = layer
            .dither_config
            .as_ref()
            .map(|dc| dc.dither.algorithm)
            .unwrap_or(Algorithm::KritaBlueNoise64);
        if !preset.target_algorithms.contains(&algo) {
            let names: Vec<&str> = preset.target_algorithms.iter().map(|a| a.info().id).collect();
            return Err(format!(
                "Recipe '{}' is incompatible with Dither algorithm {:?} (requires one of: {})",
                preset.name,
                algo,
                names.join(", ")
            ));
        }
    }

    let mut matched: Vec<AnimatedChannel> = Vec::new();
    let mut seen = HashSet::new();
    for ch in &preset.channels {
        let canon = normalize_channel_path_for_layer(layer, &ch.path);
        if validate_channel_path_for_layer(layer, &canon).is_ok() && seen.insert(canon.clone()) {
            let mut resolved_ch = ch.clone();
            resolved_ch.path = canon;
            resolved_ch.orphan_reason = None;
            if preset.id == "pattern_scroll" && layer.kind == EffectKind::Dither {
                if let Some(ref dc) = layer.dither_config {
                    let tile_p = pattern_scroll_tile_period(dc.dither.algorithm, dc.dither.pattern_scale);
                    if let Some(MotionDriver::PhaseLoop { ref mut scale, .. }) = resolved_ch.driver {
                        *scale = tile_p;
                    }
                }
            }
            matched.push(resolved_ch);
        }
    }

    if matched.is_empty() {
        return Err(format!(
            "Recipe '{}' has no compatible parameters on '{}' ({})",
            preset.name, layer.name, kind_str
        ));
    }

    // ENG-02: Verify EVERY required group is satisfied (never commit an incomplete required recipe!)
    for req_group in &preset.required_paths {
        let satisfied = req_group.split('|').any(|alt| {
            let alt_canon = normalize_channel_path_for_layer(layer, alt.trim());
            matched.iter().any(|c| c.path == alt_canon)
        });
        if !satisfied {
            return Err(format!(
                "Recipe '{}' missing required target parameter ({}) on '{}' ({})",
                preset.name, req_group, layer.name, kind_str
            ));
        }
    }

    Ok(matched)
}

/// Filter a `MotionPresetSpec`'s channels strictly to those valid for `layer` via `resolve_recipe_for_layer`.
pub fn filter_preset_channels_for_layer(
    preset: &MotionPresetSpec,
    layer: &EffectLayer,
) -> Vec<AnimatedChannel> {
    resolve_recipe_for_layer(preset, layer).unwrap_or_default()
}

pub fn builtin_motion_presets(period_frames: u32, cycles: i32) -> Vec<MotionPresetSpec> {
    let pf = period_frames.max(2);
    let cyc = if cycles == 0 { 1 } else { cycles };
    vec![
        MotionPresetSpec {
            id: "traveling_phosphor".into(),
            name: "Traveling Phosphor".into(),
            description: "Seamless carrier scanline travel across the artwork (exact integer cycles)".into(),
            target_kinds: vec!["SpectralPhosphor".into(), "Dither".into()],
            target_algorithms: vec![Algorithm::SpectralPhosphor],
            required_paths: vec!["phase_offset_rad|dither.spectral.phase_offset_rad".into()],
            exact_loop: true,
            channels: vec![
                AnimatedChannel {
                    path: "phase_offset_rad".into(),
                    driver: Some(MotionDriver::PhaseLoop {
                        period_frames: pf,
                        signed_cycles: -cyc,
                        offset_turns: 0.0,
                        scale: TAU,
                        wrap: true,
                    }),
                    ..AnimatedChannel::default()
                },
                AnimatedChannel {
                    path: "dither.spectral.phase_offset_rad".into(),
                    driver: Some(MotionDriver::PhaseLoop {
                        period_frames: pf,
                        signed_cycles: -cyc,
                        offset_turns: 0.0,
                        scale: TAU,
                        wrap: true,
                    }),
                    ..AnimatedChannel::default()
                },
            ],
        },
        MotionPresetSpec {
            id: "rutt_etra_travel".into(),
            name: "Scanline Travel (Rutt/Etra)".into(),
            description: "Continuous sub-pixel scanline wave travel on 3D heightfield".into(),
            target_kinds: vec!["RuttEtra".into(), "Dither".into()],
            target_algorithms: vec![Algorithm::RuttEtraScanline],
            required_paths: vec!["phase_turns|dither.phase_turns".into()],
            exact_loop: true,
            channels: vec![
                AnimatedChannel {
                    path: "phase_turns".into(),
                    driver: Some(MotionDriver::PhaseLoop {
                        period_frames: pf,
                        signed_cycles: cyc,
                        offset_turns: 0.0,
                        scale: 1.0,
                        wrap: true,
                    }),
                    ..AnimatedChannel::default()
                },
                AnimatedChannel {
                    path: "dither.phase_turns".into(),
                    driver: Some(MotionDriver::PhaseLoop {
                        period_frames: pf,
                        signed_cycles: cyc,
                        offset_turns: 0.0,
                        scale: 1.0,
                        wrap: true,
                    }),
                    ..AnimatedChannel::default()
                },
            ],
        },
        MotionPresetSpec {
            id: "breathing_glow".into(),
            name: "Breathing Glow".into(),
            description: "Smooth sinusoidal phosphor / bloom intensity pulse".into(),
            target_kinds: vec!["Bloom".into(), "SpectralPhosphor".into(), "Dither".into()],
            target_algorithms: vec![Algorithm::SpectralPhosphor],
            required_paths: vec!["intensity|glow_strength|dither.spectral.glow.strength".into()],
            exact_loop: true,
            channels: vec![
                AnimatedChannel {
                    path: "intensity".into(),
                    combine: ChannelCombine::Add,
                    driver: Some(MotionDriver::Oscillator {
                        wave: WaveKind::Sine,
                        period_frames: pf,
                        cycles: cyc,
                        amplitude: 0.45,
                        offset: 0.0,
                        phase_turns: 0.0,
                    }),
                    clamp_min: Some(0.0),
                    clamp_max: Some(4.0),
                    ..AnimatedChannel::default()
                },
                AnimatedChannel {
                    path: "glow_strength".into(),
                    combine: ChannelCombine::Add,
                    driver: Some(MotionDriver::Oscillator {
                        wave: WaveKind::Sine,
                        period_frames: pf,
                        cycles: cyc,
                        amplitude: 0.55,
                        offset: 0.0,
                        phase_turns: 0.0,
                    }),
                    clamp_min: Some(0.0),
                    clamp_max: Some(4.0),
                    ..AnimatedChannel::default()
                },
                AnimatedChannel {
                    path: "dither.spectral.glow.strength".into(),
                    combine: ChannelCombine::Add,
                    driver: Some(MotionDriver::Oscillator {
                        wave: WaveKind::Sine,
                        period_frames: pf,
                        cycles: cyc,
                        amplitude: 0.55,
                        offset: 0.0,
                        phase_turns: 0.0,
                    }),
                    clamp_min: Some(0.0),
                    clamp_max: Some(4.0),
                    ..AnimatedChannel::default()
                },
            ],
        },
        MotionPresetSpec {
            id: "crt_roll".into(),
            name: "CRT Scanline Roll".into(),
            description: "Seamless vertical CRT scanline phase roll".into(),
            target_kinds: vec!["CrtScanlines".into()],
            target_algorithms: Vec::new(),
            required_paths: vec!["phase_turns".into()],
            exact_loop: true,
            channels: vec![AnimatedChannel {
                path: "phase_turns".into(),
                driver: Some(MotionDriver::PhaseLoop {
                    period_frames: pf,
                    signed_cycles: cyc,
                    offset_turns: 0.0,
                    scale: 1.0,
                    wrap: true,
                }),
                ..AnimatedChannel::default()
            }],
        },
        MotionPresetSpec {
            id: "ink_hatch_sweep".into(),
            name: "Ink Hatch Sweep".into(),
            description: "Travelling woodcut / engraving hatch lines".into(),
            target_kinds: vec!["Engraving".into(), "Dither".into()],
            target_algorithms: vec![Algorithm::LineEngraving],
            required_paths: vec!["phase_turns|dither.phase_turns".into()],
            exact_loop: true,
            channels: vec![
                AnimatedChannel {
                    path: "phase_turns".into(),
                    driver: Some(MotionDriver::PhaseLoop {
                        period_frames: pf,
                        signed_cycles: cyc,
                        offset_turns: 0.0,
                        scale: 1.0,
                        wrap: true,
                    }),
                    ..AnimatedChannel::default()
                },
                AnimatedChannel {
                    path: "dither.phase_turns".into(),
                    driver: Some(MotionDriver::PhaseLoop {
                        period_frames: pf,
                        signed_cycles: cyc,
                        offset_turns: 0.0,
                        scale: 1.0,
                        wrap: true,
                    }),
                    ..AnimatedChannel::default()
                },
            ],
        },
        MotionPresetSpec {
            id: "fm_wave_drift".into(),
            name: "FM / AM Signal Drift".into(),
            description: "Exact periodic FM carrier wave travel".into(),
            target_kinds: vec!["FmAmWave".into(), "ModulationWave".into(), "Dither".into()],
            target_algorithms: vec![Algorithm::FmAmWaveform, Algorithm::ModulationWave],
            required_paths: vec!["phase_turns|dither.phase_turns".into()],
            exact_loop: true,
            channels: vec![
                AnimatedChannel {
                    path: "phase_turns".into(),
                    driver: Some(MotionDriver::PhaseLoop {
                        period_frames: pf,
                        signed_cycles: cyc,
                        offset_turns: 0.0,
                        scale: 1.0,
                        wrap: true,
                    }),
                    ..AnimatedChannel::default()
                },
                AnimatedChannel {
                    path: "dither.phase_turns".into(),
                    driver: Some(MotionDriver::PhaseLoop {
                        period_frames: pf,
                        signed_cycles: cyc,
                        offset_turns: 0.0,
                        scale: 1.0,
                        wrap: true,
                    }),
                    ..AnimatedChannel::default()
                },
            ],
        },
        MotionPresetSpec {
            id: "pattern_scroll".into(),
            name: "Pattern Matrix Scroll".into(),
            description: "Seamless integer-period ordered / blue-noise threshold matrix translation".into(),
            target_kinds: vec!["Dither".into()],
            target_algorithms: vec![
                Algorithm::Bayer2,
                Algorithm::Bayer4,
                Algorithm::Bayer8,
                Algorithm::Bayer16,
                Algorithm::ClusteredDot4,
                Algorithm::ClusteredDot8,
                Algorithm::DiagonalOrdered4,
                Algorithm::HorizontalLines4,
                Algorithm::VerticalLines4,
                Algorithm::Crosshatch8,
                Algorithm::KritaBlueNoise64,
                Algorithm::BlueNoiseTemporal,
                Algorithm::CustomPattern,
                Algorithm::Patterning2x2,
                Algorithm::Patterning3x3,
            ],
            required_paths: vec!["dither.pattern_offset_x".into()],
            exact_loop: true,
            channels: vec![AnimatedChannel {
                path: "dither.pattern_offset_x".into(),
                combine: ChannelCombine::Add,
                driver: Some(MotionDriver::PhaseLoop {
                    period_frames: pf,
                    signed_cycles: cyc,
                    offset_turns: 0.0,
                    scale: 8.0,
                    wrap: true,
                }),
                ..AnimatedChannel::default()
            }],
        },
        MotionPresetSpec {
            id: "halftone_spin".into(),
            name: "Halftone Angle Spin".into(),
            description: "360° seamless halftone screen angle rotation".into(),
            target_kinds: vec!["Halftone".into(), "Dither".into()],
            target_algorithms: vec![Algorithm::HalftoneDot, Algorithm::CmykHalftone],
            required_paths: vec!["angle_deg|dither.halftone_angle".into()],
            exact_loop: true,
            channels: vec![
                AnimatedChannel {
                    path: "angle_deg".into(),
                    combine: ChannelCombine::Add,
                    driver: Some(MotionDriver::PhaseLoop {
                        period_frames: pf,
                        signed_cycles: cyc,
                        offset_turns: 0.0,
                        scale: 360.0,
                        wrap: true,
                    }),
                    ..AnimatedChannel::default()
                },
                AnimatedChannel {
                    path: "dither.halftone_angle".into(),
                    combine: ChannelCombine::Add,
                    driver: Some(MotionDriver::PhaseLoop {
                        period_frames: pf,
                        signed_cycles: cyc,
                        offset_turns: 0.0,
                        scale: 360.0,
                        wrap: true,
                    }),
                    ..AnimatedChannel::default()
                },
            ],
        },
        MotionPresetSpec {
            id: "rgb_phase_dance".into(),
            name: "RGB Chromatic Orbit".into(),
            description: "360° seamless chromatic aberration angle orbit".into(),
            target_kinds: vec!["ChromaticAberration".into()],
            target_algorithms: Vec::new(),
            required_paths: vec!["angle_deg".into()],
            exact_loop: true,
            channels: vec![AnimatedChannel {
                path: "angle_deg".into(),
                driver: Some(MotionDriver::PhaseLoop {
                    period_frames: pf,
                    signed_cycles: cyc,
                    offset_turns: 0.0,
                    scale: 360.0,
                    wrap: true,
                }),
                ..AnimatedChannel::default()
            }],
        },
        MotionPresetSpec {
            id: "palette_hue_cycle".into(),
            name: "Hue Cycle (360°)".into(),
            description: "Full-turn seamless hue rotation in Color Grade or Dither".into(),
            target_kinds: vec!["ColorGrade".into(), "Dither".into()],
            target_algorithms: Vec::new(),
            required_paths: vec!["hue_shift|dither.adjust.hue_shift".into()],
            exact_loop: true,
            channels: vec![
                AnimatedChannel {
                    path: "hue_shift".into(),
                    driver: Some(MotionDriver::PhaseLoop {
                        period_frames: pf,
                        signed_cycles: cyc,
                        offset_turns: 0.0,
                        scale: 360.0,
                        wrap: false,
                    }),
                    ..AnimatedChannel::default()
                },
                AnimatedChannel {
                    path: "dither.adjust.hue_shift".into(),
                    driver: Some(MotionDriver::PhaseLoop {
                        period_frames: pf,
                        signed_cycles: cyc,
                        offset_turns: 0.0,
                        scale: 360.0,
                        wrap: false,
                    }),
                    ..AnimatedChannel::default()
                },
            ],
        },
        MotionPresetSpec {
            id: "pixel_sort_sweep".into(),
            name: "Pixel Sort Threshold Sweep".into(),
            description: "Seamless rhythmic pixel-sort threshold breathing".into(),
            target_kinds: vec!["PixelSort".into()],
            target_algorithms: Vec::new(),
            required_paths: vec!["low_thresh".into()],
            exact_loop: true,
            channels: vec![AnimatedChannel {
                path: "low_thresh".into(),
                driver: Some(MotionDriver::Oscillator {
                    wave: WaveKind::Sine,
                    period_frames: pf,
                    cycles: cyc,
                    amplitude: 0.18,
                    offset: 0.30,
                    phase_turns: 0.0,
                }),
                clamp_min: Some(0.02),
                clamp_max: Some(0.80),
                ..AnimatedChannel::default()
            }],
        },
        MotionPresetSpec {
            id: "audio_pulse".into(),
            name: "Audio Bass Pulse".into(),
            description: "Drives bloom intensity, phosphor glow, or dither spread from bass envelope".into(),
            target_kinds: vec!["Bloom".into(), "SpectralPhosphor".into(), "Dither".into()],
            target_algorithms: Vec::new(),
            required_paths: vec![
                "intensity|glow_strength|dither.spectral.glow.strength|dither.spread".into(),
            ],
            exact_loop: false,
            channels: vec![
                AnimatedChannel {
                    path: "intensity".into(),
                    combine: ChannelCombine::Add,
                    driver: Some(MotionDriver::AudioEnvelope {
                        band: "bass".into(),
                        depth: 1.4,
                        offset: 0.0,
                    }),
                    clamp_min: Some(0.0),
                    clamp_max: Some(4.0),
                    ..AnimatedChannel::default()
                },
                AnimatedChannel {
                    path: "glow_strength".into(),
                    combine: ChannelCombine::Add,
                    driver: Some(MotionDriver::AudioEnvelope {
                        band: "bass".into(),
                        depth: 1.2,
                        offset: 0.0,
                    }),
                    clamp_min: Some(0.0),
                    clamp_max: Some(4.0),
                    ..AnimatedChannel::default()
                },
                AnimatedChannel {
                    path: "dither.spectral.glow.strength".into(),
                    combine: ChannelCombine::Add,
                    driver: Some(MotionDriver::AudioEnvelope {
                        band: "bass".into(),
                        depth: 1.2,
                        offset: 0.0,
                    }),
                    clamp_min: Some(0.0),
                    clamp_max: Some(4.0),
                    ..AnimatedChannel::default()
                },
                AnimatedChannel {
                    path: "dither.spread".into(),
                    combine: ChannelCombine::Add,
                    driver: Some(MotionDriver::AudioEnvelope {
                        band: "bass".into(),
                        depth: 0.6,
                        offset: 0.0,
                    }),
                    clamp_min: Some(0.0),
                    clamp_max: Some(2.5),
                    ..AnimatedChannel::default()
                },
            ],
        },
        MotionPresetSpec {
            id: "periodic_wobble".into(),
            name: "Periodic Noise Wobble".into(),
            description: "Closed-circle organic jitter that loops seamlessly without a jump".into(),
            target_kinds: vec!["Transform".into(), "RuttEtra".into()],
            target_algorithms: Vec::new(),
            required_paths: vec!["rotation_deg|yaw_deg".into()],
            exact_loop: true,
            channels: vec![
                AnimatedChannel {
                    path: "rotation_deg".into(),
                    combine: ChannelCombine::Add,
                    driver: Some(MotionDriver::PeriodicNoise {
                        period_frames: pf,
                        seed: 777,
                        amplitude: 6.0,
                        offset: 0.0,
                        harmonics: 3,
                    }),
                    ..AnimatedChannel::default()
                },
                AnimatedChannel {
                    path: "yaw_deg".into(),
                    combine: ChannelCombine::Add,
                    driver: Some(MotionDriver::PeriodicNoise {
                        period_frames: pf,
                        seed: 777,
                        amplitude: 8.0,
                        offset: 0.0,
                        harmonics: 3,
                    }),
                    ..AnimatedChannel::default()
                },
            ],
        },
    ]
}

// ---------------------------------------------------------------------------
// 7. Seamless Loop Validator (Part I §7.3 & Part II §7.9, MOT04 / V1-009)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopCertification {
    ExactSeamless,
    FiniteHistoryWrapped,
    ApproximateCrossfade,
    NotCertified,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopValidationReport {
    pub certification: LoopCertification,
    pub period_frames: u32,
    pub fps: f64,
    pub actual_duration_sec: f64,
    pub endpoint_max_diff: u8,
    pub endpoint_mae: f64,
    pub step_0_to_1_mae: f64,
    pub step_last_to_0_mae: f64,
    pub has_motion: bool,
    pub stateful_layers: Vec<String>,
    pub notes: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
pub fn validate_seamless_loop_ex(
    src: &[u8],
    w: u32,
    h: u32,
    fps: f64,
    start_frame: u32,
    period_frames: u32,
    base_cfg: &RenderConfig,
    layers: &[EffectLayer],
    custom_pattern: Option<&CustomThresholdPattern>,
) -> LoopValidationReport {
    let n = period_frames.max(2);
    let mut stateful_layers = Vec::new();
    let mut notes = Vec::new();
    let mut nonperiodic_channels = Vec::new();
    for l in layers {
        if !l.enabled {
            continue;
        }
        let is_glitch_stateful = l.kind == EffectKind::AdvancedGlitch
            && l.glitch_group
                .as_ref()
                .map(|g| g.modules.iter().any(|m| m.enabled && m.kind.is_stateful()))
                .unwrap_or(false);
        if is_glitch_stateful
            || matches!(
                l.kind,
                EffectKind::Datamosh
                    | EffectKind::VideoFeedback
                    | EffectKind::SlitScan
                    | EffectKind::RgbTimeSplit
                    | EffectKind::FrameHold
                    | EffectKind::ReactionDiffusion
            )
        {
            stateful_layers.push(format!("{} ({:?})", l.name, l.kind));
        }
        for ch in &l.animated_channels {
            if !ch.enabled || ch.orphan_reason.is_some() {
                continue;
            }
            if validate_channel_path_for_layer(l, &ch.path).is_err() {
                continue;
            }
            if matches!(
                ch.driver,
                Some(MotionDriver::LinearDrift { .. } | MotionDriver::AudioEnvelope { .. })
            ) {
                nonperiodic_channels.push(format!("{}.{}", l.name, ch.path));
            }
            for m in &ch.modifiers {
                if !m.enabled || !m.influence.is_finite() || m.influence <= 0.0 {
                    continue;
                }
                match &m.kind {
                    FCurveModifierKind::Noise { periodic: false, .. } => {
                        nonperiodic_channels
                            .push(format!("{}.{} (non-periodic noise)", l.name, ch.path));
                    }
                    FCurveModifierKind::Noise {
                        periodic: true,
                        period_frames,
                        ..
                    } if *period_frames == 0 || n % (*period_frames) != 0 => {
                        nonperiodic_channels.push(format!(
                            "{}.{} (noise period {} does not divide {})",
                            l.name, ch.path, period_frames, n
                        ));
                    }
                    _ => {}
                }
            }
        }
    }

    let render_at = |f: u32| -> Vec<u8> {
        let ctx = RenderContext::for_frame(f, fps, w, h);
        apply_effect_layers_v2(src, w, h, &ctx, true, base_cfg, layers, custom_pattern, None)
    };

    let f0 = render_at(start_frame);
    let f1 = render_at(start_frame + 1);
    let flast = render_at(start_frame + n - 1);
    let fvirt = render_at(start_frame + n);

    let cmp = |a: &[u8], b: &[u8]| -> (u8, f64) {
        let mut max_d = 0u8;
        let mut sum = 0u64;
        for (&x, &y) in a.iter().zip(b.iter()) {
            let d = x.abs_diff(y);
            if d > max_d {
                max_d = d;
            }
            sum += d as u64;
        }
        (max_d, sum as f64 / a.len().max(1) as f64)
    };

    let (ep_max, ep_mae) = cmp(&f0, &fvirt);
    let (_, step_0_1) = cmp(&f0, &f1);
    let (_, step_last_0) = cmp(&flast, &f0);
    let has_motion = step_0_1 > 0.05 || step_last_0 > 0.05;

    let cert = if !stateful_layers.is_empty() {
        notes.push(format!(
            "Stateful temporal layer(s) active ({}): exact closure requires warmup/crossfade bake",
            stateful_layers.join(", ")
        ));
        LoopCertification::NotCertified
    } else if !nonperiodic_channels.is_empty() {
        notes.push(format!(
            "Non-periodic driver/modifier prevents exact loop certification: {}",
            nonperiodic_channels.join(", ")
        ));
        LoopCertification::NotCertified
    } else if ep_max <= 1 && ep_mae < 0.02 {
        if has_motion {
            notes.push(format!(
                "Verified exact closure: frame {} == virtual frame {} (max diff {ep_max}/255); encode frames {}..{}",
                start_frame,
                start_frame + n,
                start_frame,
                start_frame + n - 1
            ));
        } else {
            notes.push(
                "Endpoints match, but no frame-to-frame motion was detected yet (add a Motion Driver)"
                    .into(),
            );
        }
        LoopCertification::ExactSeamless
    } else {
        notes.push(format!(
            "Seam discontinuity detected: frame {} vs virtual frame {} differs (max {ep_max}/255, MAE {ep_mae:.2})",
            start_frame,
            start_frame + n
        ));
        LoopCertification::NotCertified
    };

    LoopValidationReport {
        certification: cert,
        period_frames: n,
        fps,
        actual_duration_sec: n as f64 / fps.max(1.0),
        endpoint_max_diff: ep_max,
        endpoint_mae: ep_mae,
        step_0_to_1_mae: step_0_1,
        step_last_to_0_mae: step_last_0,
        has_motion,
        stateful_layers,
        notes,
    }
}

/// Honestly verify whether `layers` over static `src` closes seamlessly over `0..period_frames` at `fps`.
#[allow(clippy::too_many_arguments)]
pub fn validate_seamless_loop(
    src: &[u8],
    w: u32,
    h: u32,
    fps: f64,
    period_frames: u32,
    base_cfg: &RenderConfig,
    layers: &[EffectLayer],
    custom_pattern: Option<&CustomThresholdPattern>,
) -> LoopValidationReport {
    validate_seamless_loop_ex(src, w, h, fps, 0, period_frames, base_cfg, layers, custom_pattern)
}

// ---------------------------------------------------------------------------
// 8. Comprehensive Unit Tests (V1-001..V1-007, ENG-01..ENG-03)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyframes::{Keyframe, KeyframeTrack};
    use crate::modulation::{sanitize_keyed_stops, KeyedGradientStop, ALL_SPECTRAL_NUMERIC_IDS};

    #[test]
    fn v1_001_all_48_nested_and_standalone_spectral_paths_and_aliases() {
        assert_eq!(ALL_SPECTRAL_NUMERIC_IDS.len(), 48);

        // Verify registry SpectralPhosphor has exactly these 48 numeric descriptors
        let schemas = crate::registry::cached_effect_schemas();
        let sp_schema = schemas.iter().find(|s| s.kind == "SpectralPhosphor").unwrap();
        let schema_numeric_ids: Vec<&str> = sp_schema
            .params
            .iter()
            .filter(|p| matches!(p.kind.as_str(), "float" | "int"))
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(
            schema_numeric_ids.len(),
            48,
            "SpectralPhosphor schema must expose 48 numeric params"
        );

        let mut dither_sp = EffectLayer::new(10, EffectKind::Dither);
        dither_sp.dither_config.as_mut().unwrap().dither.algorithm = Algorithm::SpectralPhosphor;
        dither_sp.dither_config.as_mut().unwrap().dither.spectral =
            Some(SpectralSettings::preset_floral_spectral());

        let mut standalone_sp = EffectLayer::new(11, EffectKind::SpectralPhosphor);

        for &id in &ALL_SPECTRAL_NUMERIC_IDS {
            let nested_path = format!("dither.spectral.{id}");
            let (d_base, d_lo, d_hi) = validate_channel_path_for_layer(&dither_sp, &nested_path)
                .unwrap_or_else(|e| panic!("V1-001: nested path '{nested_path}' rejected: {e}"));
            let (s_base, s_lo, s_hi) = validate_channel_path_for_layer(&standalone_sp, id)
                .unwrap_or_else(|e| panic!("V1-001: standalone path '{id}' rejected: {e}"));
            assert!(
                (d_base - s_base).abs() < 1e-5,
                "Default mismatch on '{id}': nested={d_base} standalone={s_base}"
            );

            // Pick an interior midpoint distinct from default when possible
            let lo = d_lo.unwrap_or(-3.0);
            let hi = d_hi.unwrap_or(3.0);
            let s_lo_v = s_lo.unwrap_or(lo);
            let s_hi_v = s_hi.unwrap_or(hi);
            let eff_lo = lo.max(s_lo_v);
            let eff_hi = hi.min(s_hi_v);
            let mut test_val = eff_lo + (eff_hi - eff_lo) * 0.63;
            if (test_val - d_base).abs() < 1e-3 {
                test_val = eff_lo + (eff_hi - eff_lo) * 0.27;
            }

            write_layer_param_path(&mut dither_sp, &nested_path, test_val);
            let d_after = read_layer_param_path(&dither_sp, &nested_path).unwrap();
            assert!(
                (d_after - test_val).abs() < 1e-4,
                "Nested readback mismatch for '{nested_path}': wrote {test_val}, got {d_after}"
            );

            write_layer_param_path(&mut standalone_sp, id, test_val);
            let s_after = read_layer_param_path(&standalone_sp, id).unwrap();
            let s_param_map = standalone_sp.params.get(id).copied().unwrap() as f64;
            let s_typed_cfg = standalone_sp
                .spectral_config
                .as_ref()
                .unwrap()
                .read_numeric_param(id)
                .unwrap()
                .0;
            assert!(
                (s_after - test_val).abs() < 1e-4
                    && (s_param_map - s_typed_cfg).abs() < 1e-5,
                "Standalone params vs spectral_config desync on '{id}': map={s_param_map} cfg={s_typed_cfg}"
            );
        }

        // Alias normalization & deduplication checks (glow.* and guide.*)
        let alias_pairs = [
            ("dither.spectral.glow_strength", "dither.spectral.glow.strength"),
            ("dither.spectral.glow_threshold", "dither.spectral.glow.threshold"),
            ("dither.spectral.glow_knee", "dither.spectral.glow.knee"),
            ("dither.spectral.exposure_ev", "dither.spectral.glow.exposure_ev"),
            ("dither.spectral.glow_exposure_ev", "dither.spectral.glow.exposure_ev"),
            ("dither.spectral.glow.near_radius_px", "dither.spectral.near_radius_px"),
            ("dither.spectral.glow.medium_radius_px", "dither.spectral.medium_radius_px"),
            ("dither.spectral.glow.wide_radius_px", "dither.spectral.wide_radius_px"),
            ("dither.spectral.glow.near_weight", "dither.spectral.near_weight"),
            ("dither.spectral.glow.medium_weight", "dither.spectral.medium_weight"),
            ("dither.spectral.glow.wide_weight", "dither.spectral.wide_weight"),
            ("dither.spectral.guide.gamma", "dither.spectral.guide_gamma"),
            ("dither.spectral.guide.black", "dither.spectral.guide_black"),
        ];
        for (a, b) in alias_pairs {
            assert_eq!(
                normalize_channel_path_for_layer(&dither_sp, a),
                normalize_channel_path_for_layer(&dither_sp, b),
                "Aliases '{a}' and '{b}' must normalize to identical canonical path"
            );
            assert!(validate_channel_path_for_layer(&dither_sp, a).is_ok());
            assert!(validate_channel_path_for_layer(&dither_sp, b).is_ok());
        }

        // KeyedGradientStop auto-ID assignment (`1..=N` when `0`) + gradient stop channel read/write
        let stops = sanitize_keyed_stops(&[
            KeyedGradientStop { id: 0, position: 0.8, srgb: [10, 20, 30] },
            KeyedGradientStop { id: 0, position: 0.2, srgb: [200, 100, 50] },
        ]);
        assert_eq!(stops[0].id, 2); // sorted to front, preserves auto-assigned id=2!
        assert_eq!(stops[1].id, 1);

        assert!(validate_channel_path_for_layer(&dither_sp, "dither.spectral.gradient.0.pos").is_ok());
        write_layer_param_path(&mut dither_sp, "dither.spectral.gradient.0.pos", 0.12);
        write_layer_param_path(&mut dither_sp, "dither.spectral.gradient.0.r", 123.0);
        assert!((read_layer_param_path(&dither_sp, "dither.spectral.gradient.0.position").unwrap() - 0.12).abs() < 1e-5);
        assert!((read_layer_param_path(&dither_sp, "dither.spectral.gradient.0.r").unwrap() - 123.0).abs() < 1e-5);

        assert!(validate_channel_path_for_layer(&standalone_sp, "gradient.1.pos").is_ok());
        write_layer_param_path(&mut standalone_sp, "gradient.1.g", 222.0);
        assert_eq!(standalone_sp.gradient[1].srgb[1], 222);
        assert_eq!(standalone_sp.spectral_config.as_ref().unwrap().gradient[1].srgb[1], 222);
    }

    #[test]
    fn v1_002_v1_003_dither_parameter_bindings_phase_guard_and_orphan_roundtrip() {
        let mut layer = EffectLayer::new(20, EffectKind::Dither);
        layer.dither_config.as_mut().unwrap().dither.algorithm = Algorithm::Bayer4;

        // V1-003 CRITICAL: `dither.phase_turns` MUST be rejected on Bayer4, FloydSteinberg, SpectralPhosphor
        for bad_algo in [Algorithm::Bayer4, Algorithm::FloydSteinberg, Algorithm::SpectralPhosphor] {
            layer.dither_config.as_mut().unwrap().dither.algorithm = bad_algo;
            assert!(
                validate_channel_path_for_layer(&layer, "dither.phase_turns").is_err(),
                "dither.phase_turns must be rejected on {:?}",
                bad_algo
            );
        }
        // Accepted on all 4 periodic wave algorithms
        for ok_algo in [
            Algorithm::RuttEtraScanline,
            Algorithm::FmAmWaveform,
            Algorithm::ModulationWave,
            Algorithm::LineEngraving,
        ] {
            layer.dither_config.as_mut().unwrap().dither.algorithm = ok_algo;
            assert!(
                validate_channel_path_for_layer(&layer, "dither.phase_turns").is_ok(),
                "dither.phase_turns must be accepted on {:?}",
                ok_algo
            );
        }

        // Pattern, adjust, spread, jitter, alpha_threshold on KritaBlueNoise64
        layer.dither_config.as_mut().unwrap().dither.algorithm = Algorithm::KritaBlueNoise64;
        for (p, v, expected) in [
            ("dither.pixel_scale", 3.6, 4.0),
            ("dither.spread", 1.25, 1.25),
            ("dither.spread_mul", 1.75, 1.75),
            ("dither.threshold_bias", -0.2, -0.2),
            ("dither.jitter", 0.3, 0.3),
            ("dither.alpha_threshold", 0.4, 0.4),
            ("dither.pattern_scale", 2.9, 3.0),
            ("dither.pattern_offset_x", -5.4, -5.0),
            ("dither.pattern_offset_y", 7.2, 7.0),
            ("dither.temporal_stability", 0.5, 0.5),
            ("dither.adjust.contrast", 0.4, 0.4),
            ("dither.adjust.brightness", -0.15, -0.15),
            ("dither.adjust.gamma", 1.4, 1.4),
            ("dither.adjust.saturation", 0.6, 0.6),
            ("dither.adjust.hue_deg", 45.0, 45.0),
            ("dither.adjust.sharpen", 0.8, 0.8),
            ("dither.adjust.blur_radius", 2.5, 2.5),
            ("dither.adjust.edge_outline", 0.35, 0.35),
        ] {
            assert!(validate_channel_path_for_layer(&layer, p).is_ok(), "path {p} should validate");
            write_layer_param_path(&mut layer, p, v);
            let got = read_layer_param_path(&layer, p).unwrap();
            assert!((got - expected).abs() < 1e-4, "path {p}: expected {expected}, got {got}");
        }

        // Diffusion, Riemersma, Halftone, CMYK algorithm-gated parameters
        layer.dither_config.as_mut().unwrap().dither.algorithm = Algorithm::FloydSteinberg;
        assert!(validate_channel_path_for_layer(&layer, "dither.error_strength").is_ok());
        assert!(validate_channel_path_for_layer(&layer, "dither.error_clamp").is_ok());
        assert!(validate_channel_path_for_layer(&layer, "dither.pattern_offset_x").is_err());

        layer.dither_config.as_mut().unwrap().dither.algorithm = Algorithm::RiemersmaHilbert;
        write_layer_param_path(&mut layer, "dither.riemersma_history", 31.8);
        write_layer_param_path(&mut layer, "dither.riemersma_ratio", 0.42);
        assert_eq!(read_layer_param_path(&layer, "dither.riemersma_history"), Some(32.0));
        assert!((read_layer_param_path(&layer, "dither.riemersma_ratio").unwrap() - 0.42).abs() < 1e-5);

        layer.dither_config.as_mut().unwrap().dither.algorithm = Algorithm::CmykHalftone;
        for p in [
            "dither.halftone_cell",
            "dither.halftone_angle",
            "dither.halftone_softness",
            "dither.halftone_dot_gain",
            "dither.halftone_aspect",
            "dither.cmyk_gcr",
            "dither.cmyk_max_ink",
        ] {
            assert!(validate_channel_path_for_layer(&layer, p).is_ok(), "CMYK halftone path {p}");
        }

        // ENG-01: strict_reject vs non-strict orphan round-trip when switching algorithms!
        layer.dither_config.as_mut().unwrap().dither.algorithm = Algorithm::SpectralPhosphor;
        layer.animated_channels = vec![
            AnimatedChannel {
                path: "dither.spectral.glow_strength".into(),
                keys: vec![CurveKey { frame: 0.0, value: 1.0, ..CurveKey::default() }],
                ..AnimatedChannel::default()
            },
            AnimatedChannel {
                path: "dither.spectral.glow.strength".into(),
                keys: vec![CurveKey { frame: 0.0, value: 2.5, ..CurveKey::default() }],
                ..AnimatedChannel::default()
            },
        ];
        let warns = validate_and_normalize_channels_for_layer(&mut layer, true).unwrap();
        assert_eq!(layer.animated_channels.len(), 1, "Aliases must deduplicate keeping latest");
        assert!(!warns.is_empty());
        assert!((layer.animated_channels[0].keys[0].value - 2.5).abs() < 1e-6);
        assert!(layer.animated_channels[0].orphan_reason.is_none());

        // Switch to Bayer4 -> strict_reject errors without mutating; non-strict marks orphan_reason
        layer.dither_config.as_mut().unwrap().dither.algorithm = Algorithm::Bayer4;
        assert!(validate_and_normalize_channels_for_layer(&mut layer, true).is_err());
        assert!(layer.animated_channels[0].orphan_reason.is_none(), "strict_reject must not mutate");

        let _ = validate_and_normalize_channels_for_layer(&mut layer, false).unwrap();
        assert!(layer.animated_channels[0].orphan_reason.is_some());
        let params_before = layer.params.clone();
        let mut cache = HashMap::new();
        apply_channels_to_layer(&mut layer, 5, 30.0, 42, None, &mut cache);
        assert_eq!(layer.params, params_before, "Orphan channels must never insert into layer.params!");

        // Switch back to SpectralPhosphor -> orphan_reason cleared automatically!
        layer.dither_config.as_mut().unwrap().dither.algorithm = Algorithm::SpectralPhosphor;
        let _ = validate_and_normalize_channels_for_layer(&mut layer, false).unwrap();
        assert!(layer.animated_channels[0].orphan_reason.is_none());
    }

    #[test]
    fn v1_006_stepped_and_cycles_zero_fractional_full_influence_and_bezier_solver() {
        let empty = HashMap::new();
        let ctx_at = |f: f64| AnimationEvalContext::for_sequence_frame(f, 30.0, 42, &empty);

        // Exact V1-006 reference cases 1 & 2: Linear keys 0:0, 30:1; Stepped influence 0 / 0.5 / 1.0
        let make_stepped_ch = |inf: f64| AnimatedChannel {
            path: "amount".into(),
            keys: vec![
                CurveKey { frame: 0.0, value: 0.0, interp: KeyInterp::Linear, ..CurveKey::default() },
                CurveKey { frame: 30.0, value: 1.0, interp: KeyInterp::Linear, ..CurveKey::default() },
            ],
            modifiers: vec![FCurveModifier {
                enabled: true,
                influence: inf,
                restrict_start: None,
                restrict_end: None,
                kind: FCurveModifierKind::Stepped {
                    step_frames: 10.0,
                    offset_frames: 0.0,
                    start_frame: None,
                    end_frame: None,
                },
            }],
            ..AnimatedChannel::default()
        };

        let ch_s0 = make_stepped_ch(0.0);
        assert!((eval_channel_ctx(&ch_s0, 0.0, &ctx_at(9.0)) - 0.3000).abs() < 1e-6);
        assert!((eval_channel_ctx(&ch_s0, 0.0, &ctx_at(29.0)) - (29.0 / 30.0)).abs() < 1e-6);

        let ch_s05 = make_stepped_ch(0.5);
        // At f=9: unmod=0.3, stepped(f=0)=0.0 -> 0.15; at f=29: unmod=29/30, stepped(f=20)=20/30 -> 24.5/30
        assert!((eval_channel_ctx(&ch_s05, 0.0, &ctx_at(9.0)) - 0.1500).abs() < 1e-6);
        assert!((eval_channel_ctx(&ch_s05, 0.0, &ctx_at(29.0)) - (24.5 / 30.0)).abs() < 1e-6);

        let ch_s1 = make_stepped_ch(1.0);
        assert!((eval_channel_ctx(&ch_s1, 0.0, &ctx_at(9.0)) - 0.0000).abs() < 1e-6);
        assert!((eval_channel_ctx(&ch_s1, 0.0, &ctx_at(29.0)) - (20.0 / 30.0)).abs() < 1e-6);

        // Exact V1-006 reference cases 3 & 4: Keys 0:0, 10:0.2; CycleOffset influence 0 / 0.5 / 1.0
        let make_cycles_ch = |inf: f64| AnimatedChannel {
            path: "amount".into(),
            repeat: RepeatMode::None,
            keys: vec![
                CurveKey { frame: 0.0, value: 0.0, interp: KeyInterp::Linear, ..CurveKey::default() },
                CurveKey { frame: 10.0, value: 0.2, interp: KeyInterp::Linear, ..CurveKey::default() },
            ],
            modifiers: vec![FCurveModifier {
                enabled: true,
                influence: inf,
                restrict_start: None,
                restrict_end: None,
                kind: FCurveModifierKind::Cycles {
                    before_mode: RepeatMode::CycleOffset,
                    after_mode: RepeatMode::CycleOffset,
                    count_before: 0,
                    count_after: 0,
                },
            }],
            ..AnimatedChannel::default()
        };

        let ch_c0 = make_cycles_ch(0.0);
        assert!((eval_channel_ctx(&ch_c0, 0.0, &ctx_at(15.0)) - 0.2000).abs() < 1e-6);
        assert!((eval_channel_ctx(&ch_c0, 0.0, &ctx_at(25.0)) - 0.2000).abs() < 1e-6);

        let ch_c05 = make_cycles_ch(0.5);
        assert!((eval_channel_ctx(&ch_c05, 0.0, &ctx_at(15.0)) - 0.2500).abs() < 1e-6);
        assert!((eval_channel_ctx(&ch_c05, 0.0, &ctx_at(25.0)) - 0.3500).abs() < 1e-6);

        let ch_c1 = make_cycles_ch(1.0);
        assert!((eval_channel_ctx(&ch_c1, 0.0, &ctx_at(15.0)) - 0.3000).abs() < 1e-6);
        assert!((eval_channel_ctx(&ch_c1, 0.0, &ctx_at(25.0)) - 0.5000).abs() < 1e-6);

        // True Cubic Bezier solver test: P1=(0, 1), P2=(0, 1) => x(s) = s^3, so at u = 0.125, s = 0.5 => y(0.5) = 0.875!
        let k0 = CurveKey {
            frame: 0.0,
            value: 0.0,
            interp: KeyInterp::Bezier,
            out_tx: 0.0,
            out_ty: 1.0,
            in_tx: 0.67,
            in_ty: 1.0,
        };
        let k1 = CurveKey {
            frame: 80.0,
            value: 100.0,
            interp: KeyInterp::Linear,
            out_tx: 0.33,
            out_ty: 0.0,
            in_tx: 0.0,
            in_ty: 1.0,
        };
        let bez_val = eval_segment(&k0, &k1, 10.0); // u = 10 / 80 = 0.125 -> y = 87.5 (NOT smoothstep 4.30!)
        assert!(
            (bez_val - 87.5).abs() < 1e-5,
            "Cubic Bezier time-solver expected 87.5, got {bez_val}"
        );
    }

    #[test]
    fn v1_007_five_time_domains_cross_channel_deps_legacy_precedence_and_curve_sampler() {
        let empty = HashMap::new();
        // Fixture: sequence=25, clip_start=20 (clip_local=5), source_in=8 (source=13), comp_local=17, loop_start=22 (loop_local=3)
        let ctx = AnimationEvalContext {
            sequence_frame: 25.0,
            clip_local_frame: Some(5.0),
            source_frame: Some(13.0),
            comp_local_frame: Some(17.0),
            loop_start_frame: 22,
            loop_period_frames: Some(60),
            fps: 30.0,
            seed: 42,
            audio: None,
            prior_values: &empty,
        };

        let make_dom_ch = |domain: TimeDomain| AnimatedChannel {
            path: "exposure".into(),
            domain,
            driver: Some(MotionDriver::LinearDrift { velocity_per_sec: 30.0, offset: 0.0 }), // 1.0 unit per frame at 30fps
            ..AnimatedChannel::default()
        };

        let v_seq = eval_channel_ctx(&make_dom_ch(TimeDomain::Sequence), 0.0, &ctx);
        let v_clip = eval_channel_ctx(&make_dom_ch(TimeDomain::ClipLocal), 0.0, &ctx);
        let v_src = eval_channel_ctx(&make_dom_ch(TimeDomain::Source), 0.0, &ctx);
        let v_comp = eval_channel_ctx(&make_dom_ch(TimeDomain::Composition), 0.0, &ctx);
        let v_loop = eval_channel_ctx(&make_dom_ch(TimeDomain::LoopLocal), 0.0, &ctx);

        assert!((v_seq - 25.0).abs() < 1e-6);
        assert!((v_clip - 5.0).abs() < 1e-6);
        assert!((v_src - 13.0).abs() < 1e-6);
        assert!((v_comp - 17.0).abs() < 1e-6);
        assert!((v_loop - 3.0).abs() < 1e-6);
        let distinct: HashSet<i64> = [v_seq, v_clip, v_src, v_comp, v_loop]
            .into_iter()
            .map(|x| (x * 1000.0).round() as i64)
            .collect();
        assert_eq!(distinct.len(), 5, "All 5 TimeDomains must evaluate to distinct values!");

        // Cross-channel expression resolution (dependent listed BEFORE dependency) + legacy keyframe precedence
        let mut cg = EffectLayer::new(77, EffectKind::ColorGrade);
        cg.keyframes.push(KeyframeTrack {
            param: "exposure".into(),
            keyframes: vec![Keyframe {
                frame: 25,
                value: -99.0,
                easing: crate::keyframes::Easing::Linear,
                bezier: [0.42, 0.0, 0.58, 1.0],
            }],
        });
        cg.animated_channels = vec![
            AnimatedChannel {
                path: "brightness".into(),
                domain: TimeDomain::ClipLocal,
                driver: Some(MotionDriver::Expression {
                    source: "exposure * 0.5".into(),
                    period_frames: 60,
                }),
                ..AnimatedChannel::default()
            },
            AnimatedChannel {
                path: "exposure".into(),
                domain: TimeDomain::ClipLocal,
                driver: Some(MotionDriver::LinearDrift { velocity_per_sec: 6.0, offset: 0.2 }), // at f=5 -> 1.2
                ..AnimatedChannel::default()
            },
        ];
        assert!(validate_and_normalize_channels_for_layer(&mut cg, true).is_ok());

        let mut cg_eval = cg.clone();
        apply_channels_to_layer_ctx(&mut cg_eval, &ctx, None);
        let eval_map = cg_eval.evaluated_params(25);
        assert!((eval_map["exposure"] - 1.2).abs() < 1e-5, "AnimatedChannel must override legacy KeyframeTrack");
        assert!((eval_map["brightness"] - 0.6).abs() < 1e-5, "Cross-channel expression must resolve exposure=1.2 -> 0.6");

        // Cycle detection must reject A <-> B
        let mut cyc_layer = EffectLayer::new(78, EffectKind::ColorGrade);
        cyc_layer.animated_channels = vec![
            AnimatedChannel {
                path: "exposure".into(),
                driver: Some(MotionDriver::Expression { source: "contrast + 1".into(), period_frames: 30 }),
                ..AnimatedChannel::default()
            },
            AnimatedChannel {
                path: "contrast".into(),
                driver: Some(MotionDriver::Expression { source: "exposure + 1".into(), period_frames: 30 }),
                ..AnimatedChannel::default()
            },
        ];
        assert!(validate_and_normalize_channels_for_layer(&mut cyc_layer, true).is_err());

        // Batch curve sampler with unwrapped angular derivative across 360->0 seam!
        let mut ca = EffectLayer::new(79, EffectKind::ChromaticAberration);
        ca.animated_channels.push(AnimatedChannel {
            path: "angle_deg".into(),
            domain: TimeDomain::Sequence,
            driver: Some(MotionDriver::PhaseLoop {
                period_frames: 100,
                signed_cycles: 1,
                offset_turns: 0.0,
                scale: 360.0,
                wrap: true,
            }),
            ..AnimatedChannel::default()
        });
        let samples = sample_layer_channel_curve(&ca, "angle_deg", &[0.0, 50.0, 100.0], &ctx).unwrap();
        assert_eq!(samples.len(), 3);
        assert!((samples[0].evaluated - 0.0).abs() < 1e-5);
        assert!((samples[1].evaluated - 180.0).abs() < 1e-4);
        assert!((samples[2].evaluated - 0.0).abs() < 1e-5);
        // Unwrapped speed is +3.6 deg/frame everywhere including across the 360->0 wrap seam!
        for sp in &samples {
            assert!(
                (sp.derivative - 3.6).abs() < 1e-3,
                "Expected unwrapped derivative +3.6 deg/frame at frame {}, got {}",
                sp.frame,
                sp.derivative
            );
        }
    }

    #[test]
    fn v1_003_eng_02_recipe_compatibility_matrix() {
        let presets = builtin_motion_presets(60, 1);
        let find_p = |id: &str| presets.iter().find(|p| p.id == id).unwrap();

        let mut dither_bayer = EffectLayer::new(90, EffectKind::Dither);
        dither_bayer.dither_config.as_mut().unwrap().dither.algorithm = Algorithm::Bayer4;

        let mut dither_floyd = EffectLayer::new(91, EffectKind::Dither);
        dither_floyd.dither_config.as_mut().unwrap().dither.algorithm = Algorithm::FloydSteinberg;

        let mut dither_spec = EffectLayer::new(92, EffectKind::Dither);
        dither_spec.dither_config.as_mut().unwrap().dither.algorithm = Algorithm::SpectralPhosphor;

        let mut dither_rutt = EffectLayer::new(93, EffectKind::Dither);
        dither_rutt.dither_config.as_mut().unwrap().dither.algorithm = Algorithm::RuttEtraScanline;

        let mut dither_half = EffectLayer::new(94, EffectKind::Dither);
        dither_half.dither_config.as_mut().unwrap().dither.algorithm = Algorithm::HalftoneDot;

        // Reject incompatible recipes on Bayer4 & FloydSteinberg
        for bad_recipe in [
            "traveling_phosphor",
            "breathing_glow",
            "rutt_etra_travel",
            "ink_hatch_sweep",
            "fm_wave_drift",
            "halftone_spin",
        ] {
            let p = find_p(bad_recipe);
            assert!(
                resolve_recipe_for_layer(p, &dither_bayer).is_err(),
                "{bad_recipe} must be rejected on Bayer4"
            );
            assert!(
                resolve_recipe_for_layer(p, &dither_floyd).is_err(),
                "{bad_recipe} must be rejected on FloydSteinberg"
            );
        }

        // Accept pattern_scroll on Bayer4, reject on FloydSteinberg & SpectralPhosphor
        let ch_pat = resolve_recipe_for_layer(find_p("pattern_scroll"), &dither_bayer)
            .expect("pattern_scroll must accept Bayer4");
        assert_eq!(ch_pat.len(), 1);
        assert_eq!(ch_pat[0].path, "dither.pattern_offset_x");
        assert!(resolve_recipe_for_layer(find_p("pattern_scroll"), &dither_floyd).is_err());
        assert!(resolve_recipe_for_layer(find_p("pattern_scroll"), &dither_spec).is_err());

        // Accept traveling_phosphor & breathing_glow ONLY on SpectralPhosphor
        assert!(resolve_recipe_for_layer(find_p("traveling_phosphor"), &dither_spec).is_ok());
        assert!(resolve_recipe_for_layer(find_p("breathing_glow"), &dither_spec).is_ok());

        // Accept rutt_etra_travel on RuttEtraScanline
        assert!(resolve_recipe_for_layer(find_p("rutt_etra_travel"), &dither_rutt).is_ok());

        // Accept halftone_spin on HalftoneDot
        assert!(resolve_recipe_for_layer(find_p("halftone_spin"), &dither_half).is_ok());

        // Exhaustive check across ALL 53 Dither algorithms:
        // traveling_phosphor accepts ONLY SpectralPhosphor (1/53), rejects 52/53!
        let mut accepted_tp = 0usize;
        let mut accepted_re = 0usize;
        let mut accepted_ih = 0usize;
        let mut accepted_fm = 0usize;
        let mut accepted_ps = 0usize;
        let mut accepted_hs = 0usize;
        for &algo in Algorithm::ALL {
            let mut l = EffectLayer::new(200, EffectKind::Dither);
            l.dither_config.as_mut().unwrap().dither.algorithm = algo;
            if resolve_recipe_for_layer(find_p("traveling_phosphor"), &l).is_ok() {
                accepted_tp += 1;
            }
            if resolve_recipe_for_layer(find_p("rutt_etra_travel"), &l).is_ok() {
                accepted_re += 1;
            }
            if resolve_recipe_for_layer(find_p("ink_hatch_sweep"), &l).is_ok() {
                accepted_ih += 1;
            }
            if resolve_recipe_for_layer(find_p("fm_wave_drift"), &l).is_ok() {
                accepted_fm += 1;
            }
            if resolve_recipe_for_layer(find_p("pattern_scroll"), &l).is_ok() {
                accepted_ps += 1;
            }
            if resolve_recipe_for_layer(find_p("halftone_spin"), &l).is_ok() {
                accepted_hs += 1;
            }
        }
        assert_eq!(accepted_tp, 1);
        assert_eq!(accepted_re, 1);
        assert_eq!(accepted_ih, 1);
        assert_eq!(accepted_fm, 2);
        assert_eq!(accepted_ps, 15);
        assert_eq!(accepted_hs, 2);

        // Verify Registry `show_when` gates on Blur (`angle_deg`) and ChromaticAberration (`center_x`, `center_y`)
        let schemas = crate::registry::cached_effect_schemas();
        let blur_sc = schemas.iter().find(|s| s.kind == "Blur").unwrap();
        let blur_ang = blur_sc.params.iter().find(|p| p.id == "angle_deg").unwrap();
        assert!(blur_ang.show_when.as_ref().unwrap().values.iter().any(|v| v == "motion"));

        let ca_sc = schemas.iter().find(|s| s.kind == "ChromaticAberration").unwrap();
        for cid in ["center_x", "center_y"] {
            let cp = ca_sc.params.iter().find(|p| p.id == cid).unwrap();
            assert!(cp.show_when.as_ref().unwrap().values.iter().any(|v| v == "radial"));
        }
    }
}
