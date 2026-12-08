//! Typed Signal Architecture, Spatial Field Bindings, Procedural Field Generators,
//! Signal Oscillator (AM/PM/Integrated FM/Ring/Hard Sync), Wavefolder/Shaper,
//! Signal Mixer/Math, and Signal Colour Encoder (Roadmap SYN-002..SYN-013).

use std::collections::HashMap;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::color::{linear_to_srgb_u8, srgb_u8_to_linear};
use crate::compositor::GeneratorKind;
use crate::render_core::RenderContext;

/// Finite guard preventing NaN / Inf from propagating through synthesis chains or feedback (SYN-002).
#[inline]
pub fn finite_guard(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

/// Canonical Euclidean fractional part `fract(p) in [0, 1)` — never truncates negative phases (SYN-006 / R08).
#[inline]
pub fn phase_fract(p: f64) -> f64 {
    p - p.floor()
}

/// Canonical Euclidean modulo `mod_e(a, m) in [0, m)` for `m > 0` (SYN-009 / R12).
#[inline]
pub fn mod_e(a: f32, m: f32) -> f32 {
    let m = m.abs().max(1e-6);
    a - m * (a / m).floor()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FieldChannel {
    #[default]
    Luma,
    LinearLuma,
    SignedLuma,
    Red,
    Green,
    Blue,
    Alpha,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FieldCombine {
    #[default]
    Add,
    Multiply,
    Replace,
    Min,
    Max,
    Subtract,
    Difference,
    DivideSafe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FieldAddress {
    #[default]
    Clamp,
    Repeat,
    Mirror,
    Zero,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FieldFilter {
    #[default]
    Nearest,
    Linear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FieldCoordSpace {
    #[default]
    Project,
    LayerLocal,
    SourceUv,
    CarrierLocal,
    OutputPx,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FieldReduction {
    #[default]
    None,
    Mean,
    Percentile90,
    Max,
    Centroid,
    MotionEnergy,
}

/// Typed spatial modulation route attached to an `EffectLayer` parameter (SYN-003, CC-06..CC-08).
/// Multiple routes targeting the same `param_id` evaluate in exact serialized order!
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FieldBinding {
    /// Stable opaque route ID (survives reorder/rename/duplication — CC-04).
    pub id: String,
    /// Target canonical parameter id (e.g. `"spread"`, `"threshold_bias"`, `"phase_turns"`, `"gain"`, `"strength"`).
    pub param_id: String,
    /// Optional structured PropertyRef targeting nested subobjects (e.g. ModulationStudio carriers).
    pub target_ref: Option<crate::creative_control::PropertyRef>,
    /// Source ImageLayer ID in the active composition (`0` = current effect input image).
    pub source_layer_id: u64,
    /// Optional named intermediate source port (e.g. `"input_luma"`, `"edge_sobel"`, `"carrier:c_a:waveform"`).
    pub source_port: String,
    pub channel: FieldChannel,
    pub coord_space: FieldCoordSpace,
    pub filter: FieldFilter,
    pub in_min: f32,
    pub in_max: f32,
    pub out_min: f32,
    pub out_max: f32,
    pub out_of_range: crate::creative_control::OutOfRangePolicy,
    pub response_curve: Option<crate::creative_control::ResponseCurve>,
    pub gain: f32,
    pub offset: f32,
    pub invert: bool,
    /// Modulation strength; `0.0` MUST be exact identity (R03 / CC-T08).
    pub strength: f32,
    pub combine: FieldCombine,
    pub address: FieldAddress,
    /// Optional separate route mask source layer (`0` = unmasked, full influence).
    pub mask_source_id: u64,
    pub time_domain: String,
    pub delay_frames: u32,
    /// Explicit spatial-to-uniform reduction policy (never accidentally single-pixel!).
    pub reduction: FieldReduction,
    pub debug_name: String,
    pub enabled: bool,
}

impl Default for FieldBinding {
    fn default() -> Self {
        Self {
            id: "route_1".into(),
            param_id: "spread".into(),
            target_ref: None,
            source_layer_id: 0,
            source_port: String::new(),
            channel: FieldChannel::Luma,
            coord_space: FieldCoordSpace::Project,
            filter: FieldFilter::Linear,
            in_min: 0.0,
            in_max: 1.0,
            out_min: -1.0,
            out_max: 1.0,
            out_of_range: crate::creative_control::OutOfRangePolicy::Clamp,
            response_curve: None,
            gain: 1.0,
            offset: 0.0,
            invert: false,
            strength: 0.5,
            combine: FieldCombine::Add,
            address: FieldAddress::Clamp,
            mask_source_id: 0,
            time_domain: "composition".into(),
            delay_frames: 0,
            reduction: FieldReduction::None,
            debug_name: String::new(),
            enabled: true,
        }
    }
}

/// Single-channel floating-point spatial field (`w * h` samples, signed values allowed, no implicit gamma).
#[derive(Debug, Clone)]
pub struct ScalarField {
    pub width: u32,
    pub height: u32,
    pub data: Vec<f32>,
}

impl ScalarField {
    pub fn constant(w: u32, h: u32, val: f32) -> Self {
        let v = finite_guard(val, 0.0);
        Self {
            width: w,
            height: h,
            data: vec![v; (w as usize).saturating_mul(h as usize)],
        }
    }

    pub fn from_rgba(rgba: &[u8], w: u32, h: u32, channel: FieldChannel) -> Self {
        let n = (w as usize).saturating_mul(h as usize);
        let mut data = vec![0.0f32; n];
        if rgba.len() < n * 4 {
            return Self { width: w, height: h, data };
        }
        data.par_iter_mut().enumerate().for_each(|(i, dst)| {
            let p = i * 4;
            let r = rgba[p] as f32 * (1.0 / 255.0);
            let g = rgba[p + 1] as f32 * (1.0 / 255.0);
            let b = rgba[p + 2] as f32 * (1.0 / 255.0);
            let a = rgba[p + 3] as f32 * (1.0 / 255.0);
            *dst = match channel {
                FieldChannel::Luma => 0.2126 * r + 0.7152 * g + 0.0722 * b,
                FieldChannel::LinearLuma => {
                    let lr = crate::color::srgb_to_linear(r);
                    let lg = crate::color::srgb_to_linear(g);
                    let lb = crate::color::srgb_to_linear(b);
                    0.2126 * lr + 0.7152 * lg + 0.0722 * lb
                }
                FieldChannel::SignedLuma => (0.2126 * r + 0.7152 * g + 0.0722 * b) * 2.0 - 1.0,
                FieldChannel::Red => r,
                FieldChannel::Green => g,
                FieldChannel::Blue => b,
                FieldChannel::Alpha => a,
            };
        });
        Self { width: w, height: h, data }
    }

    #[inline]
    pub fn sample_px(&self, x: i32, y: i32, address: FieldAddress) -> f32 {
        if self.width == 0 || self.height == 0 || self.data.is_empty() {
            return 0.0;
        }
        let wi = self.width as i32;
        let hi = self.height as i32;
        let (sx, sy) = match address {
            FieldAddress::Zero => {
                if x < 0 || x >= wi || y < 0 || y >= hi {
                    return 0.0;
                }
                (x as usize, y as usize)
            }
            FieldAddress::Clamp => (x.clamp(0, wi - 1) as usize, y.clamp(0, hi - 1) as usize),
            FieldAddress::Repeat => (x.rem_euclid(wi) as usize, y.rem_euclid(hi) as usize),
            FieldAddress::Mirror => {
                let mx = {
                    let p = x.rem_euclid(wi * 2);
                    if p >= wi { wi * 2 - 1 - p } else { p }
                };
                let my = {
                    let p = y.rem_euclid(hi * 2);
                    if p >= hi { hi * 2 - 1 - p } else { p }
                };
                (mx.clamp(0, wi - 1) as usize, my.clamp(0, hi - 1) as usize)
            }
        };
        finite_guard(self.data[sy * self.width as usize + sx], 0.0)
    }

    /// Sample normalized coordinates `(u, v) in [0, 1]` using nearest/clamped lookup matching target dimensions.
    #[inline]
    pub fn sample_aligned(&self, x: u32, y: u32, dst_w: u32, dst_h: u32, address: FieldAddress) -> f32 {
        if self.width == dst_w && self.height == dst_h {
            return self.sample_px(x as i32, y as i32, address);
        }
        let sx = ((x as f32 + 0.5) * self.width as f32 / dst_w.max(1) as f32).floor() as i32;
        let sy = ((y as f32 + 0.5) * self.height as f32 / dst_h.max(1) as f32).floor() as i32;
        self.sample_px(sx, sy, address)
    }

    /// Sample aligned with explicit pixel-center bilinear or nearest filter (`CC-08`, `CC-T12`).
    #[inline]
    pub fn sample_aligned_filtered(
        &self,
        x: u32,
        y: u32,
        dst_w: u32,
        dst_h: u32,
        address: FieldAddress,
        filter: FieldFilter,
    ) -> f32 {
        if filter == FieldFilter::Nearest || (self.width == dst_w && self.height == dst_h) {
            return self.sample_aligned(x, y, dst_w, dst_h, address);
        }
        let fx = (x as f32 + 0.5) * self.width as f32 / dst_w.max(1) as f32 - 0.5;
        let fy = (y as f32 + 0.5) * self.height as f32 / dst_h.max(1) as f32 - 0.5;
        let x0 = fx.floor() as i32;
        let y0 = fy.floor() as i32;
        let tx = (fx - x0 as f32).clamp(0.0, 1.0);
        let ty = (fy - y0 as f32).clamp(0.0, 1.0);
        let c00 = self.sample_px(x0, y0, address);
        let c10 = self.sample_px(x0 + 1, y0, address);
        let c01 = self.sample_px(x0, y0 + 1, address);
        let c11 = self.sample_px(x0 + 1, y0 + 1, address);
        let top = c00 + (c10 - c00) * tx;
        let bot = c01 + (c11 - c01) * tx;
        finite_guard(top + (bot - top) * ty, 0.0)
    }

    /// Explicit spatial-to-uniform scalar reduction (`CC-08`, `CC-T13`) — never accidentally samples 1 pixel!
    pub fn reduce(&self, mode: FieldReduction) -> f32 {
        if self.data.is_empty() {
            return 0.0;
        }
        match mode {
            FieldReduction::None | FieldReduction::Mean => {
                let sum: f64 = self.data.iter().map(|&v| finite_guard(v, 0.0) as f64).sum();
                (sum / self.data.len() as f64) as f32
            }
            FieldReduction::Max => {
                self.data
                    .iter()
                    .fold(f32::NEG_INFINITY, |acc, &v| acc.max(finite_guard(v, 0.0)))
            }
            FieldReduction::Percentile90 => {
                let step = (self.data.len() / 4096).max(1);
                let mut samp: Vec<f32> = self
                    .data
                    .iter()
                    .step_by(step)
                    .map(|&v| finite_guard(v, 0.0))
                    .collect();
                samp.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                let idx = ((samp.len() as f32 * 0.90) as usize).min(samp.len().saturating_sub(1));
                samp.get(idx).copied().unwrap_or(0.0)
            }
            FieldReduction::Centroid => {
                let w = self.width.max(1) as f64;
                let mut wx = 0.0f64;
                let mut wsum = 0.0f64;
                for (i, &v) in self.data.iter().enumerate() {
                    let wt = finite_guard(v, 0.0).max(0.0) as f64;
                    let x = (i as u32 % self.width.max(1)) as f64 / w;
                    wx += x * wt;
                    wsum += wt;
                }
                if wsum > 1e-9 { (wx / wsum) as f32 } else { 0.5 }
            }
            FieldReduction::MotionEnergy => {
                let sum_sq: f64 = self
                    .data
                    .iter()
                    .map(|&v| {
                        let f = finite_guard(v, 0.0) as f64;
                        f * f
                    })
                    .sum();
                (sum_sq / self.data.len() as f64).sqrt() as f32
            }
        }
    }
}

/// Evaluate a single `FieldBinding` at one sample with optional route mask (`CC-06`, `CC-07`, `CC-T08..T11`).
#[inline]
pub fn evaluate_field_binding_masked(base: f32, raw_m: f32, mask_val: f32, b: &FieldBinding) -> f32 {
    let eff_s = finite_guard(b.strength, 0.0) * finite_guard(mask_val, 1.0).clamp(0.0, 1.0);
    if !b.enabled || eff_s.abs() <= 1e-6 {
        return base;
    }
    let m = finite_guard(raw_m, 0.0);
    let span = b.in_max - b.in_min;
    let raw_u = if span.abs() <= 1e-6 {
        if m >= b.in_min { 1.0 } else { 0.0 }
    } else {
        (m - b.in_min) / span
    };
    let mut u = match b.out_of_range {
        crate::creative_control::OutOfRangePolicy::Clamp => raw_u.clamp(0.0, 1.0),
        crate::creative_control::OutOfRangePolicy::Extrapolate => raw_u,
        crate::creative_control::OutOfRangePolicy::Wrap => raw_u.rem_euclid(1.0),
        crate::creative_control::OutOfRangePolicy::Mirror => {
            let p = raw_u.rem_euclid(2.0);
            if p > 1.0 { 2.0 - p } else { p }
        }
    };
    if b.invert {
        u = 1.0 - u;
    }
    if let Some(ref curve) = b.response_curve {
        u = curve.evaluate(u);
    }
    let g = finite_guard(b.gain, 1.0);
    let off = finite_guard(b.offset, 0.0);
    let q = (b.out_min + (b.out_max - b.out_min) * u) * g + off;
    let out = match b.combine {
        FieldCombine::Add => base + eff_s * q,
        FieldCombine::Subtract => base - eff_s * q,
        FieldCombine::Multiply => base * (1.0 + eff_s * (q - 1.0)),
        FieldCombine::Replace => {
            let t = eff_s.clamp(0.0, 1.0);
            base + (q - base) * t
        }
        FieldCombine::Min => {
            let t = eff_s.clamp(0.0, 1.0);
            base + (base.min(q) - base) * t
        }
        FieldCombine::Max => {
            let t = eff_s.clamp(0.0, 1.0);
            base + (base.max(q) - base) * t
        }
        FieldCombine::Difference => {
            let t = eff_s.clamp(0.0, 1.0);
            base + ((base - q).abs() - base) * t
        }
        FieldCombine::DivideSafe => {
            let denom = if q.abs() < 1e-4 {
                if q < 0.0 { -1e-4 } else { 1e-4 }
            } else {
                q
            };
            let t = eff_s.clamp(0.0, 1.0);
            base + ((base / denom) - base) * t
        }
    };
    finite_guard(out, base)
}

/// Evaluate a single `FieldBinding` at one sample using the exact §4.2 contract (`CC-T08..T10`).
#[inline]
pub fn evaluate_field_binding(base: f32, raw_m: f32, b: &FieldBinding) -> f32 {
    evaluate_field_binding_masked(base, raw_m, 1.0, b)
}

/// Resolved ordered stack of multiple `FieldBinding` routes targeting one parameter (`CC-06`, `CC-T08`, `CC-T14`).
pub struct ResolvedRoute<'a> {
    pub binding: &'a FieldBinding,
    pub field: ScalarField,
    pub mask_field: Option<ScalarField>,
    pub reduced_scalar: Option<f32>,
}

pub struct ParamRouteStack<'a> {
    pub routes: Vec<ResolvedRoute<'a>>,
    pub broken_sources: Vec<String>,
}

impl<'a> ParamRouteStack<'a> {
    pub fn is_empty(&self) -> bool {
        self.routes.is_empty()
    }

    /// Evaluate the entire ordered route stack at `(x, y)` feeding each route's output into the next (`CC-T08`).
    #[inline]
    pub fn evaluate_at(&self, base: f32, x: u32, y: u32, dst_w: u32, dst_h: u32) -> f32 {
        let mut val = base;
        for r in &self.routes {
            let raw_m = match r.reduced_scalar {
                Some(s) => s,
                None => r.field.sample_aligned_filtered(x, y, dst_w, dst_h, r.binding.address, r.binding.filter),
            };
            let mask_v = match r.mask_field {
                Some(ref mf) => mf.sample_aligned_filtered(x, y, dst_w, dst_h, FieldAddress::Clamp, FieldFilter::Linear),
                None => 1.0,
            };
            val = evaluate_field_binding_masked(val, raw_m, mask_v, r.binding);
        }
        val
    }
}

/// Map of `source_layer_id -> (rgba8_pixels, width, height)` passed to multi-route field resolvers.
pub type FieldSourceMap<'a> = HashMap<u64, (&'a [u8], u32, u32)>;

/// Resolve ALL active `FieldBinding`s targeting `param_id` in exact serialized order (`CC-06`, `CC-T08`, `CC-T14`).
/// Missing source layers are recorded in `broken_sources` while preserving prior unmodulated values!
pub fn resolve_param_field_stack<'a>(
    bindings: &'a [FieldBinding],
    param_id: &str,
    self_rgba: &[u8],
    w: u32,
    h: u32,
    sources: Option<&FieldSourceMap<'_>>,
) -> ParamRouteStack<'a> {
    let mut routes = Vec::new();
    let mut broken_sources = Vec::new();
    for b in bindings.iter().filter(|fb| fb.param_id == param_id) {
        if !b.enabled || b.strength.abs() <= 1e-6 {
            continue;
        }
        let field_opt = if b.source_layer_id == 0 {
            Some(ScalarField::from_rgba(self_rgba, w, h, b.channel))
        } else if let Some(map) = sources {
            map.get(&b.source_layer_id)
                .map(|&(src_rgba, sw, sh)| ScalarField::from_rgba(src_rgba, sw, sh, b.channel))
        } else {
            None
        };
        let Some(field) = field_opt else {
            broken_sources.push(format!(
                "route '{}': missing source_layer_id {}",
                b.id, b.source_layer_id
            ));
            continue;
        };
        let mask_field = if b.mask_source_id > 0 {
            sources
                .and_then(|m| m.get(&b.mask_source_id))
                .map(|&(m_rgba, mw, mh)| ScalarField::from_rgba(m_rgba, mw, mh, FieldChannel::Alpha))
        } else {
            None
        };
        let reduced_scalar = if b.reduction != FieldReduction::None {
            Some(field.reduce(b.reduction))
        } else {
            None
        };
        routes.push(ResolvedRoute {
            binding: b,
            field,
            mask_field,
            reduced_scalar,
        });
    }
    ParamRouteStack {
        routes,
        broken_sources,
    }
}

/// Resolve the first active `FieldBinding` targeting `param_id` (legacy compatibility helper; prefer `resolve_param_field_stack`).
pub fn resolve_param_field<'a>(
    bindings: &'a [FieldBinding],
    param_id: &str,
    self_rgba: &[u8],
    w: u32,
    h: u32,
    sources: Option<&FieldSourceMap<'_>>,
) -> Option<(ScalarField, &'a FieldBinding)> {
    let stack = resolve_param_field_stack(bindings, param_id, self_rgba, w, h, sources);
    stack.routes.into_iter().next().map(|r| (r.field, r.binding))
}

// ============================================================================
// Deterministic Hash, Noise & Procedural Field Generators (SYN-005 / SYN-008)
// ============================================================================

#[inline]
fn hash_u64(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

#[inline]
fn hash_2d(ix: i32, iy: i32, seed: u64) -> f32 {
    let h = hash_u64(
        seed ^ (ix as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (iy as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9),
    );
    ((h >> 40) as f32) * (1.0 / 16777215.0)
}

#[inline]
fn smooth_noise_2d(x: f32, y: f32, seed: u64) -> f32 {
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let fx = x - ix as f32;
    let fy = y - iy as f32;
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);
    let v00 = hash_2d(ix, iy, seed);
    let v10 = hash_2d(ix + 1, iy, seed);
    let v01 = hash_2d(ix, iy + 1, seed);
    let v11 = hash_2d(ix + 1, iy + 1, seed);
    let a = v00 + (v10 - v00) * ux;
    let b = v01 + (v11 - v01) * ux;
    a + (b - a) * uy
}

#[inline]
fn fbm_2d(x: f32, y: f32, seed: u64, octaves: u32) -> f32 {
    let mut sum = 0.0f32;
    let mut norm = 0.0f32;
    let mut amp = 1.0f32;
    let mut freq = 1.0f32;
    for oct in 0..octaves.clamp(1, 6) {
        sum += amp * smooth_noise_2d(x * freq, y * freq, seed.wrapping_add(oct as u64 * 1013));
        norm += amp;
        amp *= 0.5;
        freq *= 2.0;
    }
    sum / norm.max(1e-6)
}

#[inline]
fn voronoi_f1_f2(x: f32, y: f32, seed: u64) -> (f32, f32) {
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let mut f1 = 1e9f32;
    let mut f2 = 1e9f32;
    for dy in -1..=1 {
        for dx in -1..=1 {
            let cx = ix + dx;
            let cy = iy + dy;
            let jx = hash_2d(cx, cy, seed ^ 0xA5A5_1234);
            let jy = hash_2d(cx, cy, seed ^ 0x5A5A_4321);
            let px = cx as f32 + 0.1 + 0.8 * jx;
            let py = cy as f32 + 0.1 + 0.8 * jy;
            let d = (px - x).hypot(py - y);
            if d < f1 {
                f2 = f1;
                f1 = d;
            } else if d < f2 {
                f2 = d;
            }
        }
    }
    (f1, f2)
}

/// Render all extended procedural `GeneratorKind` variants (`Wave`, `SignalRamp`, `SmoothNoise`,
/// `FractalNoise`, `Voronoi`, `Plasma`, `Spiral`, `Truchet`, `Interference`) with deterministic seeded math!
pub fn render_extended_generator_rgba(
    w: u32,
    h: u32,
    kind: GeneratorKind,
    seed: u64,
    scale: f32,
    phase_turns: f64,
) -> Option<Vec<u8>> {
    match kind {
        GeneratorKind::ColorBars
        | GeneratorKind::Checker
        | GeneratorKind::Noise
        | GeneratorKind::LumaRamp
        | GeneratorKind::RadialEdge => return None,
        _ => {}
    }
    let wi = w as usize;
    let hi = h as usize;
    let mut out = vec![0u8; wi * hi * 4];
    if wi == 0 || hi == 0 {
        return Some(out);
    }
    let freq = (scale / 4.0).clamp(0.5, 64.0);
    let min_dim = (w.min(h).max(1)) as f32;
    let inv_min = 1.0 / min_dim;
    let half_w = w as f32 * 0.5;
    let half_h = h as f32 * 0.5;
    let phi = phase_fract(phase_turns) as f32;
    // Circular time embedding for seamless periodic noise evolution (SYN-008)
    let circ_x = (phi * std::f32::consts::TAU).cos() * 0.85;
    let circ_y = (phi * std::f32::consts::TAU).sin() * 0.85;

    out.par_chunks_exact_mut(wi * 4)
        .enumerate()
        .for_each(|(y, row)| {
            let cy = (y as f32 + 0.5 - half_h) * inv_min;
            let ny = (y as f32 + 0.5) / h.max(1) as f32;
            for x in 0..wi {
                let cx = (x as f32 + 0.5 - half_w) * inv_min;
                let nx = (x as f32 + 0.5) / w.max(1) as f32;
                let rgba: [u8; 4] = match kind {
                    GeneratorKind::Wave => {
                        let p = cx * freq + phi;
                        let s = (p * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                        let v = (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::SignalRamp => {
                        let ang = (seed % 360) as f32 * std::f32::consts::PI / 180.0;
                        let s = (cx * ang.cos() + cy * ang.sin()) * (freq * 0.25).max(0.5) + 0.5 + phi;
                        let u = s - s.floor();
                        let v = (u * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::SmoothNoise => {
                        let n = smooth_noise_2d(cx * freq + circ_x, cy * freq + circ_y, seed);
                        let v = (n * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::FractalNoise => {
                        let n = fbm_2d(cx * freq + circ_x, cy * freq + circ_y, seed, 4);
                        let v = (n * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::Voronoi => {
                        let (f1, f2) = voronoi_f1_f2(cx * freq + circ_x, cy * freq + circ_y, seed);
                        let edge = ((f2 - f1) * 1.6).clamp(0.0, 1.0);
                        let v = (edge * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::Plasma => {
                        let a = ((cx * freq + phi) * std::f32::consts::TAU).sin();
                        let b = ((cy * freq * 0.8 - phi) * std::f32::consts::TAU).cos();
                        let c = (((cx.hypot(cy) * freq * 1.1) + phi) * std::f32::consts::TAU).sin();
                        let h_val = (a + b + c) * (1.0 / 6.0) + 0.5;
                        let (r, g, bl) = hsv_to_rgb(h_val, 0.85, 0.92);
                        [
                            (r * 255.0 + 0.5) as u8,
                            (g * 255.0 + 0.5) as u8,
                            (bl * 255.0 + 0.5) as u8,
                            255,
                        ]
                    }
                    GeneratorKind::Spiral => {
                        let r = cx.hypot(cy);
                        let th = cy.atan2(cx) / std::f32::consts::TAU;
                        let p = r * freq + th * 2.0 + phi;
                        let s = if r < 1e-4 { 0.5 } else { (p * std::f32::consts::TAU).sin() * 0.5 + 0.5 };
                        let v = (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::Truchet => {
                        let gx = (nx * freq * 2.0).floor() as i32;
                        let gy = (ny * freq * 2.0).floor() as i32;
                        let mut fx = (nx * freq * 2.0) - gx as f32;
                        let fy = (ny * freq * 2.0) - gy as f32;
                        if hash_2d(gx, gy, seed) > 0.5 {
                            fx = 1.0 - fx;
                        }
                        let d1 = (fx.hypot(fy) - 0.5).abs();
                        let d2 = ((1.0 - fx).hypot(1.0 - fy) - 0.5).abs();
                        let d = d1.min(d2);
                        let cov = 1.0 - ((d - 0.08) * 14.0).clamp(0.0, 1.0);
                        let v = (cov * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::Interference => {
                        let a = ((cx * freq + phi) * std::f32::consts::TAU).sin();
                        let b = ((cy * freq * 0.75 + phi * 2.0) * std::f32::consts::TAU).cos();
                        let c = ((((cx.abs() + cy.abs()) * freq * 0.5) + phi) * std::f32::consts::TAU).sin();
                        let s = fold_signal(1.6 * (a * b + 0.35 * c)) * 0.5 + 0.5;
                        let v = (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    _ => [0, 0, 0, 255],
                };
                let i = x * 4;
                row[i..i + 4].copy_from_slice(&rgba);
            }
        });
    Some(out)
}

// ============================================================================
// Core Waveforms, Wavefolder & Color Space Math (SYN-006, SYN-009, SYN-011)
// ============================================================================

/// Reference signed waveform evaluator in `[-1, 1]` using exact Euclidean `phase_fract` (SYN-006 / R08).
#[inline]
pub fn signed_wave(p_turns: f64, waveform: &str, duty: f32) -> f32 {
    let u = phase_fract(p_turns) as f32;
    match waveform {
        "triangle" => 1.0 - 4.0 * (u - 0.5).abs(),
        "saw" => 2.0 * u - 1.0,
        "pulse" => if u < duty.clamp(0.02, 0.98) { 1.0 } else { -1.0 },
        "trapezoid" => {
            let tri = 1.0 - 4.0 * (u - 0.5).abs();
            (tri / 0.35).clamp(-1.0, 1.0)
        }
        "folded_sine" => fold_signal(1.8 * (u * std::f32::consts::TAU).sin()),
        _ => (u * std::f32::consts::TAU).sin(), // "sine"
    }
}

/// Exact §5.1 analytical wavefolder: `fold(0)=0, fold(1)=1, fold(2)=0, fold(3)=-1, fold(-1)=-1` (R12).
#[inline]
pub fn fold_signal(z: f32) -> f32 {
    let z = finite_guard(z, 0.0);
    1.0 - (mod_e(z + 1.0, 4.0) - 2.0).abs()
}

/// Evaluate all §5.1 Signal Shaper / Wavefolder modes on a single signed scalar `x`.
#[inline]
pub fn shape_scalar(
    x: f32,
    mode: &str,
    gain: f32,
    bias: f32,
    rails: f32,
    levels: f32,
    thresh_lo: f32,
    thresh_hi: f32,
    softness: f32,
) -> f32 {
    let z = finite_guard(gain * x + bias, 0.0);
    let r = rails.abs().max(0.05);
    match mode {
        "fold" => fold_signal(z / r) * r,
        "sine_fold" => (std::f32::consts::FRAC_PI_2 * (z / r)).sin() * r,
        "wrap" => (mod_e(z / r + 1.0, 2.0) - 1.0) * r,
        "rectify_full" => z.abs(),
        "rectify_half" => z.max(0.0),
        "hard_clip" => z.clamp(-r, r),
        "soft_clip" => r * (z / r).tanh(),
        "staircase" => {
            let lv = levels.clamp(2.0, 64.0);
            (z * lv).round() / lv
        }
        "power" => {
            let g = levels.clamp(0.1, 8.0);
            z.signum() * z.abs().powf(g)
        }
        "comparator" => {
            let s = softness.max(0.0);
            if s <= 1e-4 {
                if z >= thresh_lo { 1.0 } else { -1.0 }
            } else {
                let t = ((z - (thresh_lo - s)) / (2.0 * s)).clamp(0.0, 1.0);
                let sm = t * t * (3.0 - 2.0 * t);
                sm * 2.0 - 1.0
            }
        }
        "dual_comparator" => {
            let lo = thresh_lo.min(thresh_hi);
            let hi = thresh_lo.max(thresh_hi);
            let s = softness.max(0.0);
            if s <= 1e-4 {
                if z >= lo && z <= hi { 1.0 } else { -1.0 }
            } else {
                let t1 = ((z - (lo - s)) / (2.0 * s)).clamp(0.0, 1.0);
                let t2 = (((hi + s) - z) / (2.0 * s)).clamp(0.0, 1.0);
                let a = t1 * t1 * (3.0 - 2.0 * t1);
                let b = t2 * t2 * (3.0 - 2.0 * t2);
                (a * b) * 2.0 - 1.0
            }
        }
        _ => fold_signal(z / r) * r,
    }
}

#[inline]
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let h = (h - h.floor()) * 6.0;
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = if h < 1.0 {
        (c, x, 0.0)
    } else if h < 2.0 {
        (x, c, 0.0)
    } else if h < 3.0 {
        (0.0, c, x)
    } else if h < 4.0 {
        (0.0, x, c)
    } else if h < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    (r + m, g + m, b + m)
}

#[inline]
fn sample_spectral_portrait_ramp(t: f32) -> [f32; 3] {
    // §15.1 Spectral Portrait ramp: deep indigo -> dark violet -> purple -> lavender -> warm peach -> soft white
    const STOPS: [(f32, [f32; 3]); 6] = [
        (0.00, [0.086, 0.051, 0.196]), // #160d32
        (0.25, [0.208, 0.125, 0.373]), // #35205f
        (0.50, [0.459, 0.282, 0.792]), // #7548ca
        (0.75, [0.722, 0.627, 1.000]), // #b8a0ff
        (0.90, [1.000, 0.753, 0.627]), // #ffc0a0
        (1.00, [1.000, 0.894, 0.784]), // #ffe4c8
    ];
    let t = t.clamp(0.0, 1.0);
    for i in 0..(STOPS.len() - 1) {
        let (t0, c0) = STOPS[i];
        let (t1, c1) = STOPS[i + 1];
        if t <= t1 {
            let u = ((t - t0) / (t1 - t0).max(1e-6)).clamp(0.0, 1.0);
            return [
                c0[0] + (c1[0] - c0[0]) * u,
                c0[1] + (c1[1] - c0[1]) * u,
                c0[2] + (c1[2] - c0[2]) * u,
            ];
        }
    }
    STOPS[STOPS.len() - 1].1
}

// ============================================================================
// Flagship Synthesis Effects (SYN-006, SYN-007, SYN-009, SYN-010, SYN-011)
// ============================================================================

/// 1. `SignalOscillator` (SYN-006 + SYN-007): Sine/Triangle/Saw/Pulse/Trapezoid + AM/PM/Integrated FM/Ring/Hard Sync + Fine Carrier.
#[allow(clippy::too_many_arguments)]
pub fn fx_signal_oscillator(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    bindings: &[FieldBinding],
    sources: Option<&FieldSourceMap<'_>>,
    _ctx: &RenderContext,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let waveform = strs.get("waveform").map(|s| s.as_str()).unwrap_or("sine");
    let coord_mode = strs.get("coord_mode").map(|s| s.as_str()).unwrap_or("linear");
    let mod_mode = strs.get("mod_mode").map(|s| s.as_str()).unwrap_or("pm");
    let out_mode = strs.get("output_mode").map(|s| s.as_str()).unwrap_or("unipolar");

    let cycles = nums.get("cycles").copied().unwrap_or(24.0).clamp(0.0, 512.0);
    let phase_base = nums.get("phase_turns").copied().unwrap_or(0.0);
    let angle_deg = nums.get("angle_deg").copied().unwrap_or(90.0);
    let duty = nums.get("duty").copied().unwrap_or(0.5);
    let amp = nums.get("amplitude").copied().unwrap_or(1.0);
    let bias = nums.get("bias").copied().unwrap_or(0.0);
    let mod_depth = nums.get("mod_depth").copied().unwrap_or(2.2);
    let fine_enable = nums.get("fine_enable").copied().unwrap_or(0.0) >= 0.5;
    let fine_ratio = nums.get("fine_ratio").copied().unwrap_or(3.0).clamp(0.25, 16.0);
    let fine_phase = nums.get("fine_phase_turns").copied().unwrap_or(0.0);
    let fine_gain = nums.get("fine_gain").copied().unwrap_or(0.35);

    let phase_map = resolve_param_field(bindings, "phase_turns", src_rgba, w, h, sources);
    let depth_map = resolve_param_field(bindings, "mod_depth", src_rgba, w, h, sources);
    let guide_field = resolve_param_field(bindings, "guide", src_rgba, w, h, sources);

    let rad = angle_deg.to_radians();
    let cos_a = rad.cos();
    let sin_a = rad.sin();
    let ref_len = w.max(1) as f32;
    let inv_ref = 1.0 / ref_len;
    let half_w = w as f32 * 0.5;
    let half_h = h as f32 * 0.5;

    // Precompute true prefix-sum integrated spatial FM phase when `mod_mode == "fm"` (respecting depth_map & angle_deg — SYN-007 / R10!)
    let fm_phase: Option<Vec<f64>> = if mod_mode == "fm" {
        let mut pbuf = vec![0.0f64; n];
        let base_f = cycles as f64 / w.max(1) as f64;
        pbuf.par_chunks_exact_mut(wi).enumerate().for_each(|(y, prow)| {
            let py = (y as f32 + 0.5) - half_h;
            let row_ang_off = (py * sin_a * inv_ref) as f64 * (cycles as f64);
            let mut acc = phase_base as f64 + row_ang_off;
            for x in 0..wi {
                let idx = (y * wi + x) * 4;
                let g = if let Some((ref gf, gb)) = guide_field {
                    evaluate_field_binding(0.0, gf.sample_aligned(x as u32, y as u32, w, h, gb.address), gb) as f64
                } else {
                    let luma = (0.2126 * src_rgba[idx] as f64
                        + 0.7152 * src_rgba[idx + 1] as f64
                        + 0.0722 * src_rgba[idx + 2] as f64)
                        * (1.0 / 255.0);
                    luma * 2.0 - 1.0
                };
                let loc_d = if let Some((ref df, db)) = depth_map {
                    evaluate_field_binding(mod_depth, df.sample_aligned(x as u32, y as u32, w, h, db.address), db) as f64
                } else {
                    mod_depth as f64
                };
                let step_x = cos_a.abs().max(0.15) as f64;
                let inst_f = (base_f * step_x + (loc_d * base_f * 0.65) * g).max(base_f * 0.05);
                acc += inst_f;
                prow[x] = acc;
            }
        });
        Some(pbuf)
    } else {
        None
    };

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let py = (y as f32 + 0.5) - half_h;
        for x in 0..wi {
            let px = (x as f32 + 0.5) - half_w;
            let si = (y * wi + x) * 4;
            let src_r = src_rgba[si] as f32 * (1.0 / 255.0);
            let src_g = src_rgba[si + 1] as f32 * (1.0 / 255.0);
            let src_b = src_rgba[si + 2] as f32 * (1.0 / 255.0);
            let src_a = src_rgba[si + 3];
            let luma = 0.2126 * src_r + 0.7152 * src_g + 0.0722 * src_b;
            let signed_m = if let Some((ref gf, gb)) = guide_field {
                evaluate_field_binding(0.0, gf.sample_aligned(x as u32, y as u32, w, h, gb.address), gb)
            } else {
                luma * 2.0 - 1.0
            };

            let local_phase = if let Some((ref pf, pb)) = phase_map {
                evaluate_field_binding(phase_base, pf.sample_aligned(x as u32, y as u32, w, h, pb.address), pb)
            } else {
                phase_base
            };
            let local_depth = if let Some((ref df, db)) = depth_map {
                evaluate_field_binding(mod_depth, df.sample_aligned(x as u32, y as u32, w, h, db.address), db)
            } else {
                mod_depth
            };

            let (cx, cy) = if coord_mode == "mirror_xy" { (px.abs(), py.abs()) } else { (px, py) };
            let s_norm: f64 = match coord_mode {
                "radial" => (cx.hypot(cy) * inv_ref) as f64,
                "angular" => (cy.atan2(cx) / std::f32::consts::TAU) as f64,
                "spiral" => (cx.hypot(cy) * inv_ref + cy.atan2(cx) / std::f32::consts::TAU * 0.25) as f64,
                _ => ((cx * cos_a + cy * sin_a) * inv_ref) as f64,
            };

            let mut p = if let Some(ref fmp) = fm_phase {
                fmp[y * wi + x] + (local_phase - phase_base) as f64
            } else {
                s_norm * (cycles as f64) + (local_phase as f64)
            };

            let mut sig = match mod_mode {
                "pm" => {
                    p += (local_depth * luma) as f64;
                    signed_wave(p, waveform, duty)
                }
                "am" => {
                    let env = (1.0 + local_depth * signed_m * 0.5).clamp(-2.0, 2.0);
                    env * signed_wave(p, waveform, duty)
                }
                "ring" => signed_m * signed_wave(p, waveform, duty) * (1.0 + local_depth.abs() * 0.25),
                "hard_sync" => {
                    // Deterministic phase reset whenever master sync ramp wraps, with luma-swept slave ratio (R11)
                    let sync_cycles = (cycles * 0.25).max(1.0) as f64;
                    let slave_ratio = (1.35 + local_depth.abs() * (0.65 + 0.85 * luma)) as f64;
                    let seg = phase_fract(s_norm * sync_cycles + (local_phase as f64));
                    signed_wave(seg * slave_ratio, waveform, duty)
                }
                _ => signed_wave(p, waveform, duty), // "none" or "fm"
            };

            if fine_enable && fine_gain.abs() > 1e-4 {
                let pf = p * (fine_ratio as f64) + (fine_phase as f64);
                let fine_w = signed_wave(pf, waveform, duty);
                sig += fine_gain * fine_w * (0.35 + 0.65 * luma);
            }

            let final_sig = finite_guard(sig * amp + bias, 0.0);
            let u = (final_sig * 0.5 + 0.5).clamp(0.0, 1.0);
            let (r, g, b) = match out_mode {
                "signed_mono" => {
                    let v = final_sig.clamp(-1.0, 1.0) * 0.5 + 0.5;
                    (v, v, v)
                }
                "spectral_gradient" => {
                    let c = sample_spectral_portrait_ramp(u);
                    (c[0], c[1], c[2])
                }
                "source_blend" => (
                    (src_r * (0.4 + 0.85 * u)).clamp(0.0, 1.0),
                    (src_g * (0.4 + 0.85 * u)).clamp(0.0, 1.0),
                    (src_b * (0.4 + 0.85 * u)).clamp(0.0, 1.0),
                ),
                _ => (u, u, u), // "unipolar"
            };
            let di = x * 4;
            row[di] = (r * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[di + 1] = (g * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[di + 2] = (b * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[di + 3] = src_a;
        }
    });
    out
}

/// 2. `Wavefolder` / Signal Shaper (SYN-009 / R12).
pub fn fx_wavefolder(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    bindings: &[FieldBinding],
    sources: Option<&FieldSourceMap<'_>>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let mode = strs.get("mode").map(|s| s.as_str()).unwrap_or("fold");
    let domain = strs.get("domain").map(|s| s.as_str()).unwrap_or("rgb_signed");
    let gain_base = nums.get("gain").copied().unwrap_or(2.0);
    let bias_base = nums.get("bias").copied().unwrap_or(0.0);
    let rails = nums.get("rails").copied().unwrap_or(1.0);
    let levels = nums.get("levels").copied().unwrap_or(6.0);
    let thresh_lo = nums.get("threshold_lo").copied().unwrap_or(0.0);
    let thresh_hi = nums.get("threshold_hi").copied().unwrap_or(0.5);
    let softness = nums.get("softness").copied().unwrap_or(0.05);

    let gain_map = resolve_param_field(bindings, "gain", src_rgba, w, h, sources);
    let bias_map = resolve_param_field(bindings, "bias", src_rgba, w, h, sources);

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            let si = (y * wi + x) * 4;
            let g = if let Some((ref gf, gb)) = gain_map {
                evaluate_field_binding(gain_base, gf.sample_aligned(x as u32, y as u32, w, h, gb.address), gb)
            } else {
                gain_base
            };
            let b = if let Some((ref bf, bb)) = bias_map {
                evaluate_field_binding(bias_base, bf.sample_aligned(x as u32, y as u32, w, h, bb.address), bb)
            } else {
                bias_base
            };
            let r0 = src_rgba[si] as f32 * (1.0 / 255.0);
            let g0 = src_rgba[si + 1] as f32 * (1.0 / 255.0);
            let b0 = src_rgba[si + 2] as f32 * (1.0 / 255.0);
            let a0 = src_rgba[si + 3];

            let (ro, go, bo) = if domain == "luma_signed" {
                let luma = 0.2126 * r0 + 0.7152 * g0 + 0.0722 * b0;
                let s = shape_scalar(luma * 2.0 - 1.0, mode, g, b, rails, levels, thresh_lo, thresh_hi, softness);
                let u = (s * 0.5 + 0.5).clamp(0.0, 1.0);
                (u, u, u)
            } else if domain == "unipolar" {
                (
                    shape_scalar(r0, mode, g, b, rails, levels, thresh_lo, thresh_hi, softness).clamp(0.0, 1.0),
                    shape_scalar(g0, mode, g, b, rails, levels, thresh_lo, thresh_hi, softness).clamp(0.0, 1.0),
                    shape_scalar(b0, mode, g, b, rails, levels, thresh_lo, thresh_hi, softness).clamp(0.0, 1.0),
                )
            } else {
                // "rgb_signed"
                (
                    (shape_scalar(r0 * 2.0 - 1.0, mode, g, b, rails, levels, thresh_lo, thresh_hi, softness) * 0.5 + 0.5).clamp(0.0, 1.0),
                    (shape_scalar(g0 * 2.0 - 1.0, mode, g, b, rails, levels, thresh_lo, thresh_hi, softness) * 0.5 + 0.5).clamp(0.0, 1.0),
                    (shape_scalar(b0 * 2.0 - 1.0, mode, g, b, rails, levels, thresh_lo, thresh_hi, softness) * 0.5 + 0.5).clamp(0.0, 1.0),
                )
            };
            let di = x * 4;
            row[di] = (ro * 255.0 + 0.5) as u8;
            row[di + 1] = (go * 255.0 + 0.5) as u8;
            row[di + 2] = (bo * 255.0 + 0.5) as u8;
            row[di + 3] = a0;
        }
    });
    out
}

/// 3. `SignalColorEncoder` (SYN-011 / R16 & R39): Spectral Gradient / HSV Bands / Y'CbCr / RGB Matrix with alpha preservation.
pub fn fx_signal_color_encoder(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    bindings: &[FieldBinding],
    sources: Option<&FieldSourceMap<'_>>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let mode = strs.get("mode").map(|s| s.as_str()).unwrap_or("spectral_gradient");
    let hue_offset = nums.get("hue_offset").copied().unwrap_or(0.0);
    let hue_cycles = nums.get("hue_cycles").copied().unwrap_or(1.0);
    let saturation = nums.get("saturation").copied().unwrap_or(0.88).clamp(0.0, 1.5);
    let luma_gain = nums.get("luma_gain").copied().unwrap_or(1.0);
    let chroma_gain = nums.get("chroma_gain").copied().unwrap_or(1.0);
    let bg_mix = nums.get("bg_mix").copied().unwrap_or(0.0).clamp(0.0, 1.0);

    let hue_map = resolve_param_field(bindings, "hue_offset", src_rgba, w, h, sources);
    let luma_map = resolve_param_field(bindings, "luma_gain", src_rgba, w, h, sources);

    // Warm burnt orange negative-space matte (#D96A34) for Spectral Portrait mode (§15.1)
    let bg_lin = [srgb_u8_to_linear(217), srgb_u8_to_linear(106), srgb_u8_to_linear(52)];

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            let si = (y * wi + x) * 4;
            let r0 = src_rgba[si] as f32 * (1.0 / 255.0);
            let g0 = src_rgba[si + 1] as f32 * (1.0 / 255.0);
            let b0 = src_rgba[si + 2] as f32 * (1.0 / 255.0);
            let a0 = src_rgba[si + 3];
            let luma = 0.2126 * r0 + 0.7152 * g0 + 0.0722 * b0;

            let h_off = if let Some((ref hf, hb)) = hue_map {
                evaluate_field_binding(hue_offset, hf.sample_aligned(x as u32, y as u32, w, h, hb.address), hb)
            } else {
                hue_offset
            };
            let lg = if let Some((ref lf, lb)) = luma_map {
                evaluate_field_binding(luma_gain, lf.sample_aligned(x as u32, y as u32, w, h, lb.address), lb)
            } else {
                luma_gain
            };

            let (mut ro, mut go, mut bo) = match mode {
                "rgb_identity" => (
                    (r0 * lg).clamp(0.0, 1.0),
                    (g0 * lg).clamp(0.0, 1.0),
                    (b0 * lg).clamp(0.0, 1.0),
                ),
                "hsv_bands" => {
                    let h_val = luma * hue_cycles + h_off;
                    hsv_to_rgb(h_val, saturation.clamp(0.0, 1.0), (0.18 + 0.82 * luma * lg).clamp(0.0, 1.0))
                }
                "ycbcr" => {
                    // Exact BT.601 forward & inverse Y'CbCr so unity (luma_gain=1, chroma_gain=1, h_off=0) round-trips cleanly!
                    let y601 = 0.299 * r0 + 0.587 * g0 + 0.114 * b0;
                    let yp = (y601 * lg).clamp(0.0, 1.0);
                    let cb = (b0 - y601) * 0.564334 * chroma_gain + (h_off * 0.5);
                    let cr = (r0 - y601) * 0.713267 * chroma_gain - (h_off * 0.5);
                    (
                        (yp + 1.402 * cr).clamp(0.0, 1.0),
                        (yp - 0.344136 * cb - 0.714136 * cr).clamp(0.0, 1.0),
                        (yp + 1.772 * cb).clamp(0.0, 1.0),
                    )
                }
                _ => {
                    // "spectral_gradient"
                    let coord = (luma * lg + h_off).clamp(0.0, 1.0);
                    let c = sample_spectral_portrait_ramp(coord);
                    (c[0], c[1], c[2])
                }
            };

            if bg_mix > 1e-4 {
                // Blend dark negative space toward burnt-orange substrate in linear light while preserving bright traces
                let fg_w = ((luma - 0.08) * 2.2).clamp(0.0, 1.0);
                let bg_w = (1.0 - fg_w) * bg_mix;
                let lr = srgb_u8_to_linear((ro * 255.0 + 0.5) as u8);
                let lgc = srgb_u8_to_linear((go * 255.0 + 0.5) as u8);
                let lb = srgb_u8_to_linear((bo * 255.0 + 0.5) as u8);
                ro = linear_to_srgb_u8(lr * (1.0 - bg_w) + bg_lin[0] * bg_w) as f32 * (1.0 / 255.0);
                go = linear_to_srgb_u8(lgc * (1.0 - bg_w) + bg_lin[1] * bg_w) as f32 * (1.0 / 255.0);
                bo = linear_to_srgb_u8(lb * (1.0 - bg_w) + bg_lin[2] * bg_w) as f32 * (1.0 / 255.0);
            }

            let di = x * 4;
            row[di] = (ro * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[di + 1] = (go * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[di + 2] = (bo * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[di + 3] = a0;
        }
    });
    out
}

/// 4. `SignalMixer` / Signal Math (SYN-010 / R05 & R13): signed add/sub/ring_mul/min/max/abs_diff with safe finite guards.
pub fn fx_signal_mixer(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    bindings: &[FieldBinding],
    sources: Option<&FieldSourceMap<'_>>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let op = strs.get("op").map(|s| s.as_str()).unwrap_or("ring_mul");
    let level_a = nums.get("level_a").copied().unwrap_or(1.0);
    let level_b = nums.get("level_b").copied().unwrap_or(1.0);
    let bias = nums.get("bias").copied().unwrap_or(0.0);
    let fallback_cycles = nums.get("carrier_cycles").copied().unwrap_or(8.0);
    let fallback_phase = nums.get("carrier_phase").copied().unwrap_or(0.0);
    let normalize = nums.get("normalize").copied().unwrap_or(0.0) >= 0.5;

    let input_b = resolve_param_field(bindings, "input_b", src_rgba, w, h, sources);
    let inv_h = 1.0 / h.max(1) as f32;

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let ny = (y as f32 + 0.5) * inv_h;
        for x in 0..wi {
            let si = (y * wi + x) * 4;
            let b_sig = if let Some((ref bf, bb)) = input_b {
                evaluate_field_binding(0.0, bf.sample_aligned(x as u32, y as u32, w, h, bb.address), bb)
            } else {
                // Built-in orthogonal carrier when no external field is wired yet so inserting SignalMixer gives immediate visual feedback!
                signed_wave(ny as f64 * fallback_cycles as f64 + fallback_phase as f64, "sine", 0.5)
            };
            let sb = b_sig * level_b;
            let norm_div = if normalize { (level_a.abs() + level_b.abs()).max(1e-4) } else { 1.0 };

            let di = x * 4;
            for c in 0..3 {
                let sa = (src_rgba[si + c] as f32 * (2.0 / 255.0) - 1.0) * level_a;
                let res = match op {
                    "signed_add" => (sa + sb) / norm_div + bias,
                    "signed_sub" => (sa - sb) / norm_div + bias,
                    "ring_mul" => sa * sb + bias,
                    "min" => sa.min(sb) + bias,
                    "max" => sa.max(sb) + bias,
                    "abs_diff" => (sa - sb).abs() * 2.0 - 1.0 + bias,
                    _ => sa * sb + bias,
                };
                let u = (finite_guard(res, 0.0) * 0.5 + 0.5).clamp(0.0, 1.0);
                row[di + c] = (u * 255.0 + 0.5) as u8;
            }
            row[di + 3] = src_rgba[si + 3];
        }
    });
    out
}

/// Typed surface precision & color/alpha contracts (BUG-001, BUG-002, IMP-012, GL-02).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SurfacePrecision {
    #[default]
    U8,
    U16,
    F32Linear,
    F32SignedField,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TransferFunctionKind {
    #[default]
    Srgb,
    Linear,
    Data,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AlphaPolicy {
    #[default]
    Straight,
    Premultiplied,
    Opaque,
}

/// Typed float image surface carrying precision, transfer, alpha policy, and optional separate HDR emission (BUG-001/002, IMP-012).
#[derive(Debug, Clone)]
pub struct ImageSurface {
    pub width: u32,
    pub height: u32,
    pub precision: SurfacePrecision,
    pub transfer: TransferFunctionKind,
    pub alpha: AlphaPolicy,
    pub rgba_f32: Vec<f32>,
    pub emission_f32: Option<Vec<f32>>,
}

impl ImageSurface {
    pub fn from_u8_srgb(rgba: &[u8], w: u32, h: u32) -> Self {
        let n = (w as usize).saturating_mul(h as usize);
        let mut out = vec![0.0f32; n * 4];
        if rgba.len() >= n * 4 {
            out.par_chunks_exact_mut(4).enumerate().for_each(|(i, dst)| {
                let o = i * 4;
                dst[0] = srgb_u8_to_linear(rgba[o]);
                dst[1] = srgb_u8_to_linear(rgba[o + 1]);
                dst[2] = srgb_u8_to_linear(rgba[o + 2]);
                dst[3] = rgba[o + 3] as f32 * (1.0 / 255.0);
            });
        }
        Self {
            width: w,
            height: h,
            precision: SurfacePrecision::U8,
            transfer: TransferFunctionKind::Linear,
            alpha: AlphaPolicy::Straight,
            rgba_f32: out,
            emission_f32: None,
        }
    }

    pub fn from_f32_linear(rgba_f32: Vec<f32>, w: u32, h: u32, precision: SurfacePrecision) -> Self {
        Self {
            width: w,
            height: h,
            precision,
            transfer: TransferFunctionKind::Linear,
            alpha: AlphaPolicy::Straight,
            rgba_f32,
            emission_f32: None,
        }
    }

    pub fn from_f32_srgb(rgba_f32: &[f32], w: u32, h: u32, precision: SurfacePrecision) -> Self {
        let n = (w as usize).saturating_mul(h as usize);
        let mut lin = vec![0.0f32; n * 4];
        if rgba_f32.len() >= n * 4 {
            lin.par_chunks_exact_mut(4).enumerate().for_each(|(i, dst)| {
                let o = i * 4;
                dst[0] = crate::render_core::srgb_to_linear(finite_guard(rgba_f32[o], 0.0));
                dst[1] = crate::render_core::srgb_to_linear(finite_guard(rgba_f32[o + 1], 0.0));
                dst[2] = crate::render_core::srgb_to_linear(finite_guard(rgba_f32[o + 2], 0.0));
                dst[3] = finite_guard(rgba_f32[o + 3], 1.0).clamp(0.0, 1.0);
            });
        }
        Self {
            width: w,
            height: h,
            precision,
            transfer: TransferFunctionKind::Linear,
            alpha: AlphaPolicy::Straight,
            rgba_f32: lin,
            emission_f32: None,
        }
    }

    pub fn to_srgb_f32(&self, tonemap: bool) -> Vec<f32> {
        let mut out = vec![0.0f32; self.rgba_f32.len()];
        out.par_chunks_exact_mut(4)
            .zip(self.rgba_f32.par_chunks_exact(4))
            .for_each(|(dst, src)| {
                let rgb = if tonemap {
                    crate::render_core::tonemap_linear(
                        [src[0], src[1], src[2]],
                        0.0,
                        crate::render_core::ToneMapMode::Shoulder,
                    )
                } else {
                    [src[0], src[1], src[2]]
                };
                dst[0] = crate::render_core::linear_to_srgb(rgb[0]);
                dst[1] = crate::render_core::linear_to_srgb(rgb[1]);
                dst[2] = crate::render_core::linear_to_srgb(rgb[2]);
                dst[3] = finite_guard(src[3], 1.0).clamp(0.0, 1.0);
            });
        out
    }

    pub fn to_u8_srgb(&self, tonemap: bool) -> Vec<u8> {
        let n = (self.width as usize).saturating_mul(self.height as usize);
        let mut out = vec![0u8; n * 4];
        out.par_chunks_exact_mut(4)
            .zip(self.rgba_f32.par_chunks_exact(4))
            .for_each(|(dst, src)| {
                let rgb = if tonemap {
                    crate::render_core::tonemap_linear(
                        [src[0], src[1], src[2]],
                        0.0,
                        crate::render_core::ToneMapMode::Shoulder,
                    )
                } else {
                    [src[0], src[1], src[2]]
                };
                dst[0] = linear_to_srgb_u8(rgb[0]);
                dst[1] = linear_to_srgb_u8(rgb[1]);
                dst[2] = linear_to_srgb_u8(rgb[2]);
                dst[3] = (finite_guard(src[3], 1.0).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            });
        out
    }

    /// Extract a signed or HDR scalar field directly from `rgba_f32` without 8-bit clamping (IMP-012 / A29).
    pub fn to_scalar_field(&self, channel: FieldChannel) -> ScalarField {
        let n = (self.width as usize).saturating_mul(self.height as usize);
        let mut data = vec![0.0f32; n];
        data.par_iter_mut().enumerate().for_each(|(i, dst)| {
            let o = i * 4;
            if o + 3 < self.rgba_f32.len() {
                let r = finite_guard(self.rgba_f32[o], 0.0);
                let g = finite_guard(self.rgba_f32[o + 1], 0.0);
                let b = finite_guard(self.rgba_f32[o + 2], 0.0);
                let a = finite_guard(self.rgba_f32[o + 3], 1.0);
                *dst = match channel {
                    FieldChannel::Luma | FieldChannel::LinearLuma => 0.2126 * r + 0.7152 * g + 0.0722 * b,
                    FieldChannel::SignedLuma => (0.2126 * r + 0.7152 * g + 0.0722 * b) * 2.0 - 1.0,
                    FieldChannel::Red => r,
                    FieldChannel::Green => g,
                    FieldChannel::Blue => b,
                    FieldChannel::Alpha => a,
                };
            }
        });
        ScalarField { width: self.width, height: self.height, data }
    }
}

/// Shared typed resource value for float signal routing & SignalGraph execution (SYN-002 / IMP-012 / A33).
#[derive(Debug, Clone)]
pub enum TypedSignalValue {
    Scalar(f32),
    ScalarField(ScalarField),
    VectorField { width: u32, height: u32, data: Vec<[f32; 2]> },
    Image(ImageSurface),
}

impl TypedSignalValue {
    pub fn as_image(&self, fallback_w: u32, fallback_h: u32) -> ImageSurface {
        match self {
            TypedSignalValue::Image(img) => img.clone(),
            TypedSignalValue::ScalarField(sf) => {
                let n = sf.data.len();
                let mut rgba = vec![0.0f32; n * 4];
                for (i, &v) in sf.data.iter().enumerate() {
                    let o = i * 4;
                    rgba[o] = v;
                    rgba[o + 1] = v;
                    rgba[o + 2] = v;
                    rgba[o + 3] = 1.0;
                }
                ImageSurface::from_f32_linear(rgba, sf.width, sf.height, SurfacePrecision::F32SignedField)
            }
            TypedSignalValue::VectorField { width, height, data } => {
                let mut rgba = vec![0.0f32; data.len() * 4];
                for (i, &[vx, vy]) in data.iter().enumerate() {
                    let o = i * 4;
                    rgba[o] = vx;
                    rgba[o + 1] = vy;
                    rgba[o + 2] = 0.0;
                    rgba[o + 3] = 1.0;
                }
                ImageSurface::from_f32_linear(rgba, *width, *height, SurfacePrecision::F32SignedField)
            }
            TypedSignalValue::Scalar(v) => {
                let n = (fallback_w as usize).saturating_mul(fallback_h as usize);
                let mut rgba = vec![0.0f32; n * 4];
                for px in rgba.chunks_exact_mut(4) {
                    px[0] = *v;
                    px[1] = *v;
                    px[2] = *v;
                    px[3] = 1.0;
                }
                ImageSurface::from_f32_linear(rgba, fallback_w, fallback_h, SurfacePrecision::F32SignedField)
            }
        }
    }

    pub fn as_scalar_field(&self, fallback_w: u32, fallback_h: u32) -> ScalarField {
        match self {
            TypedSignalValue::ScalarField(sf) => sf.clone(),
            TypedSignalValue::Image(img) => img.to_scalar_field(FieldChannel::Luma),
            TypedSignalValue::VectorField { width, height, data } => ScalarField {
                width: *width,
                height: *height,
                data: data.iter().map(|&[x, y]| x.hypot(y)).collect(),
            },
            TypedSignalValue::Scalar(v) => ScalarField::constant(fallback_w, fallback_h, *v),
        }
    }
}

/// Float-native signed/HDR effect check: true when `layer` can run end-to-end on `ImageSurface` without 8-bit quantization.
pub fn effect_layer_supports_f32(layer: &crate::nle::EffectLayer) -> bool {
    if !layer.enabled {
        return true;
    }
    if layer.mask.is_active()
        || !layer.field_bindings.is_empty()
        || !layer.animated_channels.is_empty()
        || !layer.keyframes.is_empty()
        || (layer.opacity - 1.0).abs() > 1e-3
        || layer.blend_mode != crate::nle::BlendMode::Normal
    {
        return false;
    }
    match layer.kind {
        crate::nle::EffectKind::Bloom => {
            let gm = layer.string_params.get("glare_mode").map(|s| s.as_str()).unwrap_or("legacy");
            matches!(gm, "legacy" | "multiscale" | "fog_glow" | "streaks" | "starburst" | "halation")
        }
        crate::nle::EffectKind::ColorGrade
        | crate::nle::EffectKind::Vignette
        | crate::nle::EffectKind::Wavefolder
        | crate::nle::EffectKind::SignalMixer
        | crate::nle::EffectKind::TransferFunction
        | crate::nle::EffectKind::AdvancedGlitch => true,
        _ => false,
    }
}

/// Apply a float-native effect directly to a linear/signed `ImageSurface` (preserves `<0` and `>1.0` values — BUG-001/002, IMP-012).
pub fn apply_effect_layer_f32(
    surface: &ImageSurface,
    layer: &crate::nle::EffectLayer,
    secondary: Option<&ImageSurface>,
) -> ImageSurface {
    if !layer.enabled {
        return surface.clone();
    }
    let w = surface.width;
    let h = surface.height;
    let nums = &layer.params;
    let strs = &layer.string_params;
    let mut out = surface.clone();

    match layer.kind {
        crate::nle::EffectKind::Bloom => {
            out.rgba_f32 = crate::glare::fx_glare_v3_f32(&surface.rgba_f32, w, h, nums, strs);
        }
        crate::nle::EffectKind::ColorGrade => {
            let exposure = (2.0f32).powf(finite_guard(nums.get("exposure").copied().unwrap_or(0.0), 0.0).clamp(-8.0, 8.0));
            let brightness = finite_guard(nums.get("brightness").copied().unwrap_or(0.0), 0.0).clamp(-2.0, 2.0);
            let contrast = (1.0 + finite_guard(nums.get("contrast").copied().unwrap_or(0.0), 0.0).clamp(-0.95, 4.0)).max(0.01);
            let gamma = finite_guard(nums.get("gamma").copied().unwrap_or(1.0), 1.0).clamp(0.1, 5.0);
            let sat = (1.0 + finite_guard(nums.get("saturation").copied().unwrap_or(0.0), 0.0).clamp(-1.0, 3.0)).max(0.0);
            let temp = finite_guard(nums.get("temperature").copied().unwrap_or(0.0), 0.0).clamp(-1.0, 1.0);
            let tint = finite_guard(nums.get("tint").copied().unwrap_or(0.0), 0.0).clamp(-1.0, 1.0);
            let inv_g = 1.0 / gamma;
            out.rgba_f32.par_chunks_exact_mut(4).for_each(|px| {
                let mut r = (finite_guard(px[0], 0.0) * exposure + brightness) * (1.0 + temp * 0.22);
                let mut g = (finite_guard(px[1], 0.0) * exposure + brightness) * (1.0 - tint * 0.18);
                let mut b = (finite_guard(px[2], 0.0) * exposure + brightness) * (1.0 - temp * 0.22);
                // Contrast around 18% mid-gray pivot preserves HDR > 1.0 without clipping!
                let pivot = 0.18f32;
                r = (r - pivot) * contrast + pivot;
                g = (g - pivot) * contrast + pivot;
                b = (b - pivot) * contrast + pivot;
                if (gamma - 1.0).abs() > 1e-4 {
                    r = r.signum() * r.abs().powf(inv_g);
                    g = g.signum() * g.abs().powf(inv_g);
                    b = b.signum() * b.abs().powf(inv_g);
                }
                let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                px[0] = luma + (r - luma) * sat;
                px[1] = luma + (g - luma) * sat;
                px[2] = luma + (b - luma) * sat;
            });
        }
        crate::nle::EffectKind::Vignette => {
            let strength = finite_guard(nums.get("strength").copied().unwrap_or(0.5), 0.5).clamp(0.0, 2.0);
            // Canonical registry key is `feather` (with legacy `softness` fallback!)
            let feather = finite_guard(
                nums.get("feather").or_else(|| nums.get("softness")).copied().unwrap_or(0.5),
                0.5,
            )
            .clamp(0.05, 2.0);
            let radius = finite_guard(nums.get("radius").copied().unwrap_or(0.75), 0.75).clamp(0.1, 2.0);
            let cx = finite_guard(nums.get("center_x").copied().unwrap_or(0.5), 0.5);
            let cy = finite_guard(nums.get("center_y").copied().unwrap_or(0.5), 0.5);
            let wi = w.max(1) as f32;
            let hi = h.max(1) as f32;
            out.rgba_f32.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let x = (i as u32 % w.max(1)) as f32 / wi - cx;
                let y = (i as u32 / w.max(1)) as f32 / hi - cy;
                let d = (x * x + y * y).sqrt() * 2.0;
                let fall = (1.0 - ((d - (radius - feather * 0.5)) / feather.max(1e-4)).clamp(0.0, 1.0) * strength).max(0.0);
                px[0] *= fall;
                px[1] *= fall;
                px[2] *= fall;
            });
        }
        crate::nle::EffectKind::Wavefolder => {
            let mode = strs.get("mode").map(|s| s.as_str()).unwrap_or("fold");
            let gain = finite_guard(nums.get("gain").copied().unwrap_or(2.0), 2.0).clamp(0.0, 24.0);
            let bias = finite_guard(nums.get("bias").copied().unwrap_or(0.0), 0.0).clamp(-4.0, 4.0);
            let rails = finite_guard(nums.get("rails").or_else(|| nums.get("range")).copied().unwrap_or(1.0), 1.0).clamp(0.05, 8.0);
            let levels = finite_guard(nums.get("levels").copied().unwrap_or(8.0), 8.0);
            // Canonical registry keys are `threshold_lo` / `threshold_hi` (with `thresh_*` alias fallback!)
            let thresh_lo = finite_guard(
                nums.get("threshold_lo").or_else(|| nums.get("thresh_lo")).copied().unwrap_or(0.0),
                0.0,
            );
            let thresh_hi = finite_guard(
                nums.get("threshold_hi").or_else(|| nums.get("thresh_hi")).copied().unwrap_or(0.5),
                0.5,
            );
            let softness = finite_guard(nums.get("softness").copied().unwrap_or(0.05), 0.05);
            let stages = finite_guard(nums.get("stages").copied().unwrap_or(1.0), 1.0).round().clamp(1.0, 6.0) as usize;
            out.precision = SurfacePrecision::F32SignedField;
            out.rgba_f32.par_chunks_exact_mut(4).for_each(|px| {
                for c in 0..3 {
                    let mut v = finite_guard(px[c], 0.0);
                    for _ in 0..stages {
                        v = shape_scalar(v, mode, gain, bias, rails, levels, thresh_lo, thresh_hi, softness);
                    }
                    px[c] = v;
                }
            });
        }
        crate::nle::EffectKind::SignalMixer => {
            // Canonical registry keys: `op`, `level_a`, `level_b` (with `mode`/`gain_a`/`gain_b` alias fallback!)
            let mode = strs
                .get("op")
                .or_else(|| strs.get("mode"))
                .map(|s| s.as_str())
                .unwrap_or("add");
            let gain_a = finite_guard(
                nums.get("level_a").or_else(|| nums.get("gain_a")).copied().unwrap_or(1.0),
                1.0,
            );
            let gain_b = finite_guard(
                nums.get("level_b").or_else(|| nums.get("gain_b")).copied().unwrap_or(0.5),
                0.5,
            );
            let bias = finite_guard(nums.get("bias").copied().unwrap_or(0.0), 0.0);
            let mix = finite_guard(nums.get("mix").copied().unwrap_or(0.5), 0.5).clamp(0.0, 1.0);
            out.precision = SurfacePrecision::F32SignedField;
            let sec = secondary.map(|s| s.rgba_f32.as_slice());
            out.rgba_f32.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let o = i * 4;
                for c in 0..3 {
                    let a = finite_guard(px[c], 0.0) * gain_a;
                    let b = sec.and_then(|s| s.get(o + c).copied()).unwrap_or(0.0) * gain_b;
                    px[c] = match mode {
                        "sub" | "subtract" => a - b + bias,
                        "mul" | "multiply" => a * b + bias,
                        "min" => a.min(b) + bias,
                        "max" => a.max(b) + bias,
                        "lerp" | "crossfade" => a + (b - a) * mix + bias,
                        _ => a + b + bias,
                    };
                }
            });
        }
        crate::nle::EffectKind::TransferFunction => {
            let mode = strs.get("mode").map(|s| s.as_str()).unwrap_or("identity");
            let gain = finite_guard(nums.get("gain").copied().unwrap_or(1.0), 1.0);
            let bias = finite_guard(nums.get("bias").copied().unwrap_or(0.0), 0.0);
            let gamma = finite_guard(nums.get("gamma").copied().unwrap_or(1.0), 1.0).clamp(0.05, 8.0);
            if mode != "identity" || (gain - 1.0).abs() > 1e-5 || bias.abs() > 1e-5 {
                out.rgba_f32.par_chunks_exact_mut(4).for_each(|px| {
                    for c in 0..3 {
                        let x = finite_guard(px[c], 0.0) * gain + bias;
                        px[c] = match mode {
                            "identity" => x,
                            "invert" => 1.0 - x,
                            "gamma" => x.signum() * x.abs().powf(1.0 / gamma),
                            "soft_clip" | "tanh" => x.tanh(),
                            "abs" => x.abs(),
                            _ => x,
                        };
                    }
                });
            }
        }
        crate::nle::EffectKind::AdvancedGlitch => {
            let group = layer.glitch_group.clone().unwrap_or_default();
            let premul = surface.alpha == AlphaPolicy::Premultiplied;
            let gf = crate::glitch::GlitchFrame::from_flat_f32_linear(&surface.rgba_f32, w, h, premul);
            let sec_gf = secondary.map(|s| {
                crate::glitch::GlitchFrame::from_flat_f32_linear(
                    &s.rgba_f32,
                    s.width,
                    s.height,
                    s.alpha == AlphaPolicy::Premultiplied,
                )
            });
            let mut gctx = crate::glitch::GlitchExecContext {
                prefer_gpu: crate::gpu::is_gpu_active(),
                secondary_b: sec_gf.as_ref(),
                is_export: true,
                ..crate::glitch::GlitchExecContext::default()
            };
            let (res, diag) = crate::glitch::execute_glitch_group_f32(&gf, &group, &mut gctx);
            if !diag.bypassed {
                let combined = res.to_combined_f32_linear();
                let n = combined.len();
                let mut flat_rgba = Vec::with_capacity(n * 4);
                for p in &combined {
                    let a = p[3].clamp(0.0, 1.0);
                    if premul {
                        flat_rgba.push(p[0]);
                        flat_rgba.push(p[1]);
                        flat_rgba.push(p[2]);
                        flat_rgba.push(a);
                    } else if a > 1e-5 {
                        let inv_a = 1.0 / a;
                        flat_rgba.push(p[0] * inv_a);
                        flat_rgba.push(p[1] * inv_a);
                        flat_rgba.push(p[2] * inv_a);
                        flat_rgba.push(a);
                    } else {
                        flat_rgba.push(0.0);
                        flat_rgba.push(0.0);
                        flat_rgba.push(0.0);
                        flat_rgba.push(0.0);
                    }
                }
                let mut flat_em = Vec::with_capacity(res.emission.len() * 3);
                for e in &res.emission {
                    flat_em.push(e[0]);
                    flat_em.push(e[1]);
                    flat_em.push(e[2]);
                }
                out.precision = SurfacePrecision::F32Linear;
                out.transfer = TransferFunctionKind::Linear;
                out.rgba_f32 = flat_rgba;
                out.emission_f32 = Some(flat_em);
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r03_r05_r06_field_binding_contracts() {
        let b_zero = FieldBinding { strength: 0.0, ..FieldBinding::default() };
        assert_eq!(evaluate_field_binding(0.73, 0.25, &b_zero), 0.73, "R03: strength 0 must be exact identity");

        // R05: bipolar midgray 0.5 -> q=0; multiply factor q=1 neutral
        let b_bip = FieldBinding { in_min: 0.0, in_max: 1.0, out_min: -1.0, out_max: 1.0, strength: 1.0, combine: FieldCombine::Add, ..FieldBinding::default() };
        assert!((evaluate_field_binding(0.5, 0.5, &b_bip) - 0.5).abs() < 1e-6);
        let b_mul = FieldBinding { in_min: 0.0, in_max: 1.0, out_min: 0.0, out_max: 2.0, strength: 1.0, combine: FieldCombine::Multiply, ..FieldBinding::default() };
        assert!((evaluate_field_binding(0.8, 0.5, &b_mul) - 0.8).abs() < 1e-6);

        // R06: equal endpoints finite step, no NaN/div0
        let b_eq = FieldBinding { in_min: 0.5, in_max: 0.5, out_min: 0.0, out_max: 1.0, strength: 1.0, combine: FieldCombine::Replace, ..FieldBinding::default() };
        assert_eq!(evaluate_field_binding(0.2, 0.5, &b_eq), 1.0);
        assert_eq!(evaluate_field_binding(0.2, 0.4, &b_eq), 0.0);
    }

    #[test]
    fn r08_r09_r12_wave_and_wavefolder_exact_analytics() {
        // R08: zero, negative, and full turns exact periodicity
        for wf in ["sine", "triangle", "saw", "pulse", "trapezoid"] {
            let v0 = signed_wave(0.0, wf, 0.5);
            let v1 = signed_wave(1.0, wf, 0.5);
            let vn = signed_wave(-2.0, wf, 0.5);
            assert!((v0 - v1).abs() < 1e-6, "R08 full turn failed for {wf}");
            assert!((v0 - vn).abs() < 1e-6, "R08 negative turn failed for {wf}");
        }
        // R09: quarter turn visibly moves sine
        assert!((signed_wave(0.0, "sine", 0.5) - signed_wave(0.25, "sine", 0.5)).abs() > 0.99);

        // R12: analytical wavefold points fold(0)=0, fold(1)=1, fold(2)=0, fold(3)=-1, fold(-1)=-1
        assert!((fold_signal(0.0) - 0.0).abs() < 1e-6);
        assert!((fold_signal(1.0) - 1.0).abs() < 1e-6);
        assert!((fold_signal(2.0) - 0.0).abs() < 1e-6);
        assert!((fold_signal(3.0) - (-1.0)).abs() < 1e-6);
        assert!((fold_signal(-1.0) - (-1.0)).abs() < 1e-6);
    }

    #[test]
    fn r16_r39_color_encoder_identity_preserves_alpha() {
        let src = vec![120, 64, 210, 137, 10, 240, 30, 0];
        let mut strs = HashMap::new();
        strs.insert("mode".into(), "rgb_identity".into());
        let out = fx_signal_color_encoder(&src, 2, 1, &HashMap::new(), &strs, &[], None);
        assert_eq!(out, src, "R16/R39: rgb_identity must preserve exact RGB and alpha");
    }

    #[test]
    fn r10_r11_oscillator_am_pm_fm_hard_sync_discrimination() {
        let w = 64u32;
        let h = 16u32;
        let mut ramp = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let v = ((x as f32 / (w - 1) as f32) * 255.0) as u8;
                ramp[i] = v; ramp[i + 1] = v; ramp[i + 2] = v; ramp[i + 3] = 255;
            }
        }
        let ctx = RenderContext::for_frame(0, 30.0, w, h);
        let mut nums = HashMap::new();
        nums.insert("cycles".into(), 6.0);
        nums.insert("angle_deg".into(), 0.0);
        nums.insert("mod_depth".into(), 2.0);
        let mut outs = Vec::new();
        for mode in ["none", "am", "pm", "fm", "ring", "hard_sync"] {
            let mut strs = HashMap::new();
            strs.insert("mod_mode".into(), mode.into());
            outs.push((mode, fx_signal_oscillator(&ramp, w, h, &nums, &strs, &[], None, &ctx)));
        }
        // Every mode must produce a distinct finite visual signature on a ramp!
        for i in 0..outs.len() {
            for j in (i + 1)..outs.len() {
                let diff: u64 = outs[i].1.iter().zip(&outs[j].1).map(|(&a, &b)| a.abs_diff(b) as u64).sum();
                assert!(diff > 500, "Modes {} and {} unexpectedly identical", outs[i].0, outs[j].0);
            }
        }
    }

    #[test]
    fn r04_constant_field_dither_matches_uniform_and_field_only_layer_hidden() {
        use crate::compositor::{render_image_document_ex, ImageDocument, ImageLayer, ImageLayerContent};
        use crate::config::{Algorithm, RenderConfig};
        use crate::nle::{EffectKind, EffectLayer};

        let w = 32u32;
        let h = 24u32;
        let mut img = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                img[i] = ((x * 8) % 256) as u8;
                img[i + 1] = ((y * 10) % 256) as u8;
                img[i + 2] = 140;
                img[i + 3] = 255;
            }
        }
        let mut cfg = RenderConfig::default();
        cfg.dither.algorithm = Algorithm::Bayer8;
        cfg.dither.spread = 0.7;

        let mut d_uniform = EffectLayer::new(10, EffectKind::Dither);
        d_uniform.dither_config = Some(cfg.clone());

        let mut d_const_field = EffectLayer::new(11, EffectKind::Dither);
        let mut cfg_base = cfg.clone();
        cfg_base.dither.spread = 0.2; // base 0.2 + constant field (+0.5) => exact 0.7!
        d_const_field.dither_config = Some(cfg_base);
        d_const_field.field_bindings.push(FieldBinding {
            param_id: "spread".into(),
            source_layer_id: 2,
            channel: FieldChannel::Luma,
            in_min: 0.0,
            in_max: 1.0,
            out_min: 0.5,
            out_max: 0.5, // constant +0.5
            invert: false,
            strength: 1.0,
            combine: FieldCombine::Add,
            address: FieldAddress::Clamp,
            enabled: true,
            ..FieldBinding::default()
        });

        let mut doc_uniform = ImageDocument {
            canvas_width: w,
            canvas_height: h,
            ..ImageDocument::default()
        };
        doc_uniform.layers[0].effects.push(d_uniform);

        let mut doc_field = ImageDocument {
            canvas_width: w,
            canvas_height: h,
            ..ImageDocument::default()
        };
        doc_field.layers[0].effects.push(d_const_field);
        // Field-only bright red solid helper: must NOT bleed red visually onto canvas (SYN-004)!
        doc_field.layers.push(ImageLayer {
            id: 2,
            name: "Hidden Field Helper".into(),
            field_only: true,
            content: ImageLayerContent::Solid { color: [255, 0, 0, 255] },
            ..ImageLayer::default()
        });

        let ctx = RenderContext::for_frame(0, 30.0, w, h);
        let mut mc = HashMap::new();
        let cl = HashMap::new();
        let (out_u, _, _) = render_image_document_ex(
            &doc_uniform, &img, w, h, &cfg, &ctx, false, false, &cl, None, &mut mc, None, 0,
        );
        let (out_f, _, _) = render_image_document_ex(
            &doc_field, &img, w, h, &cfg, &ctx, false, false, &cl, None, &mut mc, None, 0,
        );
        assert_eq!(out_u, out_f, "R04/SYN-004: constant field_only helper must match uniform dither bit-identically");
    }

    #[test]
    fn milestone1_generators_and_flagship_presets_render_cleanly() {
        use crate::compositor::render_generator_rgba;
        use crate::nle::apply_effect_layers_v2;
        use crate::preset_store::builtin_preset_records;
        use crate::config::RenderConfig;

        let w = 48u32;
        let h = 32u32;
        for kind in [
            GeneratorKind::Wave,
            GeneratorKind::SignalRamp,
            GeneratorKind::SmoothNoise,
            GeneratorKind::FractalNoise,
            GeneratorKind::Voronoi,
            GeneratorKind::Plasma,
            GeneratorKind::Spiral,
            GeneratorKind::Truchet,
            GeneratorKind::Interference,
        ] {
            let g = render_generator_rgba(w, h, kind, 42, 16.0);
            assert_eq!(g.len(), (w * h * 4) as usize);
            let min_v = g.chunks_exact(4).map(|p| p[0]).min().unwrap();
            let max_v = g.chunks_exact(4).map(|p| p[0]).max().unwrap();
            assert!(max_v > min_v, "Generator {:?} rendered flat constant image", kind);
        }

        let presets = builtin_preset_records();
        let ctx = RenderContext::for_frame(0, 30.0, w, h);
        let src = render_generator_rgba(w, h, GeneratorKind::RadialEdge, 42, 16.0);
        let base_cfg = RenderConfig::default();
        for pid in ["builtin:spectral_portrait", "builtin:three_carrier_interference"] {
            let rec = presets.iter().find(|p| p.preset_id == pid).expect("missing flagship preset");
            let layers: Vec<_> = rec.stages.iter().map(|s| s.layer.clone()).collect();
            let out = apply_effect_layers_v2(&src, w, h, &ctx, false, &base_cfg, &layers, None, None);
            assert_eq!(out.len(), src.len());
            let non_black = out.chunks_exact(4).filter(|p| p[0] > 10 || p[1] > 10 || p[2] > 10).count();
            assert!(non_black > 50, "Preset {pid} produced mostly black output");
        }
    }
}
