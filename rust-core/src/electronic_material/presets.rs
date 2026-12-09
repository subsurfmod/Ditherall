//! Built-in Electronic Material Presets & Composition Builders (§16, §17, §18).
//!
//! Includes:
//! - Flagship `electronic_material.spectral_orb.v1` (1080×1920, 30 fps, 576 frames / 19.2 s, initial preview f165)
//! - Secondary `electronic_material.seamless_orb.v1` (1080×1920, 30 fps, 120 frames / 4.0 s, exact periodic loop)
//! - All 8 §18 reusable presets (Granular Spectral Surface, Raster Weave — Chromatic,
//!   Spectral Silhouette, Analog Raster Breakdown, Optical Rescan Material,
//!   Optical Feedback Orb, Red-Green Electronic Material, Clean Spectral Display).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::settings::{
    ElectronicMaterialSettings, EnvelopeSchedule, KeyframePoint, MaterialMode, NoiseTimeMode,
    ShapeKind, WeaveInterference,
};

pub const PRESET_SPECTRAL_ORB_ID: &str = "electronic_material.spectral_orb.v1";
pub const PRESET_SEAMLESS_ORB_ID: &str = "electronic_material.seamless_orb.v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElectronicMaterialPresetSpec {
    pub id: String,
    pub display_name: String,
    pub category: String,
    pub is_composition: bool,
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub duration_frames: u32,
    pub initial_preview_frame: u32,
    pub requires_assets: bool,
    pub seamless_loop: bool,
    pub description: String,
    pub settings: ElectronicMaterialSettings,
}

/// Build the complete §16.4 Tables A/B/C/D envelope schedule for **Electronic Material — Spectral Orb**.
pub fn build_spectral_orb_envelopes() -> EnvelopeSchedule {
    let kp = KeyframePoint::new;
    let kh = KeyframePoint::hold;
    EnvelopeSchedule {
        use_envelopes: true,
        seamless_loop: false,
        loop_period_frames: 576,

        // Table A — opening & sustained material state (Hold f6 -> f8 for crisp clean->interference step!)
        beam_mix: vec![
            kp(0, 0.0), kp(3, 0.0), kh(6, 0.0), kp(8, 0.90), kp(9, 0.96),
            kp(15, 1.00), kp(21, 0.92), kp(30, 0.78), kp(39, 0.54), kp(45, 0.25),
            kp(60, 0.07), kp(75, 0.0), kp(575, 0.0),
        ],
        bg_vis: vec![
            kp(0, 1.0), kp(3, 0.82), kh(6, 0.25), kp(8, 0.06), kp(9, 0.04),
            kp(15, 0.04), kp(21, 0.05), kp(30, 0.10), kp(39, 0.20), kp(45, 0.40),
            kp(60, 0.64), kp(75, 1.0), kp(575, 1.0),
        ],
        fg_gain: vec![
            kp(0, 1.00), kp(3, 1.00), kp(6, 1.04), kp(8, 1.15), kp(9, 1.25),
            kp(15, 3.10), kp(21, 3.50), kp(30, 2.90), kp(39, 1.90), kp(45, 1.45),
            kp(60, 1.13), kp(75, 1.00), kp(575, 1.00),
        ],
        overdrive: vec![
            kp(0, 0.0), kp(3, 0.0), kh(6, 0.02), kp(8, 0.24), kp(9, 0.35),
            kp(15, 0.78), kp(21, 0.84), kp(30, 0.68), kp(39, 0.48), kp(45, 0.28),
            kp(60, 0.08), kp(75, 0.02), kp(165, 0.02), kp(360, 0.04), kp(575, 0.04),
        ],
        texture: vec![
            kp(0, 0.06), kp(3, 0.07), kp(6, 0.08), kp(8, 0.15), kp(9, 0.22),
            kp(15, 0.54), kp(21, 0.70), kp(30, 0.85), kp(39, 0.96), kp(45, 1.00),
            kp(575, 1.00),
        ],
        rim_vis: vec![
            kp(0, 1.0), kp(3, 1.0), kp(6, 0.85), kp(8, 0.70), kp(9, 0.55),
            kp(15, 0.25), kp(21, 0.24), kp(30, 0.30), kp(39, 0.48), kp(45, 0.62),
            kp(60, 0.82), kp(75, 1.0), kp(575, 1.0),
        ],
        beam_gain: vec![
            kp(0, 1.20), kp(6, 1.20), kp(8, 1.65), kp(9, 1.80), kp(15, 2.05),
            kp(21, 1.85), kp(30, 1.45), kp(39, 1.20), kp(45, 0.80), kp(60, 0.55),
            kp(75, 0.50), kp(575, 0.50),
        ],
        wide_glare_strength: vec![
            kp(0, 0.03), kp(3, 0.03), kp(6, 0.04), kp(8, 0.10), kp(9, 0.12),
            kp(15, 0.32), kp(21, 0.32), kp(30, 0.25), kp(39, 0.15), kp(45, 0.09),
            kp(60, 0.04), kp(75, 0.03), kp(575, 0.03),
        ],

        // Table B — raster geometry during opening
        beam_pitch: vec![
            kp(0, 76.0), kp(6, 76.0), kp(8, 76.0), kp(9, 70.0), kp(15, 35.0),
            kp(21, 32.0), kp(30, 25.0), kp(39, 19.0), kp(45, 15.0), kp(60, 12.0),
            kp(75, 12.0), kp(575, 12.0),
        ],
        beam_width: vec![
            kp(0, 3.5), kp(6, 3.5), kp(8, 4.2), kp(9, 4.0), kp(15, 2.8),
            kp(21, 2.5), kp(30, 2.0), kp(39, 1.6), kp(45, 1.3), kp(60, 1.1),
            kp(75, 1.0), kp(575, 1.0),
        ],
        deflect_guide: vec![
            kp(0, 10.0), kp(6, 10.0), kp(8, 19.0), kp(9, 24.0), kp(15, 37.0),
            kp(21, 29.0), kp(30, 24.0), kp(39, 16.0), kp(45, 12.0), kp(60, 7.0),
            kp(75, 7.0), kp(575, 7.0),
        ],
        deflect_edge: vec![
            kp(0, 4.0), kp(6, 4.0), kp(8, 7.0), kp(9, 8.0), kp(15, 15.0),
            kp(21, 11.0), kp(30, 8.0), kp(39, 6.0), kp(45, 4.0), kp(60, 3.0),
            kp(75, 3.0), kp(575, 3.0),
        ],
        deflect_column: vec![
            kp(0, 8.0), kp(6, 8.0), kp(8, 23.0), kp(9, 28.0), kp(15, 45.0),
            kp(21, 37.0), kp(30, 29.0), kp(39, 21.0), kp(45, 16.0), kp(60, 10.0),
            kp(75, 10.0), kp(575, 10.0),
        ],
        deflect_ripple: vec![
            kp(0, 2.0), kp(6, 2.0), kp(8, 4.0), kp(9, 5.0), kp(15, 10.0),
            kp(21, 9.0), kp(30, 7.0), kp(39, 6.0), kp(45, 5.0), kp(60, 4.0),
            kp(75, 4.0), kp(575, 4.0),
        ],
        deflect_jitter: vec![
            kp(0, 0.4), kp(6, 0.4), kp(8, 1.0), kp(9, 1.2), kp(15, 3.0),
            kp(21, 3.5), kp(30, 3.8), kp(39, 4.3), kp(45, 4.0), kp(60, 2.0),
            kp(75, 2.0), kp(575, 2.0),
        ],
        display_mask_amount: vec![
            kp(0, 0.42), kh(6, 0.38), kp(8, 0.15), kp(9, 0.12), kp(15, 0.08),
            kp(21, 0.08), kp(30, 0.10), kp(39, 0.12), kp(45, 0.15), kp(60, 0.17),
            kp(75, 0.16), kp(360, 0.22), kp(540, 0.24), kp(575, 0.16),
        ],

        // Table C — background palette morph & material evolution
        bg_mix_b: vec![
            kp(0, 0.22), kp(6, 0.05), kp(21, 0.06), kp(45, 0.45), kp(60, 0.76),
            kp(75, 0.95), kp(105, 0.65), kp(135, 0.88), kp(165, 0.40), kp(195, 0.10),
            kp(240, 0.72), kp(285, 0.56), kp(330, 0.12), kp(360, 0.08), kp(390, 0.15),
            kp(420, 0.32), kp(450, 0.18), kp(480, 0.36), kp(495, 0.25), kp(525, 0.12),
            kp(540, 0.38), kp(564, 0.20), kp(575, 0.20),
        ],
        bg_mix_c: vec![
            kp(0, 0.0), kp(285, 0.0), kp(330, 0.05), kp(360, 0.08), kp(390, 0.22),
            kp(420, 0.88), kp(450, 0.62), kp(480, 0.90), kp(495, 0.95), kp(525, 0.72),
            kp(540, 0.90), kp(564, 0.85), kp(575, 0.85),
        ],
        red_band_opacity: vec![
            kp(0, 0.0), kp(6, 0.0), kp(21, 0.18), kp(45, 0.55), kp(60, 0.78),
            kp(75, 0.82), kp(105, 0.10), kp(135, 0.0), kp(575, 0.0),
        ],
        weave_mix: vec![
            kp(0, 0.18), kp(6, 0.18), kp(21, 0.20), kp(45, 0.22), kp(60, 0.26),
            kp(75, 0.28), kp(105, 0.31), kp(135, 0.30), kp(165, 0.32), kp(195, 0.35),
            kp(240, 0.36), kp(285, 0.39), kp(330, 0.45), kp(360, 0.58), kp(390, 0.52),
            kp(420, 0.62), kp(450, 0.72), kp(480, 0.78), kp(495, 0.82), kp(525, 0.68),
            kp(540, 0.78), kp(564, 0.80), kp(575, 0.80),
        ],
        bg_pit: vec![
            kp(0, 0.68), kp(6, 0.68), kp(21, 0.70), kp(45, 0.72), kp(60, 0.70),
            kp(75, 0.68), kp(105, 0.66), kp(135, 0.67), kp(165, 0.68), kp(195, 0.62),
            kp(240, 0.70), kp(285, 0.67), kp(330, 0.70), kp(360, 0.68), kp(390, 0.64),
            kp(420, 0.72), kp(450, 0.68), kp(480, 0.70), kp(495, 0.69), kp(525, 0.65),
            kp(540, 0.72), kp(564, 0.68), kp(575, 0.68),
        ],
        bg_gabor_angle: vec![
            kp(0, 0.0), kp(6, 0.0), kp(21, 8.0), kp(45, 8.0), kp(60, 12.0),
            kp(75, 12.0), kp(105, 10.0), kp(135, 8.0), kp(165, 16.0), kp(195, 0.0),
            kp(240, 12.0), kp(285, -6.0), kp(330, 5.0), kp(360, 0.0), kp(390, 15.0),
            kp(420, 12.0), kp(450, -8.0), kp(480, 0.0), kp(495, 4.0), kp(525, 45.0),
            kp(540, 8.0), kp(564, 0.0), kp(575, 0.0),
        ],
        pale_alpha: vec![
            kp(0, 0.20), kp(45, 0.20), kp(60, 0.25), kp(75, 0.22), kp(105, 0.30),
            kp(135, 0.34), kp(165, 0.27), kp(195, 0.32), kp(240, 0.30), kp(285, 0.36),
            kp(330, 0.40), kp(360, 0.45), kp(390, 0.38), kp(420, 0.44), kp(450, 0.45),
            kp(480, 0.42), kp(495, 0.40), kp(525, 0.34), kp(540, 0.42), kp(564, 0.45),
            kp(575, 0.45),
        ],

        // Table D — terminal vertical scan collapse
        collapse_scale_y: vec![
            kp(0, 1.0), kp(564, 1.0), kp(568, 0.92), kp(570, 0.58),
            kp(573, 0.23), kp(574, 0.08), kp(575, 0.015),
        ],
        collapse_source_vis: vec![
            kp(0, 1.0), kp(564, 1.0), kp(568, 0.95), kp(570, 0.90),
            kp(573, 0.75), kp(574, 0.45), kp(575, 0.15),
        ],
        collapse_residual_gain: vec![
            kp(0, 0.0), kp(564, 0.0), kp(568, 0.08), kp(570, 0.40),
            kp(573, 0.65), kp(574, 0.40), kp(575, 0.10),
        ],
        collapse_residual_width: vec![
            kp(0, 4.0), kp(564, 4.0), kp(568, 5.0), kp(570, 10.0),
            kp(573, 12.0), kp(574, 6.0), kp(575, 2.0),
        ],
        collapse_jitter_px: vec![
            kp(0, 0.0), kp(564, 0.0), kp(568, 1.0), kp(570, 4.0),
            kp(573, 8.0), kp(574, 3.0), kp(575, 0.0),
        ],
    }
}

/// Flagship 19.2 s sequenced preset settings: **Electronic Material — Spectral Sequence (576f)**.
/// Applies directly onto the selected object/text/layer (`SourceAlpha` + `ReplaceFill`, no generated orb!).
pub fn build_spectral_orb_settings() -> ElectronicMaterialSettings {
    let mut s = ElectronicMaterialSettings::default();
    s.preset_id = PRESET_SPECTRAL_ORB_ID.into();
    s.seed = 871263;
    s.mode = MaterialMode::ReplaceFill;
    s.shape.kind = ShapeKind::SourceAlpha;
    s.shape.enable_background = false;
    s.rescan.border_enabled = false;
    s.envelopes = build_spectral_orb_envelopes();
    // §16.3: avoid double CRT post-mask when virtual display rescan is enabled
    s.weave.post_mask_amount = 0.0;
    s.sanitize();
    s
}

/// Looping 4.0 s (120 f @ 30 fps) preset settings: **Electronic Material — Seamless Spectral (120f)**.
/// Applies directly onto the selected object/text/layer (`SourceAlpha` + `ReplaceFill`, no generated orb!).
pub fn build_seamless_orb_settings() -> ElectronicMaterialSettings {
    let mut s = ElectronicMaterialSettings::default();
    s.preset_id = PRESET_SEAMLESS_ORB_ID.into();
    s.seed = 871263;
    s.mode = MaterialMode::ReplaceFill;
    s.shape.kind = ShapeKind::SourceAlpha;
    s.shape.enable_background = false;
    s.rescan.enabled = false;
    s.rescan.border_enabled = false;

    // Exact integer cycles per 4.0 s period (§17)
    s.fg.rate_tps = 0.50; // 2 cycles / 4s
    s.fg.sec_rate_tps = 0.25; // 1 cycle / 4s
    s.fg.third_rate_tps = -0.25; // -1 cycle / 4s
    s.fg.gabor_rate_tps = 0.25;
    s.fg.anisotropy_rate_tps = 0.25;
    s.fg.time_mode = NoiseTimeMode::PeriodicQuadrature;
    s.fg.coarse_rate_hz = 0.25; // 1 cycle / 4s
    s.fg.mid_rate_hz = 0.50; // 2 cycles / 4s
    s.fg.fine_rate_hz = 1.00; // 4 cycles / 4s

    s.bg.rate_tps = -0.25; // -1 cycle / 4s
    s.bg.sec_rate_tps = 0.50; // 2 cycles / 4s
    s.bg.third_rate_tps = 0.25; // 1 cycle / 4s
    s.bg.gabor_rate_tps = -0.25;
    s.bg.anisotropy_rate_tps = 0.25;
    s.bg.time_mode = NoiseTimeMode::PeriodicQuadrature;
    s.bg.coarse_rate_hz = 0.25;
    s.bg.mid_rate_hz = 0.50;
    s.bg.fine_rate_hz = 1.00;
    s.bg.top_band_opacity = 0.0;

    // Silhouettes: integer cycles per 4s
    if let Some(c0) = s.silhouette.copies.get_mut(0) {
        c0.orbit_rate_tps = 0.25;
    }
    if let Some(c1) = s.silhouette.copies.get_mut(1) {
        c1.orbit_rate_tps = 0.25;
    }
    if let Some(c2) = s.silhouette.copies.get_mut(2) {
        c2.orbit_rate_tps = 0.50;
    }

    // Weave integer cycles
    s.weave.grid_a_rate_tps = 0.25;
    s.weave.grid_b_rate_tps = -0.25;
    s.weave.cross_rate_tps = 0.50;
    s.weave.post_mask_amount = 0.0;

    // Disable breakdown intro/outro & feedback for exact mathematical periodicity
    s.deflection.enabled = false;
    s.deflection.beam_mix = 0.0;
    s.analog.overdrive_mix = 0.02;
    s.optical.fine_strength = 0.18;
    s.optical.wide_strength = 0.03;
    s.collapse.enabled = false;
    s.collapse.scale_y = 1.0;
    s.collapse.residual_gain = 0.0;
    s.feedback.enabled = false;

    s.masters.intro_enabled = false;
    s.masters.outro_enabled = false;

    s.envelopes = EnvelopeSchedule {
        use_envelopes: false,
        seamless_loop: true,
        loop_period_frames: 120,
        ..EnvelopeSchedule::default()
    };

    s.sanitize();
    s
}

/// Default object-targeted settings when adding `EffectKind::ElectronicMaterial`
/// to any existing image, text, logo, shape, or video clip (never stamps an orb over user media!).
pub fn build_object_material_default() -> ElectronicMaterialSettings {
    let mut s = build_seamless_orb_settings();
    s.preset_id = "electronic_material.granular_spectral_surface.v1".into();
    s.mode = MaterialMode::Recolor;
    s.shape.kind = ShapeKind::SourceAlpha;
    s.shape.enable_background = false;
    s.shape.recolor_mix = 0.72;
    s.shape.source_guide_phase_depth = 0.18;
    s.silhouette.enabled = true;
    s.rescan.enabled = false;
    s.rescan.border_enabled = false;
    s.deflection.enabled = false;
    s.collapse.enabled = false;
    s.envelopes.use_envelopes = false;
    s.envelopes.seamless_loop = false;
    s.sanitize();
    s
}

/// Return all 10 built-in Electronic Material presets (all 10 target the selected object/text/layer!).
pub fn builtin_electronic_material_presets() -> Vec<ElectronicMaterialPresetSpec> {
    let mut list = Vec::with_capacity(10);

    // 1. Flagship 576f Sequence: Spectral Sequence (applies directly to object/text/layer!)
    list.push(ElectronicMaterialPresetSpec {
        id: PRESET_SPECTRAL_ORB_ID.into(),
        display_name: "Electronic Material — Spectral Sequence (576f)".into(),
        category: "Electronic Material".into(),
        is_composition: false,
        canvas_width: 1080,
        canvas_height: 1920,
        fps_num: 30,
        fps_den: 1,
        duration_frames: 576,
        initial_preview_frame: 165,
        requires_assets: false,
        seamless_loop: false,
        description: "Full 19.2 s evolving electronic material applied directly to your text, logo, object, or footage: clean spectral opening -> raster breakdown & HDR overdrive -> granular iridescent surface with orbiting chromatic rims -> vertical scan collapse.".into(),
        settings: build_spectral_orb_settings(),
    });

    // 2. Seamless 120f Loop: Seamless Spectral (applies directly to object/text/layer!)
    list.push(ElectronicMaterialPresetSpec {
        id: PRESET_SEAMLESS_ORB_ID.into(),
        display_name: "Electronic Material — Seamless Spectral (120f)".into(),
        category: "Electronic Material".into(),
        is_composition: false,
        canvas_width: 1080,
        canvas_height: 1920,
        fps_num: 30,
        fps_den: 1,
        duration_frames: 120,
        initial_preview_frame: 30,
        requires_assets: false,
        seamless_loop: true,
        description: "Exact 4.0 s (120 f @ 30 fps) seamless looping iridescent granular spectral material with orbiting chromatic rims applied directly to your text, logo, or object.".into(),
        settings: build_seamless_orb_settings(),
    });

    // 3. §18.1 Granular Spectral Surface (Object-targeted: replaces fill inside object alpha/shape)
    {
        let mut s = build_object_material_default();
        s.preset_id = "electronic_material.granular_spectral_surface.v1".into();
        s.mode = MaterialMode::ReplaceFill;
        s.shape.kind = ShapeKind::SourceAlpha;
        s.shape.enable_background = false;
        s.fg.frequency = 1.12;
        s.fg.quant_mix = 0.65;
        s.fg.quant_levels = 16;
        s.fg.spark_intensity = 0.38;
        s.fg.pit_depth = 0.12;
        s.weave.beat_weave_mix = 0.14;
        s.deflection.enabled = false;
        s.rescan.enabled = false;
        s.silhouette.enabled = false;
        s.sanitize();
        list.push(ElectronicMaterialPresetSpec {
            id: s.preset_id.clone(),
            display_name: "Granular Spectral Surface".into(),
            category: "Electronic Material".into(),
            is_composition: false,
            canvas_width: 1080,
            canvas_height: 1920,
            fps_num: 30,
            fps_den: 1,
            duration_frames: 120,
            initial_preview_frame: 30,
            requires_assets: false,
            seamless_loop: false,
            description: "Dense colored crystalline spectral fill applied directly to transparent text, logos, or shapes with exact alpha preservation.".into(),
            settings: s,
        });
    }

    // 4. §18.2 Raster Weave — Chromatic (Object-targeted: weaves chromatic moire into target object/image/video)
    {
        let mut s = build_object_material_default();
        s.preset_id = "electronic_material.raster_weave_chromatic.v1".into();
        s.mode = MaterialMode::Recolor;
        s.shape.kind = ShapeKind::SourceAlpha;
        s.shape.enable_background = false;
        s.shape.recolor_mix = 0.68;
        s.shape.source_guide_phase_depth = 0.20;
        s.silhouette.enabled = false;
        s.weave.enabled = true;
        s.weave.grid_a_pitch_px = 5.2;
        s.weave.grid_a_angle_deg = 0.0;
        s.weave.grid_b_pitch_px = 5.8;
        s.weave.grid_b_angle_deg = 4.0;
        s.weave.cross_pitch_px = 11.0;
        s.weave.cross_angle_deg = 90.0;
        s.weave.interference = WeaveInterference::Beat;
        s.weave.beat_weave_mix = 0.45;
        s.weave.post_mask_amount = 0.25;
        s.fg.threshold_weave_depth = 0.22;
        s.bg.threshold_weave_depth = 0.22;
        s.rescan.enabled = false;
        s.sanitize();
        list.push(ElectronicMaterialPresetSpec {
            id: s.preset_id.clone(),
            display_name: "Raster Weave — Chromatic".into(),
            category: "Electronic Material".into(),
            is_composition: false,
            canvas_width: 1080,
            canvas_height: 1920,
            fps_num: 30,
            fps_den: 1,
            duration_frames: 120,
            initial_preview_frame: 30,
            requires_assets: false,
            seamless_loop: false,
            description: "Crawling directional triple-grid chromatic moiré interference woven directly into the selected object, image, or video.".into(),
            settings: s,
        });
    }

    // 5. §18.3 Spectral Silhouette (Object-targeted: 4 recursive chromatic silhouettes around user object, center intact)
    {
        let mut s = build_object_material_default();
        s.preset_id = "electronic_material.spectral_silhouette.v1".into();
        s.mode = MaterialMode::Recolor;
        s.shape.kind = ShapeKind::SourceAlpha;
        s.shape.enable_background = false;
        s.shape.recolor_mix = 0.22;
        s.silhouette.enabled = true;
        s.silhouette.spatial_recursion_count = 4;
        s.silhouette.recursion_scale_step = 1.015;
        s.silhouette.recursion_dx_step = 12.0 / 1080.0;
        s.silhouette.recursion_dy_step = 7.0 / 1080.0;
        s.silhouette.recursion_alpha_decay = 0.72;
        s.silhouette.recursion_phase_step = 0.18;
        s.rescan.enabled = false;
        s.sanitize();
        list.push(ElectronicMaterialPresetSpec {
            id: s.preset_id.clone(),
            display_name: "Spectral Silhouette".into(),
            category: "Electronic Material".into(),
            is_composition: false,
            canvas_width: 1080,
            canvas_height: 1920,
            fps_num: 30,
            fps_den: 1,
            duration_frames: 120,
            initial_preview_frame: 30,
            requires_assets: false,
            seamless_loop: false,
            description: "4-copy recursive chromatic silhouettes stepping outward behind any transparent logo, text, or shape while preserving the object.".into(),
            settings: s,
        });
    }

    // 6. §18.4 Analog Raster Breakdown (Object-targeted: white bent HDR raster lines deflected by input luminance & edges)
    {
        let mut s = build_object_material_default();
        s.preset_id = "electronic_material.analog_raster_breakdown.v1".into();
        s.mode = MaterialMode::Recolor;
        s.shape.kind = ShapeKind::SourceLuma;
        s.shape.enable_background = false;
        s.shape.recolor_mix = 0.25;
        s.silhouette.enabled = false;
        s.deflection.enabled = true;
        s.deflection.pitch_px = 42.0;
        s.deflection.width_px = 3.0;
        s.deflection.guide_px = 30.0;
        s.deflection.column_px = 35.0;
        s.deflection.ripple_px = 8.0;
        s.deflection.jitter_px = 3.0;
        s.deflection.beam_gain = 1.8;
        s.deflection.beam_mix = 0.92;
        s.analog.enabled = true;
        s.analog.overdrive_mix = 0.55;
        s.optical.enabled = true;
        s.optical.wide_strength = 0.22;
        s.rescan.enabled = false;
        s.rescan.border_enabled = false;
        s.collapse.enabled = false;
        s.sanitize();
        list.push(ElectronicMaterialPresetSpec {
            id: s.preset_id.clone(),
            display_name: "Analog Raster Breakdown".into(),
            category: "Electronic Material".into(),
            is_composition: false,
            canvas_width: 1080,
            canvas_height: 1920,
            fps_num: 30,
            fps_den: 1,
            duration_frames: 60,
            initial_preview_frame: 15,
            requires_assets: false,
            seamless_loop: false,
            description: "Emissive white raster lines bent directly by the selected object/image luminance and edges with HDR overdrive and ringing.".into(),
            settings: s,
        });
    }

    // 7. §18.5 Optical Rescan Material (Object-targeted: virtual display triad + rotated optical sensor rescan on user media)
    {
        let mut s = build_object_material_default();
        s.preset_id = "electronic_material.optical_rescan_material.v1".into();
        s.mode = MaterialMode::Recolor;
        s.shape.kind = ShapeKind::SourceAlpha;
        s.shape.enable_background = false;
        s.shape.recolor_mix = 0.18;
        s.silhouette.enabled = false;
        s.rescan.enabled = true;
        s.rescan.border_enabled = false;
        s.rescan.display_width = 720;
        s.rescan.display_height = 1280;
        s.rescan.sensor_width = 960;
        s.rescan.sensor_height = 1706;
        s.rescan.triad_pitch_px = 5.4;
        s.rescan.sensor_angle_deg = 0.32;
        s.rescan.optical_blur_px = 0.45;
        s.rescan.mask_amount = 0.24;
        s.masters.texture_amount = 0.35;
        s.sanitize();
        list.push(ElectronicMaterialPresetSpec {
            id: s.preset_id.clone(),
            display_name: "Optical Rescan Material".into(),
            category: "Electronic Material".into(),
            is_composition: false,
            canvas_width: 1080,
            canvas_height: 1920,
            fps_num: 30,
            fps_den: 1,
            duration_frames: 120,
            initial_preview_frame: 30,
            requires_assets: false,
            seamless_loop: false,
            description: "Fine 720×1280 virtual display RGB triad mask resampled by a slightly rotated 960×1706 optical sensor applied to the selected object or image.".into(),
            settings: s,
        });
    }

    // 8. §18.6 Optical Feedback (Object-targeted: Delay(1) optical feedback trails radiating from your object/text)
    {
        let mut s = build_seamless_orb_settings();
        s.preset_id = "electronic_material.optical_feedback_orb.v1".into();
        s.mode = MaterialMode::ReplaceFill;
        s.shape.kind = ShapeKind::SourceAlpha;
        s.shape.enable_background = false;
        s.envelopes.seamless_loop = false;
        s.feedback.enabled = true;
        s.feedback.retention = 0.28;
        s.feedback.scale = 1.006;
        s.feedback.rotate_deg = 0.30;
        s.feedback.translate_x_px = 1.0;
        s.feedback.translate_y_px = 0.0;
        s.feedback.color_fold = 0.10;
        s.feedback.soft_limit = 2.5;
        s.sanitize();
        list.push(ElectronicMaterialPresetSpec {
            id: s.preset_id.clone(),
            display_name: "Optical Feedback Material".into(),
            category: "Electronic Material".into(),
            is_composition: false,
            canvas_width: 1080,
            canvas_height: 1920,
            fps_num: 30,
            fps_den: 1,
            duration_frames: 180,
            initial_preview_frame: 45,
            requires_assets: false,
            seamless_loop: false,
            description: "Delay(1) deterministic optical feedback trails with gentle zoom/rotation/color-fold radiating directly off your text, logo, or object.".into(),
            settings: s,
        });
    }

    // 9. §18.7 Red-Green Electronic Material (Object-targeted: warm crimson/green woven Gabor material on object)
    {
        let mut s = build_object_material_default();
        s.preset_id = "electronic_material.red_green_electronic.v1".into();
        s.mode = MaterialMode::ReplaceFill;
        s.shape.kind = ShapeKind::SourceAlpha;
        s.shape.enable_background = false;
        s.shape.recolor_mix = 0.78;
        s.fg.palette = s.bg.palette_c.clone();
        s.fg.pit_depth = 0.54;
        s.fg.w_gabor = 0.82;
        s.bg.palette_mix_b = 0.20;
        s.bg.palette_mix_c = 0.90;
        s.bg.pit_depth = 0.74;
        s.bg.w_gabor = 0.82;
        s.weave.beat_weave_mix = 0.78;
        s.rescan.enabled = false;
        s.rescan.border_enabled = false;
        s.sanitize();
        list.push(ElectronicMaterialPresetSpec {
            id: s.preset_id.clone(),
            display_name: "Red-Green Electronic Material".into(),
            category: "Electronic Material".into(),
            is_composition: false,
            canvas_width: 1080,
            canvas_height: 1920,
            fps_num: 30,
            fps_den: 1,
            duration_frames: 120,
            initial_preview_frame: 30,
            requires_assets: false,
            seamless_loop: false,
            description: "Warm crimson and electric green woven Gabor electronic material applied directly to your text, logo, or object with clean alpha.".into(),
            settings: s,
        });
    }

    // 10. §18.8 Clean Spectral Display (Object-targeted: clean spectral sheen + dark silhouette + phosphor triad on user object)
    {
        let mut s = build_object_material_default();
        s.preset_id = "electronic_material.clean_spectral_display.v1".into();
        s.mode = MaterialMode::Recolor;
        s.shape.kind = ShapeKind::SourceAlpha;
        s.shape.enable_background = false;
        s.shape.recolor_mix = 0.60;
        s.masters.texture_amount = 0.08;
        s.deflection.enabled = false;
        s.deflection.beam_mix = 0.0;
        s.rescan.enabled = true;
        s.rescan.border_enabled = false;
        s.rescan.mask_amount = 0.42;
        s.collapse.enabled = false;
        s.silhouette.enabled = true;
        s.sanitize();
        list.push(ElectronicMaterialPresetSpec {
            id: s.preset_id.clone(),
            display_name: "Clean Spectral Display".into(),
            category: "Electronic Material".into(),
            is_composition: false,
            canvas_width: 1080,
            canvas_height: 1920,
            fps_num: 30,
            fps_den: 1,
            duration_frames: 120,
            initial_preview_frame: 0,
            requires_assets: false,
            seamless_loop: false,
            description: "Clean opening-frame spectral display sheen, dark silhouette, and subtle phosphor triad applied directly to the selected object or image.".into(),
            settings: s,
        });
    }

    list
}

pub fn electronic_material_preset_by_id(id: &str) -> Option<ElectronicMaterialPresetSpec> {
    builtin_electronic_material_presets()
        .into_iter()
        .find(|p| p.id == id)
}

/// Validate a preset manifest for completeness, range bounds, and zero external asset refs (§16.6).
pub fn validate_preset_manifest(spec: &ElectronicMaterialPresetSpec) -> Result<(), String> {
    if spec.id.trim().is_empty() {
        return Err("Preset ID must not be empty".into());
    }
    if spec.display_name.trim().is_empty() {
        return Err("Preset display_name must not be empty".into());
    }
    if spec.canvas_width < 64 || spec.canvas_height < 64 {
        return Err("Preset canvas dimensions out of bounds".into());
    }
    if spec.fps_num == 0 || spec.fps_den == 0 {
        return Err("Preset fps rational invalid".into());
    }
    if spec.duration_frames == 0 {
        return Err("Preset duration_frames must be > 0".into());
    }
    if spec.requires_assets {
        return Err("Built-in Electronic Material preset must not require external assets".into());
    }
    if spec.settings.fg.palette.len() < 2 || spec.settings.bg.palette.len() < 2 {
        return Err("FG/BG palettes must contain >= 2 stops".into());
    }
    if spec.id == PRESET_SPECTRAL_ORB_ID {
        if spec.duration_frames != 576 || spec.initial_preview_frame != 165 {
            return Err("Spectral Orb duration/preview_frame mismatch".into());
        }
        if !spec.settings.envelopes.use_envelopes
            || spec.settings.envelopes.beam_mix.len() < 10
            || spec.settings.envelopes.collapse_scale_y.len() < 6
        {
            return Err("Spectral Orb missing required timeline envelopes".into());
        }
    }
    if spec.id == PRESET_SEAMLESS_ORB_ID {
        if spec.duration_frames != 120 || !spec.seamless_loop || !spec.settings.envelopes.seamless_loop {
            return Err("Seamless Orb must be 120-frame seamless loop".into());
        }
        if spec.settings.feedback.enabled || spec.settings.deflection.enabled {
            return Err("Seamless Orb must stay stateless with beam disabled".into());
        }
    }
    Ok(())
}

/// Create an independent editable procedural Electronic Material composition inside `nle`
/// (and optionally add a linked `ClipKind::Composition` clip on the Video timeline with zero file import!).
pub fn create_electronic_material_composition(
    nle: &mut crate::nle::NleProject,
    preset_id: &str,
    add_to_video_timeline: bool,
) -> Result<serde_json::Value, String> {
    let spec = electronic_material_preset_by_id(preset_id)
        .ok_or_else(|| format!("Unknown Electronic Material preset '{preset_id}'"))?;
    validate_preset_manifest(&spec)?;

    let comp_num = nle.alloc_id();
    let comp_id = format!("comp-em-{comp_num}");
    let layer_id = nle.alloc_id();
    let fx_id = nle.alloc_id();

    let mut params: HashMap<String, f32> = HashMap::new();
    spec.settings.sync_to_params_map(&mut params);
    let mut str_params: HashMap<String, String> = HashMap::new();
    str_params.insert("preset_id".into(), spec.id.clone());

    let fx = crate::nle::EffectLayer {
        id: fx_id,
        name: spec.display_name.clone(),
        kind: crate::nle::EffectKind::ElectronicMaterial,
        enabled: true,
        opacity: 1.0,
        blend_mode: crate::nle::BlendMode::Normal,
        params,
        string_params: str_params,
        electronic_material: Some(spec.settings.clone()),
        ..crate::nle::EffectLayer::default()
    };

    let layer = crate::compositor::ImageLayer {
        id: layer_id,
        name: spec.display_name.clone(),
        visible: true,
        opacity: 1.0,
        blend_mode: crate::nle::BlendMode::Normal,
        effects: vec![fx],
        content: crate::compositor::ImageLayerContent::Solid {
            color: [0, 0, 0, 255],
        },
        in_frame: 0,
        out_frame: spec.duration_frames,
        ..crate::compositor::ImageLayer::default()
    };

    let doc = crate::compositor::ImageDocument {
        id: comp_num,
        comp_id: comp_id.clone(),
        name: spec.display_name.clone(),
        canvas_width: spec.canvas_width,
        canvas_height: spec.canvas_height,
        background_rgba: [0, 0, 0, 255],
        stack_mode: crate::compositor::ImageStackMode::ExplicitStack,
        timing: Some(crate::compositor::CompositionTiming {
            fps_num: spec.fps_num,
            fps_den: spec.fps_den,
            duration_frames: spec.duration_frames,
        }),
        layers: vec![layer],
        master_fx: Vec::new(),
        next_id: fx_id + 10,
    };

    nle.compositions.push(doc.clone());
    nle.active_comp_id = Some(comp_id.clone());
    nle.image_doc = Some(doc);
    nle.image_doc_enabled = true;
    nle.image_stack_mode = crate::compositor::ImageStackMode::ExplicitStack;

    // Configure canvas if empty project
    if !nle.has_clips() && !nle.lock_canvas {
        nle.width = spec.canvas_width;
        nle.height = spec.canvas_height;
        nle.fps = spec.fps_num as f64 / spec.fps_den.max(1) as f64;
        nle.fps_rational = format!("{}/{}", spec.fps_num, spec.fps_den);
    }

    let mut clip_id: Option<u64> = None;
    if add_to_video_timeline {
        let track_idx = nle
            .tracks
            .iter()
            .position(|t| t.targeted && !t.locked)
            .unwrap_or(0);
        let start_f = if nle.tracks.get(track_idx).map(|t| t.clips.is_empty()).unwrap_or(true) {
            0
        } else {
            let rate = crate::timecode::Rate::from_f64(nle.fps);
            nle.tracks[track_idx]
                .clips
                .iter()
                .map(|c| c.timeline_end_at(rate))
                .max()
                .unwrap_or(0)
        };
        let cid = nle.add_composition_clip(
            track_idx,
            &comp_id,
            start_f,
            spec.duration_frames,
            "editable",
            "",
            None,
        )?;
        // Set work area cleanly if this is the first clip on the timeline
        if start_f == 0 {
            nle.work_in = Some(0);
            nle.work_out = Some(spec.duration_frames);
            nle.loop_work_area = spec.seamless_loop;
        }
        clip_id = Some(cid);
    }

    Ok(serde_json::json!({
        "ok": true,
        "preset_id": spec.id,
        "display_name": spec.display_name,
        "comp_id": comp_id,
        "layer_id": layer_id,
        "effect_id": fx_id,
        "clip_id": clip_id,
        "width": spec.canvas_width,
        "height": spec.canvas_height,
        "fps_num": spec.fps_num,
        "fps_den": spec.fps_den,
        "duration_frames": spec.duration_frames,
        "initial_preview_frame": spec.initial_preview_frame,
        "seamless_loop": spec.seamless_loop,
    }))
}
