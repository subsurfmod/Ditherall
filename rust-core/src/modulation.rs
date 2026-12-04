//! Spectral Phosphor Modulation Renderer
//! Implements the complete mathematical specification from
//! `Undithered_Modulation_Implementation.md`:
//! - Separate Guide, Unwrapped Phase Field, Correlated Noise / Stipple, and Linear Emission signals
//! - DualCarrier, PhaseContours, AdaptiveFm (unwrapped normal integration), and RgbSpectral modes
//! - Physical pixel-width coverage with adaptive/explicit supersampling & Nyquist diagnostics
//! - Linear-light multi-scale Gaussian glow, exposure, tone mapping, and alpha policies.

use crate::krita::krita_noise_2d;
use crate::render_core::{
    compute_multiscale_glow, encode_linear_rgba, extract_guide_and_edges, floral_spectral_stops,
    parse_seed_u64, sanitize_f32, sanitize_stops, smooth_value_noise_2d, smoothstep,
    srgb_to_linear, AlphaPolicy, CompiledGradient, GlowSettings, GradientInterp, GradientStop,
    GuideSettings, GuideSource, RenderContext, ThresholdMode, ToneMapMode,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::f32::consts::{PI, TAU};

const MAX_PIXELS: u64 = 64_000_000; // Guard against excessive allocations (> 64 MP)

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpectralMode {
    PhaseContours,
    AdaptiveFm,
    DualCarrier,
    RgbSpectral,
}

impl Default for SpectralMode {
    fn default() -> Self {
        SpectralMode::DualCarrier
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaveformShape {
    Crest,
    Pulse,
    Triangle,
    Sine,
}

impl Default for WaveformShape {
    fn default() -> Self {
        WaveformShape::Crest
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhaseMemory {
    Continuous,
    Leaky,
}

impl Default for PhaseMemory {
    fn default() -> Self {
        PhaseMemory::Continuous
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorMapMode {
    Gradient,
    SourceRgb,
    Monochrome,
    ChannelPhase,
}

impl Default for ColorMapMode {
    fn default() -> Self {
        ColorMapMode::Gradient
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoiseMotion {
    Locked,
    Advected,
    Animated,
}

impl Default for NoiseMotion {
    fn default() -> Self {
        NoiseMotion::Locked
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SamplingQuality {
    Auto,
    Fast,
    Ss2x2,
    Ss4x4,
}

impl Default for SamplingQuality {
    fn default() -> Self {
        SamplingQuality::Auto
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpectralDiagnostic {
    Final,
    Guide,
    PhaseContours,
    DensityMap,
    NyquistOverload,
    EmissionOnly,
    GlowOnly,
}

impl Default for SpectralDiagnostic {
    fn default() -> Self {
        SpectralDiagnostic::Final
    }
}

/// Keyed gradient stop with stable `id` (`1..=N` auto-assigned when `0`) so animated stop
/// channels survive stop reordering and insertion (V1-001 / V1-002).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeyedGradientStop {
    #[serde(default)]
    pub id: u64,
    pub position: f32,
    pub srgb: [u8; 3],
}

impl Default for KeyedGradientStop {
    fn default() -> Self {
        Self {
            id: 0,
            position: 0.0,
            srgb: [255, 255, 255],
        }
    }
}

impl From<GradientStop> for KeyedGradientStop {
    fn from(s: GradientStop) -> Self {
        Self {
            id: 0,
            position: s.position,
            srgb: s.srgb,
        }
    }
}

impl From<KeyedGradientStop> for GradientStop {
    fn from(s: KeyedGradientStop) -> Self {
        Self {
            position: s.position,
            srgb: s.srgb,
        }
    }
}

/// Ensure every stop in `0..stops_len` has a non-zero unique stable ID (`1..=N` auto-assigned when `0`).
pub fn ensure_gradient_stop_ids(stops_len: usize, ids: &mut Vec<u64>) {
    ids.truncate(stops_len);
    while ids.len() < stops_len {
        ids.push(0);
    }
    let mut used = std::collections::HashSet::with_capacity(stops_len);
    for &id in ids.iter() {
        if id != 0 {
            used.insert(id);
        }
    }
    let mut next_id = 1u64;
    let mut seen = std::collections::HashSet::with_capacity(stops_len);
    for slot in ids.iter_mut() {
        if *slot == 0 || !seen.insert(*slot) {
            while used.contains(&next_id) || seen.contains(&next_id) {
                next_id += 1;
            }
            *slot = next_id;
            used.insert(next_id);
            seen.insert(next_id);
            next_id += 1;
        }
    }
}

/// Sanitize and sort keyed stops while auto-assigning `1..=N` to any `id == 0` stops.
pub fn sanitize_keyed_stops(stops: &[KeyedGradientStop]) -> Vec<KeyedGradientStop> {
    if stops.is_empty() {
        return floral_spectral_stops()
            .into_iter()
            .enumerate()
            .map(|(i, s)| KeyedGradientStop {
                id: (i + 1) as u64,
                position: s.position,
                srgb: s.srgb,
            })
            .collect();
    }
    let mut ids: Vec<u64> = stops.iter().map(|s| s.id).collect();
    ensure_gradient_stop_ids(stops.len(), &mut ids);
    let mut cleaned: Vec<KeyedGradientStop> = stops
        .iter()
        .zip(ids)
        .map(|(s, id)| KeyedGradientStop {
            id,
            position: sanitize_f32(s.position, 0.0, 0.0, 1.0),
            srgb: s.srgb,
        })
        .collect();
    cleaned.sort_by(|a, b| a.position.total_cmp(&b.position));
    cleaned
}

/// Canonical schema IDs for all 48 numeric Spectral Phosphor parameters (V1-001).
pub const ALL_SPECTRAL_NUMERIC_IDS: [&str; 48] = [
    "background_spacing_px",
    "highlight_spacing_px",
    "line_width_px",
    "fine_width_px",
    "angle_deg",
    "coarse_phase_amplitude_rad",
    "fine_phase_amplitude_rad",
    "phase_amplitude_rad",
    "fine_gate_low",
    "fine_gate_high",
    "density_gamma",
    "density_mix",
    "pulse_duty",
    "edge_softness_px",
    "phase_offset_rad",
    "fine_phase_offset_rad",
    "guide_black",
    "guide_white",
    "guide_gamma",
    "guide_blur_px",
    "edge_mix",
    "background_trace_gain",
    "emission_gain",
    "core_whitening",
    "color_gamma",
    "jitter_px",
    "wander_px",
    "dropout",
    "stipple_amount",
    "stipple_density",
    "stipple_radius_px",
    "stipple_edge_mix",
    "ambient_dust",
    "jitter_scale_px",
    "wander_scale_px",
    "dropout_scale_px",
    "glow_strength",
    "glow_threshold",
    "glow_knee",
    "near_radius_px",
    "medium_radius_px",
    "wide_radius_px",
    "near_weight",
    "medium_weight",
    "wide_weight",
    "exposure_ev",
    "phase_speed_rad_s",
    "noise_speed_px_s",
];

/// Map any standalone or nested Spectral parameter alias to its canonical schema ID.
pub fn normalize_spectral_param_id(raw: &str) -> Option<&'static str> {
    match raw.trim() {
        "background_spacing_px" => Some("background_spacing_px"),
        "highlight_spacing_px" => Some("highlight_spacing_px"),
        "line_width_px" => Some("line_width_px"),
        "fine_width_px" => Some("fine_width_px"),
        "angle_deg" => Some("angle_deg"),
        "coarse_phase_amplitude_rad" => Some("coarse_phase_amplitude_rad"),
        "fine_phase_amplitude_rad" => Some("fine_phase_amplitude_rad"),
        "phase_amplitude_rad" => Some("phase_amplitude_rad"),
        "fine_gate_low" => Some("fine_gate_low"),
        "fine_gate_high" => Some("fine_gate_high"),
        "density_gamma" => Some("density_gamma"),
        "density_mix" => Some("density_mix"),
        "pulse_duty" => Some("pulse_duty"),
        "edge_softness_px" => Some("edge_softness_px"),
        "phase_offset_rad" => Some("phase_offset_rad"),
        "fine_phase_offset_rad" => Some("fine_phase_offset_rad"),
        "guide_black" | "guide.black" => Some("guide_black"),
        "guide_white" | "guide.white" => Some("guide_white"),
        "guide_gamma" | "guide.gamma" => Some("guide_gamma"),
        "guide_blur_px" | "guide.blur_px" => Some("guide_blur_px"),
        "edge_mix" | "guide.edge_mix" => Some("edge_mix"),
        "background_trace_gain" => Some("background_trace_gain"),
        "emission_gain" => Some("emission_gain"),
        "core_whitening" => Some("core_whitening"),
        "color_gamma" => Some("color_gamma"),
        "jitter_px" => Some("jitter_px"),
        "wander_px" => Some("wander_px"),
        "dropout" => Some("dropout"),
        "stipple_amount" => Some("stipple_amount"),
        "stipple_density" => Some("stipple_density"),
        "stipple_radius_px" => Some("stipple_radius_px"),
        "stipple_edge_mix" => Some("stipple_edge_mix"),
        "ambient_dust" => Some("ambient_dust"),
        "jitter_scale_px" => Some("jitter_scale_px"),
        "wander_scale_px" => Some("wander_scale_px"),
        "dropout_scale_px" => Some("dropout_scale_px"),
        "glow_strength" | "glow.strength" => Some("glow_strength"),
        "glow_threshold" | "glow.threshold" => Some("glow_threshold"),
        "glow_knee" | "glow.knee" => Some("glow_knee"),
        "near_radius_px" | "glow.near_radius_px" => Some("near_radius_px"),
        "medium_radius_px" | "glow.medium_radius_px" => Some("medium_radius_px"),
        "wide_radius_px" | "glow.wide_radius_px" => Some("wide_radius_px"),
        "near_weight" | "glow.near_weight" => Some("near_weight"),
        "medium_weight" | "glow.medium_weight" => Some("medium_weight"),
        "wide_weight" | "glow.wide_weight" => Some("wide_weight"),
        "exposure_ev" | "glow.exposure_ev" | "glow_exposure_ev" => Some("exposure_ev"),
        "phase_speed_rad_s" => Some("phase_speed_rad_s"),
        "noise_speed_px_s" => Some("noise_speed_px_s"),
        _ => None,
    }
}

/// Complete typed settings for Spectral Phosphor Modulation.
/// Lengths are expressed in reference pixels (at 800 px height) unless `absolute_pixels` is true.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpectralSettings {
    pub renderer_version: u32,
    pub mode: SpectralMode,
    pub diagnostic: SpectralDiagnostic,
    pub absolute_pixels: bool,

    // Carrier geometry
    pub background_spacing_px: f32,
    pub highlight_spacing_px: f32,
    pub angle_deg: f32,
    pub phase_offset_rad: f32,
    /// Optional independent fine-carrier phase offset for dual-carrier integer-cycle loops (MOT02).
    pub fine_phase_offset_rad: f32,
    pub phase_amplitude_rad: f32,
    pub coarse_phase_amplitude_rad: f32,
    pub fine_phase_amplitude_rad: f32,
    pub density_gamma: f32,
    pub density_mix: f32,
    pub phase_memory: PhaseMemory,
    pub fine_gate_low: f32,
    pub fine_gate_high: f32,
    pub line_width_px: f32,
    pub fine_width_px: f32,
    pub waveform: WaveformShape,
    pub pulse_duty: f32,
    pub edge_softness_px: f32,
    pub rgb_phase_offsets: [f32; 3],

    // Guide signal
    pub guide: GuideSettings,

    // Correlated signal imperfections & stipple
    pub jitter_px: f32,
    pub jitter_scale_px: f32,
    pub wander_px: f32,
    pub wander_scale_px: f32,
    pub dropout: f32,
    pub dropout_scale_px: f32,
    pub stipple_amount: f32,
    pub stipple_density: f32,
    pub stipple_radius_px: f32,
    pub stipple_edge_mix: f32,
    pub ambient_dust: f32,
    pub seed: String,

    // Colour & linear emission
    pub color_mode: ColorMapMode,
    pub gradient_interp: GradientInterp,
    pub gradient: Vec<GradientStop>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gradient_stop_ids: Vec<u64>,
    pub background_rgb: [u8; 3],
    pub monochrome_rgb: [u8; 3],
    pub background_trace_gain: f32,
    pub emission_gain: f32,
    pub core_whitening: f32,
    pub color_gamma: f32,

    // Linear multi-scale glow & display conversion
    pub glow: GlowSettings,

    // Time, alpha & sampling quality
    pub phase_speed_rad_s: f32,
    pub noise_motion: NoiseMotion,
    pub noise_speed_px_s: f32,
    pub alpha_policy: AlphaPolicy,
    pub sampling: SamplingQuality,
}

impl Default for SpectralSettings {
    fn default() -> Self {
        Self {
            renderer_version: 1,
            mode: SpectralMode::DualCarrier,
            diagnostic: SpectralDiagnostic::Final,
            absolute_pixels: false,
            background_spacing_px: 64.0,
            highlight_spacing_px: 4.5,
            angle_deg: 0.0,
            phase_offset_rad: 0.0,
            fine_phase_offset_rad: 0.0,
            phase_amplitude_rad: 8.0,
            coarse_phase_amplitude_rad: 3.0,
            fine_phase_amplitude_rad: 8.0,
            density_gamma: 1.7,
            density_mix: 0.8,
            phase_memory: PhaseMemory::Continuous,
            fine_gate_low: 0.12,
            fine_gate_high: 0.50,
            line_width_px: 1.1,
            fine_width_px: 0.8,
            waveform: WaveformShape::Crest,
            pulse_duty: 0.28,
            edge_softness_px: 0.5,
            rgb_phase_offsets: [0.0, 2.0, 4.0],
            guide: GuideSettings::default(),
            jitter_px: 0.45,
            jitter_scale_px: 1.8,
            wander_px: 1.2,
            wander_scale_px: 24.0,
            dropout: 0.16,
            dropout_scale_px: 2.0,
            stipple_amount: 0.35,
            stipple_density: 0.025,
            stipple_radius_px: 0.45,
            stipple_edge_mix: 0.30,
            ambient_dust: 0.0,
            seed: "42".to_string(),
            color_mode: ColorMapMode::Gradient,
            gradient_interp: GradientInterp::LinearRgb,
            gradient: floral_spectral_stops(),
            gradient_stop_ids: Vec::new(),
            background_rgb: [8, 4, 1],
            monochrome_rgb: [255, 173, 36],
            background_trace_gain: 0.65,
            emission_gain: 2.4,
            core_whitening: 0.35,
            color_gamma: 0.8,
            glow: GlowSettings::default(),
            phase_speed_rad_s: 0.0,
            noise_motion: NoiseMotion::Locked,
            noise_speed_px_s: 0.0,
            alpha_policy: AlphaPolicy::Preserve,
            sampling: SamplingQuality::Auto,
        }
    }
}

impl SpectralSettings {
    /// Strict validation that rejects NaN/Inf, unsorted or empty gradients, and invalid spans.
    pub fn validate_strict(&self) -> Result<Self, String> {
        let floats = [
            ("background_spacing_px", self.background_spacing_px),
            ("highlight_spacing_px", self.highlight_spacing_px),
            ("angle_deg", self.angle_deg),
            ("phase_offset_rad", self.phase_offset_rad),
            ("fine_phase_offset_rad", self.fine_phase_offset_rad),
            ("phase_amplitude_rad", self.phase_amplitude_rad),
            ("coarse_phase_amplitude_rad", self.coarse_phase_amplitude_rad),
            ("fine_phase_amplitude_rad", self.fine_phase_amplitude_rad),
            ("density_gamma", self.density_gamma),
            ("density_mix", self.density_mix),
            ("fine_gate_low", self.fine_gate_low),
            ("fine_gate_high", self.fine_gate_high),
            ("line_width_px", self.line_width_px),
            ("fine_width_px", self.fine_width_px),
            ("pulse_duty", self.pulse_duty),
            ("edge_softness_px", self.edge_softness_px),
            ("jitter_px", self.jitter_px),
            ("jitter_scale_px", self.jitter_scale_px),
            ("wander_px", self.wander_px),
            ("wander_scale_px", self.wander_scale_px),
            ("dropout", self.dropout),
            ("dropout_scale_px", self.dropout_scale_px),
            ("stipple_amount", self.stipple_amount),
            ("stipple_density", self.stipple_density),
            ("stipple_radius_px", self.stipple_radius_px),
            ("stipple_edge_mix", self.stipple_edge_mix),
            ("ambient_dust", self.ambient_dust),
            ("background_trace_gain", self.background_trace_gain),
            ("emission_gain", self.emission_gain),
            ("core_whitening", self.core_whitening),
            ("color_gamma", self.color_gamma),
            ("phase_speed_rad_s", self.phase_speed_rad_s),
            ("noise_speed_px_s", self.noise_speed_px_s),
            ("guide.black", self.guide.black),
            ("guide.white", self.guide.white),
            ("guide.gamma", self.guide.gamma),
            ("guide.blur_px", self.guide.blur_px),
            ("guide.edge_mix", self.guide.edge_mix),
            ("glow.threshold", self.glow.threshold),
            ("glow.knee", self.glow.knee),
            ("glow.strength", self.glow.strength),
            ("glow.near_radius_px", self.glow.near_radius_px),
            ("glow.medium_radius_px", self.glow.medium_radius_px),
            ("glow.wide_radius_px", self.glow.wide_radius_px),
            ("glow.near_weight", self.glow.near_weight),
            ("glow.medium_weight", self.glow.medium_weight),
            ("glow.wide_weight", self.glow.wide_weight),
            ("glow.exposure_ev", self.glow.exposure_ev),
        ];
        for (name, val) in floats {
            if !val.is_finite() {
                return Err(format!("Spectral parameter '{}' must be finite (got {})", name, val));
            }
        }
        if self.gradient.is_empty() {
            return Err("Spectral gradient must contain at least one stop".to_string());
        }
        for i in 0..self.gradient.len() {
            let p = self.gradient[i].position;
            if !p.is_finite() || p < 0.0 || p > 1.0 {
                return Err(format!("Gradient stop {} position {} out of [0, 1]", i, p));
            }
            if i > 0 && p < self.gradient[i - 1].position {
                return Err(format!(
                    "Gradient stops must be sorted in ascending order (stop {} at {} < stop {} at {})",
                    i,
                    p,
                    i - 1,
                    self.gradient[i - 1].position
                ));
            }
        }
        let (clean, _) = self.validated();
        Ok(clean)
    }

    /// Forgiving validation that clamps ranges, sorts stops, and returns warnings for UI display.
    pub fn validated(&self) -> (Self, Vec<String>) {
        let mut s = self.clone();
        let mut warnings = Vec::new();
        s.background_spacing_px = sanitize_f32(s.background_spacing_px, 64.0, 2.0, 256.0);
        s.highlight_spacing_px = sanitize_f32(s.highlight_spacing_px, 4.5, 2.0, 64.0);
        s.angle_deg = sanitize_f32(s.angle_deg, 0.0, -3600.0, 3600.0).rem_euclid(360.0);
        // Wrap phase offsets modulo TAU so unwrapped multi-turn animation curves NEVER clip at +/-PI (MOT02!)
        s.phase_offset_rad = if s.phase_offset_rad.is_finite() {
            s.phase_offset_rad.rem_euclid(std::f32::consts::TAU)
        } else {
            0.0
        };
        s.fine_phase_offset_rad = if s.fine_phase_offset_rad.is_finite() {
            s.fine_phase_offset_rad.rem_euclid(std::f32::consts::TAU)
        } else {
            0.0
        };
        s.phase_amplitude_rad = sanitize_f32(s.phase_amplitude_rad, 8.0, -150.0, 150.0);
        s.coarse_phase_amplitude_rad = sanitize_f32(s.coarse_phase_amplitude_rad, 3.0, -150.0, 150.0);
        s.fine_phase_amplitude_rad = sanitize_f32(s.fine_phase_amplitude_rad, 8.0, -150.0, 150.0);
        s.density_gamma = sanitize_f32(s.density_gamma, 1.7, 0.2, 4.0);
        s.density_mix = sanitize_f32(s.density_mix, 0.8, 0.0, 1.0);
        s.fine_gate_low = sanitize_f32(s.fine_gate_low, 0.12, 0.0, 0.98);
        s.fine_gate_high = sanitize_f32(s.fine_gate_high, 0.50, (s.fine_gate_low + 0.01).min(1.0), 1.0);
        s.line_width_px = sanitize_f32(s.line_width_px, 1.1, 0.25, 16.0);
        s.fine_width_px = sanitize_f32(s.fine_width_px, 0.8, 0.25, 12.0);
        s.pulse_duty = sanitize_f32(s.pulse_duty, 0.28, 0.02, 0.98);
        s.edge_softness_px = sanitize_f32(s.edge_softness_px, 0.5, 0.05, 4.0);
        for c in 0..3 {
            s.rgb_phase_offsets[c] = sanitize_f32(s.rgb_phase_offsets[c], c as f32 * 2.0, -TAU, TAU);
        }
        s.guide = s.guide.validated();
        s.jitter_px = sanitize_f32(s.jitter_px, 0.45, 0.0, 12.0);
        s.jitter_scale_px = sanitize_f32(s.jitter_scale_px, 1.8, 0.5, 64.0);
        s.wander_px = sanitize_f32(s.wander_px, 1.2, 0.0, 40.0);
        s.wander_scale_px = sanitize_f32(s.wander_scale_px, 24.0, 4.0, 256.0);
        s.dropout = sanitize_f32(s.dropout, 0.16, 0.0, 1.0);
        s.dropout_scale_px = sanitize_f32(s.dropout_scale_px, 2.0, 0.5, 64.0);
        s.stipple_amount = sanitize_f32(s.stipple_amount, 0.35, 0.0, 1.0);
        s.stipple_density = sanitize_f32(s.stipple_density, 0.025, 0.0, 0.25);
        s.stipple_radius_px = sanitize_f32(s.stipple_radius_px, 0.45, 0.15, 4.0);
        s.stipple_edge_mix = sanitize_f32(s.stipple_edge_mix, 0.30, 0.0, 1.0);
        s.ambient_dust = sanitize_f32(s.ambient_dust, 0.0, 0.0, 0.5);
        s.background_trace_gain = sanitize_f32(s.background_trace_gain, 0.65, 0.0, 6.0);
        s.emission_gain = sanitize_f32(s.emission_gain, 2.4, 0.0, 16.0);
        s.core_whitening = sanitize_f32(s.core_whitening, 0.35, 0.0, 1.0);
        s.color_gamma = sanitize_f32(s.color_gamma, 0.8, 0.2, 4.0);
        s.glow = s.glow.validated();
        s.phase_speed_rad_s = sanitize_f32(s.phase_speed_rad_s, 0.0, -40.0, 40.0);
        s.noise_speed_px_s = sanitize_f32(s.noise_speed_px_s, 0.0, -240.0, 240.0);
        if s.gradient.is_empty() {
            warnings.push("Empty spectral gradient replaced with default floral ramp".to_string());
            s.gradient = floral_spectral_stops();
            s.gradient_stop_ids.clear();
        }
        if !s.gradient_stop_ids.is_empty() {
            let mut ids = s.gradient_stop_ids.clone();
            ensure_gradient_stop_ids(s.gradient.len(), &mut ids);
            let mut paired: Vec<(GradientStop, u64)> = s
                .gradient
                .iter()
                .zip(ids)
                .map(|(st, id)| {
                    (
                        GradientStop {
                            position: sanitize_f32(st.position, 0.0, 0.0, 1.0),
                            srgb: st.srgb,
                        },
                        id,
                    )
                })
                .collect();
            paired.sort_by(|a, b| a.0.position.total_cmp(&b.0.position));
            s.gradient = paired.iter().map(|(st, _)| st.clone()).collect();
            s.gradient_stop_ids = paired.into_iter().map(|(_, id)| id).collect();
        } else {
            s.gradient = sanitize_stops(&s.gradient);
        }
        if s.mode == SpectralMode::RgbSpectral {
            warnings.push("RGB Spectral evaluates 3 independent phase fields (higher cost & chromatic interference)".to_string());
        }
        (s, warnings)
    }

    /// Return resolved `1..=N` stable stop IDs for `self.gradient`.
    pub fn resolved_stop_ids(&self) -> Vec<u64> {
        let mut ids = self.gradient_stop_ids.clone();
        ensure_gradient_stop_ids(self.gradient.len(), &mut ids);
        ids
    }

    /// Ensure `self.gradient_stop_ids` is populated with `1..=N` stable IDs.
    pub fn ensure_stop_ids(&mut self) {
        ensure_gradient_stop_ids(self.gradient.len(), &mut self.gradient_stop_ids);
    }

    /// Read any of the 48 numeric Spectral parameters (plus aliases), returning `(value, min, max)`.
    pub fn read_numeric_param(&self, raw_id: &str) -> Option<(f64, f64, f64)> {
        let id = normalize_spectral_param_id(raw_id)?;
        let out = match id {
            "background_spacing_px" => (self.background_spacing_px as f64, 2.0, 256.0),
            "highlight_spacing_px" => (self.highlight_spacing_px as f64, 1.5, 64.0),
            "line_width_px" => (self.line_width_px as f64, 0.25, 16.0),
            "fine_width_px" => (self.fine_width_px as f64, 0.25, 12.0),
            "angle_deg" => (self.angle_deg as f64, 0.0, 360.0),
            "coarse_phase_amplitude_rad" => (self.coarse_phase_amplitude_rad as f64, -150.0, 150.0),
            "fine_phase_amplitude_rad" => (self.fine_phase_amplitude_rad as f64, -150.0, 150.0),
            "phase_amplitude_rad" => (self.phase_amplitude_rad as f64, -150.0, 150.0),
            "fine_gate_low" => (self.fine_gate_low as f64, 0.0, 0.98),
            "fine_gate_high" => (self.fine_gate_high as f64, 0.01, 1.0),
            "density_gamma" => (self.density_gamma as f64, 0.2, 4.0),
            "density_mix" => (self.density_mix as f64, 0.0, 1.0),
            "pulse_duty" => (self.pulse_duty as f64, 0.02, 0.98),
            "edge_softness_px" => (self.edge_softness_px as f64, 0.05, 4.0),
            "phase_offset_rad" => (self.phase_offset_rad as f64, -std::f64::consts::PI, std::f64::consts::PI),
            "fine_phase_offset_rad" => (self.fine_phase_offset_rad as f64, -std::f64::consts::PI, std::f64::consts::PI),
            "guide_black" => (self.guide.black as f64, 0.0, 0.98),
            "guide_white" => (self.guide.white as f64, 0.01, 1.0),
            "guide_gamma" => (self.guide.gamma as f64, 0.2, 4.0),
            "guide_blur_px" => (self.guide.blur_px as f64, 0.0, 24.0),
            "edge_mix" => (self.guide.edge_mix as f64, 0.0, 1.0),
            "background_trace_gain" => (self.background_trace_gain as f64, 0.0, 6.0),
            "emission_gain" => (self.emission_gain as f64, 0.0, 16.0),
            "core_whitening" => (self.core_whitening as f64, 0.0, 1.0),
            "color_gamma" => (self.color_gamma as f64, 0.2, 4.0),
            "jitter_px" => (self.jitter_px as f64, 0.0, 16.0),
            "wander_px" => (self.wander_px as f64, 0.0, 40.0),
            "dropout" => (self.dropout as f64, 0.0, 1.0),
            "stipple_amount" => (self.stipple_amount as f64, 0.0, 2.0),
            "stipple_density" => (self.stipple_density as f64, 0.0, 0.25),
            "stipple_radius_px" => (self.stipple_radius_px as f64, 0.15, 4.0),
            "stipple_edge_mix" => (self.stipple_edge_mix as f64, 0.0, 1.0),
            "ambient_dust" => (self.ambient_dust as f64, 0.0, 0.5),
            "jitter_scale_px" => (self.jitter_scale_px as f64, 0.5, 64.0),
            "wander_scale_px" => (self.wander_scale_px as f64, 4.0, 256.0),
            "dropout_scale_px" => (self.dropout_scale_px as f64, 0.5, 64.0),
            "glow_strength" => (self.glow.strength as f64, 0.0, 8.0),
            "glow_threshold" => (self.glow.threshold as f64, 0.0, 4.0),
            "glow_knee" => (self.glow.knee as f64, 0.0, 2.0),
            "near_radius_px" => (self.glow.near_radius_px as f64, 0.25, 64.0),
            "medium_radius_px" => (self.glow.medium_radius_px as f64, 0.25, 96.0),
            "wide_radius_px" => (self.glow.wide_radius_px as f64, 0.25, 128.0),
            "near_weight" => (self.glow.near_weight as f64, 0.0, 2.0),
            "medium_weight" => (self.glow.medium_weight as f64, 0.0, 2.0),
            "wide_weight" => (self.glow.wide_weight as f64, 0.0, 2.0),
            "exposure_ev" => (self.glow.exposure_ev as f64, -4.0, 4.0),
            "phase_speed_rad_s" => (self.phase_speed_rad_s as f64, -40.0, 40.0),
            "noise_speed_px_s" => (self.noise_speed_px_s as f64, -240.0, 240.0),
            _ => return None,
        };
        Some(out)
    }

    /// Write any of the 48 numeric Spectral parameters (plus aliases), returning the clamped `f32` stored.
    pub fn write_numeric_param(&mut self, raw_id: &str, value: f64) -> Option<f32> {
        if !value.is_finite() {
            return None;
        }
        let id = normalize_spectral_param_id(raw_id)?;
        let vf = value as f32;
        let stored = match id {
            "background_spacing_px" => { let c = vf.clamp(2.0, 256.0); self.background_spacing_px = c; c }
            "highlight_spacing_px" => { let c = vf.clamp(1.5, 64.0); self.highlight_spacing_px = c; c }
            "line_width_px" => { let c = vf.clamp(0.25, 16.0); self.line_width_px = c; c }
            "fine_width_px" => { let c = vf.clamp(0.25, 12.0); self.fine_width_px = c; c }
            "angle_deg" => { self.angle_deg = vf; vf }
            "coarse_phase_amplitude_rad" => { let c = vf.clamp(-150.0, 150.0); self.coarse_phase_amplitude_rad = c; c }
            "fine_phase_amplitude_rad" => { let c = vf.clamp(-150.0, 150.0); self.fine_phase_amplitude_rad = c; c }
            "phase_amplitude_rad" => { let c = vf.clamp(-150.0, 150.0); self.phase_amplitude_rad = c; c }
            "fine_gate_low" => { let c = vf.clamp(0.0, 0.98); self.fine_gate_low = c; c }
            "fine_gate_high" => { let c = vf.clamp(0.01, 1.0); self.fine_gate_high = c; c }
            "density_gamma" => { let c = vf.clamp(0.2, 4.0); self.density_gamma = c; c }
            "density_mix" => { let c = vf.clamp(0.0, 1.0); self.density_mix = c; c }
            "pulse_duty" => { let c = vf.clamp(0.02, 0.98); self.pulse_duty = c; c }
            "edge_softness_px" => { let c = vf.clamp(0.05, 4.0); self.edge_softness_px = c; c }
            "phase_offset_rad" => { self.phase_offset_rad = vf; vf }
            "fine_phase_offset_rad" => { self.fine_phase_offset_rad = vf; vf }
            "guide_black" => { let c = vf.clamp(0.0, 0.98); self.guide.black = c; c }
            "guide_white" => { let c = vf.clamp(0.01, 1.0); self.guide.white = c; c }
            "guide_gamma" => { let c = vf.clamp(0.2, 4.0); self.guide.gamma = c; c }
            "guide_blur_px" => { let c = vf.clamp(0.0, 24.0); self.guide.blur_px = c; c }
            "edge_mix" => { let c = vf.clamp(0.0, 1.0); self.guide.edge_mix = c; c }
            "background_trace_gain" => { let c = vf.clamp(0.0, 6.0); self.background_trace_gain = c; c }
            "emission_gain" => { let c = vf.clamp(0.0, 16.0); self.emission_gain = c; c }
            "core_whitening" => { let c = vf.clamp(0.0, 1.0); self.core_whitening = c; c }
            "color_gamma" => { let c = vf.clamp(0.2, 4.0); self.color_gamma = c; c }
            "jitter_px" => { let c = vf.clamp(0.0, 16.0); self.jitter_px = c; c }
            "wander_px" => { let c = vf.clamp(0.0, 40.0); self.wander_px = c; c }
            "dropout" => { let c = vf.clamp(0.0, 1.0); self.dropout = c; c }
            "stipple_amount" => { let c = vf.clamp(0.0, 2.0); self.stipple_amount = c; c }
            "stipple_density" => { let c = vf.clamp(0.0, 0.25); self.stipple_density = c; c }
            "stipple_radius_px" => { let c = vf.clamp(0.15, 4.0); self.stipple_radius_px = c; c }
            "stipple_edge_mix" => { let c = vf.clamp(0.0, 1.0); self.stipple_edge_mix = c; c }
            "ambient_dust" => { let c = vf.clamp(0.0, 0.5); self.ambient_dust = c; c }
            "jitter_scale_px" => { let c = vf.clamp(0.5, 64.0); self.jitter_scale_px = c; c }
            "wander_scale_px" => { let c = vf.clamp(4.0, 256.0); self.wander_scale_px = c; c }
            "dropout_scale_px" => { let c = vf.clamp(0.5, 64.0); self.dropout_scale_px = c; c }
            "glow_strength" => { let c = vf.clamp(0.0, 8.0); self.glow.strength = c; c }
            "glow_threshold" => { let c = vf.clamp(0.0, 4.0); self.glow.threshold = c; c }
            "glow_knee" => { let c = vf.clamp(0.0, 2.0); self.glow.knee = c; c }
            "near_radius_px" => { let c = vf.clamp(0.25, 64.0); self.glow.near_radius_px = c; c }
            "medium_radius_px" => { let c = vf.clamp(0.25, 96.0); self.glow.medium_radius_px = c; c }
            "wide_radius_px" => { let c = vf.clamp(0.25, 128.0); self.glow.wide_radius_px = c; c }
            "near_weight" => { let c = vf.clamp(0.0, 2.0); self.glow.near_weight = c; c }
            "medium_weight" => { let c = vf.clamp(0.0, 2.0); self.glow.medium_weight = c; c }
            "wide_weight" => { let c = vf.clamp(0.0, 2.0); self.glow.wide_weight = c; c }
            "exposure_ev" => { let c = vf.clamp(-4.0, 4.0); self.glow.exposure_ev = c; c }
            "phase_speed_rad_s" => { let c = vf.clamp(-40.0, 40.0); self.phase_speed_rad_s = c; c }
            "noise_speed_px_s" => { let c = vf.clamp(-240.0, 240.0); self.noise_speed_px_s = c; c }
            _ => return None,
        };
        Some(stored)
    }

    /// Overlay evaluated numeric keyframes and choice strings from an EffectLayer onto this typed config.
    pub fn apply_layer_overrides(
        &mut self,
        nums: &HashMap<String, f32>,
        strs: &HashMap<String, String>,
    ) {
        let get_f = |k: &str| nums.get(k).copied();
        let get_f2 = |k1: &str, k2: &str| nums.get(k1).or_else(|| nums.get(k2)).copied();
        if let Some(v) = get_f("background_spacing_px") { self.background_spacing_px = v; }
        if let Some(v) = get_f("highlight_spacing_px") { self.highlight_spacing_px = v; }
        if let Some(v) = get_f("angle_deg") { self.angle_deg = v; }
        if let Some(v) = get_f("phase_offset_rad") { self.phase_offset_rad = v; }
        if let Some(v) = get_f("fine_phase_offset_rad") { self.fine_phase_offset_rad = v; }
        if let Some(v) = get_f("phase_amplitude_rad") { self.phase_amplitude_rad = v; }
        if let Some(v) = get_f("coarse_phase_amplitude_rad") { self.coarse_phase_amplitude_rad = v; }
        if let Some(v) = get_f("fine_phase_amplitude_rad") { self.fine_phase_amplitude_rad = v; }
        if let Some(v) = get_f("density_gamma") { self.density_gamma = v; }
        if let Some(v) = get_f("density_mix") { self.density_mix = v; }
        if let Some(v) = get_f("fine_gate_low") { self.fine_gate_low = v; }
        if let Some(v) = get_f("fine_gate_high") { self.fine_gate_high = v; }
        if let Some(v) = get_f("line_width_px") { self.line_width_px = v; }
        if let Some(v) = get_f("fine_width_px") { self.fine_width_px = v; }
        if let Some(v) = get_f("pulse_duty") { self.pulse_duty = v; }
        if let Some(v) = get_f("edge_softness_px") { self.edge_softness_px = v; }
        if let Some(v) = get_f2("guide_black", "guide.black") { self.guide.black = v; }
        if let Some(v) = get_f2("guide_white", "guide.white") { self.guide.white = v; }
        if let Some(v) = get_f2("guide_gamma", "guide.gamma") { self.guide.gamma = v; }
        if let Some(v) = get_f2("guide_blur_px", "guide.blur_px") { self.guide.blur_px = v; }
        if let Some(v) = get_f("invert_guide") { self.guide.invert = v >= 0.5; }
        if let Some(v) = get_f2("edge_mix", "guide.edge_mix") { self.guide.edge_mix = v; }
        if let Some(v) = get_f("jitter_px") { self.jitter_px = v; }
        if let Some(v) = get_f("jitter_scale_px") { self.jitter_scale_px = v; }
        if let Some(v) = get_f("wander_px") { self.wander_px = v; }
        if let Some(v) = get_f("wander_scale_px") { self.wander_scale_px = v; }
        if let Some(v) = get_f("dropout") { self.dropout = v; }
        if let Some(v) = get_f("dropout_scale_px") { self.dropout_scale_px = v; }
        if let Some(v) = get_f("stipple_amount") { self.stipple_amount = v; }
        if let Some(v) = get_f("stipple_density") { self.stipple_density = v; }
        if let Some(v) = get_f("stipple_radius_px") { self.stipple_radius_px = v; }
        if let Some(v) = get_f("stipple_edge_mix") { self.stipple_edge_mix = v; }
        if let Some(v) = get_f("ambient_dust") { self.ambient_dust = v; }
        if let Some(v) = get_f("background_trace_gain") { self.background_trace_gain = v; }
        if let Some(v) = get_f("emission_gain") { self.emission_gain = v; }
        if let Some(v) = get_f("core_whitening") { self.core_whitening = v; }
        if let Some(v) = get_f("color_gamma") { self.color_gamma = v; }
        if let Some(v) = get_f("glow_enabled") { self.glow.enabled = v >= 0.5; }
        if let Some(v) = get_f2("glow_threshold", "glow.threshold") { self.glow.threshold = v; }
        if let Some(v) = get_f2("glow_knee", "glow.knee") { self.glow.knee = v; }
        if let Some(v) = get_f2("glow_strength", "glow.strength") { self.glow.strength = v; }
        if let Some(v) = get_f2("near_radius_px", "glow.near_radius_px") { self.glow.near_radius_px = v; }
        if let Some(v) = get_f2("medium_radius_px", "glow.medium_radius_px") { self.glow.medium_radius_px = v; }
        if let Some(v) = get_f2("wide_radius_px", "glow.wide_radius_px") { self.glow.wide_radius_px = v; }
        if let Some(v) = get_f2("near_weight", "glow.near_weight") { self.glow.near_weight = v; }
        if let Some(v) = get_f2("medium_weight", "glow.medium_weight") { self.glow.medium_weight = v; }
        if let Some(v) = get_f2("wide_weight", "glow.wide_weight") { self.glow.wide_weight = v; }
        if let Some(v) = get_f2("exposure_ev", "glow.exposure_ev").or_else(|| get_f("glow_exposure_ev")) { self.glow.exposure_ev = v; }
        if let Some(v) = get_f("phase_speed_rad_s") { self.phase_speed_rad_s = v; }
        if let Some(v) = get_f("noise_speed_px_s") { self.noise_speed_px_s = v; }
        if let Some(v) = get_f("absolute_pixels") { self.absolute_pixels = v >= 0.5; }

        if let Some(v) = strs.get("mode") {
            self.mode = match v.as_str() {
                "phase_contours" => SpectralMode::PhaseContours,
                "adaptive_fm" => SpectralMode::AdaptiveFm,
                "rgb_spectral" => SpectralMode::RgbSpectral,
                _ => SpectralMode::DualCarrier,
            };
        }
        if let Some(v) = strs.get("diagnostic") {
            self.diagnostic = match v.as_str() {
                "guide" => SpectralDiagnostic::Guide,
                "phase_contours" => SpectralDiagnostic::PhaseContours,
                "density_map" => SpectralDiagnostic::DensityMap,
                "nyquist_overload" => SpectralDiagnostic::NyquistOverload,
                "emission_only" => SpectralDiagnostic::EmissionOnly,
                "glow_only" => SpectralDiagnostic::GlowOnly,
                _ => SpectralDiagnostic::Final,
            };
        }
        if let Some(v) = strs.get("waveform") {
            self.waveform = match v.as_str() {
                "pulse" => WaveformShape::Pulse,
                "triangle" => WaveformShape::Triangle,
                "sine" => WaveformShape::Sine,
                _ => WaveformShape::Crest,
            };
        }
        if let Some(v) = strs.get("phase_memory") {
            self.phase_memory = match v.as_str() {
                "leaky" => PhaseMemory::Leaky,
                _ => PhaseMemory::Continuous,
            };
        }
        if let Some(v) = strs.get("guide_source") {
            self.guide.source = match v.as_str() {
                "luma_linear" => GuideSource::LumaLinear,
                "red" => GuideSource::Red,
                "green" => GuideSource::Green,
                "blue" => GuideSource::Blue,
                "max_rgb" => GuideSource::MaxRgb,
                "edge_mag" => GuideSource::EdgeMag,
                "alpha" => GuideSource::Alpha,
                _ => GuideSource::Luma709,
            };
        }
        if let Some(v) = strs.get("color_mode") {
            self.color_mode = match v.as_str() {
                "source_rgb" => ColorMapMode::SourceRgb,
                "monochrome" => ColorMapMode::Monochrome,
                "channel_phase" => ColorMapMode::ChannelPhase,
                _ => ColorMapMode::Gradient,
            };
        }
        if let Some(v) = strs.get("gradient_interp") {
            self.gradient_interp = match v.as_str() {
                "ok_lab" | "oklab" => GradientInterp::OkLab,
                "stepped" => GradientInterp::Stepped,
                _ => GradientInterp::LinearRgb,
            };
        }
        if let Some(v) = strs.get("threshold_mode") {
            self.glow.threshold_mode = match v.as_str() {
                "luma" => ThresholdMode::Luma,
                "unthresholded" => ThresholdMode::Unthresholded,
                _ => ThresholdMode::MaxChannel,
            };
        }
        if let Some(v) = strs.get("tonemap") {
            self.glow.tonemap = match v.as_str() {
                "shoulder" => ToneMapMode::Shoulder,
                "legacy_clip" => ToneMapMode::LegacyClip,
                _ => ToneMapMode::PeakPreserving,
            };
        }
        if let Some(v) = strs.get("noise_motion") {
            self.noise_motion = match v.as_str() {
                "advected" => NoiseMotion::Advected,
                "animated" => NoiseMotion::Animated,
                _ => NoiseMotion::Locked,
            };
        }
        if let Some(v) = strs.get("alpha_policy") {
            self.alpha_policy = match v.as_str() {
                "opaque_canvas" => AlphaPolicy::OpaqueCanvas,
                "expanded_glow" => AlphaPolicy::ExpandedGlow,
                _ => AlphaPolicy::Preserve,
            };
        }
        if let Some(v) = strs.get("sampling") {
            self.sampling = match v.as_str() {
                "fast" => SamplingQuality::Fast,
                "ss2x2" => SamplingQuality::Ss2x2,
                "ss4x4" => SamplingQuality::Ss4x4,
                _ => SamplingQuality::Auto,
            };
        }
        if let Some(v) = strs.get("seed") {
            self.seed = v.clone();
        }
    }

    /// Populate flat numeric/string parameter maps from this typed settings object (for layer defaults).
    pub fn to_layer_maps(&self) -> (HashMap<String, f32>, HashMap<String, String>) {
        let mut nums = HashMap::new();
        nums.insert("background_spacing_px".into(), self.background_spacing_px);
        nums.insert("highlight_spacing_px".into(), self.highlight_spacing_px);
        nums.insert("angle_deg".into(), self.angle_deg);
        nums.insert("phase_offset_rad".into(), self.phase_offset_rad);
        nums.insert("fine_phase_offset_rad".into(), self.fine_phase_offset_rad);
        nums.insert("phase_amplitude_rad".into(), self.phase_amplitude_rad);
        nums.insert("coarse_phase_amplitude_rad".into(), self.coarse_phase_amplitude_rad);
        nums.insert("fine_phase_amplitude_rad".into(), self.fine_phase_amplitude_rad);
        nums.insert("density_gamma".into(), self.density_gamma);
        nums.insert("density_mix".into(), self.density_mix);
        nums.insert("fine_gate_low".into(), self.fine_gate_low);
        nums.insert("fine_gate_high".into(), self.fine_gate_high);
        nums.insert("line_width_px".into(), self.line_width_px);
        nums.insert("fine_width_px".into(), self.fine_width_px);
        nums.insert("pulse_duty".into(), self.pulse_duty);
        nums.insert("edge_softness_px".into(), self.edge_softness_px);
        nums.insert("guide_black".into(), self.guide.black);
        nums.insert("guide_white".into(), self.guide.white);
        nums.insert("guide_gamma".into(), self.guide.gamma);
        nums.insert("guide_blur_px".into(), self.guide.blur_px);
        nums.insert("invert_guide".into(), if self.guide.invert { 1.0 } else { 0.0 });
        nums.insert("edge_mix".into(), self.guide.edge_mix);
        nums.insert("jitter_px".into(), self.jitter_px);
        nums.insert("jitter_scale_px".into(), self.jitter_scale_px);
        nums.insert("wander_px".into(), self.wander_px);
        nums.insert("wander_scale_px".into(), self.wander_scale_px);
        nums.insert("dropout".into(), self.dropout);
        nums.insert("dropout_scale_px".into(), self.dropout_scale_px);
        nums.insert("stipple_amount".into(), self.stipple_amount);
        nums.insert("stipple_density".into(), self.stipple_density);
        nums.insert("stipple_radius_px".into(), self.stipple_radius_px);
        nums.insert("stipple_edge_mix".into(), self.stipple_edge_mix);
        nums.insert("ambient_dust".into(), self.ambient_dust);
        nums.insert("background_trace_gain".into(), self.background_trace_gain);
        nums.insert("emission_gain".into(), self.emission_gain);
        nums.insert("core_whitening".into(), self.core_whitening);
        nums.insert("color_gamma".into(), self.color_gamma);
        nums.insert("glow_enabled".into(), if self.glow.enabled { 1.0 } else { 0.0 });
        nums.insert("glow_threshold".into(), self.glow.threshold);
        nums.insert("glow_knee".into(), self.glow.knee);
        nums.insert("glow_strength".into(), self.glow.strength);
        nums.insert("near_radius_px".into(), self.glow.near_radius_px);
        nums.insert("medium_radius_px".into(), self.glow.medium_radius_px);
        nums.insert("wide_radius_px".into(), self.glow.wide_radius_px);
        nums.insert("near_weight".into(), self.glow.near_weight);
        nums.insert("medium_weight".into(), self.glow.medium_weight);
        nums.insert("wide_weight".into(), self.glow.wide_weight);
        nums.insert("exposure_ev".into(), self.glow.exposure_ev);
        nums.insert("phase_speed_rad_s".into(), self.phase_speed_rad_s);
        nums.insert("noise_speed_px_s".into(), self.noise_speed_px_s);
        nums.insert("absolute_pixels".into(), if self.absolute_pixels { 1.0 } else { 0.0 });

        let mut strs = HashMap::new();
        strs.insert(
            "mode".into(),
            match self.mode {
                SpectralMode::PhaseContours => "phase_contours",
                SpectralMode::AdaptiveFm => "adaptive_fm",
                SpectralMode::DualCarrier => "dual_carrier",
                SpectralMode::RgbSpectral => "rgb_spectral",
            }
            .into(),
        );
        strs.insert(
            "diagnostic".into(),
            match self.diagnostic {
                SpectralDiagnostic::Final => "final",
                SpectralDiagnostic::Guide => "guide",
                SpectralDiagnostic::PhaseContours => "phase_contours",
                SpectralDiagnostic::DensityMap => "density_map",
                SpectralDiagnostic::NyquistOverload => "nyquist_overload",
                SpectralDiagnostic::EmissionOnly => "emission_only",
                SpectralDiagnostic::GlowOnly => "glow_only",
            }
            .into(),
        );
        strs.insert(
            "waveform".into(),
            match self.waveform {
                WaveformShape::Crest => "crest",
                WaveformShape::Pulse => "pulse",
                WaveformShape::Triangle => "triangle",
                WaveformShape::Sine => "sine",
            }
            .into(),
        );
        strs.insert(
            "phase_memory".into(),
            match self.phase_memory {
                PhaseMemory::Continuous => "continuous",
                PhaseMemory::Leaky => "leaky",
            }
            .into(),
        );
        strs.insert(
            "guide_source".into(),
            match self.guide.source {
                GuideSource::Luma709 => "luma709",
                GuideSource::LumaLinear => "luma_linear",
                GuideSource::Red => "red",
                GuideSource::Green => "green",
                GuideSource::Blue => "blue",
                GuideSource::MaxRgb => "max_rgb",
                GuideSource::EdgeMag => "edge_mag",
                GuideSource::Alpha => "alpha",
            }
            .into(),
        );
        strs.insert(
            "color_mode".into(),
            match self.color_mode {
                ColorMapMode::Gradient => "gradient",
                ColorMapMode::SourceRgb => "source_rgb",
                ColorMapMode::Monochrome => "monochrome",
                ColorMapMode::ChannelPhase => "channel_phase",
            }
            .into(),
        );
        strs.insert(
            "gradient_interp".into(),
            match self.gradient_interp {
                GradientInterp::LinearRgb => "linear_rgb",
                GradientInterp::OkLab => "ok_lab",
                GradientInterp::Stepped => "stepped",
            }
            .into(),
        );
        strs.insert(
            "threshold_mode".into(),
            match self.glow.threshold_mode {
                ThresholdMode::MaxChannel => "max_channel",
                ThresholdMode::Luma => "luma",
                ThresholdMode::Unthresholded => "unthresholded",
            }
            .into(),
        );
        strs.insert(
            "tonemap".into(),
            match self.glow.tonemap {
                ToneMapMode::PeakPreserving => "peak_preserving",
                ToneMapMode::Shoulder => "shoulder",
                ToneMapMode::LegacyClip => "legacy_clip",
            }
            .into(),
        );
        strs.insert(
            "noise_motion".into(),
            match self.noise_motion {
                NoiseMotion::Locked => "locked",
                NoiseMotion::Advected => "advected",
                NoiseMotion::Animated => "animated",
            }
            .into(),
        );
        strs.insert(
            "alpha_policy".into(),
            match self.alpha_policy {
                AlphaPolicy::OpaqueCanvas => "opaque_canvas",
                AlphaPolicy::Preserve => "preserve",
                AlphaPolicy::ExpandedGlow => "expanded_glow",
            }
            .into(),
        );
        strs.insert(
            "sampling".into(),
            match self.sampling {
                SamplingQuality::Auto => "auto",
                SamplingQuality::Fast => "fast",
                SamplingQuality::Ss2x2 => "ss2x2",
                SamplingQuality::Ss4x4 => "ss4x4",
            }
            .into(),
        );
        strs.insert("seed".into(), self.seed.clone());
        (nums, strs)
    }

    // --- Built-in Spec §8 Preset Recipes ---

    pub fn preset_floral_spectral() -> Self {
        Self {
            alpha_policy: AlphaPolicy::OpaqueCanvas,
            ..Self::default()
        }
    }

    pub fn preset_amber_oscilloscope() -> Self {
        Self {
            mode: SpectralMode::PhaseContours,
            background_spacing_px: 16.0,
            line_width_px: 0.9,
            phase_amplitude_rad: 7.5,
            jitter_px: 0.12,
            wander_px: 0.4,
            dropout: 0.0,
            stipple_amount: 0.0,
            color_mode: ColorMapMode::Monochrome,
            monochrome_rgb: [255, 178, 42],
            background_rgb: [6, 4, 2],
            background_trace_gain: 0.55,
            emission_gain: 2.0,
            core_whitening: 0.25,
            alpha_policy: AlphaPolicy::OpaqueCanvas,
            glow: GlowSettings {
                enabled: true,
                threshold_mode: ThresholdMode::MaxChannel,
                threshold: 0.20,
                knee: 0.15,
                strength: 0.95,
                near_radius_px: 2.2,
                medium_radius_px: 5.0,
                wide_radius_px: 12.0,
                near_weight: 0.85,
                medium_weight: 0.15,
                wide_weight: 0.0,
                exposure_ev: 0.0,
                tonemap: ToneMapMode::PeakPreserving,
                tint: [255, 220, 160],
            },
            ..Self::default()
        }
    }

    pub fn preset_electric_engraving() -> Self {
        Self {
            mode: SpectralMode::AdaptiveFm,
            background_spacing_px: 24.0,
            highlight_spacing_px: 3.0,
            density_gamma: 2.0,
            density_mix: 1.0,
            phase_amplitude_rad: 2.5,
            line_width_px: 0.9,
            jitter_px: 0.15,
            wander_px: 0.3,
            dropout: 0.05,
            stipple_amount: 0.0,
            color_mode: ColorMapMode::Monochrome,
            monochrome_rgb: [242, 245, 255],
            background_rgb: [4, 4, 8],
            background_trace_gain: 0.45,
            emission_gain: 1.8,
            core_whitening: 0.15,
            alpha_policy: AlphaPolicy::OpaqueCanvas,
            glow: GlowSettings {
                enabled: true,
                threshold_mode: ThresholdMode::MaxChannel,
                threshold: 0.35,
                knee: 0.15,
                strength: 0.45,
                near_radius_px: 1.6,
                medium_radius_px: 4.0,
                wide_radius_px: 10.0,
                near_weight: 1.0,
                medium_weight: 0.0,
                wide_weight: 0.0,
                exposure_ev: 0.0,
                tonemap: ToneMapMode::Shoulder,
                tint: [255, 255, 255],
            },
            ..Self::default()
        }
    }

    pub fn preset_rgb_interference() -> Self {
        Self {
            mode: SpectralMode::RgbSpectral,
            background_spacing_px: 12.0,
            phase_amplitude_rad: 10.0,
            rgb_phase_offsets: [0.0, 2.0, 4.0],
            line_width_px: 1.0,
            jitter_px: 0.25,
            wander_px: 0.8,
            dropout: 0.04,
            stipple_amount: 0.10,
            color_mode: ColorMapMode::ChannelPhase,
            background_rgb: [3, 3, 6],
            background_trace_gain: 0.40,
            emission_gain: 2.1,
            core_whitening: 0.20,
            alpha_policy: AlphaPolicy::OpaqueCanvas,
            glow: GlowSettings {
                enabled: true,
                threshold_mode: ThresholdMode::MaxChannel,
                threshold: 0.25,
                knee: 0.15,
                strength: 0.65,
                near_radius_px: 2.0,
                medium_radius_px: 6.0,
                wide_radius_px: 14.0,
                near_weight: 0.65,
                medium_weight: 0.25,
                wide_weight: 0.10,
                exposure_ev: 0.0,
                tonemap: ToneMapMode::PeakPreserving,
                tint: [255, 255, 255],
            },
            ..Self::default()
        }
    }

    pub fn preset_violet_phosphor() -> Self {
        Self {
            mode: SpectralMode::DualCarrier,
            background_spacing_px: 40.0,
            highlight_spacing_px: 6.0,
            line_width_px: 1.05,
            fine_width_px: 0.85,
            coarse_phase_amplitude_rad: 2.5,
            fine_phase_amplitude_rad: 7.0,
            stipple_amount: 0.15,
            stipple_density: 0.015,
            dropout: 0.08,
            color_mode: ColorMapMode::Gradient,
            gradient: vec![
                GradientStop { position: 0.00, srgb: [108, 62, 230] },
                GradientStop { position: 0.55, srgb: [194, 86, 255] },
                GradientStop { position: 1.00, srgb: [242, 224, 255] },
            ],
            background_rgb: [6, 3, 12],
            background_trace_gain: 0.55,
            emission_gain: 2.2,
            core_whitening: 0.30,
            alpha_policy: AlphaPolicy::OpaqueCanvas,
            glow: GlowSettings {
                enabled: true,
                threshold_mode: ThresholdMode::MaxChannel,
                threshold: 0.20,
                knee: 0.20,
                strength: 1.15,
                near_radius_px: 2.2,
                medium_radius_px: 7.0,
                wide_radius_px: 20.0,
                near_weight: 0.55,
                medium_weight: 0.30,
                wide_weight: 0.15,
                exposure_ev: 0.0,
                tonemap: ToneMapMode::PeakPreserving,
                tint: [235, 210, 255],
            },
            ..Self::default()
        }
    }

    pub fn preset_analog_broadcast() -> Self {
        Self {
            mode: SpectralMode::PhaseContours,
            background_spacing_px: 28.0,
            line_width_px: 1.25,
            phase_amplitude_rad: 11.0,
            guide: GuideSettings {
                blur_px: 3.0,
                ..GuideSettings::default()
            },
            wander_px: 2.0,
            wander_scale_px: 36.0,
            jitter_px: 0.35,
            dropout: 0.06,
            stipple_amount: 0.0,
            phase_speed_rad_s: 1.0,
            noise_motion: NoiseMotion::Advected,
            noise_speed_px_s: 18.0,
            color_mode: ColorMapMode::Gradient,
            gradient: vec![
                GradientStop { position: 0.00, srgb: [36, 178, 196] },
                GradientStop { position: 0.50, srgb: [94, 240, 216] },
                GradientStop { position: 1.00, srgb: [236, 255, 250] },
            ],
            background_rgb: [4, 10, 12],
            background_trace_gain: 0.50,
            emission_gain: 2.0,
            core_whitening: 0.25,
            alpha_policy: AlphaPolicy::OpaqueCanvas,
            ..Self::default()
        }
    }
}

// ---------------------------------------------------------------------------
// Phase Field Integration (Shared Pure Math — Unwrapped f64 until Coverage!)
// ---------------------------------------------------------------------------

#[inline]
fn sample_plane_bilinear(plane: &[f32], w: usize, h: usize, x: f32, y: f32) -> f32 {
    let cx = x.clamp(0.0, (w - 1) as f32);
    let cy = y.clamp(0.0, (h - 1) as f32);
    let x0 = cx.floor() as usize;
    let y0 = cy.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = cx - x0 as f32;
    let fy = cy - y0 as f32;
    let v00 = plane[y0 * w + x0];
    let v10 = plane[y0 * w + x1];
    let v01 = plane[y1 * w + x0];
    let v11 = plane[y1 * w + x1];
    let top = v00 * (1.0 - fx) + v10 * fx;
    let bot = v01 * (1.0 - fx) + v11 * fx;
    top * (1.0 - fy) + bot * fy
}

#[inline]
fn sample_phase_f64_bilinear(plane: &[f64], w: usize, h: usize, x: f64, y: f64) -> f64 {
    let cx = x.clamp(0.0, (w - 1) as f64);
    let cy = y.clamp(0.0, (h - 1) as f64);
    let x0 = cx.floor() as usize;
    let y0 = cy.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = cx - x0 as f64;
    let fy = cy - y0 as f64;
    let v00 = plane[y0 * w + x0];
    let v10 = plane[y0 * w + x1];
    let v01 = plane[y1 * w + x0];
    let v11 = plane[y1 * w + x1];
    let top = v00 * (1.0 - fx) + v10 * fx;
    let bot = v01 * (1.0 - fx) + v11 * fx;
    top * (1.0 - fy) + bot * fy
}

/// Integrate 1D local angular frequency along a line of guide values in f64 (Spec §5.3).
fn integrate_1d(
    guide_line: &[f32],
    out: &mut [f64],
    p_bg: f64,
    p_fg: f64,
    gamma: f64,
    mix: f64,
    memory: PhaseMemory,
) {
    if guide_line.is_empty() {
        return;
    }
    let f0 = std::f64::consts::TAU / p_bg.max(1.0);
    let f1 = std::f64::consts::TAU / p_fg.max(1.0);
    let omega = |v: f32| -> f64 {
        let g = (v.clamp(0.0, 1.0) as f64).powf(gamma) * mix;
        f0 + (f1 - f0) * g
    };
    match memory {
        PhaseMemory::Continuous => {
            let mut acc = 0.5 * omega(guide_line[0]);
            out[0] = acc;
            for i in 1..guide_line.len() {
                acc += 0.5 * (omega(guide_line[i - 1]) + omega(guide_line[i]));
                out[i] = acc;
            }
        }
        PhaseMemory::Leaky => {
            let decay = (-1.0 / (2.0 * p_bg.max(2.0))).exp();
            let mut excess = 0.5 * (omega(guide_line[0]) - f0);
            out[0] = 0.5 * f0 + excess;
            for i in 1..guide_line.len() {
                let d_excess = 0.5 * ((omega(guide_line[i - 1]) - f0) + (omega(guide_line[i]) - f0));
                excess = excess * decay + d_excess;
                out[i] = (i as f64 + 0.5) * f0 + excess;
            }
        }
    }
}

/// Build an unwrapped Adaptive FM phase field for ANY angle_deg without ever wrapping before interpolation.
fn build_adaptive_fm_phase(
    guide: &[f32],
    w: usize,
    h: usize,
    p_bg: f64,
    p_fg: f64,
    gamma: f64,
    mix: f64,
    angle_deg: f32,
    memory: PhaseMemory,
) -> Vec<f64> {
    let a = angle_deg.rem_euclid(360.0);
    let n = w * h;

    // Fast exact axis-aligned paths (0° / 180° = horizontal traces integrating along Y; 90° / 270° along X)
    if (a - 0.0).abs() < 1e-3 || (a - 360.0).abs() < 1e-3 || (a - 180.0).abs() < 1e-3 {
        let flip = (a - 180.0).abs() < 1e-3;
        // Compute columns in parallel then transpose into row-major phase buffer
        let cols: Vec<Vec<f64>> = (0..w)
            .into_par_iter()
            .map(|x| {
                let mut col_g = vec![0.0f32; h];
                let mut col_p = vec![0.0f64; h];
                for y in 0..h {
                    let sy = if flip { h - 1 - y } else { y };
                    col_g[y] = guide[sy * w + x];
                }
                integrate_1d(&col_g, &mut col_p, p_bg, p_fg, gamma, mix, memory);
                // Re-centre origin at vertical middle so phase stays anchored around image centre
                let mid = col_p[h / 2];
                for v in &mut col_p {
                    *v -= mid;
                }
                if flip {
                    col_p.reverse();
                }
                col_p
            })
            .collect();
        let mut phase = vec![0.0f64; n];
        phase.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
            for x in 0..w {
                row[x] = cols[x][y];
            }
        });
        return phase;
    }

    if (a - 90.0).abs() < 1e-3 || (a - 270.0).abs() < 1e-3 {
        let flip = (a - 90.0).abs() < 1e-3; // n = (-sin 90, cos 90) = (-1, 0)
        let mut phase = vec![0.0f64; n];
        phase.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
            let mut line_g = vec![0.0f32; w];
            let mut line_p = vec![0.0f64; w];
            for x in 0..w {
                let sx = if flip { w - 1 - x } else { x };
                line_g[x] = guide[y * w + sx];
            }
            integrate_1d(&line_g, &mut line_p, p_bg, p_fg, gamma, mix, memory);
            let mid = line_p[w / 2];
            for v in &mut line_p {
                *v -= mid;
            }
            if flip {
                line_p.reverse();
            }
            row.copy_from_slice(&line_p);
        });
        return phase;
    }

    // General angle: resample guide into padded rotated carrier space (t, n), integrate along n in f64,
    // and bilinearly sample UNWRAPPED phase back into image space (Spec §5.3).
    let rad = (a as f64).to_radians();
    let cos_a = rad.cos();
    let sin_a = rad.sin();
    // Tangent t = (cos_a, sin_a), Normal n = (-sin_a, cos_a)
    let ox = w as f64 * 0.5;
    let oy = h as f64 * 0.5;
    let half_ext = ((w as f64).hypot(h as f64) * 0.5).ceil() + 3.0;
    let gdim = (half_ext * 2.0) as usize + 1;

    let cols: Vec<Vec<f64>> = (0..gdim)
        .into_par_iter()
        .map(|u| {
            let t_coord = u as f64 - half_ext;
            let mut col_g = vec![0.0f32; gdim];
            let mut col_p = vec![0.0f64; gdim];
            for v in 0..gdim {
                let n_coord = v as f64 - half_ext;
                let sx = ox + t_coord * cos_a - n_coord * sin_a - 0.5;
                let sy = oy + t_coord * sin_a + n_coord * cos_a - 0.5;
                col_g[v] = sample_plane_bilinear(guide, w, h, sx as f32, sy as f32);
            }
            integrate_1d(&col_g, &mut col_p, p_bg, p_fg, gamma, mix, memory);
            let mid = col_p[gdim / 2];
            for val in &mut col_p {
                *val -= mid;
            }
            col_p
        })
        .collect();

    // Flatten carrier grid (u = tangent, v = normal) for bilinear sampling
    let mut rot_phase = vec![0.0f64; gdim * gdim];
    for u in 0..gdim {
        for v in 0..gdim {
            rot_phase[v * gdim + u] = cols[u][v];
        }
    }

    let mut phase = vec![0.0f64; n];
    phase.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
        let dy = (y as f64 + 0.5) - oy;
        for x in 0..w {
            let dx = (x as f64 + 0.5) - ox;
            let t_coord = dx * cos_a + dy * sin_a + half_ext;
            let n_coord = -dx * sin_a + dy * cos_a + half_ext;
            row[x] = sample_phase_f64_bilinear(&rot_phase, gdim, gdim, t_coord, n_coord);
        }
    });
    phase
}

/// Evaluate geometric trace coverage from unwrapped phase + local gradient (Spec §5.5).
/// Integrated coverage across a flat period equals `full_width` accurately even for subpixel lines!
#[inline]
pub fn trace_coverage_waveform(
    phi: f64,
    dx: f32,
    dy: f32,
    full_width: f32,
    edge: f32,
    waveform: WaveformShape,
    pulse_duty: f32,
) -> f32 {
    let dphase = ((phi + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI) as f32;
    let grad = dx.hypot(dy);
    match waveform {
        WaveformShape::Crest => {
            if grad < 1e-5 {
                return if dphase.abs() < 1e-4 { 1.0 } else { 0.0 };
            }
            let dist = dphase.abs() / grad;
            let half_w = full_width * 0.5;
            let lo = (half_w - edge).max(0.0);
            let hi = half_w + edge;
            let raw = 1.0 - smoothstep(lo, hi, dist);
            // Energy-preserving scaling for subpixel widths (prevents artificially fat hairlines!)
            let eff_area = lo + hi;
            if eff_area > full_width + 1e-4 {
                raw * (full_width / eff_area)
            } else {
                raw
            }
        }
        WaveformShape::Pulse => {
            let norm = dphase.abs() / PI; // 0 at crest, 1 at trough
            let half_duty = pulse_duty.clamp(0.02, 0.98);
            let aa = (grad * edge / PI).clamp(0.005, 0.25);
            1.0 - smoothstep((half_duty - aa).max(0.0), (half_duty + aa).min(1.0), norm)
        }
        WaveformShape::Triangle => {
            let tri = (1.0 - dphase.abs() / PI).clamp(0.0, 1.0);
            let power = (4.0 / full_width.max(0.25)).clamp(0.5, 10.0);
            tri.powf(power)
        }
        WaveformShape::Sine => {
            let s = (0.5 + 0.5 * dphase.cos()).clamp(0.0, 1.0);
            let power = (3.5 / full_width.max(0.25)).clamp(0.5, 10.0);
            s.powf(power)
        }
    }
}

/// Evaluate pixel coverage with optional adaptive or fixed supersampling of unwrapped phase.
#[inline]
fn eval_phase_coverage(
    phase: &[f64],
    w: usize,
    h: usize,
    x: usize,
    y: usize,
    full_width: f32,
    edge: f32,
    waveform: WaveformShape,
    pulse_duty: f32,
    sampling: SamplingQuality,
) -> (f32, f32) {
    let idx = y * w + x;
    let phi = phase[idx];
    // Central differences on unwrapped phase (one-sided at borders)
    let dx = if w <= 1 {
        0.0
    } else if x == 0 {
        (phase[idx + 1] - phi) as f32
    } else if x == w - 1 {
        (phi - phase[idx - 1]) as f32
    } else {
        (0.5 * (phase[idx + 1] - phase[idx - 1])) as f32
    };
    let dy = if h <= 1 {
        0.0
    } else if y == 0 {
        (phase[idx + w] - phi) as f32
    } else if y == h - 1 {
        (phi - phase[idx - w]) as f32
    } else {
        (0.5 * (phase[idx + w] - phase[idx - w])) as f32
    };
    let grad = dx.hypot(dy);

    let ss_n: usize = match sampling {
        SamplingQuality::Fast => 1,
        SamplingQuality::Ss2x2 => 2,
        SamplingQuality::Ss4x4 => 4,
        SamplingQuality::Auto => {
            if grad > PI * 1.10 {
                4
            } else if grad > PI * 0.55 {
                2
            } else {
                1
            }
        }
    };

    if ss_n == 1 {
        let cov = trace_coverage_waveform(phi, dx, dy, full_width, edge, waveform, pulse_duty);
        return (cov, grad);
    }

    let step = 1.0 / ss_n as f64;
    let start = -0.5 + 0.5 * step;
    let mut acc = 0.0f32;
    for sy in 0..ss_n {
        let oy = y as f64 + start + sy as f64 * step;
        for sx in 0..ss_n {
            let ox = x as f64 + start + sx as f64 * step;
            let sphi = sample_phase_f64_bilinear(phase, w, h, ox, oy);
            acc += trace_coverage_waveform(sphi, dx, dy, full_width, edge, waveform, pulse_duty);
        }
    }
    let mut cov = acc / (ss_n * ss_n) as f32;
    // Gentle Nyquist band-limit blend when spatial frequency strongly exceeds Nyquist (> 1.4*PI rad/px)
    if grad > PI * 1.4 && waveform == WaveformShape::Crest {
        let avg_duty = (full_width * grad / TAU).clamp(0.0, 0.85);
        let fade = smoothstep(PI * 1.4, PI * 2.5, grad);
        cov = cov * (1.0 - fade) + avg_duty * fade;
    }
    (cov, grad)
}

/// Helper: build correlated noise displacement field in pixels (wander + jitter) with 2 independent seeded streams.
fn compute_phase_noise_px(
    w: usize,
    h: usize,
    s: &SpectralSettings,
    length_scale: f32,
    ctx: &RenderContext,
    base_seed: u64,
) -> (Vec<f32>, Vec<f32>) {
    let n = w * h;
    let need_disp = s.wander_px > 1e-4 || s.jitter_px > 1e-4;
    let need_drop = s.dropout > 1e-4;
    if !need_disp && !need_drop {
        return (vec![0.0; n], vec![1.0; n]);
    }

    let seed_wander = base_seed ^ 0x9E37_79B9_7F4A_7C15;
    let seed_jitter = base_seed ^ 0xBF58_476D_1CE4_E5B9;
    let seed_drop = base_seed ^ 0x94D0_49BB_1331_11EB;

    let (adv_x, adv_y, anim_salt) = match s.noise_motion {
        NoiseMotion::Locked => (0.0f32, 0.0f32, 0u64),
        NoiseMotion::Advected => {
            let shift = (s.noise_speed_px_s as f64 * ctx.time_seconds) as f32;
            let rad = s.angle_deg.to_radians();
            (shift * rad.cos(), shift * rad.sin(), 0u64)
        }
        NoiseMotion::Animated => {
            let tick = (ctx.time_seconds * 24.0).floor() as i64 as u64;
            (0.0, 0.0, tick.wrapping_mul(0x517C_C1B7_2722_0A95))
        }
    };

    let w_scale = (s.wander_scale_px * length_scale).max(1.0);
    let j_scale = (s.jitter_scale_px * length_scale).max(0.5);
    let d_scale = (s.dropout_scale_px * length_scale).max(0.5);
    let w_amp = s.wander_px * length_scale;
    let j_amp = s.jitter_px * length_scale;

    let mut disp_px = vec![0.0f32; n];
    let mut drop_mul = vec![1.0f32; n];

    if need_disp {
        disp_px.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
            let fy = y as f32 + adv_y;
            for x in 0..w {
                let fx = x as f32 + adv_x;
                let mut d = 0.0f32;
                if w_amp > 1e-4 {
                    // Anisotropic broad wander (longer along trace)
                    d += w_amp * smooth_value_noise_2d(fx / (w_scale * 1.4), fy / w_scale, seed_wander ^ anim_salt);
                }
                if j_amp > 1e-4 {
                    d += j_amp * smooth_value_noise_2d(fx / j_scale, fy / j_scale, seed_jitter ^ anim_salt);
                }
                row[x] = d;
            }
        });
    }

    if need_drop {
        let eps = 0.08f32;
        drop_mul.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
            let fy = (y as f32 + adv_y) / d_scale;
            for x in 0..w {
                let fx = (x as f32 + adv_x) / d_scale;
                let n01 = 0.5 + 0.5 * smooth_value_noise_2d(fx, fy, seed_drop ^ anim_salt);
                // Soft dropout gate: 1 where signal survives, near-0 in dropped segments
                row[x] = smoothstep((s.dropout - eps).max(0.0), (s.dropout + eps).min(1.0), n01);
            }
        });
    }

    (disp_px, drop_mul)
}

/// Separate reference-space Stipple particle emission pass (Spec §5.7).
fn add_stipple_emission(
    emission: &mut [[f32; 3]],
    guide: &[f32],
    edges: &[f32],
    src_rgba: &[u8],
    w: usize,
    h: usize,
    s: &SpectralSettings,
    length_scale: f32,
    grad_lut: &CompiledGradient,
    mono_lin: [f32; 3],
    base_seed: u64,
    ctx: &RenderContext,
) {
    if s.stipple_amount <= 1e-4 || s.stipple_density <= 1e-5 {
        return;
    }
    let cell_ref = 3.0f32;
    let cell_px = (cell_ref * length_scale).max(1.5);
    let r_px = (s.stipple_radius_px * length_scale).max(0.35);
    let p_base = 1.0 - (-s.stipple_density * cell_ref * cell_ref).exp();
    let seed_st = base_seed ^ 0xD6E8_FEB8_6659_FD93;
    let anim_salt = match s.noise_motion {
        NoiseMotion::Animated => ((ctx.time_seconds * 24.0).floor() as i64 as u64)
            .wrapping_mul(0x2545_F491_4F6C_DD1D),
        _ => 0u64,
    };
    let adv_x = if s.noise_motion == NoiseMotion::Advected {
        (s.noise_speed_px_s as f64 * ctx.time_seconds) as f32
    } else {
        0.0
    };
    let cell_search = ((r_px + 1.0) / cell_px).ceil().clamp(1.0, 2.0) as i32;

    emission.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
        let py = y as f32 + 0.5;
        let cy0 = (py / cell_px).floor() as i32;
        for x in 0..w {
            let px = x as f32 + 0.5;
            let cx0 = ((px + adv_x) / cell_px).floor() as i32;
            let mut best_cov = 0.0f32;
            let mut best_col = [0.0f32; 3];

            for dy in -cell_search..=cell_search {
                let cy = cy0 + dy;
                for dx in -cell_search..=cell_search {
                    let cx = cx0 + dx;
                    let h0 = krita_noise_2d(cx, cy, seed_st ^ anim_salt);
                    let h1 = krita_noise_2d(cx.wrapping_mul(31).wrapping_add(7), cy.wrapping_mul(17), seed_st ^ 0x12345 ^ anim_salt);
                    let h2 = krita_noise_2d(cx.wrapping_mul(13), cy.wrapping_mul(29).wrapping_add(3), seed_st ^ 0x6789A ^ anim_salt);

                    let cand_x = (cx as f32 + 0.15 + 0.70 * h1) * cell_px - adv_x;
                    let cand_y = (cy as f32 + 0.15 + 0.70 * h2) * cell_px;
                    let dist = (px - cand_x).hypot(py - cand_y);
                    if dist > r_px + 0.75 {
                        continue;
                    }
                    let sx = (cand_x.round() as i32).clamp(0, w as i32 - 1) as usize;
                    let sy = (cand_y.round() as i32).clamp(0, h as i32 - 1) as usize;
                    let si = sy * w + sx;
                    let l_val = guide[si];
                    let e_val = edges[si];

                    let midtone_gate = smoothstep(0.03, 0.18, l_val) * (1.0 - smoothstep(0.55, 0.90, l_val));
                    let gate = (midtone_gate * (1.0 - s.stipple_edge_mix) + e_val * s.stipple_edge_mix)
                        .max(s.ambient_dust);
                    let accept_p = (p_base * gate * s.stipple_amount).clamp(0.0, 1.0);
                    if h0 >= accept_p {
                        continue;
                    }

                    let cov = 1.0 - smoothstep((r_px * 0.45).max(0.0), r_px + 0.55, dist);
                    if cov > best_cov {
                        best_cov = cov;
                        let col = sample_emission_color(s, grad_lut, mono_lin, l_val, (sx + sy) as f64 * 0.25, src_rgba, si);
                        best_col = col;
                    }
                }
            }

            if best_cov > 1e-4 {
                let white_mix = s.core_whitening * best_cov * best_cov * best_cov;
                let gain = s.emission_gain * 1.15 * best_cov;
                for c in 0..3 {
                    row[x][c] += (best_col[c] * (1.0 - white_mix) + white_mix) * gain;
                }
            }
        }
    });
}

#[inline]
fn sample_emission_color(
    s: &SpectralSettings,
    grad_lut: &CompiledGradient,
    mono_lin: [f32; 3],
    guide_val: f32,
    phase_val: f64,
    src_rgba: &[u8],
    pixel_idx: usize,
) -> [f32; 3] {
    match s.color_mode {
        ColorMapMode::Gradient => {
            grad_lut.sample_linear(guide_val.clamp(0.0, 1.0).powf(s.color_gamma))
        }
        ColorMapMode::ChannelPhase => {
            // Unwrapped crest-index / slow phase trend colour cycling (Spec §5.8)
            let cycle = (phase_val / (6.0 * std::f64::consts::TAU)).rem_euclid(1.0) as f32;
            let tri = if cycle < 0.5 { cycle * 2.0 } else { (1.0 - cycle) * 2.0 };
            let t = (0.55 * tri + 0.45 * guide_val.clamp(0.0, 1.0)).powf(s.color_gamma);
            grad_lut.sample_linear(t)
        }
        ColorMapMode::Monochrome => mono_lin,
        ColorMapMode::SourceRgb => {
            let o = pixel_idx * 4;
            [
                srgb_to_linear(src_rgba[o] as f32 / 255.0),
                srgb_to_linear(src_rgba[o + 1] as f32 / 255.0),
                srgb_to_linear(src_rgba[o + 2] as f32 / 255.0),
            ]
        }
    }
}

/// Strictly validated Spectral Phosphor entry point returning `Result<Vec<u8>, String>`.
pub fn try_render_spectral(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    settings: &SpectralSettings,
    ctx: &RenderContext,
) -> Result<Vec<u8>, String> {
    if w == 0 || h == 0 {
        return Err(format!("Invalid frame dimensions {}x{}", w, h));
    }
    let pixels = (w as u64)
        .checked_mul(h as u64)
        .ok_or_else(|| "Dimension multiplication overflow".to_string())?;
    if pixels > MAX_PIXELS {
        return Err(format!(
            "Image size {}x{} ({} px) exceeds Spectral Phosphor safety cap ({} px)",
            w, h, pixels, MAX_PIXELS
        ));
    }
    let expected_len = (pixels as usize)
        .checked_mul(4)
        .ok_or_else(|| "Buffer byte length overflow".to_string())?;
    if src_rgba.len() != expected_len {
        return Err(format!(
            "RGBA buffer length mismatch: expected {}, got {}",
            expected_len,
            src_rgba.len()
        ));
    }
    let s = settings.validate_strict()?;
    Ok(render_spectral_validated(src_rgba, w, h, &s, ctx))
}

/// Forgiving Spectral Phosphor renderer (sanitizes out-of-range UI sliders cleanly).
pub fn render_spectral(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    settings: &SpectralSettings,
    ctx: &RenderContext,
) -> Vec<u8> {
    if w == 0 || h == 0 || src_rgba.len() != (w as usize) * (h as usize) * 4 {
        return src_rgba.to_vec();
    }
    let (s, _) = settings.validated();
    render_spectral_validated(src_rgba, w, h, &s, ctx)
}

fn render_spectral_validated(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    s: &SpectralSettings,
    ctx: &RenderContext,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    let length_scale = ctx.length_scale(s.absolute_pixels);
    let premul_guide = s.alpha_policy != AlphaPolicy::OpaqueCanvas;

    // 1. Extract Guide & Sobel Edges
    let (guide, edges) = extract_guide_and_edges(src_rgba, w, h, &s.guide, length_scale, premul_guide);

    // Diagnostic: raw Guide view
    if s.diagnostic == SpectralDiagnostic::Guide {
        let mut out = vec![0u8; n * 4];
        out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
            let v = (guide[i].clamp(0.0, 1.0) * 255.0).round() as u8;
            px[0] = v;
            px[1] = v;
            px[2] = v;
            px[3] = 255;
        });
        return out;
    }

    // 2. Geometry & Time Parameters
    let p_bg = (s.background_spacing_px * length_scale).max(1.5) as f64;
    let p_fg = (s.highlight_spacing_px * length_scale).max(1.2) as f64;
    let w_bg = (s.line_width_px * length_scale).max(0.2);
    let w_fg = (s.fine_width_px * length_scale).max(0.2);
    let edge_px = (s.edge_softness_px * length_scale).max(0.08);
    let rad = (s.angle_deg as f64).to_radians();
    let nx = -rad.sin();
    let ny = rad.cos();
    let ox = wi as f64 * 0.5;
    let oy = hi as f64 * 0.5;
    // Bounded time phase in [0, TAU) so long videos never lose f64 precision
    let time_phase = (s.phase_speed_rad_s as f64 * ctx.time_seconds).rem_euclid(std::f64::consts::TAU);
    let base_phase_offset = (s.phase_offset_rad as f64 + time_phase).rem_euclid(std::f64::consts::TAU);
    let fine_phase_offset = (s.phase_offset_rad as f64 + s.fine_phase_offset_rad as f64 + time_phase).rem_euclid(std::f64::consts::TAU);

    // 3. Correlated Noise Streams (wander + jitter + dropout)
    let base_seed = parse_seed_u64(&s.seed, 42);
    let (disp_px, drop_mul) = compute_phase_noise_px(wi, hi, s, length_scale, ctx, base_seed);

    // 4. Compile Gradient & Background Linear RGB
    let grad_lut = CompiledGradient::compile(&s.gradient, s.gradient_interp);
    let bg_lin = [
        srgb_to_linear(s.background_rgb[0] as f32 / 255.0),
        srgb_to_linear(s.background_rgb[1] as f32 / 255.0),
        srgb_to_linear(s.background_rgb[2] as f32 / 255.0),
    ];
    let mono_lin = [
        srgb_to_linear(s.monochrome_rgb[0] as f32 / 255.0),
        srgb_to_linear(s.monochrome_rgb[1] as f32 / 255.0),
        srgb_to_linear(s.monochrome_rgb[2] as f32 / 255.0),
    ];

    // 5. Build Unwrapped Phase Field(s) & Accumulate Linear Emission
    let mut emission = vec![[0.0f32; 3]; n];
    let mut diag_grad = vec![0.0f32; n];
    let mut diag_contour = vec![0.0f32; n];

    let need_diag = matches!(
        s.diagnostic,
        SpectralDiagnostic::PhaseContours
            | SpectralDiagnostic::DensityMap
            | SpectralDiagnostic::NyquistOverload
    );

    let omega_bg = std::f64::consts::TAU / p_bg;
    let omega_fg = std::f64::consts::TAU / p_fg;

    match s.mode {
        SpectralMode::PhaseContours => {
            let mut phase = vec![0.0f64; n];
            phase.par_chunks_exact_mut(wi).enumerate().for_each(|(y, row)| {
                let dy = (y as f64 + 0.5) - oy;
                for x in 0..wi {
                    let i = y * wi + x;
                    let dx = (x as f64 + 0.5) - ox;
                    let n_coord = dx * nx + dy * ny;
                    row[x] = omega_bg * (n_coord + disp_px[i] as f64)
                        + s.phase_amplitude_rad as f64 * guide[i] as f64
                        + base_phase_offset;
                }
            });

            emission
                .par_chunks_exact_mut(wi)
                .zip(diag_grad.par_chunks_exact_mut(wi))
                .zip(diag_contour.par_chunks_exact_mut(wi))
                .enumerate()
                .for_each(|(y, ((erow, grow), crow))| {
                    for x in 0..wi {
                        let i = y * wi + x;
                        let (mut cov, g) = eval_phase_coverage(
                            &phase, wi, hi, x, y, w_bg, edge_px, s.waveform, s.pulse_duty, s.sampling,
                        );
                        if need_diag {
                            grow[x] = g;
                            crow[x] = cov;
                        }
                        if s.dropout > 1e-4 {
                            let l = guide[i];
                            let d_gate = smoothstep(0.05, 0.25, l);
                            cov *= 1.0 - d_gate * (1.0 - drop_mul[i]);
                        }
                        let l = guide[i];
                        let col = sample_emission_color(s, &grad_lut, mono_lin, l, phase[i], src_rgba, i);
                        let white_mix = s.core_whitening * cov * cov * cov;
                        let gain = (s.background_trace_gain + (s.emission_gain - s.background_trace_gain) * l) * cov;
                        for c in 0..3 {
                            erow[x][c] = (col[c] * (1.0 - white_mix) + white_mix) * gain;
                        }
                    }
                });
        }

        SpectralMode::AdaptiveFm => {
            let mut phase = build_adaptive_fm_phase(
                &guide,
                wi,
                hi,
                p_bg,
                p_fg,
                s.density_gamma as f64,
                s.density_mix as f64,
                s.angle_deg,
                s.phase_memory,
            );
            phase.par_iter_mut().enumerate().for_each(|(i, p)| {
                let g_dens = (guide[i].clamp(0.0, 1.0) as f64).powf(s.density_gamma as f64) * s.density_mix as f64;
                let local_w = omega_bg + (omega_fg - omega_bg) * g_dens;
                *p += local_w * disp_px[i] as f64
                    + s.phase_amplitude_rad as f64 * guide[i] as f64
                    + base_phase_offset;
            });

            emission
                .par_chunks_exact_mut(wi)
                .zip(diag_grad.par_chunks_exact_mut(wi))
                .zip(diag_contour.par_chunks_exact_mut(wi))
                .enumerate()
                .for_each(|(y, ((erow, grow), crow))| {
                    for x in 0..wi {
                        let i = y * wi + x;
                        let l = guide[i];
                        let width_here = w_bg + (w_fg - w_bg) * l;
                        let (mut cov, g) = eval_phase_coverage(
                            &phase, wi, hi, x, y, width_here, edge_px, s.waveform, s.pulse_duty, s.sampling,
                        );
                        if need_diag {
                            grow[x] = g;
                            crow[x] = cov;
                        }
                        if s.dropout > 1e-4 {
                            let d_gate = smoothstep(0.08, 0.30, l);
                            cov *= 1.0 - d_gate * (1.0 - drop_mul[i]);
                        }
                        let col = sample_emission_color(s, &grad_lut, mono_lin, l, phase[i], src_rgba, i);
                        let white_mix = s.core_whitening * cov * cov * cov;
                        let gain = (s.background_trace_gain + (s.emission_gain - s.background_trace_gain) * l) * cov;
                        for c in 0..3 {
                            erow[x][c] = (col[c] * (1.0 - white_mix) + white_mix) * gain;
                        }
                    }
                });
        }

        SpectralMode::DualCarrier => {
            // Coarse continuous background carrier + gated fine foreground carrier (Spec §5.4)
            let mut coarse_phase = vec![0.0f64; n];
            let mut fine_phase = vec![0.0f64; n];
            coarse_phase
                .par_chunks_exact_mut(wi)
                .zip(fine_phase.par_chunks_exact_mut(wi))
                .enumerate()
                .for_each(|(y, (crow, frow))| {
                    let dy = (y as f64 + 0.5) - oy;
                    for x in 0..wi {
                        let i = y * wi + x;
                        let dx = (x as f64 + 0.5) - ox;
                        let n_coord = dx * nx + dy * ny;
                        let l = guide[i] as f64;
                        let d = disp_px[i] as f64;
                        crow[x] = omega_bg * (n_coord + d)
                            + s.coarse_phase_amplitude_rad as f64 * l
                            + base_phase_offset;
                        frow[x] = omega_fg * (n_coord + d * 0.75)
                            + s.fine_phase_amplitude_rad as f64 * l
                            + fine_phase_offset;
                    }
                });

            let coarse_base_col = match s.color_mode {
                ColorMapMode::Gradient => grad_lut.sample_linear(0.0),
                ColorMapMode::Monochrome => mono_lin,
                _ => grad_lut.sample_linear(0.0),
            };

            emission
                .par_chunks_exact_mut(wi)
                .zip(diag_grad.par_chunks_exact_mut(wi))
                .zip(diag_contour.par_chunks_exact_mut(wi))
                .enumerate()
                .for_each(|(y, ((erow, grow), crow))| {
                    for x in 0..wi {
                        let i = y * wi + x;
                        let l = guide[i];
                        let fine_gate = smoothstep(s.fine_gate_low, s.fine_gate_high, l);

                        let (cov_c, grad_c) = eval_phase_coverage(
                            &coarse_phase, wi, hi, x, y, w_bg, edge_px, s.waveform, s.pulse_duty, s.sampling,
                        );
                        let (mut cov_f, grad_f) = if fine_gate > 1e-4 || need_diag {
                            eval_phase_coverage(
                                &fine_phase, wi, hi, x, y, w_fg, edge_px, s.waveform, s.pulse_duty, s.sampling,
                            )
                        } else {
                            (0.0, 0.0)
                        };

                        if need_diag {
                            grow[x] = grad_c.max(grad_f * fine_gate);
                            crow[x] = cov_c.max(cov_f * fine_gate);
                        }

                        // Gate dropout to fine carrier (preserve coarse dark-field traces per Spec §5.7!)
                        if s.dropout > 1e-4 && fine_gate > 1e-4 {
                            let drop_band = 1.0 - smoothstep(0.60, 0.92, l) * 0.65;
                            cov_f *= 1.0 - drop_band * (1.0 - drop_mul[i]);
                        }

                        let fine_col = sample_emission_color(s, &grad_lut, mono_lin, l, fine_phase[i], src_rgba, i);
                        let coarse_col = if s.color_mode == ColorMapMode::SourceRgb {
                            fine_col
                        } else {
                            // Slightly warm amber on dark background, blending toward guide color at edges
                            let t_c = (l * 0.35).clamp(0.0, 1.0);
                            let sc = grad_lut.sample_linear(t_c.powf(s.color_gamma));
                            [
                                coarse_base_col[0] * (1.0 - t_c) + sc[0] * t_c,
                                coarse_base_col[1] * (1.0 - t_c) + sc[1] * t_c,
                                coarse_base_col[2] * (1.0 - t_c) + sc[2] * t_c,
                            ]
                        };

                        let coarse_gain = s.background_trace_gain * (1.0 - 0.75 * fine_gate) * cov_c;
                        let fine_gain = fine_gate * s.emission_gain * cov_f;
                        let w_c = s.core_whitening * 0.45 * cov_c * cov_c * cov_c;
                        let w_f = s.core_whitening * cov_f * cov_f * cov_f;

                        for c in 0..3 {
                            let ec = (coarse_col[c] * (1.0 - w_c) + w_c) * coarse_gain;
                            let ef = (fine_col[c] * (1.0 - w_f) + w_f) * fine_gain;
                            erow[x][c] = ec + ef;
                        }
                    }
                });
        }

        SpectralMode::RgbSpectral => {
            // Three independent per-channel phase fields combined in linear RGB (Spec §5.8)
            let mut phases = [vec![0.0f64; n], vec![0.0f64; n], vec![0.0f64; n]];
            for ch in 0..3 {
                let offset = s.rgb_phase_offsets[ch] as f64;
                phases[ch].par_chunks_exact_mut(wi).enumerate().for_each(|(y, row)| {
                    let dy = (y as f64 + 0.5) - oy;
                    for x in 0..wi {
                        let i = y * wi + x;
                        let dx = (x as f64 + 0.5) - ox;
                        let n_coord = dx * nx + dy * ny;
                        let o = i * 4;
                        let ch_v = (src_rgba[o + ch] as f32 / 255.0 - s.guide.black)
                            / (s.guide.white - s.guide.black).max(1e-4);
                        let ch_g = ch_v.clamp(0.0, 1.0).powf(1.0 / s.guide.gamma.max(0.2));
                        let l_ch = if premul_guide { ch_g * (src_rgba[o + 3] as f32 / 255.0) } else { ch_g };
                        row[x] = omega_bg * (n_coord + disp_px[i] as f64)
                            + s.phase_amplitude_rad as f64 * l_ch as f64
                            + base_phase_offset
                            + offset;
                    }
                });
            }

            emission
                .par_chunks_exact_mut(wi)
                .zip(diag_grad.par_chunks_exact_mut(wi))
                .zip(diag_contour.par_chunks_exact_mut(wi))
                .enumerate()
                .for_each(|(y, ((erow, grow), crow))| {
                    for x in 0..wi {
                        let i = y * wi + x;
                        let l = guide[i];
                        let mut max_g = 0.0f32;
                        let mut max_c = 0.0f32;
                        let mut rgb = [0.0f32; 3];
                        for ch in 0..3 {
                            let (mut cov, g) = eval_phase_coverage(
                                &phases[ch], wi, hi, x, y, w_bg, edge_px, s.waveform, s.pulse_duty, s.sampling,
                            );
                            if s.dropout > 1e-4 {
                                cov *= 1.0 - smoothstep(0.08, 0.3, l) * (1.0 - drop_mul[i]);
                            }
                            max_g = max_g.max(g);
                            max_c = max_c.max(cov);
                            let gain = s.background_trace_gain + (s.emission_gain - s.background_trace_gain) * l;
                            rgb[ch] = cov * gain;
                        }
                        if need_diag {
                            grow[x] = max_g;
                            crow[x] = max_c;
                        }
                        let w_mix = s.core_whitening * max_c * max_c * max_c * 0.5;
                        for ch in 0..3 {
                            erow[x][ch] = rgb[ch] * (1.0 - w_mix) + (rgb[0] + rgb[1] + rgb[2]) * 0.333 * w_mix;
                        }
                    }
                });
        }
    }

    // Diagnostic views that bypass stipple/glow
    match s.diagnostic {
        SpectralDiagnostic::PhaseContours => {
            let mut out = vec![0u8; n * 4];
            out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let c = diag_contour[i].clamp(0.0, 1.0);
                px[0] = (c * 140.0).round() as u8;
                px[1] = (c * 245.0).round() as u8;
                px[2] = (c * 255.0).round() as u8;
                px[3] = 255;
            });
            return out;
        }
        SpectralDiagnostic::DensityMap => {
            let max_w = (TAU / (s.highlight_spacing_px * length_scale).max(1.2)).max(0.2);
            let mut out = vec![0u8; n * 4];
            out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let t = (diag_grad[i] / max_w).clamp(0.0, 1.0);
                // Perceptual dark-indigo -> crimson -> amber -> white heatmap
                let r = (smoothstep(0.15, 0.75, t) * 255.0).round() as u8;
                let g = (smoothstep(0.45, 0.98, t) * 255.0).round() as u8;
                let b = ((smoothstep(0.0, 0.40, t) * (1.0 - smoothstep(0.50, 0.85, t)) + smoothstep(0.85, 1.0, t)) * 255.0).round() as u8;
                px[0] = r;
                px[1] = g;
                px[2] = b;
                px[3] = 255;
            });
            return out;
        }
        SpectralDiagnostic::NyquistOverload => {
            let mut out = vec![0u8; n * 4];
            out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let base = (guide[i] * 90.0) as u8;
                let g = diag_grad[i];
                if g > PI {
                    // Above Nyquist: solid crimson-red alert
                    px[0] = 255;
                    px[1] = 36;
                    px[2] = 64;
                } else if g > PI * 0.65 {
                    // Approaching Nyquist (triggers Auto supersampling): amber-magenta highlight
                    let t = ((g - PI * 0.65) / (PI * 0.35)).clamp(0.0, 1.0);
                    px[0] = (base as f32 + t * 220.0).min(255.0) as u8;
                    px[1] = (base as f32 + t * 140.0).min(255.0) as u8;
                    px[2] = (base as f32 * (1.0 - t) + t * 200.0).min(255.0) as u8;
                } else {
                    px[0] = base;
                    px[1] = base;
                    px[2] = base;
                }
                px[3] = 255;
            });
            return out;
        }
        _ => {}
    }

    // 6. Add Discrete Seeded Stipple Pass into the same Linear Emission Buffer (Spec §5.7)
    add_stipple_emission(
        &mut emission,
        &guide,
        &edges,
        src_rgba,
        wi,
        hi,
        s,
        length_scale,
        &grad_lut,
        mono_lin,
        base_seed,
        ctx,
    );

    // Collect source alpha
    let src_alpha: Vec<u8> = (0..n).map(|i| src_rgba[i * 4 + 3]).collect();

    // 7. Linear Multi-Scale Glow + Exposure + Tone Map + Single sRGB Encode (Spec §6)
    let glow_only = s.diagnostic == SpectralDiagnostic::GlowOnly;
    let emission_only = s.diagnostic == SpectralDiagnostic::EmissionOnly;
    let glow_buf = if emission_only {
        vec![[0.0f32; 3]; n]
    } else {
        compute_multiscale_glow(&emission, w, h, &s.glow, length_scale)
    };
    let eff_glow_strength = if emission_only { 0.0 } else { s.glow.strength };

    encode_linear_rgba(
        bg_lin,
        &emission,
        &glow_buf,
        &src_alpha,
        eff_glow_strength,
        s.glow.exposure_ev,
        s.glow.tonemap,
        s.alpha_policy,
        glow_only,
    )
}
