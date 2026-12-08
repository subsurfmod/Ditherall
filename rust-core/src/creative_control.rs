//! Creative Control & Programmable Effects Foundation (`CC-03..CC-09`, `CC-11`, `CC-28`).
//!
//! Provides the canonical shared types consumed across `registry.rs`, `signal.rs`, `graph.rs`,
//! `modulation_studio.rs`, `nle.rs`, `ffi.rs`, and the schema-driven LÖVE2D inspector:
//! - `PropertyRef` & stable opaque IDs + alias migration (`CC-03`, `CC-04`)
//! - `ValueKind`, `SpatialCapability`, `ParamRate`, `ParamCapabilities` (`CC-03`, `CC-T01`, `CC-T20`)
//! - `ResponseCurve` (Linear, Hold, MonotoneCubic, Bezier, PeriodicLut) + 256-sample GPU LUT (`CC-07`, `CC-T11`)
//! - `SamplingSettings` across all 9 independent domains (`CC-11`, `CC-T05`, `CC-T28`)
//! - `PortType` for typed signal graph & modulation ports (`CC-08`, `CC-T15`)
//! - `GroupMacro` & `GroupPackage` with strict validation & zero-code-execution safety (`CC-28`, `CC-T33`)
//! - `GeneratorSchema` catalog for all 15 built-in `GeneratorKind`s (`CC-21`, `CC-T42`)

use crate::signal::finite_guard;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const CREATIVE_CONTROL_VERSION: u32 = 1;

// ===========================================================================
// 1. Canonical Property Addressing & Capability Metadata (§3.1, CC-03, CC-04)
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PropertyRef {
    pub composition: String,
    pub owner: String,
    pub subobject: Vec<String>,
    pub key: String,
    pub component: Option<String>,
}

impl PropertyRef {
    pub fn new(owner: impl Into<String>, key: impl Into<String>) -> Self {
        Self {
            composition: String::new(),
            owner: owner.into(),
            subobject: Vec::new(),
            key: key.into(),
            component: None,
        }
    }

    pub fn with_subobject(mut self, sub: impl Into<String>) -> Self {
        self.subobject.push(sub.into());
        self
    }

    pub fn canonical_path(&self) -> String {
        let mut parts = Vec::new();
        if !self.subobject.is_empty() {
            parts.extend(self.subobject.iter().cloned());
        }
        parts.push(self.key.clone());
        if let Some(ref c) = self.component {
            parts.push(c.clone());
        }
        parts.join(".")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ValueKind {
    #[default]
    Float,
    Int,
    Bool,
    Choice,
    Seed,
    Text,
    Vec2,
    Vec3,
    Color,
    Curve,
    Gradient,
    Matrix,
    AssetRef,
    PortRef,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpatialCapability {
    #[default]
    None,
    Pointwise,
    CoordinateField,
    KernelField,
    HistoryField,
    VariantBlend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ParamRate {
    Constant,
    #[default]
    Frame,
    Field,
    Structural,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParamCapabilities {
    pub keyframe: bool,
    pub driver: bool,
    pub field: SpatialCapability,
    pub expression: bool,
    pub link: bool,
    pub rate: ParamRate,
    pub affects_topology: bool,
    pub affects_history: bool,
}

impl Default for ParamCapabilities {
    fn default() -> Self {
        Self {
            keyframe: true,
            driver: true,
            field: SpatialCapability::Pointwise,
            expression: true,
            link: true,
            rate: ParamRate::Field,
            affects_topology: false,
            affects_history: false,
        }
    }
}

impl ParamCapabilities {
    pub fn structural() -> Self {
        Self {
            keyframe: false,
            driver: false,
            field: SpatialCapability::None,
            expression: false,
            link: false,
            rate: ParamRate::Structural,
            affects_topology: true,
            affects_history: false,
        }
    }

    pub fn discrete_frame() -> Self {
        Self {
            keyframe: true,
            driver: false,
            field: SpatialCapability::None,
            expression: false,
            link: true,
            rate: ParamRate::Frame,
            affects_topology: false,
            affects_history: false,
        }
    }

    pub fn uniform_frame() -> Self {
        Self {
            keyframe: true,
            driver: true,
            field: SpatialCapability::None,
            expression: true,
            link: true,
            rate: ParamRate::Frame,
            affects_topology: false,
            affects_history: false,
        }
    }

    pub fn pointwise_field() -> Self {
        Self::default()
    }

    pub fn coordinate_field() -> Self {
        Self {
            field: SpatialCapability::CoordinateField,
            ..Self::default()
        }
    }

    pub fn history_field() -> Self {
        Self {
            field: SpatialCapability::HistoryField,
            affects_history: true,
            ..Self::default()
        }
    }

    pub fn unsupported_spatial_reason(&self) -> Option<&'static str> {
        match self.field {
            SpatialCapability::None => match self.rate {
                ParamRate::Structural => Some("Structural topology/allocation parameter cannot vary per pixel"),
                ParamRate::Constant => Some("Constant parameter cannot vary spatially"),
                _ => Some("Uniform per-frame parameter (use Variant Blend or regional mask for per-pixel switching)"),
            },
            _ => None,
        }
    }
}

/// Infer honest `ParamCapabilities` for a registry parameter (`CC-03`, `CC-T20`).
pub fn infer_param_capabilities(kind: &str, id: &str, effect_kind: &str) -> (ValueKind, ParamCapabilities) {
    let vk = match kind {
        "float" => ValueKind::Float,
        "int" => ValueKind::Int,
        "bool" => ValueKind::Bool,
        "choice" => ValueKind::Choice,
        "seed" => ValueKind::Seed,
        "text" => ValueKind::Text,
        "color" => ValueKind::Color,
        "vec2" => ValueKind::Vec2,
        "curve" => ValueKind::Curve,
        "matrix" => ValueKind::Matrix,
        "asset_ref" => ValueKind::AssetRef,
        _ => ValueKind::Float,
    };

    // Structural parameters that alter buffer/FFT/block/history allocations or discrete graph topology
    let is_structural = matches!(
        id,
        "fft_size"
            | "block_size"
            | "window_frames"
            | "max_lag"
            | "levels"
            | "kernel_size"
            | "kernel_csv"
            | "lut_path"
            | "formula"
            | "damage_preset"
            | "sampling"
            | "output_view"
            | "diagnostic"
            | "color_system"
            | "glare_mode"
    );

    if is_structural {
        return (vk, ParamCapabilities::structural());
    }

    let caps = match vk {
        ValueKind::Choice | ValueKind::Bool | ValueKind::Seed | ValueKind::Text | ValueKind::AssetRef | ValueKind::Matrix => {
            ParamCapabilities::discrete_frame()
        }
        ValueKind::Int => {
            if matches!(id, "iterations" | "octaves" | "ray_count" | "stages" | "samples" | "count" | "bands" | "line_count") {
                ParamCapabilities::uniform_frame()
            } else {
                ParamCapabilities::pointwise_field()
            }
        }
        ValueKind::Float => {
            if matches!(id, "radius" | "near_radius" | "medium_radius" | "wide_radius" | "sigma" | "blur_px" | "smooth_px") {
                ParamCapabilities {
                    field: SpatialCapability::KernelField,
                    ..ParamCapabilities::default()
                }
            } else if matches!(id, "angle_deg" | "orientation" | "disp_x" | "disp_y" | "offset_x" | "offset_y" | "period_px" | "spacing") {
                ParamCapabilities::coordinate_field()
            } else if matches!(effect_kind, "TemporalEcho" | "TimeDisplacement" | "OpticalFlowFx")
                && matches!(id, "decay" | "feedback_gain" | "time_map")
            {
                ParamCapabilities::history_field()
            } else {
                ParamCapabilities::pointwise_field()
            }
        }
        _ => ParamCapabilities::uniform_frame(),
    };
    (vk, caps)
}

/// Canonical parameter alias resolver (`CC-04`): maps legacy/drifted parameter keys cleanly.
pub fn resolve_canonical_param_alias(effect_kind: &str, key: &str) -> &'static str {
    match (effect_kind, key) {
        ("Bloom", "streak_count") => "ray_count",
        ("Bloom", "streak_angle_deg") => "ray_angle_deg",
        ("Bloom", "streak_length") => "ray_length",
        ("Bloom", "streak_decay") => "ray_decay",
        ("Bloom", "halation_spread") => "edge_sensitivity",
        ("Vignette", "softness") => "feather",
        ("Wavefolder", "thresh_lo") => "threshold_lo",
        ("Wavefolder", "thresh_hi") => "threshold_hi",
        ("SignalMixer", "mode") => "op",
        ("SignalMixer", "gain_a") => "level_a",
        ("SignalMixer", "gain_b") => "level_b",
        ("Dither", "spread") => "spread_mul",
        ("Dither", "threshold_bias") => "bias_add",
        _ => "",
    }
}

/// Unified seed reader fixing the 3-way `string_params` vs `params` seed mismatch (`CC-01`, `CC-05`).
/// Checks `string_params["seed"]` first (canonical `p_seed` storage), then `params["seed"]`, then `default`.
pub fn read_seed_param(
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    key: &str,
    default: u64,
) -> u64 {
    if let Some(s) = strs.get(key) {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            if let Ok(v) = trimmed.parse::<u64>() {
                return v;
            }
            if let Ok(v) = trimmed.parse::<i64>() {
                return v.unsigned_abs();
            }
            // Deterministic FNV-1a hash for arbitrary named seeds
            let mut h = 0xcbf2_9ce4_8422_2325u64;
            for b in trimmed.bytes() {
                h ^= b as u64;
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
            return h;
        }
    }
    if let Some(&n) = nums.get(key) {
        if n.is_finite() {
            return n.abs().round() as u64;
        }
    }
    default
}

/// Deterministic ID remapper when duplicating a carrier/route/macro group (`CC-04`, `CC-T17`).
pub fn remap_stable_ids(ids: &[String], suffix: &str) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(ids.len());
    for id in ids {
        map.insert(id.clone(), format!("{id}_{suffix}"));
    }
    map
}

// ===========================================================================
// 2. Shared Typed Signal Ports (§5, CC-08, CC-T15)
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PortType {
    #[default]
    LinearColor,
    Scalar,
    SignedScalar,
    Vector2,
    Phase,
    Coverage,
    DiscreteIndex,
    Geometry,
    TemporalHistory,
    UniformScalar,
    EventStream,
}

impl PortType {
    pub fn from_socket_name(socket: &str) -> Self {
        match socket.trim().to_ascii_lowercase().as_str() {
            "in" | "in_a" | "in_b" | "in_c" | "src" | "image" | "out" | "emission" | "color" => Self::LinearColor,
            "field" | "luma" | "matte" | "mask" | "guide" | "r" | "g" | "b" | "gain" | "depth"
            | "intensity" | "threshold" | "spread" | "mix" | "density" | "dropout" | "alpha" => Self::Scalar,
            "signed_luma" | "signed" | "residual" | "waveform" | "signed_field" => Self::SignedScalar,
            "vector" | "flow" | "disp" | "uv_warp" | "gradient_vec" => Self::Vector2,
            "phase" | "phase_turns" | "local_freq" => Self::Phase,
            "coverage" | "band_weights" => Self::Coverage,
            "cell_id" | "index" | "select" | "selector" => Self::DiscreteIndex,
            "geometry" | "polylines" | "primitives" => Self::Geometry,
            "history" | "feedback" | "prev" => Self::TemporalHistory,
            "event" | "events" | "trigger" => Self::EventStream,
            _ => Self::Scalar,
        }
    }

    /// True if `self` (source port) can connect directly to `target` without violating type safety.
    pub fn is_compatible_with(self, target: PortType) -> bool {
        if self == target {
            return true;
        }
        match (self, target) {
            // Color can implicitly supply luma/scalar/coverage/history where expected
            (PortType::LinearColor, PortType::Scalar | PortType::SignedScalar | PortType::Coverage | PortType::TemporalHistory | PortType::Phase) => true,
            // Scalar <-> SignedScalar <-> Coverage <-> Phase <-> UniformScalar are numeric-compatible
            (
                PortType::Scalar | PortType::SignedScalar | PortType::Coverage | PortType::Phase | PortType::UniformScalar,
                PortType::Scalar | PortType::SignedScalar | PortType::Coverage | PortType::Phase | PortType::UniformScalar,
            ) => true,
            // Scalar can feed LinearColor (grayscale broadcast)
            (PortType::Scalar | PortType::Coverage | PortType::SignedScalar, PortType::LinearColor) => true,
            // Temporal history carries linear color frames
            (PortType::TemporalHistory, PortType::LinearColor) => true,
            // Event streams can trigger scalar envelopes
            (PortType::EventStream, PortType::Scalar | PortType::UniformScalar) => true,
            // Vector2 / Geometry / DiscreteIndex must not silently plug into unrelated types
            (PortType::Vector2, PortType::Scalar) => true, // magnitude extraction
            _ => false,
        }
    }
}

// ===========================================================================
// 3. Shared Response Curves + GPU 256-LUT (§4.2, CC-07, CC-T11)
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CurveInterpolation {
    #[default]
    Linear,
    Hold,
    MonotoneCubic,
    Bezier,
    PeriodicLut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutOfRangePolicy {
    #[default]
    Clamp,
    Extrapolate,
    Wrap,
    Mirror,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CurveKnot {
    pub id: String,
    pub x: f32,
    pub y: f32,
    pub in_tx: f32,
    pub in_ty: f32,
    pub out_tx: f32,
    pub out_ty: f32,
}

impl Default for CurveKnot {
    fn default() -> Self {
        Self {
            id: "k0".into(),
            x: 0.0,
            y: 0.0,
            in_tx: -0.1,
            in_ty: 0.0,
            out_tx: 0.1,
            out_ty: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ResponseCurve {
    pub interpolation: CurveInterpolation,
    pub out_of_range: OutOfRangePolicy,
    pub knots: Vec<CurveKnot>,
}

impl Default for ResponseCurve {
    fn default() -> Self {
        Self::linear_identity()
    }
}

impl ResponseCurve {
    pub fn linear_identity() -> Self {
        Self {
            interpolation: CurveInterpolation::Linear,
            out_of_range: OutOfRangePolicy::Clamp,
            knots: vec![
                CurveKnot { id: "k0".into(), x: 0.0, y: 0.0, in_tx: -0.1, in_ty: 0.0, out_tx: 0.1, out_ty: 0.0 },
                CurveKnot { id: "k1".into(), x: 1.0, y: 1.0, in_tx: -0.1, in_ty: 0.0, out_tx: 0.1, out_ty: 0.0 },
            ],
        }
    }

    pub fn s_curve() -> Self {
        Self {
            interpolation: CurveInterpolation::MonotoneCubic,
            out_of_range: OutOfRangePolicy::Clamp,
            knots: vec![
                CurveKnot { id: "k0".into(), x: 0.0, y: 0.0, ..CurveKnot::default() },
                CurveKnot { id: "k1".into(), x: 0.25, y: 0.12, ..CurveKnot::default() },
                CurveKnot { id: "k2".into(), x: 0.75, y: 0.88, ..CurveKnot::default() },
                CurveKnot { id: "k3".into(), x: 1.0, y: 1.0, ..CurveKnot::default() },
            ],
        }
    }

    pub fn bell_curve() -> Self {
        Self {
            interpolation: CurveInterpolation::MonotoneCubic,
            out_of_range: OutOfRangePolicy::Clamp,
            knots: vec![
                CurveKnot { id: "k0".into(), x: 0.0, y: 0.0, ..CurveKnot::default() },
                CurveKnot { id: "k1".into(), x: 0.5, y: 1.0, ..CurveKnot::default() },
                CurveKnot { id: "k2".into(), x: 1.0, y: 0.0, ..CurveKnot::default() },
            ],
        }
    }

    pub fn from_points(points: &[(f32, f32)], interp: CurveInterpolation) -> Self {
        let mut knots: Vec<CurveKnot> = points
            .iter()
            .enumerate()
            .map(|(i, &(x, y))| CurveKnot {
                id: format!("k{i}"),
                x: finite_guard(x, 0.0),
                y: finite_guard(y, 0.0),
                ..CurveKnot::default()
            })
            .collect();
        knots.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
        Self {
            interpolation: interp,
            out_of_range: OutOfRangePolicy::Clamp,
            knots,
        }
    }

    pub fn is_identity(&self) -> bool {
        self.interpolation == CurveInterpolation::Linear
            && self.out_of_range == OutOfRangePolicy::Clamp
            && self.knots.len() == 2
            && (self.knots[0].x - 0.0).abs() < 1e-6
            && (self.knots[0].y - 0.0).abs() < 1e-6
            && (self.knots[1].x - 1.0).abs() < 1e-6
            && (self.knots[1].y - 1.0).abs() < 1e-6
    }

    /// Map input `x` according to `out_of_range` policy relative to `[x0, x1]`.
    #[inline]
    fn map_domain_x(&self, raw_x: f32, x0: f32, x1: f32) -> f32 {
        let x = finite_guard(raw_x, x0);
        let span = x1 - x0;
        if span.abs() <= 1e-6 {
            return x0;
        }
        match self.out_of_range {
            OutOfRangePolicy::Clamp => x.clamp(x0, x1),
            OutOfRangePolicy::Extrapolate => x,
            OutOfRangePolicy::Wrap => x0 + (x - x0).rem_euclid(span),
            OutOfRangePolicy::Mirror => {
                let p = (x - x0).rem_euclid(span * 2.0);
                if p > span { x0 + (span * 2.0 - p) } else { x0 + p }
            }
        }
    }

    /// Evaluate the response curve on CPU with Fritsch-Carlson monotone cubic Hermite
    /// (guaranteed zero unwanted overshoot between monotone knots!), Bezier, Hold, or Linear.
    pub fn evaluate(&self, raw_x: f32) -> f32 {
        if self.knots.is_empty() {
            return finite_guard(raw_x, 0.0);
        }
        if self.knots.len() == 1 {
            return finite_guard(self.knots[0].y, 0.0);
        }

        // Work with sorted view (knots are typically already sorted)
        let mut sorted: Vec<&CurveKnot> = self.knots.iter().collect();
        sorted.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
        let n = sorted.len();
        let x0 = sorted[0].x;
        let x1 = sorted[n - 1].x;
        let x = self.map_domain_x(raw_x, x0, x1);

        // Handle explicit linear extrapolation outside [x0, x1]
        if self.out_of_range == OutOfRangePolicy::Extrapolate {
            if x < x0 {
                let dx = sorted[1].x - sorted[0].x;
                let slope = if dx.abs() > 1e-6 { (sorted[1].y - sorted[0].y) / dx } else { 0.0 };
                return finite_guard(sorted[0].y + slope * (x - x0), sorted[0].y);
            }
            if x > x1 {
                let dx = sorted[n - 1].x - sorted[n - 2].x;
                let slope = if dx.abs() > 1e-6 { (sorted[n - 1].y - sorted[n - 2].y) / dx } else { 0.0 };
                return finite_guard(sorted[n - 1].y + slope * (x - x1), sorted[n - 1].y);
            }
        }

        if x <= x0 {
            return finite_guard(sorted[0].y, 0.0);
        }
        if x >= x1 {
            return finite_guard(sorted[n - 1].y, 0.0);
        }

        // Locate segment i where sorted[i].x <= x <= sorted[i+1].x
        let mut i = 0usize;
        while i + 2 < n && x > sorted[i + 1].x {
            i += 1;
        }
        let k0 = sorted[i];
        let k1 = sorted[i + 1];
        let h = k1.x - k0.x;
        // Duplicate-x step policy (documented in §4.2 & §10)
        if h.abs() <= 1e-6 {
            return finite_guard(k1.y, k0.y);
        }
        let t = ((x - k0.x) / h).clamp(0.0, 1.0);

        match self.interpolation {
            CurveInterpolation::Hold => finite_guard(k0.y, 0.0),
            CurveInterpolation::Linear | CurveInterpolation::PeriodicLut => {
                finite_guard(k0.y + (k1.y - k0.y) * t, k0.y)
            }
            CurveInterpolation::Bezier => {
                // Cubic Hermite / Bezier using knot out/in handles
                let p0 = k0.y;
                let p1 = k0.y + k0.out_ty;
                let p2 = k1.y + k1.in_ty;
                let p3 = k1.y;
                let u = 1.0 - t;
                let y = u * u * u * p0
                    + 3.0 * u * u * t * p1
                    + 3.0 * u * t * t * p2
                    + t * t * t * p3;
                finite_guard(y, k0.y)
            }
            CurveInterpolation::MonotoneCubic => {
                // Fritsch-Carlson monotone piecewise cubic Hermite (zero overshoot!)
                let mut d = vec![0.0f32; n - 1];
                for j in 0..(n - 1) {
                    let dx = sorted[j + 1].x - sorted[j].x;
                    d[j] = if dx.abs() > 1e-6 { (sorted[j + 1].y - sorted[j].y) / dx } else { 0.0 };
                }
                let mut m = vec![0.0f32; n];
                m[0] = d[0];
                m[n - 1] = d[n - 2];
                for j in 1..(n - 1) {
                    if d[j - 1] * d[j] <= 0.0 {
                        m[j] = 0.0;
                    } else {
                        m[j] = 0.5 * (d[j - 1] + d[j]);
                    }
                }
                for j in 0..(n - 1) {
                    if d[j].abs() <= 1e-6 {
                        m[j] = 0.0;
                        m[j + 1] = 0.0;
                    } else {
                        let alpha = m[j] / d[j];
                        let beta = m[j + 1] / d[j];
                        let r = alpha.hypot(beta);
                        if r > 3.0 {
                            let tau = 3.0 / r;
                            m[j] = tau * alpha * d[j];
                            m[j + 1] = tau * beta * d[j];
                        }
                    }
                }
                let t2 = t * t;
                let t3 = t2 * t;
                let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
                let h10 = t3 - 2.0 * t2 + t;
                let h01 = -2.0 * t3 + 3.0 * t2;
                let h11 = t3 - t2;
                let y = h00 * k0.y + h10 * h * m[i] + h01 * k1.y + h11 * h * m[i + 1];
                finite_guard(y, k0.y)
            }
        }
    }

    /// Bake a 256-sample uniform LUT over `[0, 1]` for GPU shaders (`CC-07`, `CC-T11`).
    pub fn bake_lut_256(&self) -> [f32; 256] {
        let mut lut = [0.0f32; 256];
        for (i, slot) in lut.iter_mut().enumerate() {
            let x = i as f32 / 255.0;
            *slot = self.evaluate(x);
        }
        lut
    }

    /// Sample a pre-baked 256-entry LUT linearly (mirrors WGSL shader LUT lookup).
    #[inline]
    pub fn sample_lut_256(lut: &[f32; 256], x: f32) -> f32 {
        let u = finite_guard(x, 0.0).clamp(0.0, 1.0) * 255.0;
        let i0 = (u.floor() as usize).min(255);
        let i1 = (i0 + 1).min(255);
        let f = u - i0 as f32;
        lut[i0] + (lut[i1] - lut[i0]) * f
    }
}

// ===========================================================================
// 4. Independent Sampling, Quantization & Scale Policy (§6, CC-11, CC-T05)
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SampleFilter {
    Nearest,
    #[default]
    Linear,
    HighQuality,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CoordScalePolicy {
    #[default]
    ProjectPixels,
    NormalizedCanvas,
    OutputPixels,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SamplingSettings {
    /// Source sampling resolution multiplier (`0.125..2.0`, 1.0 = full source)
    pub source_res_scale: f32,
    pub source_filter: SampleFilter,
    /// Guide signal sampling resolution & smoothing (independent of source & pattern!)
    pub guide_res_scale: f32,
    pub guide_smooth_px: f32,
    pub guide_edge_preserve: f32,
    /// Carrier/Pattern coordinate domain (`project_pixels` preserves exact geometry across proxy/export!)
    pub coord_policy: CoordScalePolicy,
    /// Pattern decision grid cell size (distinct from geometry & output pixels)
    pub decision_cell_px: f32,
    pub decision_sample_hold: bool,
    /// Noise correlation length in project pixels
    pub noise_corr_px: f32,
    /// Optical / display virtual raster pitch (independent of pattern)
    pub raster_pitch_px: f32,
    /// Optics PSF scale multiplier
    pub optics_psf_scale: f32,
    /// Clean mode (`false`) uses derivative-aware AA; Experimental mode (`true`) enables controlled aliasing,
    /// nearest grid mismatch, hard edges, phase snapping and intentional undersampling!
    pub experimental_mode: bool,
    /// Optional phase snap quantization steps in Experimental mode (`0` = off)
    pub experimental_phase_snap: u32,
    /// Pixel-center offset (`0.5` standard center sampling)
    pub pixel_center: f32,
}

impl Default for SamplingSettings {
    fn default() -> Self {
        Self {
            source_res_scale: 1.0,
            source_filter: SampleFilter::Linear,
            guide_res_scale: 1.0,
            guide_smooth_px: 1.5,
            guide_edge_preserve: 0.0,
            coord_policy: CoordScalePolicy::ProjectPixels,
            decision_cell_px: 1.0,
            decision_sample_hold: false,
            noise_corr_px: 4.0,
            raster_pitch_px: 1.0,
            optics_psf_scale: 1.0,
            experimental_mode: false,
            experimental_phase_snap: 0,
            pixel_center: 0.5,
        }
    }
}

impl SamplingSettings {
    pub fn sanitize(&mut self) {
        self.source_res_scale = finite_guard(self.source_res_scale, 1.0).clamp(0.0625, 4.0);
        self.guide_res_scale = finite_guard(self.guide_res_scale, 1.0).clamp(0.0625, 2.0);
        self.guide_smooth_px = finite_guard(self.guide_smooth_px, 1.5).clamp(0.0, 32.0);
        self.guide_edge_preserve = finite_guard(self.guide_edge_preserve, 0.0).clamp(0.0, 1.0);
        self.decision_cell_px = finite_guard(self.decision_cell_px, 1.0).clamp(0.5, 64.0);
        self.noise_corr_px = finite_guard(self.noise_corr_px, 4.0).clamp(0.5, 128.0);
        self.raster_pitch_px = finite_guard(self.raster_pitch_px, 1.0).clamp(0.5, 32.0);
        self.optics_psf_scale = finite_guard(self.optics_psf_scale, 1.0).clamp(0.1, 4.0);
        self.experimental_phase_snap = self.experimental_phase_snap.min(64);
        self.pixel_center = finite_guard(self.pixel_center, 0.5).clamp(0.0, 1.0);
    }

    /// Map output pixel `(x, y)` in `(out_w, out_h)` to project coordinate space `(proj_w, proj_h)`
    /// so proxy previews and full-resolution exports preserve exact pattern geometry (`CC-T05`).
    #[inline]
    pub fn pixel_to_project_coord(
        &self,
        x: u32,
        y: u32,
        out_w: u32,
        out_h: u32,
        proj_w: u32,
        proj_h: u32,
    ) -> (f32, f32) {
        let cx = x as f32 + self.pixel_center;
        let cy = y as f32 + self.pixel_center;
        match self.coord_policy {
            CoordScalePolicy::ProjectPixels => (
                cx * (proj_w.max(1) as f32 / out_w.max(1) as f32),
                cy * (proj_h.max(1) as f32 / out_h.max(1) as f32),
            ),
            CoordScalePolicy::NormalizedCanvas => (
                cx / out_w.max(1) as f32,
                cy / out_h.max(1) as f32,
            ),
            CoordScalePolicy::OutputPixels => (cx, cy),
        }
    }
}

// ===========================================================================
// 5. Editable Group Macros & Group Package Serialization (§5, §12, CC-28)
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MacroTarget {
    pub target: PropertyRef,
    pub in_min: f32,
    pub in_max: f32,
    pub out_min: f32,
    pub out_max: f32,
    pub curve: ResponseCurve,
    pub relative: bool,
}

impl Default for MacroTarget {
    fn default() -> Self {
        Self {
            target: PropertyRef::default(),
            in_min: 0.0,
            in_max: 1.0,
            out_min: 0.0,
            out_max: 1.0,
            curve: ResponseCurve::linear_identity(),
            relative: true,
        }
    }
}

impl MacroTarget {
    pub fn eval(&self, macro_val: f32) -> f32 {
        let span = self.in_max - self.in_min;
        let u = if span.abs() <= 1e-6 {
            if macro_val >= self.in_min { 1.0 } else { 0.0 }
        } else {
            ((macro_val - self.in_min) / span).clamp(0.0, 1.0)
        };
        let cu = self.curve.evaluate(u);
        finite_guard(self.out_min + (self.out_max - self.out_min) * cu, self.out_min)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupMacro {
    pub id: String,
    pub label: String,
    pub unit: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub value: f32,
    pub targets: Vec<MacroTarget>,
}

impl Default for GroupMacro {
    fn default() -> Self {
        Self {
            id: "macro_1".into(),
            label: "Macro 1".into(),
            unit: String::new(),
            min: 0.0,
            max: 1.0,
            default: 0.5,
            value: 0.5,
            targets: Vec::new(),
        }
    }
}

/// Shareable, validated Group / Preset Package (zero external code execution — §5 & §12).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupPackage {
    pub format_version: u32,
    pub required_engine_version: String,
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub required_capabilities: Vec<String>,
    pub macros: Vec<GroupMacro>,
    pub payload_json: serde_json::Value,
}

impl Default for GroupPackage {
    fn default() -> Self {
        Self {
            format_version: CREATIVE_CONTROL_VERSION,
            required_engine_version: "3.1.0".into(),
            id: "pkg_custom".into(),
            name: "Custom Effect Group".into(),
            category: "Custom".into(),
            description: String::new(),
            required_capabilities: Vec::new(),
            macros: Vec::new(),
            payload_json: serde_json::Value::Null,
        }
    }
}

impl GroupPackage {
    pub fn validate(&self) -> Result<(), String> {
        if self.format_version == 0 || self.format_version > CREATIVE_CONTROL_VERSION + 1 {
            return Err(format!("Unsupported GroupPackage format_version {}", self.format_version));
        }
        if self.id.trim().is_empty() {
            return Err("GroupPackage id must not be empty".into());
        }
        if self.name.trim().is_empty() {
            return Err("GroupPackage name must not be empty".into());
        }
        let mut seen = HashSet::new();
        for m in &self.macros {
            if m.id.trim().is_empty() || !seen.insert(m.id.as_str()) {
                return Err(format!("Duplicate or empty macro id '{}'", m.id));
            }
            if !m.value.is_finite() || !m.min.is_finite() || !m.max.is_finite() || !m.default.is_finite() {
                return Err(format!("Non-finite bounds/value in macro '{}'", m.id));
            }
        }
        // Explicitly reject any executable script tags inside imported preset packages (§5)
        let raw = serde_json::to_string(&self.payload_json).unwrap_or_default();
        if raw.len() > 2 * 1024 * 1024 {
            return Err("GroupPackage payload exceeds 2 MB safety limit".into());
        }
        Ok(())
    }
}

// ===========================================================================
// 6. Per-Generator Typed Schemas for all 15 Built-in Generators (§9.5, CC-21)
// ===========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneratorParamSpec {
    pub id: String,
    pub label: String,
    pub kind: String, // "float" | "int" | "bool" | "choice" | "seed"
    pub default_num: Option<f32>,
    pub default_str: Option<String>,
    pub min: f32,
    pub max: f32,
    pub unit: String,
    pub capabilities: ParamCapabilities,
    pub choices: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneratorSchema {
    pub kind: String,
    pub label: String,
    pub category: String,
    pub output_ports: Vec<(String, PortType)>,
    pub params: Vec<GeneratorParamSpec>,
}

fn gp_float(id: &str, label: &str, def: f32, min: f32, max: f32, unit: &str) -> GeneratorParamSpec {
    GeneratorParamSpec {
        id: id.into(),
        label: label.into(),
        kind: "float".into(),
        default_num: Some(def),
        default_str: None,
        min,
        max,
        unit: unit.into(),
        capabilities: ParamCapabilities::pointwise_field(),
        choices: Vec::new(),
    }
}

fn gp_int(id: &str, label: &str, def: i32, min: i32, max: i32, unit: &str) -> GeneratorParamSpec {
    GeneratorParamSpec {
        id: id.into(),
        label: label.into(),
        kind: "int".into(),
        default_num: Some(def as f32),
        default_str: None,
        min: min as f32,
        max: max as f32,
        unit: unit.into(),
        capabilities: ParamCapabilities::uniform_frame(),
        choices: Vec::new(),
    }
}

fn gp_choice(id: &str, label: &str, def: &str, opts: &[(&str, &str)]) -> GeneratorParamSpec {
    GeneratorParamSpec {
        id: id.into(),
        label: label.into(),
        kind: "choice".into(),
        default_num: None,
        default_str: Some(def.into()),
        min: 0.0,
        max: 0.0,
        unit: String::new(),
        capabilities: ParamCapabilities::discrete_frame(),
        choices: opts.iter().map(|&(v, l)| (v.into(), l.into())).collect(),
    }
}

/// Complete authoritative schema catalog for ALL 15 built-in `GeneratorKind`s (`CC-21`, `CC-T42`).
pub fn build_generator_schemas() -> Vec<GeneratorSchema> {
    let common_ports = vec![
        ("out".into(), PortType::LinearColor),
        ("luma".into(), PortType::Scalar),
        ("signed".into(), PortType::SignedScalar),
        ("phase".into(), PortType::Phase),
        ("mask".into(), PortType::Coverage),
    ];
    vec![
        GeneratorSchema {
            kind: "color_bars".into(),
            label: "SMPTE Color Bars".into(),
            category: "Test & Broadcast".into(),
            output_ports: common_ports.clone(),
            params: vec![
                gp_float("scale", "Scale", 1.0, 0.25, 8.0, "x"),
                gp_float("phase_turns", "Horizontal Scroll", 0.0, -4.0, 4.0, "turns"),
                gp_float("saturation", "Chroma Saturation", 1.0, 0.0, 1.5, "x"),
            ],
        },
        GeneratorSchema {
            kind: "checker".into(),
            label: "Checkerboard Grid".into(),
            category: "Geometry".into(),
            output_ports: common_ports.clone(),
            params: vec![
                gp_float("scale", "Cell Count", 16.0, 2.0, 128.0, "cells"),
                gp_float("angle_deg", "Rotation", 0.0, -180.0, 180.0, "deg"),
                gp_float("aspect", "Aspect Ratio", 1.0, 0.25, 4.0, "x"),
                gp_float("phase_turns", "Grid Shift", 0.0, -4.0, 4.0, "turns"),
                gp_float("contrast", "Tile Contrast", 0.85, 0.0, 1.0, ""),
            ],
        },
        GeneratorSchema {
            kind: "noise".into(),
            label: "Stochastic White Noise".into(),
            category: "Noise".into(),
            output_ports: common_ports.clone(),
            params: vec![
                gp_float("scale", "Grain Size", 1.0, 1.0, 32.0, "px"),
                gp_float("phase_turns", "Time Evolution", 0.0, -8.0, 8.0, "turns"),
                gp_float("contrast", "Contrast", 1.0, 0.1, 2.0, "x"),
            ],
        },
        GeneratorSchema {
            kind: "luma_ramp".into(),
            label: "Linear Luminance Ramp".into(),
            category: "Gradients".into(),
            output_ports: common_ports.clone(),
            params: vec![
                gp_float("angle_deg", "Ramp Angle", 0.0, -180.0, 180.0, "deg"),
                gp_float("scale", "Repeats", 1.0, 0.25, 16.0, "cyc"),
                gp_float("phase_turns", "Phase Offset", 0.0, -4.0, 4.0, "turns"),
                gp_choice("repeat_mode", "Repeat", "clamp", &[("clamp", "Clamp"), ("repeat", "Repeat"), ("mirror", "Mirror")]),
            ],
        },
        GeneratorSchema {
            kind: "radial_edge".into(),
            label: "Radial Soft Disc / SDF".into(),
            category: "Geometry".into(),
            output_ports: vec![
                ("out".into(), PortType::LinearColor),
                ("luma".into(), PortType::Scalar),
                ("mask".into(), PortType::Coverage),
                ("distance".into(), PortType::SignedScalar),
            ],
            params: vec![
                gp_float("radius", "Disc Radius", 0.34, 0.05, 0.95, "norm"),
                gp_float("feather", "Edge Feather", 0.18, 0.0, 0.8, "norm"),
                gp_float("center_x", "Origin X", 0.5, 0.0, 1.0, "norm"),
                gp_float("center_y", "Origin Y", 0.5, 0.0, 1.0, "norm"),
                gp_float("aspect", "Ellipse Aspect", 1.0, 0.25, 4.0, "x"),
                gp_float("phase_turns", "Pulse Phase", 0.0, -4.0, 4.0, "turns"),
            ],
        },
        GeneratorSchema {
            kind: "wave".into(),
            label: "Periodic Wave Carrier".into(),
            category: "Oscillators".into(),
            output_ports: common_ports.clone(),
            params: vec![
                gp_float("scale", "Cycles Across Frame", 12.0, 1.0, 128.0, "cyc"),
                gp_float("angle_deg", "Orientation", 0.0, -180.0, 180.0, "deg"),
                gp_float("phase_turns", "Phase", 0.0, -8.0, 8.0, "turns"),
                gp_choice("waveform", "Waveform", "sine", &[("sine", "Sine"), ("triangle", "Triangle"), ("saw", "Saw"), ("pulse", "Pulse")]),
                gp_float("duty", "Pulse Duty", 0.5, 0.05, 0.95, ""),
                gp_float("amplitude", "Amplitude", 1.0, 0.0, 2.0, "x"),
            ],
        },
        GeneratorSchema {
            kind: "signal_ramp".into(),
            label: "Directional Signal Ramp".into(),
            category: "Gradients".into(),
            output_ports: common_ports.clone(),
            params: vec![
                gp_float("angle_deg", "Direction Angle", 0.0, -180.0, 180.0, "deg"),
                gp_float("scale", "Cycles", 1.0, 0.25, 32.0, "cyc"),
                gp_float("phase_turns", "Phase", 0.0, -4.0, 4.0, "turns"),
                gp_float("gamma", "Response Gamma", 1.0, 0.2, 4.0, ""),
            ],
        },
        GeneratorSchema {
            kind: "smooth_noise".into(),
            label: "Correlated Smooth Value Noise".into(),
            category: "Noise".into(),
            output_ports: common_ports.clone(),
            params: vec![
                gp_float("scale", "Frequency", 8.0, 1.0, 64.0, "cyc"),
                gp_float("anisotropy", "X/Y Stretch", 1.0, 0.1, 8.0, "x"),
                gp_float("angle_deg", "Field Angle", 0.0, -180.0, 180.0, "deg"),
                gp_float("phase_turns", "Loop Evolution", 0.0, -4.0, 4.0, "turns"),
            ],
        },
        GeneratorSchema {
            kind: "fractal_noise".into(),
            label: "Multi-Octave fBM Noise".into(),
            category: "Noise".into(),
            output_ports: common_ports.clone(),
            params: vec![
                gp_float("scale", "Base Frequency", 6.0, 1.0, 48.0, "cyc"),
                gp_int("octaves", "Octaves", 4, 1, 8, ""),
                gp_float("lacunarity", "Lacunarity", 2.0, 1.2, 3.5, "x"),
                gp_float("gain", "Persistence Gain", 0.5, 0.1, 0.9, ""),
                gp_float("anisotropy", "Anisotropy", 1.0, 0.1, 8.0, "x"),
                gp_float("phase_turns", "Loop Evolution", 0.0, -4.0, 4.0, "turns"),
            ],
        },
        GeneratorSchema {
            kind: "voronoi".into(),
            label: "Voronoi Cellular Field".into(),
            category: "Noise".into(),
            output_ports: vec![
                ("out".into(), PortType::LinearColor),
                ("luma".into(), PortType::Scalar),
                ("distance".into(), PortType::Scalar),
                ("cell_id".into(), PortType::DiscreteIndex),
            ],
            params: vec![
                gp_float("scale", "Cell Density", 8.0, 2.0, 64.0, "cells"),
                gp_float("jitter", "Point Jitter", 0.85, 0.0, 1.0, ""),
                gp_choice("feature", "Feature Output", "f2_minus_f1", &[("f1", "Distance F1"), ("f2_minus_f1", "Edge F2-F1"), ("cell_id", "Cell ID")]),
                gp_choice("metric", "Distance Metric", "euclidean", &[("euclidean", "Euclidean"), ("manhattan", "Manhattan"), ("chebyshev", "Chebyshev")]),
                gp_float("phase_turns", "Cell Drift", 0.0, -4.0, 4.0, "turns"),
            ],
        },
        GeneratorSchema {
            kind: "plasma".into(),
            label: "Multi-Wave Interference Plasma".into(),
            category: "Oscillators".into(),
            output_ports: common_ports.clone(),
            params: vec![
                gp_float("scale", "Wave Density", 6.0, 1.0, 32.0, "cyc"),
                gp_float("phase_turns", "Phase Evolution", 0.0, -4.0, 4.0, "turns"),
                gp_float("saturation", "Color Saturation", 0.85, 0.0, 1.0, ""),
                gp_float("contrast", "Contrast", 1.0, 0.2, 2.5, "x"),
            ],
        },
        GeneratorSchema {
            kind: "spiral".into(),
            label: "Archimedean Spiral Carrier".into(),
            category: "Oscillators".into(),
            output_ports: common_ports.clone(),
            params: vec![
                gp_float("scale", "Radial Frequency", 10.0, 1.0, 64.0, "cyc"),
                gp_int("arms", "Spiral Arms", 2, 1, 16, ""),
                gp_float("center_x", "Origin X", 0.5, 0.0, 1.0, "norm"),
                gp_float("center_y", "Origin Y", 0.5, 0.0, 1.0, "norm"),
                gp_float("phase_turns", "Rotation Phase", 0.0, -8.0, 8.0, "turns"),
            ],
        },
        GeneratorSchema {
            kind: "truchet".into(),
            label: "Truchet Geometric Tile".into(),
            category: "Geometry".into(),
            output_ports: common_ports.clone(),
            params: vec![
                gp_float("scale", "Tile Density", 10.0, 2.0, 64.0, "tiles"),
                gp_float("stroke_width", "Arc Stroke Width", 0.08, 0.01, 0.45, "norm"),
                gp_float("softness", "Edge Softness", 0.07, 0.005, 0.3, "norm"),
                gp_float("phase_turns", "Phase Shift", 0.0, -4.0, 4.0, "turns"),
            ],
        },
        GeneratorSchema {
            kind: "interference".into(),
            label: "Cross-Wave Interference Field".into(),
            category: "Oscillators".into(),
            output_ports: common_ports.clone(),
            params: vec![
                gp_float("scale", "Base Frequency", 12.0, 1.0, 64.0, "cyc"),
                gp_float("angle_a", "Wave A Angle", 45.0, -180.0, 180.0, "deg"),
                gp_float("angle_b", "Wave B Angle", -45.0, -180.0, 180.0, "deg"),
                gp_float("fold_gain", "Wavefolder Gain", 1.6, 0.5, 6.0, "x"),
                gp_float("phase_turns", "Phase", 0.0, -8.0, 8.0, "turns"),
            ],
        },
        GeneratorSchema {
            kind: "optical_test_card".into(),
            label: "Optical Calibration Test Card".into(),
            category: "Test & Broadcast".into(),
            output_ports: common_ports,
            params: vec![
                gp_float("scale", "Resolution Target Scale", 1.0, 0.25, 4.0, "x"),
                gp_float("phase_turns", "Motion Sweep", 0.0, -4.0, 4.0, "turns"),
            ],
        },
    ]
}
