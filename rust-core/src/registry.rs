//! Authoritative Rust parameter registry & metadata schema for all 28 effect layers
//! and all 53 Dither Engine algorithms (Audit §3.1 & Modulation Spec §7.3).
//! Exported in `ds_get_catalog_json()` so Lua UI never duplicates ranges, units, or conditions.

use serde::{Deserialize, Serialize};

pub const CATALOG_SCHEMA_VERSION: u32 = 2;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChoiceOption {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ParamCondition {
    pub key: String,
    pub values: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ParamSpec {
    pub id: String,
    pub label: String,
    pub group: String,
    /// "float" | "int" | "bool" | "choice" | "seed"
    pub kind: String,
    pub default_num: Option<f32>,
    pub default_str: Option<String>,
    pub min: f32,
    pub max: f32,
    pub hard_min: f32,
    pub hard_max: f32,
    pub unit: String,
    /// "linear" | "log" | "angle"
    pub scale: String,
    /// "linear" | "step"
    pub keyframe: String,
    pub choices: Vec<ChoiceOption>,
    pub advanced: bool,
    pub show_when: Option<ParamCondition>,
    pub help: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EffectSchema {
    pub kind: String,
    pub label: String,
    pub category: String,
    pub renderer_version: u32,
    pub supports_mask: bool,
    pub supports_gradient: bool,
    pub supports_history: bool,
    pub has_basic_toggle: bool,
    pub params: Vec<ParamSpec>,
}

fn p_float(
    id: &str,
    label: &str,
    group: &str,
    def: f32,
    min: f32,
    max: f32,
    unit: &str,
    advanced: bool,
    help: &str,
) -> ParamSpec {
    ParamSpec {
        id: id.into(),
        label: label.into(),
        group: group.into(),
        kind: "float".into(),
        default_num: Some(def),
        default_str: None,
        min,
        max,
        hard_min: min,
        hard_max: max,
        unit: unit.into(),
        scale: "linear".into(),
        keyframe: "linear".into(),
        choices: Vec::new(),
        advanced,
        show_when: None,
        help: help.into(),
    }
}

fn p_log(
    id: &str,
    label: &str,
    group: &str,
    def: f32,
    min: f32,
    max: f32,
    unit: &str,
    advanced: bool,
    help: &str,
) -> ParamSpec {
    let mut p = p_float(id, label, group, def, min, max, unit, advanced, help);
    p.scale = "log".into();
    p
}

fn p_int(
    id: &str,
    label: &str,
    group: &str,
    def: i32,
    min: i32,
    max: i32,
    unit: &str,
    advanced: bool,
    help: &str,
) -> ParamSpec {
    ParamSpec {
        id: id.into(),
        label: label.into(),
        group: group.into(),
        kind: "int".into(),
        default_num: Some(def as f32),
        default_str: None,
        min: min as f32,
        max: max as f32,
        hard_min: min as f32,
        hard_max: max as f32,
        unit: unit.into(),
        scale: "linear".into(),
        keyframe: "step".into(),
        choices: Vec::new(),
        advanced,
        show_when: None,
        help: help.into(),
    }
}

fn p_bool(
    id: &str,
    label: &str,
    group: &str,
    def: bool,
    advanced: bool,
    help: &str,
) -> ParamSpec {
    ParamSpec {
        id: id.into(),
        label: label.into(),
        group: group.into(),
        kind: "bool".into(),
        default_num: Some(if def { 1.0 } else { 0.0 }),
        default_str: None,
        min: 0.0,
        max: 1.0,
        hard_min: 0.0,
        hard_max: 1.0,
        unit: String::new(),
        scale: "linear".into(),
        keyframe: "step".into(),
        choices: Vec::new(),
        advanced,
        show_when: None,
        help: help.into(),
    }
}

fn p_choice(
    id: &str,
    label: &str,
    group: &str,
    def: &str,
    opts: &[(&str, &str)],
    advanced: bool,
    help: &str,
) -> ParamSpec {
    ParamSpec {
        id: id.into(),
        label: label.into(),
        group: group.into(),
        kind: "choice".into(),
        default_num: None,
        default_str: Some(def.into()),
        min: 0.0,
        max: (opts.len().saturating_sub(1)) as f32,
        hard_min: 0.0,
        hard_max: (opts.len().saturating_sub(1)) as f32,
        unit: String::new(),
        scale: "linear".into(),
        keyframe: "step".into(),
        choices: opts
            .iter()
            .map(|(v, l)| ChoiceOption {
                value: (*v).into(),
                label: (*l).into(),
            })
            .collect(),
        advanced,
        show_when: None,
        help: help.into(),
    }
}

fn p_seed(id: &str, label: &str, group: &str, def: &str, advanced: bool, help: &str) -> ParamSpec {
    ParamSpec {
        id: id.into(),
        label: label.into(),
        group: group.into(),
        kind: "seed".into(),
        default_num: None,
        default_str: Some(def.into()),
        min: 0.0,
        max: 999999.0,
        hard_min: 0.0,
        hard_max: 999999.0,
        unit: String::new(),
        scale: "linear".into(),
        keyframe: "step".into(),
        choices: Vec::new(),
        advanced,
        show_when: None,
        help: help.into(),
    }
}

fn with_cond(mut p: ParamSpec, key: &str, vals: &[&str]) -> ParamSpec {
    p.show_when = Some(ParamCondition {
        key: key.into(),
        values: vals.iter().map(|s| (*s).into()).collect(),
    });
    p
}

pub fn cached_effect_schemas() -> &'static [EffectSchema] {
    static SCHEMAS: std::sync::OnceLock<Vec<EffectSchema>> = std::sync::OnceLock::new();
    SCHEMAS.get_or_init(build_effect_schemas_inner).as_slice()
}

pub fn build_effect_schemas() -> Vec<EffectSchema> {
    cached_effect_schemas().to_vec()
}

fn build_effect_schemas_inner() -> Vec<EffectSchema> {
    vec![
        // 1. Dither Engine Layer
        EffectSchema {
            kind: "Dither".into(),
            label: "Dither Engine".into(),
            category: "Dither".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: true,
            has_basic_toggle: false,
            params: vec![
                p_float("spread_mul", "Spread Multiply", "Dither", 1.0, 0.0, 2.5, "x", false, "Scales active algorithm spread/strength"),
                p_float("bias_add", "Threshold Bias", "Dither", 0.0, -0.5, 0.5, "", false, "Adds brightness offset to dither thresholds"),
            ],
        },
        // 2. Spectral Phosphor Modulation (Full Companion Spec!)
        EffectSchema {
            kind: "SpectralPhosphor".into(),
            label: "Spectral Phosphor".into(),
            category: "Signal & Phosphor".into(),
            renderer_version: 1,
            supports_mask: true,
            supports_gradient: true,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                // Mode & Diagnostics
                p_choice("mode", "Carrier Mode", "Carrier", "dual_carrier", &[
                    ("dual_carrier", "Dual Carrier"),
                    ("phase_contours", "Phase Contours"),
                    ("adaptive_fm", "Adaptive FM"),
                    ("rgb_spectral", "RGB Spectral"),
                ], false, "Dual carrier separates sparse dark traces from dense subject waves"),
                p_choice("diagnostic", "Preview View", "Carrier", "final", &[
                    ("final", "Final"),
                    ("guide", "Guide"),
                    ("phase_contours", "Phase Contours"),
                    ("density_map", "Density Map"),
                    ("nyquist_overload", "Nyquist Alias"),
                    ("emission_only", "Emission Only"),
                    ("glow_only", "Glow Only"),
                ], false, "Inspect intermediate signals to tune density, aliasing, and glow"),
                // Carrier Geometry
                p_log("background_spacing_px", "Coarse Spacing", "Carrier", 64.0, 2.0, 256.0, "px", false, "Base period in dark background regions"),
                with_cond(
                    p_log("highlight_spacing_px", "Fine Spacing", "Carrier", 4.5, 2.0, 64.0, "px", false, "Dense trace period inside bright subject"),
                    "mode", &["dual_carrier", "adaptive_fm"],
                ),
                p_float("line_width_px", "Trace Width", "Carrier", 1.1, 0.25, 8.0, "px", false, "Physical full width of primary traces"),
                with_cond(
                    p_float("fine_width_px", "Fine Width", "Carrier", 0.8, 0.25, 6.0, "px", false, "Physical full width of dense subject traces"),
                    "mode", &["dual_carrier", "adaptive_fm"],
                ),
                p_float("angle_deg", "Angle", "Carrier", 0.0, 0.0, 360.0, "deg", false, "Trace orientation (0=horizontal, 90=vertical)"),
                with_cond(
                    p_float("coarse_phase_amplitude_rad", "Coarse Bend", "Carrier", 3.0, -40.0, 40.0, "rad", false, "Guide bending on sparse background traces"),
                    "mode", &["dual_carrier"],
                ),
                with_cond(
                    p_float("fine_phase_amplitude_rad", "Fine Bend", "Carrier", 8.0, -80.0, 80.0, "rad", false, "Guide phase modulation inside fine subject traces"),
                    "mode", &["dual_carrier"],
                ),
                with_cond(
                    p_float("phase_amplitude_rad", "Phase Bend", "Carrier", 8.0, -150.0, 150.0, "rad", false, "Guide-driven phase bending in radians"),
                    "mode", &["phase_contours", "adaptive_fm", "rgb_spectral"],
                ),
                with_cond(
                    p_float("fine_gate_low", "Fine Gate Low", "Carrier", 0.12, 0.0, 0.95, "", true, "Guide level where dense carrier starts fading in"),
                    "mode", &["dual_carrier"],
                ),
                with_cond(
                    p_float("fine_gate_high", "Fine Gate High", "Carrier", 0.50, 0.05, 1.0, "", true, "Guide level where dense carrier reaches full strength"),
                    "mode", &["dual_carrier"],
                ),
                with_cond(
                    p_float("density_gamma", "Density Curve", "Carrier", 1.7, 0.2, 4.0, "", true, "Non-linear response of adaptive FM density"),
                    "mode", &["adaptive_fm"],
                ),
                with_cond(
                    p_float("density_mix", "Density Mix", "Carrier", 0.8, 0.0, 1.0, "", true, "Blend between flat carrier and integrated FM"),
                    "mode", &["adaptive_fm"],
                ),
                with_cond(
                    p_choice("phase_memory", "Phase Memory", "Carrier", "continuous", &[
                        ("continuous", "Continuous"),
                        ("leaky", "Leaky Reset"),
                    ], true, "Continuous keeps true FM memory; Leaky returns to flat alignment"),
                    "mode", &["adaptive_fm"],
                ),
                p_choice("waveform", "Waveform", "Carrier", "crest", &[
                    ("crest", "Crest"),
                    ("pulse", "Pulse"),
                    ("triangle", "Triangle"),
                    ("sine", "Sine"),
                ], true, "Trace cross-section profile"),
                with_cond(
                    p_float("pulse_duty", "Pulse Duty", "Carrier", 0.28, 0.02, 0.98, "", true, "Lit fraction for Pulse waveform"),
                    "waveform", &["pulse"],
                ),
                p_float("edge_softness_px", "Edge Softness", "Carrier", 0.5, 0.1, 2.0, "px", true, "Antialiasing footprint around trace edge"),
                p_float("phase_offset_rad", "Phase Offset", "Carrier", 0.0, -3.1416, 3.1416, "rad", false, "Static/animated carrier phase shift"),
                with_cond(
                    p_float("fine_phase_offset_rad", "Fine Phase Offset", "Carrier", 0.0, -3.1416, 3.1416, "rad", true, "Independent fine-carrier phase offset for dual-carrier loops"),
                    "mode", &["dual_carrier"],
                ),
                // Guide Signal
                p_choice("guide_source", "Guide Input", "Guide", "luma709", &[
                    ("luma709", "Luma 709"),
                    ("luma_linear", "Linear Luma"),
                    ("red", "Red"),
                    ("green", "Green"),
                    ("blue", "Blue"),
                    ("max_rgb", "Max RGB"),
                    ("edge_mag", "Edge Mag"),
                    ("alpha", "Alpha"),
                ], true, "Channel used to deform and gate traces"),
                p_float("guide_black", "Guide Black", "Guide", 0.04, 0.0, 0.95, "", true, "Black point clip so dark background stays flat"),
                p_float("guide_white", "Guide White", "Guide", 0.85, 0.05, 1.0, "", true, "White point for peak modulation"),
                p_float("guide_gamma", "Guide Gamma", "Guide", 1.0, 0.2, 4.0, "", true, "Midtone curve for guide signal"),
                p_float("guide_blur_px", "Guide Smooth", "Guide", 0.8, 0.0, 16.0, "px", true, "Gaussian pre-smoothing to prevent chaotic phase folds"),
                p_float("edge_mix", "Edge Boost", "Guide", 0.0, 0.0, 1.0, "", true, "Mix Sobel edge magnitude into the guide"),
                p_bool("invert_guide", "Invert Guide", "Guide", false, true, "Negative relief guide"),
                // Colour & Emission
                p_choice("color_mode", "Color Mapping", "Colour", "gradient", &[
                    ("gradient", "Gradient"),
                    ("source_rgb", "Source RGB"),
                    ("monochrome", "Monochrome"),
                    ("channel_phase", "Phase Cycle"),
                ], false, "Ordered gradient ramp, source photo RGB, mono phosphor, or phase trend"),
                p_choice("gradient_interp", "Ramp Space", "Colour", "linear_rgb", &[
                    ("linear_rgb", "Linear RGB"),
                    ("ok_lab", "OkLab"),
                    ("stepped", "Stepped"),
                ], true, "Colour interpolation between gradient stops"),
                p_float("background_trace_gain", "Bg Trace Gain", "Colour", 0.65, 0.0, 4.0, "", false, "Luminance of sparse dark-field traces"),
                p_float("emission_gain", "Emission Gain", "Colour", 2.4, 0.0, 12.0, "", false, "Linear radiance scale for bright subject traces"),
                p_float("core_whitening", "White Core", "Colour", 0.35, 0.0, 1.0, "", true, "Blend intense trace centres toward hot white"),
                p_float("color_gamma", "Color Gamma", "Colour", 0.8, 0.2, 4.0, "", true, "Shifts midtones along the emission gradient"),
                // Imperfections & Stipple
                p_float("jitter_px", "Jitter", "Signal", 0.45, 0.0, 5.0, "px", false, "High-frequency analog beam jitter"),
                p_float("wander_px", "Wander", "Signal", 1.2, 0.0, 20.0, "px", true, "Broad low-frequency line drift"),
                p_float("dropout", "Dropout", "Signal", 0.16, 0.0, 1.0, "", false, "Probability of analog trace breaks on fine carrier"),
                p_float("stipple_amount", "Stipple", "Signal", 0.35, 0.0, 1.0, "", false, "Discrete luminous phosphor dots around subject"),
                p_float("stipple_density", "Stipple Density", "Signal", 0.025, 0.0, 0.25, "", true, "Candidate particle occupancy per reference area"),
                p_float("stipple_radius_px", "Stipple Size", "Signal", 0.45, 0.15, 3.0, "px", true, "Particle dot radius"),
                p_float("stipple_edge_mix", "Stipple Edge", "Signal", 0.30, 0.0, 1.0, "", true, "Bias particles toward high-contrast silhouettes"),
                p_float("ambient_dust", "Ambient Dust", "Signal", 0.0, 0.0, 0.25, "", true, "Allow sparse luminous specks in dark background"),
                p_float("jitter_scale_px", "Jitter Scale", "Signal", 1.8, 0.5, 32.0, "px", true, "Spatial correlation of fine jitter"),
                p_float("wander_scale_px", "Wander Scale", "Signal", 24.0, 4.0, 256.0, "px", true, "Spatial correlation of broad wander"),
                p_float("dropout_scale_px", "Dropout Scale", "Signal", 2.0, 0.5, 64.0, "px", true, "Segment length of trace breaks"),
                p_seed("seed", "Noise Seed", "Signal", "42", true, "Deterministic 64-bit seed string"),
                // Linear Glow & Tone Map
                p_bool("glow_enabled", "Internal Glow", "Glow", true, false, "Enable linear multi-scale phosphor bloom"),
                p_float("glow_strength", "Glow Strength", "Glow", 1.2, 0.0, 8.0, "", false, "Halo radiance multiplier"),
                p_choice("threshold_mode", "Extract Mode", "Glow", "max_channel", &[
                    ("max_channel", "Max Channel"),
                    ("luma", "Linear Luma"),
                    ("unthresholded", "All Emission"),
                ], true, "Max Channel ensures deep blues and violets glow strongly"),
                p_float("glow_threshold", "Threshold", "Glow", 0.20, 0.0, 4.0, "", true, "Linear threshold for halo extraction"),
                p_float("glow_knee", "Soft Knee", "Glow", 0.15, 0.0, 2.0, "", true, "Smooth roll-in around threshold"),
                p_log("near_radius_px", "Near Sigma", "Glow", 2.0, 0.5, 32.0, "px", true, "Tight inner phosphor glow sigma"),
                p_log("medium_radius_px", "Med Sigma", "Glow", 6.0, 0.5, 48.0, "px", true, "Medium coloured halo sigma"),
                p_log("wide_radius_px", "Wide Sigma", "Glow", 18.0, 0.5, 64.0, "px", true, "Broad atmospheric haze sigma"),
                p_float("near_weight", "Near Weight", "Glow", 0.60, 0.0, 2.0, "", true, "Relative weight of near halo"),
                p_float("medium_weight", "Med Weight", "Glow", 0.30, 0.0, 2.0, "", true, "Relative weight of medium halo"),
                p_float("wide_weight", "Wide Weight", "Glow", 0.10, 0.0, 2.0, "", true, "Relative weight of wide haze"),
                p_float("exposure_ev", "Exposure", "Glow", 0.0, -4.0, 4.0, "ev", true, "Display exposure in stops before tone mapping"),
                p_choice("tonemap", "Tone Map", "Glow", "peak_preserving", &[
                    ("peak_preserving", "Peak Preserve"),
                    ("shoulder", "Soft Shoulder"),
                    ("legacy_clip", "Hard Clip"),
                ], true, "Display highlight compression curve"),
                // Time, Alpha & Quality
                p_float("phase_speed_rad_s", "Phase Speed", "Time", 0.0, -20.0, 20.0, "rad/s", true, "FPS-independent wave scroll speed"),
                p_choice("noise_motion", "Noise Motion", "Time", "locked", &[
                    ("locked", "Locked"),
                    ("advected", "Advected"),
                    ("animated", "24Hz Boil"),
                ], true, "Controls temporal stability of analog noise and stipple"),
                p_float("noise_speed_px_s", "Noise Drift", "Time", 0.0, -120.0, 120.0, "px/s", true, "Advection speed along trace tangent"),
                p_choice("alpha_policy", "Alpha Policy", "Quality", "opaque_canvas", &[
                    ("opaque_canvas", "Opaque Canvas"),
                    ("preserve", "Preserve Matte"),
                    ("expanded_glow", "Expanded Glow"),
                ], true, "How output alpha treats background and glow halos"),
                p_choice("sampling", "AA Quality", "Quality", "auto", &[
                    ("auto", "Auto Adaptive"),
                    ("fast", "Fast 1x"),
                    ("ss2x2", "2x2 SSAA"),
                    ("ss4x4", "4x4 SSAA"),
                ], true, "Auto supersamples steep bends approaching Nyquist"),
                p_bool("absolute_pixels", "Absolute px", "Quality", false, true, "Lock sizes to output pixels instead of 800p reference"),
            ],
        },
        // 3. Linear Multi-Scale Bloom Glow
        EffectSchema {
            kind: "Bloom".into(),
            label: "Bloom Glow".into(),
            category: "Light & Glow".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("threshold", "Threshold", "Glow", 0.55, 0.0, 2.0, "", false, "Linear highlight extraction threshold"),
                p_float("intensity", "Glow Strength", "Glow", 0.85, 0.0, 4.0, "", false, "Halo intensity added to sharp source"),
                p_log("radius", "Radius", "Glow", 5.0, 0.5, 48.0, "px", false, "Primary Gaussian blur sigma"),
                p_float("knee", "Soft Knee", "Glow", 0.20, 0.0, 1.5, "", true, "Smooth threshold transition width"),
                p_choice("threshold_mode", "Extract", "Glow", "max_channel", &[
                    ("max_channel", "Max Channel"),
                    ("luma", "Linear Luma"),
                    ("unthresholded", "All"),
                ], true, "Max Channel preserves saturated blue/red glow"),
                p_choice("tonemap", "Tone Map", "Glow", "shoulder", &[
                    ("shoulder", "Soft Shoulder"),
                    ("peak_preserving", "Peak Preserve"),
                    ("legacy_clip", "Legacy Clip"),
                ], true, "Highlight compression curve"),
                p_float("wide_weight", "Wide Haze", "Glow", 0.20, 0.0, 1.0, "", true, "Amount of 3x wide atmospheric bloom"),
                p_float("exposure_ev", "Exposure", "Glow", 0.0, -3.0, 3.0, "ev", true, "Post-bloom display exposure"),
                p_choice("alpha_policy", "Alpha", "Glow", "preserve", &[
                    ("preserve", "Preserve"),
                    ("expanded_glow", "Expanded Glow"),
                    ("opaque_canvas", "Opaque"),
                ], true, "Alpha compositing semantics"),
                p_bool("glow_only", "Glow Only", "Glow", false, true, "Preview extracted glow halo isolated"),
            ],
        },
        // 4. Color Grade (Expanded Audit §8.1)
        EffectSchema {
            kind: "ColorGrade".into(),
            label: "Color Grade".into(),
            category: "Color & Tone".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("exposure", "Exposure", "Tone", 0.0, -3.0, 3.0, "ev", false, "Linear stop exposure multiplier (2^EV)"),
                p_float("brightness", "Brightness", "Tone", 0.0, -0.6, 0.6, "", false, "Perceptual lift offset"),
                p_float("contrast", "Contrast", "Tone", 0.15, -1.0, 1.5, "", false, "Mid-pivot contrast curve"),
                p_float("gamma", "Gamma", "Tone", 1.0, 0.25, 3.0, "", false, "Midtone power curve"),
                p_float("saturation", "Saturation", "Color", 0.0, -1.0, 2.0, "", false, "Chroma saturation boost/cut"),
                p_float("hue_shift", "Hue Shift", "Color", 0.0, -180.0, 180.0, "deg", false, "Circular hue rotation"),
                p_float("temperature", "Temperature", "Color", 0.0, -1.0, 1.0, "", false, "Warm amber <-> cool cyan balance"),
                p_float("tint", "Tint", "Color", 0.0, -1.0, 1.0, "", true, "Green <-> magenta tint balance"),
                p_float("vibrance", "Vibrance", "Color", 0.0, -1.0, 1.5, "", true, "Boosts muted colours while protecting saturated tones"),
                p_float("black_point", "Black In", "Levels", 0.0, 0.0, 0.90, "", true, "Input shadow clip level"),
                p_float("white_point", "White In", "Levels", 1.0, 0.10, 1.0, "", true, "Input highlight clip level"),
                p_float("shadows", "Shadows", "Lift/Gain", 0.0, -1.0, 1.0, "", true, "Lift or crush shadow tones"),
                p_float("highlights", "Highlights", "Lift/Gain", 0.0, -1.0, 1.0, "", true, "Recover or push highlight tones"),
                p_int("posterize", "Posterize", "Stylize", 0, 0, 32, "", true, "Quantize levels per channel (0 = off)"),
            ],
        },
        // 5. Pixelate & Raster Mosaic (§8.2)
        EffectSchema {
            kind: "Pixelate".into(),
            label: "Pixelate".into(),
            category: "Geometry".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_int("scale", "Cell Size", "Grid", 4, 1, 96, "px", false, "Mosaic block width (and height if aspect=1)"),
                p_float("aspect", "Cell Aspect", "Grid", 1.0, 0.25, 4.0, "x", true, "Height-to-width ratio for non-square CRT/pixel blocks"),
                p_choice("shape", "Cell Shape", "Grid", "square", &[
                    ("square", "Square/Rect"),
                    ("hex", "Hexagon"),
                    ("diamond", "Diamond"),
                ], true, "Tessellation cell geometry"),
                p_choice("sample_mode", "Sampling", "Grid", "mean", &[
                    ("mean", "Area Mean"),
                    ("nearest", "Center Point"),
                ], true, "Mean prevents shimmer; Nearest gives crisp pixel sampling"),
                p_float("grid_outline", "Cell Grid", "Grid", 0.0, 0.0, 1.0, "", true, "Subtle dark gap around each mosaic cell"),
            ],
        },
        // 6. CRT & Scanlines (§8.3)
        EffectSchema {
            kind: "CrtScanlines".into(),
            label: "CRT & Scanlines".into(),
            category: "Analog & CRT".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("scanlines", "Scanlines", "Beam", 0.45, 0.0, 1.0, "", false, "Scanline gap depth"),
                p_float("pitch", "Scan Pitch", "Beam", 3.0, 1.5, 12.0, "px", false, "Vertical distance between CRT scanlines"),
                p_float("curvature", "Curvature", "Geometry", 0.12, 0.0, 0.65, "", false, "Barrel glass screen distortion"),
                p_float("bloom", "Halation", "Optics", 0.35, 0.0, 2.0, "", false, "Linear phosphor halation glow"),
                p_choice("mask_type", "Phosphor Mask", "Mask", "aperture_grille", &[
                    ("none", "Off"),
                    ("aperture_grille", "Aperture Grille"),
                    ("slot_mask", "Slot Mask"),
                    ("shadow_dot", "Shadow Dot"),
                ], false, "Subpixel RGB phosphor triad pattern"),
                p_float("mask_strength", "Mask Depth", "Mask", 0.22, 0.0, 1.0, "", true, "Phosphor mask modulation strength"),
                p_float("mask_pitch", "Triad Pitch", "Mask", 3.0, 2.0, 12.0, "px", true, "Width of one RGB phosphor triad"),
                p_float("beam_width", "Beam Width", "Beam", 0.72, 0.25, 1.5, "", true, "Gaussian scan beam thickness (expands with brightness)"),
                p_float("convergence_x", "Conv R/B X", "Optics", 0.6, -8.0, 8.0, "px", true, "Horizontal R/B beam misconvergence"),
                p_float("convergence_y", "Conv R/B Y", "Optics", 0.0, -8.0, 8.0, "px", true, "Vertical R/B beam misconvergence"),
                p_float("corner_radius", "Bezel Corner", "Geometry", 0.04, 0.0, 0.25, "", true, "Rounded CRT tube corner mask"),
                p_float("vignette", "Tube Vignette", "Optics", 0.25, 0.0, 1.0, "", true, "Glass edge light falloff"),
                p_float("phase_turns", "Scanline Roll Phase", "Motion", 0.0, -4.0, 4.0, "turns", true, "Continuous seamless CRT scanline roll offset in turns"),
            ],
        },
        // 7. Chromatic Shift (§8.4)
        EffectSchema {
            kind: "ChromaticAberration".into(),
            label: "Chromatic Shift".into(),
            category: "Analog & CRT".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("amount", "Dispersion", "Shift", 4.0, -32.0, 32.0, "px", false, "Primary R/B channel offset"),
                p_choice("mode", "Shift Mode", "Shift", "linear", &[
                    ("linear", "Linear Axis"),
                    ("radial", "Lens Radial"),
                    ("tangential", "Tangential"),
                ], false, "Linear offset or camera lens radial fringing"),
                p_float("angle_deg", "Angle", "Shift", 0.0, 0.0, 360.0, "deg", true, "Axis direction for Linear mode"),
                p_float("green_offset", "Green Offset", "Shift", 0.0, -16.0, 16.0, "px", true, "Independent green channel shift"),
                with_cond(
                    p_float("center_x", "Center X", "Lens", 0.5, 0.0, 1.0, "", true, "Optical axis X for radial dispersion"),
                    "mode", &["radial", "tangential", "barrel"],
                ),
                with_cond(
                    p_float("center_y", "Center Y", "Lens", 0.5, 0.0, 1.0, "", true, "Optical axis Y for radial dispersion"),
                    "mode", &["radial", "tangential", "barrel"],
                ),
                p_choice("border", "Border", "Quality", "clamp", &[
                    ("clamp", "Clamp"),
                    ("mirror", "Mirror"),
                    ("black", "Black"),
                ], true, "Out-of-frame sampling policy"),
            ],
        },
        // 8. Glitch Slice (§8.5)
        EffectSchema {
            kind: "GlitchSlice".into(),
            label: "Glitch Slice".into(),
            category: "Signal & Glitch".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("intensity", "Intensity", "Glitch", 0.45, 0.0, 1.0, "", false, "Displacement amplitude & slice probability"),
                p_int("slices", "Slices", "Glitch", 18, 2, 128, "", false, "Number of horizontal/vertical glitch bands"),
                p_float("rgb_split", "RGB Split", "Glitch", 6.0, 0.0, 36.0, "px", false, "Chromatic tear inside active slices"),
                p_choice("direction", "Axis", "Glitch", "horizontal", &[
                    ("horizontal", "Horizontal"),
                    ("vertical", "Vertical"),
                    ("blocks", "2D Blocks"),
                ], true, "Slice tear orientation"),
                p_choice("slice_op", "Operation", "Glitch", "shift", &[
                    ("shift", "Shift"),
                    ("repeat", "Repeat Strip"),
                    ("swap", "Swap Bands"),
                ], true, "Pixel relocation mode inside glitch bands"),
                p_seed("seed", "Seed", "Glitch", "77", true, "Deterministic slice layout seed"),
                p_bool("lock_seed", "Lock to Seed", "Time", false, true, "Freeze glitch pattern instead of changing every frame"),
            ],
        },
        // 9. VHS Analog Warp (§8.6)
        EffectSchema {
            kind: "VhsWarp".into(),
            label: "VHS Analog Warp".into(),
            category: "Analog & CRT".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("wave_amp", "Timebase Jitter", "Tape", 6.0, 0.0, 32.0, "px", false, "Horizontal row sync wobble amplitude"),
                p_float("wave_freq", "Wave Freq", "Tape", 0.04, 0.005, 0.25, "", false, "Vertical spatial frequency of tape wobble"),
                p_float("tracking", "Tracking Band", "Tape", 0.35, 0.0, 1.0, "", false, "Rolling tracking snow & sync tear"),
                p_float("chroma_bleed", "Chroma Bleed", "Signal", 4.0, 0.0, 24.0, "px", false, "Horizontal YUV chroma smear"),
                p_float("head_switch", "Head Switch", "Tape", 0.25, 0.0, 1.0, "", true, "Bottom-of-frame VHS head switching skew"),
                p_float("dropouts", "White Streaks", "Tape", 0.15, 0.0, 1.0, "", true, "Random horizontal tape dropout streaks"),
                p_float("band_speed", "Band Speed", "Time", 0.18, -2.0, 2.0, "", true, "FPS-independent tracking bar scroll speed"),
                p_seed("seed", "Tape Seed", "Time", "1989", true, "Deterministic noise seed"),
            ],
        },
        // 10. Sobel Ink Edge (§8.7)
        EffectSchema {
            kind: "SobelEdge".into(),
            label: "Sobel Ink Edge".into(),
            category: "Edge & Detail".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("strength", "Edge Mix", "Edge", 0.65, 0.0, 1.0, "", false, "Strength of detected edges"),
                p_choice("operator", "Operator", "Edge", "sobel", &[
                    ("sobel", "Sobel"),
                    ("scharr", "Scharr"),
                    ("prewitt", "Prewitt"),
                    ("laplacian", "Laplacian"),
                ], true, "Gradient convolution kernel"),
                p_float("threshold", "Threshold", "Edge", 0.10, 0.0, 0.90, "", true, "Suppress weak noisy gradients"),
                p_float("pre_blur", "Pre-Blur", "Edge", 0.0, 0.0, 6.0, "px", true, "Gaussian smooth before edge detection"),
                p_choice("display", "Style", "Edge", "ink_overlay", &[
                    ("ink_overlay", "Ink on Source"),
                    ("white_on_black", "White on Black"),
                    ("black_on_white", "Ink on Paper"),
                    ("direction_rgb", "Direction Map"),
                ], false, "Composite or standalone outline rendering"),
                p_bool("invert", "Invert Edges", "Edge", false, true, "Invert edge intensity"),
            ],
        },
        // 11. Blur (§8.8)
        EffectSchema {
            kind: "Blur".into(),
            label: "Blur".into(),
            category: "Edge & Detail".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("radius", "Radius / Sigma", "Blur", 2.0, 0.0, 32.0, "px", false, "Blur kernel sigma or pixel radius"),
                p_choice("kernel", "Kernel", "Blur", "gaussian", &[
                    ("gaussian", "Gaussian (Alpha-Safe)"),
                    ("box", "Fast Box"),
                    ("motion", "Directional Motion"),
                    ("radial", "Radial Zoom"),
                ], false, "Separable alpha-premultiplied Gaussian or directional blur"),
                with_cond(
                    p_float("anisotropy", "Aspect X/Y", "Blur", 1.0, 0.1, 4.0, "x", true, "Stretch Gaussian blur horizontally or vertically"),
                    "kernel", &["gaussian"],
                ),
                with_cond(
                    p_float("angle_deg", "Motion Angle", "Blur", 0.0, 0.0, 360.0, "deg", true, "Direction for Motion blur"),
                    "kernel", &["motion", "directional"],
                ),
            ],
        },
        // 12. Sharpen (§8.8)
        EffectSchema {
            kind: "Sharpen".into(),
            label: "Sharpen".into(),
            category: "Edge & Detail".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("amount", "Amount", "Unsharp", 0.8, 0.0, 3.0, "", false, "Unsharp mask detail gain"),
                p_float("radius", "Radius", "Unsharp", 1.2, 0.3, 12.0, "px", true, "Gaussian radius for detail separation"),
                p_float("threshold", "Threshold", "Unsharp", 0.02, 0.0, 0.25, "", true, "Ignore tiny noise below threshold"),
                p_float("halo_limit", "Halo Limit", "Unsharp", 0.35, 0.05, 1.0, "", true, "Caps overshoot halos on sharp high-contrast edges"),
                p_bool("luma_only", "Luma Only", "Unsharp", true, true, "Sharpen luminance only to avoid chroma fringing"),
            ],
        },
        // 13. Vignette (§8.9)
        EffectSchema {
            kind: "Vignette".into(),
            label: "Vignette".into(),
            category: "Color & Tone".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("strength", "Strength", "Vignette", 0.45, -1.0, 1.5, "", false, "Edge darkening (negative brightens edges)"),
                p_float("feather", "Feather", "Vignette", 0.55, 0.05, 1.5, "", true, "Falloff softness"),
                p_float("roundness", "Roundness", "Vignette", 2.0, 1.0, 6.0, "", true, "Superellipse shape (2=ellipse, 4+=rounded rect)"),
                p_float("center_x", "Center X", "Vignette", 0.5, 0.0, 1.0, "", true, "Horizontal vignette origin"),
                p_float("center_y", "Center Y", "Vignette", 0.5, 0.0, 1.0, "", true, "Vertical vignette origin"),
                p_float("radius", "Radius", "Vignette", 0.80, 0.15, 1.5, "", true, "Inner clear zone radius"),
            ],
        },
        // 14. Film Grain (§8.9)
        EffectSchema {
            kind: "FilmGrain".into(),
            label: "Film Grain".into(),
            category: "Analog & CRT".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("amount", "Amount", "Grain", 0.18, 0.0, 0.65, "", false, "Grain amplitude"),
                p_float("size_px", "Grain Size", "Grain", 1.2, 0.5, 8.0, "px", true, "Spatial clump scale of film emulsion"),
                p_float("chroma_mix", "Color Grain", "Grain", 0.15, 0.0, 1.0, "", true, "0 = monochrome silver halide, 1 = RGB dye clouds"),
                p_float("shadow_protect", "Shadow Guard", "Grain", 0.25, 0.0, 1.0, "", true, "Reduces grain buildup in pure blacks & whites"),
                p_choice("motion", "Cadence", "Time", "cadence24", &[
                    ("cadence24", "24Hz Film"),
                    ("every_frame", "Every Frame"),
                    ("periodic", "Periodic Loop"),
                    ("locked", "Locked Still"),
                ], true, "Temporal grain update rate"),
                with_cond(p_int("loop_period_frames", "Loop Period", "Time", 150, 2, 3600, "f", false, "Exact repeating grain cycle length in frames"), "motion", &["periodic"]),
                p_seed("seed", "Seed", "Time", "35", true, "Deterministic grain seed"),
            ],
        },
        // 15. Duotone / Multi-Stop Gradient Map (§8.10)
        EffectSchema {
            kind: "DuotoneMap".into(),
            label: "Gradient / Duotone".into(),
            category: "Color & Tone".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: true,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("contrast", "Contrast", "Tone", 0.20, -0.5, 1.5, "", false, "S-curve contrast before gradient lookup"),
                p_choice("guide_source", "Guide", "Mapping", "luma709", &[
                    ("luma709", "Luma 709"),
                    ("luma_linear", "Linear Luma"),
                    ("red", "Red"),
                    ("green", "Green"),
                    ("blue", "Blue"),
                    ("edge_mag", "Edge Mag"),
                ], true, "Signal mapped onto gradient stops"),
                p_choice("interp", "Interpolation", "Mapping", "ok_lab", &[
                    ("ok_lab", "OkLab Smooth"),
                    ("linear_rgb", "Linear RGB"),
                    ("stepped", "Banded Stepped"),
                ], false, "Gradient stop interpolation space"),
                p_bool("use_gradient", "Multi-Stop Ramp", "Mapping", false, false, "Use editable multi-stop gradient (off = classic 2-color Duotone)"),
                p_bool("invert", "Invert Ramp", "Mapping", false, true, "Reverse dark-to-light gradient direction"),
                p_float("dither_mix", "Ramp Dither", "Mapping", 0.0, 0.0, 1.0, "", true, "Adds subtle Bayer dither to eliminate banding"),
            ],
        },
        // 16. Transform & Crop (§8.11)
        EffectSchema {
            kind: "Transform".into(),
            label: "Transform & Crop".into(),
            category: "Geometry".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("scale", "Zoom Scale", "Transform", 1.0, 0.1, 6.0, "x", false, "Uniform scale multiplier"),
                p_float("scale_x", "Scale X", "Transform", 1.0, 0.1, 4.0, "x", true, "Independent horizontal stretch"),
                p_float("scale_y", "Scale Y", "Transform", 1.0, 0.1, 4.0, "x", true, "Independent vertical stretch"),
                p_float("rotation_deg", "Rotation", "Transform", 0.0, -180.0, 180.0, "deg", false, "In-plane rotation around anchor"),
                p_float("pan_x", "Pan X", "Transform", 0.0, -1.0, 1.0, "", false, "Horizontal offset"),
                p_float("pan_y", "Pan Y", "Transform", 0.0, -1.0, 1.0, "", false, "Vertical offset"),
                p_bool("flip_h", "Flip H", "Transform", false, true, "Mirror horizontally"),
                p_bool("flip_v", "Flip V", "Transform", false, true, "Mirror vertically"),
                p_choice("filter", "Sampling", "Quality", "bilinear", &[
                    ("nearest", "Nearest (Pixel Art)"),
                    ("bilinear", "Bilinear"),
                    ("bicubic", "Bicubic Sharp"),
                ], true, "Resampling filter"),
                p_choice("border", "Border", "Quality", "transparent", &[
                    ("transparent", "Transparent"),
                    ("black", "Black"),
                    ("clamp", "Clamp Edge"),
                    ("mirror", "Mirror"),
                    ("wrap", "Tile Wrap"),
                ], true, "Outside-canvas fill policy"),
                p_float("crop_l", "Crop Left", "Crop", 0.0, 0.0, 0.45, "", true, "Left crop margin"),
                p_float("crop_r", "Crop Right", "Crop", 0.0, 0.0, 0.45, "", true, "Right crop margin"),
                p_float("crop_t", "Crop Top", "Crop", 0.0, 0.0, 0.45, "", true, "Top crop margin"),
                p_float("crop_b", "Crop Bottom", "Crop", 0.0, 0.0, 0.45, "", true, "Bottom crop margin"),
            ],
        },
        // 17. Legacy Modulation Wave (100% preserved backwards-compatible!)
        EffectSchema {
            kind: "ModulationWave".into(),
            label: "Modulation Wave (Legacy)".into(),
            category: "Signal & Phosphor".into(),
            renderer_version: 1,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: false,
            params: vec![
                p_float("frequency", "Frequency", "Legacy", 0.45, 0.05, 2.0, "rad/px", false, "Legacy sine angular frequency"),
                p_float("amplitude", "Amplitude", "Legacy", 9.0, 0.5, 24.0, "rad", false, "Legacy phase modulation amplitude"),
                p_float("threshold", "Threshold", "Legacy", 0.50, 0.05, 0.95, "", false, "Binary wave threshold"),
                p_float("warp", "Mode (Warp)", "Legacy", 0.0, 0.0, 1.5, "", false, "<0.05=scanline, 0.05..1.05=UV warp, >=1.05=vertical phosphor"),
                p_float("phase_turns", "Wave Phase", "Motion", 0.0, -4.0, 4.0, "turns", false, "Manual carrier wave phase offset in turns (exact loop on integer cycles)"),
            ],
        },
        // 18. Rutt/Etra 3D (§7.2)
        EffectSchema {
            kind: "RuttEtra".into(),
            label: "Rutt/Etra 3D".into(),
            category: "Signal & Phosphor".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: true,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("line_spacing", "Scan Spacing", "Geometry", 5.0, 1.5, 48.0, "px", false, "Distance between terrain scanlines"),
                p_float("elevation", "Elevation", "Geometry", 0.95, -2.5, 2.5, "", false, "Signed Z-axis brightness displacement"),
                p_float("thickness", "Line Width", "Geometry", 1.5, 0.4, 6.0, "px", false, "Anti-aliased beam thickness"),
                p_float("glow", "Phosphor Glow", "Optics", 0.65, 0.0, 2.5, "", false, "Linear phosphor bloom on lines"),
                p_choice("mode", "Render Mode", "Geometry", "height_field", &[
                    ("height_field", "Height Field 2.5D"),
                    ("perspective_3d", "3D Camera Terrain"),
                    ("cross_grid", "Cross Wireframe"),
                    ("emissive_trace", "Emissive Additive"),
                ], false, "2.5D scan processor, full 3D camera projection, or cross-grid"),
                p_float("yaw_deg", "Camera Yaw", "Camera", 0.0, -65.0, 65.0, "deg", true, "3D horizontal orbit angle"),
                p_float("pitch_deg", "Camera Pitch", "Camera", 24.0, -60.0, 75.0, "deg", true, "3D vertical tilt angle"),
                p_float("fov_deg", "Camera FOV", "Camera", 48.0, 20.0, 90.0, "deg", true, "Perspective field of view"),
                p_choice("occlusion", "Occlusion", "Geometry", "horizon", &[
                    ("horizon", "Horizon Occlude"),
                    ("zbuffer", "Z-Buffer"),
                    ("none", "Wire X-Ray"),
                ], true, "Hidden-line removal policy"),
                p_float("luma_cutoff", "Dark Cutoff", "Guide", 0.04, 0.0, 0.50, "", true, "Hide lines below this brightness"),
                p_float("gap_break", "Gap Break", "Geometry", 0.0, 0.0, 0.8, "", true, "Break lines across sharp elevation cliffs (0=continuous)"),
                p_choice("color_mode", "Coloring", "Colour", "source_tint", &[
                    ("source_tint", "Source + Cyan"),
                    ("source_rgb", "Source RGB"),
                    ("gradient", "Height Gradient"),
                    ("monochrome", "Phosphor Cyan"),
                ], false, "Trace colouring mode"),
                p_bool("transparent_bg", "Transparent Bg", "Optics", false, true, "Output transparent alpha outside scanlines"),
                p_float("phase_turns", "Scan Travel Phase", "Motion", 0.0, -4.0, 4.0, "turns", false, "Continuous subpixel scanline travel offset in turns (exact loop when integer cycles)"),
            ],
        },
        // 19. Chroma/Luma Delay (§7.3)
        EffectSchema {
            kind: "ChromaDelay".into(),
            label: "Chroma Delay".into(),
            category: "Analog & CRT".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("shift", "Cb/Cr Shift X", "Chroma", 8.0, -48.0, 48.0, "px", false, "Horizontal analog chroma delay"),
                p_float("blur", "Chroma Blur X", "Chroma", 8.0, 0.0, 32.0, "px", false, "Horizontal chroma low-pass smear (0 = crisp)"),
                p_float("chroma_gain", "Chroma Gain", "Chroma", 1.25, 0.0, 3.0, "", false, "Color saturation multiplier"),
                p_float("shift_y", "Chroma Shift Y", "Chroma", 0.0, -24.0, 24.0, "px", true, "Vertical chroma misregistration"),
                p_float("cr_offset_x", "Cr Delta X", "Chroma", 0.0, -24.0, 24.0, "px", true, "Independent Cr offset relative to Cb"),
                p_float("luma_shift_x", "Luma Shift X", "Luma", 0.0, -24.0, 24.0, "px", true, "Independent luma horizontal delay"),
                p_float("luma_blur", "Luma Bandwidth", "Luma", 0.0, 0.0, 12.0, "px", true, "Soften luminance bandwidth"),
                p_float("blur_v", "Chroma Blur V", "Chroma", 0.0, 0.0, 16.0, "px", true, "Vertical chroma softness"),
                p_float("hue_rot_deg", "Chroma Phase", "Chroma", 0.0, -180.0, 180.0, "deg", true, "NTSC chroma subcarrier hue twist"),
                p_choice("subsampling", "Subsampling", "Signal", "444", &[
                    ("444", "4:4:4 Full"),
                    ("422", "4:2:2 Broadcast"),
                    ("420", "4:2:0 VHS/MPEG"),
                    ("411", "4:1:1 DV Tape"),
                ], false, "True spatial chroma downsampling & reconstruction"),
                p_choice("matrix", "YUV Matrix", "Signal", "bt709", &[
                    ("bt709", "BT.709 HD"),
                    ("bt601", "BT.601 SD"),
                ], true, "YCbCr color matrix standard"),
            ],
        },
        // 20. FM/AM Radio Waveform (§7.4)
        EffectSchema {
            kind: "FmAmWave".into(),
            label: "FM / AM Wave".into(),
            category: "Signal & Phosphor".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: true,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("frequency", "Carrier Freq", "Carrier", 0.35, 0.03, 2.0, "rad/px", false, "Base oscillator angular frequency"),
                p_float("phase_mod", "FM Deviation", "Carrier", 2.8, 0.0, 12.0, "rad", false, "Frequency/phase modulation depth"),
                p_float("pwm_mix", "AM / Duty Depth", "Carrier", 0.65, 0.0, 1.0, "", false, "Brightness-to-pulse-width / amplitude modulation"),
                p_float("vertical", "Vertical (Legacy)", "Carrier", 1.0, 0.0, 1.0, "", true, "Legacy 0=H / 1=V axis switch (overridden when angle != 0)"),
                p_float("angle_deg", "Angle", "Carrier", 0.0, 0.0, 360.0, "deg", false, "Arbitrary carrier rotation (0 uses Vertical toggle)"),
                p_choice("oscillator", "Oscillator", "Carrier", "sine", &[
                    ("sine", "Sine"),
                    ("triangle", "Triangle"),
                    ("saw", "Sawtooth"),
                    ("square", "Square / PWM"),
                ], false, "Carrier waveform shape"),
                p_float("duty_min", "Duty Min", "Carrier", 0.08, 0.02, 0.50, "", true, "Minimum pulse width in darks"),
                p_float("duty_max", "Duty Max", "Carrier", 0.92, 0.50, 0.98, "", true, "Maximum pulse width in highlights"),
                p_float("phase_speed", "Phase Speed", "Time", 0.0, -15.0, 15.0, "rad/s", true, "FPS-independent wave drift"),
                p_float("phase_turns", "Phase Offset", "Motion", 0.0, -4.0, 4.0, "turns", false, "Exact periodic carrier phase offset in turns"),
                p_bool("use_gradient", "Gradient Color", "Colour", false, true, "Map tone onto multi-stop gradient"),
            ],
        },
        // 21. Line Engraving (§6.8)
        EffectSchema {
            kind: "Engraving".into(),
            label: "Line Engraving".into(),
            category: "Print & Texture".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: true,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_int("line_count", "Line Count", "Engraving", 96, 12, 320, "", false, "Number of engraved lines across frame"),
                p_float("angle", "Angle", "Engraving", 0.0, 0.0, 360.0, "deg", false, "Aspect-correct engraving angle"),
                p_bool("concentric", "Concentric Rings", "Engraving", false, false, "Circular copperplate / banknote ring mode"),
                p_float("min_width", "Min Width", "Stroke", 0.04, 0.0, 0.5, "", true, "Minimum stroke fraction in highlights"),
                p_float("max_width", "Max Width", "Stroke", 0.92, 0.3, 1.0, "", true, "Maximum stroke fraction in shadows"),
                p_float("smoothness", "AA Softness", "Stroke", 0.06, 0.005, 0.35, "", true, "Antialiased ink edge softness"),
                p_float("wobble_amp", "Hand Wobble", "Organic", 0.12, 0.0, 2.0, "", false, "Organic hand-engraved burin ripple"),
                p_float("wobble_freq", "Wobble Freq", "Organic", 18.0, 2.0, 80.0, "", true, "Spatial frequency of stroke wobble"),
                p_bool("crosshatch", "Crosshatch", "Stroke", false, false, "Add secondary perpendicular shadow hatch"),
                p_float("cross_thresh", "Cross Thresh", "Stroke", 0.45, 0.1, 0.9, "", true, "Brightness below which crosshatch engages"),
                p_bool("invert", "Invert Ink", "Colour", false, true, "Light strokes on dark plate"),
                p_float("phase_turns", "Hatch Sweep Phase", "Motion", 0.0, -4.0, 4.0, "turns", false, "Continuous hatch line sweep offset in turns"),
            ],
        },
        // 22. Voronoi & Weighted Stipple (§6.9)
        EffectSchema {
            kind: "VoronoiStipple".into(),
            label: "Voronoi Stipple".into(),
            category: "Print & Texture".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_int("cell_size", "Cell Size", "Points", 8, 4, 48, "px", false, "Base spacing between Voronoi seeds"),
                p_float("stipple", "Stipple (0=Cell)", "Points", 1.0, 0.0, 1.0, "", false, "1=dots on paper, 0=stained-glass Voronoi cells"),
                p_choice("mode", "Method", "Points", "jittered", &[
                    ("jittered", "Jittered Grid"),
                    ("weighted_relaxed", "Weighted Secord"),
                    ("voronoi_cells", "Voronoi Mosaic"),
                ], false, "Weighted Secord moves seeds into dark shadows iteratively"),
                p_int("relax_iters", "Relax Iters", "Points", 3, 0, 8, "", true, "Centroidal Voronoi relaxation passes (Weighted Secord)"),
                p_float("jitter", "Seed Jitter", "Points", 0.78, 0.0, 1.0, "", true, "Randomness of initial seed placement"),
                p_float("density_gamma", "Tone Gamma", "Points", 1.2, 0.3, 3.0, "", true, "Controls dot size / density emphasis in darks"),
                p_float("border_width", "Cell Border", "Style", 0.0, 0.0, 3.0, "px", true, "Optional dark outline between Voronoi polygons"),
                p_bool("invert", "Invert Paper", "Style", false, true, "Light dots on dark ink"),
                p_seed("seed", "Seed", "Points", "42", true, "Deterministic seed point layout"),
            ],
        },
        // 23. Pixel Sorting (§7.5)
        EffectSchema {
            kind: "PixelSort".into(),
            label: "Pixel Sorting".into(),
            category: "Signal & Glitch".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("low_thresh", "Lower Thresh", "Selection", 0.25, 0.0, 0.98, "", false, "Lower bound of sorted interval"),
                p_float("high_thresh", "Upper Thresh", "Selection", 0.78, 0.02, 1.0, "", false, "Upper bound of sorted interval"),
                p_float("vertical", "Vertical (Legacy)", "Direction", 0.0, 0.0, 1.0, "", true, "Legacy horizontal/vertical toggle"),
                p_bool("reverse", "Descending", "Ordering", false, false, "Sort brightest-to-darkest instead of ascending"),
                p_choice("direction", "Direction", "Direction", "horizontal", &[
                    ("horizontal", "Horizontal"),
                    ("vertical", "Vertical"),
                    ("angle", "Arbitrary Angle"),
                    ("radial", "Radial Vortex"),
                ], false, "Pixel streak direction"),
                p_float("angle_deg", "Sort Angle", "Direction", 45.0, 0.0, 360.0, "deg", false, "Angle used when Direction = Arbitrary Angle"),
                p_choice("interval_source", "Mask Source", "Selection", "luma", &[
                    ("luma", "Luminance"),
                    ("hue", "Hue"),
                    ("saturation", "Saturation"),
                    ("red", "Red"),
                    ("green", "Green"),
                    ("blue", "Blue"),
                    ("edge", "Edge Mag"),
                ], true, "Signal defining contiguous sort spans"),
                p_choice("interval_mode", "Interval Mode", "Selection", "inside", &[
                    ("inside", "Inside Range"),
                    ("outside", "Outside Range"),
                    ("above", "Above Low"),
                    ("below", "Below High"),
                ], true, "How thresholds trigger sorting"),
                p_choice("sort_key", "Sort Key", "Ordering", "luma", &[
                    ("luma", "Luminance"),
                    ("hue", "Hue"),
                    ("saturation", "Saturation"),
                    ("red", "Red"),
                    ("green", "Green"),
                    ("blue", "Blue"),
                ], false, "Criterion used to order pixels inside each span"),
                p_int("min_span", "Min Span", "Spans", 2, 1, 256, "px", true, "Ignore spans shorter than this length"),
                p_int("max_span", "Max Span", "Spans", 4096, 4, 4096, "px", true, "Break overly long spans into chunks"),
                p_float("sort_mix", "Streak Mix", "Ordering", 1.0, 0.0, 1.0, "", true, "Blend sorted streaks back with source"),
            ],
        },
        // 24. JPEG / DCT Blocks (§7.6)
        EffectSchema {
            kind: "JpegDct".into(),
            label: "JPEG / DCT Blocks".into(),
            category: "Signal & Glitch".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                p_float("quant", "Luma Quant", "DCT", 3.2, 0.0, 16.0, "", false, "DCT quantization scale (0 = near-lossless roundtrip)"),
                p_float("chroma_sub", "Chroma Quant", "DCT", 2.5, 0.0, 12.0, "", false, "Extra quantization on Cb/Cr chroma blocks"),
                p_choice("block_size", "Block Size", "DCT", "8", &[
                    ("4", "4x4 Micro"),
                    ("8", "8x8 Standard JPEG"),
                    ("16", "16x16 Macro"),
                ], false, "DCT block dimensions"),
                p_choice("subsampling", "Chroma Subsample", "Signal", "420", &[
                    ("444", "4:4:4 None"),
                    ("422", "4:2:2 Half-X"),
                    ("420", "4:2:0 True JPEG"),
                ], false, "Real spatial chroma subsampling before DCT"),
                p_float("hf_cutoff", "HF Cutoff", "DCT", 1.0, 0.1, 1.0, "", true, "Zero out high-frequency zigzag coefficients above cutoff"),
                p_float("ringing_boost", "Ringing Boost", "DCT", 0.0, 0.0, 2.0, "", true, "Amplifies Gibbs mosquito ringing artifacts"),
                p_int("grid_offset_x", "Grid Shift X", "Grid", 0, 0, 15, "px", true, "Shift DCT block boundary horizontally"),
                p_int("grid_offset_y", "Grid Shift Y", "Grid", 0, 0, 15, "px", true, "Shift DCT block boundary vertically"),
                p_float("block_dropout", "Block Drop", "Glitch", 0.0, 0.0, 0.5, "", true, "Corrupt/zero random DCT blocks"),
                p_seed("seed", "Seed", "Glitch", "2001", true, "Deterministic block dropout seed"),
            ],
        },
        // 25. Bit-Plane & Bitwise XOR (§7.7)
        EffectSchema {
            kind: "BitPlaneXor".into(),
            label: "Bit-Plane XOR".into(),
            category: "Signal & Glitch".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: false,
            has_basic_toggle: true,
            params: vec![
                with_cond(p_int("bit_plane", "Bit Plane", "Bits", 5, 0, 7, "", false, "Target bit 0 (LSB) to 7 (MSB) for Extract"), "op", &["extract"]),
                p_float("xor_scale", "Pattern Scale", "Pattern", 1.0, 0.25, 8.0, "x", false, "Spatial scale of bitwise coordinate pattern"),
                with_cond(p_int("mode", "Legacy Mode", "Bits", 1, 0, 2, "", true, "Legacy 0=Extract 1=XOR 2=AND (overridden by Operation)"), "op", &["__legacy__"]),
                p_choice("op", "Operation", "Bits", "xor", &[
                    ("extract", "Extract Bit"),
                    ("xor", "Bitwise XOR"),
                    ("and", "Bitwise AND"),
                    ("or", "Bitwise OR"),
                    ("not", "Bitwise NOT"),
                    ("rol", "Rotate Left"),
                    ("add_mod", "Add Mod 256"),
                    ("sub_mod", "Sub Mod 256"),
                ], false, "Exact byte-domain bitwise operation"),
                p_choice("channel", "Channels", "Bits", "all", &[
                    ("all", "RGB All"),
                    ("r", "Red Only"),
                    ("g", "Green Only"),
                    ("b", "Blue Only"),
                    ("luma", "Monochrome Luma"),
                ], true, "Channels affected (alpha is always preserved)"),
                p_choice("pattern", "Operand", "Pattern", "coord_xor", &[
                    ("coord_xor", "Munching X^Y"),
                    ("checker", "Checker Mask"),
                    ("constant", "Constant Mask"),
                    ("noise", "Seeded Byte Noise"),
                ], true, "Bitwise operand generator"),
                p_int("bit_mask", "8-Bit Mask", "Bits", 255, 0, 255, "", true, "Integer 0..255 mask enabling individual bits"),
                with_cond(p_int("rot_bits", "Rotate Shift", "Bits", 2, 0, 7, "", false, "Bit rotation count for Rotate Left"), "op", &["rol"]),
                p_seed("seed", "Seed", "Pattern", "255", true, "Deterministic pattern seed"),
            ],
        },
        // 26. Reaction-Diffusion (§7.8)
        EffectSchema {
            kind: "ReactionDiffusion".into(),
            label: "Turing Diffusion".into(),
            category: "Generative".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: true,
            supports_history: true,
            has_basic_toggle: true,
            params: vec![
                p_choice("sim_mode", "Sim Mode", "Simulation", "turing_snapshot", &[
                    ("turing_snapshot", "Turing Snapshot"),
                    ("gray_scott_live", "Gray-Scott Live"),
                ], false, "Snapshot is stateless per-frame; Live evolves persistent A/B fields across video frames"),
                p_int("iterations", "Steps / Frame", "Simulation", 16, 1, 120, "", false, "PDE solver iterations per frame"),
                p_float("feed", "Feed Rate F", "Chemistry", 0.036, 0.010, 0.085, "", false, "Chemical A replenishment rate (spots/worms/coral)"),
                p_float("kill", "Kill Rate k", "Chemistry", 0.062, 0.035, 0.075, "", false, "Chemical B decay rate"),
                p_float("edge_guide", "Image Guide", "Guide", 1.0, 0.0, 2.0, "", false, "Strength of source image injection into patterns"),
                p_int("grid_size", "Grid Cap", "Simulation", 320, 64, 768, "px", true, "Exact longest-edge simulation resolution"),
                p_float("diff_a", "Diffusion Da", "Chemistry", 1.0, 0.1, 1.4, "", true, "Chemical A Laplacian diffusion rate"),
                p_float("diff_b", "Diffusion Db", "Chemistry", 0.5, 0.05, 0.9, "", true, "Chemical B Laplacian diffusion rate"),
                p_float("dt", "Time Step dt", "Simulation", 0.9, 0.05, 1.0, "", true, "CFL-guarded Euler substep"),
                p_choice("boundary", "Boundary", "Simulation", "clamp", &[
                    ("clamp", "No-Flux Clamp"),
                    ("periodic", "Periodic Wrap"),
                ], true, "Edge boundary condition"),
                p_choice("render_style", "Display", "Colour", "ink_threshold", &[
                    ("ink_threshold", "Crisp Ink"),
                    ("smooth_chem", "Smooth Chemical"),
                    ("emboss", "3D Emboss Relief"),
                    ("gradient", "Gradient Map"),
                ], false, "How chemical concentrations map to colour"),
            ],
        },
        // 27. Datamosh / Optical Flow Smear (§7.9)
        EffectSchema {
            kind: "Datamosh".into(),
            label: "Datamosh Smear".into(),
            category: "Temporal Video".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: true,
            has_basic_toggle: true,
            params: vec![
                p_choice("mode", "Mosh Mode", "Temporal", "optical_flow", &[
                    ("feedback_smear", "Feedback Smear"),
                    ("optical_flow", "Optical Flow Mosh"),
                    ("block_mosh", "Block Motion Mosh"),
                ], false, "Separate feedback smear, dense gradient flow, or macroblock mosh"),
                p_float("smear", "Feedback", "Temporal", 0.78, 0.0, 0.995, "", false, "Persistence of previous warped frame (0 = clean bypass)"),
                p_float("flow_scale", "Motion Gain", "Motion", 16.0, -48.0, 48.0, "px", false, "Multiplier on estimated motion displacement"),
                p_float("decay", "Refresh / Decay", "Temporal", 0.20, 0.0, 1.0, "", false, "Rate at which fresh input replaces trails"),
                p_float("half_life_s", "Half-Life", "Temporal", 0.45, 0.02, 8.0, "s", true, "FPS-independent exponential trail decay time"),
                p_bool("motion_only", "Motion-Only Gate", "Motion", true, false, "Keep static frames rock-steady (no synthetic drift)"),
                with_cond(p_int("block_size", "Block Size", "Motion", 16, 4, 64, "px", true, "Macroblock grid size for Optical Flow / Block Mosh"), "mode", &["block_mosh", "optical_flow"]),
                p_float("cut_reset_thresh", "Scene Cut Reset", "Temporal", 0.42, 0.0, 1.0, "", true, "Reset feedback automatically on sudden scene cuts (0 = hold)"),
                p_choice("diagnostic", "View", "Debug", "final", &[
                    ("final", "Final Mosh"),
                    ("vectors", "Motion Vectors"),
                ], true, "Inspect estimated motion field"),
            ],
        },
        // 28. Slit-Scan Time Displacement (§7.10)
        EffectSchema {
            kind: "SlitScan".into(),
            label: "Slit-Scan Time".into(),
            category: "Temporal Video".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: true,
            has_basic_toggle: true,
            params: vec![
                p_float("depth", "Max Delay", "Time", 24.0, 0.0, 60.0, "f", false, "Maximum lag depth into layer history buffer"),
                p_float("min_delay", "Min Delay", "Time", 0.0, 0.0, 30.0, "f", true, "Minimum lag floor"),
                with_cond(p_float("map_mode", "Legacy Map", "Map", 1.0, 0.0, 2.0, "", true, "Legacy 0=linear 1=sine 2=radial (superseded by Time Map)"), "time_map", &["__legacy__"]),
                p_choice("time_map", "Time Map", "Map", "sine", &[
                    ("vertical", "Vertical Ramp"),
                    ("horizontal", "Horizontal Ramp"),
                    ("diagonal", "Diagonal Ramp"),
                    ("sine", "Sine Wave"),
                    ("radial", "Radial Rings"),
                    ("luma", "Luma Guide"),
                ], false, "Spatial map determining which past frame each pixel samples"),
                with_cond(p_float("freq", "Map Freq", "Map", 2.0, 0.2, 12.0, "", false, "Wave cycles for Sine/Radial time maps"), "time_map", &["sine", "radial"]),
                with_cond(p_float("angle_deg", "Map Angle", "Map", 0.0, 0.0, 360.0, "deg", true, "Rotates ramp/wave map coordinates"), "time_map", &["vertical", "horizontal", "diagonal", "sine"]),
                with_cond(p_float("phase", "Map Phase", "Map", 0.0, -3.1416, 3.1416, "rad", true, "Shifts wave map phase"), "time_map", &["sine", "radial"]),
                p_choice("interp", "Time Interp", "Quality", "linear", &[
                    ("linear", "Linear Blend"),
                    ("nearest", "Nearest Frame"),
                ], true, "Sub-frame temporal blending between buffered frames"),
                p_bool("invert_map", "Invert Delay", "Map", false, true, "Swap earliest and latest ends of the delay map"),
                p_bool("show_map", "Preview Map", "Debug", false, true, "Display time-lag heatmap"),
            ],
        },
        // 29. Video Feedback Loop (Doc 3 §10.3)
        EffectSchema {
            kind: "VideoFeedback".into(),
            label: "Video Feedback".into(),
            category: "Temporal Video".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: true,
            has_basic_toggle: true,
            params: vec![
                p_float("feedback", "Feedback", "Feedback", 0.78, 0.0, 0.99, "", false, "Previous output persistence strength"),
                p_float("zoom", "Zoom", "Transform", 1.02, 0.85, 1.20, "x", false, "Per-frame tunnel zoom factor"),
                p_float("rotation_deg", "Rotation", "Transform", 0.6, -15.0, 15.0, "deg", false, "Per-frame feedback twist"),
                p_float("offset_x", "Drift X", "Transform", 0.0, -32.0, 32.0, "px", true, "Horizontal feedback drift per frame"),
                p_float("offset_y", "Drift Y", "Transform", 0.0, -32.0, 32.0, "px", true, "Vertical feedback drift per frame"),
                p_float("hue_shift", "Hue Drift", "Color", 4.0, -45.0, 45.0, "deg", false, "Chromatic hue shift across feedback trails"),
                p_choice("fb_blend", "Blend", "Blend", "screen", &[
                    ("screen", "Screen"),
                    ("add", "Additive"),
                    ("max", "Lighten Max"),
                    ("mix", "Linear Mix"),
                ], true, "How previous feedback output blends with current input"),
                p_choice("border", "Edge Mode", "Transform", "clamp", &[
                    ("clamp", "Clamp"),
                    ("black", "Black"),
                    ("mirror", "Mirror"),
                    ("wrap", "Wrap"),
                ], true, "Out-of-bounds edge sampling"),
            ],
        },
        // 30. RGB Time Separation (Doc 3 §10.3)
        EffectSchema {
            kind: "RgbTimeSplit".into(),
            label: "RGB Time Split".into(),
            category: "Temporal Video".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: true,
            has_basic_toggle: false,
            params: vec![
                p_int("lag_r", "Red Delay", "Channels", 0, 0, 30, "f", false, "Red channel temporal lag in frames"),
                p_int("lag_g", "Green Delay", "Channels", 3, 0, 30, "f", false, "Green channel temporal lag in frames"),
                p_int("lag_b", "Blue Delay", "Channels", 6, 0, 30, "f", false, "Blue channel temporal lag in frames"),
            ],
        },
        // 31. Frame Hold / Posterize Time (Doc 3 §10.1)
        EffectSchema {
            kind: "FrameHold".into(),
            label: "Frame Hold / Strobe".into(),
            category: "Temporal Video".into(),
            renderer_version: 2,
            supports_mask: true,
            supports_gradient: false,
            supports_history: true,
            has_basic_toggle: false,
            params: vec![
                p_int("hold_frames", "Hold Frames", "Timing", 3, 1, 60, "f", false, "Hold every Nth frame for stop-motion / posterized time"),
                p_choice("hold_mode", "Mode", "Timing", "step", &[
                    ("step", "Step Hold"),
                    ("average", "Frame Average"),
                    ("trail", "Echo Trail"),
                    ("strobe", "Strobe Gate"),
                ], false, "Temporal frame holding / motion-echo strategy"),
                with_cond(p_float("trail_decay", "Trail Decay", "Timing", 0.72, 0.0, 0.98, "", false, "Decay rate in Echo Trail mode"), "hold_mode", &["trail"]),
            ],
        },
    ]
}
