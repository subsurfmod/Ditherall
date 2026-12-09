// SPDX-License-Identifier: GPL-3.0-or-later
//! Modulation Studio — Multi-Carrier Programmable Signal, Lattice, Granular & HDR Emission Engine
//! (Master Plan §7 & §8, `CC-13..CC-17`, `CC-29` GPU Compute Acceleration).
//!
//! Features:
//! - Stable opaque carrier IDs (`c_a`, `c_b1`, `c_b2`, `c_c`, `c_d`, ...) up to 16 interactive / 32 offline carriers
//! - Project-space coordinates via `SamplingSettings::pixel_to_project_coord` (proxy/export geometric parity)
//! - Exact physical line-width coverage invariant to period changes (`CC-T22`)
//! - True integrated Frequency Modulation (rotated-domain directional trapezoidal prefix-sum) distinct from
//!   Phase Modulation and Coordinate Warp (`CC-T23`)
//! - Independent tangent dot pitch (`DottedLines`), dual-orientation `DiamondLattice` / `CrossedLines`,
//!   `Rings`, `Spiral`, `HexGrid`, `Truchet`, `StochasticGranular` (Krita 64×64 blue-noise + correlated noise
//!   on sample-and-hold decision cells preserving expected coverage, `CC-T27`), and `SolidFill` with
//!   subject `alpha_override` (`CC-T26`)
//! - Cross-carrier signal routing (`waveform`, `coverage`, `phase`, `density`, `dropout`, `luma` ->
//!   `phase`, `duty`, `amplitude`, `dropout`, `orientation`, `coverage_mul`, `warp`)
//! - Three tonal mixing policies: `NormalizedPartition` (exact partition of unity `sum == 1.0 ± 1e-5`,
//!   `CC-T25`), `NormalizedCurves`, and `AdditiveEmission` (unbounded linear HDR > 1.0)
//! - Linear HDR emission + 3-band multiscale optical glare (max-channel soft-knee extraction, zero-strength
//!   exact identity, `CC-T30`) + hue-preserving soft highlight shoulder tonemap
//! - Optional `wgpu` WGSL compute acceleration (`CC-29`) sharing `crate::gpu::clone_shared_device()` with
//!   automatic CPU Rayon fallback
//! - Flagship Preset (`Emissive Lattice — Spectral Silhouette`, §8) + procedural asset-free demo silhouette
//!   + 8 distinct editable companion presets + 11 exposed editable `GroupMacro`s + 13 diagnostic ports.

use crate::color::{
    hsl_to_rgb, linear_to_srgb_u8, luma_rec709, rgb_to_hsl, srgb_u8_to_linear,
};
use crate::creative_control::{
    CurveInterpolation, GroupMacro, MacroTarget, PropertyRef, ResponseCurve, SamplingSettings,
};
use crate::glare::extract_highlight_linear;
use crate::gpu::clone_shared_device;
use crate::krita::{dither_factor_blue_noise_64, KRITA_BLUE_NOISE_64};
use crate::render_core::{
    separable_gaussian_f32, separable_gaussian_rgb, smoothstep, RenderContext,
};
use crate::signal::finite_guard;
use bytemuck::{Pod, Zeroable};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::f32::consts::{PI, TAU};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Mutex, OnceLock};

pub const MODULATION_STUDIO_VERSION: u32 = 1;
pub const MAX_INTERACTIVE_CARRIERS: usize = 16;
pub const MAX_OFFLINE_CARRIERS: usize = 32;
const MAX_STUDIO_PIXELS: usize = 33_554_432;
const MIN_GPU_PIXELS: usize = 16_384;

// ===========================================================================
// 1. Enums & Data Model (§7.1–§7.4, CC-13..CC-16)
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GuideSourceKind {
    #[default]
    InputLuma,
    InputAlpha,
    InputMax,
    EdgeSobel,
    DemoSilhouette,
}

impl GuideSourceKind {
    pub fn from_name(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "input_alpha" | "alpha" => Self::InputAlpha,
            "input_max" | "max" | "max_rgb" => Self::InputMax,
            "edge_sobel" | "sobel" | "edge" | "edges" => Self::EdgeSobel,
            "demo_silhouette" | "demo" | "silhouette" => Self::DemoSilhouette,
            _ => Self::InputLuma,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StudioDiagnosticPort {
    #[default]
    Final,
    RawGuide,
    Phase,
    LocalFreq,
    Waveform,
    Coverage,
    Threshold,
    Density,
    Dropout,
    BandWeights,
    Emission,
    Glare,
    RouteContrib,
}

impl StudioDiagnosticPort {
    pub fn from_name(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "raw_guide" | "guide" => Self::RawGuide,
            "phase" => Self::Phase,
            "local_freq" | "freq" | "nyquist" => Self::LocalFreq,
            "waveform" | "wave" => Self::Waveform,
            "coverage" | "cov" => Self::Coverage,
            "threshold" | "thresh" => Self::Threshold,
            "density" => Self::Density,
            "dropout" => Self::Dropout,
            "band_weights" | "weights" | "bands" => Self::BandWeights,
            "emission" | "hdr" => Self::Emission,
            "glare" | "glow" | "bloom" => Self::Glare,
            "route_contrib" | "route" | "routes" => Self::RouteContrib,
            _ => Self::Final,
        }
    }

    pub const ALL: [StudioDiagnosticPort; 13] = [
        Self::Final,
        Self::RawGuide,
        Self::Phase,
        Self::LocalFreq,
        Self::Waveform,
        Self::Coverage,
        Self::Threshold,
        Self::Density,
        Self::Dropout,
        Self::BandWeights,
        Self::Emission,
        Self::Glare,
        Self::RouteContrib,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TonalMixMode {
    #[default]
    NormalizedPartition,
    NormalizedCurves,
    AdditiveEmission,
}

impl TonalMixMode {
    pub fn from_name(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "normalized_curves" | "curves" => Self::NormalizedCurves,
            "additive_emission" | "additive" => Self::AdditiveEmission,
            _ => Self::NormalizedPartition,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StudioOutputMode {
    #[default]
    FullReplace,
    EmissionOnly,
    SourceOverlay,
    MatteOutput,
}

impl StudioOutputMode {
    pub fn from_name(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "emission_only" | "emission" => Self::EmissionOnly,
            "source_overlay" | "overlay" => Self::SourceOverlay,
            "matte_output" | "matte" => Self::MatteOutput,
            _ => Self::FullReplace,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CarrierGeometry {
    #[default]
    Lines,
    DottedLines,
    DiamondLattice,
    CrossedLines,
    Rings,
    Spiral,
    StochasticGranular,
    SolidFill,
    HexGrid,
    Truchet,
}

impl CarrierGeometry {
    pub fn as_u32(self) -> u32 {
        match self {
            Self::Lines => 0,
            Self::DottedLines => 1,
            Self::DiamondLattice => 2,
            Self::CrossedLines => 3,
            Self::Rings => 4,
            Self::Spiral => 5,
            Self::StochasticGranular => 6,
            Self::SolidFill => 7,
            Self::HexGrid => 8,
            Self::Truchet => 9,
        }
    }

    pub fn from_name(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "dotted_lines" | "dotted" => Self::DottedLines,
            "diamond_lattice" | "diamond" => Self::DiamondLattice,
            "crossed_lines" | "crossed" => Self::CrossedLines,
            "rings" | "ring" => Self::Rings,
            "spiral" => Self::Spiral,
            "stochastic_granular" | "granular" | "stochastic" => Self::StochasticGranular,
            "solid_fill" | "solid" => Self::SolidFill,
            "hex_grid" | "hex" => Self::HexGrid,
            "truchet" => Self::Truchet,
            _ => Self::Lines,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CarrierWaveform {
    #[default]
    Sine,
    Triangle,
    Saw,
    Pulse,
    Cosine,
    /// Smooth single-crest carrier used by the Modulation Studio inspector.
    Crest,
}

impl CarrierWaveform {
    pub fn as_u32(self) -> u32 {
        match self {
            Self::Sine => 0,
            Self::Triangle => 1,
            Self::Saw => 2,
            Self::Pulse => 3,
            Self::Cosine => 4,
            Self::Crest => 5,
        }
    }

    pub fn from_name(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "triangle" | "tri" => Self::Triangle,
            "saw" | "sawtooth" => Self::Saw,
            "pulse" | "square" => Self::Pulse,
            "cosine" | "cos" => Self::Cosine,
            "crest" => Self::Crest,
            _ => Self::Sine,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CarrierModMode {
    #[default]
    None,
    PhaseMod,
    TrueFm,
    CoordWarp,
    AmpMod,
    Pwm,
}

impl CarrierModMode {
    pub fn as_u32(self) -> u32 {
        match self {
            Self::None => 0,
            Self::PhaseMod => 1,
            Self::TrueFm => 2,
            Self::CoordWarp => 3,
            Self::AmpMod => 4,
            Self::Pwm => 5,
        }
    }

    pub fn from_name(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "phase_mod" | "pm" => Self::PhaseMod,
            "true_fm" | "fm" => Self::TrueFm,
            "coord_warp" | "warp" => Self::CoordWarp,
            "amp_mod" | "am" => Self::AmpMod,
            "pwm" => Self::Pwm,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CarrierBlendOp {
    #[default]
    Add,
    Multiply,
    Max,
    Min,
    Difference,
    RingMod,
    XorBinary,
}

impl CarrierBlendOp {
    pub fn as_u32(self) -> u32 {
        match self {
            Self::Add => 0,
            Self::Multiply => 1,
            Self::Max => 2,
            Self::Min => 3,
            Self::Difference => 4,
            Self::RingMod => 5,
            Self::XorBinary => 6,
        }
    }

    pub fn from_name(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "multiply" | "mul" => Self::Multiply,
            "max" | "union" => Self::Max,
            "min" | "intersect" => Self::Min,
            "difference" | "diff" => Self::Difference,
            "ring_mod" | "ring" => Self::RingMod,
            "xor_binary" | "xor" => Self::XorBinary,
            _ => Self::Add,
        }
    }
}

/// Independent programmable carrier stage with stable opaque ID (§7.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CarrierSpec {
    /// Stable opaque ID (e.g. `"c_a"`, `"c_b1"`, `"c_b2"`, `"c_c"`, `"c_d"`).
    pub id: String,
    pub enabled: bool,
    pub name: String,
    /// When `true`, carrier generates fields for cross-carrier routing without emitting visible light.
    pub internal_only: bool,
    pub geometry: CarrierGeometry,
    pub waveform: CarrierWaveform,
    /// Primary spatial period in project pixels (positive finite).
    pub period_px: f32,
    /// Secondary period in project pixels (used by crossed/diamond/spiral arms).
    pub period_y_px: f32,
    /// Tangent orientation angle in degrees (`90°` = vertical lines, `0°` = horizontal lines).
    pub angle_deg: f32,
    /// Secondary orientation angle in degrees (for `DiamondLattice` / `CrossedLines`).
    pub cross_angle_deg: f32,
    /// Normalized origin X in project coordinates `[0, 1]` (`0.5` = center).
    pub origin_x: f32,
    /// Normalized origin Y in project coordinates `[0, 1]` (`0.5` = center).
    pub origin_y: f32,
    /// Unwrapped static phase offset in turns (1.0 = one full cycle).
    pub phase_turns: f32,
    /// Phase drift rate in turns per seamless loop period (integers guarantee bit-exact loop closure).
    pub phase_rate_turns_per_loop: f32,
    /// Waveform / PWM duty cycle in `[0.02, 0.98]`.
    pub duty_cycle: f32,
    /// Physical line thickness in project pixels (invariant to `period_px` changes!).
    pub line_width_px: f32,
    /// Additional edge softness in project pixels on top of derivative-aware AA.
    pub softness_px: f32,
    /// Coverage amplitude multiplier.
    pub amplitude: f32,
    /// Scalar coverage offset / bias.
    pub offset: f32,
    /// Independent tangent dot pitch in project pixels (`DottedLines`).
    pub tangent_pitch_px: f32,
    /// Tangent dot duty cycle in `[0.02, 1.0]` (`DottedLines`).
    pub tangent_duty: f32,
    pub mod_mode: CarrierModMode,
    /// Guide modulation depth in turns (`PhaseMod`) or relative factor (`AmpMod` / `Pwm`).
    pub mod_depth_turns: f32,
    /// Frequency deviation ratio for `TrueFm` (integrated along normal) or `CoordWarp`.
    pub fm_deviation: f32,
    /// Sample-and-hold decision cell size in project pixels (`StochasticGranular`).
    pub decision_cell_px: f32,
    /// Correlated spatial phase warp / jitter in project pixels.
    pub jitter_px: f32,
    /// Correlated noise wavelength in project pixels.
    pub noise_scale_px: f32,
    /// Correlated noise modulation strength in `[0, 1]`.
    pub noise_strength: f32,
    /// Independent stochastic dropout probability in `[0, 1]`.
    pub dropout: f32,
    /// Deterministic per-carrier RNG seed.
    pub seed: u64,
    /// Tonal band lower bound in `[0, 1]`.
    pub tonal_low: f32,
    /// Tonal band upper bound in `[0, 1]`.
    pub tonal_high: f32,
    /// Tonal band edge feather width in `[0, 0.5]`.
    pub tonal_feather: f32,
    /// Optional non-identity response curve shaping tonal weight or granular density.
    pub tonal_curve: ResponseCurve,
    /// Floor weight preserving minimum presence in shadow bands.
    pub tonal_weight_floor: f32,
    /// Subject alpha override: keeps non-transparent subjects solid even if luma dips (`SolidFill`).
    pub alpha_override: bool,
    /// Primary sRGB color `[R, G, B]` (converted to linear Rec.709 before HDR lighting).
    pub color_srgb: [u8; 3],
    /// High-guide sRGB color when `use_guide_gradient` is enabled.
    pub color_hi_srgb: [u8; 3],
    pub use_guide_gradient: bool,
    /// Linear HDR emission gain (values `> 1.0` preserved intact through glare!).
    pub emission_gain: f32,
    pub blend_op: CarrierBlendOp,
    /// Optional upstream carrier stable ID for cross-carrier signal routing.
    pub source_carrier_id: Option<String>,
    /// Upstream port: `"waveform" | "coverage" | "phase" | "density" | "dropout" | "luma"`.
    pub source_carrier_port: String,
    /// Destination target: `"phase" | "duty" | "amplitude" | "dropout" | "orientation" | "coverage_mul" | "warp"`.
    pub source_carrier_target: String,
    pub source_carrier_strength: f32,
    /// Solo flag for inspector auditioning.
    pub solo: bool,
    /// Optional periodic linear emission oscillator amplitude (e.g. `±0.1` on Stage D during loops).
    pub emission_osc_amp: f32,
    /// Enable seamless circular periodic noise evolution over `loop_frames`.
    pub loop_noise_periodic: bool,
}

impl Default for CarrierSpec {
    fn default() -> Self {
        Self {
            id: "c_0".into(),
            enabled: true,
            name: "Carrier".into(),
            internal_only: false,
            geometry: CarrierGeometry::Lines,
            waveform: CarrierWaveform::Pulse,
            period_px: 16.0,
            period_y_px: 16.0,
            angle_deg: 0.0,
            cross_angle_deg: 90.0,
            origin_x: 0.5,
            origin_y: 0.5,
            phase_turns: 0.0,
            phase_rate_turns_per_loop: 0.0,
            duty_cycle: 0.5,
            line_width_px: 1.5,
            softness_px: 0.0,
            amplitude: 1.0,
            offset: 0.0,
            tangent_pitch_px: 6.0,
            tangent_duty: 0.5,
            mod_mode: CarrierModMode::None,
            mod_depth_turns: 0.0,
            fm_deviation: 0.0,
            decision_cell_px: 2.5,
            jitter_px: 0.0,
            noise_scale_px: 12.0,
            noise_strength: 0.0,
            dropout: 0.0,
            seed: 1337,
            tonal_low: 0.0,
            tonal_high: 1.0,
            tonal_feather: 0.08,
            tonal_curve: ResponseCurve::linear_identity(),
            tonal_weight_floor: 0.0,
            alpha_override: false,
            color_srgb: [255, 255, 255],
            color_hi_srgb: [255, 255, 255],
            use_guide_gradient: false,
            emission_gain: 1.0,
            blend_op: CarrierBlendOp::Add,
            source_carrier_id: None,
            source_carrier_port: "waveform".into(),
            source_carrier_target: "phase".into(),
            source_carrier_strength: 0.0,
            solo: false,
            emission_osc_amp: 0.0,
            loop_noise_periodic: false,
        }
    }
}

impl CarrierSpec {
    pub fn sanitize(&mut self) {
        self.period_px = finite_guard(self.period_px, 16.0).clamp(1.0, 2048.0);
        self.period_y_px = finite_guard(self.period_y_px, self.period_px).clamp(1.0, 2048.0);
        self.angle_deg = finite_guard(self.angle_deg, 0.0).rem_euclid(360.0);
        self.cross_angle_deg = finite_guard(self.cross_angle_deg, 90.0).rem_euclid(360.0);
        self.origin_x = finite_guard(self.origin_x, 0.5).clamp(-4.0, 5.0);
        self.origin_y = finite_guard(self.origin_y, 0.5).clamp(-4.0, 5.0);
        self.phase_turns = finite_guard(self.phase_turns, 0.0);
        self.phase_rate_turns_per_loop = finite_guard(self.phase_rate_turns_per_loop, 0.0).clamp(-64.0, 64.0);
        self.duty_cycle = finite_guard(self.duty_cycle, 0.5).clamp(0.02, 0.98);
        self.line_width_px = finite_guard(self.line_width_px, 1.5).clamp(0.1, 512.0);
        self.softness_px = finite_guard(self.softness_px, 0.0).clamp(0.0, 64.0);
        self.amplitude = finite_guard(self.amplitude, 1.0).clamp(0.0, 8.0);
        self.offset = finite_guard(self.offset, 0.0).clamp(-2.0, 2.0);
        self.tangent_pitch_px = finite_guard(self.tangent_pitch_px, 6.0).clamp(1.0, 512.0);
        self.tangent_duty = finite_guard(self.tangent_duty, 0.5).clamp(0.02, 1.0);
        self.mod_depth_turns = finite_guard(self.mod_depth_turns, 0.0).clamp(-32.0, 32.0);
        self.fm_deviation = finite_guard(self.fm_deviation, 0.0).clamp(-0.92, 16.0);
        self.decision_cell_px = finite_guard(self.decision_cell_px, 2.5).clamp(0.5, 128.0);
        self.jitter_px = finite_guard(self.jitter_px, 0.0).clamp(0.0, 128.0);
        self.noise_scale_px = finite_guard(self.noise_scale_px, 12.0).clamp(0.5, 512.0);
        self.noise_strength = finite_guard(self.noise_strength, 0.0).clamp(0.0, 1.0);
        self.dropout = finite_guard(self.dropout, 0.0).clamp(0.0, 1.0);
        self.tonal_low = finite_guard(self.tonal_low, 0.0).clamp(0.0, 1.0);
        self.tonal_high = finite_guard(self.tonal_high, 1.0).clamp(self.tonal_low, 1.0);
        self.tonal_feather = finite_guard(self.tonal_feather, 0.08).clamp(0.0, 0.5);
        self.tonal_weight_floor = finite_guard(self.tonal_weight_floor, 0.0).clamp(0.0, 1.0);
        self.emission_gain = finite_guard(self.emission_gain, 1.0).clamp(0.0, 32.0);
        self.source_carrier_strength = finite_guard(self.source_carrier_strength, 0.0).clamp(-8.0, 8.0);
        self.emission_osc_amp = finite_guard(self.emission_osc_amp, 0.0).clamp(0.0, 4.0);
    }
}

/// Multiscale linear HDR optical glare settings (`CC-16`, `CC-T30`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StudioGlareSettings {
    pub enabled: bool,
    pub threshold: f32,
    pub knee: f32,
    pub near_radius_px: f32,
    pub medium_radius_px: f32,
    pub wide_radius_px: f32,
    pub near_weight: f32,
    pub medium_weight: f32,
    pub wide_weight: f32,
    pub strength: f32,
    pub exposure: f32,
    pub preserve_hue: bool,
    pub max_channel_extract: bool,
}

impl Default for StudioGlareSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold: 0.65,
            knee: 0.25,
            near_radius_px: 2.0,
            medium_radius_px: 8.0,
            wide_radius_px: 36.0,
            near_weight: 0.50,
            medium_weight: 0.32,
            wide_weight: 0.18,
            strength: 0.75,
            exposure: 0.88,
            preserve_hue: true,
            max_channel_extract: true,
        }
    }
}

impl StudioGlareSettings {
    pub fn sanitize(&mut self) {
        self.threshold = finite_guard(self.threshold, 0.65).clamp(0.0, 16.0);
        self.knee = finite_guard(self.knee, 0.25).clamp(0.0, 8.0);
        self.near_radius_px = finite_guard(self.near_radius_px, 2.0).clamp(0.25, 128.0);
        self.medium_radius_px = finite_guard(self.medium_radius_px, 8.0).clamp(0.25, 256.0);
        self.wide_radius_px = finite_guard(self.wide_radius_px, 36.0).clamp(0.25, 512.0);
        self.near_weight = finite_guard(self.near_weight, 0.50).clamp(0.0, 10.0);
        self.medium_weight = finite_guard(self.medium_weight, 0.32).clamp(0.0, 10.0);
        self.wide_weight = finite_guard(self.wide_weight, 0.18).clamp(0.0, 10.0);
        self.strength = finite_guard(self.strength, 0.75).clamp(0.0, 8.0);
        self.exposure = finite_guard(self.exposure, 0.88).clamp(0.01, 16.0);
    }
}

/// Complete serializable Modulation Studio configuration (§7 & §8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModulationStudioSettings {
    pub version: u32,
    pub preset_id: String,
    pub guide_source: GuideSourceKind,
    pub background_srgb: [u8; 3],
    pub diagnostic: StudioDiagnosticPort,
    pub sampling: SamplingSettings,
    pub tonal_mix_mode: TonalMixMode,
    pub output_mode: StudioOutputMode,
    pub carriers: Vec<CarrierSpec>,
    pub glare: StudioGlareSettings,
    pub macros: Vec<GroupMacro>,
    /// Seamless loop length in frames (default `120` = 4s @ 30fps; `0` = continuous time).
    pub loop_frames: u32,
    /// Optional carrier ID inspected by per-carrier diagnostic ports.
    pub diagnostic_carrier_id: Option<String>,
    /// Logical project width in pixels (`0` = use output width).
    pub project_width: u32,
    /// Logical project height in pixels (`0` = use output height).
    pub project_height: u32,
    /// Force deterministic CPU reference path (for CPU/GPU parity & benchmarking).
    #[serde(default)]
    pub force_cpu: bool,
}

impl Default for ModulationStudioSettings {
    fn default() -> Self {
        preset_emissive_lattice()
    }
}

impl ModulationStudioSettings {
    pub fn sanitize(&mut self) {
        if self.version == 0 {
            self.version = MODULATION_STUDIO_VERSION;
        }
        self.sampling.sanitize();
        self.glare.sanitize();
        if self.carriers.len() > MAX_OFFLINE_CARRIERS {
            self.carriers.truncate(MAX_OFFLINE_CARRIERS);
        }
        for (i, c) in self.carriers.iter_mut().enumerate() {
            if c.id.trim().is_empty() {
                c.id = format!("c_{i}");
            }
            c.sanitize();
        }
    }

    /// Construct settings from layer `params` / `string_params` maps (`studio_json` > `preset_id` > macro overrides).
    pub fn from_params(nums: &HashMap<String, f32>, strs: &HashMap<String, String>) -> Self {
        let mut settings = if let Some(raw_json) = strs.get("studio_json").filter(|s| !s.trim().is_empty()) {
            serde_json::from_str::<ModulationStudioSettings>(raw_json)
                .unwrap_or_else(|_| {
                    let pid = strs
                        .get("preset_id")
                        .or_else(|| strs.get("studio_preset"))
                        .map(String::as_str)
                        .unwrap_or("emissive_lattice");
                    modulation_studio_preset_by_id(pid)
                })
        } else {
            let pid = strs
                .get("preset_id")
                .or_else(|| strs.get("studio_preset"))
                .map(String::as_str)
                .unwrap_or("emissive_lattice");
            modulation_studio_preset_by_id(pid)
        };
        settings.apply_macro_params(nums, strs);
        settings
    }

    /// Apply editable macros, top-level overrides, and per-carrier `<carrier_id>.<prop>` overrides
    /// cleanly so both Image and Video `EffectLayer` parameter/keyframe channels work seamlessly.
    pub fn apply_macro_params(&mut self, nums: &HashMap<String, f32>, strs: &HashMap<String, String>) {
        if let Some(gs) = strs.get("guide_source") {
            self.guide_source = GuideSourceKind::from_name(gs);
        }
        if let Some(diag) = strs.get("diagnostic") {
            self.diagnostic = StudioDiagnosticPort::from_name(diag);
        }
        if let Some(tm) = strs.get("tonal_mix_mode") {
            self.tonal_mix_mode = TonalMixMode::from_name(tm);
        }
        if let Some(om) = strs.get("output_mode") {
            self.output_mode = StudioOutputMode::from_name(om);
        }
        if let Some(dc) = strs.get("diagnostic_carrier_id") {
            let t = dc.trim();
            self.diagnostic_carrier_id = if t.is_empty() { None } else { Some(t.to_string()) };
        }

        // Update stored macro values and apply their live effect non-destructively
        let read_num = |key: &str| -> Option<f32> {
            nums.get(key).copied().filter(|v| v.is_finite())
        };

        // 1. Coarse Density (Stage A period ONLY)
        if let Some(v) = read_num("coarse_density") {
            let v = v.clamp(0.1, 8.0);
            self.set_macro_value("coarse_density", v);
            if let Some(c) = self.find_carrier_mut("c_a") {
                c.period_px = (c.period_px / v).clamp(2.0, 1024.0);
            }
        }

        // 2. Lattice Density (Stage B periods ONLY)
        if let Some(v) = read_num("lattice_density") {
            let v = v.clamp(0.1, 8.0);
            self.set_macro_value("lattice_density", v);
            for id in ["c_b1", "c_b2"] {
                if let Some(c) = self.find_carrier_mut(id) {
                    c.period_px = (c.period_px / v).clamp(2.0, 512.0);
                    c.period_y_px = (c.period_y_px / v).clamp(2.0, 512.0);
                }
            }
        }

        // 3. Lattice Angle (Stage B diagonal carriers relative angle ONLY — never touches A!)
        if let Some(deg) = read_num("lattice_angle") {
            let deg = deg.clamp(-180.0, 180.0);
            self.set_macro_value("lattice_angle", deg);
            if let Some(c) = self.find_carrier_mut("c_b1") {
                c.angle_deg += deg;
            }
            if let Some(c) = self.find_carrier_mut("c_b2") {
                c.angle_deg -= deg;
            }
        }

        // 4. Grain Structure (Stage C decision cell size; separate `grain_noise` for noise strength)
        if let Some(v) = read_num("grain_structure") {
            let v = v.clamp(0.15, 8.0);
            self.set_macro_value("grain_structure", v);
            if let Some(c) = self.find_carrier_mut("c_c") {
                c.decision_cell_px = (c.decision_cell_px * v).clamp(0.5, 64.0);
            }
        }
        if let Some(v) = read_num("grain_noise") {
            if let Some(c) = self.find_carrier_mut("c_c") {
                c.noise_strength = v.clamp(0.0, 1.0);
            }
        }

        // 5. Solid Crossover (Stage D tonal endpoints translated together without touching emission!)
        if let Some(shift) = read_num("solid_crossover") {
            let shift = shift.clamp(-0.75, 0.75);
            self.set_macro_value("solid_crossover", shift);
            if let Some(c) = self.find_carrier_mut("c_d") {
                c.tonal_low = (c.tonal_low + shift).clamp(0.02, 0.98);
                if c.tonal_high < 0.999 {
                    c.tonal_high = (c.tonal_high + shift).clamp(c.tonal_low, 1.0);
                }
            }
        }

        // 6. Colour Temperature / Palette shift (neutral 0.0 = exact identity)
        if let Some(temp) = read_num("color_temp") {
            let temp = temp.clamp(-1.0, 1.0);
            self.set_macro_value("color_temp", temp);
            if temp.abs() > 1e-4 {
                for c in &mut self.carriers {
                    c.color_srgb = shift_srgb_temperature(c.color_srgb, temp);
                    c.color_hi_srgb = shift_srgb_temperature(c.color_hi_srgb, temp);
                }
            }
        }

        // 7. Phase Motion (scales loop phase rates)
        if let Some(v) = read_num("phase_motion") {
            let v = v.clamp(-8.0, 8.0);
            self.set_macro_value("phase_motion", v);
            for c in &mut self.carriers {
                c.phase_rate_turns_per_loop *= v;
            }
        }

        // 8. Pattern Warp (scales modulation depth, FM deviation, and phase jitter)
        if let Some(v) = read_num("pattern_warp") {
            let v = v.clamp(0.0, 6.0);
            self.set_macro_value("pattern_warp", v);
            for c in &mut self.carriers {
                c.mod_depth_turns *= v;
                c.fm_deviation *= v;
                c.jitter_px *= v;
            }
        }

        // 9. Optical Spread (scales multiscale glare radii proportionally)
        if let Some(v) = read_num("optical_spread") {
            let v = v.clamp(0.05, 6.0);
            self.set_macro_value("optical_spread", v);
            self.glare.near_radius_px *= v;
            self.glare.medium_radius_px *= v;
            self.glare.wide_radius_px *= v;
        }

        // 10. Emission Gain (scales all carrier gains proportionally)
        if let Some(v) = read_num("emission_gain") {
            let v = v.clamp(0.0, 6.0);
            self.set_macro_value("emission_gain", v);
            for c in &mut self.carriers {
                c.emission_gain *= v;
            }
        }

        // 11. Texture Balance (balances B lattice vs C granular without touching A or D!)
        if let Some(bal) = read_num("texture_balance") {
            let bal = bal.clamp(-1.0, 1.0);
            self.set_macro_value("texture_balance", bal);
            let b_scale = (1.0 - bal.max(0.0) * 0.85).clamp(0.05, 2.0);
            let c_scale = (1.0 + bal.min(0.0) * 0.85).clamp(0.05, 2.0);
            for id in ["c_b1", "c_b2"] {
                if let Some(c) = self.find_carrier_mut(id) {
                    c.amplitude *= b_scale;
                }
            }
            if let Some(c) = self.find_carrier_mut("c_c") {
                c.amplitude *= c_scale;
            }
        }

        // Direct global numeric overrides
        if let Some(v) = read_num("glare_strength") {
            self.glare.strength = v.clamp(0.0, 8.0);
        }
        if let Some(v) = read_num("glare_threshold") {
            self.glare.threshold = v.clamp(0.0, 16.0);
        }
        if let Some(v) = read_num("exposure") {
            self.glare.exposure = v.clamp(0.01, 16.0);
        }
        if let Some(v) = read_num("guide_smooth_px") {
            self.sampling.guide_smooth_px = v.clamp(0.0, 32.0);
        }
        if let Some(v) = read_num("experimental_mode") {
            self.sampling.experimental_mode = v >= 0.5;
        }
        if let Some(v) = read_num("raster_pitch_px") {
            self.sampling.raster_pitch_px = v.clamp(0.5, 32.0);
        }
        if let Some(v) = read_num("phase_offset") {
            for c in &mut self.carriers {
                c.phase_turns += v;
            }
        }

        // Per-carrier keyed overrides: "<carrier_id>.<field>" (supports animated_channels!)
        for (k, &val) in nums {
            if !val.is_finite() {
                continue;
            }
            if let Some((cid, field)) = k.split_once('.') {
                if let Some(c) = self.find_carrier_mut(cid) {
                    match field {
                        "enabled" => c.enabled = val >= 0.5,
                        "period_px" => c.period_px = val,
                        "period_y_px" => c.period_y_px = val,
                        "angle_deg" => c.angle_deg = val,
                        "cross_angle_deg" => c.cross_angle_deg = val,
                        "origin_x" => c.origin_x = val,
                        "origin_y" => c.origin_y = val,
                        "phase_turns" => c.phase_turns = val,
                        "phase_rate_turns_per_loop" => c.phase_rate_turns_per_loop = val,
                        "duty_cycle" => c.duty_cycle = val,
                        "line_width_px" => c.line_width_px = val,
                        "softness_px" => c.softness_px = val,
                        "amplitude" => c.amplitude = val,
                        "offset" => c.offset = val,
                        "tangent_pitch_px" => c.tangent_pitch_px = val,
                        "tangent_duty" => c.tangent_duty = val,
                        "mod_depth_turns" => c.mod_depth_turns = val,
                        "fm_deviation" => c.fm_deviation = val,
                        "decision_cell_px" => c.decision_cell_px = val,
                        "jitter_px" => c.jitter_px = val,
                        "noise_scale_px" => c.noise_scale_px = val,
                        "noise_strength" => c.noise_strength = val,
                        "dropout" => c.dropout = val,
                        "tonal_low" => c.tonal_low = val,
                        "tonal_high" => c.tonal_high = val,
                        "tonal_feather" => c.tonal_feather = val,
                        "tonal_weight_floor" => c.tonal_weight_floor = val,
                        "emission_gain" => c.emission_gain = val,
                        "source_carrier_strength" => c.source_carrier_strength = val,
                        _ => {}
                    }
                }
            }
        }

        self.sanitize();
    }

    fn find_carrier_mut(&mut self, id: &str) -> Option<&mut CarrierSpec> {
        self.carriers.iter_mut().find(|c| c.id == id)
    }

    fn set_macro_value(&mut self, id: &str, val: f32) {
        if let Some(m) = self.macros.iter_mut().find(|m| m.id == id) {
            m.value = val;
        }
    }
}

/// Telemetry & quality diagnostics returned alongside every render.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct StudioRenderTelemetry {
    pub active_carriers: usize,
    pub max_carriers_budget: usize,
    pub backend: String,
    pub peak_hdr_linear: f32,
    pub max_nyquist_ratio: f32,
    pub mean_coverage: f32,
    pub tonal_weight_sum_min: f32,
    pub tonal_weight_sum_max: f32,
    pub guide_min: f32,
    pub guide_max: f32,
    pub route_evaluations: usize,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct ModulationStudioPresetInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
}

const PRESET_CATALOG: &[ModulationStudioPresetInfo] = &[
    ModulationStudioPresetInfo {
        id: "emissive_lattice",
        name: "Emissive Lattice — Spectral Silhouette",
        description: "Flagship 4-stage nocturnal preset: coarse red dotted verticals, +45/-45 coral diamond lattice, blue-noise stochastic grain, luminous #EDFF79 solid silhouette, and 3-band HDR optical glare.",
    },
    ModulationStudioPresetInfo {
        id: "cross_carrier_weave",
        name: "Cross-Carrier Weave",
        description: "Internal sine oscillator routing waveform into +30° warp phase and coverage into -30° dotted weft duty.",
    },
    ModulationStudioPresetInfo {
        id: "clean_phosphor_lines",
        name: "Clean Phosphor Lines",
        description: "Derivative-aware anti-aliased horizontal & tilted phosphor traces with smooth guide phase modulation.",
    },
    ModulationStudioPresetInfo {
        id: "granular_electric_surface",
        name: "Granular Electric Surface",
        description: "Dual-scale blue-noise stochastic grain with independent dropout over a deep hex-grid shadow bed.",
    },
    ModulationStudioPresetInfo {
        id: "adaptive_fm_engraving",
        name: "Adaptive FM Engraving",
        description: "True integrated frequency modulation across crossed copperplate engraving lines with crisp zero-glare detail.",
    },
    ModulationStudioPresetInfo {
        id: "radial_signal_lattice",
        name: "Radial Signal Lattice",
        description: "Concentric rings, counter-rotating Archimedean spiral, and midtone Truchet arcs with spectral bloom.",
    },
    ModulationStudioPresetInfo {
        id: "chromatic_interference",
        name: "Chromatic Interference",
        description: "Three detuned RGB phase carriers producing moiré spectral interference fringes and wide optical glow.",
    },
    ModulationStudioPresetInfo {
        id: "experimental_grid_mismatch",
        name: "Experimental Grid Mismatch",
        description: "Intentional deterministic aliasing with snapped raster pitch, phase quantization, coordinate warp, and XOR interference.",
    },
    ModulationStudioPresetInfo {
        id: "tonal_pattern_study",
        name: "Tonal Pattern Study",
        description: "Exact normalized partition-of-unity across four tonal bands: dotted shadows, crossed low-mids, granular high-mids, solid highlights.",
    },
];

pub fn modulation_studio_presets() -> &'static [ModulationStudioPresetInfo] {
    PRESET_CATALOG
}

// ===========================================================================
// 2. Deterministic Math, Noise, Waveform & Color Helpers
// ===========================================================================

/// Bit-exact 32-bit deterministic hash in `[0, 1)` identical between CPU Rust and WGSL GPU.
#[inline]
fn studio_hash_2d(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32)
        .wrapping_mul(0x27D4_EB2D)
        ^ (y as u32).wrapping_mul(0x85EB_CA6B)
        ^ seed.wrapping_mul(0xC2B2_AE35);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// Smooth value noise in `[-1.0, 1.0]` with zero mean, identical on CPU and WGSL GPU.
#[inline]
fn studio_smooth_noise_2d(x: f32, y: f32, seed: u32) -> f32 {
    let xf = x.floor();
    let yf = y.floor();
    let xi = xf as i32;
    let yi = yf as i32;
    let fx = x - xf;
    let fy = y - yf;
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);

    let n00 = studio_hash_2d(xi, yi, seed);
    let n10 = studio_hash_2d(xi.wrapping_add(1), yi, seed);
    let n01 = studio_hash_2d(xi, yi.wrapping_add(1), seed);
    let n11 = studio_hash_2d(xi.wrapping_add(1), yi.wrapping_add(1), seed);

    let top = n00 + (n10 - n00) * ux;
    let bot = n01 + (n11 - n01) * ux;
    (top + (bot - top) * uy) * 2.0 - 1.0
}

#[inline]
fn fract_pos(x: f32) -> f32 {
    x - x.floor()
}

#[inline]
fn srgb_triplet_to_linear(c: [u8; 3]) -> [f32; 3] {
    [
        srgb_u8_to_linear(c[0]),
        srgb_u8_to_linear(c[1]),
        srgb_u8_to_linear(c[2]),
    ]
}

#[inline]
fn shift_srgb_temperature(c: [u8; 3], temp: f32) -> [u8; 3] {
    let [h, s, l] = rgb_to_hsl(c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0);
    // Shift hue gently (-0.12 cool cyan/violet .. +0.12 warm gold/coral)
    let nh = (h + temp * 0.12).rem_euclid(1.0);
    let ns = (s * (1.0 + temp.abs() * 0.08)).clamp(0.0, 1.0);
    let [r, g, b] = hsl_to_rgb(nh, ns, l);
    [
        (r.clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
        (g.clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
        (b.clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
    ]
}

/// Evaluate exact signed periodic waveform in `[-1.0, 1.0]` for phase `phi` in turns.
#[inline]
fn eval_signed_waveform(phi: f32, wf: CarrierWaveform, duty: f32) -> f32 {
    let f = fract_pos(phi);
    match wf {
        CarrierWaveform::Sine => (TAU * f).sin(),
        CarrierWaveform::Cosine => (TAU * f).cos(),
        CarrierWaveform::Crest => (TAU * f).cos(),
        CarrierWaveform::Triangle => 1.0 - 4.0 * (f - 0.5).abs(),
        CarrierWaveform::Saw => 2.0 * f - 1.0,
        CarrierWaveform::Pulse => {
            if f < duty.clamp(0.02, 0.98) {
                1.0
            } else {
                -1.0
            }
        }
    }
}

/// Evaluate physical-width line coverage (`CC-T22`: thickness strictly determined by `line_width_px`,
/// completely invariant to `period_px` changes!).
#[inline]
fn eval_physical_line_coverage(
    phi: f32,
    period_px: f32,
    line_width_px: f32,
    aa_px: f32,
    wf: CarrierWaveform,
    experimental: bool,
) -> f32 {
    let f = fract_pos(phi + 0.5) - 0.5; // [-0.5, 0.5) centered at crest 0.0
    let d_px = f.abs() * period_px;
    let half_w = 0.5 * line_width_px.max(0.05);
    if experimental {
        return match wf {
            CarrierWaveform::Triangle => (1.0 - d_px / half_w.max(1e-4)).clamp(0.0, 1.0),
            CarrierWaveform::Saw => {
                let s = f * period_px;
                if s.abs() <= half_w {
                    ((s + half_w) / (2.0 * half_w).max(1e-4)).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            }
            _ => {
                if d_px <= half_w {
                    1.0
                } else {
                    0.0
                }
            }
        };
    }

    let edge_lo = (half_w - aa_px).max(0.0);
    let edge_hi = half_w + aa_px.max(1e-4);
    let base_cov = 1.0 - smoothstep(edge_lo, edge_hi, d_px);
    match wf {
        CarrierWaveform::Pulse => base_cov,
        CarrierWaveform::Sine | CarrierWaveform::Cosine | CarrierWaveform::Crest => {
            let u = (d_px / edge_hi.max(1e-4)).clamp(0.0, 1.0);
            let bell = 0.5 + 0.5 * (PI * u).cos();
            (base_cov * 0.55 + bell * 0.45 * if d_px < edge_hi { 1.0 } else { 0.0 }).clamp(0.0, 1.0)
        }
        CarrierWaveform::Triangle => (1.0 - d_px / edge_hi.max(1e-4)).clamp(0.0, 1.0),
        CarrierWaveform::Saw => {
            let s = f * period_px;
            let ramp = ((s + half_w) / (2.0 * half_w).max(1e-4)).clamp(0.0, 1.0);
            base_cov * ramp
        }
    }
}

/// Evaluate exact hexagonal lattice border distance in project pixels.
#[inline]
fn hex_border_distance_px(px: f32, py: f32, pitch_px: f32) -> f32 {
    let scale = pitch_px.max(2.0);
    let x = px / scale;
    let y = py / scale;
    // Pointy-top axial hex grid (radius r = 1/sqrt(3))
    const SQRT3: f32 = 1.732_050_8;
    let sx = 1.0f32;
    let sy = SQRT3;
    let ax = (x / sx) - (x / sx).floor() - 0.5;
    let ay = (y / sy) - (y / sy).floor() - 0.5;
    let bx = ((x + 0.5) / sx) - ((x + 0.5) / sx).floor() - 0.5;
    let by = ((y + 0.5 * sy) / sy) - ((y + 0.5 * sy) / sy).floor() - 0.5;
    let pa = (ax * sx, ay * sy);
    let pb = (bx * sx, by * sy);
    let da = pa.0 * pa.0 + pa.1 * pa.1;
    let db = pb.0 * pb.0 + pb.1 * pb.1;
    let (gx, gy) = if da < db { pa } else { pb };
    let ux = gx.abs();
    let uy = gy.abs();
    // Distance from center to hexagon edge (inradius = 0.5)
    let hex_sdf = (ux).max(ux * 0.5 + uy * (SQRT3 * 0.5));
    ((0.5 - hex_sdf).abs()) * scale
}

/// Evaluate Smith-Truchet quarter-circle arc distance in project pixels.
#[inline]
fn truchet_arc_distance_px(px: f32, py: f32, tile_px: f32, seed: u32) -> f32 {
    let s = tile_px.max(2.0);
    let fx = px / s;
    let fy = py / s;
    let tx = fx.floor() as i32;
    let ty = fy.floor() as i32;
    let mut lx = fx - fx.floor();
    let ly = fy - fy.floor();
    if studio_hash_2d(tx, ty, seed) > 0.5 {
        lx = 1.0 - lx;
    }
    let d0 = (lx.hypot(ly) - 0.5).abs();
    let d1 = ((1.0 - lx).hypot(1.0 - ly) - 0.5).abs();
    d0.min(d1) * s
}

/// Compute loop-normalized time `loop_u` in `[0, 1)` (bit-exact `frame 0 == frame loop_frames`)
/// and continuous phase turns for a carrier at `ctx.frame_idx`.
#[inline]
fn effective_loop_u_and_phase(
    carrier: &CarrierSpec,
    loop_frames: u32,
    ctx: &RenderContext,
) -> (f32, f32) {
    let eff_loop = ctx.loop_period_frames.unwrap_or(loop_frames);
    if eff_loop > 0 {
        let m = (ctx.frame_idx as u64) % (eff_loop as u64);
        let loop_u = (m as f64) / (eff_loop as f64);
        let rate = carrier.phase_rate_turns_per_loop as f64;
        let phase_delta = if (rate - rate.round()).abs() < 1e-6 {
            rate * loop_u
        } else {
            rate * (ctx.frame_idx as f64 / eff_loop as f64)
        };
        let phi0 = (carrier.phase_turns as f64 + phase_delta) as f32;
        (loop_u as f32, phi0)
    } else {
        let t = (ctx.time_seconds / 4.0) as f32;
        (t.rem_euclid(1.0), carrier.phase_turns + carrier.phase_rate_turns_per_loop * t)
    }
}

// ===========================================================================
// 3. Procedural Asset-Free Demo Silhouette Generator (§8, CC-T31)
// ===========================================================================

/// Generate a high-craft, 100% procedural, asset-free silhouette guide `[0, 1]` at arbitrary `w × h`:
/// - Deep outer dark field (`0.02..0.10`) for Stage A coarse dotted vertical traces
/// - Asymmetric glowing right-shifted mid-region (`0.20..0.70` + correlated organic right-side texture)
///   for Stage B diamond lattice and Stage C stochastic granular coexistence
/// - Crisp luminous hooded/robed central silhouette (`0.96..1.00`) for Stage D `#EDFF79` solid fill.
pub fn generate_demo_silhouette_guide(w: u32, h: u32) -> Vec<f32> {
    let wi = w.max(1) as usize;
    let hi = h.max(1) as usize;
    let mut out = vec![0.0f32; wi * hi];
    let inv_w = 1.0 / wi as f32;
    let inv_h = 1.0 / hi as f32;

    out.par_chunks_exact_mut(wi).enumerate().for_each(|(y, row)| {
        let ny = (y as f32 + 0.5) * inv_h;
        for (x, slot) in row.iter_mut().enumerate() {
            let nx = (x as f32 + 0.5) * inv_w;

            // 1. Soft dark outer backdrop (0.02..0.10 so Stage A traces extend top to bottom)
            let dx_bg = (nx - 0.52) / 0.58;
            let dy_bg = (ny - 0.50) / 0.62;
            let r_bg = dx_bg.hypot(dy_bg);
            let outer_field = (0.02 + 0.08 * (1.0 - smoothstep(0.35, 1.25, r_bg))).clamp(0.02, 0.12);

            // 2. Asymmetric luminous mid-field (0.20..0.70, fuller on right with organic correlated texture)
            let dx_m = (nx - 0.56) / 0.36;
            let dy_m = (ny - 0.49) / 0.35;
            let r_m = dx_m.hypot(dy_m);
            let mid_env = 1.0 - smoothstep(0.18, 1.12, r_m);

            // Right-side textured lobe so granular Stage C & lattice Stage B visibly coexist
            let dx_r = (nx - 0.67) / 0.24;
            let dy_r = (ny - 0.46) / 0.28;
            let right_lobe = 1.0 - smoothstep(0.10, 1.05, dx_r.hypot(dy_r));
            let n_coarse = studio_smooth_noise_2d(nx * 11.0, ny * 14.0, 0x4D53_1001);
            let n_fine = studio_smooth_noise_2d(nx * 29.0, ny * 38.0, 0x4D53_2002);
            let organic = (0.5 + 0.35 * n_coarse + 0.15 * n_fine).clamp(0.0, 1.0);

            let mid_field =
                (0.54 * mid_env + 0.28 * right_lobe * (0.45 + 0.75 * organic)).clamp(0.0, 0.72);

            // 3. Organic hooded/robed central figure silhouette (0.96..1.00 core)
            // Head + pointed hood
            let head_dx = (nx - 0.465) / 0.105;
            let head_dy = (ny - 0.305) / 0.095;
            let head_d = head_dx.hypot(head_dy) - 1.0;

            // Hood crest tapering upward slightly
            let hood_t = ((0.31 - ny) / 0.11).clamp(0.0, 1.0);
            let hood_w = 0.092 * (1.0 - 0.72 * hood_t) + 0.012;
            let hood_dx = ((nx - (0.465 - 0.015 * hood_t)) / hood_w).abs();
            let hood_d = if ny >= 0.19 && ny <= 0.34 {
                hood_dx - 1.0
            } else {
                1.0
            };

            // Flowing torso / cloak broadening toward lower frame
            let body_t = ((ny - 0.36) / 0.48).clamp(0.0, 1.0);
            let sway = 0.018 * (body_t * PI * 1.35).sin();
            let half_torso = 0.075 + 0.125 * body_t.powf(0.72) + 0.018 * (body_t * PI * 2.5).sin();
            let torso_dx = ((nx - (0.465 + sway)) / half_torso).abs();
            let torso_y_cap = if ny < 0.35 {
                (0.35 - ny) * 14.0
            } else if ny > 0.84 {
                (ny - 0.84) * 10.0
            } else {
                0.0
            };
            let torso_d = (torso_dx - 1.0).max(torso_y_cap - 0.12);

            // Smooth union (polynomial smin) of head, hood, and flowing cloak + subtle contour ripple
            let smin = |a: f32, b: f32, k: f32| -> f32 {
                let h = (0.5 + 0.5 * (b - a) / k).clamp(0.0, 1.0);
                b * (1.0 - h) + a * h - k * h * (1.0 - h)
            };
            let contour_ripple = 0.035 * studio_smooth_noise_2d(nx * 16.0, ny * 22.0, 0x4D53_3003);
            let fig_sdf = smin(smin(head_d, hood_d, 0.25), torso_d, 0.22) + contour_ripple;
            let fig_mask = 1.0 - smoothstep(-0.08, 0.12, fig_sdf);
            let fig_val = fig_mask * (0.96 + 0.04 * (1.0 - smoothstep(-0.35, 0.0, fig_sdf)));

            *slot = outer_field.max(mid_field).max(fig_val).clamp(0.0, 1.0);
        }
    });

    out
}

/// Convenience RGBA8 image builder for the procedural Demo Silhouette (ready for preview or export).
pub fn generate_demo_silhouette_rgba(w: u32, h: u32) -> Vec<u8> {
    let guide = generate_demo_silhouette_guide(w, h);
    let mut rgba = vec![0u8; guide.len() * 4];
    rgba.par_chunks_exact_mut(4)
        .zip(guide.par_iter())
        .for_each(|(px, &g)| {
            let v = (g.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            px[0] = v;
            px[1] = v;
            px[2] = v;
            px[3] = 255;
        });
    rgba
}

// ===========================================================================
// 4. Guide Extraction & True Integrated FM Prefix-Sum Field (§7.1, CC-T23)
// ===========================================================================

struct ExtractedGuideData {
    guide: Vec<f32>,
    edges: Vec<f32>,
    alpha: Vec<f32>,
    has_meaningful_alpha: bool,
    guide_min: f32,
    guide_max: f32,
}

fn compute_sobel_edges(plane: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; w * h];
    out.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
        let ym = y.saturating_sub(1);
        let yp = (y + 1).min(h - 1);
        for (x, dst) in row.iter_mut().enumerate() {
            let xm = x.saturating_sub(1);
            let xp = (x + 1).min(w - 1);
            let tl = plane[ym * w + xm];
            let tc = plane[ym * w + x];
            let tr = plane[ym * w + xp];
            let ml = plane[y * w + xm];
            let mr = plane[y * w + xp];
            let bl = plane[yp * w + xm];
            let bc = plane[yp * w + x];
            let br = plane[yp * w + xp];
            let gx = -tl + tr - 2.0 * ml + 2.0 * mr - bl + br;
            let gy = -tl - 2.0 * tc - tr + bl + 2.0 * bc + br;
            *dst = (gx.hypot(gy) * 0.35).clamp(0.0, 1.0);
        }
    });
    out
}

fn extract_studio_guide(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    settings: &ModulationStudioSettings,
    proj_scale: f32,
) -> ExtractedGuideData {
    let wi = w.max(1) as usize;
    let hi = h.max(1) as usize;
    let n = wi * hi;
    let valid_src = src_rgba.len() >= n * 4;

    let mut alpha = vec![1.0f32; n];
    if valid_src {
        alpha.par_iter_mut().enumerate().for_each(|(i, a)| {
            *a = src_rgba[i * 4 + 3] as f32 * (1.0 / 255.0);
        });
    }
    let (a_min, a_max) = alpha
        .par_iter()
        .fold(
            || (1.0f32, 0.0f32),
            |(lo, hi_v), &v| (lo.min(v), hi_v.max(v)),
        )
        .reduce(|| (1.0f32, 0.0f32), |a, b| (a.0.min(b.0), a.1.max(b.1)));
    let has_meaningful_alpha = a_min < 0.98 && a_max > 0.02;

    let raw_guide: Vec<f32> = if !valid_src || settings.guide_source == GuideSourceKind::DemoSilhouette {
        generate_demo_silhouette_guide(w, h)
    } else {
        let mut g = vec![0.0f32; n];
        g.par_iter_mut().enumerate().for_each(|(i, dst)| {
            let o = i * 4;
            let r = src_rgba[o] as f32 * (1.0 / 255.0);
            let gr = src_rgba[o + 1] as f32 * (1.0 / 255.0);
            let b = src_rgba[o + 2] as f32 * (1.0 / 255.0);
            let a = src_rgba[o + 3] as f32 * (1.0 / 255.0);
            *dst = match settings.guide_source {
                GuideSourceKind::InputLuma | GuideSourceKind::EdgeSobel => luma_rec709(r, gr, b),
                GuideSourceKind::InputAlpha => a,
                GuideSourceKind::InputMax => r.max(gr).max(b),
                GuideSourceKind::DemoSilhouette => 0.0,
            };
        });
        g
    };

    // Sobel edges on 2px presmoothed guide (§8)
    let edge_pre_sigma = (2.0 / proj_scale.max(0.1)).clamp(0.25, 16.0);
    let edge_pre = separable_gaussian_f32(&raw_guide, w, h, edge_pre_sigma);
    let edges = compute_sobel_edges(&edge_pre, wi, hi);

    let mut guide = if settings.guide_source == GuideSourceKind::EdgeSobel {
        edges.clone()
    } else {
        raw_guide
    };

    // Optional guide resolution subsampling (`sampling.guide_res_scale`)
    if settings.sampling.guide_res_scale < 0.995 && wi >= 4 && hi >= 4 {
        let sw = ((wi as f32 * settings.sampling.guide_res_scale).round() as usize).clamp(2, wi);
        let sh = ((hi as f32 * settings.sampling.guide_res_scale).round() as usize).clamp(2, hi);
        let mut small = vec![0.0f32; sw * sh];
        for sy in 0..sh {
            let fy = ((sy as f32 + 0.5) * (hi as f32 / sh as f32) - 0.5).clamp(0.0, (hi - 1) as f32);
            let iy = fy.round() as usize;
            for sx in 0..sw {
                let fx = ((sx as f32 + 0.5) * (wi as f32 / sw as f32) - 0.5).clamp(0.0, (wi - 1) as f32);
                let ix = fx.round() as usize;
                small[sy * sw + sx] = guide[iy * wi + ix];
            }
        }
        let nearest = settings.sampling.experimental_mode
            || matches!(settings.sampling.source_filter, crate::creative_control::SampleFilter::Nearest);
        guide.par_chunks_exact_mut(wi).enumerate().for_each(|(y, row)| {
            let fy = ((y as f32 + 0.5) * (sh as f32 / hi as f32) - 0.5).clamp(0.0, (sh - 1) as f32);
            let y0 = fy.floor() as usize;
            let y1 = (y0 + 1).min(sh - 1);
            let wy = fy - y0 as f32;
            for (x, dst) in row.iter_mut().enumerate() {
                let fx = ((x as f32 + 0.5) * (sw as f32 / wi as f32) - 0.5).clamp(0.0, (sw - 1) as f32);
                if nearest {
                    *dst = small[(fy.round() as usize).min(sh - 1) * sw + (fx.round() as usize).min(sw - 1)];
                } else {
                    let x0 = fx.floor() as usize;
                    let x1 = (x0 + 1).min(sw - 1);
                    let wx = fx - x0 as f32;
                    let top = small[y0 * sw + x0] * (1.0 - wx) + small[y0 * sw + x1] * wx;
                    let bot = small[y1 * sw + x0] * (1.0 - wx) + small[y1 * sw + x1] * wx;
                    *dst = top * (1.0 - wy) + bot * wy;
                }
            }
        });
    }

    // Guide smoothing in project pixels (independent of pattern/source!)
    let smooth_sigma = (settings.sampling.guide_smooth_px / proj_scale.max(0.1)).clamp(0.0, 32.0);
    if smooth_sigma >= 0.25 {
        let smoothed = separable_gaussian_f32(&guide, w, h, smooth_sigma);
        let ep = settings.sampling.guide_edge_preserve.clamp(0.0, 1.0);
        if ep > 1e-4 {
            guide
                .par_iter_mut()
                .enumerate()
                .for_each(|(i, g)| {
                    let keep = (edges[i] * ep * 2.0).clamp(0.0, 1.0);
                    *g = smoothed[i] * (1.0 - keep) + *g * keep;
                });
        } else {
            guide = smoothed;
        }
    }

    let (guide_min, guide_max) = guide
        .par_iter()
        .fold(
            || (1.0f32, 0.0f32),
            |(lo, hi_v), &v| (lo.min(v), hi_v.max(v)),
        )
        .reduce(|| (1.0f32, 0.0f32), |a, b| (a.0.min(b.0), a.1.max(b.1)));

    ExtractedGuideData {
        guide,
        edges,
        alpha,
        has_meaningful_alpha,
        guide_min,
        guide_max,
    }
}

/// Bilinear sampler on a scalar plane `[w × h]` with clamp addressing.
#[inline]
fn sample_plane_bilinear(plane: &[f32], w: usize, h: usize, x: f32, y: f32) -> f32 {
    let cx = x.clamp(0.0, (w.saturating_sub(1)) as f32);
    let cy = y.clamp(0.0, (h.saturating_sub(1)) as f32);
    let x0 = cx.floor() as usize;
    let y0 = cy.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let wx = cx - x0 as f32;
    let wy = cy - y0 as f32;
    let top = plane[y0 * w + x0] * (1.0 - wx) + plane[y0 * w + x1] * wx;
    let bot = plane[y1 * w + x0] * (1.0 - wx) + plane[y1 * w + x1] * wx;
    top * (1.0 - wy) + bot * wy
}

/// True Integrated Frequency Modulation (`CarrierModMode::TrueFm`, §7.1, `CC-T23`).
///
/// Integrates instantaneous frequency `f(u, v) = (1 / period_px) * max(0.05, 1 + fm_deviation * guide(u, v))`
/// along the carrier normal axis `n = (-sin(theta), cos(theta))` on a rotated `(u, v)` grid using
/// trapezoidal cumulative prefix-sums, anchored to zero phase at `u = 0` (`origin`).
struct TrueFmField {
    phi_grid: Vec<f32>,
    nu: usize,
    nv: usize,
    u_min: f32,
    v_min: f32,
    inv_du: f32,
    inv_dv: f32,
    nx: f32,
    ny: f32,
    tx: f32,
    ty: f32,
    ox: f32,
    oy: f32,
}

impl TrueFmField {
    fn build(
        guide: &[f32],
        out_w: u32,
        out_h: u32,
        proj_w: u32,
        proj_h: u32,
        angle_deg: f32,
        origin_x_norm: f32,
        origin_y_norm: f32,
        period_px: f32,
        fm_deviation: f32,
    ) -> Self {
        let wi = out_w.max(1) as usize;
        let hi = out_h.max(1) as usize;
        let pw = proj_w.max(1) as f32;
        let ph = proj_h.max(1) as f32;
        let ox = origin_x_norm * pw;
        let oy = origin_y_norm * ph;
        let theta = angle_deg.to_radians();
        let tx = theta.cos();
        let ty = theta.sin();
        let nx = -theta.sin();
        let ny = theta.cos();

        let corners = [(0.0f32, 0.0f32), (pw, 0.0), (0.0, ph), (pw, ph)];
        let mut u_min = f32::INFINITY;
        let mut u_max = f32::NEG_INFINITY;
        let mut v_min = f32::INFINITY;
        let mut v_max = f32::NEG_INFINITY;
        for (cx, cy) in corners {
            let rx = cx - ox;
            let ry = cy - oy;
            let u = rx * nx + ry * ny;
            let v = rx * tx + ry * ty;
            u_min = u_min.min(u);
            u_max = u_max.max(u);
            v_min = v_min.min(v);
            v_max = v_max.max(v);
        }

        // Step size scales with project/output ratio and caps grid cleanly at ~2048 per axis
        let base_step = ((pw / wi as f32).max(ph / hi as f32)).max(1.0);
        let u_span = (u_max - u_min).max(1.0);
        let v_span = (v_max - v_min).max(1.0);
        let du = (u_span / 2048.0).max(base_step);
        let dv = (v_span / 2048.0).max(base_step);
        let nu = ((u_span / du).ceil() as usize + 2).max(2);
        let nv = ((v_span / dv).ceil() as usize + 2).max(2);

        let inv_period = 1.0 / period_px.max(1.0);
        let proj_to_out_x = wi as f32 / pw;
        let proj_to_out_y = hi as f32 / ph;

        let mut phi_grid = vec![0.0f32; nu * nv];
        let u_zero_idx = ((0.0 - u_min) / du).clamp(0.0, (nu - 1) as f32);

        phi_grid.par_chunks_exact_mut(nu).enumerate().for_each(|(iv, row)| {
            let v = v_min + iv as f32 * dv;
            let mut acc = 0.0f64;
            let mut prev_f = 0.0f64;
            for iu in 0..nu {
                let u = u_min + iu as f32 * du;
                let px = ox + u * nx + v * tx;
                let py = oy + u * ny + v * ty;
                let gx = px * proj_to_out_x - 0.5;
                let gy = py * proj_to_out_y - 0.5;
                let g = sample_plane_bilinear(guide, wi, hi, gx, gy);
                let inst_f = (inv_period * (1.0 + fm_deviation * g).max(0.05)) as f64;
                if iu > 0 {
                    acc += 0.5 * (prev_f + inst_f) * du as f64;
                }
                row[iu] = acc as f32;
                prev_f = inst_f;
            }
            // Anchor phase to 0 at u = 0 (`origin`) so origin stays phase-locked!
            let i0 = u_zero_idx.floor() as usize;
            let i1 = (i0 + 1).min(nu - 1);
            let frac = u_zero_idx - i0 as f32;
            let anchor = row[i0] + (row[i1] - row[i0]) * frac;
            for slot in row.iter_mut() {
                *slot -= anchor;
            }
        });

        Self {
            phi_grid,
            nu,
            nv,
            u_min,
            v_min,
            inv_du: 1.0 / du,
            inv_dv: 1.0 / dv,
            nx,
            ny,
            tx,
            ty,
            ox,
            oy,
        }
    }

    #[inline]
    fn sample_phase(&self, px: f32, py: f32) -> f32 {
        let rx = px - self.ox;
        let ry = py - self.oy;
        let u = rx * self.nx + ry * self.ny;
        let v = rx * self.tx + ry * self.ty;
        let fu = (u - self.u_min) * self.inv_du;
        let fv = (v - self.v_min) * self.inv_dv;
        sample_plane_bilinear(&self.phi_grid, self.nu, self.nv, fu, fv)
    }
}

// ===========================================================================
// 5. Tonal Mixer (`NormalizedPartition`, `NormalizedCurves`, `AdditiveEmission`)
// ===========================================================================

/// Evaluate a single carrier's raw unnormalized tonal weight in `[0, 2]` at `guide`.
#[inline]
pub fn evaluate_carrier_raw_tonal_weight(c: &CarrierSpec, guide: f32) -> f32 {
    let g = finite_guard(guide, 0.0).clamp(0.0, 1.0);
    let f = c.tonal_feather.max(1e-4);
    let rise = if c.tonal_low <= 1e-4 {
        1.0
    } else {
        smoothstep(c.tonal_low - f, c.tonal_low + f, g)
    };
    let fall = if c.tonal_high >= 0.9999 {
        1.0
    } else {
        1.0 - smoothstep(c.tonal_high - f, c.tonal_high + f, g)
    };
    let band = (rise * fall).clamp(0.0, 1.0);

    let shaped = if !c.tonal_curve.is_identity() {
        // For StochasticGranular, `tonal_curve` governs density rather than multiplying the band twice;
        // for all other geometries, `tonal_curve` directly shapes the tonal response!
        if c.geometry == CarrierGeometry::StochasticGranular {
            band
        } else if c.tonal_low <= 1e-4 && c.tonal_high >= 0.9999 {
            c.tonal_curve.evaluate(g).clamp(0.0, 2.0)
        } else {
            band * c.tonal_curve.evaluate(g).clamp(0.0, 2.0)
        }
    } else {
        band
    };

    if c.tonal_weight_floor > 0.0 {
        (c.tonal_weight_floor + (1.0 - c.tonal_weight_floor) * shaped).clamp(0.0, 2.0)
    } else {
        shaped
    }
}

/// Compute tonal band weights for all `visible_carriers` at scalar `guide` into `out_weights`.
///
/// - `NormalizedPartition` (§7.2, `CC-T25`): telescoping partition
///   `w0 = 1 - S1; w1 = S1*(1 - S2); ...; w_{n-1} = S1*S2*...*S_{n-1}`
///   guaranteed to sum to `1.0 ± 1e-5` everywhere even when soft feathers overlap!
/// - `NormalizedCurves`: normalizes arbitrary nonnegative carrier curves with explicit safe fallback.
/// - `AdditiveEmission`: preserves independent per-carrier tonal weights without forcing sum to 1.
#[inline]
pub fn compute_tonal_weights(
    guide: f32,
    visible_carriers: &[&CarrierSpec],
    mix_mode: TonalMixMode,
    out_weights: &mut [f32],
) {
    let m = visible_carriers.len().min(out_weights.len());
    if m == 0 {
        return;
    }
    let g = finite_guard(guide, 0.0).clamp(0.0, 1.0);
    match mix_mode {
        TonalMixMode::NormalizedPartition => {
            if m == 1 {
                out_weights[0] = 1.0;
                return;
            }
            let mut prod_s = 1.0f32;
            let mut prev_t = 0.0f32;
            for k in 0..(m - 1) {
                let next_c = visible_carriers[k + 1];
                let default_t = (k + 1) as f32 / m as f32;
                let raw_t = if next_c.tonal_low > 1e-4 {
                    next_c.tonal_low
                } else {
                    default_t
                };
                let t = raw_t.max(prev_t).clamp(0.0, 1.0);
                prev_t = t;
                let feather = next_c.tonal_feather.max(0.01);
                let s = smoothstep(t - feather, t + feather, g);
                out_weights[k] = prod_s * (1.0 - s);
                prod_s *= s;
            }
            out_weights[m - 1] = prod_s;
        }
        TonalMixMode::NormalizedCurves => {
            let mut sum = 0.0f32;
            for k in 0..m {
                let w = evaluate_carrier_raw_tonal_weight(visible_carriers[k], g).max(0.0);
                out_weights[k] = w;
                sum += w;
            }
            if sum > 1e-6 {
                let inv = 1.0 / sum;
                for w in &mut out_weights[..m] {
                    *w *= inv;
                }
            } else {
                for w in &mut out_weights[..m] {
                    *w = 0.0;
                }
                out_weights[0] = 1.0;
            }
        }
        TonalMixMode::AdditiveEmission => {
            for k in 0..m {
                out_weights[k] = evaluate_carrier_raw_tonal_weight(visible_carriers[k], g);
            }
        }
    }
}

// ===========================================================================
// 6. Multiscale Optical Glare & Hue-Preserving HDR Tonemap (`CC-16`, `CC-T30`)
// ===========================================================================

/// Compute 3-band multiscale linear HDR optical glare halo (near / medium / wide).
/// When `!glare.enabled || glare.strength <= 1e-6`, returns exact zeros (`CC-T30` identity!).
pub fn apply_studio_glare_hdr(
    emission_hdr: &[[f32; 3]],
    w: u32,
    h: u32,
    glare: &StudioGlareSettings,
    psf_scale: f32,
) -> Vec<[f32; 3]> {
    let n = emission_hdr.len();
    if !glare.enabled || glare.strength <= 1e-6 || n == 0 || w == 0 || h == 0 {
        return vec![[0.0; 3]; n];
    }
    let w_sum = glare.near_weight.max(0.0) + glare.medium_weight.max(0.0) + glare.wide_weight.max(0.0);
    if w_sum <= 1e-6 {
        return vec![[0.0; 3]; n];
    }
    let wn = glare.near_weight.max(0.0) / w_sum;
    let wm = glare.medium_weight.max(0.0) / w_sum;
    let ww = glare.wide_weight.max(0.0) / w_sum;

    let src_mode = if glare.max_channel_extract {
        "max_channel"
    } else {
        "luma"
    };
    let highlights: Vec<[f32; 3]> = emission_hdr
        .par_iter()
        .map(|&px| extract_highlight_linear(px, glare.threshold, glare.knee, src_mode, "excess", 0.0))
        .collect();

    let scale = psf_scale.clamp(0.05, 8.0);
    let mut out = vec![[0.0f32; 3]; n];
    // Accumulate each band immediately so three full-resolution blur results are never kept alive together.
    for (weight, radius) in [
        (wn, glare.near_radius_px),
        (wm, glare.medium_radius_px),
        (ww, glare.wide_radius_px),
    ] {
        if weight <= 1e-4 {
            continue;
        }
        let band = separable_gaussian_rgb(&highlights, w, h, (radius * scale).max(0.25));
        out.par_iter_mut().zip(band.par_iter()).for_each(|(dst, blur)| {
            dst[0] += blur[0] * weight;
            dst[1] += blur[1] * weight;
            dst[2] += blur[2] * weight;
        });
    }
    let strength = glare.strength;
    out.par_iter_mut().for_each(|dst| {
        dst[0] = finite_guard(dst[0] * strength, 0.0).max(0.0);
        dst[1] = finite_guard(dst[1] * strength, 0.0).max(0.0);
        dst[2] = finite_guard(dst[2] * strength, 0.0).max(0.0);
    });
    out
}

/// Display-boundary linear HDR -> `[0, 1]` linear tonemapper with hue-preserving soft shoulder.
/// Keeps saturated yellow-green (`#EDFF79`) and neon coral highlights true to hue instead of clipping flat white.
#[inline]
pub fn tonemap_studio_hdr(rgb: [f32; 3], exposure: f32, preserve_hue: bool) -> [f32; 3] {
    let exp = finite_guard(exposure, 1.0).clamp(0.01, 16.0);
    let r = finite_guard(rgb[0] * exp, 0.0).max(0.0);
    let g = finite_guard(rgb[1] * exp, 0.0).max(0.0);
    let b = finite_guard(rgb[2] * exp, 0.0).max(0.0);
    let knee = 0.72f32;
    let span = 1.0 - knee;
    if preserve_hue {
        let m = r.max(g).max(b);
        if m <= knee {
            [r, g, b]
        } else {
            let over = m - knee;
            let m_out = knee + span * (over / (span + over));
            let s = m_out / m.max(1e-6);
            [r * s, g * s, b * s]
        }
    } else {
        let map = |v: f32| -> f32 {
            if v <= knee {
                v
            } else {
                let over = v - knee;
                knee + span * (over / (span + over))
            }
        };
        [map(r), map(g), map(b)]
    }
}

// ===========================================================================
// 7. Optional `wgpu` WGSL Compute Accelerator (`CC-29`)
// ===========================================================================

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct StudioGpuUniform {
    /// `[out_w, out_h, proj_w, proj_h]`
    u0: [u32; 4],
    /// `[carrier_count, tonal_mix_mode, experimental_mode, phase_snap]`
    u1: [u32; 4],
    /// `[pixel_center, px_to_proj_scale, raster_pitch_px, loop_u]`
    f0: [f32; 4],
    /// `[has_meaningful_alpha, coord_policy, 0.0, 0.0]`
    f1: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuCarrierPod {
    /// `[geometry, waveform, mod_mode, blend_op]`
    u0: [u32; 4],
    /// `[seed_lo, flags, 0, 0]`
    u1: [u32; 4],
    /// `[period_px, period_y_px, angle_rad, cross_angle_rad]`
    f0: [f32; 4],
    /// `[origin_x_px, origin_y_px, phase0, duty_cycle]`
    f1: [f32; 4],
    /// `[line_width_px, softness_px, amplitude, offset]`
    f2: [f32; 4],
    /// `[tangent_pitch_px, tangent_duty, mod_depth_turns, fm_deviation]`
    f3: [f32; 4],
    /// `[decision_cell_px, jitter_px, noise_scale_px, noise_strength]`
    f4: [f32; 4],
    /// `[dropout, tonal_low, tonal_high, tonal_feather]`
    f5: [f32; 4],
    /// `[tonal_weight_floor, emission_gain_eff, color_r, color_g]`
    f6: [f32; 4],
    /// `[color_b, color_hi_r, color_hi_g, color_hi_b]`
    f7: [f32; 4],
}

const MODULATION_STUDIO_WGSL: &str = r#"
struct StudioUniform {
    u0: vec4<u32>,
    u1: vec4<u32>,
    f0: vec4<f32>,
    f1: vec4<f32>,
};

struct GpuCarrier {
    u0: vec4<u32>,
    u1: vec4<u32>,
    f0: vec4<f32>,
    f1: vec4<f32>,
    f2: vec4<f32>,
    f3: vec4<f32>,
    f4: vec4<f32>,
    f5: vec4<f32>,
    f6: vec4<f32>,
    f7: vec4<f32>,
};

@group(0) @binding(0) var<uniform> uni: StudioUniform;
@group(0) @binding(1) var<storage, read> carriers: array<GpuCarrier>;
@group(0) @binding(2) var<storage, read> guide_alpha: array<vec2<f32>>;
@group(0) @binding(3) var<storage, read> blue_noise: array<u32>;
@group(0) @binding(4) var<storage, read> curve_luts: array<f32>;
@group(0) @binding(5) var<storage, read_write> out_hdr: array<vec4<f32>>;

const PI: f32 = 3.14159265359;
const TAU: f32 = 6.28318530718;

fn sstep(lo: f32, hi: f32, x: f32) -> f32 {
    let t = clamp((x - lo) / max(hi - lo, 1e-6), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn fract_pos(x: f32) -> f32 {
    return x - floor(x);
}

fn hash_2d(x: i32, y: i32, seed: u32) -> f32 {
    var h: u32 = (bitcast<u32>(x) * 0x27D4EB2Du)
        ^ (bitcast<u32>(y) * 0x85EBCA6Bu)
        ^ (seed * 0xC2B2AE35u);
    h = h ^ (h >> 15u);
    h = h * 0x2C1B3C6Du;
    h = h ^ (h >> 12u);
    h = h * 0x297A2D39u;
    h = h ^ (h >> 15u);
    return f32(h >> 8u) * (1.0 / 16777216.0);
}

fn smooth_noise_2d(x: f32, y: f32, seed: u32) -> f32 {
    let xf = floor(x);
    let yf = floor(y);
    let xi = i32(xf);
    let yi = i32(yf);
    let fx = x - xf;
    let fy = y - yf;
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);
    let n00 = hash_2d(xi, yi, seed);
    let n10 = hash_2d(xi + 1, yi, seed);
    let n01 = hash_2d(xi, yi + 1, seed);
    let n11 = hash_2d(xi + 1, yi + 1, seed);
    let top = n00 + (n10 - n00) * ux;
    let bot = n01 + (n11 - n01) * ux;
    return (top + (bot - top) * uy) * 2.0 - 1.0;
}

fn blue_noise_64(x: i32, y: i32) -> f32 {
    let idx = ((u32(y) & 63u) << 6u) | (u32(x) & 63u);
    return f32(blue_noise[idx]) * (1.0 / 4096.0) + (1.0 / 8192.0);
}

fn sample_lut(slot: u32, x: f32) -> f32 {
    let u = clamp(x, 0.0, 1.0) * 255.0;
    let i0 = min(u32(floor(u)), 255u);
    let i1 = min(i0 + 1u, 255u);
    let f = u - f32(i0);
    let base = slot * 256u;
    let a = curve_luts[base + i0];
    let b = curve_luts[base + i1];
    return a + (b - a) * f;
}

fn line_cov(phi: f32, period: f32, width: f32, aa: f32, wf: u32, exp_mode: bool) -> f32 {
    let f = fract_pos(phi + 0.5) - 0.5;
    let d_px = abs(f) * period;
    let half_w = 0.5 * max(width, 0.05);
    if (exp_mode) {
        if (wf == 1u) { return clamp(1.0 - d_px / max(half_w, 1e-4), 0.0, 1.0); }
        if (wf == 2u) {
            let s = f * period;
            if (abs(s) <= half_w) { return clamp((s + half_w) / max(2.0 * half_w, 1e-4), 0.0, 1.0); }
            return 0.0;
        }
        return select(0.0, 1.0, d_px <= half_w);
    }
    let edge_lo = max(half_w - aa, 0.0);
    let edge_hi = half_w + max(aa, 1e-4);
    let base_c = 1.0 - sstep(edge_lo, edge_hi, d_px);
    if (wf == 3u) { return base_c; }
    if (wf == 0u || wf == 4u || wf == 5u) {
        let u = clamp(d_px / max(edge_hi, 1e-4), 0.0, 1.0);
        let bell = 0.5 + 0.5 * cos(PI * u);
        return clamp(base_c * 0.55 + bell * 0.45 * select(0.0, 1.0, d_px < edge_hi), 0.0, 1.0);
    }
    if (wf == 1u) { return clamp(1.0 - d_px / max(edge_hi, 1e-4), 0.0, 1.0); }
    let s = f * period;
    let ramp = clamp((s + half_w) / max(2.0 * half_w, 1e-4), 0.0, 1.0);
    return base_c * ramp;
}

fn raw_tonal_weight(c: GpuCarrier, slot: u32, g: f32) -> f32 {
    let f = max(c.f5.w, 1e-4);
    let rise = select(sstep(c.f5.y - f, c.f5.y + f, g), 1.0, c.f5.y <= 1e-4);
    let fall = select(1.0 - sstep(c.f5.z - f, c.f5.z + f, g), 1.0, c.f5.z >= 0.9999);
    let band = clamp(rise * fall, 0.0, 1.0);
    let has_curve = (c.u1.y & 4u) != 0u;
    var shaped = band;
    if (has_curve && c.u0.x != 6u) {
        let cv = clamp(sample_lut(slot, g), 0.0, 2.0);
        if (c.f5.y <= 1e-4 && c.f5.z >= 0.9999) {
            shaped = cv;
        } else {
            shaped = band * cv;
        }
    }
    if (c.f6.x > 0.0) {
        return clamp(c.f6.x + (1.0 - c.f6.x) * shaped, 0.0, 2.0);
    }
    return shaped;
}

@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let out_w = uni.u0.x;
    let out_h = uni.u0.y;
    if (gid.x >= out_w || gid.y >= out_h) {
        return;
    }
    let idx = gid.y * out_w + gid.x;
    let ga = guide_alpha[idx];
    let g = clamp(ga.x, 0.0, 1.0);
    let sa = clamp(ga.y, 0.0, 1.0);

    let cx = f32(gid.x) + uni.f0.x;
    let cy = f32(gid.y) + uni.f0.x;
    var px = cx * (f32(uni.u0.z) / f32(out_w));
    var py = cy * (f32(uni.u0.w) / f32(out_h));
    let policy = u32(uni.f1.y + 0.5);
    if (policy == 1u) {
        px = cx / f32(out_w);
        py = cy / f32(out_h);
    } else if (policy == 2u) {
        px = cx;
        py = cy;
    }

    let exp_mode = uni.u1.z != 0u;
    let phase_snap = uni.u1.w;
    if (exp_mode && uni.f0.z > 1.001) {
        px = floor(px / uni.f0.z) * uni.f0.z;
        py = floor(py / uni.f0.z) * uni.f0.z;
    }

    let count = min(uni.u1.x, 16u);
    let mix_mode = uni.u1.y;
    var weights: array<f32, 16>;
    for (var k = 0u; k < 16u; k = k + 1u) {
        weights[k] = 0.0;
    }

    if (mix_mode == 0u) {
        if (count == 1u) {
            weights[0] = 1.0;
        } else if (count > 1u) {
            var prod_s = 1.0;
            var prev_t = 0.0;
            for (var k = 0u; k < count - 1u; k = k + 1u) {
                let nc = carriers[k + 1u];
                let def_t = f32(k + 1u) / f32(count);
                let raw_t = select(def_t, nc.f5.y, nc.f5.y > 1e-4);
                let t = clamp(max(raw_t, prev_t), 0.0, 1.0);
                prev_t = t;
                let fe = max(nc.f5.w, 0.01);
                let s = sstep(t - fe, t + fe, g);
                weights[k] = prod_s * (1.0 - s);
                prod_s = prod_s * s;
            }
            weights[count - 1u] = prod_s;
        }
    } else if (mix_mode == 1u) {
        var wsum = 0.0;
        for (var k = 0u; k < count; k = k + 1u) {
            let w = max(raw_tonal_weight(carriers[k], k, g), 0.0);
            weights[k] = w;
            wsum = wsum + w;
        }
        if (wsum > 1e-6) {
            let inv = 1.0 / wsum;
            for (var k = 0u; k < count; k = k + 1u) {
                weights[k] = weights[k] * inv;
            }
        } else if (count > 0u) {
            weights[0] = 1.0;
        }
    } else {
        for (var k = 0u; k < count; k = k + 1u) {
            weights[k] = raw_tonal_weight(carriers[k], k, g);
        }
    }

    var acc = vec3<f32>(0.0, 0.0, 0.0);
    var total_cov = 0.0;
    let aa_base = 0.75 * uni.f0.y;
    let has_alpha = uni.f1.x > 0.5;
    let loop_u = uni.f0.w;

    for (var k = 0u; k < count; k = k + 1u) {
        let c = carriers[k];
        let geom = c.u0.x;
        let wf = c.u0.y;
        let mm = c.u0.z;
        let bop = c.u0.w;
        let seed = c.u1.x;
        let flags = c.u1.y;

        let period = max(c.f0.x, 1.0);
        let period_y = max(c.f0.y, 1.0);
        let ang = c.f0.z;
        let cang = c.f0.w;
        let rx = px - c.f1.x;
        let ry = py - c.f1.y;
        let phi0 = c.f1.z;
        let aa = aa_base + c.f2.y;
        let jitter = select(0.0, smooth_noise_2d(px / max(c.f4.z, 0.5), py / max(c.f4.z, 0.5), seed ^ 0xA3C59AC3u) * c.f4.y, c.f4.y > 1e-5);

        var eff_width = c.f2.x;
        var eff_amp = c.f2.z;
        if (mm == 4u) {
            eff_amp = eff_amp * max(1.0 + c.f3.z * g, 0.0);
        } else if (mm == 5u) {
            eff_width = max(0.1, eff_width * clamp(0.25 + 1.5 * g * max(abs(c.f3.z), 0.5), 0.1, 4.0));
        }

        var cov = 0.0;
        if (geom == 7u) {
            cov = 1.0;
        } else if (geom == 6u) {
            let cell = max(c.f4.x, 0.5);
            let cell_x = i32(floor(px / cell));
            let cell_y = i32(floor(py / cell));
            let ccx = (f32(cell_x) + 0.5) * cell;
            let ccy = (f32(cell_y) + 0.5) * cell;
            let sx = clamp(u32(clamp(ccx * (f32(out_w) / f32(uni.u0.z)), 0.0, f32(out_w - 1u))), 0u, out_w - 1u);
            let sy = clamp(u32(clamp(ccy * (f32(out_h) / f32(uni.u0.w)), 0.0, f32(out_h - 1u))), 0u, out_h - 1u);
            let g_cell = clamp(guide_alpha[sy * out_w + sx].x, 0.0, 1.0);
            let has_curve = (flags & 4u) != 0u;
            let base_p = select(g_cell, sample_lut(k, g_cell), has_curve);
            let periodic_n = (flags & 8u) != 0u;
            var drift_x = 0.0;
            var drift_y = 0.0;
            if (periodic_n) {
                drift_x = cos(TAU * loop_u) * 1.35;
                drift_y = sin(TAU * loop_u) * 1.35;
            }
            let corr = smooth_noise_2d(ccx / max(c.f4.z, 0.5) + drift_x, ccy / max(c.f4.z, 0.5) + drift_y, seed ^ 0x9E3779B9u);
            let p_eff = clamp(base_p * eff_amp + c.f2.w + corr * c.f4.w, 0.0, 1.0);
            let ox = i32(seed & 63u);
            let oy = i32((seed >> 6u) & 63u);
            let bn = blue_noise_64(cell_x + ox, cell_y + oy);
            cov = select(0.0, 1.0, p_eff > bn);
            if (c.f5.x > 1e-4 && cov > 0.0) {
                let dx_s = i32((seed >> 12u) & 63u) + 17;
                let dy_s = i32((seed >> 18u) & 63u) + 31;
                let dn = blue_noise_64(cell_x + dx_s, cell_y + dy_s);
                if (dn < c.f5.x) {
                    cov = 0.0;
                }
            }
        } else if (geom == 0u || geom == 1u) {
            let tx = cos(ang);
            let ty = sin(ang);
            let nx = -ty;
            let ny = tx;
            let sn = rx * nx + ry * ny + jitter;
            let st = rx * tx + ry * ty;
            var phi = sn / period + phi0;
            if (mm == 1u) { phi = phi + c.f3.z * g; }
            else if (mm == 3u) { phi = (sn / period) * (1.0 + c.f3.w * g) + phi0; }
            if (exp_mode && phase_snap > 0u) {
                let stp = f32(phase_snap);
                phi = round(phi * stp) / stp;
            }
            cov = line_cov(phi, period, eff_width, aa, wf, exp_mode);
            if (geom == 1u) {
                let tp = max(c.f3.x, 1.0);
                let phi_t = st / tp;
                let d_t = abs(fract_pos(phi_t + 0.5) - 0.5) * tp;
                let half_d = 0.5 * tp * clamp(c.f3.y, 0.02, 1.0);
                let gate = select(1.0 - sstep(max(half_d - aa, 0.0), half_d + max(aa, 1e-4), d_t), select(0.0, 1.0, d_t <= half_d), exp_mode);
                cov = cov * gate;
            }
        } else if (geom == 2u || geom == 3u) {
            let nx1 = -sin(ang);
            let ny1 = cos(ang);
            let nx2 = -sin(cang);
            let ny2 = cos(cang);
            let s1 = rx * nx1 + ry * ny1 + jitter;
            let s2 = rx * nx2 + ry * ny2 - jitter;
            var phi1 = s1 / period + phi0;
            var phi2 = s2 / period_y - phi0;
            if (mm == 1u) {
                phi1 = phi1 + c.f3.z * g;
                phi2 = phi2 + c.f3.z * g * 0.75;
            } else if (mm == 3u) {
                phi1 = (s1 / period) * (1.0 + c.f3.w * g) + phi0;
                phi2 = (s2 / period_y) * (1.0 + c.f3.w * g) - phi0;
            }
            if (exp_mode && phase_snap > 0u) {
                let stp = f32(phase_snap);
                phi1 = round(phi1 * stp) / stp;
                phi2 = round(phi2 * stp) / stp;
            }
            let c1 = line_cov(phi1, period, eff_width, aa, wf, exp_mode);
            let c2 = line_cov(phi2, period_y, eff_width, aa, wf, exp_mode);
            if (geom == 2u && bop == 1u) {
                cov = c1 * c2;
            } else {
                cov = max(c1, c2);
            }
        } else if (geom == 4u || geom == 5u) {
            let r = length(vec2<f32>(rx, ry)) + jitter;
            var phi = r / period + phi0;
            if (geom == 5u) {
                let arms = max(round(period_y), 1.0);
                phi = phi + (atan2(ry, rx) / TAU) * arms;
            }
            if (mm == 1u) { phi = phi + c.f3.z * g; }
            else if (mm == 3u) { phi = (r / period) * (1.0 + c.f3.w * g) + phi0; }
            cov = line_cov(phi, period, eff_width, aa, wf, exp_mode);
        } else if (geom == 8u) {
            let ca = cos(ang);
            let sa_r = sin(ang);
            let ux = rx * ca - ry * sa_r + jitter;
            let uy = rx * sa_r + ry * ca;
            let scale = max(period, 2.0);
            let x = ux / scale;
            let y = uy / scale;
            let sq3 = 1.7320508;
            let ax = x - floor(x) - 0.5;
            let ay = (y / sq3) - floor(y / sq3) - 0.5;
            let bx = (x + 0.5) - floor(x + 0.5) - 0.5;
            let by = ((y + 0.5 * sq3) / sq3) - floor((y + 0.5 * sq3) / sq3) - 0.5;
            let pa = vec2<f32>(ax, ay * sq3);
            let pb = vec2<f32>(bx, by * sq3);
            let gp = select(pb, pa, dot(pa, pa) < dot(pb, pb));
            let hx = abs(gp.x);
            let hy = abs(gp.y);
            let hsdf = max(hx, hx * 0.5 + hy * (sq3 * 0.5));
            let d_edge = abs(0.5 - hsdf) * scale;
            let hw = 0.5 * max(eff_width, 0.05);
            cov = select(1.0 - sstep(max(hw - aa, 0.0), hw + max(aa, 1e-4), d_edge), select(0.0, 1.0, d_edge <= hw), exp_mode);
        } else {
            let ca = cos(ang);
            let sa_r = sin(ang);
            let ux = rx * ca - ry * sa_r + jitter;
            let uy = rx * sa_r + ry * ca;
            let s = max(period, 2.0);
            let fx = ux / s;
            let fy = uy / s;
            let tx = i32(floor(fx));
            let ty = i32(floor(fy));
            var lx = fx - floor(fx);
            let ly = fy - floor(fy);
            if (hash_2d(tx, ty, seed) > 0.5) { lx = 1.0 - lx; }
            let d0 = abs(length(vec2<f32>(lx, ly)) - 0.5);
            let d1 = abs(length(vec2<f32>(1.0 - lx, 1.0 - ly)) - 0.5);
            let d_arc = min(d0, d1) * s;
            let hw = 0.5 * max(eff_width, 0.05);
            cov = select(1.0 - sstep(max(hw - aa, 0.0), hw + max(aa, 1e-4), d_arc), select(0.0, 1.0, d_arc <= hw), exp_mode);
        }

        if (geom != 6u) {
            cov = clamp(cov * eff_amp + c.f2.w, 0.0, 1.0);
            if (c.f5.x > 1e-4 && cov > 0.0) {
                let cell = max(c.f4.x, 1.0);
                let dn = blue_noise_64(i32(floor(px / cell)) + i32(seed & 63u), i32(floor(py / cell)) + i32((seed >> 6u) & 63u));
                if (dn < c.f5.x) { cov = 0.0; }
            }
        }

        var w_tonal = weights[k];
        if (geom == 7u && (flags & 2u) != 0u && has_alpha) {
            w_tonal = max(w_tonal, sstep(0.5, 0.9, sa));
        }
        let eff_cov = clamp(cov * w_tonal, 0.0, 1.0);
        let col_lo = vec3<f32>(c.f6.z, c.f6.w, c.f7.x);
        let col_hi = vec3<f32>(c.f7.y, c.f7.z, c.f7.w);
        let col = select(col_lo, mix(col_lo, col_hi, g), (flags & 1u) != 0u);
        let em = col * (eff_cov * c.f6.y);

        if (bop == 0u) {
            acc = acc + em;
        } else if (bop == 1u) {
            acc = acc * (1.0 - eff_cov) + acc * em;
        } else if (bop == 2u) {
            acc = max(acc, em);
        } else if (bop == 3u) {
            acc = select(em, min(acc, em), total_cov > 1e-4);
        } else if (bop == 4u) {
            acc = abs(acc - em);
        } else if (bop == 5u) {
            acc = acc * (vec3<f32>(0.5) + 0.5 * em);
        } else {
            let a_on = total_cov > 0.5;
            let b_on = eff_cov > 0.5;
            acc = select(vec3<f32>(0.0), max(acc, em), a_on != b_on);
        }
        total_cov = clamp(total_cov + eff_cov, 0.0, 1.0);
    }

    out_hdr[idx] = vec4<f32>(acc, total_cov);
}
"#;

struct ModStudioGpuCache {
    generation: u64,
    bgl: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    blue_noise_buf: wgpu::Buffer,
    frame_buffers: Option<ModStudioFrameBuffers>,
}

struct ModStudioFrameBuffers {
    uniform: wgpu::Buffer,
    carriers: wgpu::Buffer,
    guide_alpha: wgpu::Buffer,
    luts: wgpu::Buffer,
    output: wgpu::Buffer,
    staging: wgpu::Buffer,
}

static STUDIO_GPU_CACHE: OnceLock<Mutex<Option<ModStudioGpuCache>>> = OnceLock::new();

/// Optional `wgpu` WGSL compute accelerator (`CC-29`) reusing `crate::gpu::clone_shared_device()`.
/// Returns `Some((emission_hdr, total_cov))` on GPU success, or `None` for seamless CPU fallback.
pub fn try_render_modulation_studio_gpu(
    guide: &[f32],
    alpha: &[f32],
    has_meaningful_alpha: bool,
    out_w: u32,
    out_h: u32,
    proj_w: u32,
    proj_h: u32,
    settings: &ModulationStudioSettings,
    visible_carriers: &[&CarrierSpec],
    ctx: &RenderContext,
) -> Option<(Vec<[f32; 3]>, Vec<f32>)> {
    let pixels = (out_w as usize).checked_mul(out_h as usize)?;
    if pixels < MIN_GPU_PIXELS || pixels > MAX_STUDIO_PIXELS {
        return None;
    }
    if settings.diagnostic != StudioDiagnosticPort::Final {
        return None;
    }
    if visible_carriers.is_empty() || visible_carriers.len() > MAX_INTERACTIVE_CARRIERS {
        return None;
    }
    if visible_carriers.iter().any(|c| {
        c.mod_mode == CarrierModMode::TrueFm
            || c.source_carrier_id.is_some()
            || c.source_carrier_strength.abs() > 1e-6
    }) {
        return None;
    }

    let shared = clone_shared_device()?;
    let res = catch_unwind(AssertUnwindSafe(|| -> Option<(Vec<[f32; 3]>, Vec<f32>)> {
        let mut cache_guard = STUDIO_GPU_CACHE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let need_rebuild = cache_guard
            .as_ref()
            .map(|c| c.generation != shared.generation)
            .unwrap_or(true);
        if need_rebuild {
            shared.device.push_error_scope(wgpu::ErrorFilter::Validation);
            let bgl = shared.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("mod_studio_bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 4,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 5,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: false },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
            let module = shared.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("mod_studio_wgsl"),
                source: wgpu::ShaderSource::Wgsl(MODULATION_STUDIO_WGSL.into()),
            });
            let pl = shared.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("mod_studio_pl"),
                bind_group_layouts: &[&bgl],
                push_constant_ranges: &[],
            });
            let pipeline = shared.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("mod_studio_pipe"),
                layout: Some(&pl),
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            });
            if pollster::block_on(shared.device.pop_error_scope()).is_some() {
                return None;
            }
            let bn_u32: Vec<u32> = KRITA_BLUE_NOISE_64.iter().map(|&v| v as u32).collect();
            let bn_bytes = bytemuck::cast_slice(&bn_u32);
            let blue_noise_buf = shared.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mod_studio_bn"),
                size: bn_bytes.len() as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            shared.queue.write_buffer(&blue_noise_buf, 0, bn_bytes);
            *cache_guard = Some(ModStudioGpuCache {
                generation: shared.generation,
                bgl,
                pipeline,
                blue_noise_buf,
                frame_buffers: None,
            });
        }
        let cache = cache_guard.as_mut()?;

        let pw = proj_w.max(1) as f32;
        let ph = proj_h.max(1) as f32;
        let px_to_proj = ((pw / out_w as f32) + (ph / out_h as f32)) * 0.5;
        let loop_u = effective_loop_u_and_phase(visible_carriers[0], settings.loop_frames, ctx).0;

        let mix_u = match settings.tonal_mix_mode {
            TonalMixMode::NormalizedPartition => 0u32,
            TonalMixMode::NormalizedCurves => 1u32,
            TonalMixMode::AdditiveEmission => 2u32,
        };
        let policy_u = match settings.sampling.coord_policy {
            crate::creative_control::CoordScalePolicy::ProjectPixels => 0.0f32,
            crate::creative_control::CoordScalePolicy::NormalizedCanvas => 1.0f32,
            crate::creative_control::CoordScalePolicy::OutputPixels => 2.0f32,
        };
        let uni = StudioGpuUniform {
            u0: [out_w, out_h, proj_w.max(1), proj_h.max(1)],
            u1: [
                visible_carriers.len() as u32,
                mix_u,
                u32::from(settings.sampling.experimental_mode),
                settings.sampling.experimental_phase_snap,
            ],
            f0: [
                settings.sampling.pixel_center,
                px_to_proj,
                settings.sampling.raster_pitch_px,
                loop_u,
            ],
            f1: [if has_meaningful_alpha { 1.0 } else { 0.0 }, policy_u, 0.0, 0.0],
        };

        let mut pods = Vec::with_capacity(MAX_INTERACTIVE_CARRIERS);
        let mut luts = vec![0.0f32; MAX_INTERACTIVE_CARRIERS * 256];
        for (i, c) in visible_carriers.iter().enumerate() {
            let (lu, phi0) = effective_loop_u_and_phase(c, settings.loop_frames, ctx);
            let osc = if c.emission_osc_amp > 1e-5 {
                (TAU * lu).cos() * c.emission_osc_amp
            } else {
                0.0
            };
            let gain_eff = (c.emission_gain + osc).max(0.0);
            let col_lo = srgb_triplet_to_linear(c.color_srgb);
            let col_hi = srgb_triplet_to_linear(c.color_hi_srgb);
            let has_curve = !c.tonal_curve.is_identity();
            if has_curve {
                let baked = c.tonal_curve.bake_lut_256();
                luts[i * 256..(i + 1) * 256].copy_from_slice(&baked);
            }
            let flags = u32::from(c.use_guide_gradient)
                | (u32::from(c.alpha_override) << 1)
                | (u32::from(has_curve) << 2)
                | (u32::from(c.loop_noise_periodic) << 3);
            pods.push(GpuCarrierPod {
                u0: [
                    c.geometry.as_u32(),
                    c.waveform.as_u32(),
                    c.mod_mode.as_u32(),
                    c.blend_op.as_u32(),
                ],
                u1: [(c.seed & 0xFFFF_FFFF) as u32, flags, 0, 0],
                f0: [
                    c.period_px,
                    c.period_y_px,
                    c.angle_deg.to_radians(),
                    c.cross_angle_deg.to_radians(),
                ],
                f1: [c.origin_x * pw, c.origin_y * ph, phi0, c.duty_cycle],
                f2: [c.line_width_px, c.softness_px, c.amplitude, c.offset],
                f3: [c.tangent_pitch_px, c.tangent_duty, c.mod_depth_turns, c.fm_deviation],
                f4: [c.decision_cell_px, c.jitter_px, c.noise_scale_px, c.noise_strength],
                f5: [c.dropout, c.tonal_low, c.tonal_high, c.tonal_feather],
                f6: [c.tonal_weight_floor, gain_eff, col_lo[0], col_lo[1]],
                f7: [col_lo[2], col_hi[0], col_hi[1], col_hi[2]],
            });
        }

        let mut ga_packed = Vec::with_capacity(pixels * 2);
        for i in 0..pixels {
            ga_packed.push(guide[i]);
            ga_packed.push(alpha[i]);
        }
        let out_bytes = (pixels * 16) as u64;
        if out_bytes > shared.limits.max_storage_buffer_binding_size as u64 {
            return None;
        }

        let car_bytes = bytemuck::cast_slice(&pods);
        let ga_bytes = bytemuck::cast_slice(&ga_packed);
        let lut_bytes = bytemuck::cast_slice(&luts);
        let frame = cache.frame_buffers.get_or_insert_with(|| ModStudioFrameBuffers {
            uniform: shared.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mod_studio_uni"),
                size: std::mem::size_of::<StudioGpuUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            carriers: shared.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mod_studio_car"),
                size: (std::mem::size_of::<GpuCarrierPod>() * MAX_INTERACTIVE_CARRIERS) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            guide_alpha: shared.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mod_studio_ga"),
                size: ga_bytes.len() as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            luts: shared.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mod_studio_luts"),
                size: lut_bytes.len() as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            output: shared.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mod_studio_out"),
                size: out_bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            staging: shared.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mod_studio_stage"),
                size: out_bytes,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
        });
        // Frame-sized GPU buffers are retained and grow only when a larger render arrives.
        let ensure_size = |buffer: &mut wgpu::Buffer, label: &'static str, size: u64, usage| {
            if buffer.size() < size {
                *buffer = shared.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size,
                    usage,
                    mapped_at_creation: false,
                });
            }
        };
        ensure_size(&mut frame.guide_alpha, "mod_studio_ga", ga_bytes.len() as u64, wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST);
        ensure_size(&mut frame.output, "mod_studio_out", out_bytes, wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
        ensure_size(&mut frame.staging, "mod_studio_stage", out_bytes, wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
        shared.queue.write_buffer(&frame.uniform, 0, bytemuck::bytes_of(&uni));
        shared.queue.write_buffer(&frame.carriers, 0, car_bytes);
        shared.queue.write_buffer(&frame.guide_alpha, 0, ga_bytes);
        shared.queue.write_buffer(&frame.luts, 0, lut_bytes);

        let bg = shared.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mod_studio_bg"),
            layout: &cache.bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: frame.uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: frame.carriers.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: frame.guide_alpha.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: cache.blue_noise_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: frame.luts.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: frame.output.as_entire_binding() },
            ],
        });

        let mut enc = shared.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("mod_studio_enc"),
        });
        {
            let mut cpass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
            cpass.set_pipeline(&cache.pipeline);
            cpass.set_bind_group(0, &bg, &[]);
            cpass.dispatch_workgroups((out_w + 15) / 16, (out_h + 15) / 16, 1);
        }
        enc.copy_buffer_to_buffer(&frame.output, 0, &frame.staging, 0, out_bytes);
        shared.queue.submit(Some(enc.finish()));

        let slice = frame.staging.slice(..out_bytes);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        shared.device.poll(wgpu::Maintain::Wait);
        rx.recv().ok()?.ok()?;

        let raw = slice.get_mapped_range();
        let floats: &[f32] = bytemuck::cast_slice(&raw);
        let mut emission = Vec::with_capacity(pixels);
        let mut cov = Vec::with_capacity(pixels);
        for ch in floats.chunks_exact(4) {
            emission.push([
                finite_guard(ch[0], 0.0).max(0.0),
                finite_guard(ch[1], 0.0).max(0.0),
                finite_guard(ch[2], 0.0).max(0.0),
            ]);
            cov.push(finite_guard(ch[3], 0.0).clamp(0.0, 1.0));
        }
        drop(raw);
        frame.staging.unmap();
        Some((emission, cov))
    }));
    res.ok().flatten()
}

// ===========================================================================
// 8. Core CPU Rayon Multi-Carrier Engine + All 13 Diagnostics
// ===========================================================================

struct CarrierEvalBuffers {
    coverage: Vec<f32>,
    waveform: Vec<f32>,
    phase: Vec<f32>,
    local_freq: Vec<f32>,
    threshold: Vec<f32>,
    density: Vec<f32>,
    dropout_mask: Vec<f32>,
    route_contrib: Vec<f32>,
    max_nyquist: f32,
}

fn evaluate_single_carrier_cpu(
    c: &CarrierSpec,
    guide: &[f32],
    edges: &[f32],
    out_w: u32,
    out_h: u32,
    proj_w: u32,
    proj_h: u32,
    settings: &ModulationStudioSettings,
    ctx: &RenderContext,
    upstream: Option<&CarrierEvalBuffers>,
    want_full_diag: bool,
) -> CarrierEvalBuffers {
    let wi = out_w.max(1) as usize;
    let hi = out_h.max(1) as usize;
    let n = wi * hi;
    let pw = proj_w.max(1) as f32;
    let ph = proj_h.max(1) as f32;
    let ox = c.origin_x * pw;
    let oy = c.origin_y * ph;
    let px_to_proj = ((pw / wi as f32) + (ph / hi as f32)) * 0.5;
    let aa = 0.75 * px_to_proj + c.softness_px;
    let exp_mode = settings.sampling.experimental_mode;
    let phase_snap = settings.sampling.experimental_phase_snap;
    let raster_pitch = settings.sampling.raster_pitch_px;
    let seed32 = (c.seed & 0xFFFF_FFFF) as u32;
    let (loop_u, phi0) = effective_loop_u_and_phase(c, settings.loop_frames, ctx);

    // Precompute True Integrated FM rotated-domain prefix-sum if needed (`CC-T23`)
    let fm_primary = if c.mod_mode == CarrierModMode::TrueFm
        && matches!(
            c.geometry,
            CarrierGeometry::Lines
                | CarrierGeometry::DottedLines
                | CarrierGeometry::DiamondLattice
                | CarrierGeometry::CrossedLines
        ) {
        Some(TrueFmField::build(
            guide,
            out_w,
            out_h,
            proj_w,
            proj_h,
            c.angle_deg,
            c.origin_x,
            c.origin_y,
            c.period_px,
            c.fm_deviation,
        ))
    } else {
        None
    };
    let fm_secondary = if c.mod_mode == CarrierModMode::TrueFm
        && matches!(
            c.geometry,
            CarrierGeometry::DiamondLattice | CarrierGeometry::CrossedLines
        ) {
        Some(TrueFmField::build(
            guide,
            out_w,
            out_h,
            proj_w,
            proj_h,
            c.cross_angle_deg,
            c.origin_x,
            c.origin_y,
            c.period_y_px,
            c.fm_deviation,
        ))
    } else {
        None
    };

    let curve_lut = if !c.tonal_curve.is_identity() {
        Some(c.tonal_curve.bake_lut_256())
    } else {
        None
    };

    let port_code: u8 = match c.source_carrier_port.trim().to_ascii_lowercase().as_str() {
        "coverage" | "cov" => 1,
        "phase" => 2,
        "density" => 3,
        "dropout" => 4,
        "luma" | "guide" => 5,
        "edge" | "edges" => 6,
        _ => 0, // waveform
    };
    let target_code: u8 = match c.source_carrier_target.trim().to_ascii_lowercase().as_str() {
        "duty" | "width" => 1,
        "amplitude" | "amp" => 2,
        "dropout" => 3,
        "orientation" | "angle" => 4,
        "coverage_mul" | "mask" => 5,
        "warp" => 6,
        _ => 0, // phase
    };
    let has_route = upstream.is_some()
        || (c.source_carrier_strength.abs() > 1e-6 && matches!(port_code, 5 | 6));

    let period = c.period_px.max(1.0);
    let period_y = c.period_y_px.max(1.0);
    let base_angle_rad = c.angle_deg.to_radians();
    let base_cross_rad = c.cross_angle_deg.to_radians();
    let drift_x = if c.loop_noise_periodic { (TAU * loop_u).cos() * 1.35 } else { 0.0 };
    let drift_y = if c.loop_noise_periodic { (TAU * loop_u).sin() * 1.35 } else { 0.0 };
    let bn_ox = (seed32 & 63) as i32;
    let bn_oy = ((seed32 >> 6) & 63) as i32;
    let drop_ox = ((seed32 >> 12) & 63) as i32 + 17;
    let drop_oy = ((seed32 >> 18) & 63) as i32 + 31;

    struct PixelOut {
        cov: f32,
        wf: f32,
        phi: f32,
        nyq: f32,
        thresh: f32,
        dens: f32,
        drop: f32,
        route_val: f32,
    }

    let eval_pixel = |x: usize, y: usize| -> PixelOut {
        let idx = y * wi + x;
        let g = guide[idx].clamp(0.0, 1.0);
        let (mut px, mut py) = settings
            .sampling
            .pixel_to_project_coord(x as u32, y as u32, out_w, out_h, proj_w, proj_h);
        if exp_mode && raster_pitch > 1.001 {
            px = (px / raster_pitch).floor() * raster_pitch;
            py = (py / raster_pitch).floor() * raster_pitch;
        }

        let route_val = if has_route {
            let raw = match port_code {
                1 => upstream.map(|u| u.coverage[idx]).unwrap_or(0.0),
                2 => upstream.and_then(|u| u.phase.get(idx).copied()).unwrap_or(0.0),
                3 => upstream
                    .and_then(|u| u.density.get(idx).copied().or_else(|| u.coverage.get(idx).copied()))
                    .unwrap_or(0.0),
                4 => upstream.and_then(|u| u.dropout_mask.get(idx).copied()).unwrap_or(1.0),
                5 => g,
                6 => edges[idx],
                _ => upstream
                    .and_then(|u| u.waveform.get(idx).copied())
                    .or_else(|| upstream.map(|u| u.coverage[idx] * 2.0 - 1.0))
                    .unwrap_or(0.0),
            };
            raw * c.source_carrier_strength
        } else {
            0.0
        };

        let mut ang = base_angle_rad;
        let mut cang = base_cross_rad;
        let mut phase_route = 0.0f32;
        let mut eff_width = c.line_width_px;
        let mut eff_amp = c.amplitude;
        let mut eff_dropout = c.dropout;
        let mut cov_mul = 1.0f32;
        if has_route {
            match target_code {
                0 => phase_route = route_val,
                1 => eff_width = (eff_width * (1.0 + route_val)).clamp(0.1, period),
                2 => eff_amp = (eff_amp * (1.0 + route_val)).max(0.0),
                3 => eff_dropout = (eff_dropout + route_val).clamp(0.0, 1.0),
                4 => {
                    let d_rad = (route_val * 45.0).to_radians();
                    ang += d_rad;
                    cang += d_rad;
                }
                5 => cov_mul = route_val.clamp(0.0, 1.0),
                6 => {
                    let nx = -ang.sin();
                    let ny = ang.cos();
                    px += nx * route_val * period;
                    py += ny * route_val * period;
                }
                _ => {}
            }
        }

        let rx = px - ox;
        let ry = py - oy;
        let jitter = if c.jitter_px > 1e-5 {
            studio_smooth_noise_2d(
                px / c.noise_scale_px.max(0.5),
                py / c.noise_scale_px.max(0.5),
                seed32 ^ 0xA3C5_9AC3,
            ) * c.jitter_px
        } else {
            0.0
        };

        if c.mod_mode == CarrierModMode::AmpMod {
            eff_amp *= (1.0 + c.mod_depth_turns * g).max(0.0);
        } else if c.mod_mode == CarrierModMode::Pwm {
            eff_width = (eff_width * (0.25 + 1.5 * g * c.mod_depth_turns.abs().max(0.5)))
                .clamp(0.1, period * 0.98);
        }

        let mut out_phi = 0.0f32;
        let mut out_freq = 1.0 / period;
        let out_wf: f32;
        let mut out_thresh = 0.5f32;
        let out_dens: f32;
        let mut out_drop = 1.0f32;
        let mut cov: f32;

        match c.geometry {
            CarrierGeometry::SolidFill => {
                cov = 1.0;
                out_wf = 1.0;
                out_dens = 1.0;
                out_freq = 0.0;
            }
            CarrierGeometry::StochasticGranular => {
                let cell = c.decision_cell_px.max(0.5);
                let cell_x = (px / cell).floor() as i32;
                let cell_y = (py / cell).floor() as i32;
                let ccx = (cell_x as f32 + 0.5) * cell;
                let ccy = (cell_y as f32 + 0.5) * cell;
                let sx = ((ccx * (wi as f32 / pw)).floor() as i32).clamp(0, wi as i32 - 1) as usize;
                let sy = ((ccy * (hi as f32 / ph)).floor() as i32).clamp(0, hi as i32 - 1) as usize;
                let g_cell = guide[sy * wi + sx].clamp(0.0, 1.0);
                let base_p = if let Some(ref lut) = curve_lut {
                    ResponseCurve::sample_lut_256(lut, g_cell)
                } else {
                    g_cell
                };
                let corr = studio_smooth_noise_2d(
                    ccx / c.noise_scale_px.max(0.5) + drift_x,
                    ccy / c.noise_scale_px.max(0.5) + drift_y,
                    seed32 ^ 0x9E37_79B9,
                );
                let p_eff = (base_p * eff_amp + c.offset + corr * c.noise_strength).clamp(0.0, 1.0);
                let bn = dither_factor_blue_noise_64(cell_x.wrapping_add(bn_ox), cell_y.wrapping_add(bn_oy));
                out_dens = p_eff;
                out_thresh = bn;
                cov = if p_eff > bn { 1.0 } else { 0.0 };
                if eff_dropout > 1e-4 {
                    let dn = dither_factor_blue_noise_64(
                        cell_x.wrapping_add(drop_ox),
                        cell_y.wrapping_add(drop_oy),
                    );
                    if dn < eff_dropout {
                        cov = 0.0;
                        out_drop = 0.0;
                    }
                }
                out_wf = cov * 2.0 - 1.0;
                out_phi = bn;
                out_freq = 0.5 / cell;
            }
            CarrierGeometry::Lines | CarrierGeometry::DottedLines => {
                let tx = ang.cos();
                let ty = ang.sin();
                let nx = -ty;
                let ny = tx;
                let sn = rx * nx + ry * ny + jitter;
                let st = rx * tx + ry * ty;
                let mut phi = if let Some(ref fm) = fm_primary {
                    out_freq = (1.0 / period) * (1.0 + c.fm_deviation * g).max(0.05);
                    fm.sample_phase(px + nx * jitter, py + ny * jitter) + phi0 + phase_route
                } else {
                    let mut p = sn / period + phi0 + phase_route;
                    match c.mod_mode {
                        CarrierModMode::PhaseMod => {
                            p += c.mod_depth_turns * g;
                        }
                        CarrierModMode::CoordWarp => {
                            p = (sn / period) * (1.0 + c.fm_deviation * g) + phi0 + phase_route;
                            out_freq = ((1.0 + c.fm_deviation * g).abs() / period).max(1e-4);
                        }
                        _ => {}
                    }
                    p
                };
                if exp_mode && phase_snap > 0 {
                    let stp = phase_snap as f32;
                    phi = (phi * stp).round() / stp;
                }
                out_phi = fract_pos(phi);
                out_wf = eval_signed_waveform(phi, c.waveform, c.duty_cycle);
                cov = eval_physical_line_coverage(phi, period, eff_width, aa, c.waveform, exp_mode);
                if c.geometry == CarrierGeometry::DottedLines {
                    let tp = c.tangent_pitch_px.max(1.0);
                    let phi_t = st / tp;
                    let d_t = (fract_pos(phi_t + 0.5) - 0.5).abs() * tp;
                    let half_dot = 0.5 * tp * c.tangent_duty.clamp(0.02, 1.0);
                    let gate_t = if exp_mode {
                        if d_t <= half_dot { 1.0 } else { 0.0 }
                    } else {
                        1.0 - smoothstep((half_dot - aa).max(0.0), half_dot + aa.max(1e-4), d_t)
                    };
                    cov *= gate_t;
                }
                out_dens = cov;
            }
            CarrierGeometry::DiamondLattice | CarrierGeometry::CrossedLines => {
                let nx1 = -ang.sin();
                let ny1 = ang.cos();
                let nx2 = -cang.sin();
                let ny2 = cang.cos();
                let s1 = rx * nx1 + ry * ny1 + jitter;
                let s2 = rx * nx2 + ry * ny2 - jitter;
                let mut phi1 = if let Some(ref fm) = fm_primary {
                    out_freq = (1.0 / period) * (1.0 + c.fm_deviation * g).max(0.05);
                    fm.sample_phase(px + nx1 * jitter, py + ny1 * jitter) + phi0 + phase_route
                } else if c.mod_mode == CarrierModMode::CoordWarp {
                    (s1 / period) * (1.0 + c.fm_deviation * g) + phi0 + phase_route
                } else if c.mod_mode == CarrierModMode::PhaseMod {
                    s1 / period + phi0 + c.mod_depth_turns * g + phase_route
                } else {
                    s1 / period + phi0 + phase_route
                };
                let mut phi2 = if let Some(ref fm) = fm_secondary {
                    fm.sample_phase(px - nx2 * jitter, py - ny2 * jitter) - phi0 - phase_route * 0.5
                } else if c.mod_mode == CarrierModMode::CoordWarp {
                    (s2 / period_y) * (1.0 + c.fm_deviation * g) - phi0 - phase_route * 0.5
                } else if c.mod_mode == CarrierModMode::PhaseMod {
                    s2 / period_y - phi0 + c.mod_depth_turns * g * 0.75 - phase_route * 0.5
                } else {
                    s2 / period_y - phi0 - phase_route * 0.5
                };
                if exp_mode && phase_snap > 0 {
                    let stp = phase_snap as f32;
                    phi1 = (phi1 * stp).round() / stp;
                    phi2 = (phi2 * stp).round() / stp;
                }
                let c1 = eval_physical_line_coverage(phi1, period, eff_width, aa, c.waveform, exp_mode);
                let c2 = eval_physical_line_coverage(phi2, period_y, eff_width, aa, c.waveform, exp_mode);
                cov = if c.geometry == CarrierGeometry::DiamondLattice && c.blend_op == CarrierBlendOp::Multiply {
                    c1 * c2
                } else {
                    c1.max(c2)
                };
                out_phi = fract_pos(0.5 * (phi1 + phi2));
                out_wf = 0.5
                    * (eval_signed_waveform(phi1, c.waveform, c.duty_cycle)
                        + eval_signed_waveform(phi2, c.waveform, c.duty_cycle));
                out_dens = cov;
            }
            CarrierGeometry::Rings | CarrierGeometry::Spiral => {
                let r = rx.hypot(ry) + jitter;
                let mut phi = r / period + phi0 + phase_route;
                if c.geometry == CarrierGeometry::Spiral {
                    let arms = period_y.round().max(1.0);
                    phi += (ry.atan2(rx) / TAU) * arms;
                }
                match c.mod_mode {
                    CarrierModMode::PhaseMod => phi += c.mod_depth_turns * g,
                    CarrierModMode::CoordWarp => {
                        phi = (r / period) * (1.0 + c.fm_deviation * g) + phi0 + phase_route;
                    }
                    CarrierModMode::TrueFm => {
                        phi = (r / period) * (1.0 + 0.5 * c.fm_deviation * g) + phi0 + phase_route;
                    }
                    _ => {}
                }
                if exp_mode && phase_snap > 0 {
                    let stp = phase_snap as f32;
                    phi = (phi * stp).round() / stp;
                }
                out_phi = fract_pos(phi);
                out_wf = eval_signed_waveform(phi, c.waveform, c.duty_cycle);
                cov = eval_physical_line_coverage(phi, period, eff_width, aa, c.waveform, exp_mode);
                out_dens = cov;
            }
            CarrierGeometry::HexGrid => {
                let ca = ang.cos();
                let sa_r = ang.sin();
                let ux = rx * ca - ry * sa_r + jitter + phi0 * period;
                let uy = rx * sa_r + ry * ca;
                let d_edge = hex_border_distance_px(ux, uy, period);
                let hw = 0.5 * eff_width.max(0.05);
                cov = if exp_mode {
                    if d_edge <= hw { 1.0 } else { 0.0 }
                } else {
                    1.0 - smoothstep((hw - aa).max(0.0), hw + aa.max(1e-4), d_edge)
                };
                out_phi = fract_pos(d_edge / period);
                out_wf = cov * 2.0 - 1.0;
                out_dens = cov;
            }
            CarrierGeometry::Truchet => {
                let ca = ang.cos();
                let sa_r = ang.sin();
                let ux = rx * ca - ry * sa_r + jitter + phi0 * period;
                let uy = rx * sa_r + ry * ca;
                let d_arc = truchet_arc_distance_px(ux, uy, period, seed32);
                let hw = 0.5 * eff_width.max(0.05);
                cov = if exp_mode {
                    if d_arc <= hw { 1.0 } else { 0.0 }
                } else {
                    1.0 - smoothstep((hw - aa).max(0.0), hw + aa.max(1e-4), d_arc)
                };
                out_phi = fract_pos(d_arc / period);
                out_wf = cov * 2.0 - 1.0;
                out_dens = cov;
            }
        }

        if c.geometry != CarrierGeometry::StochasticGranular {
            cov = ((cov * eff_amp + c.offset) * cov_mul).clamp(0.0, 1.0);
            if eff_dropout > 1e-4 && cov > 0.0 {
                let cell = c.decision_cell_px.max(1.0);
                let cx = (px / cell).floor() as i32;
                let cy = (py / cell).floor() as i32;
                let dn = dither_factor_blue_noise_64(cx.wrapping_add(bn_ox), cy.wrapping_add(bn_oy));
                if dn < eff_dropout {
                    cov = 0.0;
                    out_drop = 0.0;
                }
            }
        } else {
            cov = (cov * cov_mul).clamp(0.0, 1.0);
        }

        PixelOut {
            cov,
            wf: out_wf,
            phi: out_phi,
            nyq: (out_freq * px_to_proj) / 0.5,
            thresh: out_thresh,
            dens: out_dens,
            drop: out_drop,
            route_val,
        }
    };

    let mut coverage = vec![0.0f32; n];
    if !want_full_diag {
        let max_nyquist = coverage
            .par_chunks_exact_mut(wi)
            .enumerate()
            .map(|(y, cov_row)| {
                let mut rmax = 0.0f32;
                for (x, dst) in cov_row.iter_mut().enumerate() {
                    let p = eval_pixel(x, y);
                    *dst = p.cov;
                    if p.nyq > rmax {
                        rmax = p.nyq;
                    }
                }
                rmax
            })
            .reduce(|| 0.0f32, f32::max);
        return CarrierEvalBuffers {
            coverage,
            waveform: Vec::new(),
            phase: Vec::new(),
            local_freq: Vec::new(),
            threshold: Vec::new(),
            density: Vec::new(),
            dropout_mask: Vec::new(),
            route_contrib: Vec::new(),
            max_nyquist,
        };
    }

    let mut waveform = vec![0.0f32; n];
    let mut phase = vec![0.0f32; n];
    let mut local_freq = vec![0.0f32; n];
    let mut threshold = vec![0.0f32; n];
    let mut density = vec![0.0f32; n];
    let mut dropout_mask = vec![1.0f32; n];
    let mut route_contrib = vec![0.0f32; n];

    let max_nyquist = coverage
        .par_chunks_exact_mut(wi)
        .zip(waveform.par_chunks_exact_mut(wi))
        .zip(phase.par_chunks_exact_mut(wi))
        .zip(local_freq.par_chunks_exact_mut(wi))
        .zip(threshold.par_chunks_exact_mut(wi))
        .zip(density.par_chunks_exact_mut(wi))
        .zip(dropout_mask.par_chunks_exact_mut(wi))
        .zip(route_contrib.par_chunks_exact_mut(wi))
        .enumerate()
        .map(
            |(y, (((((((cov_r, wf_r), ph_r), fq_r), th_r), dn_r), dr_r), rt_r))| {
                let mut rmax = 0.0f32;
                for x in 0..wi {
                    let p = eval_pixel(x, y);
                    cov_r[x] = p.cov;
                    wf_r[x] = p.wf;
                    ph_r[x] = p.phi;
                    fq_r[x] = p.nyq;
                    th_r[x] = p.thresh;
                    dn_r[x] = p.dens;
                    dr_r[x] = p.drop;
                    rt_r[x] = p.route_val;
                    if p.nyq > rmax {
                        rmax = p.nyq;
                    }
                }
                rmax
            },
        )
        .reduce(|| 0.0f32, f32::max);

    CarrierEvalBuffers {
        coverage,
        waveform,
        phase,
        local_freq,
        threshold,
        density,
        dropout_mask,
        route_contrib,
        max_nyquist,
    }
}

/// Core linear HDR renderer returning `(hdr_rgb_after_glare, alpha_0_1, telemetry)`.
/// Linear HDR values `> 1.0` are preserved intact without premature display tonemapping (`CC-16`).
pub fn render_modulation_studio_hdr_f32(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    settings: &ModulationStudioSettings,
    ctx: &RenderContext,
) -> (Vec<[f32; 3]>, Vec<f32>, StudioRenderTelemetry) {
    let mut cfg = settings.clone();
    cfg.sanitize();
    let wi = w.max(1) as usize;
    let hi = h.max(1) as usize;
    let n = wi * hi;
    let proj_w = if cfg.project_width > 0 { cfg.project_width } else { w.max(1) };
    let proj_h = if cfg.project_height > 0 { cfg.project_height } else { h.max(1) };
    let proj_scale = ((proj_w as f32 / wi as f32) + (proj_h as f32 / hi as f32)) * 0.5;

    let guide_data = extract_studio_guide(src_rgba, w.max(1), h.max(1), &cfg, proj_scale);

    // Filter enabled / soloed carriers
    let any_solo = cfg.carriers.iter().any(|c| c.enabled && c.solo && !c.internal_only);
    let enabled_carriers: Vec<&CarrierSpec> = cfg.carriers.iter().filter(|c| c.enabled).collect();
    let visible_carriers: Vec<&CarrierSpec> = enabled_carriers
        .iter()
        .copied()
        .filter(|c| !c.internal_only && (!any_solo || c.solo))
        .collect();

    let (emission_hdr, total_cov, backend, max_nyquist, wsum_min, wsum_max, route_evals) =
        if let Some((gpu_em, gpu_cov)) = if cfg.force_cpu {
            None
        } else {
            try_render_modulation_studio_gpu(
                &guide_data.guide,
                &guide_data.alpha,
                guide_data.has_meaningful_alpha,
                w.max(1),
                h.max(1),
                proj_w,
                proj_h,
                &cfg,
                &visible_carriers,
                ctx,
            )
        } {
            let max_nyq = visible_carriers
                .iter()
                .map(|c| (proj_scale / c.period_px.max(1.0)) / 0.5)
                .fold(0.0f32, f32::max);
            let (ws_lo, ws_hi) = if cfg.tonal_mix_mode == TonalMixMode::NormalizedPartition
                || cfg.tonal_mix_mode == TonalMixMode::NormalizedCurves
            {
                (1.0f32, 1.0f32)
            } else {
                (0.0f32, visible_carriers.len() as f32)
            };
            (gpu_em, gpu_cov, "gpu_wgpu".to_string(), max_nyq, ws_lo, ws_hi, 0usize)
        } else {
            let referenced_ids: HashSet<&str> = enabled_carriers
                .iter()
                .filter_map(|c| c.source_carrier_id.as_deref())
                .collect();
            let mut eval_map: HashMap<String, CarrierEvalBuffers> = HashMap::new();
            let mut max_nyq = 0.0f32;
            let mut route_evals = 0usize;

            for c in &enabled_carriers {
                let upstream = c
                    .source_carrier_id
                    .as_deref()
                    .filter(|sid| *sid != c.id)
                    .and_then(|sid| eval_map.get(sid));
                if upstream.is_some()
                    || (c.source_carrier_strength.abs() > 1e-6
                        && matches!(
                            c.source_carrier_port.trim().to_ascii_lowercase().as_str(),
                            "edge" | "edges" | "luma" | "guide"
                        ))
                {
                    route_evals += 1;
                }
                let need_ports = c.internal_only || referenced_ids.contains(c.id.as_str());
                let buf = evaluate_single_carrier_cpu(
                    c,
                    &guide_data.guide,
                    &guide_data.edges,
                    w.max(1),
                    h.max(1),
                    proj_w,
                    proj_h,
                    &cfg,
                    ctx,
                    upstream,
                    need_ports,
                );
                max_nyq = max_nyq.max(buf.max_nyquist);
                eval_map.insert(c.id.clone(), buf);
            }

            let vis_meta: Vec<([f32; 3], [f32; 3], f32, bool, bool, CarrierBlendOp, CarrierGeometry, &Vec<f32>)> =
                visible_carriers
                    .iter()
                    .map(|c| {
                        let (lu, _) = effective_loop_u_and_phase(c, cfg.loop_frames, ctx);
                        let osc = if c.emission_osc_amp > 1e-5 {
                            (TAU * lu).cos() * c.emission_osc_amp
                        } else {
                            0.0
                        };
                        let gain_eff = (c.emission_gain + osc).max(0.0);
                        let buf = &eval_map[&c.id];
                        (
                            srgb_triplet_to_linear(c.color_srgb),
                            srgb_triplet_to_linear(c.color_hi_srgb),
                            gain_eff,
                            c.use_guide_gradient,
                            c.alpha_override,
                            c.blend_op,
                            c.geometry,
                            &buf.coverage,
                        )
                    })
                    .collect();

            let mut emission = vec![[0.0f32; 3]; n];
            let mut total_cov = vec![0.0f32; n];
            let m = visible_carriers.len();
            let mix_mode = cfg.tonal_mix_mode;
            let has_alpha = guide_data.has_meaningful_alpha;

            let (ws_lo, ws_hi) = emission
                .par_chunks_exact_mut(wi)
                .zip(total_cov.par_chunks_exact_mut(wi))
                .enumerate()
                .map(|(y, (em_row, cov_row))| {
                    let mut wbuf = [0.0f32; MAX_OFFLINE_CARRIERS];
                    let mut r_lo = f32::INFINITY;
                    let mut r_hi = f32::NEG_INFINITY;
                    let row_off = y * wi;
                    for x in 0..wi {
                        let idx = row_off + x;
                        let g = guide_data.guide[idx];
                        let sa = guide_data.alpha[idx];
                        compute_tonal_weights(g, &visible_carriers, mix_mode, &mut wbuf[..m]);
                        let wsum: f32 = wbuf[..m].iter().sum();
                        if wsum < r_lo {
                            r_lo = wsum;
                        }
                        if wsum > r_hi {
                            r_hi = wsum;
                        }

                        let mut acc = [0.0f32; 3];
                        let mut cov_acc = 0.0f32;
                        for k in 0..m {
                            let (col_lo, col_hi, gain, use_grad, alpha_ov, bop, geom, cov_vec) = vis_meta[k];
                            let mut wt = wbuf[k];
                            if geom == CarrierGeometry::SolidFill && alpha_ov && has_alpha {
                                wt = wt.max(smoothstep(0.5, 0.9, sa));
                            }
                            let eff_cov = (cov_vec[idx] * wt).clamp(0.0, 1.0);
                            let col = if use_grad {
                                [
                                    col_lo[0] + (col_hi[0] - col_lo[0]) * g,
                                    col_lo[1] + (col_hi[1] - col_lo[1]) * g,
                                    col_lo[2] + (col_hi[2] - col_lo[2]) * g,
                                ]
                            } else {
                                col_lo
                            };
                            let em = [col[0] * eff_cov * gain, col[1] * eff_cov * gain, col[2] * eff_cov * gain];
                            match bop {
                                CarrierBlendOp::Add => {
                                    acc[0] += em[0];
                                    acc[1] += em[1];
                                    acc[2] += em[2];
                                }
                                CarrierBlendOp::Multiply => {
                                    let inv = 1.0 - eff_cov;
                                    acc[0] = acc[0] * inv + acc[0] * em[0];
                                    acc[1] = acc[1] * inv + acc[1] * em[1];
                                    acc[2] = acc[2] * inv + acc[2] * em[2];
                                }
                                CarrierBlendOp::Max => {
                                    acc[0] = acc[0].max(em[0]);
                                    acc[1] = acc[1].max(em[1]);
                                    acc[2] = acc[2].max(em[2]);
                                }
                                CarrierBlendOp::Min => {
                                    if cov_acc > 1e-4 {
                                        acc[0] = acc[0].min(em[0]);
                                        acc[1] = acc[1].min(em[1]);
                                        acc[2] = acc[2].min(em[2]);
                                    } else {
                                        acc = em;
                                    }
                                }
                                CarrierBlendOp::Difference => {
                                    acc[0] = (acc[0] - em[0]).abs();
                                    acc[1] = (acc[1] - em[1]).abs();
                                    acc[2] = (acc[2] - em[2]).abs();
                                }
                                CarrierBlendOp::RingMod => {
                                    acc[0] *= 0.5 + 0.5 * em[0];
                                    acc[1] *= 0.5 + 0.5 * em[1];
                                    acc[2] *= 0.5 + 0.5 * em[2];
                                }
                                CarrierBlendOp::XorBinary => {
                                    let a_on = cov_acc > 0.5;
                                    let b_on = eff_cov > 0.5;
                                    if a_on != b_on {
                                        acc[0] = acc[0].max(em[0]);
                                        acc[1] = acc[1].max(em[1]);
                                        acc[2] = acc[2].max(em[2]);
                                    } else {
                                        acc = [0.0; 3];
                                    }
                                }
                            }
                            cov_acc = (cov_acc + eff_cov).clamp(0.0, 1.0);
                        }
                        em_row[x] = acc;
                        cov_row[x] = cov_acc;
                    }
                    (r_lo, r_hi)
                })
                .reduce(
                    || (f32::INFINITY, f32::NEG_INFINITY),
                    |a, b| (a.0.min(b.0), a.1.max(b.1)),
                );
            (
                emission,
                total_cov,
                "cpu_rayon".to_string(),
                max_nyq,
                if ws_lo.is_finite() { ws_lo } else { 0.0 },
                if ws_hi.is_finite() { ws_hi } else { 0.0 },
                route_evals,
            )
        };

    // Apply multiscale linear HDR glare (`CC-16`, `CC-T30`)
    let psf_scale = cfg.sampling.optics_psf_scale / proj_scale.max(0.1);
    let glare_hdr = apply_studio_glare_hdr(&emission_hdr, w.max(1), h.max(1), &cfg.glare, psf_scale);

    // Compose linear HDR according to `output_mode`
    let bg_lin = srgb_triplet_to_linear(cfg.background_srgb);
    let valid_src = src_rgba.len() >= n * 4;
    let mut final_hdr = vec![[0.0f32; 3]; n];
    let mut final_alpha = vec![1.0f32; n];

    let (peak_hdr, cov_sum) = final_hdr
        .par_iter_mut()
        .zip(final_alpha.par_iter_mut())
        .enumerate()
        .map(|(i, (dst_rgb, dst_a))| {
            let e = emission_hdr[i];
            let gl = glare_hdr[i];
            let cov = total_cov[i];
            let (rgb, a) = match cfg.output_mode {
                StudioOutputMode::FullReplace => (
                    [bg_lin[0] + e[0] + gl[0], bg_lin[1] + e[1] + gl[1], bg_lin[2] + e[2] + gl[2]],
                    1.0,
                ),
                StudioOutputMode::EmissionOnly => {
                    let g_pk = gl[0].max(gl[1]).max(gl[2]);
                    ([e[0] + gl[0], e[1] + gl[1], e[2] + gl[2]], cov.max(g_pk).clamp(0.0, 1.0))
                }
                StudioOutputMode::SourceOverlay => {
                    let src_lin = if valid_src {
                        let o = i * 4;
                        [
                            srgb_u8_to_linear(src_rgba[o]),
                            srgb_u8_to_linear(src_rgba[o + 1]),
                            srgb_u8_to_linear(src_rgba[o + 2]),
                        ]
                    } else {
                        bg_lin
                    };
                    (
                        [src_lin[0] + e[0] + gl[0], src_lin[1] + e[1] + gl[1], src_lin[2] + e[2] + gl[2]],
                        guide_data.alpha[i],
                    )
                }
                StudioOutputMode::MatteOutput => ([cov, cov, cov], cov),
            };
            *dst_rgb = rgb;
            *dst_a = a;
            (rgb[0].max(rgb[1]).max(rgb[2]), cov as f64)
        })
        .reduce(|| (0.0f32, 0.0f64), |a, b| (a.0.max(b.0), a.1 + b.1));

    let telemetry = StudioRenderTelemetry {
        active_carriers: visible_carriers.len(),
        max_carriers_budget: MAX_INTERACTIVE_CARRIERS,
        backend,
        peak_hdr_linear: peak_hdr,
        max_nyquist_ratio: max_nyquist,
        mean_coverage: (cov_sum / n.max(1) as f64) as f32,
        tonal_weight_sum_min: wsum_min,
        tonal_weight_sum_max: wsum_max,
        guide_min: guide_data.guide_min,
        guide_max: guide_data.guide_max,
        route_evaluations: route_evals,
    };
    (final_hdr, final_alpha, telemetry)
}

/// Full sRGB RGBA8 renderer supporting all 13 `StudioDiagnosticPort` views, all 4 `StudioOutputMode`s,
/// hue-preserving HDR highlight shoulder tonemapping, and deterministic stateless rendering.
pub fn render_modulation_studio_rgba(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    settings: &ModulationStudioSettings,
    ctx: &RenderContext,
) -> (Vec<u8>, StudioRenderTelemetry) {
    let mut cfg = settings.clone();
    cfg.sanitize();
    let wi = w.max(1) as usize;
    let hi = h.max(1) as usize;
    let n = wi * hi;

    if cfg.diagnostic == StudioDiagnosticPort::Final {
        let (hdr, alpha, telemetry) = render_modulation_studio_hdr_f32(src_rgba, w, h, &cfg, ctx);
        let mut rgba = vec![0u8; n * 4];
        let is_matte = cfg.output_mode == StudioOutputMode::MatteOutput;
        rgba.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
            if is_matte {
                let v = (hdr[i][0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                px[0] = v;
                px[1] = v;
                px[2] = v;
                px[3] = v;
            } else {
                let tm = tonemap_studio_hdr(hdr[i], cfg.glare.exposure, cfg.glare.preserve_hue);
                px[0] = linear_to_srgb_u8(tm[0]);
                px[1] = linear_to_srgb_u8(tm[1]);
                px[2] = linear_to_srgb_u8(tm[2]);
                px[3] = (alpha[i].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        });
        return (rgba, telemetry);
    }

    // Diagnostic visualization path (read-only, never mutates final state!)
    let proj_w = if cfg.project_width > 0 { cfg.project_width } else { w.max(1) };
    let proj_h = if cfg.project_height > 0 { cfg.project_height } else { h.max(1) };
    let proj_scale = ((proj_w as f32 / wi as f32) + (proj_h as f32 / hi as f32)) * 0.5;
    let guide_data = extract_studio_guide(src_rgba, w.max(1), h.max(1), &cfg, proj_scale);

    let enabled_carriers: Vec<&CarrierSpec> = cfg.carriers.iter().filter(|c| c.enabled).collect();
    let visible_carriers: Vec<&CarrierSpec> = enabled_carriers
        .iter()
        .copied()
        .filter(|c| !c.internal_only)
        .collect();

    let mut eval_map: HashMap<String, CarrierEvalBuffers> = HashMap::new();
    let mut max_nyq = 0.0f32;
    let mut route_evals = 0usize;
    for c in &enabled_carriers {
        let upstream = c
            .source_carrier_id
            .as_deref()
            .filter(|sid| *sid != c.id)
            .and_then(|sid| eval_map.get(sid));
        if upstream.is_some() {
            route_evals += 1;
        }
        let buf = evaluate_single_carrier_cpu(
            c,
            &guide_data.guide,
            &guide_data.edges,
            w.max(1),
            h.max(1),
            proj_w,
            proj_h,
            &cfg,
            ctx,
            upstream,
            true,
        );
        max_nyq = max_nyq.max(buf.max_nyquist);
        eval_map.insert(c.id.clone(), buf);
    }

    // Select inspected carrier for single-carrier diagnostics
    let inspect_id = cfg
        .diagnostic_carrier_id
        .as_deref()
        .filter(|id| eval_map.contains_key(*id))
        .or_else(|| {
            if cfg.diagnostic == StudioDiagnosticPort::RouteContrib {
                enabled_carriers
                    .iter()
                    .find(|c| c.source_carrier_id.is_some())
                    .map(|c| c.id.as_str())
            } else if matches!(cfg.diagnostic, StudioDiagnosticPort::Threshold | StudioDiagnosticPort::Dropout) {
                enabled_carriers
                    .iter()
                    .find(|c| c.geometry == CarrierGeometry::StochasticGranular)
                    .map(|c| c.id.as_str())
            } else {
                None
            }
        })
        .or_else(|| visible_carriers.first().map(|c| c.id.as_str()))
        .or_else(|| enabled_carriers.first().map(|c| c.id.as_str()));

    let mut rgba = vec![0u8; n * 4];
    match cfg.diagnostic {
        StudioDiagnosticPort::RawGuide => {
            rgba.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let v = (guide_data.guide[i].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                px.copy_from_slice(&[v, v, v, 255]);
            });
        }
        StudioDiagnosticPort::Phase => {
            if let Some(buf) = inspect_id.and_then(|id| eval_map.get(id)) {
                rgba.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                    let ph = buf.phase[i].clamp(0.0, 1.0);
                    let [r, g, b] = hsl_to_rgb(ph, 0.85, 0.52);
                    px[0] = (r * 255.0 + 0.5) as u8;
                    px[1] = (g * 255.0 + 0.5) as u8;
                    px[2] = (b * 255.0 + 0.5) as u8;
                    px[3] = 255;
                });
            }
        }
        StudioDiagnosticPort::LocalFreq => {
            if let Some(buf) = inspect_id.and_then(|id| eval_map.get(id)) {
                rgba.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                    let nyq = buf.local_freq[i].clamp(0.0, 1.5);
                    let (r, g, b) = if nyq > 0.90 {
                        (1.0, 0.18, 0.25) // Nyquist overload alert crimson
                    } else {
                        let t = (nyq / 0.90).clamp(0.0, 1.0);
                        (t * t, (t * 1.4).min(1.0) * (1.0 - 0.3 * t), (1.0 - t).max(0.15))
                    };
                    px[0] = (r * 255.0 + 0.5) as u8;
                    px[1] = (g * 255.0 + 0.5) as u8;
                    px[2] = (b * 255.0 + 0.5) as u8;
                    px[3] = 255;
                });
            }
        }
        StudioDiagnosticPort::Waveform => {
            if let Some(buf) = inspect_id.and_then(|id| eval_map.get(id)) {
                rgba.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                    let wv = buf.waveform[i].clamp(-1.0, 1.0);
                    let pos = wv.max(0.0);
                    let neg = (-wv).max(0.0);
                    px[0] = ((0.10 + 0.90 * pos) * 255.0) as u8;
                    px[1] = ((0.10 + 0.65 * pos + 0.25 * neg) * 255.0) as u8;
                    px[2] = ((0.12 + 0.88 * neg) * 255.0) as u8;
                    px[3] = 255;
                });
            }
        }
        StudioDiagnosticPort::Coverage => {
            if let Some(buf) = inspect_id.and_then(|id| eval_map.get(id)) {
                rgba.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                    let v = (buf.coverage[i].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    px.copy_from_slice(&[v, v, v, 255]);
                });
            }
        }
        StudioDiagnosticPort::Threshold => {
            if let Some(buf) = inspect_id.and_then(|id| eval_map.get(id)) {
                rgba.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                    let v = (buf.threshold[i].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    px.copy_from_slice(&[v, v, v, 255]);
                });
            }
        }
        StudioDiagnosticPort::Density => {
            if let Some(buf) = inspect_id.and_then(|id| eval_map.get(id)) {
                rgba.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                    let v = (buf.density[i].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    px.copy_from_slice(&[v, (v as f32 * 0.82) as u8, (v as f32 * 0.68) as u8, 255]);
                });
            }
        }
        StudioDiagnosticPort::Dropout => {
            if let Some(buf) = inspect_id.and_then(|id| eval_map.get(id)) {
                rgba.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                    let keep = buf.dropout_mask[i] > 0.5;
                    if keep {
                        px.copy_from_slice(&[42, 212, 165, 255]);
                    } else {
                        px.copy_from_slice(&[228, 56, 84, 255]);
                    }
                });
            }
        }
        StudioDiagnosticPort::BandWeights => {
            let m = visible_carriers.len();
            rgba.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let mut wb = [0.0f32; MAX_OFFLINE_CARRIERS];
                compute_tonal_weights(guide_data.guide[i], &visible_carriers, cfg.tonal_mix_mode, &mut wb[..m]);
                let r = wb.first().copied().unwrap_or(0.0);
                let g = wb.get(1).copied().unwrap_or(0.0) + wb.get(2).copied().unwrap_or(0.0);
                let b = wb.iter().skip(3).copied().sum::<f32>();
                px[0] = (r.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                px[1] = (g.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                px[2] = (b.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                px[3] = 255;
            });
        }
        StudioDiagnosticPort::Emission | StudioDiagnosticPort::Glare => {
            // Render pure emission vs pure glare halo
            let mut em_cfg = cfg.clone();
            em_cfg.diagnostic = StudioDiagnosticPort::Final;
            em_cfg.output_mode = StudioOutputMode::EmissionOnly;
            em_cfg.glare.enabled = false;
            let (em_hdr, _, _) = render_modulation_studio_hdr_f32(src_rgba, w, h, &em_cfg, ctx);
            let show_hdr = if cfg.diagnostic == StudioDiagnosticPort::Glare {
                let psf_scale = cfg.sampling.optics_psf_scale / proj_scale.max(0.1);
                apply_studio_glare_hdr(&em_hdr, w.max(1), h.max(1), &cfg.glare, psf_scale)
            } else {
                em_hdr
            };
            rgba.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let tm = tonemap_studio_hdr(show_hdr[i], cfg.glare.exposure, cfg.glare.preserve_hue);
                px[0] = linear_to_srgb_u8(tm[0]);
                px[1] = linear_to_srgb_u8(tm[1]);
                px[2] = linear_to_srgb_u8(tm[2]);
                px[3] = 255;
            });
        }
        StudioDiagnosticPort::RouteContrib => {
            if let Some(buf) = inspect_id.and_then(|id| eval_map.get(id)) {
                rgba.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                    let rv = buf.route_contrib[i].clamp(-1.0, 1.0);
                    let pos = rv.max(0.0);
                    let neg = (-rv).max(0.0);
                    px[0] = ((0.08 + 0.92 * pos) * 255.0) as u8;
                    px[1] = ((0.08 + 0.45 * pos + 0.80 * neg) * 255.0) as u8;
                    px[2] = ((0.10 + 0.72 * pos + 0.90 * neg) * 255.0) as u8;
                    px[3] = 255;
                });
            }
        }
        StudioDiagnosticPort::Final => {}
    }

    let telemetry = StudioRenderTelemetry {
        active_carriers: visible_carriers.len(),
        max_carriers_budget: MAX_INTERACTIVE_CARRIERS,
        backend: "cpu_rayon".into(),
        peak_hdr_linear: 1.0,
        max_nyquist_ratio: max_nyq,
        mean_coverage: 0.0,
        tonal_weight_sum_min: 1.0,
        tonal_weight_sum_max: 1.0,
        guide_min: guide_data.guide_min,
        guide_max: guide_data.guide_max,
        route_evaluations: route_evals,
    };
    (rgba, telemetry)
}

/// Drop-in effect entry point matching `nle.rs` / `glare.rs` / `signal_fx.rs` dispatcher convention.
pub fn fx_modulation_studio(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
) -> Vec<u8> {
    let settings = ModulationStudioSettings::from_params(nums, strs);
    let (rgba, _telemetry) = render_modulation_studio_rgba(src_rgba, w, h, &settings, ctx);
    rgba
}

// ===========================================================================
// 9. Exposed Editable Macro Builder (§8 — 11 Neutral-Default Macros)
// ===========================================================================

fn build_flagship_macros() -> Vec<GroupMacro> {
    let mk_target = |carrier: &str, key: &str, in_min: f32, in_max: f32, out_min: f32, out_max: f32| MacroTarget {
        target: PropertyRef::new("modulation_studio", key).with_subobject(carrier),
        in_min,
        in_max,
        out_min,
        out_max,
        curve: ResponseCurve::linear_identity(),
        relative: true,
    };
    vec![
        GroupMacro {
            id: "coarse_density".into(),
            label: "Coarse Density".into(),
            unit: "x".into(),
            min: 0.25,
            max: 4.0,
            default: 1.0,
            value: 1.0,
            targets: vec![mk_target("c_a", "period_px", 0.25, 4.0, 400.0, 25.0)],
        },
        GroupMacro {
            id: "lattice_density".into(),
            label: "Lattice Density".into(),
            unit: "x".into(),
            min: 0.25,
            max: 4.0,
            default: 1.0,
            value: 1.0,
            targets: vec![
                mk_target("c_b1", "period_px", 0.25, 4.0, 48.0, 3.0),
                mk_target("c_b2", "period_px", 0.25, 4.0, 52.0, 3.25),
            ],
        },
        GroupMacro {
            id: "lattice_angle".into(),
            label: "Lattice Angle".into(),
            unit: "deg".into(),
            min: -90.0,
            max: 90.0,
            default: 0.0,
            value: 0.0,
            targets: vec![
                mk_target("c_b1", "angle_deg", -90.0, 90.0, -45.0, 135.0),
                mk_target("c_b2", "angle_deg", -90.0, 90.0, 45.0, -135.0),
            ],
        },
        GroupMacro {
            id: "grain_structure".into(),
            label: "Grain Structure".into(),
            unit: "x".into(),
            min: 0.25,
            max: 4.0,
            default: 1.0,
            value: 1.0,
            targets: vec![mk_target("c_c", "decision_cell_px", 0.25, 4.0, 0.625, 10.0)],
        },
        GroupMacro {
            id: "solid_crossover".into(),
            label: "Solid Crossover".into(),
            unit: "".into(),
            min: -0.5,
            max: 0.5,
            default: 0.0,
            value: 0.0,
            targets: vec![mk_target("c_d", "tonal_low", -0.5, 0.5, 0.35, 0.98)],
        },
        GroupMacro {
            id: "color_temp".into(),
            label: "Colour Temperature".into(),
            unit: "".into(),
            min: -1.0,
            max: 1.0,
            default: 0.0,
            value: 0.0,
            targets: vec![
                mk_target("c_a", "color_srgb", -1.0, 1.0, -0.12, 0.12),
                mk_target("c_b1", "color_srgb", -1.0, 1.0, -0.12, 0.12),
                mk_target("c_c", "color_srgb", -1.0, 1.0, -0.12, 0.12),
                mk_target("c_d", "color_srgb", -1.0, 1.0, -0.12, 0.12),
            ],
        },
        GroupMacro {
            id: "phase_motion".into(),
            label: "Phase Motion".into(),
            unit: "x".into(),
            min: -4.0,
            max: 4.0,
            default: 1.0,
            value: 1.0,
            targets: vec![
                mk_target("c_a", "phase_rate_turns_per_loop", -4.0, 4.0, -4.0, 4.0),
                mk_target("c_b1", "phase_rate_turns_per_loop", -4.0, 4.0, -4.0, 4.0),
                mk_target("c_b2", "phase_rate_turns_per_loop", -4.0, 4.0, 8.0, -8.0),
            ],
        },
        GroupMacro {
            id: "pattern_warp".into(),
            label: "Pattern Warp".into(),
            unit: "x".into(),
            min: 0.0,
            max: 3.0,
            default: 1.0,
            value: 1.0,
            targets: vec![
                mk_target("c_b1", "mod_depth_turns", 0.0, 3.0, 0.0, 1.8),
                mk_target("c_b2", "mod_depth_turns", 0.0, 3.0, 0.0, 1.05),
            ],
        },
        GroupMacro {
            id: "optical_spread".into(),
            label: "Optical Spread".into(),
            unit: "x".into(),
            min: 0.1,
            max: 3.0,
            default: 1.0,
            value: 1.0,
            targets: vec![
                mk_target("glare", "near_radius_px", 0.1, 3.0, 0.2, 6.0),
                mk_target("glare", "medium_radius_px", 0.1, 3.0, 0.8, 24.0),
                mk_target("glare", "wide_radius_px", 0.1, 3.0, 3.6, 108.0),
            ],
        },
        GroupMacro {
            id: "emission_gain".into(),
            label: "Emission".into(),
            unit: "x".into(),
            min: 0.0,
            max: 3.0,
            default: 1.0,
            value: 1.0,
            targets: vec![
                mk_target("c_a", "emission_gain", 0.0, 3.0, 0.0, 3.75),
                mk_target("c_b1", "emission_gain", 0.0, 3.0, 0.0, 6.0),
                mk_target("c_b2", "emission_gain", 0.0, 3.0, 0.0, 6.0),
                mk_target("c_c", "emission_gain", 0.0, 3.0, 0.0, 5.4),
                mk_target("c_d", "emission_gain", 0.0, 3.0, 0.0, 7.8),
            ],
        },
        GroupMacro {
            id: "texture_balance".into(),
            label: "Texture Balance".into(),
            unit: "".into(),
            min: -1.0,
            max: 1.0,
            default: 0.0,
            value: 0.0,
            targets: vec![
                mk_target("c_b1", "amplitude", -1.0, 1.0, 1.0, 0.15),
                mk_target("c_b2", "amplitude", -1.0, 1.0, 1.0, 0.15),
                mk_target("c_c", "amplitude", -1.0, 1.0, 0.15, 1.0),
            ],
        },
    ]
}

// ===========================================================================
// 10. Flagship Preset + 8 Distinct Editable Companion Presets (§8, CC-17)
// ===========================================================================

/// **Flagship Preset (§8): Emissive Lattice — Spectral Silhouette**
/// Matches every authored §8 parameter (Stages A, B1, B2, C, D, 3-band HDR Glare, 120-frame seamless loop,
/// and all 11 exposed editable macros). Defaults to `InputLuma` so any arbitrary image/clip renders cleanly.
pub fn preset_emissive_lattice() -> ModulationStudioSettings {
    let mut sampling = SamplingSettings::default();
    sampling.guide_smooth_px = 1.5;

    let stage_a = CarrierSpec {
        id: "c_a".into(),
        enabled: true,
        name: "A: Coarse Dotted Verticals".into(),
        internal_only: false,
        geometry: CarrierGeometry::DottedLines,
        waveform: CarrierWaveform::Pulse,
        period_px: 100.0,
        period_y_px: 100.0,
        angle_deg: 90.0,
        cross_angle_deg: 0.0,
        origin_x: 0.5,
        origin_y: 0.5,
        phase_turns: 0.0,
        phase_rate_turns_per_loop: 1.0,
        duty_cycle: 0.5,
        line_width_px: 1.2,
        softness_px: 0.0,
        amplitude: 1.0,
        offset: 0.0,
        tangent_pitch_px: 4.0,
        tangent_duty: 0.35,
        mod_mode: CarrierModMode::None,
        mod_depth_turns: 0.0,
        fm_deviation: 0.0,
        decision_cell_px: 2.0,
        jitter_px: 0.15,
        noise_scale_px: 14.0,
        noise_strength: 0.0,
        dropout: 0.0,
        seed: 101,
        tonal_low: 0.0,
        tonal_high: 1.0,
        tonal_feather: 0.08,
        tonal_curve: ResponseCurve::from_points(
            &[(0.0, 1.0), (0.02, 1.0), (0.14, 1.0), (0.45, 0.18), (0.82, 0.0), (1.0, 0.0)],
            CurveInterpolation::MonotoneCubic,
        ),
        tonal_weight_floor: 0.0,
        alpha_override: false,
        color_srgb: [0xFA, 0x45, 0x60], // #FA4560
        color_hi_srgb: [0xFA, 0x45, 0x60],
        use_guide_gradient: false,
        emission_gain: 1.25,
        blend_op: CarrierBlendOp::Add,
        ..CarrierSpec::default()
    };

    let stage_b1 = CarrierSpec {
        id: "c_b1".into(),
        enabled: true,
        name: "B1: Diamond Lattice +45°".into(),
        internal_only: false,
        geometry: CarrierGeometry::Lines,
        waveform: CarrierWaveform::Pulse,
        period_px: 12.0,
        period_y_px: 12.0,
        angle_deg: 45.0,
        cross_angle_deg: -45.0,
        origin_x: 0.5,
        origin_y: 0.5,
        phase_turns: 0.0,
        phase_rate_turns_per_loop: 1.0,
        duty_cycle: 0.5,
        line_width_px: 1.5,
        softness_px: 0.0,
        amplitude: 0.82,
        offset: 0.0,
        tangent_pitch_px: 6.0,
        tangent_duty: 0.5,
        mod_mode: CarrierModMode::PhaseMod,
        mod_depth_turns: 0.60,
        fm_deviation: 0.0,
        decision_cell_px: 2.0,
        jitter_px: 0.45,
        noise_scale_px: 18.0,
        noise_strength: 0.0,
        dropout: 0.0,
        seed: 201,
        tonal_low: 0.12,
        tonal_high: 0.48,
        tonal_feather: 0.10,
        tonal_curve: ResponseCurve::linear_identity(),
        tonal_weight_floor: 0.0,
        alpha_override: false,
        color_srgb: [0xFF, 0x89, 0x68], // #FF8968
        color_hi_srgb: [0xFF, 0x89, 0x68],
        use_guide_gradient: false,
        emission_gain: 2.0,
        blend_op: CarrierBlendOp::Add,
        ..CarrierSpec::default()
    };

    let stage_b2 = CarrierSpec {
        id: "c_b2".into(),
        enabled: true,
        name: "B2: Diamond Lattice -45°".into(),
        internal_only: false,
        geometry: CarrierGeometry::Lines,
        waveform: CarrierWaveform::Pulse,
        period_px: 13.0,
        period_y_px: 13.0,
        angle_deg: -45.0,
        cross_angle_deg: 45.0,
        origin_x: 0.5,
        origin_y: 0.5,
        phase_turns: 0.0,
        phase_rate_turns_per_loop: -2.0,
        duty_cycle: 0.5,
        line_width_px: 1.3,
        softness_px: 0.0,
        amplitude: 0.82,
        offset: 0.0,
        tangent_pitch_px: 6.0,
        tangent_duty: 0.5,
        mod_mode: CarrierModMode::PhaseMod,
        mod_depth_turns: 0.35,
        fm_deviation: 0.0,
        decision_cell_px: 2.0,
        jitter_px: 0.45,
        noise_scale_px: 18.0,
        noise_strength: 0.0,
        dropout: 0.0,
        seed: 202,
        tonal_low: 0.12,
        tonal_high: 0.48,
        tonal_feather: 0.10,
        tonal_curve: ResponseCurve::linear_identity(),
        tonal_weight_floor: 0.0,
        alpha_override: false,
        color_srgb: [0xFF, 0x89, 0x68], // #FF8968
        color_hi_srgb: [0xFF, 0x89, 0x68],
        use_guide_gradient: false,
        emission_gain: 2.0,
        blend_op: CarrierBlendOp::Add,
        ..CarrierSpec::default()
    };

    let stage_c = CarrierSpec {
        id: "c_c".into(),
        enabled: true,
        name: "C: Stochastic Granular".into(),
        internal_only: false,
        geometry: CarrierGeometry::StochasticGranular,
        waveform: CarrierWaveform::Pulse,
        period_px: 2.5,
        period_y_px: 2.5,
        angle_deg: 0.0,
        cross_angle_deg: 90.0,
        origin_x: 0.5,
        origin_y: 0.5,
        phase_turns: 0.0,
        phase_rate_turns_per_loop: 0.0,
        duty_cycle: 0.5,
        line_width_px: 1.0,
        softness_px: 0.0,
        amplitude: 1.0,
        offset: 0.0,
        tangent_pitch_px: 4.0,
        tangent_duty: 0.5,
        mod_mode: CarrierModMode::None,
        mod_depth_turns: 0.0,
        fm_deviation: 0.0,
        decision_cell_px: 2.5,
        jitter_px: 0.0,
        noise_scale_px: 9.0,
        noise_strength: 0.18,
        dropout: 0.22,
        seed: 303,
        tonal_low: 0.32,
        tonal_high: 0.88,
        tonal_feather: 0.12,
        tonal_curve: ResponseCurve::from_points(
            &[(0.0, 0.04), (0.28, 0.14), (0.78, 0.85), (1.0, 0.90)],
            CurveInterpolation::MonotoneCubic,
        ),
        tonal_weight_floor: 0.0,
        alpha_override: false,
        color_srgb: [0xFF, 0x65, 0x87],    // #FF6587
        color_hi_srgb: [0xFF, 0xAE, 0x71], // #FFAE71
        use_guide_gradient: true,
        emission_gain: 1.8,
        blend_op: CarrierBlendOp::Add,
        loop_noise_periodic: true,
        ..CarrierSpec::default()
    };

    let stage_d = CarrierSpec {
        id: "c_d".into(),
        enabled: true,
        name: "D: Solid Silhouette Fill".into(),
        internal_only: false,
        geometry: CarrierGeometry::SolidFill,
        waveform: CarrierWaveform::Pulse,
        period_px: 16.0,
        period_y_px: 16.0,
        angle_deg: 0.0,
        cross_angle_deg: 90.0,
        origin_x: 0.5,
        origin_y: 0.5,
        phase_turns: 0.0,
        phase_rate_turns_per_loop: 0.0,
        duty_cycle: 1.0,
        line_width_px: 1.0,
        softness_px: 0.0,
        amplitude: 1.0,
        offset: 0.0,
        tangent_pitch_px: 4.0,
        tangent_duty: 1.0,
        mod_mode: CarrierModMode::None,
        mod_depth_turns: 0.0,
        fm_deviation: 0.0,
        decision_cell_px: 1.0,
        jitter_px: 0.0,
        noise_scale_px: 8.0,
        noise_strength: 0.0,
        dropout: 0.0,
        seed: 404,
        // smoothstep(0.85 - 0.07, 0.85 + 0.07, L) == smoothstep(0.78, 0.92, L)
        tonal_low: 0.85,
        tonal_high: 1.0,
        tonal_feather: 0.07,
        tonal_curve: ResponseCurve::linear_identity(),
        tonal_weight_floor: 0.0,
        alpha_override: true,
        color_srgb: [0xED, 0xFF, 0x79], // #EDFF79
        color_hi_srgb: [0xED, 0xFF, 0x79],
        use_guide_gradient: false,
        emission_gain: 2.6,
        blend_op: CarrierBlendOp::Add,
        emission_osc_amp: 0.1,
        ..CarrierSpec::default()
    };

    ModulationStudioSettings {
        version: MODULATION_STUDIO_VERSION,
        preset_id: "emissive_lattice".into(),
        guide_source: GuideSourceKind::InputLuma,
        background_srgb: [16, 17, 24], // #101118
        diagnostic: StudioDiagnosticPort::Final,
        sampling,
        tonal_mix_mode: TonalMixMode::AdditiveEmission,
        output_mode: StudioOutputMode::FullReplace,
        carriers: vec![stage_a, stage_b1, stage_b2, stage_c, stage_d],
        glare: StudioGlareSettings {
            enabled: true,
            threshold: 0.65,
            knee: 0.25,
            near_radius_px: 2.0,
            medium_radius_px: 8.0,
            wide_radius_px: 36.0,
            near_weight: 0.50,
            medium_weight: 0.32,
            wide_weight: 0.18,
            strength: 0.75,
            exposure: 0.88,
            preserve_hue: true,
            max_channel_extract: true,
        },
        macros: build_flagship_macros(),
        loop_frames: 120,
        diagnostic_carrier_id: None,
        project_width: 0,
        project_height: 0,
        force_cpu: false,
    }
}

/// Asset-free demonstration variant of Flagship Preset using the procedural silhouette guide.
pub fn preset_emissive_lattice_demo() -> ModulationStudioSettings {
    let mut s = preset_emissive_lattice();
    s.guide_source = GuideSourceKind::DemoSilhouette;
    s.project_width = 1080;
    s.project_height = 1440;
    s
}

/// Companion 1: **Cross-Carrier Weave** — internal sine oscillator driving warp phase & weft duty.
pub fn preset_cross_carrier_weave() -> ModulationStudioSettings {
    let mut s = preset_emissive_lattice();
    s.preset_id = "cross_carrier_weave".into();
    s.background_srgb = [12, 16, 26];
    s.carriers = vec![
        CarrierSpec {
            id: "c_mod".into(),
            name: "Internal Wave Modulator".into(),
            internal_only: true,
            geometry: CarrierGeometry::Lines,
            waveform: CarrierWaveform::Sine,
            period_px: 54.0,
            angle_deg: 0.0,
            phase_rate_turns_per_loop: 1.0,
            mod_mode: CarrierModMode::PhaseMod,
            mod_depth_turns: 0.35,
            ..CarrierSpec::default()
        },
        CarrierSpec {
            id: "c_b1".into(),
            name: "Warp Carrier (+30°)".into(),
            geometry: CarrierGeometry::Lines,
            waveform: CarrierWaveform::Pulse,
            period_px: 14.0,
            angle_deg: 30.0,
            line_width_px: 1.6,
            phase_rate_turns_per_loop: 1.0,
            mod_mode: CarrierModMode::PhaseMod,
            mod_depth_turns: 0.55,
            tonal_low: 0.08,
            tonal_high: 0.88,
            tonal_feather: 0.12,
            color_srgb: [0x3C, 0xE6, 0xF5],
            emission_gain: 1.85,
            source_carrier_id: Some("c_mod".into()),
            source_carrier_port: "waveform".into(),
            source_carrier_target: "phase".into(),
            source_carrier_strength: 0.45,
            ..CarrierSpec::default()
        },
        CarrierSpec {
            id: "c_b2".into(),
            name: "Weft Dotted Carrier (-30°)".into(),
            geometry: CarrierGeometry::DottedLines,
            waveform: CarrierWaveform::Pulse,
            period_px: 16.0,
            angle_deg: -30.0,
            line_width_px: 1.4,
            tangent_pitch_px: 8.0,
            tangent_duty: 0.48,
            phase_rate_turns_per_loop: -1.0,
            tonal_low: 0.18,
            tonal_high: 0.96,
            tonal_feather: 0.12,
            color_srgb: [0xFF, 0xA8, 0x4C],
            emission_gain: 1.75,
            source_carrier_id: Some("c_b1".into()),
            source_carrier_port: "coverage".into(),
            source_carrier_target: "duty".into(),
            source_carrier_strength: 0.65,
            ..CarrierSpec::default()
        },
    ];
    s.glare.strength = 0.62;
    s
}

/// Companion 2: **Clean Phosphor Lines** — smooth AA phosphor scan traces with crisp guide deflection.
pub fn preset_clean_phosphor_lines() -> ModulationStudioSettings {
    let mut s = preset_emissive_lattice();
    s.preset_id = "clean_phosphor_lines".into();
    s.background_srgb = [10, 13, 19];
    s.sampling.experimental_mode = false;
    s.carriers = vec![
        CarrierSpec {
            id: "c_a".into(),
            name: "Primary Phosphor Scan".into(),
            geometry: CarrierGeometry::Lines,
            waveform: CarrierWaveform::Cosine,
            period_px: 10.0,
            angle_deg: 0.0,
            line_width_px: 1.8,
            phase_rate_turns_per_loop: 1.0,
            mod_mode: CarrierModMode::PhaseMod,
            mod_depth_turns: 0.95,
            tonal_low: 0.05,
            tonal_high: 1.0,
            tonal_feather: 0.10,
            color_srgb: [0x38, 0xC8, 0xFF],
            color_hi_srgb: [0xFF, 0xEC, 0x8A],
            use_guide_gradient: true,
            emission_gain: 1.9,
            ..CarrierSpec::default()
        },
        CarrierSpec {
            id: "c_b1".into(),
            name: "Secondary Subtle Tilt".into(),
            geometry: CarrierGeometry::Lines,
            waveform: CarrierWaveform::Sine,
            period_px: 26.0,
            angle_deg: 12.0,
            line_width_px: 1.1,
            phase_rate_turns_per_loop: -1.0,
            mod_mode: CarrierModMode::PhaseMod,
            mod_depth_turns: 0.4,
            tonal_low: 0.25,
            tonal_high: 0.85,
            tonal_feather: 0.15,
            color_srgb: [0x6E, 0xFF, 0xC4],
            emission_gain: 1.25,
            ..CarrierSpec::default()
        },
    ];
    s.glare.strength = 0.55;
    s.glare.wide_radius_px = 24.0;
    s
}

/// Companion 3: **Granular Electric Surface** — dual-scale stochastic blue-noise sparks over hex shadows.
pub fn preset_granular_electric_surface() -> ModulationStudioSettings {
    let mut s = preset_emissive_lattice();
    s.preset_id = "granular_electric_surface".into();
    s.background_srgb = [13, 11, 24];
    s.carriers = vec![
        CarrierSpec {
            id: "c_a".into(),
            name: "Shadow Hex Substrate".into(),
            geometry: CarrierGeometry::HexGrid,
            period_px: 34.0,
            angle_deg: 15.0,
            line_width_px: 1.0,
            tonal_low: 0.0,
            tonal_high: 0.42,
            tonal_feather: 0.12,
            tonal_weight_floor: 0.12,
            color_srgb: [0x58, 0x45, 0xD8],
            emission_gain: 0.95,
            ..CarrierSpec::default()
        },
        CarrierSpec {
            id: "c_c".into(),
            name: "Fine Blue-Noise Electric Grain".into(),
            geometry: CarrierGeometry::StochasticGranular,
            decision_cell_px: 2.0,
            noise_scale_px: 10.0,
            noise_strength: 0.22,
            dropout: 0.18,
            seed: 707,
            tonal_low: 0.15,
            tonal_high: 0.95,
            tonal_feather: 0.14,
            color_srgb: [0xFF, 0x47, 0xB6],
            color_hi_srgb: [0x66, 0xF7, 0xFF],
            use_guide_gradient: true,
            emission_gain: 2.1,
            loop_noise_periodic: true,
            ..CarrierSpec::default()
        },
        CarrierSpec {
            id: "c_d".into(),
            name: "Coarse Spark Clusters".into(),
            geometry: CarrierGeometry::StochasticGranular,
            decision_cell_px: 5.0,
            noise_scale_px: 16.0,
            noise_strength: 0.30,
            dropout: 0.45,
            seed: 909,
            tonal_low: 0.55,
            tonal_high: 1.0,
            tonal_feather: 0.12,
            color_srgb: [0xE6, 0xFF, 0xA8],
            emission_gain: 2.4,
            loop_noise_periodic: true,
            ..CarrierSpec::default()
        },
    ];
    s.glare.strength = 0.80;
    s
}

/// Companion 4: **Adaptive FM Engraving** — true directional integrated FM copperplate engraving.
pub fn preset_adaptive_fm_engraving() -> ModulationStudioSettings {
    let mut s = preset_emissive_lattice();
    s.preset_id = "adaptive_fm_engraving".into();
    s.background_srgb = [18, 16, 15];
    s.carriers = vec![
        CarrierSpec {
            id: "c_b1".into(),
            name: "Primary FM Burin (+18°)".into(),
            geometry: CarrierGeometry::Lines,
            waveform: CarrierWaveform::Pulse,
            period_px: 14.0,
            angle_deg: 18.0,
            line_width_px: 1.35,
            mod_mode: CarrierModMode::TrueFm,
            fm_deviation: 1.65,
            phase_rate_turns_per_loop: 1.0,
            tonal_low: 0.05,
            tonal_high: 1.0,
            tonal_feather: 0.10,
            color_srgb: [0xE6, 0xD8, 0xBC],
            emission_gain: 1.15,
            ..CarrierSpec::default()
        },
        CarrierSpec {
            id: "c_b2".into(),
            name: "Cross-Hatch FM Burin (-72°)".into(),
            geometry: CarrierGeometry::Lines,
            waveform: CarrierWaveform::Pulse,
            period_px: 18.0,
            angle_deg: -72.0,
            line_width_px: 1.1,
            mod_mode: CarrierModMode::TrueFm,
            fm_deviation: 1.25,
            phase_rate_turns_per_loop: -1.0,
            tonal_low: 0.42,
            tonal_high: 1.0,
            tonal_feather: 0.14,
            color_srgb: [0xD4, 0xB8, 0x8E],
            emission_gain: 0.95,
            ..CarrierSpec::default()
        },
    ];
    s.glare.enabled = false;
    s.glare.strength = 0.0;
    s.glare.exposure = 1.0;
    s
}

/// Companion 5: **Radial Signal Lattice** — concentric rings + spiral + Truchet midtones.
pub fn preset_radial_signal_lattice() -> ModulationStudioSettings {
    let mut s = preset_emissive_lattice();
    s.preset_id = "radial_signal_lattice".into();
    s.background_srgb = [14, 12, 26];
    s.carriers = vec![
        CarrierSpec {
            id: "c_a".into(),
            name: "Concentric Signal Rings".into(),
            geometry: CarrierGeometry::Rings,
            waveform: CarrierWaveform::Pulse,
            period_px: 18.0,
            line_width_px: 1.5,
            phase_rate_turns_per_loop: 1.0,
            mod_mode: CarrierModMode::PhaseMod,
            mod_depth_turns: 0.65,
            tonal_low: 0.0,
            tonal_high: 0.85,
            tonal_feather: 0.12,
            color_srgb: [0x82, 0x6A, 0xFF],
            color_hi_srgb: [0x38, 0xF2, 0xD2],
            use_guide_gradient: true,
            emission_gain: 1.75,
            ..CarrierSpec::default()
        },
        CarrierSpec {
            id: "c_b1".into(),
            name: "Counter-Spiral Arms".into(),
            geometry: CarrierGeometry::Spiral,
            waveform: CarrierWaveform::Sine,
            period_px: 28.0,
            period_y_px: 3.0, // 3 arms
            line_width_px: 1.8,
            phase_rate_turns_per_loop: -2.0,
            mod_mode: CarrierModMode::PhaseMod,
            mod_depth_turns: 0.45,
            tonal_low: 0.25,
            tonal_high: 1.0,
            tonal_feather: 0.14,
            color_srgb: [0xFF, 0x7A, 0xB8],
            emission_gain: 1.9,
            ..CarrierSpec::default()
        },
        CarrierSpec {
            id: "c_c".into(),
            name: "Truchet Midtone Arcs".into(),
            geometry: CarrierGeometry::Truchet,
            period_px: 26.0,
            line_width_px: 1.4,
            tonal_low: 0.40,
            tonal_high: 0.82,
            tonal_feather: 0.12,
            color_srgb: [0xF5, 0xE6, 0x7A],
            emission_gain: 1.45,
            ..CarrierSpec::default()
        },
    ];
    s.glare.strength = 0.72;
    s
}

/// Companion 6: **Chromatic Interference** — RGB detuned moiré carriers with wide optical bloom.
pub fn preset_chromatic_interference() -> ModulationStudioSettings {
    let mut s = preset_emissive_lattice();
    s.preset_id = "chromatic_interference".into();
    s.background_srgb = [10, 10, 15];
    s.carriers = vec![
        CarrierSpec {
            id: "c_r".into(),
            name: "Red Channel Carrier".into(),
            geometry: CarrierGeometry::Lines,
            waveform: CarrierWaveform::Cosine,
            period_px: 11.0,
            angle_deg: 12.0,
            line_width_px: 1.8,
            phase_rate_turns_per_loop: 1.0,
            mod_mode: CarrierModMode::PhaseMod,
            mod_depth_turns: 0.75,
            color_srgb: [0xFF, 0x3B, 0x5C],
            emission_gain: 1.8,
            ..CarrierSpec::default()
        },
        CarrierSpec {
            id: "c_g".into(),
            name: "Green Channel Carrier".into(),
            geometry: CarrierGeometry::Lines,
            waveform: CarrierWaveform::Cosine,
            period_px: 11.6,
            angle_deg: 15.0,
            line_width_px: 1.8,
            phase_turns: 0.33,
            phase_rate_turns_per_loop: 1.0,
            mod_mode: CarrierModMode::PhaseMod,
            mod_depth_turns: 0.80,
            color_srgb: [0x45, 0xF0, 0xA5],
            emission_gain: 1.7,
            ..CarrierSpec::default()
        },
        CarrierSpec {
            id: "c_b".into(),
            name: "Blue Channel Carrier".into(),
            geometry: CarrierGeometry::Lines,
            waveform: CarrierWaveform::Cosine,
            period_px: 12.2,
            angle_deg: 18.0,
            line_width_px: 1.8,
            phase_turns: 0.66,
            phase_rate_turns_per_loop: -1.0,
            mod_mode: CarrierModMode::PhaseMod,
            mod_depth_turns: 0.85,
            color_srgb: [0x4B, 0x8B, 0xFF],
            emission_gain: 1.9,
            ..CarrierSpec::default()
        },
    ];
    s.glare.strength = 0.85;
    s.glare.wide_radius_px = 42.0;
    s
}

/// Companion 7: **Experimental Grid Mismatch** — intentional deterministic aliasing, snapped raster,
/// phase quantization, coordinate warp, and binary XOR interference.
pub fn preset_experimental_grid_mismatch() -> ModulationStudioSettings {
    let mut s = preset_emissive_lattice();
    s.preset_id = "experimental_grid_mismatch".into();
    s.background_srgb = [14, 14, 18];
    s.sampling.experimental_mode = true;
    s.sampling.raster_pitch_px = 3.0;
    s.sampling.experimental_phase_snap = 6;
    s.carriers = vec![
        CarrierSpec {
            id: "c_b1".into(),
            name: "Coordinate-Warped Lattice".into(),
            geometry: CarrierGeometry::DiamondLattice,
            waveform: CarrierWaveform::Pulse,
            period_px: 15.0,
            period_y_px: 17.0,
            angle_deg: 38.0,
            cross_angle_deg: -52.0,
            line_width_px: 2.2,
            phase_rate_turns_per_loop: 1.0,
            mod_mode: CarrierModMode::CoordWarp,
            fm_deviation: 0.65,
            color_srgb: [0xFF, 0x5E, 0x4D],
            emission_gain: 1.7,
            ..CarrierSpec::default()
        },
        CarrierSpec {
            id: "c_b2".into(),
            name: "XOR Interference Bars".into(),
            geometry: CarrierGeometry::Lines,
            waveform: CarrierWaveform::Pulse,
            period_px: 19.0,
            angle_deg: 90.0,
            line_width_px: 4.0,
            phase_rate_turns_per_loop: -1.0,
            tonal_low: 0.25,
            tonal_high: 0.95,
            tonal_feather: 0.05,
            color_srgb: [0x74, 0xFF, 0xB8],
            emission_gain: 1.9,
            blend_op: CarrierBlendOp::XorBinary,
            ..CarrierSpec::default()
        },
    ];
    s.glare.strength = 0.35;
    s
}

/// Companion 8: **Tonal Pattern Study** — exact `NormalizedPartition` (partition of unity `sum == 1.0`)
/// across four cleanly separated tonal bands.
pub fn preset_tonal_pattern_study() -> ModulationStudioSettings {
    let mut s = preset_emissive_lattice();
    s.preset_id = "tonal_pattern_study".into();
    s.tonal_mix_mode = TonalMixMode::NormalizedPartition;
    s.background_srgb = [14, 15, 22];
    s.carriers = vec![
        CarrierSpec {
            id: "c_a".into(),
            name: "Band 0: Shadow Dotted Verticals".into(),
            geometry: CarrierGeometry::DottedLines,
            period_px: 36.0,
            angle_deg: 90.0,
            line_width_px: 1.5,
            tangent_pitch_px: 6.0,
            tangent_duty: 0.45,
            tonal_low: 0.0,
            tonal_high: 0.30,
            tonal_feather: 0.08,
            color_srgb: [0x6E, 0x7A, 0xFF],
            emission_gain: 1.3,
            ..CarrierSpec::default()
        },
        CarrierSpec {
            id: "c_b1".into(),
            name: "Band 1: Low-Mid Crossed Lattice".into(),
            geometry: CarrierGeometry::CrossedLines,
            period_px: 14.0,
            period_y_px: 14.0,
            angle_deg: 45.0,
            cross_angle_deg: -45.0,
            line_width_px: 1.6,
            tonal_low: 0.26,
            tonal_high: 0.56,
            tonal_feather: 0.08,
            color_srgb: [0x38, 0xD9, 0xC8],
            emission_gain: 1.5,
            ..CarrierSpec::default()
        },
        CarrierSpec {
            id: "c_c".into(),
            name: "Band 2: High-Mid Stochastic Grain".into(),
            geometry: CarrierGeometry::StochasticGranular,
            decision_cell_px: 2.5,
            noise_scale_px: 8.0,
            noise_strength: 0.15,
            dropout: 0.10,
            tonal_low: 0.52,
            tonal_high: 0.80,
            tonal_feather: 0.08,
            color_srgb: [0xFF, 0x9C, 0x6B],
            emission_gain: 1.7,
            ..CarrierSpec::default()
        },
        CarrierSpec {
            id: "c_d".into(),
            name: "Band 3: Highlight Solid Fill".into(),
            geometry: CarrierGeometry::SolidFill,
            tonal_low: 0.78,
            tonal_high: 1.0,
            tonal_feather: 0.08,
            alpha_override: true,
            color_srgb: [0xED, 0xFF, 0x79],
            emission_gain: 2.0,
            ..CarrierSpec::default()
        },
    ];
    s.glare.strength = 0.50;
    s
}

/// Resolve any of the 9 Modulation Studio presets by ID (defaults to Flagship `emissive_lattice`).
pub fn modulation_studio_preset_by_id(id: &str) -> ModulationStudioSettings {
    match id.trim().to_ascii_lowercase().as_str() {
        "emissive_lattice_demo" | "demo" => preset_emissive_lattice_demo(),
        "cross_carrier_weave" => preset_cross_carrier_weave(),
        "clean_phosphor_lines" => preset_clean_phosphor_lines(),
        "granular_electric_surface" => preset_granular_electric_surface(),
        "adaptive_fm_engraving" => preset_adaptive_fm_engraving(),
        "radial_signal_lattice" => preset_radial_signal_lattice(),
        "chromatic_interference" => preset_chromatic_interference(),
        "experimental_grid_mismatch" => preset_experimental_grid_mismatch(),
        "tonal_pattern_study" => preset_tonal_pattern_study(),
        _ => preset_emissive_lattice(),
    }
}

// ===========================================================================
// 11. Unit & Acceptance Tests (`CC-T22..CC-T32`)
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modulation_studio_crest_waveform_deserializes_and_renders() {
        let raw = r#"{"preset_id":"crest-check","carriers":[{"id":"c_a","waveform":"crest"}]}"#;
        let settings: ModulationStudioSettings = serde_json::from_str(raw).expect("UI crest waveform must deserialize");
        assert_eq!(settings.carriers[0].waveform, CarrierWaveform::Crest);
        let src = generate_demo_silhouette_rgba(48, 64);
        let (out, _) = render_modulation_studio_rgba(&src, 48, 64, &settings, &RenderContext::for_frame(0, 30.0, 48, 64));
        assert_eq!(out.len(), 48 * 64 * 4);
    }

    fn ramp_rgba(w: u32, h: u32) -> Vec<u8> {
        let mut out = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let v = ((x as f32 / (w - 1).max(1) as f32) * 255.0 + 0.5) as u8;
                let o = ((y * w + x) * 4) as usize;
                out[o] = v;
                out[o + 1] = v;
                out[o + 2] = v;
                out[o + 3] = 255;
            }
        }
        out
    }

    fn uniform_rgba(w: u32, h: u32, v: u8, a: u8) -> Vec<u8> {
        let mut out = vec![0u8; (w * h * 4) as usize];
        for px in out.chunks_exact_mut(4) {
            px.copy_from_slice(&[v, v, v, a]);
        }
        out
    }

    #[test]
    fn cc_t22_physical_line_width_invariant_to_period() {
        // Measure single-crest integrated coverage width across period=24 vs period=96 with fixed width=2.4px
        let w = 256u32;
        let h = 16u32;
        let src = uniform_rgba(w, h, 200, 255);
        let ctx = RenderContext::for_frame(0, 30.0, w, h);

        let measure_crest_width = |period: f32| -> f32 {
            let mut s = preset_emissive_lattice();
            s.glare.enabled = false;
            s.glare.strength = 0.0;
            s.glare.exposure = 1.0;
            s.background_srgb = [0, 0, 0];
            s.output_mode = StudioOutputMode::MatteOutput;
            s.carriers = vec![CarrierSpec {
                id: "c_line".into(),
                geometry: CarrierGeometry::Lines,
                waveform: CarrierWaveform::Pulse,
                angle_deg: 90.0,
                period_px: period,
                line_width_px: 2.4,
                origin_x: 0.5,
                origin_y: 0.5,
                color_srgb: [255, 255, 255],
                emission_gain: 1.0,
                ..CarrierSpec::default()
            }];
            let (hdr, _, _) = render_modulation_studio_hdr_f32(&src, w, h, &s, &ctx);
            // Integrate around central crest x = 128 (±8 px window)
            let row = (h / 2) as usize * w as usize;
            let mut sum = 0.0f32;
            for x in 120..136 {
                sum += hdr[row + x][0];
            }
            sum
        };

        let w_24 = measure_crest_width(24.0);
        let w_96 = measure_crest_width(96.0);
        assert!(
            (w_24 - 2.4).abs() < 0.25 && (w_96 - 2.4).abs() < 0.25 && (w_24 - w_96).abs() < 0.05,
            "CC-T22 failed: width at p=24 ({w_24:.3}) vs p=96 ({w_96:.3}) must remain ~2.4 px"
        );
    }

    #[test]
    fn cc_t23_true_fm_distinct_from_coord_warp() {
        let w = 128u32;
        let h = 64u32;
        let src = ramp_rgba(w, h);
        let ctx = RenderContext::for_frame(0, 30.0, w, h);

        let mut base = preset_adaptive_fm_engraving();
        base.carriers.truncate(1);
        base.carriers[0].angle_deg = 90.0;
        base.carriers[0].fm_deviation = 1.5;

        let mut fm = base.clone();
        fm.carriers[0].mod_mode = CarrierModMode::TrueFm;

        let mut warp = base;
        warp.carriers[0].mod_mode = CarrierModMode::CoordWarp;

        let (out_fm, _) = render_modulation_studio_rgba(&src, w, h, &fm, &ctx);
        let (out_warp, _) = render_modulation_studio_rgba(&src, w, h, &warp, &ctx);

        let diff: u64 = out_fm
            .iter()
            .zip(out_warp.iter())
            .map(|(&a, &b)| (a as i32 - b as i32).unsigned_abs() as u64)
            .sum();
        assert!(diff > 50_000, "CC-T23: TrueFm must be measurably distinct from CoordWarp (diff={diff})");
    }

    #[test]
    fn cc_t24_dotted_tangent_pitch_and_diamond_orientations() {
        let w = 128u32;
        let h = 128u32;
        let src = uniform_rgba(w, h, 180, 255);
        let ctx = RenderContext::for_frame(0, 30.0, w, h);

        let mut d1 = preset_emissive_lattice();
        d1.glare.enabled = false;
        d1.carriers = vec![CarrierSpec {
            id: "dot".into(),
            geometry: CarrierGeometry::DottedLines,
            angle_deg: 90.0,
            period_px: 32.0,
            line_width_px: 2.0,
            tangent_pitch_px: 6.0,
            tangent_duty: 0.4,
            ..CarrierSpec::default()
        }];
        let mut d2 = d1.clone();
        d2.carriers[0].tangent_pitch_px = 18.0;
        let (o1, _) = render_modulation_studio_rgba(&src, w, h, &d1, &ctx);
        let (o2, _) = render_modulation_studio_rgba(&src, w, h, &d2, &ctx);
        assert_ne!(o1, o2, "CC-T24: changing tangent_pitch_px must alter dotted lines");

        // Diamond lattice creates non-zero energy along both diagonals
        let mut dm = d1;
        dm.carriers[0].geometry = CarrierGeometry::DiamondLattice;
        dm.carriers[0].angle_deg = 45.0;
        dm.carriers[0].cross_angle_deg = -45.0;
        dm.carriers[0].period_px = 12.0;
        dm.carriers[0].period_y_px = 12.0;
        let (od, tel) = render_modulation_studio_rgba(&src, w, h, &dm, &ctx);
        assert!(od.iter().any(|&v| v > 128) && tel.mean_coverage > 0.05);
    }

    #[test]
    fn cc_t25_normalized_partition_sums_to_one() {
        let s = preset_tonal_pattern_study();
        let vis: Vec<&CarrierSpec> = s.carriers.iter().collect();
        let mut wb = vec![0.0f32; vis.len()];
        for i in 0..=200 {
            let g = i as f32 / 200.0;
            compute_tonal_weights(g, &vis, TonalMixMode::NormalizedPartition, &mut wb);
            let sum: f32 = wb.iter().sum();
            assert!(
                (sum - 1.0).abs() < 1e-5,
                "CC-T25: NormalizedPartition sum={sum} at guide={g}"
            );
            assert!(wb.iter().all(|&w| w >= -1e-6 && w <= 1.0 + 1e-6));
        }
    }

    #[test]
    fn cc_t26_solid_fill_alpha_override() {
        let w = 64u32;
        let h = 64u32;
        // Dark subject (luma=0.2, alpha=255) in right half, transparent background (luma=0.2, alpha=0) in left half
        let mut src = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let o = ((y * w + x) * 4) as usize;
                src[o] = 50;
                src[o + 1] = 50;
                src[o + 2] = 50;
                src[o + 3] = if x >= w / 2 { 255 } else { 0 };
            }
        }
        let mut s = preset_emissive_lattice();
        s.glare.enabled = false;
        s.carriers = vec![CarrierSpec {
            id: "c_d".into(),
            geometry: CarrierGeometry::SolidFill,
            tonal_low: 0.85,
            tonal_high: 1.0,
            tonal_feather: 0.07,
            alpha_override: true,
            color_srgb: [0xED, 0xFF, 0x79],
            emission_gain: 1.5,
            ..CarrierSpec::default()
        }];
        let ctx = RenderContext::for_frame(0, 30.0, w, h);
        let (hdr, _, _) = render_modulation_studio_hdr_f32(&src, w, h, &s, &ctx);
        let left_luma = crate::render_core::luma_linear(hdr[32 * 64 + 8][0], hdr[32 * 64 + 8][1], hdr[32 * 64 + 8][2]);
        let right_luma = crate::render_core::luma_linear(hdr[32 * 64 + 56][0], hdr[32 * 64 + 56][1], hdr[32 * 64 + 56][2]);
        assert!(
            right_luma > left_luma + 0.8,
            "CC-T26: alpha_override must keep opaque subject solid ({right_luma}) vs transparent bg ({left_luma})"
        );
    }

    #[test]
    fn cc_t27_stochastic_granular_preserves_expected_coverage() {
        let w = 128u32;
        let h = 128u32;
        let target_v = 102u8; // 0.400
        let src = uniform_rgba(w, h, target_v, 255);
        let mut s = preset_emissive_lattice();
        s.glare.enabled = false;
        s.output_mode = StudioOutputMode::MatteOutput;
        s.carriers = vec![CarrierSpec {
            id: "c_c".into(),
            geometry: CarrierGeometry::StochasticGranular,
            decision_cell_px: 2.0,
            noise_scale_px: 9.0,
            noise_strength: 0.0,
            dropout: 0.0,
            tonal_low: 0.0,
            tonal_high: 1.0,
            tonal_curve: ResponseCurve::linear_identity(),
            ..CarrierSpec::default()
        }];
        let ctx = RenderContext::for_frame(0, 30.0, w, h);
        let (_, _, tel) = render_modulation_studio_hdr_f32(&src, w, h, &s, &ctx);
        assert!(
            (tel.mean_coverage - 0.40).abs() < 0.015,
            "CC-T27: expected mean coverage ~0.40, got {}",
            tel.mean_coverage
        );
    }

    #[test]
    fn cc_t30_hdr_glare_zero_identity_and_hue_preservation() {
        let w = 64u32;
        let h = 64u32;
        let src = generate_demo_silhouette_rgba(w, h);
        let ctx = RenderContext::for_frame(0, 30.0, w, h);

        let mut s0 = preset_emissive_lattice();
        s0.glare.enabled = true;
        s0.glare.strength = 0.0;
        let mut s_off = s0.clone();
        s_off.glare.enabled = false;
        let (h0, a0, _) = render_modulation_studio_hdr_f32(&src, w, h, &s0, &ctx);
        let (h_off, a_off, _) = render_modulation_studio_hdr_f32(&src, w, h, &s_off, &ctx);
        assert_eq!(h0, h_off, "CC-T30: glare strength=0 must match glare disabled identically");
        assert_eq!(a0, a_off);

        // Hue-preserving tonemap keeps #EDFF79 at gain 2.6 vividly yellow-green (not clipped white!)
        let yg_lin = srgb_triplet_to_linear([0xED, 0xFF, 0x79]);
        let hdr_yg = [yg_lin[0] * 2.6, yg_lin[1] * 2.6, yg_lin[2] * 2.6];
        let tm = tonemap_studio_hdr(hdr_yg, 0.88, true);
        let r8 = linear_to_srgb_u8(tm[0]);
        let g8 = linear_to_srgb_u8(tm[1]);
        let b8 = linear_to_srgb_u8(tm[2]);
        assert!(
            g8 > 220 && r8 > 200 && b8 < 160,
            "CC-T30: #EDFF79 HDR tonemap must stay yellow-green, got RGB=({r8},{g8},{b8})"
        );
    }

    #[test]
    fn cc_t31_cc_t32_flagship_arbitrary_inputs_and_120_frame_loop() {
        let w = 96u32;
        let h = 128u32;
        let demo_src = generate_demo_silhouette_rgba(w, h);
        let ramp_src = ramp_rgba(w, h);
        let s = preset_emissive_lattice();

        let (out_demo, tel_demo) = render_modulation_studio_rgba(&demo_src, w, h, &s, &RenderContext::for_frame(0, 30.0, w, h));
        let (out_ramp, _) = render_modulation_studio_rgba(&ramp_src, w, h, &s, &RenderContext::for_frame(0, 30.0, w, h));
        assert_ne!(out_demo, out_ramp, "CC-T31: flagship preset must respond dynamically to distinct inputs");
        assert!(tel_demo.peak_hdr_linear > 1.0, "Flagship HDR emission must exceed 1.0 linear");

        // CC-T32: 120-frame seamless loop closure (frame 0 == frame 120, distinct intermediate frames)
        let (f0, _) = render_modulation_studio_rgba(&demo_src, w, h, &s, &RenderContext::for_frame(0, 30.0, w, h));
        let (f30, _) = render_modulation_studio_rgba(&demo_src, w, h, &s, &RenderContext::for_frame(30, 30.0, w, h));
        let (f60, _) = render_modulation_studio_rgba(&demo_src, w, h, &s, &RenderContext::for_frame(60, 30.0, w, h));
        let (f119, _) = render_modulation_studio_rgba(&demo_src, w, h, &s, &RenderContext::for_frame(119, 30.0, w, h));
        let (f120, _) = render_modulation_studio_rgba(&demo_src, w, h, &s, &RenderContext::for_frame(120, 30.0, w, h));
        assert_eq!(f0, f120, "CC-T32: frame 0 and virtual frame 120 must be bit-identical");
        assert_ne!(f0, f30);
        assert_ne!(f30, f60);
        assert_ne!(f0, f119);

        // Macro isolation invariants (§8): editing B angle never changes A; grain never changes A/B period;
        // moving solid crossover never changes Stage D emission gain!
        let mut s_mod = preset_emissive_lattice();
        let mut mnums = HashMap::new();
        mnums.insert("lattice_angle".into(), 15.0);
        mnums.insert("grain_structure".into(), 2.0);
        mnums.insert("solid_crossover".into(), -0.10);
        s_mod.apply_macro_params(&mnums, &HashMap::new());
        let orig = preset_emissive_lattice();
        assert_eq!(s_mod.carriers[0].angle_deg, orig.carriers[0].angle_deg);
        assert_eq!(s_mod.carriers[0].period_px, orig.carriers[0].period_px);
        assert!((s_mod.carriers[1].angle_deg - (orig.carriers[1].angle_deg + 15.0)).abs() < 1e-4);
        assert!((s_mod.carriers[3].decision_cell_px - orig.carriers[3].decision_cell_px * 2.0).abs() < 1e-4);
        assert!((s_mod.carriers[4].tonal_low - (orig.carriers[4].tonal_low - 0.10)).abs() < 1e-4);
        assert_eq!(s_mod.carriers[4].emission_gain, orig.carriers[4].emission_gain);

        // Verify all 9 presets + all 13 diagnostics + serde JSON roundtrip run cleanly
        let small_src = generate_demo_silhouette_rgba(48, 64);
        for info in modulation_studio_presets() {
            let p = modulation_studio_preset_by_id(info.id);
            let json = serde_json::to_string(&p).expect("serialize preset");
            let back: ModulationStudioSettings = serde_json::from_str(&json).expect("deserialize preset");
            assert_eq!(back.preset_id, p.preset_id);
            let (img, _) = render_modulation_studio_rgba(&small_src, 48, 64, &back, &RenderContext::for_frame(0, 30.0, 48, 64));
            assert_eq!(img.len(), 48 * 64 * 4);
        }
        for diag in StudioDiagnosticPort::ALL {
            let mut ds = preset_cross_carrier_weave();
            ds.diagnostic = diag;
            let (img, _) = render_modulation_studio_rgba(&small_src, 48, 64, &ds, &RenderContext::for_frame(0, 30.0, 48, 64));
            assert_eq!(img.len(), 48 * 64 * 4);
        }
    }
}
