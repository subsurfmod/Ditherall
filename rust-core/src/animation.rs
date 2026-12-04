//! Unified Typed Animation Engine, Cubic Bezier Time-Solver, Procedural Drivers,
//! Sandboxed Expression Evaluator, Seamless Loop Verifier & Motion Presets
//! (Studio Redesign Part I §7 & Part II §§7–8, ST-17/ST-18/ST-21, MOT01..MOT05).

use crate::audio::AudioAnalysisFrame;
use crate::config::RenderConfig;
use crate::krita::CustomThresholdPattern;
use crate::nle::{apply_effect_layers_v2, EffectKind, EffectLayer};
use crate::render_core::RenderContext;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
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
    /// Blend factor `0.0..=1.0` applied cleanly over modifier output.
    pub influence: f64,
    /// Optional active frame window `[restrict_start, restrict_end]`.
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
/// Supports flat params (`"glow"`, `"phase_turns"`, `"opacity"`, `"mask.cx"`) AND
/// nested Dither/Spectral paths (`"dither.spread"`, `"dither.spectral.phase_offset_rad"`, etc.).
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
        }
    }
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
// 2. Cubic Bezier Time-Solver & Repeat Modes (Part I §7.1 & Part II §7.5)
// ---------------------------------------------------------------------------

/// Solve cubic Bezier `x(u) = t` for `u in [0, 1]` where `P0=(0,0), P1=(x1,y1), P2=(x2,y2), P3=(1,1)`
/// using bounded Newton-Raphson + bisection fallback, then return `y(u)`.
pub fn eval_cubic_bezier_time(t: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let x1 = x1.clamp(0.0, 1.0);
    let x2 = x2.clamp(0.0, 1.0);
    let bx = |u: f64| -> f64 {
        let m = 1.0 - u;
        3.0 * m * m * u * x1 + 3.0 * m * u * u * x2 + u * u * u
    };
    let dbx = |u: f64| -> f64 {
        let m = 1.0 - u;
        3.0 * m * m * x1 + 6.0 * m * u * (x2 - x1) + 3.0 * u * u * (1.0 - x2)
    };
    let by = |u: f64| -> f64 {
        let m = 1.0 - u;
        3.0 * m * m * u * y1 + 3.0 * m * u * u * y2 + u * u * u
    };

    let mut lo = 0.0f64;
    let mut hi = 1.0f64;
    let mut u = t;
    for _ in 0..12 {
        let err = bx(u) - t;
        if err.abs() < 1e-7 {
            return by(u);
        }
        if err < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
        let d = dbx(u);
        if d.abs() > 1e-6 {
            let cand = u - err / d;
            if cand > lo && cand < hi {
                u = cand;
                continue;
            }
        }
        u = 0.5 * (lo + hi);
    }
    by(u)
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
            let dt = b.frame - a.frame;
            if dt <= 1e-9 {
                return Some(b.value + cycle_offset_val);
            }
            let u = ((eff_f - a.frame) / dt).clamp(0.0, 1.0);
            let e = match a.interp {
                KeyInterp::Hold => 0.0,
                KeyInterp::Linear => u,
                KeyInterp::EaseIn => eval_cubic_bezier_time(u, 0.42, 0.0, 1.0, 1.0),
                KeyInterp::EaseOut => eval_cubic_bezier_time(u, 0.0, 0.0, 0.58, 1.0),
                KeyInterp::EaseInOut => eval_cubic_bezier_time(u, 0.42, 0.0, 0.58, 1.0),
                KeyInterp::Bezier => eval_cubic_bezier_time(u, a.out_tx, a.out_ty, b.in_tx, b.in_ty),
            };
            return Some(a.value + (b.value - a.value) * e + cycle_offset_val);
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
// 3. Pure-Rust Sandboxed Expression Evaluator (Part I §7.2, ST-21)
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
                if ch.is_ascii_alphanumeric() || ch == '_' {
                    i += 1;
                } else {
                    break;
                }
            }
            out.push(Tok::Ident(src[start..i].to_string()));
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
        match name {
            "time" => Ok(self.env.time),
            "local_time" => Ok(self.env.local_time),
            "frame" => Ok(self.env.frame),
            "period" => Ok(self.env.period),
            "loop_t" => Ok(self.env.loop_t),
            "base" => Ok(self.env.base),
            "pi" | "PI" => Ok(PI),
            "tau" | "TAU" => Ok(TAU),
            _ => Err(format!("Unknown expression variable '{name}'")),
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

/// Parse & evaluate a sandboxed expression safely. Returns finite f64 or readable error.
pub fn eval_sandboxed_expression(source: &str, env: ExprEnv) -> Result<f64, String> {
    let toks = tokenize_expr(source)?;
    if toks.is_empty() {
        return Err("Empty expression".into());
    }
    let mut p = ExprParser {
        toks: &toks,
        pos: 0,
        env,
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

// ---------------------------------------------------------------------------
// 4. Unified Channel Evaluation & Nested Parameter Binding (MOT01)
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

pub fn eval_channel(
    ch: &AnimatedChannel,
    base_value: f64,
    frame: u32,
    fps: f64,
    seed: u64,
    audio_frame: Option<AudioAnalysisFrame>,
    resolved_prev_layers: &HashMap<(u64, String), f64>,
) -> f64 {
    if !ch.enabled {
        return base_value;
    }
    // 1. Time modifiers (`Stepped` frame quantization + `Cycles` repeat configuration)
    let mut eff_frame = frame as f64;
    let mut before_mode = ch.repeat;
    let mut after_mode = ch.repeat;
    let mut count_before = 0u32;
    let mut count_after = 0u32;
    for m in &ch.modifiers {
        if !m.enabled { continue; }
        if let Some(rs) = m.restrict_start { if eff_frame < rs { continue; } }
        if let Some(re) = m.restrict_end { if eff_frame > re { continue; } }
        match &m.kind {
            FCurveModifierKind::Stepped { step_frames, offset_frames, start_frame, end_frame } => {
                let in_s = start_frame.map(|s| eff_frame >= s).unwrap_or(true);
                let in_e = end_frame.map(|e| eff_frame <= e).unwrap_or(true);
                if in_s && in_e {
                    let st = step_frames.max(1.0);
                    eff_frame = ((eff_frame - *offset_frames) / st).floor() * st + *offset_frames;
                }
            }
            FCurveModifierKind::Cycles { before_mode: bm, after_mode: am, count_before: cb, count_after: ca } => {
                before_mode = *bm;
                after_mode = *am;
                count_before = *cb;
                count_after = *ca;
            }
            _ => {}
        }
    }

    let eff_frame_i = eff_frame.round() as i64;
    let t_sec = eff_frame / fps.max(1.0);

    // 2. Keyframe curve evaluation (or base value when no manual keys exist — A09)
    let mut val = if !ch.keys.is_empty() {
        eval_curve_value_ex(&ch.keys, before_mode, after_mode, count_before, count_after, eff_frame)
            .unwrap_or(base_value)
    } else {
        base_value
    };

    // 3. Procedural driver / expression evaluation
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
                let turns = if *wrap {
                    loop_phase_turns(eff_frame_i, 0, pf, *signed_cycles as i64, *offset_turns)
                        .unwrap_or(0.0)
                } else {
                    unwrapped_loop_phase_turns(eff_frame_i, 0, pf, *signed_cycles as i64, *offset_turns)
                };
                turns * (*scale)
            }
            MotionDriver::LinearDrift { velocity_per_sec, offset } => t_sec * velocity_per_sec + offset,
            MotionDriver::Oscillator {
                wave,
                period_frames,
                cycles,
                amplitude,
                offset,
                phase_turns,
            } => {
                let pf = (*period_frames).max(1) as i64;
                let u = loop_phase_turns(eff_frame_i, 0, pf, *cycles as i64, *phase_turns).unwrap_or(0.0);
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
                let u = loop_phase_turns(eff_frame_i, 0, pf, 1, 0.0).unwrap_or(0.0);
                offset + amplitude * eval_periodic_noise(u, seed ^ *dseed, *harmonics)
            }
            MotionDriver::AudioEnvelope { band, depth, offset } => {
                let af = audio_frame.unwrap_or_default();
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
                let src_v = resolved_prev_layers
                    .get(&(*source_layer_id, source_param.clone()))
                    .copied()
                    .unwrap_or(0.0);
                offset + src_v * scale
            }
            MotionDriver::Expression { source, period_frames } => {
                let pf = (*period_frames).max(1) as f64;
                let env = ExprEnv {
                    time: t_sec,
                    local_time: t_sec,
                    frame: eff_frame,
                    period: pf / fps.max(1.0),
                    loop_t: eff_frame_i.rem_euclid(pf as i64) as f64 / pf,
                    base: val,
                    seed,
                };
                eval_sandboxed_expression(source, env).unwrap_or(val)
            }
        };

        val = match ch.combine {
            ChannelCombine::Replace => drv_val,
            ChannelCombine::Add => val + drv_val,
            ChannelCombine::Multiply => val * drv_val,
        };
    }

    // 4. Ordered Blender-like value F-Curve modifiers (respecting mute, restrict window, and influence — A11)
    for m in &ch.modifiers {
        if !m.enabled { continue; }
        let inf = m.influence.clamp(0.0, 1.0);
        if inf <= 0.0 { continue; }
        if let Some(rs) = m.restrict_start { if (frame as f64) < rs { continue; } }
        if let Some(re) = m.restrict_end { if (frame as f64) > re { continue; } }
        let target_v = match &m.kind {
            FCurveModifierKind::Generator { c0, c1, c2, additive } => {
                let poly = c0 + c1 * t_sec + c2 * t_sec * t_sec;
                if *additive { val + poly } else { poly }
            }
            FCurveModifierKind::Function { wave, amplitude, period_frames, cycles, phase_turns, offset, additive } => {
                let pf = (*period_frames).max(1) as i64;
                let u = loop_phase_turns(eff_frame_i, 0, pf, *cycles as i64, *phase_turns).unwrap_or(0.0);
                let w = offset + amplitude * eval_wave_sample(*wave, u);
                if *additive { val + w } else { w }
            }
            FCurveModifierKind::Noise { seed: nseed, scale_frames, strength, offset, octaves, periodic, period_frames, additive } => {
                let n = if *periodic {
                    let pf = (*period_frames).max(1) as i64;
                    let u = loop_phase_turns(eff_frame_i, 0, pf, 1, 0.0).unwrap_or(0.0);
                    eval_periodic_noise(u, seed ^ *nseed, (*octaves).clamp(1, 8))
                } else {
                    eval_deterministic_noise_1d(eff_frame / scale_frames.max(0.25), seed ^ *nseed, *octaves)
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
                let pf = (*period_frames).max(1) as f64;
                let env = ExprEnv {
                    time: t_sec,
                    local_time: t_sec,
                    frame: eff_frame,
                    period: pf / fps.max(1.0),
                    loop_t: eff_frame_i.rem_euclid(pf as i64) as f64 / pf,
                    base: val,
                    seed,
                };
                match eval_sandboxed_expression(source, env) {
                    Ok(ev) => if *additive { val + ev } else { ev },
                    Err(_) => val,
                }
            }
            FCurveModifierKind::Stepped { .. } | FCurveModifierKind::Cycles { .. } => val,
        };
        val = val + (target_v - val) * inf;
    }

    if let Some(lo) = ch.clamp_min {
        val = val.max(lo);
    }
    if let Some(hi) = ch.clamp_max {
        val = val.min(hi);
    }
    if val.is_finite() { val } else { base_value }
}

/// Apply all `AnimatedChannel`s on a cloned `EffectLayer` (both flat `params` AND nested `dither_config` / `spectral_config`!).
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
    let channels = layer.animated_channels.clone();
    for ch in &channels {
        if !ch.enabled || ch.path.is_empty() {
            continue;
        }
        let base = read_layer_param_path(layer, &ch.path).unwrap_or(0.0);
        let evaluated = eval_channel(ch, base, frame, fps, seed ^ layer.id, audio_frame, resolved_cache);
        write_layer_param_path(layer, &ch.path, evaluated);
        resolved_cache.insert((layer.id, ch.path.clone()), evaluated);
    }
}

pub fn read_layer_param_path(layer: &EffectLayer, path: &str) -> Option<f64> {
    if path == "opacity" {
        return Some(layer.opacity as f64);
    }
    if let Some(rest) = path.strip_prefix("mask.") {
        return match rest {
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
    if let Some(raw_rest) = path.strip_prefix("dither.") {
        let rest = raw_rest.strip_prefix("dither.").unwrap_or(raw_rest);
        let dc = layer.dither_config.as_ref()?;
        if let Some(srest) = rest.strip_prefix("spectral.") {
            let sp = dc.dither.spectral.as_ref()?;
            return match srest {
                "phase_offset_rad" => Some(sp.phase_offset_rad as f64),
                "fine_phase_offset_rad" => Some(sp.fine_phase_offset_rad as f64),
                "phase_amplitude_rad" => Some(sp.phase_amplitude_rad as f64),
                "coarse_phase_amplitude_rad" => Some(sp.coarse_phase_amplitude_rad as f64),
                "fine_phase_amplitude_rad" => Some(sp.fine_phase_amplitude_rad as f64),
                "background_spacing_px" => Some(sp.background_spacing_px as f64),
                "highlight_spacing_px" => Some(sp.highlight_spacing_px as f64),
                "line_width_px" => Some(sp.line_width_px as f64),
                "fine_width_px" => Some(sp.fine_width_px as f64),
                "angle_deg" => Some(sp.angle_deg as f64),
                "density_gamma" => Some(sp.density_gamma as f64),
                "density_mix" => Some(sp.density_mix as f64),
                "emission_gain" => Some(sp.emission_gain as f64),
                "background_trace_gain" => Some(sp.background_trace_gain as f64),
                "core_whitening" => Some(sp.core_whitening as f64),
                "color_gamma" => Some(sp.color_gamma as f64),
                "jitter_px" => Some(sp.jitter_px as f64),
                "wander_px" => Some(sp.wander_px as f64),
                "dropout" => Some(sp.dropout as f64),
                "stipple_amount" => Some(sp.stipple_amount as f64),
                "glow.strength" | "glow_strength" => Some(sp.glow.strength as f64),
                "glow.threshold" | "glow_threshold" => Some(sp.glow.threshold as f64),
                "glow.knee" | "glow_knee" => Some(sp.glow.knee as f64),
                "glow.exposure_ev" | "exposure_ev" => Some(sp.glow.exposure_ev as f64),
                _ => None,
            };
        }
        return match rest {
            "spread" => Some(dc.dither.spread as f64),
            "threshold_bias" => Some(dc.dither.threshold_bias as f64),
            "phase_turns" => Some(dc.dither.phase_turns as f64),
            "halftone_angle" => Some(dc.dither.halftone_angle as f64),
            "halftone_cell" => Some(dc.dither.halftone_cell as f64),
            "halftone_softness" => Some(dc.dither.halftone_softness as f64),
            "halftone_dot_gain" => Some(dc.dither.halftone_dot_gain as f64),
            "error_strength" => Some(dc.dither.error_strength as f64),
            "error_limit" => Some(dc.dither.error_limit as f64),
            "noise_jitter" => Some(dc.dither.noise_jitter as f64),
            "pattern_scale" => Some(dc.dither.pattern_scale as f64),
            "pattern_offset_x" => Some(dc.dither.pattern_offset_x as f64),
            "pattern_offset_y" => Some(dc.dither.pattern_offset_y as f64),
            "adjust.pixel_scale" => Some(dc.adjust.pixel_scale as f64),
            "adjust.exposure" => Some(dc.adjust.exposure as f64),
            "adjust.brightness" => Some(dc.adjust.brightness as f64),
            "adjust.contrast" => Some(dc.adjust.contrast as f64),
            "adjust.gamma" => Some(dc.adjust.gamma as f64),
            "adjust.saturation" => Some(dc.adjust.saturation as f64),
            "adjust.hue_shift" => Some(dc.adjust.hue_shift as f64),
            "adjust.sharpen" => Some(dc.adjust.sharpen as f64),
            "adjust.blur" => Some(dc.adjust.blur as f64),
            "adjust.sobel_edge_mix" => Some(dc.adjust.sobel_edge_mix as f64),
            _ => None,
        };
    }
    let key = path.strip_prefix("params.").unwrap_or(path);
    if let Some(&v) = layer.params.get(key) {
        return Some(v as f64);
    }
    // Fall back to authoritative schema default when param hasn't been explicitly written yet
    let kind_str = serde_json::to_value(layer.kind)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default();
    for sc in crate::registry::build_effect_schemas() {
        if sc.kind == kind_str {
            for p in sc.params {
                if p.id == key {
                    return p.default_num.map(|d| d as f64);
                }
            }
            break;
        }
    }
    None
}

pub fn write_layer_param_path(layer: &mut EffectLayer, path: &str, value: f64) {
    let vf = value as f32;
    if path == "opacity" {
        layer.opacity = vf.clamp(0.0, 1.0);
        return;
    }
    if let Some(rest) = path.strip_prefix("mask.") {
        match rest {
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
    if let Some(raw_rest) = path.strip_prefix("dither.") {
        let rest = raw_rest.strip_prefix("dither.").unwrap_or(raw_rest);
        if let Some(ref mut dc) = layer.dither_config {
            if let Some(srest) = rest.strip_prefix("spectral.") {
                if let Some(ref mut sp) = dc.dither.spectral {
                    match srest {
                        "phase_offset_rad" => sp.phase_offset_rad = vf,
                        "fine_phase_offset_rad" => sp.fine_phase_offset_rad = vf,
                        "phase_amplitude_rad" => sp.phase_amplitude_rad = vf.clamp(0.0, 40.0),
                        "coarse_phase_amplitude_rad" => sp.coarse_phase_amplitude_rad = vf.clamp(0.0, 40.0),
                        "fine_phase_amplitude_rad" => sp.fine_phase_amplitude_rad = vf.clamp(0.0, 40.0),
                        "background_spacing_px" => sp.background_spacing_px = vf.clamp(2.0, 240.0),
                        "highlight_spacing_px" => sp.highlight_spacing_px = vf.clamp(1.5, 64.0),
                        "line_width_px" => sp.line_width_px = vf.clamp(0.3, 12.0),
                        "fine_width_px" => sp.fine_width_px = vf.clamp(0.3, 12.0),
                        "angle_deg" => sp.angle_deg = vf,
                        "density_gamma" => sp.density_gamma = vf.clamp(0.2, 4.0),
                        "density_mix" => sp.density_mix = vf.clamp(0.0, 1.0),
                        "emission_gain" => sp.emission_gain = vf.clamp(0.0, 12.0),
                        "background_trace_gain" => sp.background_trace_gain = vf.clamp(0.0, 4.0),
                        "core_whitening" => sp.core_whitening = vf.clamp(0.0, 1.0),
                        "color_gamma" => sp.color_gamma = vf.clamp(0.2, 3.0),
                        "jitter_px" => sp.jitter_px = vf.clamp(0.0, 16.0),
                        "wander_px" => sp.wander_px = vf.clamp(0.0, 24.0),
                        "dropout" => sp.dropout = vf.clamp(0.0, 1.0),
                        "stipple_amount" => sp.stipple_amount = vf.clamp(0.0, 2.0),
                        "glow.strength" | "glow_strength" => sp.glow.strength = vf.clamp(0.0, 6.0),
                        "glow.threshold" | "glow_threshold" => sp.glow.threshold = vf.clamp(0.0, 1.0),
                        "glow.knee" | "glow_knee" => sp.glow.knee = vf.clamp(0.0, 1.0),
                        "glow.exposure_ev" | "exposure_ev" => sp.glow.exposure_ev = vf.clamp(-4.0, 4.0),
                        _ => {}
                    }
                }
                return;
            }
            match rest {
                "spread" => dc.dither.spread = vf.clamp(0.0, 4.0),
                "threshold_bias" => dc.dither.threshold_bias = vf.clamp(-0.5, 0.5),
                "phase_turns" => dc.dither.phase_turns = vf,
                "halftone_angle" => dc.dither.halftone_angle = vf.rem_euclid(360.0),
                "halftone_cell" => dc.dither.halftone_cell = vf.clamp(2.0, 64.0),
                "halftone_softness" => dc.dither.halftone_softness = vf.clamp(0.0, 1.0),
                "halftone_dot_gain" => dc.dither.halftone_dot_gain = vf.clamp(-0.5, 0.5),
                "error_strength" => dc.dither.error_strength = vf.clamp(0.0, 2.0),
                "error_limit" => dc.dither.error_limit = vf.clamp(0.2, 4.0),
                "noise_jitter" => dc.dither.noise_jitter = vf.clamp(0.0, 0.5),
                "pattern_scale" => dc.dither.pattern_scale = (vf.round() as i32).clamp(1, 8) as u32,
                "pattern_offset_x" => dc.dither.pattern_offset_x = vf.round() as i32,
                "pattern_offset_y" => dc.dither.pattern_offset_y = vf.round() as i32,
                "adjust.pixel_scale" => dc.adjust.pixel_scale = (vf.round() as i32).clamp(1, 16) as u32,
                "adjust.exposure" => dc.adjust.exposure = vf.clamp(-4.0, 4.0),
                "adjust.brightness" => dc.adjust.brightness = vf.clamp(-1.0, 1.0),
                "adjust.contrast" => dc.adjust.contrast = vf.clamp(-1.0, 1.0),
                "adjust.gamma" => dc.adjust.gamma = vf.clamp(0.2, 3.0),
                "adjust.saturation" => dc.adjust.saturation = vf.clamp(-1.0, 2.0),
                "adjust.hue_shift" => dc.adjust.hue_shift = ((vf + 180.0).rem_euclid(360.0)) - 180.0,
                "adjust.sharpen" => dc.adjust.sharpen = vf.clamp(0.0, 2.0),
                "adjust.blur" => dc.adjust.blur = vf.clamp(0.0, 8.0),
                "adjust.sobel_edge_mix" => dc.adjust.sobel_edge_mix = vf.clamp(0.0, 1.0),
                _ => {}
            }
        }
        return;
    }
    let key = path.strip_prefix("params.").unwrap_or(path);
    // Wrap angular hue_shift smoothly into [-180, 180) so 360-degree phase loops close seamlessly!
    let final_v = if key == "hue_shift" {
        ((vf + 180.0).rem_euclid(360.0)) - 180.0
    } else {
        vf
    };
    layer.params.insert(key.to_string(), final_v);
    // Keep standalone SpectralPhosphor `spectral_config` synchronized too!
    if layer.kind == EffectKind::SpectralPhosphor {
        if let Some(ref mut sp) = layer.spectral_config {
            match key {
                "phase_offset_rad" => sp.phase_offset_rad = final_v,
                "fine_phase_offset_rad" => sp.fine_phase_offset_rad = final_v,
                "glow_strength" => sp.glow.strength = final_v.clamp(0.0, 6.0),
                "emission_gain" => sp.emission_gain = final_v.clamp(0.0, 12.0),
                "angle_deg" => sp.angle_deg = final_v,
                _ => {}
            }
        }
    }
}

/// Strictly validate that `path` is a real numeric animatable property on `layer` (rejects unknown / mismatched paths — ANI-02 / A13 / A15!).
/// Returns `(base_value, min_opt, max_opt)` when valid.
pub fn validate_channel_path_for_layer(layer: &EffectLayer, path: &str) -> Result<(f64, Option<f64>, Option<f64>), String> {
    if path.trim().is_empty() {
        return Err("Animation channel path cannot be empty".into());
    }
    if path == "opacity" {
        return Ok((layer.opacity as f64, Some(0.0), Some(1.0)));
    }
    if let Some(rest) = path.strip_prefix("mask.") {
        return match rest {
            "cx" | "cy" | "low" | "high" | "feather" => Ok((read_layer_param_path(layer, path).unwrap_or(0.5), Some(0.0), Some(1.0))),
            "rx" | "ry" => Ok((read_layer_param_path(layer, path).unwrap_or(0.35), Some(0.01), Some(1.0))),
            _ => Err(format!("Unknown mask animation path '{}'", path)),
        };
    }
    if let Some(raw_rest) = path.strip_prefix("dither.") {
        if layer.kind != EffectKind::Dither {
            return Err(format!("Path '{}' is only valid on Dither Engine effects (got {:?})", path, layer.kind));
        }
        let rest = raw_rest.strip_prefix("dither.").unwrap_or(raw_rest);
        if rest.starts_with("spectral.") {
            let is_spec = layer
                .dither_config
                .as_ref()
                .map(|dc| dc.dither.algorithm == crate::config::Algorithm::SpectralPhosphor)
                .unwrap_or(false);
            if !is_spec {
                return Err(format!("Path '{}' requires Dither algorithm SpectralPhosphor", path));
            }
        }
        if let Some(base) = read_layer_param_path(layer, path) {
            return Ok((base, None, None));
        }
        return Err(format!("Unknown Dither animation path '{}'", path));
    }
    let key = path.strip_prefix("params.").unwrap_or(path);
    let kind_str = serde_json::to_value(layer.kind)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default();
    for sc in crate::registry::build_effect_schemas() {
        if sc.kind == kind_str {
            for p in sc.params {
                if p.id == key {
                    if matches!(p.kind.as_str(), "float" | "int") {
                        let base = layer.params.get(key).copied().or(p.default_num).unwrap_or(0.0) as f64;
                        return Ok((base, Some(p.min as f64), Some(p.max as f64)));
                    }
                    return Err(format!("Property '{}' on {} is not numeric", key, kind_str));
                }
            }
            break;
        }
    }
    Err(format!("Unknown property '{}' on effect '{}' ({:?})", path, layer.name, layer.kind))
}

/// Filter a `MotionPresetSpec`'s channels strictly to those valid for `layer` (kind + Dither algorithm),
/// ensuring zero no-op or mismatched paths are ever attached (ANI-06 / A16 / A17).
pub fn filter_preset_channels_for_layer(preset: &MotionPresetSpec, layer: &EffectLayer) -> Vec<AnimatedChannel> {
    preset
        .channels
        .iter()
        .filter(|ch| validate_channel_path_for_layer(layer, &ch.path).is_ok())
        .cloned()
        .collect()
}

// ---------------------------------------------------------------------------
// 5. Ready-to-Use Seamless Motion Presets (Part I §7.3 & Part II §7.3, MOT05)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MotionPresetSpec {
    pub id: String,
    pub name: String,
    pub description: String,
    pub target_kinds: Vec<String>,
    pub exact_loop: bool,
    pub channels: Vec<AnimatedChannel>,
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
            target_kinds: vec!["Bloom".into(), "SpectralPhosphor".into(), "Dither".into(), "RuttEtra".into()],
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
                AnimatedChannel {
                    path: "glow".into(),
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
                    clamp_max: Some(2.5),
                    ..AnimatedChannel::default()
                },
            ],
        },
        MotionPresetSpec {
            id: "crt_roll".into(),
            name: "CRT Scanline Roll".into(),
            description: "Seamless vertical CRT scanline phase roll".into(),
            target_kinds: vec!["CrtScanlines".into()],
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
            id: "rgb_phase_dance".into(),
            name: "RGB Chromatic Orbit".into(),
            description: "360° seamless chromatic aberration angle orbit".into(),
            target_kinds: vec!["ChromaticAberration".into()],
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
// 6. Seamless Loop Validator (Part I §7.3 & Part II §7.9, MOT04)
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

/// Honestly verify whether `layers` over static `src` closes seamlessly over `period_frames` at `fps`.
/// Compares `frame 0` vs virtual `frame N` (NEVER encoding duplicate frame N!) and inspects `N-1 -> 0`
/// continuity versus `0 -> 1` motion step. Flags stateful history effects honestly!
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
    let n = period_frames.max(2);
    let mut stateful_layers = Vec::new();
    let mut notes = Vec::new();
    let mut nonperiodic_channels = Vec::new();
    for l in layers {
        if !l.enabled {
            continue;
        }
        if matches!(
            l.kind,
            EffectKind::Datamosh
                | EffectKind::VideoFeedback
                | EffectKind::SlitScan
                | EffectKind::RgbTimeSplit
                | EffectKind::FrameHold
                | EffectKind::ReactionDiffusion
        ) {
            stateful_layers.push(format!("{} ({:?})", l.name, l.kind));
        }
        for ch in &l.animated_channels {
            if !ch.enabled { continue; }
            if matches!(ch.driver, Some(MotionDriver::LinearDrift { .. } | MotionDriver::AudioEnvelope { .. })) {
                nonperiodic_channels.push(format!("{}.{}", l.name, ch.path));
            }
            for m in &ch.modifiers {
                if !m.enabled || m.influence <= 0.0 { continue; }
                match &m.kind {
                    FCurveModifierKind::Noise { periodic: false, .. } => {
                        nonperiodic_channels.push(format!("{}.{} (non-periodic noise)", l.name, ch.path));
                    }
                    FCurveModifierKind::Noise { periodic: true, period_frames, .. }
                        if *period_frames == 0 || n % (*period_frames) != 0 =>
                    {
                        nonperiodic_channels.push(format!("{}.{} (noise period {} does not divide {})", l.name, ch.path, period_frames, n));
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

    let f0 = render_at(0);
    let f1 = render_at(1);
    let flast = render_at(n - 1);
    let fvirt = render_at(n);

    let cmp = |a: &[u8], b: &[u8]| -> (u8, f64) {
        let mut max_d = 0u8;
        let mut sum = 0u64;
        for (&x, &y) in a.iter().zip(b.iter()) {
            let d = x.abs_diff(y);
            if d > max_d { max_d = d; }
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
                "Verified exact closure: frame 0 == virtual frame {n} (max diff {ep_max}/255); encode frames 0..{}",
                n - 1
            ));
        } else {
            notes.push("Endpoints match, but no frame-to-frame motion was detected yet (add a Motion Driver)".into());
        }
        LoopCertification::ExactSeamless
    } else {
        notes.push(format!(
            "Seam discontinuity detected: frame 0 vs virtual frame {n} differs (max {ep_max}/255, MAE {ep_mae:.2})"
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
