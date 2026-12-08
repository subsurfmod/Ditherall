//! Spectral Phosphor Modulation Renderer
//! Implements the complete mathematical specification from
//! `Undithered_Modulation_Implementation.md`:
//! - Separate Guide, Unwrapped Phase Field, Correlated Noise / Stipple, and Linear Emission signals
//! - DualCarrier, PhaseContours, AdaptiveFm (unwrapped normal integration), and RgbSpectral modes
//! - Physical pixel-width coverage with adaptive/explicit supersampling & Nyquist diagnostics
//! - Linear-light multi-scale Gaussian glow, exposure, tone mapping, and alpha policies.

use crate::color::{linear_to_srgb_u8, luma_rec709, srgb_u8_to_linear};
use crate::krita::krita_noise_2d;
use crate::render_core::{
    compute_multiscale_glow, floral_spectral_stops, luma_linear, parse_seed_u64, sanitize_f32,
    sanitize_stops, separable_gaussian_rgb, smoothstep, srgb_to_linear, AlphaPolicy,
    CompiledGradient, GlowSettings, GradientInterp, GradientStop, GuideSettings, GuideSource,
    RenderContext, ThresholdMode, ToneMapMode,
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
        "fine_angle_deg" => Some("fine_angle_deg"),
        "fine_phase_speed_rad_s" => Some("fine_phase_speed_rad_s"),
        "coarse_attenuation" => Some("coarse_attenuation"),
        "coarse_whitening_scale" => Some("coarse_whitening_scale"),
        "fine_disp_scale" => Some("fine_disp_scale"),
        "noise_speed_px_s" => Some("noise_speed_px_s"),
        _ => None,
    }
}

fn default_coarse_attenuation() -> f32 { 0.75 }
fn default_coarse_whitening_scale() -> f32 { 0.45 }
fn default_fine_disp_scale() -> f32 { 0.75 }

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
    /// Optional independent fine-carrier angle for DualCarrier v2 (`None` = share `angle_deg` for exact legacy parity).
    #[serde(default)]
    pub fine_angle_deg: Option<f32>,
    pub phase_offset_rad: f32,
    /// Optional independent fine-carrier phase offset for dual-carrier integer-cycle loops (MOT02).
    pub fine_phase_offset_rad: f32,
    /// Optional independent fine-carrier phase speed for DualCarrier v2 (`None` = share `phase_speed_rad_s`).
    #[serde(default)]
    pub fine_phase_speed_rad_s: Option<f32>,
    /// Coarse carrier attenuation under fine carrier gate (default `0.75` for exact legacy `1.0 - 0.75 * fine_gate`).
    #[serde(default = "default_coarse_attenuation")]
    pub coarse_attenuation: f32,
    /// Coarse carrier core whitening multiplier (default `0.45`).
    #[serde(default = "default_coarse_whitening_scale")]
    pub coarse_whitening_scale: f32,
    /// Fine carrier noise displacement multiplier (default `0.75`).
    #[serde(default = "default_fine_disp_scale")]
    pub fine_disp_scale: f32,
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
            fine_angle_deg: None,
            phase_offset_rad: 0.0,
            fine_phase_offset_rad: 0.0,
            fine_phase_speed_rad_s: None,
            coarse_attenuation: 0.75,
            coarse_whitening_scale: 0.45,
            fine_disp_scale: 0.75,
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
            ("coarse_attenuation", self.coarse_attenuation),
            ("coarse_whitening_scale", self.coarse_whitening_scale),
            ("fine_disp_scale", self.fine_disp_scale),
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
        if let Some(v) = self.fine_angle_deg {
            if !v.is_finite() {
                return Err(format!("Spectral parameter 'fine_angle_deg' must be finite (got {})", v));
            }
        }
        if let Some(v) = self.fine_phase_speed_rad_s {
            if !v.is_finite() {
                return Err(format!("Spectral parameter 'fine_phase_speed_rad_s' must be finite (got {})", v));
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
        s.fine_angle_deg = s
            .fine_angle_deg
            .map(|v| sanitize_f32(v, s.angle_deg, -3600.0, 3600.0).rem_euclid(360.0));
        s.fine_phase_speed_rad_s = s
            .fine_phase_speed_rad_s
            .map(|v| sanitize_f32(v, s.phase_speed_rad_s, -40.0, 40.0));
        s.coarse_attenuation = sanitize_f32(s.coarse_attenuation, 0.75, 0.0, 1.0);
        s.coarse_whitening_scale = sanitize_f32(s.coarse_whitening_scale, 0.45, 0.0, 2.0);
        s.fine_disp_scale = sanitize_f32(s.fine_disp_scale, 0.75, 0.0, 2.0);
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
            "fine_angle_deg" => (self.fine_angle_deg.unwrap_or(self.angle_deg) as f64, 0.0, 360.0),
            "fine_phase_speed_rad_s" => (self.fine_phase_speed_rad_s.unwrap_or(self.phase_speed_rad_s) as f64, -40.0, 40.0),
            "coarse_attenuation" => (self.coarse_attenuation as f64, 0.0, 1.0),
            "coarse_whitening_scale" => (self.coarse_whitening_scale as f64, 0.0, 2.0),
            "fine_disp_scale" => (self.fine_disp_scale as f64, 0.0, 2.0),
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
            "fine_angle_deg" => { self.fine_angle_deg = Some(vf); vf }
            "fine_phase_speed_rad_s" => { let c = vf.clamp(-40.0, 40.0); self.fine_phase_speed_rad_s = Some(c); c }
            "coarse_attenuation" => { let c = vf.clamp(0.0, 1.0); self.coarse_attenuation = c; c }
            "coarse_whitening_scale" => { let c = vf.clamp(0.0, 2.0); self.coarse_whitening_scale = c; c }
            "fine_disp_scale" => { let c = vf.clamp(0.0, 2.0); self.fine_disp_scale = c; c }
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
        if let Some(v) = get_f("fine_angle_deg") { self.fine_angle_deg = Some(v); }
        if let Some(v) = get_f("phase_offset_rad") { self.phase_offset_rad = v; }
        if let Some(v) = get_f("fine_phase_offset_rad") { self.fine_phase_offset_rad = v; }
        if let Some(v) = get_f("fine_phase_speed_rad_s") { self.fine_phase_speed_rad_s = Some(v); }
        if let Some(v) = get_f("coarse_attenuation") { self.coarse_attenuation = v; }
        if let Some(v) = get_f("coarse_whitening_scale") { self.coarse_whitening_scale = v; }
        if let Some(v) = get_f("fine_disp_scale") { self.fine_disp_scale = v; }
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
    omega_lut: &[f64; 1025],
) {
    if guide_line.is_empty() {
        return;
    }
    let f0 = std::f64::consts::TAU / p_bg.max(1.0);
    let _ = (p_fg, gamma, mix);
    let omega = |v: f32| -> f64 {
        let c = if v <= 0.0 { 0.0 } else if v >= 1.0 { 1.0 } else { v };
        let scaled = c * 1024.0;
        let i0 = (scaled as usize).min(1024);
        let i1 = (i0 + 1).min(1024);
        let frac = (scaled - i0 as f32) as f64;
        omega_lut[i0] + (omega_lut[i1] - omega_lut[i0]) * frac
    };
    match memory {
        PhaseMemory::Continuous => {
            let mut prev_w = omega(guide_line[0]);
            let mut acc = 0.5 * prev_w;
            out[0] = acc;
            for i in 1..guide_line.len() {
                let cur_w = omega(guide_line[i]);
                acc += 0.5 * (prev_w + cur_w);
                out[i] = acc;
                prev_w = cur_w;
            }
        }
        PhaseMemory::Leaky => {
            let decay = (-1.0 / (2.0 * p_bg.max(2.0))).exp();
            let mut prev_ex = omega(guide_line[0]) - f0;
            let mut excess = 0.5 * prev_ex;
            out[0] = 0.5 * f0 + excess;
            for i in 1..guide_line.len() {
                let cur_ex = omega(guide_line[i]) - f0;
                excess = excess * decay + 0.5 * (prev_ex + cur_ex);
                out[i] = (i as f64 + 0.5) * f0 + excess;
                prev_ex = cur_ex;
            }
        }
    }
}

fn build_omega_lut(p_bg: f64, p_fg: f64, gamma: f64, mix: f64) -> [f64; 1025] {
    let f0 = std::f64::consts::TAU / p_bg.max(1.0);
    let f1 = std::f64::consts::TAU / p_fg.max(1.0);
    let df = f1 - f0;
    let mut lut = [0.0f64; 1025];
    for (i, slot) in lut.iter_mut().enumerate() {
        let g = (i as f64 / 1024.0).powf(gamma) * mix;
        *slot = f0 + df * g;
    }
    lut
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
    let omega_lut = build_omega_lut(p_bg, p_fg, gamma, mix);

    // Fast exact axis-aligned paths (0° / 180° = horizontal traces integrating along Y; 90° / 270° along X)
    if (a - 0.0).abs() < 1e-3 || (a - 360.0).abs() < 1e-3 || (a - 180.0).abs() < 1e-3 {
        let flip = (a - 180.0).abs() < 1e-3;
        let cols: Vec<Vec<f64>> = (0..w)
            .into_par_iter()
            .map(|x| {
                let mut col_g = vec![0.0f32; h];
                let mut col_p = vec![0.0f64; h];
                for y in 0..h {
                    let sy = if flip { h - 1 - y } else { y };
                    col_g[y] = guide[sy * w + x];
                }
                integrate_1d(&col_g, &mut col_p, p_bg, p_fg, gamma, mix, memory, &omega_lut);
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
        let flip = (a - 90.0).abs() < 1e-3;
        let mut phase = vec![0.0f64; n];
        phase.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
            let mut line_g = vec![0.0f32; w];
            let mut line_p = vec![0.0f64; w];
            for x in 0..w {
                let sx = if flip { w - 1 - x } else { x };
                line_g[x] = guide[y * w + sx];
            }
            integrate_1d(&line_g, &mut line_p, p_bg, p_fg, gamma, mix, memory, &omega_lut);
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
            integrate_1d(&col_g, &mut col_p, p_bg, p_fg, gamma, mix, memory, &omega_lut);
            let mid = col_p[gdim / 2];
            for val in &mut col_p {
                *val -= mid;
            }
            col_p
        })
        .collect();

    let mut rot_phase = vec![0.0f64; gdim * gdim];
    rot_phase.par_chunks_exact_mut(gdim).enumerate().for_each(|(v, row)| {
        for u in 0..gdim {
            row[u] = cols[u][v];
        }
    });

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

const INV_TAU_64: f64 = 1.0 / std::f64::consts::TAU;
const INV_PI_32: f32 = 1.0 / PI;

#[inline(always)]
fn wrap_phase_pi(phi: f64) -> f32 {
    let k = (phi * INV_TAU_64 + 0.5).floor();
    (phi - k * std::f64::consts::TAU) as f32
}

/// Precomputed per-pixel waveform coverage evaluator avoiding repeated `hypot`, `div`, and `clamp` inside supersampling.
#[inline(always)]
fn eval_waveform_precomputed(
    phi: f64,
    grad: f32,
    inv_grad: f32,
    full_width: f32,
    lo: f32,
    inv_span: f32,
    area_scale: f32,
    edge: f32,
    waveform: WaveformShape,
    pulse_duty: f32,
) -> f32 {
    let dphase = wrap_phase_pi(phi);
    match waveform {
        WaveformShape::Crest => {
            if grad < 1e-5 {
                return if dphase.abs() < 1e-4 { 1.0 } else { 0.0 };
            }
            let dist = dphase.abs() * inv_grad;
            let t = ((dist - lo) * inv_span).clamp(0.0, 1.0);
            let raw = 1.0 - t * t * (3.0 - 2.0 * t);
            raw * area_scale
        }
        WaveformShape::Pulse => {
            let norm = dphase.abs() * INV_PI_32;
            let half_duty = pulse_duty.clamp(0.02, 0.98);
            let aa = (grad * edge * INV_PI_32).clamp(0.005, 0.25);
            1.0 - smoothstep((half_duty - aa).max(0.0), (half_duty + aa).min(1.0), norm)
        }
        WaveformShape::Triangle => {
            let tri = (1.0 - dphase.abs() * INV_PI_32).clamp(0.0, 1.0);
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
    let grad = (dx * dx + dy * dy).sqrt();
    let inv_grad = if grad >= 1e-5 { 1.0 / grad } else { 0.0 };
    let half_w = full_width * 0.5;
    let lo = (half_w - edge).max(0.0);
    let hi = half_w + edge;
    let inv_span = 1.0 / (hi - lo).max(1e-6);
    let eff_area = lo + hi;
    let area_scale = if eff_area > full_width + 1e-4 {
        full_width / eff_area
    } else {
        1.0
    };
    eval_waveform_precomputed(
        phi, grad, inv_grad, full_width, lo, inv_span, area_scale, edge, waveform, pulse_duty,
    )
}

/// Evaluate pixel coverage with optional adaptive or fixed supersampling of unwrapped phase.
/// Loads the 3x3 phase neighborhood into registers once and applies exact crest-free interval culling.
#[inline(always)]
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
    let row = y * w;
    let idx = row + x;
    let phi = phase[idx];
    let xm = x.saturating_sub(1);
    let xp = (x + 1).min(w - 1);
    let ym = y.saturating_sub(1);
    let yp = (y + 1).min(h - 1);

    let p_l = phase[row + xm];
    let p_r = phase[row + xp];
    let p_u = phase[ym * w + x];
    let p_d = phase[yp * w + x];

    let dx = if w <= 1 {
        0.0
    } else if x == 0 {
        (p_r - phi) as f32
    } else if x == w - 1 {
        (phi - p_l) as f32
    } else {
        (0.5 * (p_r - p_l)) as f32
    };
    let dy = if h <= 1 {
        0.0
    } else if y == 0 {
        (p_d - phi) as f32
    } else if y == h - 1 {
        (phi - p_u) as f32
    } else {
        (0.5 * (p_d - p_u)) as f32
    };
    let grad = (dx * dx + dy * dy).sqrt();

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

    let inv_grad = if grad >= 1e-5 { 1.0 / grad } else { 0.0 };
    let half_w = full_width * 0.5;
    let lo = (half_w - edge).max(0.0);
    let hi = half_w + edge;
    let inv_span = 1.0 / (hi - lo).max(1e-6);
    let eff_area = lo + hi;
    let area_scale = if eff_area > full_width + 1e-4 {
        full_width / eff_area
    } else {
        1.0
    };

    if ss_n == 1 {
        let cov = eval_waveform_precomputed(
            phi, grad, inv_grad, full_width, lo, inv_span, area_scale, edge, waveform, pulse_duty,
        );
        return (cov, grad);
    }

    // Load remaining 4 diagonal corners of 3x3 neighborhood into registers (zero inner bounds checks)
    let p00 = phase[ym * w + xm];
    let p20 = phase[ym * w + xp];
    let p02 = phase[yp * w + xm];
    let p22 = phase[yp * w + xp];

    // Exact crest-free interval culling: over [x-0.5, x+0.5] x [y-0.5, y+0.5], the bilinear phase
    // surface is strictly bounded by the min/max of the 9 sub-quadrant boundary/corner values.
    if waveform == WaveformShape::Crest && grad <= PI * 1.4 && grad >= 1e-5 {
        let m_l = 0.5 * (phi + p_l);
        let m_r = 0.5 * (phi + p_r);
        let m_u = 0.5 * (phi + p_u);
        let m_d = 0.5 * (phi + p_d);
        let c_tl = 0.25 * (p00 + p_u + p_l + phi);
        let c_tr = 0.25 * (p_u + p20 + phi + p_r);
        let c_bl = 0.25 * (p_l + phi + p02 + p_d);
        let c_br = 0.25 * (phi + p_r + p_d + p22);
        let p_min = phi.min(m_l).min(m_r).min(m_u).min(m_d).min(c_tl).min(c_tr).min(c_bl).min(c_br);
        let p_max = phi.max(m_l).max(m_r).max(m_u).max(m_d).max(c_tl).max(c_tr).max(c_bl).max(c_br);
        let margin = (hi * grad) as f64 + 1e-4;
        if ((p_min - margin) * INV_TAU_64).floor() == ((p_max + margin) * INV_TAU_64).floor() {
            return (0.0, grad);
        }
    }

    // Evaluate 2x2 or 4x4 subsamples purely from the 9 register values
    let mut acc = 0.0f32;
    if ss_n == 2 {
        // Offsets are -0.25 and +0.25: bilinear in each quadrant with weights (0.75, 0.25)
        let s00 = 0.5625 * phi + 0.1875 * (p_l + p_u) + 0.0625 * p00;
        let s10 = 0.5625 * phi + 0.1875 * (p_r + p_u) + 0.0625 * p20;
        let s01 = 0.5625 * phi + 0.1875 * (p_l + p_d) + 0.0625 * p02;
        let s11 = 0.5625 * phi + 0.1875 * (p_r + p_d) + 0.0625 * p22;
        acc += eval_waveform_precomputed(s00, grad, inv_grad, full_width, lo, inv_span, area_scale, edge, waveform, pulse_duty);
        acc += eval_waveform_precomputed(s10, grad, inv_grad, full_width, lo, inv_span, area_scale, edge, waveform, pulse_duty);
        acc += eval_waveform_precomputed(s01, grad, inv_grad, full_width, lo, inv_span, area_scale, edge, waveform, pulse_duty);
        acc += eval_waveform_precomputed(s11, grad, inv_grad, full_width, lo, inv_span, area_scale, edge, waveform, pulse_duty);
    } else {
        // 4x4 offsets: -0.375, -0.125, +0.125, +0.375
        const OFF4: [f64; 4] = [-0.375, -0.125, 0.125, 0.375];
        for &dy_o in &OFF4 {
            let (row_top_l, row_top_c, row_top_r, row_bot_l, row_bot_c, row_bot_r, fy) = if dy_o < 0.0 {
                (p00, p_u, p20, p_l, phi, p_r, 1.0 + dy_o)
            } else {
                (p_l, phi, p_r, p02, p_d, p22, dy_o)
            };
            let iy = 1.0 - fy;
            let col_l = row_top_l * iy + row_bot_l * fy;
            let col_c = row_top_c * iy + row_bot_c * fy;
            let col_r = row_top_r * iy + row_bot_r * fy;
            for &dx_o in &OFF4 {
                let sphi = if dx_o < 0.0 {
                    let fx = 1.0 + dx_o;
                    col_l * (1.0 - fx) + col_c * fx
                } else {
                    col_c * (1.0 - dx_o) + col_r * dx_o
                };
                acc += eval_waveform_precomputed(
                    sphi, grad, inv_grad, full_width, lo, inv_span, area_scale, edge, waveform, pulse_duty,
                );
            }
        }
    }

    let mut cov = acc / (ss_n * ss_n) as f32;
    if grad > PI * 1.4 && waveform == WaveformShape::Crest {
        let avg_duty = (full_width * grad / TAU).clamp(0.0, 0.85);
        let fade = smoothstep(PI * 1.4, PI * 2.5, grad);
        cov = cov * (1.0 - fade) + avg_duty * fade;
    }
    (cov, grad)
}

/// Fast row-cached correlated 2D value noise evaluator (bit-identical to `smooth_value_noise_2d`,
/// caching lattice corners across pixels in the same lattice cell along X).
struct RowValueNoise {
    inv_sx: f32,
    yi: i32,
    uy: f32,
    seed: u64,
    last_xi: i32,
    c0: f32,
    c1: f32,
}

impl RowValueNoise {
    #[inline(always)]
    fn new(y_coord: f32, inv_sx: f32, inv_sy: f32, seed: u64) -> Self {
        let sy = y_coord * inv_sy;
        let yf = sy.floor();
        let fy = sy - yf;
        let uy = fy * fy * (3.0 - 2.0 * fy);
        Self {
            inv_sx,
            yi: yf as i32,
            uy,
            seed,
            last_xi: i32::MIN,
            c0: 0.0,
            c1: 0.0,
        }
    }

    #[inline(always)]
    fn sample(&mut self, x_coord: f32) -> f32 {
        let sx = x_coord * self.inv_sx;
        let xf = sx.floor();
        let xi = xf as i32;
        if xi != self.last_xi {
            self.last_xi = xi;
            let yi = self.yi;
            let yi1 = yi.wrapping_add(1);
            let xi1 = xi.wrapping_add(1);
            let n00 = krita_noise_2d(xi, yi, self.seed);
            let n10 = krita_noise_2d(xi1, yi, self.seed);
            let n01 = krita_noise_2d(xi, yi1, self.seed);
            let n11 = krita_noise_2d(xi1, yi1, self.seed);
            let iuy = 1.0 - self.uy;
            self.c0 = n00 * iuy + n01 * self.uy;
            self.c1 = n10 * iuy + n11 * self.uy;
        }
        let fx = sx - xf;
        let ux = fx * fx * (3.0 - 2.0 * fx);
        (self.c0 * (1.0 - ux) + self.c1 * ux) * 2.0 - 1.0
    }
}

/// Helper: build correlated noise displacement field in pixels (wander + jitter) and optional dropout mask.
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
        return (Vec::new(), Vec::new());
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
    let inv_wx = 1.0 / (w_scale * 1.4);
    let inv_wy = 1.0 / w_scale;
    let inv_j = 1.0 / j_scale;
    let inv_d = 1.0 / d_scale;
    let w_amp = s.wander_px * length_scale;
    let j_amp = s.jitter_px * length_scale;
    let do_w = w_amp > 1e-4;
    let do_j = j_amp > 1e-4;

    let mut disp_px = if need_disp { vec![0.0f32; n] } else { Vec::new() };
    let mut drop_mul = if need_drop { vec![1.0f32; n] } else { Vec::new() };

    let drop_lo = (s.dropout - 0.08).max(0.0);
    let drop_hi = (s.dropout + 0.08).min(1.0);
    let drop_inv_span = 1.0 / (drop_hi - drop_lo).max(1e-6);

    if need_disp && need_drop {
        disp_px
            .par_chunks_exact_mut(w)
            .zip(drop_mul.par_chunks_exact_mut(w))
            .enumerate()
            .for_each(|(y, (drow, mrow))| {
                let fy = y as f32 + adv_y;
                let mut nw = RowValueNoise::new(fy, inv_wx, inv_wy, seed_wander ^ anim_salt);
                let mut nj = RowValueNoise::new(fy, inv_j, inv_j, seed_jitter ^ anim_salt);
                let mut nd = RowValueNoise::new(fy, inv_d, inv_d, seed_drop ^ anim_salt);
                for x in 0..w {
                    let fx = x as f32 + adv_x;
                    let mut d = 0.0f32;
                    if do_w {
                        d += w_amp * nw.sample(fx);
                    }
                    if do_j {
                        d += j_amp * nj.sample(fx);
                    }
                    drow[x] = d;
                    let n01 = 0.5 + 0.5 * nd.sample(fx);
                    let t = ((n01 - drop_lo) * drop_inv_span).clamp(0.0, 1.0);
                    mrow[x] = t * t * (3.0 - 2.0 * t);
                }
            });
    } else if need_disp {
        disp_px.par_chunks_exact_mut(w).enumerate().for_each(|(y, drow)| {
            let fy = y as f32 + adv_y;
            let mut nw = RowValueNoise::new(fy, inv_wx, inv_wy, seed_wander ^ anim_salt);
            let mut nj = RowValueNoise::new(fy, inv_j, inv_j, seed_jitter ^ anim_salt);
            for x in 0..w {
                let fx = x as f32 + adv_x;
                let mut d = 0.0f32;
                if do_w {
                    d += w_amp * nw.sample(fx);
                }
                if do_j {
                    d += j_amp * nj.sample(fx);
                }
                drow[x] = d;
            }
        });
    } else if need_drop {
        drop_mul.par_chunks_exact_mut(w).enumerate().for_each(|(y, mrow)| {
            let fy = y as f32 + adv_y;
            let mut nd = RowValueNoise::new(fy, inv_d, inv_d, seed_drop ^ anim_salt);
            for x in 0..w {
                let fx = x as f32 + adv_x;
                let n01 = 0.5 + 0.5 * nd.sample(fx);
                let t = ((n01 - drop_lo) * drop_inv_span).clamp(0.0, 1.0);
                mrow[x] = t * t * (3.0 - 2.0 * t);
            }
        });
    }

    (disp_px, drop_mul)
}

/// Pre-baked 1024-entry gamma-adjusted linear RGB gradient LUT (eliminates millions of per-pixel `powf`).
struct GammaGradientLut {
    lut: [[f32; 3]; 1024],
}

impl GammaGradientLut {
    fn compile(grad: &CompiledGradient, color_gamma: f32) -> Self {
        let mut lut = [[0.0f32; 3]; 1024];
        for (i, slot) in lut.iter_mut().enumerate() {
            let t = (i as f32 * (1.0 / 1023.0)).powf(color_gamma);
            *slot = grad.sample_linear(t);
        }
        Self { lut }
    }

    fn compile_coarse_blend(grad: &CompiledGradient, base_col: [f32; 3], color_gamma: f32) -> Self {
        let mut lut = [[0.0f32; 3]; 1024];
        for (i, slot) in lut.iter_mut().enumerate() {
            let l = i as f32 * (1.0 / 1023.0);
            let t_c = (l * 0.35).clamp(0.0, 1.0);
            let sc = grad.sample_linear(t_c.powf(color_gamma));
            *slot = [
                base_col[0] * (1.0 - t_c) + sc[0] * t_c,
                base_col[1] * (1.0 - t_c) + sc[1] * t_c,
                base_col[2] * (1.0 - t_c) + sc[2] * t_c,
            ];
        }
        Self { lut }
    }

    #[inline(always)]
    fn sample(&self, t: f32) -> [f32; 3] {
        let tc = (if t <= 0.0 { 0.0 } else if t >= 1.0 { 1.0 } else { t }) * 1023.0;
        let i0 = (tc as usize).min(1023);
        let i1 = (i0 + 1).min(1023);
        let f = tc - i0 as f32;
        let a = self.lut[i0];
        let b = self.lut[i1];
        [
            a[0] + (b[0] - a[0]) * f,
            a[1] + (b[1] - a[1]) * f,
            a[2] + (b[2] - a[2]) * f,
        ]
    }
}

/// Separate reference-space Stipple particle emission pass (Spec §5.7).
/// Cell-centric parallel formulation: evaluates hashes once per cell (~125K cells @ 1080p)
/// instead of 9x per pixel (56M hashes), keeping exact max-coverage semantics & deterministic order.
#[allow(clippy::too_many_arguments)]
fn add_stipple_emission(
    emission: &mut [[f32; 3]],
    guide: &[f32],
    edges: &[f32],
    src_rgba: &[u8],
    w: usize,
    h: usize,
    s: &SpectralSettings,
    length_scale: f32,
    gamma_grad: &GammaGradientLut,
    mono_lin: [f32; 3],
    base_seed: u64,
    ctx: &RenderContext,
) {
    if s.stipple_amount <= 1e-4 || s.stipple_density <= 1e-5 {
        return;
    }
    let cell_ref = 3.0f32;
    let cell_px = (cell_ref * length_scale).max(1.5);
    let inv_cell_px = 1.0 / cell_px;
    let r_px = (s.stipple_radius_px * length_scale).max(0.35);
    let r_hit = r_px + 0.75;
    let r_hit2 = r_hit * r_hit;
    let r_inner = (r_px * 0.45).max(0.0);
    let r_outer = r_px + 0.55;
    let inv_r_span = 1.0 / (r_outer - r_inner).max(1e-6);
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
    let has_edges = !edges.is_empty();

    let cx_min = ((0.5 + adv_x) * inv_cell_px).floor() as i32 - cell_search;
    let cx_max = (((w as f32 - 0.5) + adv_x) * inv_cell_px).floor() as i32 + cell_search;
    let cy_min = (0.5 * inv_cell_px).floor() as i32 - cell_search;
    let cy_max = ((h as f32 - 0.5) * inv_cell_px).floor() as i32 + cell_search;

    struct StippleDotLocal {
        cx: i32,
        cy: i32,
        x: f32,
        y: f32,
        col: [f32; 3],
    }

    let seed0 = seed_st ^ anim_salt;
    let seed1 = seed_st ^ 0x12345 ^ anim_salt;
    let seed2 = seed_st ^ 0x6789A ^ anim_salt;

    // 1. Evaluate cell grid in parallel by cell-row `cy`, preserving exact `(cy, cx)` deterministic order
    let row_dots: Vec<Vec<StippleDotLocal>> = (cy_min..=cy_max)
        .into_par_iter()
        .map(|cy| {
            let mut local = Vec::new();
            for cx in cx_min..=cx_max {
                let h0 = krita_noise_2d(cx, cy, seed0);
                // Early rejection before computing h1/h2 when h0 exceeds maximum possible accept_p
                let max_p = (p_base * s.stipple_amount).min(1.0);
                if h0 >= max_p {
                    continue;
                }
                let h1 = krita_noise_2d(cx.wrapping_mul(31).wrapping_add(7), cy.wrapping_mul(17), seed1);
                let h2 = krita_noise_2d(cx.wrapping_mul(13), cy.wrapping_mul(29).wrapping_add(3), seed2);
                let cand_x = (cx as f32 + 0.15 + 0.70 * h1) * cell_px - adv_x;
                let cand_y = (cy as f32 + 0.15 + 0.70 * h2) * cell_px;
                if cand_x < -r_hit || cand_x > w as f32 + r_hit || cand_y < -r_hit || cand_y > h as f32 + r_hit {
                    continue;
                }
                let sx = (cand_x.round() as i32).clamp(0, w as i32 - 1) as usize;
                let sy = (cand_y.round() as i32).clamp(0, h as i32 - 1) as usize;
                let si = sy * w + sx;
                let l_val = guide[si];
                let e_val = if has_edges { edges[si] } else { 0.0 };

                let midtone_gate = smoothstep(0.03, 0.18, l_val) * (1.0 - smoothstep(0.55, 0.90, l_val));
                let gate = (midtone_gate * (1.0 - s.stipple_edge_mix) + e_val * s.stipple_edge_mix)
                    .max(s.ambient_dust);
                let accept_p = (p_base * gate * s.stipple_amount).clamp(0.0, 1.0);
                if h0 >= accept_p {
                    continue;
                }
                let col = sample_emission_color_fast(s, gamma_grad, mono_lin, l_val, (sx + sy) as f64 * 0.25, src_rgba, si);
                local.push(StippleDotLocal { cx, cy, x: cand_x, y: cand_y, col });
            }
            local
        })
        .collect();

    let total_dots: usize = row_dots.iter().map(|v| v.len()).sum();
    if total_dots == 0 {
        return;
    }
    let mut dots = Vec::with_capacity(total_dots);
    for mut v in row_dots {
        dots.append(&mut v);
    }

    // 2. Bin accepted dots into horizontal strips of height 32 rows
    const STRIP_H: usize = 32;
    let n_strips = (h + STRIP_H - 1) / STRIP_H;
    let mut strip_bins: Vec<Vec<u32>> = vec![Vec::new(); n_strips];
    for (di, d) in dots.iter().enumerate() {
        let y0 = ((d.y - r_hit - 0.5).floor() as i32).max(0) as usize;
        let y1 = ((d.y + r_hit - 0.5).ceil() as i32).min(h as i32 - 1);
        if y1 < 0 || y0 > y1 as usize {
            continue;
        }
        let s0 = y0 / STRIP_H;
        let s1 = (y1 as usize) / STRIP_H;
        for sb in s0..=s1 {
            strip_bins[sb].push(di as u32);
        }
    }

    // 3. Rasterize strips in parallel with exact max-coverage semantics
    emission
        .par_chunks_mut(STRIP_H * w)
        .enumerate()
        .for_each(|(si, strip_em)| {
            let bin = &strip_bins[si];
            if bin.is_empty() {
                return;
            }
            let y_base = si * STRIP_H;
            let sh = strip_em.len() / w;
            let strip_px = sh * w;
            let mut best_cov = vec![0.0f32; strip_px];
            let mut best_dot = vec![u32::MAX; strip_px];
            let mut touched: Vec<usize> = Vec::with_capacity(bin.len() * 8);

            for &di in bin {
                let d = &dots[di as usize];
                let x0 = ((d.x - r_hit - 0.5).ceil() as i32).max(0) as usize;
                let x1 = ((d.x + r_hit - 0.5).floor() as i32).min(w as i32 - 1);
                let y0 = ((d.y - r_hit - 0.5).ceil() as i32).max(y_base as i32) as usize;
                let y1 = ((d.y + r_hit - 0.5).floor() as i32).min((y_base + sh) as i32 - 1);
                if x1 < 0 || y1 < 0 || x0 > x1 as usize || y0 > y1 as usize {
                    continue;
                }
                for y in y0..=y1 as usize {
                    let py = y as f32 + 0.5;
                    let cy0 = (py * inv_cell_px).floor() as i32;
                    if (d.cy - cy0).abs() > cell_search {
                        continue;
                    }
                    let dy = py - d.y;
                    let dy2 = dy * dy;
                    let row_off = (y - y_base) * w;
                    for x in x0..=x1 as usize {
                        let px = x as f32 + 0.5;
                        let cx0 = ((px + adv_x) * inv_cell_px).floor() as i32;
                        if (d.cx - cx0).abs() > cell_search {
                            continue;
                        }
                        let dx = px - d.x;
                        let d2 = dx * dx + dy2;
                        if d2 > r_hit2 {
                            continue;
                        }
                        let dist = d2.sqrt();
                        let t = ((dist - r_inner) * inv_r_span).clamp(0.0, 1.0);
                        let cov = 1.0 - t * t * (3.0 - 2.0 * t);
                        let lidx = row_off + x;
                        if cov > best_cov[lidx] {
                            if best_dot[lidx] == u32::MAX {
                                touched.push(lidx);
                            }
                            best_cov[lidx] = cov;
                            best_dot[lidx] = di;
                        }
                    }
                }
            }

            for lidx in touched {
                let cov = best_cov[lidx];
                if cov > 1e-4 {
                    let col = dots[best_dot[lidx] as usize].col;
                    let white_mix = s.core_whitening * cov * cov * cov;
                    let gain = s.emission_gain * 1.15 * cov;
                    let dst = &mut strip_em[lidx];
                    dst[0] += (col[0] * (1.0 - white_mix) + white_mix) * gain;
                    dst[1] += (col[1] * (1.0 - white_mix) + white_mix) * gain;
                    dst[2] += (col[2] * (1.0 - white_mix) + white_mix) * gain;
                }
            }
        });
}

#[inline(always)]
fn sample_emission_color_fast(
    s: &SpectralSettings,
    gamma_grad: &GammaGradientLut,
    mono_lin: [f32; 3],
    guide_val: f32,
    phase_val: f64,
    src_rgba: &[u8],
    pixel_idx: usize,
) -> [f32; 3] {
    match s.color_mode {
        ColorMapMode::Gradient => gamma_grad.sample(guide_val),
        ColorMapMode::ChannelPhase => {
            let cycle = (phase_val * (1.0 / (6.0 * std::f64::consts::TAU))).rem_euclid(1.0) as f32;
            let tri = if cycle < 0.5 { cycle * 2.0 } else { (1.0 - cycle) * 2.0 };
            let t = 0.55 * tri + 0.45 * guide_val.clamp(0.0, 1.0);
            gamma_grad.sample(t)
        }
        ColorMapMode::Monochrome => mono_lin,
        ColorMapMode::SourceRgb => {
            let o = pixel_idx * 4;
            [
                srgb_u8_to_linear(src_rgba[o]),
                srgb_u8_to_linear(src_rgba[o + 1]),
                srgb_u8_to_linear(src_rgba[o + 2]),
            ]
        }
    }
}

/// Fast local guide & optional Sobel edge extractor (avoids per-pixel `powf`, uses cache-friendly
/// vertical Gaussian pass, and skips Sobel completely when neither guide nor stipple uses edges).
fn extract_guide_and_edges_fast(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    cfg: &GuideSettings,
    length_scale: f32,
    premultiply_alpha: bool,
    need_edges: bool,
) -> (Vec<f32>, Vec<f32>) {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    let inv_span = 1.0 / (cfg.white - cfg.black).max(1e-4);
    let inv_gamma = 1.0 / cfg.gamma.clamp(0.2, 4.0);
    let use_gamma_lut = (inv_gamma - 1.0).abs() > 1e-4;
    let mut gamma_lut = [0.0f32; 1025];
    if use_gamma_lut {
        for (i, slot) in gamma_lut.iter_mut().enumerate() {
            *slot = (i as f32 * (1.0 / 1024.0)).powf(inv_gamma);
        }
    }

    let mut raw = vec![0.0f32; n];
    raw.par_chunks_exact_mut(wi).enumerate().for_each(|(y, row)| {
        let srow = &src_rgba[y * wi * 4..(y + 1) * wi * 4];
        for x in 0..wi {
            let o = x * 4;
            let r = srow[o] as f32 * (1.0 / 255.0);
            let g = srow[o + 1] as f32 * (1.0 / 255.0);
            let b = srow[o + 2] as f32 * (1.0 / 255.0);
            let a = srow[o + 3] as f32 * (1.0 / 255.0);
            let base = match cfg.source {
                GuideSource::Luma709 | GuideSource::EdgeMag => luma_rec709(r, g, b),
                GuideSource::LumaLinear => luma_linear(
                    srgb_u8_to_linear(srow[o]),
                    srgb_u8_to_linear(srow[o + 1]),
                    srgb_u8_to_linear(srow[o + 2]),
                ),
                GuideSource::Red => r,
                GuideSource::Green => g,
                GuideSource::Blue => b,
                GuideSource::MaxRgb => r.max(g).max(b),
                GuideSource::Alpha => a,
            };
            let v = if premultiply_alpha && cfg.source != GuideSource::Alpha {
                base * a
            } else {
                base
            };
            let mut t = ((v - cfg.black) * inv_span).clamp(0.0, 1.0);
            if use_gamma_lut {
                let sc = t * 1024.0;
                let i0 = (sc as usize).min(1024);
                let i1 = (i0 + 1).min(1024);
                t = gamma_lut[i0] + (gamma_lut[i1] - gamma_lut[i0]) * (sc - i0 as f32);
            }
            if cfg.invert {
                t = 1.0 - t;
            }
            row[x] = t;
        }
    });

    let smooth_sigma = cfg.blur_px * length_scale;
    let smoothed = if smooth_sigma >= 0.25 {
        let s = smooth_sigma.clamp(0.15, 64.0);
        let r = (s * 3.0).ceil().clamp(1.0, 96.0) as usize;
        let mut k = vec![0.0f32; r + 1];
        let inv2s2 = 1.0 / (2.0 * s * s);
        let mut sum = 1.0f32;
        k[0] = 1.0;
        for i in 1..=r {
            let wgt = (-(i as f32 * i as f32) * inv2s2).exp();
            k[i] = wgt;
            sum += 2.0 * wgt;
        }
        let inv = 1.0 / sum.max(1e-6);
        for v in &mut k {
            *v *= inv;
        }
        let mut tmp = vec![0.0f32; n];
        tmp.par_chunks_exact_mut(wi).enumerate().for_each(|(y, dst)| {
            let srow = &raw[y * wi..(y + 1) * wi];
            let k0 = k[0];
            let mid_end = wi.saturating_sub(r);
            for x in 0..r.min(wi) {
                let mut acc = srow[x] * k0;
                for d in 1..=r {
                    acc += (srow[x.saturating_sub(d)] + srow[(x + d).min(wi - 1)]) * k[d];
                }
                dst[x] = acc;
            }
            for x in r..mid_end {
                let mut acc = srow[x] * k0;
                for d in 1..=r {
                    acc += (srow[x - d] + srow[x + d]) * k[d];
                }
                dst[x] = acc;
            }
            for x in mid_end.max(r.min(wi))..wi {
                let mut acc = srow[x] * k0;
                for d in 1..=r {
                    acc += (srow[x.saturating_sub(d)] + srow[(x + d).min(wi - 1)]) * k[d];
                }
                dst[x] = acc;
            }
        });
        let mut out_s = vec![0.0f32; n];
        out_s.par_chunks_exact_mut(wi).enumerate().for_each(|(y, dst)| {
            let k0 = k[0];
            let crow = &tmp[y * wi..(y + 1) * wi];
            for x in 0..wi {
                dst[x] = crow[x] * k0;
            }
            for d in 1..=r {
                let yu = y.saturating_sub(d);
                let yd = (y + d).min(hi - 1);
                let wgt = k[d];
                let ru = &tmp[yu * wi..(yu + 1) * wi];
                let rd = &tmp[yd * wi..(yd + 1) * wi];
                for x in 0..wi {
                    dst[x] += (ru[x] + rd[x]) * wgt;
                }
            }
        });
        out_s
    } else {
        raw
    };

    if !need_edges && cfg.source != GuideSource::EdgeMag && cfg.edge_mix <= 0.005 {
        return (smoothed, Vec::new());
    }

    let mut edges = vec![0.0f32; n];
    edges.par_chunks_exact_mut(wi).enumerate().for_each(|(y, erow)| {
        let ym = y.saturating_sub(1);
        let yp = (y + 1).min(hi - 1);
        let r_u = &smoothed[ym * wi..(ym + 1) * wi];
        let r_c = &smoothed[y * wi..(y + 1) * wi];
        let r_d = &smoothed[yp * wi..(yp + 1) * wi];
        for x in 0..wi {
            let xm = x.saturating_sub(1);
            let xp = (x + 1).min(wi - 1);
            let gx = -r_u[xm] - 2.0 * r_c[xm] - r_d[xm] + r_u[xp] + 2.0 * r_c[xp] + r_d[xp];
            let gy = -r_u[xm] - 2.0 * r_u[x] - r_u[xp] + r_d[xm] + 2.0 * r_d[x] + r_d[xp];
            erow[x] = ((gx * gx + gy * gy).sqrt() * 0.5).clamp(0.0, 1.0);
        }
    });

    let guide = if cfg.source == GuideSource::EdgeMag {
        edges.clone()
    } else if cfg.edge_mix > 0.005 {
        let em = cfg.edge_mix.clamp(0.0, 1.0);
        let inv_em = 1.0 - em;
        smoothed
            .par_iter()
            .zip(edges.par_iter())
            .map(|(&g, &e)| (g * inv_em + e * em).clamp(0.0, 1.0))
            .collect()
    } else {
        smoothed
    };
    (guide, edges)
}

#[inline(always)]
fn tonemap_linear_local(e: [f32; 3], gain: f32, mode: ToneMapMode) -> [f32; 3] {
    let r = (e[0] * gain).max(0.0);
    let g = (e[1] * gain).max(0.0);
    let b = (e[2] * gain).max(0.0);
    match mode {
        ToneMapMode::LegacyClip => [r.min(1.0), g.min(1.0), b.min(1.0)],
        ToneMapMode::PeakPreserving => {
            let m = r.max(g).max(b);
            if m <= 1e-6 {
                [0.0; 3]
            } else {
                let s = 1.0 / (1.0 + m);
                [r * s, g * s, b * s]
            }
        }
        ToneMapMode::Shoulder => {
            let knee = 0.80f32;
            let span = 0.20f32;
            let map = |x: f32| -> f32 {
                if x <= knee {
                    x
                } else {
                    let over = x - knee;
                    knee + span * (over / (span + over))
                }
            };
            [map(r), map(g), map(b)]
        }
    }
}

/// Fused shared-pyramid multi-scale glow + tonemap + single sRGB encode (eliminates >100 MB of
/// redundant 1080p intermediate buffers when all active glow sigmas use pyramid downsampling).
#[allow(clippy::too_many_arguments)]
fn encode_spectral_with_glow_fast(
    bg_lin: [f32; 3],
    emission: &[[f32; 3]],
    src_rgba: &[u8],
    w: u32,
    h: u32,
    glow_cfg: &GlowSettings,
    length_scale: f32,
    alpha_policy: AlphaPolicy,
    emission_only: bool,
    glow_only: bool,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    let eff_glow_strength = if emission_only || !glow_cfg.enabled {
        0.0
    } else {
        glow_cfg.strength
    };
    let gain = 2.0f32.powf(glow_cfg.exposure_ev);
    let tonemap = glow_cfg.tonemap;

    // Fast path 1: no glow needed (avoid allocating 25 MB zero glow buffer)
    if eff_glow_strength <= 1e-4 {
        let mut out = vec![0u8; n * 4];
        out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, drow)| {
            let row = y * wi;
            for x in 0..wi {
                let i = row + x;
                let o = x * 4;
                let sa_u8 = src_rgba[i * 4 + 3];
                if alpha_policy == AlphaPolicy::Preserve && sa_u8 == 0 {
                    drow[o] = 0;
                    drow[o + 1] = 0;
                    drow[o + 2] = 0;
                    drow[o + 3] = 0;
                    continue;
                }
                let sa = sa_u8 as f32 * (1.0 / 255.0);
                let e = emission[i];
                let lin = if glow_only {
                    [0.0; 3]
                } else {
                    let mut bg = bg_lin;
                    if alpha_policy == AlphaPolicy::Preserve {
                        bg[0] *= sa;
                        bg[1] *= sa;
                        bg[2] *= sa;
                    }
                    [bg[0] + e[0], bg[1] + e[1], bg[2] + e[2]]
                };
                let out_a = match alpha_policy {
                    AlphaPolicy::OpaqueCanvas => 1.0,
                    AlphaPolicy::Preserve => sa,
                    AlphaPolicy::ExpandedGlow => sa.max(e[0].max(e[1]).max(e[2]).clamp(0.0, 1.0)).clamp(0.0, 1.0),
                };
                let mapped = tonemap_linear_local(lin, gain, tonemap);
                drow[o] = linear_to_srgb_u8(mapped[0]);
                drow[o + 1] = linear_to_srgb_u8(mapped[1]);
                drow[o + 2] = linear_to_srgb_u8(mapped[2]);
                drow[o + 3] = (out_a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
        });
        return out;
    }

    let w_sum = (glow_cfg.near_weight + glow_cfg.medium_weight + glow_cfg.wide_weight).max(1e-6);
    let wn = glow_cfg.near_weight / w_sum;
    let wm = glow_cfg.medium_weight / w_sum;
    let ww = glow_cfg.wide_weight / w_sum;
    let sn = glow_cfg.near_radius_px * length_scale;
    let sm = glow_cfg.medium_radius_px * length_scale;
    let sw = glow_cfg.wide_radius_px * length_scale;

    // Fast path 2: shared half-res pyramid when all active scales exceed 2.5px (default @ 1080p!).
    // Mathematically identical to `compute_multiscale_glow` because bilinear upsampling is linear.
    let all_down2 = w >= 16
        && h >= 16
        && (wn <= 1e-4 || sn > 2.5)
        && (wm <= 1e-4 || sm > 2.5)
        && (ww <= 1e-4 || sw > 2.5);

    if all_down2 {
        let hw = (w / 2).max(1);
        let hh = (h / 2).max(1);
        let hwu = hw as usize;
        let hhu = hh as usize;
        let extract_bright = |e: [f32; 3]| -> [f32; 3] {
            let b = match glow_cfg.threshold_mode {
                ThresholdMode::MaxChannel => e[0].max(e[1]).max(e[2]),
                ThresholdMode::Luma => luma_linear(e[0], e[1], e[2]),
                ThresholdMode::Unthresholded => return e,
            };
            let contrib = if glow_cfg.knee <= 1e-5 {
                (b - glow_cfg.threshold).max(0.0)
            } else {
                let k = glow_cfg.knee.max(1e-5);
                let s = (b - glow_cfg.threshold + k).clamp(0.0, 2.0 * k);
                (b - glow_cfg.threshold).max(s * s / (4.0 * k)).max(0.0)
            };
            let scale = (contrib / b.max(1e-6)).clamp(0.0, 1.0);
            [e[0] * scale, e[1] * scale, e[2] * scale]
        };

        // Fuse soft-knee bright extraction into the single 2x downsample (eliminates 25 MB full-res bright!)
        let mut half = vec![[0.0f32; 3]; hwu * hhu];
        half.par_chunks_exact_mut(hwu).enumerate().for_each(|(y, row)| {
            let sy0 = (y * 2).min(hi - 1);
            let sy1 = (sy0 + 1).min(hi - 1);
            let r0 = &emission[sy0 * wi..(sy0 + 1) * wi];
            let r1 = &emission[sy1 * wi..(sy1 + 1) * wi];
            for x in 0..hwu {
                let sx0 = (x * 2).min(wi - 1);
                let sx1 = (sx0 + 1).min(wi - 1);
                let c00 = extract_bright(r0[sx0]);
                let c10 = extract_bright(r0[sx1]);
                let c01 = extract_bright(r1[sx0]);
                let c11 = extract_bright(r1[sx1]);
                row[x] = [
                    0.25 * (c00[0] + c10[0] + c01[0] + c11[0]),
                    0.25 * (c00[1] + c10[1] + c01[1] + c11[1]),
                    0.25 * (c00[2] + c10[2] + c01[2] + c11[2]),
                ];
            }
        });

        let g_near_h = if wn > 1e-4 {
            Some(separable_gaussian_rgb(&half, hw, hh, sn * 0.5))
        } else {
            None
        };
        let g_med_h = if wm > 1e-4 {
            Some(separable_gaussian_rgb(&half, hw, hh, sm * 0.5))
        } else {
            None
        };
        let g_wide_h = if ww > 1e-4 {
            Some(separable_gaussian_rgb(&half, hw, hh, sw * 0.5))
        } else {
            None
        };

        let tint = [
            srgb_to_linear(glow_cfg.tint[0] as f32 / 255.0),
            srgb_to_linear(glow_cfg.tint[1] as f32 / 255.0),
            srgb_to_linear(glow_cfg.tint[2] as f32 / 255.0),
        ];

        // Combine all 3 blurred scales at half resolution (4x less bandwidth + 1 single fused upsample!)
        half.par_iter_mut().enumerate().for_each(|(i, dst)| {
            let mut acc = [0.0f32; 3];
            if let Some(ref gn) = g_near_h {
                acc[0] += gn[i][0] * wn;
                acc[1] += gn[i][1] * wn;
                acc[2] += gn[i][2] * wn;
            }
            if let Some(ref gm) = g_med_h {
                acc[0] += gm[i][0] * wm;
                acc[1] += gm[i][1] * wm;
                acc[2] += gm[i][2] * wm;
            }
            if let Some(ref gw) = g_wide_h {
                acc[0] += gw[i][0] * ww;
                acc[1] += gw[i][1] * ww;
                acc[2] += gw[i][2] * ww;
            }
            dst[0] = acc[0] * tint[0];
            dst[1] = acc[1] * tint[1];
            dst[2] = acc[2] * tint[2];
        });

        let mut out = vec![0u8; n * 4];
        out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, drow)| {
            let fy = ((y as f32 + 0.5) * 0.5 - 0.5).clamp(0.0, (hhu - 1) as f32);
            let y0 = (fy.floor() as usize).min(hhu - 1);
            let y1 = (y0 + 1).min(hhu - 1);
            let wy = fy - y0 as f32;
            let iwy = 1.0 - wy;
            let hrow0 = &half[y0 * hwu..(y0 + 1) * hwu];
            let hrow1 = &half[y1 * hwu..(y1 + 1) * hwu];
            let erow = &emission[y * wi..(y + 1) * wi];
            let srow = &src_rgba[y * wi * 4..(y + 1) * wi * 4];
            for x in 0..wi {
                let o = x * 4;
                let sa_u8 = srow[o + 3];
                if alpha_policy == AlphaPolicy::Preserve && sa_u8 == 0 {
                    drow[o] = 0;
                    drow[o + 1] = 0;
                    drow[o + 2] = 0;
                    drow[o + 3] = 0;
                    continue;
                }
                let fx = ((x as f32 + 0.5) * 0.5 - 0.5).clamp(0.0, (hwu - 1) as f32);
                let x0 = (fx.floor() as usize).min(hwu - 1);
                let x1 = (x0 + 1).min(hwu - 1);
                let wx = fx - x0 as f32;
                let iwx = 1.0 - wx;
                let c00 = hrow0[x0];
                let c10 = hrow0[x1];
                let c01 = hrow1[x0];
                let c11 = hrow1[x1];
                let g = [
                    (c00[0] * iwx + c10[0] * wx) * iwy + (c01[0] * iwx + c11[0] * wx) * wy,
                    (c00[1] * iwx + c10[1] * wx) * iwy + (c01[1] * iwx + c11[1] * wx) * wy,
                    (c00[2] * iwx + c10[2] * wx) * iwy + (c01[2] * iwx + c11[2] * wx) * wy,
                ];
                let sa = sa_u8 as f32 * (1.0 / 255.0);
                let e = erow[x];
                let lin = if glow_only {
                    [g[0] * eff_glow_strength, g[1] * eff_glow_strength, g[2] * eff_glow_strength]
                } else {
                    let mut bg = bg_lin;
                    if alpha_policy == AlphaPolicy::Preserve {
                        bg[0] *= sa;
                        bg[1] *= sa;
                        bg[2] *= sa;
                    }
                    [
                        bg[0] + e[0] + g[0] * eff_glow_strength,
                        bg[1] + e[1] + g[1] * eff_glow_strength,
                        bg[2] + e[2] + g[2] * eff_glow_strength,
                    ]
                };
                let out_a = match alpha_policy {
                    AlphaPolicy::OpaqueCanvas => 1.0,
                    AlphaPolicy::Preserve => sa,
                    AlphaPolicy::ExpandedGlow => {
                        let glow_a = (g[0].max(g[1]).max(g[2]) * eff_glow_strength).clamp(0.0, 1.0);
                        let em_a = e[0].max(e[1]).max(e[2]).clamp(0.0, 1.0);
                        sa.max(em_a).max(glow_a).clamp(0.0, 1.0)
                    }
                };
                let mapped = tonemap_linear_local(lin, gain, tonemap);
                drow[o] = linear_to_srgb_u8(mapped[0]);
                drow[o + 1] = linear_to_srgb_u8(mapped[1]);
                drow[o + 2] = linear_to_srgb_u8(mapped[2]);
                drow[o + 3] = (out_a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
        });
        return out;
    }

    // Fallback for small images / fine sub-2.5px glow radii: full-resolution multi-scale glow
    let glow_buf = compute_multiscale_glow(emission, w, h, glow_cfg, length_scale);
    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, drow)| {
        let row = y * wi;
        for x in 0..wi {
            let i = row + x;
            let o = x * 4;
            let sa_u8 = src_rgba[i * 4 + 3];
            if alpha_policy == AlphaPolicy::Preserve && sa_u8 == 0 {
                drow[o] = 0;
                drow[o + 1] = 0;
                drow[o + 2] = 0;
                drow[o + 3] = 0;
                continue;
            }
            let sa = sa_u8 as f32 * (1.0 / 255.0);
            let e = emission[i];
            let g = glow_buf[i];
            let lin = if glow_only {
                [g[0] * eff_glow_strength, g[1] * eff_glow_strength, g[2] * eff_glow_strength]
            } else {
                let mut bg = bg_lin;
                if alpha_policy == AlphaPolicy::Preserve {
                    bg[0] *= sa;
                    bg[1] *= sa;
                    bg[2] *= sa;
                }
                [
                    bg[0] + e[0] + g[0] * eff_glow_strength,
                    bg[1] + e[1] + g[1] * eff_glow_strength,
                    bg[2] + e[2] + g[2] * eff_glow_strength,
                ]
            };
            let out_a = match alpha_policy {
                AlphaPolicy::OpaqueCanvas => 1.0,
                AlphaPolicy::Preserve => sa,
                AlphaPolicy::ExpandedGlow => {
                    let glow_a = (g[0].max(g[1]).max(g[2]) * eff_glow_strength).clamp(0.0, 1.0);
                    let em_a = e[0].max(e[1]).max(e[2]).clamp(0.0, 1.0);
                    sa.max(em_a).max(glow_a).clamp(0.0, 1.0)
                }
            };
            let mapped = tonemap_linear_local(lin, gain, tonemap);
            drow[o] = linear_to_srgb_u8(mapped[0]);
            drow[o + 1] = linear_to_srgb_u8(mapped[1]);
            drow[o + 2] = linear_to_srgb_u8(mapped[2]);
            drow[o + 3] = (out_a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
    });
    out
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
    let need_edges = s.stipple_amount > 1e-4 && s.stipple_density > 1e-5 && s.stipple_edge_mix > 1e-4;

    // 1. Extract Guide & Optional Sobel Edges
    let (guide, edges) = extract_guide_and_edges_fast(
        src_rgba,
        w,
        h,
        &s.guide,
        length_scale,
        premul_guide,
        need_edges,
    );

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
    let time_phase = (s.phase_speed_rad_s as f64 * ctx.time_seconds).rem_euclid(std::f64::consts::TAU);
    let base_phase_offset = (s.phase_offset_rad as f64 + time_phase).rem_euclid(std::f64::consts::TAU);
    let fine_time_phase = match s.fine_phase_speed_rad_s {
        Some(spd) => (spd as f64 * ctx.time_seconds).rem_euclid(std::f64::consts::TAU),
        None => time_phase,
    };
    let fine_phase_offset = (s.phase_offset_rad as f64 + s.fine_phase_offset_rad as f64 + fine_time_phase).rem_euclid(std::f64::consts::TAU);

    // 3. Correlated Noise Streams (row-cached wander + jitter + dropout)
    let base_seed = parse_seed_u64(&s.seed, 42);
    let (disp_px, drop_mul) = compute_phase_noise_px(wi, hi, s, length_scale, ctx, base_seed);
    let has_disp = !disp_px.is_empty();
    let has_drop = !drop_mul.is_empty();

    // 4. Compile Gradient + Baked Gamma LUT & Background Linear RGB
    let grad_lut = CompiledGradient::compile(&s.gradient, s.gradient_interp);
    let gamma_grad = GammaGradientLut::compile(&grad_lut, s.color_gamma);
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
    let need_diag = matches!(
        s.diagnostic,
        SpectralDiagnostic::PhaseContours
            | SpectralDiagnostic::DensityMap
            | SpectralDiagnostic::NyquistOverload
    );
    let mut emission = vec![[0.0f32; 3]; n];
    let mut diag_grad = if need_diag { vec![0.0f32; n] } else { Vec::new() };
    let mut diag_contour = if need_diag { vec![0.0f32; n] } else { Vec::new() };

    let omega_bg = std::f64::consts::TAU / p_bg;
    let omega_fg = std::f64::consts::TAU / p_fg;

    match s.mode {
        SpectralMode::PhaseContours => {
            let mut phase = vec![0.0f64; n];
            let amp = s.phase_amplitude_rad as f64;
            phase.par_chunks_exact_mut(wi).enumerate().for_each(|(y, row)| {
                let dy = (y as f64 + 0.5) - oy;
                let base_y = dy * ny;
                let off_y = y * wi;
                for x in 0..wi {
                    let i = off_y + x;
                    let dx = (x as f64 + 0.5) - ox;
                    let d = if has_disp { disp_px[i] as f64 } else { 0.0 };
                    row[x] = omega_bg * (dx * nx + base_y + d) + amp * guide[i] as f64 + base_phase_offset;
                }
            });

            if need_diag {
                emission
                    .par_chunks_exact_mut(wi)
                    .zip(diag_grad.par_chunks_exact_mut(wi))
                    .zip(diag_contour.par_chunks_exact_mut(wi))
                    .enumerate()
                    .for_each(|(y, ((erow, grow), crow))| {
                        let off_y = y * wi;
                        for x in 0..wi {
                            let i = off_y + x;
                            let (mut cov, g) = eval_phase_coverage(
                                &phase, wi, hi, x, y, w_bg, edge_px, s.waveform, s.pulse_duty, s.sampling,
                            );
                            grow[x] = g;
                            crow[x] = cov;
                            if cov <= 1e-6 {
                                continue;
                            }
                            let l = guide[i];
                            if has_drop {
                                let d_gate = smoothstep(0.05, 0.25, l);
                                cov *= 1.0 - d_gate * (1.0 - drop_mul[i]);
                            }
                            let col = sample_emission_color_fast(s, &gamma_grad, mono_lin, l, phase[i], src_rgba, i);
                            let white_mix = s.core_whitening * cov * cov * cov;
                            let gain = (s.background_trace_gain + (s.emission_gain - s.background_trace_gain) * l) * cov;
                            erow[x] = [
                                (col[0] * (1.0 - white_mix) + white_mix) * gain,
                                (col[1] * (1.0 - white_mix) + white_mix) * gain,
                                (col[2] * (1.0 - white_mix) + white_mix) * gain,
                            ];
                        }
                    });
            } else {
                emission.par_chunks_exact_mut(wi).enumerate().for_each(|(y, erow)| {
                    let off_y = y * wi;
                    for x in 0..wi {
                        let i = off_y + x;
                        let (mut cov, _) = eval_phase_coverage(
                            &phase, wi, hi, x, y, w_bg, edge_px, s.waveform, s.pulse_duty, s.sampling,
                        );
                        if cov <= 1e-6 {
                            continue;
                        }
                        let l = guide[i];
                        if has_drop {
                            let d_gate = smoothstep(0.05, 0.25, l);
                            cov *= 1.0 - d_gate * (1.0 - drop_mul[i]);
                        }
                        let col = sample_emission_color_fast(s, &gamma_grad, mono_lin, l, phase[i], src_rgba, i);
                        let white_mix = s.core_whitening * cov * cov * cov;
                        let gain = (s.background_trace_gain + (s.emission_gain - s.background_trace_gain) * l) * cov;
                        erow[x] = [
                            (col[0] * (1.0 - white_mix) + white_mix) * gain,
                            (col[1] * (1.0 - white_mix) + white_mix) * gain,
                            (col[2] * (1.0 - white_mix) + white_mix) * gain,
                        ];
                    }
                });
            }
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
            let omega_lut = build_omega_lut(p_bg, p_fg, s.density_gamma as f64, s.density_mix as f64);
            let amp = s.phase_amplitude_rad as f64;
            phase.par_iter_mut().enumerate().for_each(|(i, p)| {
                let g = guide[i];
                let d = if has_disp {
                    let c = g.clamp(0.0, 1.0) * 1024.0;
                    let i0 = (c as usize).min(1024);
                    let i1 = (i0 + 1).min(1024);
                    let local_w = omega_lut[i0] + (omega_lut[i1] - omega_lut[i0]) * (c - i0 as f32) as f64;
                    local_w * disp_px[i] as f64
                } else {
                    0.0
                };
                *p += d + amp * g as f64 + base_phase_offset;
            });

            if need_diag {
                emission
                    .par_chunks_exact_mut(wi)
                    .zip(diag_grad.par_chunks_exact_mut(wi))
                    .zip(diag_contour.par_chunks_exact_mut(wi))
                    .enumerate()
                    .for_each(|(y, ((erow, grow), crow))| {
                        let off_y = y * wi;
                        for x in 0..wi {
                            let i = off_y + x;
                            let l = guide[i];
                            let width_here = w_bg + (w_fg - w_bg) * l;
                            let (mut cov, g) = eval_phase_coverage(
                                &phase, wi, hi, x, y, width_here, edge_px, s.waveform, s.pulse_duty, s.sampling,
                            );
                            grow[x] = g;
                            crow[x] = cov;
                            if cov <= 1e-6 {
                                continue;
                            }
                            if has_drop {
                                let d_gate = smoothstep(0.08, 0.30, l);
                                cov *= 1.0 - d_gate * (1.0 - drop_mul[i]);
                            }
                            let col = sample_emission_color_fast(s, &gamma_grad, mono_lin, l, phase[i], src_rgba, i);
                            let white_mix = s.core_whitening * cov * cov * cov;
                            let gain = (s.background_trace_gain + (s.emission_gain - s.background_trace_gain) * l) * cov;
                            erow[x] = [
                                (col[0] * (1.0 - white_mix) + white_mix) * gain,
                                (col[1] * (1.0 - white_mix) + white_mix) * gain,
                                (col[2] * (1.0 - white_mix) + white_mix) * gain,
                            ];
                        }
                    });
            } else {
                emission.par_chunks_exact_mut(wi).enumerate().for_each(|(y, erow)| {
                    let off_y = y * wi;
                    for x in 0..wi {
                        let i = off_y + x;
                        let l = guide[i];
                        let width_here = w_bg + (w_fg - w_bg) * l;
                        let (mut cov, _) = eval_phase_coverage(
                            &phase, wi, hi, x, y, width_here, edge_px, s.waveform, s.pulse_duty, s.sampling,
                        );
                        if cov <= 1e-6 {
                            continue;
                        }
                        if has_drop {
                            let d_gate = smoothstep(0.08, 0.30, l);
                            cov *= 1.0 - d_gate * (1.0 - drop_mul[i]);
                        }
                        let col = sample_emission_color_fast(s, &gamma_grad, mono_lin, l, phase[i], src_rgba, i);
                        let white_mix = s.core_whitening * cov * cov * cov;
                        let gain = (s.background_trace_gain + (s.emission_gain - s.background_trace_gain) * l) * cov;
                        erow[x] = [
                            (col[0] * (1.0 - white_mix) + white_mix) * gain,
                            (col[1] * (1.0 - white_mix) + white_mix) * gain,
                            (col[2] * (1.0 - white_mix) + white_mix) * gain,
                        ];
                    }
                });
            }
        }

        SpectralMode::DualCarrier => {
            let mut coarse_phase = vec![0.0f64; n];
            let mut fine_phase = vec![0.0f64; n];
            let c_amp = s.coarse_phase_amplitude_rad as f64;
            let f_amp = s.fine_phase_amplitude_rad as f64;
            let has_fine_angle = s.fine_angle_deg.is_some();
            let (fnx, fny) = match s.fine_angle_deg {
                Some(ang) => {
                    let frad = (ang as f64).to_radians();
                    (-frad.sin(), frad.cos())
                }
                None => (nx, ny),
            };
            let fine_disp_scale = s.fine_disp_scale as f64;
            let coarse_atten = s.coarse_attenuation;
            let coarse_white_scale = s.coarse_whitening_scale;
            coarse_phase
                .par_chunks_exact_mut(wi)
                .zip(fine_phase.par_chunks_exact_mut(wi))
                .enumerate()
                .for_each(|(y, (crow, frow))| {
                    let dy = (y as f64 + 0.5) - oy;
                    let base_y = dy * ny;
                    let fine_base_y = dy * fny;
                    let off_y = y * wi;
                    for x in 0..wi {
                        let i = off_y + x;
                        let dx = (x as f64 + 0.5) - ox;
                        let n_coord = dx * nx + base_y;
                        let f_coord = if has_fine_angle { dx * fnx + fine_base_y } else { n_coord };
                        let l = guide[i] as f64;
                        let d = if has_disp { disp_px[i] as f64 } else { 0.0 };
                        crow[x] = omega_bg * (n_coord + d) + c_amp * l + base_phase_offset;
                        frow[x] = omega_fg * (f_coord + d * fine_disp_scale) + f_amp * l + fine_phase_offset;
                    }
                });

            let coarse_base_col = match s.color_mode {
                ColorMapMode::Gradient => grad_lut.sample_linear(0.0),
                ColorMapMode::Monochrome => mono_lin,
                _ => grad_lut.sample_linear(0.0),
            };
            let coarse_grad = GammaGradientLut::compile_coarse_blend(&grad_lut, coarse_base_col, s.color_gamma);
            let is_source_rgb = s.color_mode == ColorMapMode::SourceRgb;

            if need_diag {
                emission
                    .par_chunks_exact_mut(wi)
                    .zip(diag_grad.par_chunks_exact_mut(wi))
                    .zip(diag_contour.par_chunks_exact_mut(wi))
                    .enumerate()
                    .for_each(|(y, ((erow, grow), crow))| {
                        let off_y = y * wi;
                        for x in 0..wi {
                            let i = off_y + x;
                            let l = guide[i];
                            let fine_gate = smoothstep(s.fine_gate_low, s.fine_gate_high, l);
                            let (cov_c, grad_c) = eval_phase_coverage(
                                &coarse_phase, wi, hi, x, y, w_bg, edge_px, s.waveform, s.pulse_duty, s.sampling,
                            );
                            let (mut cov_f, grad_f) = eval_phase_coverage(
                                &fine_phase, wi, hi, x, y, w_fg, edge_px, s.waveform, s.pulse_duty, s.sampling,
                            );
                            grow[x] = grad_c.max(grad_f * fine_gate);
                            crow[x] = cov_c.max(cov_f * fine_gate);
                            if cov_c <= 1e-6 && (fine_gate <= 1e-4 || cov_f <= 1e-6) {
                                continue;
                            }
                            if has_drop && fine_gate > 1e-4 && cov_f > 1e-6 {
                                let drop_band = 1.0 - smoothstep(0.60, 0.92, l) * 0.65;
                                cov_f *= 1.0 - drop_band * (1.0 - drop_mul[i]);
                            }
                            let mut out_e = [0.0f32; 3];
                            if cov_c > 1e-6 {
                                let coarse_col = if is_source_rgb {
                                    sample_emission_color_fast(s, &gamma_grad, mono_lin, l, fine_phase[i], src_rgba, i)
                                } else {
                                    coarse_grad.sample(l)
                                };
                                let coarse_gain = s.background_trace_gain * (1.0 - coarse_atten * fine_gate) * cov_c;
                                let w_c = s.core_whitening * coarse_white_scale * cov_c * cov_c * cov_c;
                                out_e[0] += (coarse_col[0] * (1.0 - w_c) + w_c) * coarse_gain;
                                out_e[1] += (coarse_col[1] * (1.0 - w_c) + w_c) * coarse_gain;
                                out_e[2] += (coarse_col[2] * (1.0 - w_c) + w_c) * coarse_gain;
                            }
                            if fine_gate > 1e-4 && cov_f > 1e-6 {
                                let fine_col = sample_emission_color_fast(s, &gamma_grad, mono_lin, l, fine_phase[i], src_rgba, i);
                                let fine_gain = fine_gate * s.emission_gain * cov_f;
                                let w_f = s.core_whitening * cov_f * cov_f * cov_f;
                                out_e[0] += (fine_col[0] * (1.0 - w_f) + w_f) * fine_gain;
                                out_e[1] += (fine_col[1] * (1.0 - w_f) + w_f) * fine_gain;
                                out_e[2] += (fine_col[2] * (1.0 - w_f) + w_f) * fine_gain;
                            }
                            erow[x] = out_e;
                        }
                    });
            } else {
                emission.par_chunks_exact_mut(wi).enumerate().for_each(|(y, erow)| {
                    let off_y = y * wi;
                    for x in 0..wi {
                        let i = off_y + x;
                        let l = guide[i];
                        let fine_gate = smoothstep(s.fine_gate_low, s.fine_gate_high, l);
                        let (cov_c, _) = eval_phase_coverage(
                            &coarse_phase, wi, hi, x, y, w_bg, edge_px, s.waveform, s.pulse_duty, s.sampling,
                        );
                        let mut cov_f = if fine_gate > 1e-4 {
                            eval_phase_coverage(
                                &fine_phase, wi, hi, x, y, w_fg, edge_px, s.waveform, s.pulse_duty, s.sampling,
                            )
                            .0
                        } else {
                            0.0
                        };
                        if cov_c <= 1e-6 && cov_f <= 1e-6 {
                            continue;
                        }
                        if has_drop && cov_f > 1e-6 {
                            let drop_band = 1.0 - smoothstep(0.60, 0.92, l) * 0.65;
                            cov_f *= 1.0 - drop_band * (1.0 - drop_mul[i]);
                        }
                        let mut out_e = [0.0f32; 3];
                        if cov_c > 1e-6 {
                            let coarse_col = if is_source_rgb {
                                sample_emission_color_fast(s, &gamma_grad, mono_lin, l, fine_phase[i], src_rgba, i)
                            } else {
                                coarse_grad.sample(l)
                            };
                            let coarse_gain = s.background_trace_gain * (1.0 - coarse_atten * fine_gate) * cov_c;
                            let w_c = s.core_whitening * coarse_white_scale * cov_c * cov_c * cov_c;
                            out_e[0] += (coarse_col[0] * (1.0 - w_c) + w_c) * coarse_gain;
                            out_e[1] += (coarse_col[1] * (1.0 - w_c) + w_c) * coarse_gain;
                            out_e[2] += (coarse_col[2] * (1.0 - w_c) + w_c) * coarse_gain;
                        }
                        if cov_f > 1e-6 {
                            let fine_col = sample_emission_color_fast(s, &gamma_grad, mono_lin, l, fine_phase[i], src_rgba, i);
                            let fine_gain = fine_gate * s.emission_gain * cov_f;
                            let w_f = s.core_whitening * cov_f * cov_f * cov_f;
                            out_e[0] += (fine_col[0] * (1.0 - w_f) + w_f) * fine_gain;
                            out_e[1] += (fine_col[1] * (1.0 - w_f) + w_f) * fine_gain;
                            out_e[2] += (fine_col[2] * (1.0 - w_f) + w_f) * fine_gain;
                        }
                        erow[x] = out_e;
                    }
                });
            }
        }

        SpectralMode::RgbSpectral => {
            // Precompute 256-entry channel gamma lookup table (eliminates 6.2M powf calls)
            let inv_span = 1.0 / (s.guide.white - s.guide.black).max(1e-4);
            let inv_g = 1.0 / s.guide.gamma.max(0.2);
            let mut ch_lut = [0.0f32; 256];
            for (v, slot) in ch_lut.iter_mut().enumerate() {
                let ch_v = (v as f32 * (1.0 / 255.0) - s.guide.black) * inv_span;
                *slot = ch_v.clamp(0.0, 1.0).powf(inv_g);
            }
            let amp = s.phase_amplitude_rad as f64;
            let mut phases = [vec![0.0f64; n], vec![0.0f64; n], vec![0.0f64; n]];
            for ch in 0..3 {
                let offset = s.rgb_phase_offsets[ch] as f64 + base_phase_offset;
                phases[ch].par_chunks_exact_mut(wi).enumerate().for_each(|(y, row)| {
                    let dy = (y as f64 + 0.5) - oy;
                    let base_y = dy * ny;
                    let off_y = y * wi;
                    for x in 0..wi {
                        let i = off_y + x;
                        let dx = (x as f64 + 0.5) - ox;
                        let o = i * 4;
                        let ch_g = ch_lut[src_rgba[o + ch] as usize];
                        let l_ch = if premul_guide { ch_g * (src_rgba[o + 3] as f32 * (1.0 / 255.0)) } else { ch_g };
                        let d = if has_disp { disp_px[i] as f64 } else { 0.0 };
                        row[x] = omega_bg * (dx * nx + base_y + d) + amp * l_ch as f64 + offset;
                    }
                });
            }

            if need_diag {
                emission
                    .par_chunks_exact_mut(wi)
                    .zip(diag_grad.par_chunks_exact_mut(wi))
                    .zip(diag_contour.par_chunks_exact_mut(wi))
                    .enumerate()
                    .for_each(|(y, ((erow, grow), crow))| {
                        let off_y = y * wi;
                        for x in 0..wi {
                            let i = off_y + x;
                            let l = guide[i];
                            let mut max_g = 0.0f32;
                            let mut max_c = 0.0f32;
                            let mut rgb = [0.0f32; 3];
                            let drop_f = if has_drop {
                                1.0 - smoothstep(0.08, 0.3, l) * (1.0 - drop_mul[i])
                            } else {
                                1.0
                            };
                            let gain = s.background_trace_gain + (s.emission_gain - s.background_trace_gain) * l;
                            for ch in 0..3 {
                                let (mut cov, g) = eval_phase_coverage(
                                    &phases[ch], wi, hi, x, y, w_bg, edge_px, s.waveform, s.pulse_duty, s.sampling,
                                );
                                cov *= drop_f;
                                max_g = max_g.max(g);
                                max_c = max_c.max(cov);
                                rgb[ch] = cov * gain;
                            }
                            grow[x] = max_g;
                            crow[x] = max_c;
                            let w_mix = s.core_whitening * max_c * max_c * max_c * 0.5;
                            let avg = (rgb[0] + rgb[1] + rgb[2]) * 0.333 * w_mix;
                            let keep = 1.0 - w_mix;
                            erow[x] = [rgb[0] * keep + avg, rgb[1] * keep + avg, rgb[2] * keep + avg];
                        }
                    });
            } else {
                emission.par_chunks_exact_mut(wi).enumerate().for_each(|(y, erow)| {
                    let off_y = y * wi;
                    for x in 0..wi {
                        let i = off_y + x;
                        let l = guide[i];
                        let mut max_c = 0.0f32;
                        let mut rgb = [0.0f32; 3];
                        let drop_f = if has_drop {
                            1.0 - smoothstep(0.08, 0.3, l) * (1.0 - drop_mul[i])
                        } else {
                            1.0
                        };
                        let gain = s.background_trace_gain + (s.emission_gain - s.background_trace_gain) * l;
                        for ch in 0..3 {
                            let (mut cov, _) = eval_phase_coverage(
                                &phases[ch], wi, hi, x, y, w_bg, edge_px, s.waveform, s.pulse_duty, s.sampling,
                            );
                            cov *= drop_f;
                            max_c = max_c.max(cov);
                            rgb[ch] = cov * gain;
                        }
                        if max_c <= 1e-6 {
                            continue;
                        }
                        let w_mix = s.core_whitening * max_c * max_c * max_c * 0.5;
                        let avg = (rgb[0] + rgb[1] + rgb[2]) * 0.333 * w_mix;
                        let keep = 1.0 - w_mix;
                        erow[x] = [rgb[0] * keep + avg, rgb[1] * keep + avg, rgb[2] * keep + avg];
                    }
                });
            }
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
                    px[0] = 255;
                    px[1] = 36;
                    px[2] = 64;
                } else if g > PI * 0.65 {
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
        &gamma_grad,
        mono_lin,
        base_seed,
        ctx,
    );

    // 7. Linear Multi-Scale Glow + Exposure + Tone Map + Single sRGB Encode (Spec §6)
    let glow_only = s.diagnostic == SpectralDiagnostic::GlowOnly;
    let emission_only = s.diagnostic == SpectralDiagnostic::EmissionOnly;
    encode_spectral_with_glow_fast(
        bg_lin,
        &emission,
        src_rgba,
        w,
        h,
        &s.glow,
        length_scale,
        s.alpha_policy,
        emission_only,
        glow_only,
    )
}
