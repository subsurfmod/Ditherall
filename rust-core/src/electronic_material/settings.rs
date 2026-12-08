//! Versioned, serializable schema for Procedural Electronic Material Synthesis (§§3–17).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const EM_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MaterialMode {
    /// Standalone procedural shape + procedural background (flagship Spectral Orb / Seamless Orb).
    #[default]
    Generate,
    /// Replace fill inside source alpha / mask; preserves source alpha when background disabled.
    ReplaceFill,
    /// Modulate source luminance/channels with spectral field while preserving source detail & alpha.
    Recolor,
    /// Linear premultiplied blend with source image.
    Blend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QualityTier {
    Draft,
    #[default]
    Normal,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutputProbe {
    #[default]
    Combined,
    Foreground,
    Background,
    Mask,
    Sdf,
    FgPhase,
    Grain,
    QuantError,
    Silhouettes,
    RasterWeave,
    BeamEmission,
    AnalogSignal,
    PreRescanHdr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKind {
    #[default]
    CircleSdf,
    RoundedRectSdf,
    EllipseSdf,
    RingSdf,
    SourceAlpha,
    SourceLuma,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CoordFieldKind {
    #[default]
    Linear,
    Radial,
    Angular,
    Diamond,
    Spiral,
    DistanceDriven,
    SourceDriven,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    #[default]
    Repeat,
    Mirror,
    Clamp,
    Extend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShaperKind {
    #[default]
    None,
    Soft,
    Clip,
    Fold,
    Wrap,
    Rectify,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PaletteInterpSpace {
    #[default]
    OkLab,
    Ncs,
    Munsell,
    Ostwald,
    Pccs,
    Din6164,
    CieLab,
    CieLuv,
    JzAzBz,
    Hsluv,
    Ryb,
    LinearRgb,
    Srgb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NoiseTimeMode {
    Locked,
    Drift,
    #[default]
    Evolve,
    PeriodicQuadrature,
    FrameStatic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QuantStage {
    #[default]
    BeforePalette,
    AfterPalette,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LocalLevelsSource {
    #[default]
    Grain,
    SourceLuma,
    SdfDistance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WeaveInterference {
    Add,
    #[default]
    Multiply,
    Difference,
    CrossPm,
    Weave,
    Beat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AliasMode {
    #[default]
    Clean,
    Optical,
    RawAlias,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RasterRenderMode {
    #[default]
    InversePhaseField,
    ForwardScanGeometry,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PaletteStop {
    pub pos: f32,
    pub rgb_srgb: [u8; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyframePoint {
    pub frame: u32,
    pub value_milli: i32,
    #[serde(default)]
    pub hold: bool,
}

impl KeyframePoint {
    pub fn new(frame: u32, val: f32) -> Self {
        Self {
            frame,
            value_milli: (val * 1000.0).round() as i32,
            hold: false,
        }
    }
    pub fn hold(frame: u32, val: f32) -> Self {
        Self {
            frame,
            value_milli: (val * 1000.0).round() as i32,
            hold: true,
        }
    }
    pub fn val(&self) -> f32 {
        self.value_milli as f32 * 0.001
    }
}

/// Evaluate a piecewise smoothstep (or hold) envelope curve at fractional zero-based `frame`.
pub fn eval_envelope(keys: &[KeyframePoint], frame: f64, fallback: f32) -> f32 {
    if keys.is_empty() {
        return fallback;
    }
    if keys.len() == 1 || frame <= keys[0].frame as f64 {
        return keys[0].val();
    }
    let last = keys.last().unwrap();
    if frame >= last.frame as f64 {
        return last.val();
    }
    for w in keys.windows(2) {
        let a = &w[0];
        let b = &w[1];
        if frame >= a.frame as f64 && frame <= b.frame as f64 {
            if a.hold || b.frame <= a.frame {
                return if frame >= b.frame as f64 { b.val() } else { a.val() };
            }
            let u = ((frame - a.frame as f64) / (b.frame - a.frame) as f64).clamp(0.0, 1.0) as f32;
            let s = u * u * (3.0 - 2.0 * u);
            return a.val() + (b.val() - a.val()) * s;
        }
    }
    last.val()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ShapeSettings {
    pub kind: ShapeKind,
    pub center_u: f32,
    pub center_v: f32,
    /// Circle radius in fractions of active-screen width (0.395 for Spectral Orb).
    pub radius_width: f32,
    pub aspect: f32,
    pub rotation_deg: f32,
    pub ring_inner_ratio: f32,
    pub feather_ref_px: f32,
    pub invert_mask: bool,
    pub enable_background: bool,
    pub source_guide_phase_depth: f32,
    pub recolor_mix: f32,
}

impl Default for ShapeSettings {
    fn default() -> Self {
        Self {
            kind: ShapeKind::CircleSdf,
            center_u: 0.54,
            center_v: 0.49,
            radius_width: 0.395,
            aspect: 1.0,
            rotation_deg: 0.0,
            ring_inner_ratio: 0.55,
            feather_ref_px: 1.5,
            invert_mask: false,
            enable_background: true,
            source_guide_phase_depth: 0.0,
            recolor_mix: 0.65,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MaterialBranchSettings {
    pub field_kind: CoordFieldKind,
    pub repeat_mode: RepeatMode,
    pub angle_deg: f32,
    pub frequency: f32,
    pub phase0: f32,
    pub rate_tps: f32,
    pub sec_freq: f32,
    pub sec_phase0: f32,
    pub sec_rate_tps: f32,
    pub sec_pm_depth: f32,
    pub third_freq: f32,
    pub third_phase0: f32,
    pub third_rate_tps: f32,
    pub third_pm_depth: f32,
    pub carrier_pm1: f32,
    pub carrier_pm2: f32,
    pub low_warp_px: f32,
    pub low_warp_scale_px: f32,
    pub shaper: ShaperKind,
    pub fold_gain: f32,
    pub fold_mix: f32,
    pub interp_space: PaletteInterpSpace,
    pub saturation: f32,
    pub emission_gain: f32,
    pub palette: Vec<PaletteStop>,
    /// Optional secondary & tertiary palettes (used by BG A/B/C morph).
    pub palette_b: Vec<PaletteStop>,
    pub palette_c: Vec<PaletteStop>,
    pub palette_mix_b: f32,
    pub palette_mix_c: f32,

    // Structured Noise (§7 & §8.5)
    pub seed: u32,
    pub warp_seed: u32,
    pub time_mode: NoiseTimeMode,
    pub coarse_scale_px: f32,
    pub mid_scale_px: f32,
    pub fine_scale_px: f32,
    pub gabor_wavelength_px: f32,
    pub gabor_sigma_x_px: f32,
    pub gabor_sigma_y_px: f32,
    pub gabor_angle_deg: f32,
    pub gabor_angle_spread_deg: f32,
    pub gabor_impulses: u32,
    pub gabor_rate_tps: f32,
    pub w_coarse: f32,
    pub w_mid: f32,
    pub w_gabor: f32,
    pub w_fine: f32,
    pub domain_warp_px: f32,
    pub coarse_rate_hz: f32,
    pub mid_rate_hz: f32,
    pub fine_rate_hz: f32,
    pub fine_locked_mix: f32,

    // Quantization & Sparkle/Pit response (§8)
    pub quant_stage: QuantStage,
    pub pre_phase_noise: f32,
    pub pre_q_noise: f32,
    pub quant_levels: u32,
    pub quant_mix: f32,
    pub local_levels_depth: f32,
    pub local_levels_min: u32,
    pub local_levels_max: u32,
    pub local_levels_source: LocalLevelsSource,
    pub threshold_weave_depth: f32,
    pub threshold_corr_mix: f32,
    pub weave_phase_depth: f32,
    pub spark_threshold: f32,
    pub spark_softness: f32,
    pub spark_intensity: f32,
    pub spark_palette_mix: f32,
    pub pit_threshold: f32,
    pub pit_softness: f32,
    pub pit_depth: f32,
    pub chroma_noise_mix: f32,
    pub post_grain: f32,
    pub grain_scale: f32,
    pub anisotropy_mod: f32,
    pub anisotropy_rate_tps: f32,

    // Optional horizontal accent band (e.g. BG red top band #C1282C)
    pub top_band_color: [u8; 3],
    pub top_band_v: f32,
    pub top_band_thickness: f32,
    pub top_band_feather: f32,
    pub top_band_opacity: f32,
}

pub fn palette_fg_spectral() -> Vec<PaletteStop> {
    vec![
        PaletteStop { pos: 0.00, rgb_srgb: [0x32, 0x10, 0x75] },
        PaletteStop { pos: 0.19, rgb_srgb: [0x68, 0x1D, 0xD0] },
        PaletteStop { pos: 0.39, rgb_srgb: [0x39, 0x27, 0xB4] },
        PaletteStop { pos: 0.56, rgb_srgb: [0x18, 0x7F, 0x9F] },
        PaletteStop { pos: 0.66, rgb_srgb: [0x64, 0xCD, 0xD0] },
        PaletteStop { pos: 0.75, rgb_srgb: [0xF1, 0x97, 0xCB] },
        PaletteStop { pos: 0.87, rgb_srgb: [0xB9, 0x2D, 0xB4] },
        PaletteStop { pos: 1.00, rgb_srgb: [0x32, 0x10, 0x75] },
    ]
}

pub fn palette_bg_cool_a() -> Vec<PaletteStop> {
    vec![
        PaletteStop { pos: 0.00, rgb_srgb: [0x17, 0x13, 0x46] },
        PaletteStop { pos: 0.22, rgb_srgb: [0x29, 0x2A, 0x88] },
        PaletteStop { pos: 0.46, rgb_srgb: [0x20, 0x89, 0x94] },
        PaletteStop { pos: 0.68, rgb_srgb: [0xC7, 0xA9, 0xD3] },
        PaletteStop { pos: 0.86, rgb_srgb: [0x51, 0x43, 0x9E] },
        PaletteStop { pos: 1.00, rgb_srgb: [0x17, 0x13, 0x46] },
    ]
}

pub fn palette_bg_pink_b() -> Vec<PaletteStop> {
    vec![
        PaletteStop { pos: 0.00, rgb_srgb: [0x24, 0x14, 0x45] },
        PaletteStop { pos: 0.22, rgb_srgb: [0x63, 0x43, 0x98] },
        PaletteStop { pos: 0.46, rgb_srgb: [0xD6, 0x6C, 0xA6] },
        PaletteStop { pos: 0.68, rgb_srgb: [0xE4, 0xB2, 0xBD] },
        PaletteStop { pos: 0.86, rgb_srgb: [0xAE, 0x45, 0x8D] },
        PaletteStop { pos: 1.00, rgb_srgb: [0x24, 0x14, 0x45] },
    ]
}

pub fn palette_bg_warm_c() -> Vec<PaletteStop> {
    vec![
        PaletteStop { pos: 0.00, rgb_srgb: [0x4D, 0x10, 0x1B] },
        PaletteStop { pos: 0.22, rgb_srgb: [0xBA, 0x34, 0x30] },
        PaletteStop { pos: 0.46, rgb_srgb: [0xF4, 0x8D, 0x75] },
        PaletteStop { pos: 0.68, rgb_srgb: [0x38, 0x74, 0x5E] },
        PaletteStop { pos: 0.86, rgb_srgb: [0x11, 0x2F, 0x33] },
        PaletteStop { pos: 1.00, rgb_srgb: [0x4D, 0x10, 0x1B] },
    ]
}

impl MaterialBranchSettings {
    pub fn default_fg() -> Self {
        Self {
            field_kind: CoordFieldKind::Linear,
            repeat_mode: RepeatMode::Repeat,
            angle_deg: -28.0,
            frequency: 1.12,
            phase0: 0.16,
            rate_tps: 0.50,
            sec_freq: 2.20,
            sec_phase0: 0.11,
            sec_rate_tps: 0.25,
            sec_pm_depth: 0.038,
            third_freq: 3.30,
            third_phase0: 0.30,
            third_rate_tps: -0.15,
            third_pm_depth: 0.015,
            carrier_pm1: 0.10,
            carrier_pm2: 0.06,
            low_warp_px: 9.0,
            low_warp_scale_px: 150.0,
            shaper: ShaperKind::None,
            fold_gain: 1.0,
            fold_mix: 0.0,
            interp_space: PaletteInterpSpace::OkLab,
            saturation: 1.10,
            emission_gain: 1.0,
            palette: palette_fg_spectral(),
            palette_b: Vec::new(),
            palette_c: Vec::new(),
            palette_mix_b: 0.0,
            palette_mix_c: 0.0,
            seed: 31027,
            warp_seed: 31021,
            time_mode: NoiseTimeMode::Evolve,
            coarse_scale_px: 75.0,
            mid_scale_px: 5.0,
            fine_scale_px: 1.5,
            gabor_wavelength_px: 4.0,
            gabor_sigma_x_px: 2.8,
            gabor_sigma_y_px: 5.0,
            gabor_angle_deg: 12.0,
            gabor_angle_spread_deg: 60.0,
            gabor_impulses: 2,
            gabor_rate_tps: 0.17,
            w_coarse: 0.18,
            w_mid: 0.52,
            w_gabor: 0.45,
            w_fine: 0.72,
            domain_warp_px: 4.5,
            coarse_rate_hz: 0.35,
            mid_rate_hz: 1.30,
            fine_rate_hz: 3.0,
            fine_locked_mix: 0.65,
            quant_stage: QuantStage::BeforePalette,
            pre_phase_noise: 0.055,
            pre_q_noise: 0.085,
            quant_levels: 18,
            quant_mix: 0.72,
            local_levels_depth: 0.0,
            local_levels_min: 4,
            local_levels_max: 32,
            local_levels_source: LocalLevelsSource::Grain,
            threshold_weave_depth: 0.10,
            threshold_corr_mix: 0.45,
            weave_phase_depth: 0.022,
            spark_threshold: 0.34,
            spark_softness: 0.22,
            spark_intensity: 0.52,
            spark_palette_mix: 0.68,
            pit_threshold: 0.42,
            pit_softness: 0.20,
            pit_depth: 0.34,
            chroma_noise_mix: 0.55,
            post_grain: 0.040,
            grain_scale: 1.0,
            anisotropy_mod: 0.0,
            anisotropy_rate_tps: 0.17,
            top_band_color: [0xC1, 0x28, 0x2C],
            top_band_v: 0.11,
            top_band_thickness: 0.035,
            top_band_feather: 0.025,
            top_band_opacity: 0.0,
        }
    }

    pub fn default_bg() -> Self {
        Self {
            field_kind: CoordFieldKind::Linear,
            repeat_mode: RepeatMode::Repeat,
            angle_deg: 64.0,
            frequency: 0.74,
            phase0: 0.54,
            rate_tps: -0.323,
            sec_freq: 1.25,
            sec_phase0: 0.31,
            sec_rate_tps: 0.18,
            sec_pm_depth: 0.085,
            third_freq: 1.70,
            third_phase0: 0.20,
            third_rate_tps: 0.09,
            third_pm_depth: 0.045,
            carrier_pm1: 0.12,
            carrier_pm2: 0.08,
            low_warp_px: 15.0,
            low_warp_scale_px: 210.0,
            shaper: ShaperKind::None,
            fold_gain: 1.0,
            fold_mix: 0.0,
            interp_space: PaletteInterpSpace::OkLab,
            saturation: 1.04,
            emission_gain: 0.85,
            palette: palette_bg_cool_a(),
            palette_b: palette_bg_pink_b(),
            palette_c: palette_bg_warm_c(),
            palette_mix_b: 0.22,
            palette_mix_c: 0.0,
            seed: 42017,
            warp_seed: 42011,
            time_mode: NoiseTimeMode::Evolve,
            coarse_scale_px: 110.0,
            mid_scale_px: 6.5,
            fine_scale_px: 1.8,
            gabor_wavelength_px: 5.5,
            gabor_sigma_x_px: 3.2,
            gabor_sigma_y_px: 8.0,
            gabor_angle_deg: 8.0,
            gabor_angle_spread_deg: 30.0,
            gabor_impulses: 2,
            gabor_rate_tps: -0.13,
            w_coarse: 0.28,
            w_mid: 0.60,
            w_gabor: 0.85,
            w_fine: 0.42,
            domain_warp_px: 7.0,
            coarse_rate_hz: 0.29,
            mid_rate_hz: 0.90,
            fine_rate_hz: 2.2,
            fine_locked_mix: 0.55,
            quant_stage: QuantStage::BeforePalette,
            pre_phase_noise: 0.062,
            pre_q_noise: 0.090,
            quant_levels: 13,
            quant_mix: 0.72,
            local_levels_depth: 0.0,
            local_levels_min: 4,
            local_levels_max: 32,
            local_levels_source: LocalLevelsSource::Grain,
            threshold_weave_depth: 0.22,
            threshold_corr_mix: 0.70,
            weave_phase_depth: 0.042,
            spark_threshold: 0.78,
            spark_softness: 0.16,
            spark_intensity: 0.06,
            spark_palette_mix: 0.70,
            pit_threshold: 0.14,
            pit_softness: 0.22,
            pit_depth: 0.82,
            chroma_noise_mix: 0.28,
            post_grain: 0.025,
            grain_scale: 1.0,
            anisotropy_mod: 0.45,
            anisotropy_rate_tps: 0.17,
            top_band_color: [0xC1, 0x28, 0x2C],
            top_band_v: 0.11,
            top_band_thickness: 0.035,
            top_band_feather: 0.025,
            top_band_opacity: 0.0,
        }
    }
}

impl Default for MaterialBranchSettings {
    fn default() -> Self {
        Self::default_fg()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SilhouetteFillMode {
    #[default]
    Solid,
    FgPaletteOffset,
    PaleWarmMorph,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SilhouetteCopy {
    pub enabled: bool,
    pub fill_mode: SilhouetteFillMode,
    pub color_srgb: [u8; 3],
    pub color_warm_srgb: [u8; 3],
    pub palette_phase_offset: f32,
    pub base_dx: f32,
    pub base_dy: f32,
    pub orbit_rx: f32,
    pub orbit_ry: f32,
    pub orbit_rate_tps: f32,
    pub orbit_phase0: f32,
    pub scale: f32,
    pub alpha: f32,
    pub feather_px: f32,
    pub edge_texture: f32,
    pub ring_only: bool,
}

impl Default for SilhouetteCopy {
    fn default() -> Self {
        Self {
            enabled: true,
            fill_mode: SilhouetteFillMode::Solid,
            color_srgb: [0x10, 0x0B, 0x26],
            color_warm_srgb: [0xD7, 0x5B, 0x3F],
            palette_phase_offset: 0.32,
            base_dx: -0.010,
            base_dy: -0.020,
            orbit_rx: 0.045,
            orbit_ry: 0.032,
            orbit_rate_tps: 0.25,
            orbit_phase0: 0.50,
            scale: 1.025,
            alpha: 0.88,
            feather_px: 5.0,
            edge_texture: 0.20,
            ring_only: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SilhouetteSettings {
    pub enabled: bool,
    pub seed: u32,
    pub copies: Vec<SilhouetteCopy>,
    /// Optional spatial recursion count (0 = use explicit `copies` directly).
    pub spatial_recursion_count: u32,
    pub recursion_scale_step: f32,
    pub recursion_dx_step: f32,
    pub recursion_dy_step: f32,
    pub recursion_alpha_decay: f32,
    pub recursion_phase_step: f32,
}

impl Default for SilhouetteSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            seed: 51031,
            // Back-to-front order: dark -> pale -> chromatic -> original (§9.4 & §16.3)
            copies: vec![
                SilhouetteCopy {
                    enabled: true,
                    fill_mode: SilhouetteFillMode::Solid,
                    color_srgb: [0x10, 0x0B, 0x26],
                    color_warm_srgb: [0x10, 0x0B, 0x26],
                    palette_phase_offset: 0.0,
                    base_dx: -0.010,
                    base_dy: -0.020,
                    orbit_rx: 0.045,
                    orbit_ry: 0.032,
                    orbit_rate_tps: 0.25,
                    orbit_phase0: 0.50,
                    scale: 1.025,
                    alpha: 0.88,
                    feather_px: 5.0,
                    edge_texture: 0.20,
                    ring_only: false,
                },
                SilhouetteCopy {
                    enabled: true,
                    fill_mode: SilhouetteFillMode::PaleWarmMorph,
                    color_srgb: [0xBD, 0xDD, 0xD2],
                    color_warm_srgb: [0xD7, 0x5B, 0x3F],
                    palette_phase_offset: 0.0,
                    base_dx: -0.014,
                    base_dy: 0.027,
                    orbit_rx: 0.027,
                    orbit_ry: 0.015,
                    orbit_rate_tps: 0.19,
                    orbit_phase0: 0.50,
                    scale: 0.988,
                    alpha: 0.28,
                    feather_px: 2.0,
                    edge_texture: 0.35,
                    ring_only: false,
                },
                SilhouetteCopy {
                    enabled: true,
                    fill_mode: SilhouetteFillMode::FgPaletteOffset,
                    color_srgb: [0x64, 0xCD, 0xD0],
                    color_warm_srgb: [0xF1, 0x97, 0xCB],
                    palette_phase_offset: 0.32,
                    base_dx: -0.006,
                    base_dy: 0.016,
                    orbit_rx: 0.022,
                    orbit_ry: 0.016,
                    orbit_rate_tps: 0.34,
                    orbit_phase0: 0.50,
                    scale: 1.008,
                    alpha: 0.78,
                    feather_px: 2.5,
                    edge_texture: 0.45,
                    ring_only: false,
                },
            ],
            spatial_recursion_count: 0,
            recursion_scale_step: 1.015,
            recursion_dx_step: 0.011,
            recursion_dy_step: 0.0065,
            recursion_alpha_decay: 0.72,
            recursion_phase_step: 0.18,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RasterWeaveSettings {
    pub enabled: bool,
    pub seed: u32,
    pub grid_a_pitch_px: f32,
    pub grid_a_angle_deg: f32,
    pub grid_a_rate_tps: f32,
    pub grid_b_pitch_px: f32,
    pub grid_b_angle_deg: f32,
    pub grid_b_rate_tps: f32,
    pub cross_pitch_px: f32,
    pub cross_angle_deg: f32,
    pub cross_rate_tps: f32,
    pub duty: f32,
    pub softness: f32,
    pub domain_warp_px: f32,
    pub interference: WeaveInterference,
    pub alias_mode: AliasMode,
    pub beat_weave_mix: f32,
    pub post_mask_amount: f32,
}

impl Default for RasterWeaveSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            seed: 61007,
            grid_a_pitch_px: 5.2,
            grid_a_angle_deg: 0.0,
            grid_a_rate_tps: 0.12,
            grid_b_pitch_px: 5.8,
            grid_b_angle_deg: 4.0,
            grid_b_rate_tps: -0.07,
            cross_pitch_px: 11.0,
            cross_angle_deg: 90.0,
            cross_rate_tps: 0.08,
            duty: 0.55,
            softness: 0.18,
            domain_warp_px: 1.8,
            interference: WeaveInterference::Multiply,
            alias_mode: AliasMode::Clean,
            beat_weave_mix: 0.32,
            post_mask_amount: 0.22,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RasterDeflectionSettings {
    pub enabled: bool,
    pub seed: u32,
    pub render_mode: RasterRenderMode,
    pub constant_output_width: bool,
    pub pitch_px: f32,
    pub width_px: f32,
    pub angle_deg: f32,
    pub phase_turns: f32,
    pub rate_tps: f32,
    pub beam_color_srgb: [u8; 3],
    pub beam_gain: f32,
    pub beam_mix: f32,
    pub guide_px: f32,
    pub edge_px: f32,
    pub column_px: f32,
    pub column_scale_px: f32,
    pub ripple_px: f32,
    pub ripple_pitch_px: f32,
    pub jitter_px: f32,
    pub edge_width_px: f32,
    pub guide_steps: u32,
    pub step_mix: f32,
    pub invert_guide: bool,
    pub sync_roll_turns: f32,
    pub sync_line_hold: u32,
}

impl Default for RasterDeflectionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            seed: 71029,
            render_mode: RasterRenderMode::InversePhaseField,
            constant_output_width: false,
            pitch_px: 76.0,
            width_px: 4.0,
            angle_deg: 90.0,
            phase_turns: 0.0,
            rate_tps: 0.25,
            beam_color_srgb: [255, 255, 255],
            beam_gain: 1.7,
            beam_mix: 0.0,
            guide_px: 16.0,
            edge_px: 7.0,
            column_px: 24.0,
            column_scale_px: 72.0,
            ripple_px: 5.0,
            ripple_pitch_px: 14.0,
            jitter_px: 1.8,
            edge_width_px: 22.0,
            guide_steps: 5,
            step_mix: 0.65,
            invert_guide: false,
            sync_roll_turns: 0.0,
            sync_line_hold: 1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AnalogNetworkSettings {
    pub enabled: bool,
    pub overdrive_mix: f32,
    pub overdrive_gain: f32,
    pub shoulder_k: f32,
    pub ringing_gain: f32,
    pub ringing_wavelength_px: f32,
    pub ringing_decay_px: f32,
    pub slew_limit_per_px: f32,
    pub bandwidth_radius_px: f32,
    pub crosstalk: f32,
}

impl Default for AnalogNetworkSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            overdrive_mix: 0.02,
            overdrive_gain: 1.55,
            shoulder_k: 0.18,
            ringing_gain: 0.25,
            ringing_wavelength_px: 6.0,
            ringing_decay_px: 5.0,
            slew_limit_per_px: 0.0, // 0 = bypassed unless explicitly raised
            bandwidth_radius_px: 0.3,
            crosstalk: 0.12,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OpticalSettings {
    pub enabled: bool,
    pub fine_radius_px: f32,
    pub fine_strength: f32,
    pub fine_threshold: f32,
    pub wide_radius_px: f32,
    pub wide_strength: f32,
    pub wide_threshold: f32,
    pub wide_knee: f32,
    pub exposure_ev: f32,
}

impl Default for OpticalSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            fine_radius_px: 1.8,
            fine_strength: 0.18,
            fine_threshold: 0.65,
            wide_radius_px: 18.0,
            wide_strength: 0.03,
            wide_threshold: 1.0,
            wide_knee: 0.30,
            exposure_ev: 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RescanSettings {
    pub enabled: bool,
    pub seed: u32,
    pub border_enabled: bool,
    pub border_color_srgb: [u8; 3],
    /// Active screen perspective corners in canvas UV: TL, TR, BR, BL (§13.4).
    pub corners_uv: [[f32; 2]; 4],
    pub display_width: u32,
    pub display_height: u32,
    pub triad_pitch_px: f32,
    pub mask_amount: f32,
    pub beam_duty: f32,
    pub scan_strength: f32,
    pub sensor_width: u32,
    pub sensor_height: u32,
    pub sensor_angle_deg: f32,
    pub sensor_phase_x: f32,
    pub sensor_phase_y: f32,
    pub optical_blur_px: f32,
    pub camera_exposure_ev: f32,
    pub camera_gain: f32,
    pub sensor_noise: f32,
}

impl Default for RescanSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            seed: 81019,
            border_enabled: true,
            border_color_srgb: [0x11, 0x11, 0x14],
            corners_uv: [
                [0.025, 0.046],
                [0.973, 0.035],
                [0.985, 0.980],
                [0.011, 0.985],
            ],
            display_width: 720,
            display_height: 1280,
            triad_pitch_px: 5.4,
            mask_amount: 0.16,
            beam_duty: 0.70,
            scan_strength: 0.04,
            sensor_width: 960,
            sensor_height: 1706,
            sensor_angle_deg: 0.32,
            sensor_phase_x: 0.17,
            sensor_phase_y: 0.23,
            optical_blur_px: 0.45,
            camera_exposure_ev: 0.0,
            camera_gain: 1.0,
            sensor_noise: 0.015,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CollapseSettings {
    pub enabled: bool,
    pub scale_y: f32,
    pub center_y: f32,
    pub source_visibility: f32,
    pub residual_gain: f32,
    pub residual_line_width_px: f32,
    pub horiz_jitter_px: f32,
    pub residual_color_srgb: [u8; 3],
    pub residual_chroma_noise: f32,
}

impl Default for CollapseSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            scale_y: 1.0,
            center_y: 0.48,
            source_visibility: 1.0,
            residual_gain: 0.0,
            residual_line_width_px: 4.0,
            horiz_jitter_px: 0.0,
            residual_color_srgb: [0xD7, 0xDF, 0xEF],
            residual_chroma_noise: 0.15,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FeedbackSettings {
    pub enabled: bool,
    pub retention: f32,
    pub scale: f32,
    pub rotate_deg: f32,
    pub translate_x_px: f32,
    pub translate_y_px: f32,
    pub color_fold: f32,
    pub soft_limit: f32,
}

impl Default for FeedbackSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            retention: 0.28,
            scale: 1.006,
            rotate_deg: 0.3,
            translate_x_px: 1.0,
            translate_y_px: 0.0,
            color_fold: 0.10,
            soft_limit: 2.5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct EnvelopeSchedule {
    pub use_envelopes: bool,
    pub seamless_loop: bool,
    pub loop_period_frames: u32,
    // Table A
    pub beam_mix: Vec<KeyframePoint>,
    pub bg_vis: Vec<KeyframePoint>,
    pub fg_gain: Vec<KeyframePoint>,
    pub overdrive: Vec<KeyframePoint>,
    pub texture: Vec<KeyframePoint>,
    pub rim_vis: Vec<KeyframePoint>,
    pub beam_gain: Vec<KeyframePoint>,
    pub wide_glare_strength: Vec<KeyframePoint>,
    // Table B
    pub beam_pitch: Vec<KeyframePoint>,
    pub beam_width: Vec<KeyframePoint>,
    pub deflect_guide: Vec<KeyframePoint>,
    pub deflect_edge: Vec<KeyframePoint>,
    pub deflect_column: Vec<KeyframePoint>,
    pub deflect_ripple: Vec<KeyframePoint>,
    pub deflect_jitter: Vec<KeyframePoint>,
    pub display_mask_amount: Vec<KeyframePoint>,
    // Table C
    pub bg_mix_b: Vec<KeyframePoint>,
    pub bg_mix_c: Vec<KeyframePoint>,
    pub red_band_opacity: Vec<KeyframePoint>,
    pub weave_mix: Vec<KeyframePoint>,
    pub bg_pit: Vec<KeyframePoint>,
    pub bg_gabor_angle: Vec<KeyframePoint>,
    pub pale_alpha: Vec<KeyframePoint>,
    // Table D
    pub collapse_scale_y: Vec<KeyframePoint>,
    pub collapse_source_vis: Vec<KeyframePoint>,
    pub collapse_residual_gain: Vec<KeyframePoint>,
    pub collapse_residual_width: Vec<KeyframePoint>,
    pub collapse_jitter_px: Vec<KeyframePoint>,
}

/// Non-destructive master controls (§16.5).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MasterControls {
    pub material_amount: f32,
    pub fg_phase_offset: f32,
    pub bg_phase_offset: f32,
    pub fg_speed_multiplier: f32,
    pub bg_speed_multiplier: f32,
    pub texture_amount: f32,
    pub texture_directional: f32,
    pub silhouette_distance: f32,
    pub silhouette_visibility: f32,
    pub raster_amount: f32,
    pub breakdown_amount: f32,
    pub glare_amount: f32,
    pub rescan_amount: f32,
    pub intro_enabled: bool,
    pub outro_enabled: bool,
    /// Optional frozen frame override (`< 0` = live timeline time).
    pub freeze_frame: i32,
}

impl Default for MasterControls {
    fn default() -> Self {
        Self {
            material_amount: 1.0,
            fg_phase_offset: 0.0,
            bg_phase_offset: 0.0,
            fg_speed_multiplier: 1.0,
            bg_speed_multiplier: 1.0,
            texture_amount: 1.0,
            texture_directional: 1.0,
            silhouette_distance: 1.0,
            silhouette_visibility: 1.0,
            raster_amount: 1.0,
            breakdown_amount: 1.0,
            glare_amount: 1.0,
            rescan_amount: 1.0,
            intro_enabled: true,
            outro_enabled: true,
            freeze_frame: -1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ElectronicMaterialSettings {
    pub version: u32,
    pub preset_id: String,
    pub seed: u32,
    pub ref_width: u32,
    pub ref_height: u32,
    pub mode: MaterialMode,
    pub quality: QualityTier,
    pub probe: OutputProbe,
    pub shape: ShapeSettings,
    pub fg: MaterialBranchSettings,
    pub bg: MaterialBranchSettings,
    pub silhouette: SilhouetteSettings,
    pub weave: RasterWeaveSettings,
    pub deflection: RasterDeflectionSettings,
    pub analog: AnalogNetworkSettings,
    pub optical: OpticalSettings,
    pub rescan: RescanSettings,
    pub collapse: CollapseSettings,
    pub feedback: FeedbackSettings,
    pub envelopes: EnvelopeSchedule,
    pub masters: MasterControls,
}

impl Default for ElectronicMaterialSettings {
    fn default() -> Self {
        Self {
            version: EM_SCHEMA_VERSION,
            preset_id: "electronic_material.spectral_orb.v1".into(),
            seed: 871263,
            ref_width: 1080,
            ref_height: 1920,
            mode: MaterialMode::Generate,
            quality: QualityTier::Normal,
            probe: OutputProbe::Combined,
            shape: ShapeSettings::default(),
            fg: MaterialBranchSettings::default_fg(),
            bg: MaterialBranchSettings::default_bg(),
            silhouette: SilhouetteSettings::default(),
            weave: RasterWeaveSettings::default(),
            deflection: RasterDeflectionSettings::default(),
            analog: AnalogNetworkSettings::default(),
            optical: OpticalSettings::default(),
            rescan: RescanSettings::default(),
            collapse: CollapseSettings::default(),
            feedback: FeedbackSettings::default(),
            envelopes: EnvelopeSchedule::default(),
            masters: MasterControls::default(),
        }
    }
}

impl ElectronicMaterialSettings {
    /// Validate and clamp every numerical field so corrupt/hand-edited `.dith` files never panic or NaN (§15.4 / W18).
    pub fn sanitize(&mut self) {
        let f_ok = |v: f32, def: f32, lo: f32, hi: f32| -> f32 {
            if v.is_finite() { v.clamp(lo, hi) } else { def }
        };
        self.version = EM_SCHEMA_VERSION;
        self.ref_width = self.ref_width.clamp(64, 7680);
        self.ref_height = self.ref_height.clamp(64, 7680);

        self.shape.center_u = f_ok(self.shape.center_u, 0.54, -1.0, 2.0);
        self.shape.center_v = f_ok(self.shape.center_v, 0.49, -1.0, 2.0);
        self.shape.radius_width = f_ok(self.shape.radius_width, 0.395, 0.01, 2.0);
        self.shape.aspect = f_ok(self.shape.aspect, 1.0, 0.1, 10.0);
        self.shape.feather_ref_px = f_ok(self.shape.feather_ref_px, 1.5, 0.0, 256.0);

        for br in [&mut self.fg, &mut self.bg] {
            br.frequency = f_ok(br.frequency, 1.0, 0.0, 32.0);
            br.rate_tps = f_ok(br.rate_tps, 0.0, -8.0, 8.0);
            br.low_warp_px = f_ok(br.low_warp_px, 0.0, 0.0, 128.0);
            br.low_warp_scale_px = f_ok(br.low_warp_scale_px, 150.0, 2.0, 1024.0);
            br.saturation = f_ok(br.saturation, 1.0, 0.0, 2.5);
            br.emission_gain = f_ok(br.emission_gain, 1.0, 0.0, 16.0);
            br.coarse_scale_px = f_ok(br.coarse_scale_px, 75.0, 2.0, 512.0);
            br.mid_scale_px = f_ok(br.mid_scale_px, 5.0, 1.0, 128.0);
            br.fine_scale_px = f_ok(br.fine_scale_px, 1.5, 0.5, 16.0);
            br.gabor_wavelength_px = f_ok(br.gabor_wavelength_px, 4.5, 1.0, 128.0);
            br.gabor_sigma_x_px = f_ok(br.gabor_sigma_x_px, 3.0, 0.5, 64.0);
            br.gabor_sigma_y_px = f_ok(br.gabor_sigma_y_px, 6.0, 0.5, 64.0);
            br.gabor_impulses = br.gabor_impulses.clamp(1, 4);
            br.quant_levels = br.quant_levels.clamp(2, 256);
            br.quant_mix = f_ok(br.quant_mix, 0.5, 0.0, 1.0);
            br.local_levels_depth = f_ok(br.local_levels_depth, 0.0, 0.0, 1.0);
            br.local_levels_min = br.local_levels_min.clamp(2, 256);
            br.local_levels_max = br.local_levels_max.clamp(br.local_levels_min, 256);
            br.pit_depth = f_ok(br.pit_depth, 0.2, 0.0, 1.0);
            br.spark_intensity = f_ok(br.spark_intensity, 0.2, 0.0, 8.0);
            br.grain_scale = f_ok(br.grain_scale, 1.0, 0.0, 4.0);
            if br.palette.is_empty() {
                br.palette = palette_fg_spectral();
            }
        }

        if self.silhouette.copies.len() > 32 {
            self.silhouette.copies.truncate(32);
        }
        self.silhouette.spatial_recursion_count = self.silhouette.spatial_recursion_count.min(32);

        self.weave.grid_a_pitch_px = f_ok(self.weave.grid_a_pitch_px, 5.2, 1.0, 128.0);
        self.weave.grid_b_pitch_px = f_ok(self.weave.grid_b_pitch_px, 5.8, 1.0, 128.0);
        self.weave.cross_pitch_px = f_ok(self.weave.cross_pitch_px, 11.0, 1.0, 128.0);

        self.deflection.pitch_px = f_ok(self.deflection.pitch_px, 40.0, 2.0, 256.0);
        self.deflection.width_px = f_ok(self.deflection.width_px, 2.5, 0.25, 32.0);
        self.deflection.beam_gain = f_ok(self.deflection.beam_gain, 1.7, 0.0, 16.0);
        self.deflection.beam_mix = f_ok(self.deflection.beam_mix, 0.0, 0.0, 1.0);
        self.deflection.column_scale_px = f_ok(self.deflection.column_scale_px, 72.0, 2.0, 512.0);
        self.deflection.ripple_pitch_px = f_ok(self.deflection.ripple_pitch_px, 14.0, 2.0, 256.0);
        self.deflection.edge_width_px = f_ok(self.deflection.edge_width_px, 22.0, 0.5, 128.0);
        self.deflection.sync_line_hold = self.deflection.sync_line_hold.clamp(1, 64);

        self.rescan.triad_pitch_px = f_ok(self.rescan.triad_pitch_px, 5.4, 1.5, 64.0);
        self.rescan.display_width = self.rescan.display_width.clamp(64, 4096);
        self.rescan.display_height = self.rescan.display_height.clamp(64, 4096);
        self.rescan.sensor_width = self.rescan.sensor_width.clamp(64, 4096);
        self.rescan.sensor_height = self.rescan.sensor_height.clamp(64, 4096);

        self.collapse.scale_y = f_ok(self.collapse.scale_y, 1.0, 0.0, 1.0);
        self.collapse.center_y = f_ok(self.collapse.center_y, 0.48, 0.0, 1.0);
        self.collapse.source_visibility = f_ok(self.collapse.source_visibility, 1.0, 0.0, 1.0);

        self.masters.material_amount = f_ok(self.masters.material_amount, 1.0, 0.0, 1.0);
        self.masters.fg_phase_offset = f_ok(self.masters.fg_phase_offset, 0.0, -8.0, 8.0);
        self.masters.bg_phase_offset = f_ok(self.masters.bg_phase_offset, 0.0, -8.0, 8.0);
        self.masters.fg_speed_multiplier = f_ok(self.masters.fg_speed_multiplier, 1.0, -4.0, 4.0);
        self.masters.bg_speed_multiplier = f_ok(self.masters.bg_speed_multiplier, 1.0, -4.0, 4.0);
        self.masters.texture_amount = f_ok(self.masters.texture_amount, 1.0, 0.0, 2.0);
        self.masters.texture_directional = f_ok(self.masters.texture_directional, 1.0, 0.0, 2.0);
        self.masters.silhouette_distance = f_ok(self.masters.silhouette_distance, 1.0, 0.0, 2.0);
        self.masters.silhouette_visibility = f_ok(self.masters.silhouette_visibility, 1.0, 0.0, 1.0);
        self.masters.raster_amount = f_ok(self.masters.raster_amount, 1.0, 0.0, 2.0);
        self.masters.breakdown_amount = f_ok(self.masters.breakdown_amount, 1.0, 0.0, 1.0);
        self.masters.glare_amount = f_ok(self.masters.glare_amount, 1.0, 0.0, 2.0);
        self.masters.rescan_amount = f_ok(self.masters.rescan_amount, 1.0, 0.0, 1.0);
    }

    /// Overlay evaluated keyframed / driven `EffectLayer.params` onto a cloned settings struct
    /// so every master & key parameter is directly keyframeable & animatable in Image and Video!
    pub fn with_evaluated_params(&self, nums: &HashMap<String, f32>) -> Self {
        let mut s = self.clone();
        if let Some(&v) = nums.get("material_amount") { s.masters.material_amount = v; }
        if let Some(&v) = nums.get("fg_phase_offset") { s.masters.fg_phase_offset = v; }
        if let Some(&v) = nums.get("bg_phase_offset") { s.masters.bg_phase_offset = v; }
        if let Some(&v) = nums.get("fg_speed_multiplier") { s.masters.fg_speed_multiplier = v; }
        if let Some(&v) = nums.get("bg_speed_multiplier") { s.masters.bg_speed_multiplier = v; }
        if let Some(&v) = nums.get("texture_amount") { s.masters.texture_amount = v; }
        if let Some(&v) = nums.get("texture_directional") { s.masters.texture_directional = v; }
        if let Some(&v) = nums.get("silhouette_distance") { s.masters.silhouette_distance = v; }
        if let Some(&v) = nums.get("silhouette_visibility") { s.masters.silhouette_visibility = v; }
        if let Some(&v) = nums.get("raster_amount") { s.masters.raster_amount = v; }
        if let Some(&v) = nums.get("breakdown_amount") { s.masters.breakdown_amount = v; }
        if let Some(&v) = nums.get("glare_amount") { s.masters.glare_amount = v; }
        if let Some(&v) = nums.get("rescan_amount") { s.masters.rescan_amount = v; }
        if let Some(&v) = nums.get("fg_angle_deg") { s.fg.angle_deg = v; }
        if let Some(&v) = nums.get("fg_frequency") { s.fg.frequency = v; }
        if let Some(&v) = nums.get("fg_pit_depth") { s.fg.pit_depth = v; }
        if let Some(&v) = nums.get("fg_spark_intensity") { s.fg.spark_intensity = v; }
        if let Some(&v) = nums.get("bg_angle_deg") { s.bg.angle_deg = v; }
        if let Some(&v) = nums.get("bg_frequency") { s.bg.frequency = v; }
        if let Some(&v) = nums.get("bg_pit_depth") { s.bg.pit_depth = v; }
        if let Some(&v) = nums.get("bg_palette_mix_b") { s.bg.palette_mix_b = v; }
        if let Some(&v) = nums.get("bg_palette_mix_c") { s.bg.palette_mix_c = v; }
        if let Some(&v) = nums.get("radius_width") { s.shape.radius_width = v; }
        if let Some(&v) = nums.get("center_u") { s.shape.center_u = v; }
        if let Some(&v) = nums.get("center_v") { s.shape.center_v = v; }
        if let Some(&v) = nums.get("weave_pitch_a") { s.weave.grid_a_pitch_px = v; }
        if let Some(&v) = nums.get("weave_pitch_b") { s.weave.grid_b_pitch_px = v; }
        if let Some(&v) = nums.get("beam_pitch_px") { s.deflection.pitch_px = v; }
        if let Some(&v) = nums.get("beam_gain") { s.deflection.beam_gain = v; }
        if let Some(&v) = nums.get("beam_mix") { s.deflection.beam_mix = v; }
        if let Some(&v) = nums.get("collapse_scale_y") { s.collapse.scale_y = v; }
        s.sanitize();
        s
    }

    /// Populate canonical `EffectLayer.params` from this settings struct so the existing
    /// keyframe / driver / curve dock can animate any master parameter directly!
    pub fn sync_to_params_map(&self, params: &mut HashMap<String, f32>) {
        params.insert("material_amount".into(), self.masters.material_amount);
        params.insert("fg_phase_offset".into(), self.masters.fg_phase_offset);
        params.insert("bg_phase_offset".into(), self.masters.bg_phase_offset);
        params.insert("fg_speed_multiplier".into(), self.masters.fg_speed_multiplier);
        params.insert("bg_speed_multiplier".into(), self.masters.bg_speed_multiplier);
        params.insert("texture_amount".into(), self.masters.texture_amount);
        params.insert("texture_directional".into(), self.masters.texture_directional);
        params.insert("silhouette_distance".into(), self.masters.silhouette_distance);
        params.insert("silhouette_visibility".into(), self.masters.silhouette_visibility);
        params.insert("raster_amount".into(), self.masters.raster_amount);
        params.insert("breakdown_amount".into(), self.masters.breakdown_amount);
        params.insert("glare_amount".into(), self.masters.glare_amount);
        params.insert("rescan_amount".into(), self.masters.rescan_amount);
    }
}
