// SPDX-License-Identifier: GPL-3.0-or-later
//
// NLE timeline, attached filter stack, and keyframe model architecture informed by
// Shotcut (https://github.com/mltframework/shotcut, GPL-3.0-or-later; reference
// files preserved in `reference/shotcut/` with original copyright headers):
//   Copyright (c) 2013-2026 Meltytech, LLC
//
//! Multi-Track Non-Linear Video Editor (NLE) & Layered Effects Stack
//! Modeled after Shotcut's `MultitrackModel`, `AttachedFiltersModel`, and `KeyframesModel`.
//! Supports multi-layer video/image compositing, clip splitting/trimming/cuts/speed/crop,
//! 14 reorderable blendable Effect Layers with per-layer keyframe tracks, and
//! full multi-threaded Rayon frame rendering for live Love2D preview & NVENC export.

use crate::adjust::{is_adjust_identity, preprocess_image_only, upscale_nearest};
use crate::animation::AnimatedChannel;
use crate::audio::{evaluate_driver, AudioAnalysisFrame, AudioTrack, ProceduralDriver};
use crate::compositor::{
    composite_rgba_premul_linear, render_generator_rgba, render_image_document_ex, render_text_rgba_with_font,
    transform_rgba_to_canvas, CompositionTiming, GeneratorKind, ImageDocument, ImageLayer,
    ImageLayerContent, ImageStackMode, SamplingKernel, Transform2D,
};
use crate::config::{Algorithm, RenderConfig};
use crate::dither::apply_dithering_with_ctx;
use crate::effects::apply_post_effects;
use crate::keyframes::{apply_crop, evaluate_config_at_frame, Easing, Keyframe, KeyframeTrack, VideoEditSettings};
use crate::krita::CustomThresholdPattern;
use crate::layer_fx_v2::{
    fx_blur_v2, fx_chromatic_v2, fx_color_grade_v2, fx_crt_v2, fx_duotone_gradient_v2,
    fx_film_grain_v2, fx_glitch_slice_v2, fx_pixelate_v2, fx_sharpen_v2, fx_sobel_edge_v2,
    fx_transform_v2, fx_vhs_warp_v2, fx_vignette_v2,
};
use crate::modulation::{render_spectral, SpectralMode, SpectralSettings};
use crate::palette::CompiledPalette;
use crate::render_core::{floral_spectral_stops, GradientStop, LayerMask, RenderContext};
use crate::signal_fx::{LayerHistoryStore, TemporalHistory};
use crate::signal_fx_v2::{
    fx_bitplane_xor_v2, fx_bloom_v2, fx_chroma_delay_v2, fx_datamosh_v2, fx_fm_am_wave_v2,
    fx_frame_hold_v2, fx_jpeg_dct_v2, fx_line_engraving_v2, fx_pixel_sort_v2,
    fx_reaction_diffusion_v2, fx_rgb_time_split_v2, fx_rutt_etra_v2, fx_slit_scan_v2,
    fx_video_feedback_v2, fx_voronoi_stipple_v2,
};
use crate::timecode::{clip_timeline_duration_rational, map_timeline_to_source_frame, Rate, RationalTime};
use crate::transitions::{apply_transition, ClipTransition};
use crate::video::{decode_video_frame, probe_video, PreviewStream, VideoInfo};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlendMode {
    Normal,
    Screen,
    Add,
    Multiply,
    Overlay,
    Lighten,
    Darken,
    Difference,
    Subtract,
    SoftLight,
    HardLight,
    ColorDodge,
    ColorBurn,
}

impl Default for BlendMode {
    fn default() -> Self {
        BlendMode::Normal
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffectKind {
    Dither,
    SpectralPhosphor,
    ColorGrade,
    Pixelate,
    CrtScanlines,
    ChromaticAberration,
    GlitchSlice,
    VhsWarp,
    VhsOverlay,
    ScreenShake,
    SobelEdge,
    Blur,
    Sharpen,
    Vignette,
    FilmGrain,
    DuotoneMap,
    Transform,
    Bloom,
    ModulationWave,
    RuttEtra,
    ChromaDelay,
    FmAmWave,
    Engraving,
    VoronoiStipple,
    PixelSort,
    JpegDct,
    BitPlaneXor,
    ReactionDiffusion,
    Datamosh,
    SlitScan,
    VideoFeedback,
    RgbTimeSplit,
    FrameHold,
    /// Milestone 1 Procedural Graphics & Analog Video Synthesis (SYN-006..SYN-011)
    SignalOscillator,
    Wavefolder,
    SignalColorEncoder,
    SignalMixer,
    /// Milestone 2 Analog Synthesis, Keys & Warps (SYN-014..SYN-018)
    AnalogFilter,
    AnalogCircuitBend,
    CompositeVideo,
    GeometricWarp,
    SignalKeyer,
    /// Milestone 3 Artistic Geometry, Print & Color Lab (SYN-019..SYN-027)
    FlowEngraving,
    TopographicContours,
    ArtisticMosaic,
    RisographPrint,
    ColorLab,
    /// Milestone 4 Temporal History, Time Maps & Optical Flow (SYN-028..SYN-031)
    TemporalEcho,
    TimeDisplacement,
    OpticalFlowFx,
    /// Mathematical Image Processing & DSP Expansion (DSP-01..DSP-20)
    FrequencyProcessor,
    BitPlaneProcessor,
    CustomKernel,
    TransferFunction,
    WaveletProcessor,
    MorphologyLab,
    HistogramLab,
    DctDpcmLab,
    MathExpression,
    /// Glare & Raster Weaver Modular Extensions (SG-06..SG-08, SG-14)
    LissajousBeam,
    SignalCompare,
    SpatialSwitch,
    VirtualRescan,
    RecursiveSilhouettes,
    /// Advanced Glitch & Signal Corruption engine (G-002, §§0–22)
    AdvancedGlitch,
    /// Dedicated Cyberpunk-inspired Blackwall Gateway VFX engine
    Blackwall,
    /// Procedural Electronic Material Synthesis engine (EM-01..EM-24)
    ElectronicMaterial,
    /// Programmable Multi-Carrier Modulation Studio & Emissive Lattice engine (CC-13..CC-17)
    ModulationStudio,
    /// Forward-compatible placeholder preserving unknown future effects as disabled (SAVE-05)
    #[serde(other)]
    Unknown,
}

impl EffectKind {
    pub fn label(&self) -> &'static str {
        use EffectKind::*;
        match self {
            Dither => "Dither Engine",
            SpectralPhosphor => "Spectral Phosphor",
            ColorGrade => "Color Grade",
            Pixelate => "Pixelate",
            CrtScanlines => "CRT & Scanlines",
            ChromaticAberration => "Chromatic Shift",
            GlitchSlice => "Glitch Slice",
            VhsWarp => "VHS Analog Warp",
            VhsOverlay => "VHS Camcorder Overlay",
            ScreenShake => "Screen Shake & Skew",
            SobelEdge => "Sobel Ink Edge",
            Blur => "Blur",
            Sharpen => "Sharpen",
            Vignette => "Vignette",
            FilmGrain => "Film Grain",
            DuotoneMap => "Gradient / Duotone",
            Transform => "Transform & Crop",
            Bloom => "Glare & Bloom",
            ModulationWave => "Modulation Wave (Legacy)",
            RuttEtra => "Rutt/Etra 3D",
            ChromaDelay => "Chroma Delay",
            FmAmWave => "FM / AM Wave",
            Engraving => "Line Engraving",
            VoronoiStipple => "Voronoi Stipple",
            PixelSort => "Pixel Sorting",
            JpegDct => "JPEG / DCT Blocks",
            BitPlaneXor => "Bit-Plane XOR",
            ReactionDiffusion => "Turing Diffusion",
            Datamosh => "Datamosh Smear",
            SlitScan => "Slit-Scan Time",
            VideoFeedback => "Video Feedback",
            RgbTimeSplit => "RGB Time Split",
            FrameHold => "Frame Hold / Strobe",
            SignalOscillator => "Signal Oscillator",
            Wavefolder => "Wavefolder / Shaper",
            SignalColorEncoder => "Signal Color Encoder",
            SignalMixer => "Signal Mixer",
            AnalogFilter => "Analog Bandwidth & Ring",
            AnalogCircuitBend => "Analog Circuit Bend",
            CompositeVideo => "Composite NTSC / PAL",
            GeometricWarp => "Polar / Kaleidoscope / XY",
            SignalKeyer => "Signal Keyer / Synth BG",
            FlowEngraving => "Flow-Field Engraving",
            TopographicContours => "Topographic Contours",
            ArtisticMosaic => "Quadtree / Kuwahara / Flow",
            RisographPrint => "Risograph Spot Print",
            ColorLab => "OKLCH / 3D LUT / Cycle",
            TemporalEcho => "Temporal Echo & Feedback",
            TimeDisplacement => "Time Displacement Map",
            OpticalFlowFx => "Optical Flow & Motion",
            FrequencyProcessor => "2-D FFT Frequency Processor",
            BitPlaneProcessor => "Bit-Plane Processor",
            CustomKernel => "Custom Convolution Kernel",
            TransferFunction => "Transfer Function / Shaper",
            WaveletProcessor => "Haar Wavelet Multiscale",
            MorphologyLab => "Morphology / Canny / SDF",
            HistogramLab => "Histogram / CLAHE Lab",
            DctDpcmLab => "DCT-II / DPCM Codec Lab",
            MathExpression => "Math Expression Filter",
            LissajousBeam => "Lissajous Vector Beam",
            SignalCompare => "Signal Compare / Logic",
            SpatialSwitch => "Spatial Switch / Selector",
            VirtualRescan => "Virtual Rescan / Deflect",
            RecursiveSilhouettes => "Recursive Silhouettes",
            AdvancedGlitch => "Advanced Glitch & Signal Corruption",
            Blackwall => "Blackwall Gateway",
            ElectronicMaterial => "Electronic Material Synthesis",
            ModulationStudio => "Modulation Studio",
            Unknown => "Unsupported Effect (Disabled)",
        }
    }
}

fn default_renderer_version() -> u32 {
    2
}

/// Migrate legacy saves where Lua's old json.lua serialized empty maps `{}` as `[]`,
/// while strictly rejecting non-empty arrays on typed map fields (QA-002 / QA-026).
pub(crate) fn deserialize_map_or_empty_seq<'de, D, V>(deserializer: D) -> Result<HashMap<String, V>, D::Error>
where
    D: serde::Deserializer<'de>,
    V: serde::Deserialize<'de>,
{
    struct MapOrEmptySeq<V>(std::marker::PhantomData<V>);
    impl<'de, V: serde::Deserialize<'de>> serde::de::Visitor<'de> for MapOrEmptySeq<V> {
        type Value = HashMap<String, V>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a map (or legacy empty array [])")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(self, mut access: M) -> Result<Self::Value, M::Error> {
            let mut map = HashMap::with_capacity(access.size_hint().unwrap_or(0));
            while let Some((k, v)) = access.next_entry()? {
                map.insert(k, v);
            }
            Ok(map)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                return Err(serde::de::Error::invalid_type(
                    serde::de::Unexpected::Seq,
                    &"a map (non-empty array is not valid for map field)",
                ));
            }
            Ok(HashMap::new())
        }
    }
    deserializer.deserialize_any(MapOrEmptySeq(std::marker::PhantomData))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectLayer {
    pub id: u64,
    pub name: String,
    pub kind: EffectKind,
    pub enabled: bool,
    #[serde(default)]
    pub locked: bool,
    pub opacity: f32,
    pub blend_mode: BlendMode,
    /// Explicit renderer version so legacy v1 files never silently change math (Audit §3.1)
    #[serde(default = "default_renderer_version")]
    pub renderer_version: u32,
    /// Frame range on video timeline (0..0 means always active on all frames / image mode)
    pub start_frame: u32,
    pub end_frame: u32,
    /// Numeric layer parameters (all keyframeable!)
    #[serde(default, deserialize_with = "deserialize_map_or_empty_seq")]
    pub params: HashMap<String, f32>,
    /// Typed discrete string choices & 64-bit decimal seeds (safe across Lua JSON!)
    #[serde(default, deserialize_with = "deserialize_map_or_empty_seq")]
    pub string_params: HashMap<String, String>,
    /// Per-layer keyframe tracks (keyed by param name, plus "opacity")
    pub keyframes: Vec<KeyframeTrack>,
    /// Unified typed animation channels (keyframes + cubic Bezier + PhaseLoop / Oscillator / PeriodicNoise / Expression — ST-17/18!)
    #[serde(default)]
    pub animated_channels: Vec<AnimatedChannel>,
    /// Optional 2-color endpoints for DuotoneMap
    pub color_a: [u8; 3],
    pub color_b: [u8; 3],
    /// Editable multi-stop colour ramp (shared across SpectralPhosphor, Gradient/Duotone, Rutt/Etra, etc.)
    pub gradient: Vec<GradientStop>,
    /// Shared per-layer spatial/luma mask (Audit §3.2)
    pub mask: LayerMask,
    /// Typed Spectral Phosphor Modulation configuration (Modulation Spec §7.1)
    pub spectral_config: Option<SpectralSettings>,
    /// Independent dither/palette/adjust config owned by this Dither layer (decoupled from Image mode)
    pub dither_config: Option<RenderConfig>,
    /// Typed per-parameter spatial field modulation bindings (SYN-003)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub field_bindings: Vec<crate::signal::FieldBinding>,
    /// Typed Advanced Glitch & Signal Corruption group (G-002)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glitch_group: Option<crate::glitch::GlitchGroup>,
    /// Typed Procedural Electronic Material Synthesis configuration (EM-01..EM-24)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub electronic_material: Option<crate::electronic_material::ElectronicMaterialSettings>,
    /// Typed Programmable Modulation Studio configuration (CC-13..CC-17)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modulation_studio: Option<crate::modulation_studio::ModulationStudioSettings>,
    /// Original unknown effect kind string preserved across load/save cycles when `kind == EffectKind::Unknown`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_kind: Option<String>,
}

impl Default for EffectLayer {
    fn default() -> Self {
        Self::new(1, EffectKind::Dither)
    }
}

impl EffectLayer {
    pub fn new(id: u64, kind: EffectKind) -> Self {
        let mut params = HashMap::new();
        let mut string_params = HashMap::new();
        let mut gradient = Vec::new();
        let mut spectral_config = None;
        let renderer_version = if matches!(kind, EffectKind::ModulationWave | EffectKind::SpectralPhosphor) {
            1
        } else {
            2
        };

        // Populate authoritative defaults directly from registry.rs so Rust core is the single source of truth!
        let kind_str = serde_json::to_value(kind)
            .ok()
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_default();
        for schema in crate::registry::cached_effect_schemas() {
            if schema.kind == kind_str {
                for p in &schema.params {
                    if let Some(dv) = p.default_num {
                        params.insert(p.id.clone(), dv);
                    }
                    if let Some(ref ds) = p.default_str {
                        string_params.insert(p.id.clone(), ds.clone());
                    }
                }
                break;
            }
        }

        if kind == EffectKind::SpectralPhosphor {
            let spec = SpectralSettings::preset_floral_spectral();
            let (s_nums, s_strs) = spec.to_layer_maps();
            params.extend(s_nums);
            string_params.extend(s_strs);
            gradient = spec.gradient.clone();
            spectral_config = Some(spec);
        } else if matches!(kind, EffectKind::DuotoneMap | EffectKind::RuttEtra | EffectKind::FmAmWave | EffectKind::ReactionDiffusion) {
            gradient = floral_spectral_stops();
        }
        let electronic_material = if kind == EffectKind::ElectronicMaterial {
            let s = crate::electronic_material::presets::build_object_material_default();
            s.sync_to_params_map(&mut params);
            Some(s)
        } else {
            None
        };
        let modulation_studio = if kind == EffectKind::ModulationStudio {
            Some(crate::modulation_studio::preset_emissive_lattice())
        } else {
            None
        };

        Self {
            id,
            name: kind.label().to_string(),
            kind,
            enabled: true,
            locked: false,
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            renderer_version,
            start_frame: 0,
            end_frame: 0,
            params,
            string_params,
            keyframes: Vec::new(),
            animated_channels: Vec::new(),
            color_a: [14, 24, 96],
            color_b: [236, 36, 56],
            gradient,
            mask: LayerMask::default(),
            spectral_config,
            dither_config: if kind == EffectKind::Dither {
                Some(RenderConfig::default())
            } else {
                None
            },
            field_bindings: Vec::new(),
            glitch_group: if kind == EffectKind::AdvancedGlitch {
                Some(crate::glitch::GlitchGroup::default())
            } else {
                None
            },
            electronic_material,
            modulation_studio,
            unknown_kind: None,
        }
    }

    /// True if any spatial field binding on this effect is enabled with non-zero strength.
    pub fn has_active_field_bindings(&self) -> bool {
        self.field_bindings
            .iter()
            .any(|b| b.enabled && b.strength.abs() > 1e-6)
    }

    /// Evaluate every numeric parameter (overlaying active keyframes) for this frame.
    pub fn evaluated_params(&self, frame: u32) -> HashMap<String, f32> {
        let mut map = self.params.clone();
        for tr in &self.keyframes {
            if tr.param != "opacity" {
                if let Some(v) = tr.evaluate(frame) {
                    map.insert(tr.param.clone(), v);
                }
            }
        }
        map
    }

    pub fn eval_param(&self, key: &str, frame: u32, default_v: f32) -> f32 {
        for tr in &self.keyframes {
            if tr.param == key {
                if let Some(v) = tr.evaluate(frame) {
                    return v;
                }
            }
        }
        self.params.get(key).copied().unwrap_or(default_v)
    }

    pub fn eval_opacity(&self, frame: u32) -> f32 {
        for tr in &self.keyframes {
            if tr.param == "opacity" {
                if let Some(v) = tr.evaluate(frame) {
                    return v.clamp(0.0, 1.0);
                }
            }
        }
        self.opacity.clamp(0.0, 1.0)
    }

    pub fn is_active_at(&self, frame: u32, is_video: bool) -> bool {
        if !self.enabled {
            return false;
        }
        if !is_video || (self.start_frame == 0 && self.end_frame == 0) {
            return true;
        }
        let end_ok = self.end_frame == 0 || frame < self.end_frame;
        frame >= self.start_frame && end_ok
    }

    pub fn set_keyframe(&mut self, param: &str, frame: u32, value: f32, easing: Easing) {
        if let Some(tr) = self.keyframes.iter_mut().find(|t| t.param == param) {
            if let Some(k) = tr.keyframes.iter_mut().find(|k| k.frame == frame) {
                k.value = value;
                k.easing = easing;
            } else {
                tr.keyframes.push(Keyframe { frame, value, easing, bezier: [0.42, 0.0, 0.58, 1.0] });
                tr.keyframes.sort_by_key(|k| k.frame);
            }
        } else {
            self.keyframes.push(KeyframeTrack {
                param: param.to_string(),
                keyframes: vec![Keyframe { frame, value, easing, bezier: [0.42, 0.0, 0.58, 1.0] }],
            });
        }
    }
}

/// Authoritative selection scope target shared between Rust & Lua (Doc 3 §3.1).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum StackTarget {
    ImageRoot,
    ImageLayer { layer_id: u64 },
    ImageMaster,
    VideoClip { track_id: u64, clip_id: u64 },
    VideoTrack { track_id: u64 },
    VideoMaster,
    PresetDraft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClipKind {
    #[default]
    Media,
    Adjustment,
    Text,
    Solid,
    Generator,
    /// Live reference to an editable shared ImageComposition (Studio Redesign §3.4, ST-09!)
    Composition,
    /// Isolated multi-track nested sub-timeline (Video Precomposition: internal Adjustment layers/FX never bleed onto outer tracks below!)
    Precomp,
    /// Invisible transform parent carrier (AE Null Object — never allocates a raster)
    Null,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SharedPaletteAsset {
    pub id: String,
    pub name: String,
    pub colors: Vec<[u8; 3]>,
}

impl Default for SharedPaletteAsset {
    fn default() -> Self {
        Self {
            id: "pal-1".into(),
            name: "Custom Palette".into(),
            colors: vec![[0, 0, 0], [255, 255, 255]],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SharedGradientAsset {
    pub id: String,
    pub name: String,
    pub stops: Vec<GradientStop>,
}

impl Default for SharedGradientAsset {
    fn default() -> Self {
        Self {
            id: "grad-1".into(),
            name: "Spectral Gradient".into(),
            stops: floral_spectral_stops(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TimelineMarker {
    pub id: u64,
    pub frame: u32,
    pub name: String,
    pub color: [u8; 3],
    pub duration: u32,
}

impl Default for TimelineMarker {
    fn default() -> Self {
        Self {
            id: 1,
            frame: 0,
            name: "Marker".into(),
            color: [235, 190, 50],
            duration: 0,
        }
    }
}

/// Media Bin asset entry with metadata, tags, proxy path, and offline state (Doc 3 §7.4, V18).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AssetRecord {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub kind: String, // "video" | "image" | "audio"
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration_frames: u32,
    pub has_audio: bool,
    pub tags: Vec<String>,
    pub proxy_path: Option<String>,
    pub offline: bool,
}

impl Default for AssetRecord {
    fn default() -> Self {
        Self {
            id: 1,
            name: "Asset".into(),
            path: String::new(),
            kind: "video".into(),
            width: 0,
            height: 0,
            fps: 30.0,
            duration_frames: 0,
            has_audio: false,
            tags: Vec::new(),
            proxy_path: None,
            offline: false,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoClip {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub is_image: bool,
    pub source_width: u32,
    pub source_height: u32,
    pub source_fps: f64,
    pub source_frames: u32,
    /// Placement on master timeline (frames)
    pub timeline_start: u32,
    /// Source trim in/out frames (inclusive..exclusive)
    pub in_frame: u32,
    pub out_frame: u32,
    pub speed: f32,
    pub reverse: bool,
    pub opacity: f32,
    pub blend_mode: BlendMode,
    pub crop_left: f32,
    pub crop_right: f32,
    pub crop_top: f32,
    pub crop_bottom: f32,
    pub scale: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub rotation_deg: f32,
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub flip_h: bool,
    pub flip_v: bool,
    pub sampling: SamplingKernel,
    pub pos_x: f32,
    pub pos_y: f32,
    pub fade_in: u32,
    pub fade_out: u32,
    // Studio / Full NLE extensions (Doc 3 §§7.3–7.7, all #[serde(default)] for 100% v1 compat!)
    pub clip_kind: ClipKind,
    pub text: String,
    #[serde(default)]
    pub text_font: String,
    pub text_size: f32,
    pub text_color: [u8; 4],
    #[serde(default)]
    pub text_align: String,
    #[serde(default)]
    pub text_tracking: f32,
    #[serde(default)]
    pub text_outline: f32,
    #[serde(default)]
    pub text_outline_color: [u8; 4],
    #[serde(default)]
    pub text_shadow: f32,
    #[serde(default)]
    pub text_bg_color: [u8; 4],
    pub solid_color: [u8; 4],
    pub generator_kind: GeneratorKind,
    pub source_start_pts: f64,
    pub pts_table: Vec<f64>,
    pub freeze_frame: Option<u32>,
    /// Clip-scope FX stack traveling with the clip (evaluated in clip-local time!)
    pub effects: Vec<EffectLayer>,
    /// Optional mask applied to clip or adjustment clip
    pub mask: LayerMask,
    /// Shared sync group ID linking this video clip with corresponding audio clip(s)
    pub sync_group: Option<u64>,
    /// Optional timed two-input transition at the start of this clip
    pub transition_in: Option<ClipTransition>,
    /// Marked true when media file is missing (preserves trims, FX & keyframes cleanly — V18!)
    pub offline: bool,
    /// Shared editable composition reference when `clip_kind == ClipKind::Composition` (ST-09!)
    pub source_comp_id: Option<String>,
    /// Optional stable Project Bin asset reference ID (ST-05!)
    pub source_asset_id: Option<u64>,
    /// Optional user-chosen custom clip color `[R, G, B]` for timeline identification
    #[serde(default)]
    pub color: Option<[u8; 3]>,
    /// Keyframe tracks for clip-level properties (`opacity`, `pos_x`, `pos_y`, `scale`, `rotation_deg`)
    #[serde(default)]
    pub keyframes: Vec<KeyframeTrack>,
    /// Isolated sub-timeline tracks when `clip_kind == ClipKind::Precomp`
    #[serde(default)]
    pub nested_tracks: Vec<VideoTrack>,
    /// Whether this clip is active/visible during compositing (AE eyeball toggle)
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Seamless source frame looping when stretched past `source_frames`
    #[serde(default)]
    pub loop_media: bool,
    /// Optional parent clip ID whose transform is inherited (AE pick-whip parenting)
    #[serde(default)]
    pub parent_clip_id: Option<u64>,
    /// Multi-sample shutter motion blur when transform is animated via keyframes
    #[serde(default)]
    pub motion_blur: bool,
    /// Track matte mode consuming the track directly above (`""` | `"alpha"` | `"alpha_inverted"` | `"luma"` | `"luma_inverted"`)
    #[serde(default)]
    pub track_matte_mode: String,
}

impl Default for VideoClip {
    fn default() -> Self {
        Self {
            id: 1,
            name: "Clip".into(),
            path: String::new(),
            is_image: false,
            source_width: 720,
            source_height: 480,
            source_fps: 30.0,
            source_frames: 150,
            timeline_start: 0,
            in_frame: 0,
            out_frame: 150,
            speed: 1.0,
            reverse: false,
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            crop_left: 0.0,
            crop_right: 0.0,
            crop_top: 0.0,
            crop_bottom: 0.0,
            scale: 1.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
            anchor_x: 0.5,
            anchor_y: 0.5,
            flip_h: false,
            flip_v: false,
            sampling: SamplingKernel::Bilinear,
            pos_x: 0.0,
            pos_y: 0.0,
            fade_in: 0,
            fade_out: 0,
            clip_kind: ClipKind::Media,
            text: String::new(),
            text_font: String::new(),
            text_size: 72.0,
            text_color: [255, 255, 255, 255],
            text_align: "center".into(),
            text_tracking: 1.0,
            text_outline: 3.0,
            text_outline_color: [0, 0, 0, 220],
            text_shadow: 4.0,
            text_bg_color: [0, 0, 0, 0],
            solid_color: [0, 0, 0, 255],
            generator_kind: GeneratorKind::ColorBars,
            source_start_pts: 0.0,
            pts_table: Vec::new(),
            freeze_frame: None,
            effects: Vec::new(),
            mask: LayerMask::default(),
            sync_group: None,
            transition_in: None,
            offline: false,
            source_comp_id: None,
            source_asset_id: None,
            color: None,
            keyframes: Vec::new(),
            nested_tracks: Vec::new(),
            enabled: true,
            loop_media: false,
            parent_clip_id: None,
            motion_blur: false,
            track_matte_mode: String::new(),
        }
    }
}

/// Evaluate a `KeyframeTrack` at fractional frame `frame_f`, honoring all easing modes
/// including monotonic cubic Bezier handles from `crate::keyframes::eval_cubic_bezier_easing`.
fn eval_keyframe_track_f64(tr: &KeyframeTrack, frame_f: f64) -> Option<f32> {
    if tr.keyframes.is_empty() || !frame_f.is_finite() {
        return None;
    }
    let mut sorted: Vec<&Keyframe> = tr.keyframes.iter().collect();
    sorted.sort_by_key(|k| k.frame);

    if frame_f <= sorted[0].frame as f64 {
        return Some(sorted[0].value);
    }
    let last = sorted[sorted.len() - 1];
    if frame_f >= last.frame as f64 {
        return Some(last.value);
    }

    for pair in sorted.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let af = a.frame as f64;
        let bf = b.frame as f64;
        if frame_f >= af && frame_f <= bf {
            if b.frame == a.frame {
                return Some(b.value);
            }
            let raw_t = ((frame_f - af) / (bf - af)).clamp(0.0, 1.0) as f32;
            let t = match a.easing {
                Easing::Linear => raw_t,
                Easing::EaseIn => raw_t * raw_t * raw_t,
                Easing::EaseOut => {
                    let inv = 1.0 - raw_t;
                    1.0 - inv * inv * inv
                }
                Easing::EaseInOut => {
                    if raw_t < 0.5 {
                        4.0 * raw_t * raw_t * raw_t
                    } else {
                        let inv = -2.0 * raw_t + 2.0;
                        1.0 - (inv * inv * inv) * 0.5
                    }
                }
                Easing::Step => {
                    if frame_f >= bf {
                        1.0
                    } else {
                        0.0
                    }
                }
                Easing::Bezier => crate::keyframes::eval_cubic_bezier_easing(raw_t, a.bezier),
            };
            return Some(a.value + (b.value - a.value) * t);
        }
    }
    Some(last.value)
}

fn find_clip_by_id<'a>(tracks: &'a [VideoTrack], id: u64) -> Option<&'a VideoClip> {
    for tr in tracks {
        if let Some(c) = tr.clips.iter().find(|c| c.id == id) {
            return Some(c);
        }
    }
    None
}

/// Resolve a clip's world `Transform2D` at fractional sequence `frame_f` by walking
/// `parent_clip_id` up to depth 8 (cycle-safe) across `tracks` and composing ancestor transforms.
pub fn resolve_world_transform(clip: &VideoClip, tracks: &[VideoTrack], frame_f: f64) -> Transform2D {
    let mut chain = vec![clip.local_transform_at(frame_f)];
    let mut visited = [0u64; 9];
    visited[0] = clip.id;
    let mut visited_len = 1usize;
    let mut cur_pid = clip.parent_clip_id;
    let mut depth = 0usize;
    while let Some(pid) = cur_pid {
        if depth >= 8 || visited[..visited_len].contains(&pid) {
            break;
        }
        visited[visited_len] = pid;
        visited_len += 1;
        depth += 1;
        if let Some(parent) = find_clip_by_id(tracks, pid) {
            chain.push(parent.local_transform_at(frame_f));
            cur_pid = parent.parent_clip_id;
        } else {
            break;
        }
    }
    if chain.len() == 1 {
        return chain.pop().unwrap();
    }
    chain.reverse();
    let mut world = chain[0].clone();
    for child in chain.iter().skip(1) {
        let rad = world.rotation_deg.to_radians();
        let cr = rad.cos();
        let sr = rad.sin();
        let sx = world.scale_x.clamp(0.02, 32.0);
        let sy = world.scale_y.clamp(0.02, 32.0);
        let lx = child.pos_x * sx;
        let ly = child.pos_y * sy;
        world.pos_x += lx * cr - ly * sr;
        world.pos_y += lx * sr + ly * cr;
        world.scale_x = (world.scale_x * child.scale_x).clamp(0.02, 32.0);
        world.scale_y = (world.scale_y * child.scale_y).clamp(0.02, 32.0);
        world.rotation_deg += child.rotation_deg;
        world.flip_h ^= child.flip_h;
        world.flip_v ^= child.flip_v;
        world.anchor_x = child.anchor_x;
        world.anchor_y = child.anchor_y;
        world.sampling = child.sampling;
    }
    world
}

fn clip_has_transform_keyframes(clip: &VideoClip) -> bool {
    clip.keyframes.iter().any(|tr| {
        !tr.keyframes.is_empty()
            && matches!(
                tr.param.as_str(),
                "pos_x" | "pos_y" | "scale" | "scale_x" | "scale_y" | "rotation_deg" | "anchor_x" | "anchor_y"
            )
    })
}

fn clip_chain_has_transform_keyframes(clip: &VideoClip, tracks: &[VideoTrack]) -> bool {
    if clip_has_transform_keyframes(clip) {
        return true;
    }
    let mut visited = [0u64; 9];
    visited[0] = clip.id;
    let mut visited_len = 1usize;
    let mut cur_pid = clip.parent_clip_id;
    let mut depth = 0usize;
    while let Some(pid) = cur_pid {
        if depth >= 8 || visited[..visited_len].contains(&pid) {
            break;
        }
        visited[visited_len] = pid;
        visited_len += 1;
        depth += 1;
        if let Some(parent) = find_clip_by_id(tracks, pid) {
            if clip_has_transform_keyframes(parent) {
                return true;
            }
            cur_pid = parent.parent_clip_id;
        } else {
            break;
        }
    }
    false
}

fn transforms_close(a: &Transform2D, b: &Transform2D) -> bool {
    (a.pos_x - b.pos_x).abs() < 1e-5
        && (a.pos_y - b.pos_y).abs() < 1e-5
        && (a.scale_x - b.scale_x).abs() < 1e-5
        && (a.scale_y - b.scale_y).abs() < 1e-5
        && (a.rotation_deg - b.rotation_deg).abs() < 1e-4
        && (a.anchor_x - b.anchor_x).abs() < 1e-5
        && (a.anchor_y - b.anchor_y).abs() < 1e-5
}

fn is_valid_track_matte_mode(mode: &str) -> bool {
    matches!(mode, "alpha" | "alpha_inverted" | "luma" | "luma_inverted")
}

fn compute_track_matte_plane(matte_rgba: &[u8], cw: u32, ch: u32, mode: &str) -> Vec<f32> {
    let n = (cw as usize) * (ch as usize);
    let mut plane = vec![0.0f32; n];
    if matte_rgba.len() < n * 4 {
        return plane;
    }
    plane.par_iter_mut().enumerate().for_each(|(i, dst)| {
        let o = i * 4;
        let af = matte_rgba[o + 3] as f32 / 255.0;
        let v = match mode {
            "alpha" => af,
            "alpha_inverted" => 1.0 - af,
            "luma" => {
                let r = matte_rgba[o] as f32 / 255.0;
                let g = matte_rgba[o + 1] as f32 / 255.0;
                let b = matte_rgba[o + 2] as f32 / 255.0;
                (0.2126 * r + 0.7152 * g + 0.0722 * b) * af
            }
            "luma_inverted" => {
                let r = matte_rgba[o] as f32 / 255.0;
                let g = matte_rgba[o + 1] as f32 / 255.0;
                let b = matte_rgba[o + 2] as f32 / 255.0;
                1.0 - (0.2126 * r + 0.7152 * g + 0.0722 * b) * af
            }
            _ => 1.0,
        };
        *dst = v.clamp(0.0, 1.0);
    });
    plane
}

impl VideoClip {
    /// Evaluate a keyframed clip property at fractional sequence `frame_f` (smoothly interpolating
    /// Linear / EaseIn / EaseOut / EaseInOut / Step / Bezier tracks for sub-frame motion blur).
    pub fn eval_prop_at(&self, param: &str, frame_f: f64, fallback: f32) -> f32 {
        for tr in &self.keyframes {
            if tr.param == param {
                if let Some(v) = eval_keyframe_track_f64(tr, frame_f) {
                    if v.is_finite() {
                        return v;
                    }
                }
            }
        }
        fallback
    }

    /// Evaluate a keyframed clip property (`opacity`, `pos_x`, `pos_y`, `scale`, `rotation_deg`, ...) at sequence `frame`.
    pub fn eval_prop(&self, param: &str, frame: u32, fallback: f32) -> f32 {
        self.eval_prop_at(param, frame as f64, fallback)
    }

    /// Build this clip's local `Transform2D` at fractional sequence `frame_f`.
    pub fn local_transform_at(&self, frame_f: f64) -> Transform2D {
        let eff_pos_x = self.eval_prop_at("pos_x", frame_f, self.pos_x);
        let eff_pos_y = self.eval_prop_at("pos_y", frame_f, self.pos_y);
        let eff_scale = self.eval_prop_at("scale", frame_f, self.scale).max(0.01);
        let eff_sx = self.eval_prop_at("scale_x", frame_f, self.scale_x).max(0.01);
        let eff_sy = self.eval_prop_at("scale_y", frame_f, self.scale_y).max(0.01);
        let eff_rot = self.eval_prop_at("rotation_deg", frame_f, self.rotation_deg);
        let eff_ax = self.eval_prop_at("anchor_x", frame_f, self.anchor_x);
        let eff_ay = self.eval_prop_at("anchor_y", frame_f, self.anchor_y);
        Transform2D {
            pos_x: eff_pos_x,
            pos_y: eff_pos_y,
            scale_x: eff_scale * eff_sx,
            scale_y: eff_scale * eff_sy,
            rotation_deg: eff_rot,
            anchor_x: eff_ax,
            anchor_y: eff_ay,
            flip_h: self.flip_h,
            flip_v: self.flip_v,
            sampling: self.sampling,
        }
    }

    /// Evaluate keyframed clip opacity at sequence `frame`, clamped to `[0.0, 1.0]`.
    pub fn eval_opacity(&self, frame: u32) -> f32 {
        self.eval_prop("opacity", frame, self.opacity).clamp(0.0, 1.0)
    }

    /// Returns `true` if this clip or any nested Precomp track contains a temporal effect.
    pub fn has_temporal_fx(&self, cfg: &RenderConfig) -> bool {
        self.effects
            .iter()
            .any(|l| crate::signal_fx::effect_layer_is_temporal(l, cfg))
            || self.nested_tracks.iter().any(|t| {
                t.effects
                    .iter()
                    .any(|l| crate::signal_fx::effect_layer_is_temporal(l, cfg))
                    || t.clips.iter().any(|c| c.has_temporal_fx(cfg))
            })
    }
}

impl VideoClip {
    /// Legacy 1:1 duration helper (assumes source_fps == project_fps).
    pub fn timeline_duration(&self) -> u32 {
        let src_len = self.out_frame.saturating_sub(self.in_frame).max(1) as f32;
        (src_len / self.speed.clamp(0.1, 16.0)).round().max(1.0) as u32
    }

    /// Authoritative rational duration at `project_rate` (Doc 3 §7.3, V01/V02).
    pub fn timeline_duration_at(&self, project_rate: Rate) -> u32 {
        let treat_as_still = self.is_image || self.clip_kind != ClipKind::Media;
        clip_timeline_duration_rational(
            self.in_frame,
            self.out_frame,
            self.speed,
            treat_as_still,
            Rate::from_f64(self.source_fps),
            project_rate,
        )
    }

    pub fn timeline_end(&self) -> u32 {
        self.timeline_start + self.timeline_duration()
    }

    pub fn timeline_end_at(&self, project_rate: Rate) -> u32 {
        self.timeline_start + self.timeline_duration_at(project_rate)
    }

    /// Map master timeline frame -> `(source_frame, source_pts_sec, rel_frame, clip_dur)` using exact
    /// rational CFR conversion, VFR `pts_table` intervals, speed, reverse, freeze-frame, and seamless looping (V01/V02/V07).
    pub fn source_frame_at_rate(
        &self,
        timeline_frame: u32,
        project_rate: Rate,
    ) -> Option<(u32, f64, u32, u32)> {
        let treat_as_still = self.is_image || self.clip_kind != ClipKind::Media;
        if self.loop_media && !treat_as_still && self.source_frames > 0 && self.freeze_frame.is_none() {
            let src_rate = Rate::from_f64(self.source_fps);
            let virtual_source_frames = self
                .source_frames
                .max(self.out_frame)
                .max(self.in_frame.saturating_add(1));
            let (raw_sf, _raw_pts, rel, dur) = map_timeline_to_source_frame(
                timeline_frame,
                self.timeline_start,
                self.in_frame,
                self.out_frame,
                virtual_source_frames,
                self.speed,
                self.reverse,
                false,
                None,
                src_rate,
                project_rate,
                self.source_start_pts,
                &[],
            )?;
            let sf = raw_sf % self.source_frames;
            let pts = self
                .pts_table
                .get(sf as usize)
                .copied()
                .unwrap_or_else(|| {
                    self.source_start_pts + RationalTime::from_frames(sf as i64, src_rate).to_seconds()
                });
            return Some((sf, pts, rel, dur));
        }
        map_timeline_to_source_frame(
            timeline_frame,
            self.timeline_start,
            self.in_frame,
            self.out_frame,
            self.source_frames,
            self.speed,
            self.reverse,
            treat_as_still,
            self.freeze_frame,
            Rate::from_f64(self.source_fps),
            project_rate,
            self.source_start_pts,
            &self.pts_table,
        )
    }

    /// Legacy compatibility mapping when project rate == source rate.
    pub fn source_frame_at(&self, timeline_frame: u32) -> Option<(u32, u32, u32)> {
        let r = Rate::from_f64(self.source_fps);
        self.source_frame_at_rate(timeline_frame, r)
            .map(|(sf, _pts, rel, dur)| (sf, rel, dur))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoTrack {
    pub id: u64,
    pub name: String,
    pub visible: bool,
    pub locked: bool,
    pub solo: bool,
    pub muted: bool,
    pub targeted: bool,
    pub opacity: f32,
    pub blend_mode: BlendMode,
    pub clips: Vec<VideoClip>,
    /// Track-scope FX stack affecting all clips composited onto this track (Doc 3 §7.5, V08).
    pub effects: Vec<EffectLayer>,
}

impl Default for VideoTrack {
    fn default() -> Self {
        Self {
            id: 1,
            name: "V1".into(),
            visible: true,
            locked: false,
            solo: false,
            muted: false,
            targeted: true,
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            clips: Vec::new(),
            effects: Vec::new(),
        }
    }
}

fn default_true_nle() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NleProject {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub fps_rational: String,
    /// When true, adding the first clip preserves the chosen project resolution/FPS
    pub lock_canvas: bool,
    pub drop_frame_tc: bool,
    pub project_seed: u64,
    pub next_id: u64,
    /// Tracks bottom-to-top: tracks[0] = V1 (base), tracks[1] = V2 (overlay), ...
    pub tracks: Vec<VideoTrack>,
    /// Independent multi-track audio subsystem (Doc 3 §9.1–§9.2, V10/V11)
    pub audio_tracks: Vec<AudioTrack>,
    /// Ordered Master FX layers stack in Video workspace
    pub effect_layers: Vec<EffectLayer>,
    /// Ordered FX stack used in Image Mode (decoupled from Video timeline)
    pub image_effect_layers: Vec<EffectLayer>,
    /// Distinguishes LegacySinglePipeline (v1 fallback) vs ExplicitStack (empty == identity, P11!)
    pub image_stack_mode: ImageStackMode,
    /// Optional full multi-layer non-destructive ImageDocument (Doc 3 §5.1–§5.3, P14!)
    pub image_doc: Option<ImageDocument>,
    /// Non-destructive toggle for ImageDocument rendering (QA-015: toggling OFF preserves `image_doc`!)
    #[serde(default = "default_true_nle")]
    pub image_doc_enabled: bool,
    /// Timeline markers & work area range `[work_in, work_out)`
    pub markers: Vec<TimelineMarker>,
    pub work_in: Option<u32>,
    pub work_out: Option<u32>,
    pub loop_work_area: bool,
    /// Media Bin assets table (Doc 3 §7.4)
    pub assets: Vec<AssetRecord>,
    /// Procedural & Audio-Reactive parameter drivers (Doc 3 §8, V22)
    pub procedural_drivers: Vec<ProceduralDriver>,
    // Studio Redesign shared project fields (ST-05 / ST-09 / ST-12 — all #[serde(default)]!)
    pub project_id: String,
    pub title: String,
    /// Shared editable Image/Motion compositions usable directly inside Video sequences (ST-09!)
    pub compositions: Vec<ImageDocument>,
    pub active_comp_id: Option<String>,
    /// Shared project Color Resource libraries (discrete palettes & emission gradients — ST-12!)
    pub shared_palettes: Vec<SharedPaletteAsset>,
    pub shared_gradients: Vec<SharedGradientAsset>,
    /// When true, empty timeline stage renders as transparent `[0, 0, 0, 0]` (checkerboard in UI & alpha on export)
    #[serde(default)]
    pub transparent_stage: bool,
}

impl Default for NleProject {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 30.0,
            fps_rational: "30/1".to_string(),
            lock_canvas: false,
            drop_frame_tc: false,
            project_seed: 42,
            next_id: 10,
            tracks: vec![VideoTrack {
                id: 1,
                name: "V1".into(),
                visible: true,
                locked: false,
                solo: false,
                muted: false,
                targeted: true,
                opacity: 1.0,
                blend_mode: BlendMode::Normal,
                clips: Vec::new(),
                effects: Vec::new(),
            }],
            audio_tracks: vec![AudioTrack::default()],
            effect_layers: Vec::new(),
            image_effect_layers: Vec::new(),
            image_stack_mode: ImageStackMode::LegacySinglePipeline,
            image_doc: None,
            image_doc_enabled: true,
            markers: Vec::new(),
            work_in: None,
            work_out: None,
            loop_work_area: false,
            assets: Vec::new(),
            procedural_drivers: Vec::new(),
            project_id: String::new(),
            title: "Untitled".into(),
            compositions: Vec::new(),
            active_comp_id: None,
            shared_palettes: Vec::new(),
            shared_gradients: Vec::new(),
            transparent_stage: false,
        }
    }
}

impl NleProject {
    pub fn project_rate(&self) -> Rate {
        Rate::from_project(&self.fps_rational, self.fps)
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn total_frames(&self) -> u32 {
        let rate = self.project_rate();
        let mut max_f = 0u32;
        for tr in &self.tracks {
            for c in &tr.clips {
                max_f = max_f.max(c.timeline_end_at(rate));
            }
        }
        for atr in &self.audio_tracks {
            for ac in &atr.clips {
                max_f = max_f.max(ac.timeline_end(rate));
            }
        }
        max_f.max(1)
    }

    pub fn has_clips(&self) -> bool {
        self.tracks.iter().any(|t| !t.clips.is_empty())
    }

    /// Return explicit `audio_tracks` when any audio clip is present; otherwise synthesize a
    /// virtual track from audio-bearing video clips so multi-clip exports and WAV mixdowns
    /// NEVER silently drop source audio (QA-018!).
    pub fn effective_audio_tracks(&self) -> Vec<AudioTrack> {
        if self.audio_tracks.iter().any(|t| !t.clips.is_empty()) {
            return self.audio_tracks.clone();
        }
        let any_solo = self.tracks.iter().any(|t| t.solo);
        let mut clips = Vec::new();
        for tr in &self.tracks {
            if !tr.visible || tr.muted || (any_solo && !tr.solo) {
                continue;
            }
            for vc in &tr.clips {
                if !vc.enabled || vc.offline || vc.is_image || vc.clip_kind != ClipKind::Media || vc.path.is_empty() {
                    continue;
                }
                clips.push(crate::audio::AudioClip {
                    id: vc.id.wrapping_add(1_000_000),
                    name: vc.name.clone(),
                    path: vc.path.clone(),
                    timeline_start: vc.timeline_start,
                    in_frame: vc.in_frame,
                    out_frame: vc.out_frame,
                    source_fps: vc.source_fps,
                    source_frames: vc.source_frames,
                    speed: vc.speed,
                    reverse: vc.reverse,
                    gain_db: 0.0,
                    fade_in_frames: vc.fade_in,
                    fade_out_frames: vc.fade_out,
                    sync_group: vc.sync_group,
                    offline: false,
                });
            }
        }
        if clips.is_empty() {
            Vec::new()
        } else {
            vec![AudioTrack {
                clips,
                ..AudioTrack::default()
            }]
        }
    }

    pub fn add_video_track(&mut self) -> u64 {
        let id = self.alloc_id();
        let num = self.tracks.len() + 1;
        self.tracks.push(VideoTrack {
            id,
            name: format!("V{}", num),
            ..VideoTrack::default()
        });
        id
    }

    pub fn add_audio_track(&mut self) -> u64 {
        let id = self.alloc_id();
        let num = self.audio_tracks.len() + 1;
        self.audio_tracks.push(AudioTrack {
            id,
            name: format!("A{}", num),
            ..AudioTrack::default()
        });
        id
    }

    /// Place an `AudioClip` on the first unlocked audio track that has no overlap in `[start, end)`.
    /// If no audio tracks exist or all existing tracks overlap that span, automatically adds a new
    /// audio track (`A1`, `A2`, `A3`, …) so overlapping clips never collide on `A1`!
    pub fn place_audio_clip_auto_track(&mut self, aclip: crate::audio::AudioClip) -> (u64, u64) {
        let rate = self.project_rate();
        let s0 = aclip.timeline_start;
        let e0 = aclip.timeline_end(rate).max(s0.saturating_add(1));
        let mut target_idx: Option<usize> = None;
        for (i, atr) in self.audio_tracks.iter().enumerate() {
            if atr.locked {
                continue;
            }
            let overlaps = atr.clips.iter().any(|c| {
                let cs = c.timeline_start;
                let ce = c.timeline_end(rate).max(cs.saturating_add(1));
                cs < e0 && ce > s0
            });
            if !overlaps {
                target_idx = Some(i);
                break;
            }
        }
        let idx = match target_idx {
            Some(i) => i,
            None => {
                self.add_audio_track();
                self.audio_tracks.len() - 1
            }
        };
        let aid = aclip.id;
        let tid = self.audio_tracks[idx].id;
        self.audio_tracks[idx].clips.push(aclip);
        self.audio_tracks[idx].clips.sort_by_key(|c| c.timeline_start);
        (tid, aid)
    }

    /// Probe `clip.path` (using cache when available) and, if the media contains an audio stream,
    /// automatically create & place an `AudioClip` on a non-overlapping audio track (creating a new
    /// `A1`/`A2`/… track automatically when needed). Links via `sync_group` when `link_audio` is true.
    pub fn attach_linked_audio_for_clip(
        &mut self,
        clip: &mut VideoClip,
        link_audio: bool,
        video_cache: &mut HashMap<String, VideoInfo>,
    ) -> Option<(u64, u64)> {
        if clip.is_image || clip.path.is_empty() || clip.clip_kind != ClipKind::Media || clip.sync_group.is_some() {
            return None;
        }
        let has_audio = if let Some(info) = video_cache.get(&clip.path) {
            info.has_audio
        } else if let Ok(probed) = probe_video(&clip.path) {
            let ha = probed.has_audio;
            video_cache.insert(clip.path.clone(), probed);
            ha
        } else {
            crate::audio::probe_audio_info(&clip.path).has_audio
        };
        if !has_audio {
            return None;
        }
        let sg = if link_audio { Some(self.alloc_id()) } else { None };
        let aid = self.alloc_id();
        clip.sync_group = sg;
        let aclip = crate::audio::AudioClip {
            id: aid,
            name: clip.name.clone(),
            path: clip.path.clone(),
            timeline_start: clip.timeline_start,
            in_frame: clip.in_frame,
            out_frame: clip.out_frame.max(clip.in_frame.saturating_add(1)),
            source_fps: if clip.source_fps > 0.1 { clip.source_fps } else { self.fps.max(1.0) },
            source_frames: clip.source_frames.max(clip.out_frame),
            speed: clip.speed,
            reverse: clip.reverse,
            gain_db: 0.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            sync_group: sg,
            offline: false,
        };
        Some(self.place_audio_clip_auto_track(aclip))
    }

    /// Delete a video track (always keeps at least V1) and renumber remaining tracks cleanly.
    pub fn delete_track(&mut self, track_idx: usize) -> bool {
        if self.tracks.len() <= 1 || track_idx >= self.tracks.len() {
            return false;
        }
        self.tracks.remove(track_idx);
        for (i, tr) in self.tracks.iter_mut().enumerate() {
            tr.name = format!("V{}", i + 1);
        }
        true
    }

    pub fn add_effect_layer(&mut self, kind: EffectKind) -> u64 {
        let id = self.alloc_id();
        let layer = EffectLayer::new(id, kind);
        self.effect_layers.push(layer);
        id
    }

    pub fn add_clip_from_path(
        &mut self,
        track_idx: usize,
        path: &str,
        timeline_start: u32,
        video_cache: &mut HashMap<String, VideoInfo>,
        image_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
    ) -> Result<u64, String> {
        while self.tracks.len() <= track_idx {
            self.add_video_track();
        }
        let lower = path.to_lowercase();
        let is_audio_only = lower.ends_with(".wav")
            || lower.ends_with(".mp3")
            || lower.ends_with(".flac")
            || lower.ends_with(".ogg")
            || lower.ends_with(".opus")
            || lower.ends_with(".m4a")
            || lower.ends_with(".aac")
            || lower.ends_with(".aiff")
            || lower.ends_with(".wma");

        let name = std::path::Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("clip")
            .to_string();

        if is_audio_only {
            let ainfo = crate::audio::probe_audio_info(path);
            if !ainfo.ok || !ainfo.has_audio {
                return Err(if ainfo.error.is_empty() {
                    format!("No valid audio stream found in '{}'", path)
                } else {
                    ainfo.error
                });
            }
            let fps = self.fps.max(1.0);
            let dur_f = ((ainfo.duration_sec * fps).round() as u32).max(1);
            let aid = self.alloc_id();
            let aclip = crate::audio::AudioClip {
                id: aid,
                name,
                path: path.to_string(),
                timeline_start,
                in_frame: 0,
                out_frame: dur_f,
                source_fps: fps,
                source_frames: dur_f,
                speed: 1.0,
                reverse: false,
                gain_db: 0.0,
                fade_in_frames: 0,
                fade_out_frames: 0,
                sync_group: None,
                offline: false,
            };
            self.register_asset_path(path, "audio", 0, 0, fps, dur_f, true);
            self.place_audio_clip_auto_track(aclip);
            return Ok(aid);
        }

        let is_img = lower.ends_with(".png")
            || lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".webp")
            || lower.ends_with(".bmp")
            || lower.ends_with(".tif")
            || lower.ends_with(".tiff")
            || lower.ends_with(".tga");

        let id = self.alloc_id();
        let was_empty = !self.has_clips();

        let clip = if is_img {
            let (rgba, w, h) = if let Some(cached) = image_cache.get(path) {
                cached.clone()
            } else {
                let im = image::open(path)
                    .map_err(|e| format!("Failed to open image clip '{}': {}", path, e))?
                    .to_rgba8();
                let tup = (im.as_raw().clone(), im.width(), im.height());
                image_cache.insert(path.to_string(), tup.clone());
                tup
            };
            let has_alpha = rgba.chunks_exact(4).any(|px| px[3] < 250);
            if was_empty && has_alpha {
                self.transparent_stage = true;
            }
            if was_empty && !self.lock_canvas {
                self.width = (w / 2).max(1) * 2;
                self.height = (h / 2).max(1) * 2;
            }
            let default_dur = (self.fps.round() as u32).max(1) * 5; // 5 seconds default for still image layer
            VideoClip {
                id,
                name,
                path: path.to_string(),
                is_image: true,
                source_width: w,
                source_height: h,
                source_fps: self.fps,
                source_frames: 10_000_000, // Unlimited duration for still image clips
                timeline_start,
                in_frame: 0,
                out_frame: default_dur,
                ..VideoClip::default()
            }
        } else {
            let info = if let Some(cached) = video_cache.get(path) {
                cached.clone()
            } else {
                let probed = probe_video(path)?;
                video_cache.insert(path.to_string(), probed.clone());
                probed
            };
            if was_empty && !self.lock_canvas {
                self.width = info.width;
                self.height = info.height;
                self.fps = info.fps;
                self.fps_rational = info.fps_rational.clone();
            }
            // Automatically create a linked AudioClip on a non-overlapping audio track
            // (creating A1/A2/A3… automatically if needed) whenever the video has audio!
            let sync_group = if info.has_audio {
                let sg = self.alloc_id();
                let aid = self.alloc_id();
                let aclip = crate::audio::AudioClip {
                    id: aid,
                    name: name.clone(),
                    path: path.to_string(),
                    timeline_start,
                    in_frame: 0,
                    out_frame: info.total_frames,
                    source_fps: info.fps,
                    source_frames: info.total_frames,
                    speed: 1.0,
                    reverse: false,
                    gain_db: 0.0,
                    fade_in_frames: 0,
                    fade_out_frames: 0,
                    sync_group: Some(sg),
                    offline: false,
                };
                self.place_audio_clip_auto_track(aclip);
                Some(sg)
            } else {
                None
            };
            VideoClip {
                id,
                name,
                path: path.to_string(),
                is_image: false,
                source_width: info.width,
                source_height: info.height,
                source_fps: info.fps,
                source_frames: info.total_frames,
                timeline_start,
                in_frame: 0,
                out_frame: info.total_frames,
                sync_group,
                ..VideoClip::default()
            }
        };

        // ST-05: Register imported media once in shared Project Bin (`assets`), deduplicated by canonical path!
        let asset_id = self.register_asset_path(
            path,
            if is_img { "image" } else { "video" },
            clip.source_width,
            clip.source_height,
            clip.source_fps,
            if is_img { clip.out_frame } else { clip.source_frames },
            clip.sync_group.is_some(),
        );
        let mut clip = clip;
        clip.source_asset_id = Some(asset_id);
        self.ensure_clip_composition(&mut clip);

        self.tracks[track_idx].clips.push(clip);
        self.tracks[track_idx].clips.sort_by_key(|c| c.timeline_start);
        Ok(id)
    }

    /// Ensure any media clip (still image, GIF, or video) has a live two-way linked `ImageDocument`
    /// (`source_comp_id`) shared between the Image Editor and Video Editor.
    /// Still images upgrade to `ClipKind::Composition` (reusing any existing composition for that
    /// file path so Image edits carry straight onto the timeline); videos/GIFs stay `ClipKind::Media`
    /// (preserving trimming, `PreviewStream`, audio sync, relinking & bundling) while linking a
    /// `PrimaryMedia`-backed `ImageDocument` evaluated live on every decoded frame.
    pub fn ensure_clip_composition(&mut self, clip: &mut VideoClip) -> Option<String> {
        if let Some(ref cid) = clip.source_comp_id {
            if !cid.trim().is_empty() && self.compositions.iter().any(|c| c.comp_id == *cid) {
                return Some(cid.clone());
            }
        }
        if clip.path.is_empty() || clip.path.starts_with('<') {
            return None;
        }

        let paths_match = |a: &str, b: &str| -> bool {
            if a == b {
                return true;
            }
            match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
                (Ok(pa), Ok(pb)) => pa == pb,
                _ => false,
            }
        };

        fn doc_references_path(
            layers: &[ImageLayer],
            target: &str,
            paths_match: &dyn Fn(&str, &str) -> bool,
        ) -> bool {
            layers.iter().any(|l| match &l.content {
                ImageLayerContent::Media { path } | ImageLayerContent::Asset { path, .. } => {
                    !path.is_empty() && paths_match(path, target)
                }
                ImageLayerContent::Group { children } => {
                    doc_references_path(children, target, paths_match)
                }
                _ => false,
            })
        }

        let blank_image_doc = self
            .image_doc
            .as_ref()
            .map(|d| {
                let referenced = self.tracks.iter().any(|t| {
                    t.clips
                        .iter()
                        .any(|c| c.source_comp_id.as_deref() == Some(d.comp_id.as_str()))
                });
                !referenced
                    && (d.layers.is_empty()
                        || (d.layers.len() == 1
                            && matches!(d.layers[0].content, ImageLayerContent::Solid { .. })
                            && d.layers[0].effects.is_empty()
                            && d.master_fx.is_empty()))
            })
            .unwrap_or(true);

        if clip.is_image {
            // Reuse an existing Image Editor composition that already edits this image file!
            let existing_cid = self
                .compositions
                .iter()
                .find(|c| doc_references_path(&c.layers, &clip.path, &paths_match))
                .map(|c| c.comp_id.clone())
                .or_else(|| {
                    self.image_doc
                        .as_ref()
                        .filter(|d| doc_references_path(&d.layers, &clip.path, &paths_match))
                        .map(|d| d.comp_id.clone())
                });

            let cid = if let Some(ecid) = existing_cid {
                if !self.compositions.iter().any(|c| c.comp_id == ecid) {
                    if let Some(ref d) = self.image_doc {
                        if d.comp_id == ecid {
                            self.compositions.push(d.clone());
                        }
                    }
                }
                ecid
            } else {
                let stem = std::path::Path::new(&clip.path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&clip.name)
                    .to_string();
                let cid = format!("comp-{}", self.alloc_id());
                let lid = self.alloc_id();
                let doc = ImageDocument {
                    id: self.alloc_id(),
                    comp_id: cid.clone(),
                    name: stem.clone(),
                    canvas_width: clip.source_width.max(self.width).max(16),
                    canvas_height: clip.source_height.max(self.height).max(16),
                    background_rgba: [0, 0, 0, 0],
                    stack_mode: ImageStackMode::ExplicitStack,
                    timing: None,
                    layers: vec![ImageLayer {
                        id: lid,
                        name: stem,
                        content: ImageLayerContent::Media {
                            path: clip.path.clone(),
                        },
                        ..ImageLayer::default()
                    }],
                    master_fx: Vec::new(),
                    next_id: lid + 10,
                };
                self.compositions.push(doc.clone());
                if blank_image_doc {
                    self.image_doc = Some(doc);
                    self.image_doc_enabled = true;
                    self.active_comp_id = Some(cid.clone());
                }
                cid
            };
            clip.clip_kind = ClipKind::Composition;
            clip.source_comp_id = Some(cid.clone());
            return Some(cid);
        }

        // Video / animated GIF clip: keep `ClipKind::Media` so trim/audio/relink/stream stay intact,
        // and link a `PrimaryMedia`-backed `ImageDocument` so Image & Video edit the exact same stack!
        let existing_video_cid = self.tracks.iter().find_map(|tr| {
            tr.clips.iter().find_map(|c| {
                if !c.is_image && !c.path.is_empty() && paths_match(&c.path, &clip.path) {
                    c.source_comp_id
                        .as_ref()
                        .filter(|cid| self.compositions.iter().any(|d| &d.comp_id == *cid))
                        .cloned()
                } else {
                    None
                }
            })
        });

        let cid = if let Some(ecid) = existing_video_cid {
            ecid
        } else {
            let stem = std::path::Path::new(&clip.path)
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&clip.name)
                .to_string();
            let cid = format!("comp-{}", self.alloc_id());
            let lid = self.alloc_id();
            let fps_val = if clip.source_fps.is_finite() && clip.source_fps > 0.1 {
                clip.source_fps
            } else {
                self.fps.max(1.0)
            };
            let (fps_num, fps_den) = if (fps_val - fps_val.round()).abs() < 1e-3 {
                (fps_val.round().max(1.0) as u32, 1u32)
            } else {
                ((fps_val * 1000.0).round().max(1.0) as u32, 1000u32)
            };
            let doc = ImageDocument {
                id: self.alloc_id(),
                comp_id: cid.clone(),
                name: stem.clone(),
                canvas_width: clip.source_width.max(self.width).max(16),
                canvas_height: clip.source_height.max(self.height).max(16),
                background_rgba: [0, 0, 0, 0],
                stack_mode: ImageStackMode::ExplicitStack,
                timing: Some(CompositionTiming {
                    fps_num,
                    fps_den,
                    duration_frames: clip.source_frames.max(clip.out_frame).max(1),
                }),
                layers: vec![ImageLayer {
                    id: lid,
                    name: stem,
                    content: ImageLayerContent::PrimaryMedia,
                    ..ImageLayer::default()
                }],
                master_fx: Vec::new(),
                next_id: lid + 10,
            };
            self.compositions.push(doc.clone());
            if blank_image_doc {
                self.image_doc = Some(doc);
                self.image_doc_enabled = true;
                self.active_comp_id = Some(cid.clone());
            }
            cid
        };
        clip.source_comp_id = Some(cid.clone());
        Some(cid)
    }

    /// Resize the stage / canvas dimensions (`width × height`) across both Video Sequence and
    /// linked Image Compositions. When `keep_media_size == true`, every image/video layer and
    /// unlinked clip compensates its transform scale & offset so media keeps its exact native
    /// pixel dimensions instead of stretching to the new stage edges.
    pub fn resize_stage(
        &mut self,
        req_w: u32,
        req_h: u32,
        keep_media_size: bool,
        active_comp_id: Option<&str>,
    ) -> (u32, u32) {
        let nw = (req_w.clamp(64, 8192) / 2).max(32) * 2;
        let nh = (req_h.clamp(64, 8192) / 2).max(32) * 2;
        let old_w = self.width.max(1) as f32;
        let old_h = self.height.max(1) as f32;
        let new_w = nw as f32;
        let new_h = nh as f32;

        #[inline]
        fn fit_scale(cw: f32, ch: f32, sw: f32, sh: f32) -> f32 {
            (cw / sw.max(1.0)).min(ch / sh.max(1.0)).max(1e-4)
        }

        // Collect all composition IDs to resize: active comp + every comp linked to a timeline clip
        let mut target_cids: std::collections::HashSet<String> = std::collections::HashSet::new();
        if let Some(cid) = active_comp_id.filter(|s| !s.is_empty()) {
            target_cids.insert(cid.to_string());
        }
        if let Some(ref cid) = self.active_comp_id {
            if !cid.is_empty() {
                target_cids.insert(cid.clone());
            }
        }
        if let Some(ref doc) = self.image_doc {
            if !doc.comp_id.is_empty() {
                target_cids.insert(doc.comp_id.clone());
            }
        }
        for tr in &self.tracks {
            for cl in &tr.clips {
                if let Some(ref cid) = cl.source_comp_id {
                    if !cid.is_empty() {
                        target_cids.insert(cid.clone());
                    }
                }
            }
        }

        // Snapshot intrinsic dimensions before mutating compositions
        let clip_dims_by_comp: HashMap<String, (f32, f32)> = self
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .filter_map(|c| {
                c.source_comp_id.as_ref().and_then(|cid| {
                    if c.source_width > 0 && c.source_height > 0 {
                        Some((cid.clone(), (c.source_width as f32, c.source_height as f32)))
                    } else {
                        None
                    }
                })
            })
            .collect();
        let asset_dims_by_path: HashMap<String, (f32, f32)> = self
            .assets
            .iter()
            .filter(|a| a.width > 0 && a.height > 0)
            .map(|a| (a.path.clone(), (a.width as f32, a.height as f32)))
            .collect();
        let comp_dims_snapshot: HashMap<String, (f32, f32)> = self
            .compositions
            .iter()
            .map(|c| (c.comp_id.clone(), (c.canvas_width.max(1) as f32, c.canvas_height.max(1) as f32)))
            .collect();

        let resize_doc = |doc: &mut ImageDocument| {
            let cw0 = (if doc.canvas_width > 0 { doc.canvas_width } else { self.width.max(1) }) as f32;
            let ch0 = (if doc.canvas_height > 0 { doc.canvas_height } else { self.height.max(1) }) as f32;
            if keep_media_size && ((cw0 - new_w).abs() > 0.5 || (ch0 - new_h).abs() > 0.5) {
                for l in &mut doc.layers {
                    if l.parent_id.is_some() {
                        continue;
                    }
                    let intrinsic_dims: Option<(f32, f32)> = match &l.content {
                        ImageLayerContent::PrimaryMedia => {
                            clip_dims_by_comp.get(&doc.comp_id).copied().or(Some((cw0, ch0)))
                        }
                        ImageLayerContent::Media { path } | ImageLayerContent::Asset { path, .. } => {
                            asset_dims_by_path
                                .get(path)
                                .copied()
                                .or_else(|| {
                                    image::image_dimensions(path)
                                        .ok()
                                        .map(|(w, h)| (w as f32, h as f32))
                                })
                                .or(Some((cw0, ch0)))
                        }
                        ImageLayerContent::Composition { comp_id } => {
                            comp_dims_snapshot.get(comp_id).copied()
                        }
                        _ => None,
                    };
                    if let Some((sw, sh)) = intrinsic_dims {
                        let old_fit = fit_scale(cw0, ch0, sw, sh);
                        let new_fit = fit_scale(new_w, new_h, sw, sh);
                        let ratio = old_fit / new_fit;
                        l.transform.scale_x = (l.transform.scale_x * ratio).clamp(0.02, 32.0);
                        l.transform.scale_y = (l.transform.scale_y * ratio).clamp(0.02, 32.0);
                    }
                    l.transform.pos_x *= cw0 / new_w;
                    l.transform.pos_y *= ch0 / new_h;
                }
            }
            doc.canvas_width = nw;
            doc.canvas_height = nh;
        };

        let mut resized_cids: std::collections::HashSet<String> = std::collections::HashSet::new();
        for comp in &mut self.compositions {
            if target_cids.contains(&comp.comp_id) {
                resize_doc(comp);
                resized_cids.insert(comp.comp_id.clone());
            }
        }
        if let Some(ref mut doc) = self.image_doc {
            if let Some(canonical) = self.compositions.iter().find(|c| c.comp_id == doc.comp_id).cloned() {
                *doc = canonical;
            } else if target_cids.contains(&doc.comp_id) || doc.comp_id.is_empty() {
                resize_doc(doc);
                if !doc.comp_id.is_empty() {
                    resized_cids.insert(doc.comp_id.clone());
                }
            }
        }

        // For unlinked media clips (e.g. Original/Snapshot without a resized linked comp), preserve 1:1 size via clip.scale
        if keep_media_size && ((old_w - new_w).abs() > 0.5 || (old_h - new_h).abs() > 0.5) {
            for tr in &mut self.tracks {
                for cl in &mut tr.clips {
                    let handled_by_comp = cl
                        .source_comp_id
                        .as_deref()
                        .map(|cid| resized_cids.contains(cid))
                        .unwrap_or(false);
                    if handled_by_comp {
                        continue;
                    }
                    if cl.clip_kind == ClipKind::Media && cl.source_width > 0 && cl.source_height > 0 {
                        let sw = cl.source_width as f32;
                        let sh = cl.source_height as f32;
                        let old_fit = fit_scale(old_w, old_h, sw, sh);
                        let new_fit = fit_scale(new_w, new_h, sw, sh);
                        cl.scale = (cl.scale * (old_fit / new_fit)).clamp(0.02, 32.0);
                        cl.pos_x *= old_w / new_w;
                        cl.pos_y *= old_h / new_h;
                    } else if cl.clip_kind == ClipKind::Text {
                        cl.pos_x *= old_w / new_w;
                        cl.pos_y *= old_h / new_h;
                    }
                }
            }
        }

        self.width = nw;
        self.height = nh;
        self.lock_canvas = true;
        (nw, nh)
    }

    /// Register or reuse a shared Project Bin asset by canonical file identity (ST-05/ST-09).
    #[allow(clippy::too_many_arguments)]
    pub fn register_asset_path(
        &mut self,
        path: &str,
        kind: &str,
        width: u32,
        height: u32,
        fps: f64,
        duration_frames: u32,
        has_audio: bool,
    ) -> u64 {
        if path.is_empty() || path.starts_with('<') {
            return 0;
        }
        let canon = std::fs::canonicalize(path)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| path.to_string());
        if let Some(existing) = self.assets.iter_mut().find(|a| {
            let ac = std::fs::canonicalize(&a.path)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| a.path.clone());
            ac == canon
        }) {
            if width > 0 { existing.width = width; }
            if height > 0 { existing.height = height; }
            if duration_frames > 0 { existing.duration_frames = duration_frames; }
            existing.has_audio |= has_audio;
            existing.offline = false;
            return existing.id;
        }
        let id = self.alloc_id();
        let name = std::path::Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Asset")
            .to_string();
        self.assets.push(AssetRecord {
            id,
            name,
            path: path.to_string(),
            kind: kind.to_string(),
            width,
            height,
            fps,
            duration_frames,
            has_audio,
            tags: Vec::new(),
            proxy_path: None,
            offline: false,
        });
        id
    }

    /// Ensure the active Image workspace artwork exists as an editable shared `ImageComposition` (ST-09).
    pub fn ensure_primary_composition(
        &mut self,
        name: &str,
        width: u32,
        height: u32,
        primary_path: &str,
    ) -> String {
        if !primary_path.is_empty() && !primary_path.starts_with('<') {
            self.register_asset_path(primary_path, "image", width, height, self.fps, (self.fps.round() as u32).max(1) * 5, false);
        }
        // Sync active `image_doc` into `compositions` so both Image & Video edit the exact same composition!
        let comp_id = self
            .active_comp_id
            .clone()
            .or_else(|| self.image_doc.as_ref().map(|d| d.comp_id.clone()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "comp-main".to_string());

        let doc = if let Some(ref existing) = self.image_doc {
            let mut d = existing.clone();
            if d.comp_id.is_empty() { d.comp_id = comp_id.clone(); }
            if d.name.is_empty() { d.name = name.to_string(); }
            if d.canvas_width == 0 { d.canvas_width = width; }
            if d.canvas_height == 0 { d.canvas_height = height; }
            d
        } else {
            let lid = self.alloc_id();
            let content = if !primary_path.is_empty() && !primary_path.starts_with('<') {
                ImageLayerContent::Media { path: primary_path.to_string() }
            } else {
                ImageLayerContent::PrimaryMedia
            };
            ImageDocument {
                id: self.alloc_id(),
                comp_id: comp_id.clone(),
                name: name.to_string(),
                canvas_width: width,
                canvas_height: height,
                background_rgba: [0, 0, 0, 0],
                stack_mode: ImageStackMode::ExplicitStack,
                timing: None,
                layers: vec![ImageLayer {
                    id: lid,
                    name: name.to_string(),
                    effects: self.image_effect_layers.clone(),
                    content,
                    ..ImageLayer::default()
                }],
                master_fx: Vec::new(),
                next_id: lid + 10,
            }
        };

        self.image_doc = Some(doc.clone());
        self.image_doc_enabled = true;
        self.image_stack_mode = ImageStackMode::ExplicitStack;
        if let Some(slot) = self.compositions.iter_mut().find(|c| c.comp_id == comp_id) {
            *slot = doc;
        } else {
            self.compositions.push(doc);
        }
        self.active_comp_id = Some(comp_id.clone());
        comp_id
    }

    /// Add an image composition into a video sequence track using one of three explicit source modes (ST-09):
    /// - `"editable"` (default): `ClipKind::Composition` referencing the live shared `ImageDocument`.
    /// - `"original"`: `ClipKind::Media` referencing the raw source image path with no inherited FX.
    /// - `"snapshot"`: freezes the current rendered composition into a unique derived asset PNG file.
    #[allow(clippy::too_many_arguments)]
    pub fn add_composition_clip(
        &mut self,
        track_idx: usize,
        comp_id: &str,
        timeline_start: u32,
        duration_frames: u32,
        source_mode: &str,
        primary_path: &str,
        snapshot_path: Option<&str>,
    ) -> Result<u64, String> {
        while self.tracks.len() <= track_idx {
            self.add_video_track();
        }
        let comp = self
            .compositions
            .iter()
            .find(|c| c.comp_id == comp_id)
            .or_else(|| self.image_doc.as_ref().filter(|d| d.comp_id == comp_id))
            .cloned()
            .ok_or_else(|| format!("Composition '{comp_id}' not found"))?;

        let dur = duration_frames.max(1);
        let cw = comp.canvas_width.max(self.width).max(16);
        let ch = comp.canvas_height.max(self.height).max(16);
        if !self.has_clips() && !self.lock_canvas && comp.canvas_width > 0 && comp.canvas_height > 0 {
            self.width = (comp.canvas_width / 2).max(1) * 2;
            self.height = (comp.canvas_height / 2).max(1) * 2;
        }

        let clip_id = self.alloc_id();
        let clip = match source_mode {
            "original" => {
                if primary_path.is_empty() || primary_path.starts_with('<') {
                    return Err("Original image asset path unavailable for this composition".into());
                }
                VideoClip {
                    id: clip_id,
                    name: format!("{} (Original)", comp.name),
                    path: primary_path.to_string(),
                    is_image: true,
                    clip_kind: ClipKind::Media,
                    source_width: cw,
                    source_height: ch,
                    source_fps: self.fps,
                    source_frames: 10_000_000,
                    timeline_start,
                    in_frame: 0,
                    out_frame: dur,
                    ..VideoClip::default()
                }
            }
            "snapshot" => {
                let sp = snapshot_path
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "Snapshot mode requires a rendered snapshot path".to_string())?;
                self.register_asset_path(sp, "image", cw, ch, self.fps, dur, false);
                VideoClip {
                    id: clip_id,
                    name: format!("{} (Snapshot)", comp.name),
                    path: sp.to_string(),
                    is_image: true,
                    clip_kind: ClipKind::Media,
                    source_width: cw,
                    source_height: ch,
                    source_fps: self.fps,
                    source_frames: 10_000_000,
                    timeline_start,
                    in_frame: 0,
                    out_frame: dur,
                    ..VideoClip::default()
                }
            }
            _ => VideoClip {
                id: clip_id,
                name: comp.name.clone(),
                path: primary_path.to_string(),
                is_image: true,
                clip_kind: ClipKind::Composition,
                source_comp_id: Some(comp.comp_id.clone()),
                source_width: cw,
                source_height: ch,
                source_fps: comp.timing.as_ref().map(|t| t.fps()).unwrap_or(self.fps),
                source_frames: 10_000_000,
                timeline_start,
                in_frame: 0,
                out_frame: dur,
                ..VideoClip::default()
            },
        };

        self.tracks[track_idx].clips.push(clip);
        self.tracks[track_idx].clips.sort_by_key(|c| c.timeline_start);
        Ok(clip_id)
    }

    /// Branch a composition clip into a unique independent copy so edits do not affect sibling instances (ST-09).
    pub fn make_clip_composition_unique(
        &mut self,
        track_idx: usize,
        clip_id: u64,
    ) -> Result<String, String> {
        let old_cid = self
            .tracks
            .get(track_idx)
            .and_then(|t| t.clips.iter().find(|c| c.id == clip_id))
            .and_then(|c| c.source_comp_id.clone())
            .ok_or_else(|| "Selected clip is not a shared composition clip".to_string())?;

        let orig = self
            .compositions
            .iter()
            .find(|c| c.comp_id == old_cid)
            .or_else(|| self.image_doc.as_ref().filter(|d| d.comp_id == old_cid))
            .cloned()
            .ok_or_else(|| format!("Source composition '{old_cid}' not found"))?;

        let new_num = self.alloc_id();
        let new_cid = format!("comp-copy-{new_num}");
        let mut forked = orig;
        forked.id = new_num;
        forked.comp_id = new_cid.clone();
        forked.name = format!("{} (Copy)", forked.name);
        self.compositions.push(forked);

        if let Some(tr) = self.tracks.get_mut(track_idx) {
            if let Some(cl) = tr.clips.iter_mut().find(|c| c.id == clip_id) {
                cl.source_comp_id = Some(new_cid.clone());
                cl.name = format!("{} (Copy)", cl.name);
            }
        }
        Ok(new_cid)
    }

    /// Upgrade a still composition with a rational time domain (`Animate Artwork...`, ST-09/ST-18),
    /// optionally placing an editable composition clip onto V1 atomically.
    pub fn animate_composition(
        &mut self,
        comp_id: &str,
        fps_num: u32,
        fps_den: u32,
        duration_frames: u32,
        add_to_sequence: bool,
        primary_path: &str,
    ) -> Result<(String, Option<u64>), String> {
        let timing = CompositionTiming {
            fps_num: fps_num.max(1),
            fps_den: fps_den.max(1),
            duration_frames: duration_frames.max(2),
        };
        let mut found = false;
        for c in &mut self.compositions {
            if c.comp_id == comp_id {
                c.timing = Some(timing.clone());
                found = true;
            }
        }
        if let Some(ref mut d) = self.image_doc {
            if d.comp_id == comp_id || comp_id == "comp-main" {
                d.timing = Some(timing.clone());
                found = true;
            }
        }
        if !found {
            return Err(format!("Composition '{comp_id}' not found"));
        }
        self.fps = timing.fps();
        self.fps_rational = format!("{}/{}", timing.fps_num, timing.fps_den);
        self.work_in = Some(0);
        self.work_out = Some(timing.duration_frames);
        self.loop_work_area = true;

        let clip_id = if add_to_sequence {
            let cid = self.add_composition_clip(
                0,
                comp_id,
                0,
                timing.duration_frames,
                "editable",
                primary_path,
                None,
            )?;
            Some(cid)
        } else {
            None
        };
        Ok((comp_id.to_string(), clip_id))
    }

    /// AE-style Precompose: atomically move selected layers in `comp_id` into a new nested composition,
    /// replacing them with a single `ImageLayerContent::Composition` layer at their lowest visual index (ST-19)!
    pub fn precompose_layers(
        &mut self,
        comp_id: &str,
        layer_ids: &[u64],
        new_name: &str,
    ) -> Result<String, String> {
        if layer_ids.is_empty() {
            return Err("Select at least one layer to precompose".into());
        }
        let id_set: std::collections::HashSet<u64> = layer_ids.iter().copied().collect();
        let target_doc = self
            .compositions
            .iter()
            .find(|c| c.comp_id == comp_id)
            .or_else(|| self.image_doc.as_ref().filter(|d| d.comp_id == comp_id))
            .cloned()
            .ok_or_else(|| format!("Composition '{comp_id}' not found"))?;

        let mut moved = Vec::new();
        let mut remaining = Vec::new();
        let mut insert_pos: Option<usize> = None;
        for l in target_doc.layers.into_iter() {
            if id_set.contains(&l.id) {
                if insert_pos.is_none() {
                    insert_pos = Some(remaining.len());
                }
                moved.push(l);
            } else {
                remaining.push(l);
            }
        }
        if moved.is_empty() {
            return Err("No matching layers found to precompose".into());
        }

        let new_num = self.alloc_id();
        let new_cid = format!("comp-pre-{new_num}");
        let new_comp = ImageDocument {
            id: new_num,
            comp_id: new_cid.clone(),
            name: new_name.to_string(),
            canvas_width: target_doc.canvas_width,
            canvas_height: target_doc.canvas_height,
            background_rgba: [0, 0, 0, 0],
            stack_mode: ImageStackMode::ExplicitStack,
            timing: target_doc.timing.clone(),
            layers: moved,
            master_fx: Vec::new(),
            next_id: new_num + 100,
        };
        let placeholder_layer = ImageLayer {
            id: self.alloc_id(),
            name: new_name.to_string(),
            content: ImageLayerContent::Composition { comp_id: new_cid.clone() },
            ..ImageLayer::default()
        };
        remaining.insert(insert_pos.unwrap_or(0), placeholder_layer);

        let mut updated_parent = ImageDocument {
            layers: remaining,
            ..target_doc
        };
        updated_parent.next_id = updated_parent.next_id.max(self.next_id);

        self.compositions.push(new_comp);
        if let Some(slot) = self.compositions.iter_mut().find(|c| c.comp_id == comp_id) {
            *slot = updated_parent.clone();
        }
        if let Some(ref mut d) = self.image_doc {
            if d.comp_id == comp_id {
                *d = updated_parent;
            }
        }
        Ok(new_cid)
    }

    /// Shotcut-style Split at Playhead: delegates to authoritative `nle_edit::split_video_clip`
    /// so rational mixed-FPS mapping, clip keyframes, and linked A/V sync groups stay atomic (QA-028).
    pub fn split_clip_at(&mut self, track_idx: usize, clip_id: u64, playhead: u32) -> Option<u64> {
        let track_id = self.tracks.get(track_idx)?.id;
        let res = crate::nle_edit::split_video_clip(self, track_id, clip_id, playhead);
        if res.ok {
            res.created_ids.first().copied()
        } else {
            None
        }
    }

    /// Delete (lift or ripple-delete) a clip from a track, atomically updating linked audio (QA-028).
    pub fn delete_clip(&mut self, track_idx: usize, clip_id: u64, ripple: bool) -> bool {
        let Some(track_id) = self.tracks.get(track_idx).map(|t| t.id) else {
            return false;
        };
        let res = if ripple {
            crate::nle_edit::ripple_delete_clip(self, track_id, clip_id)
        } else {
            crate::nle_edit::delete_clip_lift(self, track_id, clip_id)
        };
        res.ok
    }
}

// ---------------------------------------------------------------------------
// Fast Blend & Multi-Layer Compositing
// ---------------------------------------------------------------------------

#[inline]
fn blend_channel(dst: f32, src: f32, mode: BlendMode) -> f32 {
    match mode {
        BlendMode::Normal => src,
        BlendMode::Screen => 1.0 - (1.0 - dst) * (1.0 - src),
        BlendMode::Add => (dst + src).min(1.0),
        BlendMode::Multiply => dst * src,
        BlendMode::Overlay => {
            if dst < 0.5 {
                2.0 * dst * src
            } else {
                1.0 - 2.0 * (1.0 - dst) * (1.0 - src)
            }
        }
        BlendMode::Lighten => dst.max(src),
        BlendMode::Darken => dst.min(src),
        BlendMode::Difference => (dst - src).abs(),
        BlendMode::Subtract => (dst - src).max(0.0),
        BlendMode::SoftLight => {
            if src <= 0.5 {
                dst - (1.0 - 2.0 * src) * dst * (1.0 - dst)
            } else {
                let d = if dst <= 0.25 {
                    ((16.0 * dst - 12.0) * dst + 4.0) * dst
                } else {
                    dst.sqrt()
                };
                dst + (2.0 * src - 1.0) * (d - dst)
            }
        }
        BlendMode::HardLight => {
            if src < 0.5 {
                2.0 * dst * src
            } else {
                1.0 - 2.0 * (1.0 - dst) * (1.0 - src)
            }
        }
        BlendMode::ColorDodge => {
            if dst <= 0.0 {
                0.0
            } else if src >= 0.9999 {
                1.0
            } else {
                (dst / (1.0 - src)).min(1.0)
            }
        }
        BlendMode::ColorBurn => {
            if dst >= 1.0 {
                1.0
            } else if src <= 0.0001 {
                0.0
            } else {
                1.0 - ((1.0 - dst) / src).min(1.0)
            }
        }
    }
}

pub fn blend_buffers(dst: &mut [u8], src: &[u8], opacity: f32, mode: BlendMode) {
    blend_buffers_masked(dst, src, opacity, mode, None);
}

pub fn blend_buffers_masked(
    dst: &mut [u8],
    src: &[u8],
    opacity: f32,
    mode: BlendMode,
    mask: Option<&[f32]>,
) {
    let op = opacity.clamp(0.0, 1.0);
    if op <= 0.0 || dst.len() != src.len() {
        return;
    }
    if op >= 0.9999 && mode == BlendMode::Normal && mask.is_none() {
        dst.copy_from_slice(src);
        return;
    }
    dst.par_chunks_exact_mut(4)
        .zip(src.par_chunks_exact(4))
        .enumerate()
        .for_each(|(i, (d, s))| {
            let m = mask.map(|mp| mp[i]).unwrap_or(1.0);
            let sa = (s[3] as f32 / 255.0) * op * m;
            if sa <= 1e-4 {
                return;
            }
            for ch in 0..3 {
                let df = d[ch] as f32 / 255.0;
                let sf = s[ch] as f32 / 255.0;
                let bf = blend_channel(df, sf, mode);
                let out = df * (1.0 - sa) + bf * sa;
                d[ch] = (out.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
            d[3] = ((d[3] as f32 + (255.0 - d[3] as f32) * sa).round().clamp(0.0, 255.0)) as u8;
        });
}

/// Composite a single VideoClip (with crop, scale, pos_x/y, fade-in/out, opacity, blend mode)
/// onto the master NLE RGBA canvas.
pub fn composite_clip(
    canvas: &mut [u8],
    cw: u32,
    ch: u32,
    src_rgba: &[u8],
    sw: u32,
    sh: u32,
    clip: &VideoClip,
    rel_frame: u32,
    clip_dur: u32,
    track: &VideoTrack,
) {
    // 1. Apply clip crop
    let edit_crop = VideoEditSettings {
        crop_left: clip.crop_left,
        crop_right: clip.crop_right,
        crop_top: clip.crop_top,
        crop_bottom: clip.crop_bottom,
        ..VideoEditSettings::default()
    };
    let (cropped, crw, crh) = apply_crop(src_rgba, sw, sh, &edit_crop);

    // 2. Compute effective opacity with clip fade-in/out & track opacity
    let mut fade = 1.0f32;
    if clip.fade_in > 0 && rel_frame < clip.fade_in {
        fade = fade.min(rel_frame as f32 / clip.fade_in as f32);
    }
    if clip.fade_out > 0 && clip_dur > 0 {
        let rem = clip_dur.saturating_sub(1).saturating_sub(rel_frame);
        if rem < clip.fade_out {
            fade = fade.min(rem as f32 / clip.fade_out as f32);
        }
    }
    let eff_op = (clip.opacity * track.opacity * fade).clamp(0.0, 1.0);
    if eff_op <= 0.001 {
        return;
    }

    let mode = if clip.blend_mode != BlendMode::Normal {
        clip.blend_mode
    } else {
        track.blend_mode
    };

    // Fit cropped clip cleanly into canvas preserving aspect ratio, then apply scale & pan
    let fit_s = (cw as f32 / crw.max(1) as f32).min(ch as f32 / crh.max(1) as f32);
    let draw_scale = (fit_s * clip.scale.clamp(0.05, 8.0)).max(0.01);
    let draw_w = crw as f32 * draw_scale;
    let draw_h = crh as f32 * draw_scale;
    let ox = (cw as f32 - draw_w) * 0.5 + clip.pos_x * cw as f32;
    let oy = (ch as f32 - draw_h) * 0.5 + clip.pos_y * ch as f32;
    let inv_scale = 1.0 / draw_scale;
    let row_bytes = (cw as usize) * 4;

    canvas
        .par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let sy_f = (y as f32 - oy) * inv_scale;
            if sy_f < 0.0 || sy_f >= crh as f32 {
                return;
            }
            let sy = (sy_f as u32).min(crh - 1) as usize;
            let src_row_off = sy * (crw as usize) * 4;
            for x in 0..cw as usize {
                let sx_f = (x as f32 - ox) * inv_scale;
                if sx_f < 0.0 || sx_f >= crw as f32 {
                    continue;
                }
                let sx = (sx_f as u32).min(crw - 1) as usize;
                let so = src_row_off + sx * 4;
                let sa = (cropped[so + 3] as f32 / 255.0) * eff_op;
                if sa <= 0.001 {
                    continue;
                }
                let doff = x * 4;
                for ch_i in 0..3 {
                    let df = dst_row[doff + ch_i] as f32 / 255.0;
                    let sf = cropped[so + ch_i] as f32 / 255.0;
                    let bf = blend_channel(df, sf, mode);
                    let out = df * (1.0 - sa) + bf * sa;
                    dst_row[doff + ch_i] = (out.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
                dst_row[doff + 3] = 255;
            }
        });
}

/// Collect non-fatal engine warnings (missing CustomPattern asset, double bloom, RGB Spectral cost).
pub fn collect_stack_warnings(
    layers: &[EffectLayer],
    active_cfg: &RenderConfig,
    has_custom_pattern: bool,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if active_cfg.dither.algorithm == Algorithm::CustomPattern && !has_custom_pattern {
        warnings.push("CustomPattern active with no pattern image loaded (falling back to Blue Noise 64x64)".into());
    }
    if active_cfg.dither.algorithm == Algorithm::SpectralPhosphor {
        if let Some(ref s) = active_cfg.dither.spectral {
            if s.mode == SpectralMode::RgbSpectral {
                warnings.push("RGB Spectral evaluates 3 independent phase fields (higher CPU cost)".into());
            }
        }
    }
    let mut saw_internal_glow = false;
    for l in layers {
        if !l.enabled || l.opacity <= 0.001 {
            continue;
        }
        match l.kind {
            EffectKind::Dither => {
                let cfg = l.dither_config.as_ref().unwrap_or(active_cfg);
                if cfg.dither.algorithm == Algorithm::CustomPattern && !has_custom_pattern {
                    warnings.push(format!("Layer '{}': CustomPattern has no tile image loaded", l.name));
                }
                if cfg.dither.algorithm == Algorithm::SpectralPhosphor
                    && cfg.dither.spectral.as_ref().map(|s| s.glow.enabled && s.glow.strength > 0.05).unwrap_or(true)
                {
                    saw_internal_glow = true;
                }
            }
            EffectKind::SpectralPhosphor => {
                let glow_on = l.params.get("glow_enabled").copied().unwrap_or(1.0) >= 0.5
                    && l.params.get("glow_strength").copied().unwrap_or(1.2) > 0.05;
                if glow_on {
                    saw_internal_glow = true;
                }
                if l.string_params.get("mode").map(|s| s.as_str()) == Some("rgb_spectral") {
                    warnings.push(format!("Layer '{}': RGB Spectral uses 3 phase fields", l.name));
                }
            }
            EffectKind::Bloom => {
                if saw_internal_glow {
                    warnings.push(format!(
                        "Double bloom: '{}' follows Spectral Phosphor internal glow (disable one if unintended)",
                        l.name
                    ));
                }
            }
            _ => {}
        }
    }
    warnings
}

/// Legacy wrapper preserving exact call signature for existing tests & callers.
pub fn apply_effect_layers(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    frame_idx: u32,
    is_video: bool,
    base_cfg: &RenderConfig,
    layers: &[EffectLayer],
    custom_pattern: Option<&CustomThresholdPattern>,
    _temporal: Option<&mut TemporalHistory>,
) -> Vec<u8> {
    let ctx = RenderContext::for_frame(frame_idx, 30.0, w, h);
    apply_effect_layers_v2(src_rgba, w, h, &ctx, is_video, base_cfg, layers, custom_pattern, None)
}

/// Evaluate the full ordered **Effect Layers Stack** with shared RenderContext, per-layer
/// isolated `LayerHistoryStore`, per-layer `LayerMask`, and optional `ProceduralDriver`s!
pub fn apply_effect_layers_v2(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    ctx: &RenderContext,
    is_video: bool,
    base_cfg: &RenderConfig,
    layers: &[EffectLayer],
    custom_pattern: Option<&CustomThresholdPattern>,
    history: Option<&mut LayerHistoryStore>,
) -> Vec<u8> {
    apply_effect_layers_v2_driven(
        src_rgba,
        w,
        h,
        ctx,
        is_video,
        base_cfg,
        layers,
        custom_pattern,
        history,
        &[],
        42,
        None,
        &[],
    )
}

struct EvalEffectStage<'a> {
    layer: std::borrow::Cow<'a, EffectLayer>,
    op: f32,
    eval_nums: HashMap<String, f32>,
}

#[allow(clippy::too_many_arguments)]
fn apply_single_effect_layer_cpu(
    buf: &mut Vec<u8>,
    w: u32,
    h: u32,
    ctx: &RenderContext,
    is_video: bool,
    eval_base: &RenderConfig,
    layer: &EffectLayer,
    op: f32,
    eval_nums: &HashMap<String, f32>,
    custom_pattern: Option<&CustomThresholdPattern>,
    history: &mut Option<&mut LayerHistoryStore>,
    field_sources: Option<&crate::signal::FieldSourceMap<'_>>,
    audio_frame: Option<AudioAnalysisFrame>,
    marker_times_sec: &[f64],
) {
    let frame_idx = ctx.frame_idx;
    let strs = &layer.string_params;

    let processed: Vec<u8> = match layer.kind {
        EffectKind::Dither => {
            let layer_cfg = match layer.dither_config {
                Some(ref lc) => evaluate_config_at_frame(lc, frame_idx),
                None => eval_base.clone(),
            };
            let mut d_cfg = layer_cfg.dither.clone();
            // QA-023: read from `eval_nums` so ProceduralDrivers & keyframes both apply!
            d_cfg.spread *= eval_nums.get("spread_mul").copied().unwrap_or(1.0);
            d_cfg.threshold_bias += eval_nums.get("bias_add").copied().unwrap_or(0.0);
            let pal = CompiledPalette::from_settings(&layer_cfg.palette, d_cfg.color_space);
            let lstate = history.as_deref_mut().map(|h| h.get_or_create(layer.id));
            let has_fields = layer.has_active_field_bindings();
            let dith = if is_adjust_identity(&layer_cfg.adjust) {
                if has_fields {
                    crate::dither::apply_dithering_with_fields(
                        buf, w, h, &d_cfg, &pal, ctx, custom_pattern, lstate,
                        &layer.field_bindings, field_sources,
                    )
                } else {
                    apply_dithering_with_ctx(buf, w, h, &d_cfg, &pal, ctx, custom_pattern, lstate)
                }
            } else {
                let (pre_rgba, pw, ph) = preprocess_image_only(buf, w, h, &layer_cfg.adjust);
                let mut pctx = *ctx;
                pctx.output_width = pw;
                pctx.output_height = ph;
                let d_out = if has_fields {
                    crate::dither::apply_dithering_with_fields(
                        &pre_rgba, pw, ph, &d_cfg, &pal, &pctx, custom_pattern, lstate,
                        &layer.field_bindings, field_sources,
                    )
                } else {
                    apply_dithering_with_ctx(&pre_rgba, pw, ph, &d_cfg, &pal, &pctx, custom_pattern, lstate)
                };
                if pw != w || ph != h {
                    upscale_nearest(&d_out, pw, ph, w, h)
                } else {
                    d_out
                }
            };
            // QA-011: honor embedded post-effects on single-stage migrated Dither presets!
            if layer_cfg.effects.is_identity() {
                dith
            } else {
                apply_post_effects(
                    &dith,
                    buf,
                    w,
                    h,
                    layer_cfg.adjust.pixel_scale.max(1),
                    &layer_cfg.effects,
                    frame_idx,
                )
            }
        }
        EffectKind::SpectralPhosphor => {
            let mut spec = layer.spectral_config.clone().unwrap_or_else(SpectralSettings::preset_floral_spectral);
            if !layer.gradient.is_empty() {
                spec.gradient = layer.gradient.clone();
            }
            spec.apply_layer_overrides(eval_nums, strs);
            render_spectral(buf, w, h, &spec, ctx)
        }
        EffectKind::ColorGrade => fx_color_grade_v2(buf, eval_nums),
        EffectKind::Pixelate => fx_pixelate_v2(buf, w, h, eval_nums, strs),
        EffectKind::CrtScanlines => fx_crt_v2(buf, w, h, eval_nums, strs, ctx),
        EffectKind::ChromaticAberration => fx_chromatic_v2(buf, w, h, eval_nums, strs),
        EffectKind::GlitchSlice => fx_glitch_slice_v2(buf, w, h, eval_nums, strs, ctx),
        EffectKind::VhsWarp => fx_vhs_warp_v2(buf, w, h, eval_nums, strs, ctx),
        EffectKind::VhsOverlay => crate::vhs_overlay::fx_vhs_overlay_v2(buf, w, h, eval_nums, strs, ctx),
        EffectKind::ScreenShake => crate::screen_shake::fx_screen_shake_v2(buf, w, h, eval_nums, strs, ctx),
        EffectKind::Blackwall => crate::blackwall::fx_blackwall_v2(buf, w, h, eval_nums, strs, ctx),
        EffectKind::SobelEdge => fx_sobel_edge_v2(buf, w, h, eval_nums, strs),
        EffectKind::Blur => fx_blur_v2(buf, w, h, eval_nums, strs),
        EffectKind::Sharpen => fx_sharpen_v2(buf, w, h, eval_nums),
        EffectKind::Vignette => fx_vignette_v2(buf, w, h, eval_nums),
        EffectKind::FilmGrain => fx_film_grain_v2(buf, w, h, eval_nums, strs, ctx),
        EffectKind::DuotoneMap => fx_duotone_gradient_v2(buf, w, h, layer.color_a, layer.color_b, &layer.gradient, eval_nums, strs),
        EffectKind::Transform => fx_transform_v2(buf, w, h, eval_nums, strs),
        EffectKind::Bloom => {
            if crate::glare::bloom_uses_glare_v3(eval_nums, strs) {
                let lstate = history.as_deref_mut().map(|h| h.get_or_create(layer.id));
                crate::glare::fx_glare_v3(
                    buf,
                    w,
                    h,
                    eval_nums,
                    strs,
                    &layer.field_bindings,
                    field_sources,
                    ctx,
                    lstate,
                )
            } else {
                let mut out = fx_bloom_v2(buf, w, h, eval_nums, strs, ctx);
                if let Some((bf, bb)) = crate::signal::resolve_param_field(
                    &layer.field_bindings,
                    "intensity",
                    buf,
                    w,
                    h,
                    field_sources,
                )
                .or_else(|| {
                    crate::signal::resolve_param_field(
                        &layer.field_bindings,
                        "strength",
                        buf,
                        w,
                        h,
                        field_sources,
                    )
                }) {
                    let base_int = eval_nums.get("intensity").copied().unwrap_or(1.2).max(1e-4);
                    let wi = w as usize;
                    let row_bytes = wi * 4;
                    out.par_chunks_exact_mut(row_bytes).enumerate().for_each(|(y, row)| {
                        let srow = &buf[y * row_bytes..(y + 1) * row_bytes];
                        for x in 0..wi {
                            let raw = bf.sample_aligned(x as u32, y as u32, w, h, bb.address);
                            let eff = crate::signal::evaluate_field_binding(base_int, raw, bb).max(0.0);
                            let ratio = (eff / base_int).clamp(0.0, 4.0);
                            let o = x * 4;
                            for c in 0..3 {
                                let base_c = srow[o + c] as f32;
                                let delta = row[o + c] as f32 - base_c;
                                row[o + c] = (base_c + delta * ratio + 0.5).clamp(0.0, 255.0) as u8;
                            }
                        }
                    });
                }
                out
            }
        }
        // Legacy ModulationWave v1 preserved bit-identically; v2 unlocks decoupled angle/waveform/mod_mode (CC-18).
        EffectKind::ModulationWave => {
            let use_v2 = layer.renderer_version >= 2
                || eval_nums.contains_key("angle_deg")
                || strs.contains_key("waveform")
                || strs.contains_key("mod_mode");
            if use_v2 {
                crate::signal_fx_v2::fx_modulation_wave_v2(
                    buf,
                    w,
                    h,
                    ctx,
                    eval_nums,
                    strs,
                    &layer.field_bindings,
                    field_sources,
                )
            } else {
                let pt = eval_nums.get("phase_turns").copied();
                let has_phase_anim = layer
                    .animated_channels
                    .iter()
                    .any(|c| c.enabled && (c.path == "phase_turns" || c.path == "params.phase_turns"));
                let phase_opt = match pt {
                    Some(v) if has_phase_anim || v.abs() > 1e-7 => Some(v),
                    _ => None,
                };
                crate::signal_fx::fx_modulation_wave_ex(
                    buf,
                    w,
                    h,
                    eval_nums.get("frequency").copied().unwrap_or(0.45),
                    eval_nums.get("amplitude").copied().unwrap_or(9.0),
                    eval_nums.get("threshold").copied().unwrap_or(0.50),
                    eval_nums.get("warp").copied().unwrap_or(0.0),
                    frame_idx,
                    phase_opt,
                    None,
                )
            }
        }
        EffectKind::RuttEtra => fx_rutt_etra_v2(buf, w, h, eval_nums, strs, &layer.gradient, ctx),
        EffectKind::ChromaDelay => fx_chroma_delay_v2(buf, w, h, eval_nums, strs),
        EffectKind::FmAmWave => fx_fm_am_wave_v2(buf, w, h, eval_nums, strs, &layer.gradient, None, ctx),
        EffectKind::Engraving => fx_line_engraving_v2(buf, w, h, eval_nums, &layer.gradient, None),
        EffectKind::VoronoiStipple => fx_voronoi_stipple_v2(buf, w, h, eval_nums, strs, None),
        EffectKind::PixelSort => fx_pixel_sort_v2(buf, w, h, eval_nums, strs),
        EffectKind::JpegDct => fx_jpeg_dct_v2(buf, w, h, eval_nums, strs),
        EffectKind::BitPlaneXor => fx_bitplane_xor_v2(buf, w, h, eval_nums, strs, ctx),
        EffectKind::ReactionDiffusion => {
            let lstate = history.as_deref_mut().map(|h| h.get_or_create(layer.id));
            fx_reaction_diffusion_v2(buf, w, h, eval_nums, strs, &layer.gradient, None, ctx, lstate)
        }
        EffectKind::Datamosh => {
            let lstate = history.as_deref_mut().map(|h| h.get_or_create(layer.id));
            fx_datamosh_v2(buf, w, h, eval_nums, strs, ctx, lstate)
        }
        EffectKind::SlitScan => {
            let lstate = history.as_deref_mut().map(|h| h.get_or_create(layer.id));
            fx_slit_scan_v2(buf, w, h, eval_nums, strs, ctx, lstate)
        }
        EffectKind::VideoFeedback => {
            let lstate = history.as_deref_mut().map(|h| h.get_or_create(layer.id));
            fx_video_feedback_v2(buf, w, h, eval_nums, strs, ctx, lstate)
        }
        EffectKind::RgbTimeSplit => {
            let lstate = history.as_deref_mut().map(|h| h.get_or_create(layer.id));
            fx_rgb_time_split_v2(buf, w, h, eval_nums, ctx, lstate)
        }
        EffectKind::FrameHold => {
            let lstate = history.as_deref_mut().map(|h| h.get_or_create(layer.id));
            fx_frame_hold_v2(buf, w, h, eval_nums, strs, ctx, lstate)
        }
        EffectKind::SignalOscillator => crate::signal::fx_signal_oscillator(
            buf,
            w,
            h,
            eval_nums,
            strs,
            &layer.field_bindings,
            field_sources,
            ctx,
        ),
        EffectKind::Wavefolder => crate::signal::fx_wavefolder(
            buf,
            w,
            h,
            eval_nums,
            strs,
            &layer.field_bindings,
            field_sources,
        ),
        EffectKind::SignalColorEncoder => crate::signal::fx_signal_color_encoder(
            buf,
            w,
            h,
            eval_nums,
            strs,
            &layer.field_bindings,
            field_sources,
        ),
        EffectKind::SignalMixer => crate::signal::fx_signal_mixer(
            buf,
            w,
            h,
            eval_nums,
            strs,
            &layer.field_bindings,
            field_sources,
        ),
        EffectKind::AnalogFilter => crate::analog::fx_analog_filter(
            buf,
            w,
            h,
            eval_nums,
            strs,
            &layer.field_bindings,
            field_sources,
        ),
        EffectKind::AnalogCircuitBend => crate::analog::fx_analog_circuit_bend(
            buf,
            w,
            h,
            eval_nums,
            strs,
            &layer.field_bindings,
            field_sources,
            ctx,
        ),
        EffectKind::CompositeVideo => crate::analog::fx_composite_video(buf, w, h, eval_nums, strs, ctx),
        EffectKind::GeometricWarp => crate::analog::fx_geometric_warp(
            buf,
            w,
            h,
            eval_nums,
            strs,
            &layer.field_bindings,
            field_sources,
        ),
        EffectKind::SignalKeyer => crate::analog::fx_signal_keyer(buf, w, h, eval_nums, strs),
        EffectKind::FlowEngraving => crate::artistic::fx_flow_engraving(buf, w, h, eval_nums, strs),
        EffectKind::TopographicContours => crate::artistic::fx_topographic_contours(buf, w, h, eval_nums, strs),
        EffectKind::ArtisticMosaic => crate::artistic::fx_artistic_mosaic(buf, w, h, eval_nums, strs),
        EffectKind::RisographPrint => crate::artistic::fx_risograph_print(buf, w, h, eval_nums, strs),
        EffectKind::ColorLab => crate::artistic::fx_color_lab(buf, w, h, eval_nums, strs),
        EffectKind::TemporalEcho => {
            let lstate = history.as_deref_mut().map(|h| h.get_or_create(layer.id));
            crate::temporal::fx_temporal_echo(buf, w, h, eval_nums, strs, ctx, lstate)
        }
        EffectKind::TimeDisplacement => {
            let lstate = history.as_deref_mut().map(|h| h.get_or_create(layer.id));
            crate::temporal::fx_time_displacement(
                buf,
                w,
                h,
                eval_nums,
                strs,
                &layer.field_bindings,
                field_sources,
                ctx,
                lstate,
            )
        }
        EffectKind::OpticalFlowFx => {
            let lstate = history.as_deref_mut().map(|h| h.get_or_create(layer.id));
            crate::temporal::fx_optical_flow(buf, w, h, eval_nums, strs, ctx, lstate)
        }
        EffectKind::FrequencyProcessor => crate::dsp::fx_frequency_processor(buf, w, h, eval_nums, strs, ctx),
        EffectKind::BitPlaneProcessor => crate::dsp::fx_bit_plane_processor(
            buf,
            w,
            h,
            eval_nums,
            strs,
            &layer.field_bindings,
            field_sources,
        ),
        EffectKind::CustomKernel => crate::dsp::fx_custom_kernel(buf, w, h, eval_nums, strs),
        EffectKind::TransferFunction => crate::dsp::fx_transfer_function(buf, w, h, eval_nums, strs),
        EffectKind::WaveletProcessor => crate::dsp::fx_wavelet_processor(buf, w, h, eval_nums, strs),
        EffectKind::MorphologyLab => crate::dsp::fx_morphology_lab(buf, w, h, eval_nums, strs),
        EffectKind::HistogramLab => crate::dsp::fx_histogram_lab(buf, w, h, eval_nums, strs),
        EffectKind::DctDpcmLab => crate::dsp::fx_dct_dpcm_lab(buf, w, h, eval_nums, strs),
        EffectKind::MathExpression => crate::dsp::fx_math_expression(
            buf,
            w,
            h,
            eval_nums,
            strs,
            &layer.field_bindings,
            field_sources,
            ctx,
        ),
        EffectKind::LissajousBeam => crate::modular::fx_lissajous_beam(buf, w, h, eval_nums, strs, ctx),
        EffectKind::SignalCompare => crate::modular::fx_signal_compare(
            buf,
            w,
            h,
            eval_nums,
            strs,
            &layer.field_bindings,
            field_sources,
        ),
        EffectKind::SpatialSwitch => crate::modular::fx_spatial_switch(
            buf,
            w,
            h,
            eval_nums,
            strs,
            &layer.field_bindings,
            field_sources,
            ctx,
        ),
        EffectKind::VirtualRescan => crate::modular::fx_virtual_rescan(buf, w, h, eval_nums, strs),
        EffectKind::RecursiveSilhouettes => crate::modular::fx_recursive_silhouettes(buf, w, h, eval_nums),
        EffectKind::AdvancedGlitch => {
            let mut group = layer.glitch_group.clone().unwrap_or_default();
            let had_group = layer.glitch_group.is_some();
            let is_param_overridden = |k: &str| -> bool {
                !had_group
                    || layer.keyframes.iter().any(|kf| kf.param == k)
                    || eval_nums.get(k) != layer.params.get(k)
            };
            if let Some(&mm) = eval_nums.get("master_mix") {
                if mm.is_finite() && is_param_overridden("master_mix") {
                    group.master_mix = mm.clamp(0.0, 1.0);
                }
            }
            if let Some(&sd) = eval_nums.get("seed") {
                if sd.is_finite() && is_param_overridden("seed") {
                    group.seed = sd.round().max(0.0) as u32;
                }
            }
            for (k, &v) in eval_nums {
                if !v.is_finite() || !is_param_overridden(k) {
                    continue;
                }
                if let Some(mid) = k.strip_prefix("macro.").or_else(|| k.strip_prefix("macro_")) {
                    if let Some(m) = group.macros.iter_mut().find(|x| x.id == mid) {
                        m.value = v.clamp(0.0, 1.0);
                    }
                } else if let Some(rest) = k.strip_prefix("mod.") {
                    if let Some((mod_id, param_id)) = rest.split_once('.') {
                        if let Some(m) = group.modules.iter_mut().find(|m| m.id == mod_id) {
                            if param_id == "seed_offset" {
                                m.seed_offset = v.round().max(0.0) as u32;
                            } else {
                                m.params.insert(param_id.to_string(), v);
                            }
                        }
                    }
                } else if let Some(rest) = k.strip_prefix("evt.") {
                    if let Some((track_id, field)) = rest.split_once('.') {
                        if field == "peak" {
                            if let Some(tr) = group.event_tracks.iter_mut().find(|t| t.id == track_id) {
                                tr.default_peak = v.clamp(0.0, 10.0);
                            }
                        }
                    }
                }
            }

            // Wire effect-level Spatial Field Bindings (`fx.field_bindings`) into `group.group_mask`
            if group.group_mask.is_none() {
                if let Some(fb) = layer.field_bindings.iter().find(|b| {
                    b.enabled
                        && b.strength.abs() > 1e-6
                        && matches!(
                            b.param_id.as_str(),
                            "mask" | "coverage" | "amount" | "emission_mask"
                        )
                }) {
                    group.group_mask = Some(fb.clone());
                }
            }

            let marker_frames: Vec<i64> = marker_times_sec
                .iter()
                .filter(|t| t.is_finite())
                .map(|&t| (t * ctx.fps.max(1.0)).round() as i64)
                .collect();
            let audio_timeline_vec: Option<Vec<AudioAnalysisFrame>> = audio_frame.and_then(|af| {
                let needs_audio = group
                    .event_tracks
                    .iter()
                    .any(|t| t.enabled && t.mode == crate::glitch::TriggerMode::AudioTransient);
                if !needs_audio {
                    return None;
                }
                let idx = (ctx.frame_idx as usize).min(18_000);
                let mut v = vec![AudioAnalysisFrame::default(); idx + 1];
                v[idx] = af;
                Some(v)
            });
            let needs_temporal = group
                .modules
                .iter()
                .any(|m| m.enabled && (m.kind.is_stateful() || m.kind.uses_history()));
            let lstate = if needs_temporal {
                history.as_deref_mut().map(|h| h.get_or_create(layer.id))
            } else {
                None
            };
            let mut gctx = crate::glitch::GlitchExecContext {
                project_frame: ctx.sequence_frame.round() as i64,
                composition_frame: ctx.comp_local_frame.unwrap_or(ctx.sequence_frame).round() as i64,
                clip_frame: ctx.clip_local_frame.unwrap_or(ctx.sequence_frame).round() as i64,
                source_frame: ctx.source_frame.unwrap_or(ctx.frame_idx as f64).round() as i64,
                fps: ctx.fps,
                is_video,
                is_export: false,
                // CPU-buffer NLE compositor executes directly in L3 cache via Rayon without
                // paying per-module PCIe f32 staging uploads/readbacks (~5x-20x faster & 0 VRAM pool).
                // Explicit `prefer_gpu = true` callers (e.g. GPU compute pipeline / GLT-080) still run on Vulkan.
                prefer_gpu: false,
                marker_frames: &marker_frames,
                audio_timeline: audio_timeline_vec.as_deref(),
                field_sources,
                temporal_state: lstate,
                ..crate::glitch::GlitchExecContext::default()
            };
            let (out, _diag) = crate::glitch::execute_glitch_group_u8(buf, w, h, &group, &mut gctx);
            out
        }
        EffectKind::ElectronicMaterial => {
            use std::sync::Mutex;
            static EM_FB_MAP: Mutex<Option<HashMap<u64, crate::electronic_material::ElectronicMaterialFeedbackState>>> = Mutex::new(None);
            let base_settings = layer
                .electronic_material
                .clone()
                .unwrap_or_else(crate::electronic_material::presets::build_object_material_default);
            let mut settings = base_settings.with_evaluated_params(eval_nums);
            // Allow string_params overrides for probe/quality/mode if driven via generic inspector
            if let Some(p_str) = strs.get("probe") {
                if let Ok(p) = serde_json::from_value(serde_json::Value::String(p_str.clone())) {
                    settings.probe = p;
                }
            }
            if let Some(q_str) = strs.get("quality") {
                if let Ok(q) = serde_json::from_value(serde_json::Value::String(q_str.clone())) {
                    settings.quality = q;
                }
            }
            if let Some(m_str) = strs.get("mode") {
                if let Ok(m) = serde_json::from_value(serde_json::Value::String(m_str.clone())) {
                    settings.mode = m;
                }
            }
            let eval_frame = ctx
                .comp_local_frame
                .or(ctx.source_frame)
                .unwrap_or(ctx.frame_idx as f64);
            let fps = if ctx.fps.is_finite() && ctx.fps > 0.1 { ctx.fps } else { 30.0 };
            if settings.feedback.enabled {
                let mut map_guard = EM_FB_MAP.lock().unwrap();
                let map = map_guard.get_or_insert_with(HashMap::new);
                let fb = map.entry(layer.id).or_default();
                let (out, _tel) = crate::electronic_material::render_electronic_material_rgba8(
                    Some(buf),
                    w,
                    h,
                    eval_frame,
                    fps,
                    &settings,
                    false,
                    Some(fb),
                );
                out
            } else {
                let (out, _tel) = crate::electronic_material::render_electronic_material_rgba8(
                    Some(buf),
                    w,
                    h,
                    eval_frame,
                    fps,
                    &settings,
                    false,
                    None,
                );
                out
            }
        }
        EffectKind::ModulationStudio => {
            let mut settings = if let Some(ref custom) = layer.modulation_studio {
                let mut s = custom.clone();
                s.apply_macro_params(eval_nums, strs);
                s
            } else {
                crate::modulation_studio::ModulationStudioSettings::from_params(eval_nums, strs)
            };
            settings.sanitize();
            let (out, _tel) = crate::modulation_studio::render_modulation_studio_rgba(buf, w, h, &settings, ctx);
            out
        }
        EffectKind::Unknown => buf.clone(),
    };

    let mask_plane = if layer.mask.is_active() {
        Some(layer.mask.compute_plane(buf, w, h))
    } else {
        None
    };
    if op >= 0.9999 && layer.blend_mode == BlendMode::Normal && mask_plane.is_none() && processed.len() == buf.len() {
        *buf = processed;
    } else {
        blend_buffers_masked(buf, &processed, op, layer.blend_mode, mask_plane.as_deref());
    }
}

#[allow(clippy::too_many_arguments)]
pub fn apply_effect_layers_v2_driven(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    ctx: &RenderContext,
    is_video: bool,
    base_cfg: &RenderConfig,
    layers: &[EffectLayer],
    custom_pattern: Option<&CustomThresholdPattern>,
    history: Option<&mut LayerHistoryStore>,
    drivers: &[ProceduralDriver],
    project_seed: u64,
    audio_frame: Option<AudioAnalysisFrame>,
    marker_times_sec: &[f64],
) -> Vec<u8> {
    apply_effect_layers_v2_with_fields(
        src_rgba,
        w,
        h,
        ctx,
        is_video,
        base_cfg,
        layers,
        custom_pattern,
        history,
        drivers,
        project_seed,
        audio_frame,
        marker_times_sec,
        None,
    )
}

/// Try to compile an entire active video Master FX stack into a single contiguous `Vec<GpuOp>`
/// for 2-slot pipelined GPU execution (`crate::gpu::run_gpu_batches_pipelined`).
/// Returns `None` if GPU is inactive, any active layer requires CPU execution or field bindings,
/// or per-batch auxiliary buffer limits would be exceeded (caller falls back to `apply_effect_layers_v2_driven`).
#[allow(clippy::too_many_arguments)]
pub fn try_build_full_gpu_ops_driven(
    ctx: &RenderContext,
    is_video: bool,
    base_cfg: &RenderConfig,
    layers: &[EffectLayer],
    drivers: &[ProceduralDriver],
    project_seed: u64,
    audio_frame: Option<AudioAnalysisFrame>,
    marker_times_sec: &[f64],
) -> Option<Vec<crate::gpu::GpuOp>> {
    if !crate::gpu::is_gpu_active() || layers.is_empty() {
        return None;
    }
    let frame_idx = ctx.frame_idx;
    let eval_base = evaluate_config_at_frame(base_cfg, frame_idx);
    let mut prior_resolved: HashMap<String, f64> = HashMap::new();
    let mut ops: Vec<crate::gpu::GpuOp> = Vec::with_capacity(layers.len());
    let mut dither_cnt = 0usize;
    let mut duotone_cnt = 0usize;
    let mut multi_shake_cnt = 0usize;

    for raw_layer in layers {
        if !raw_layer.is_active_at(frame_idx, is_video) {
            continue;
        }
        let layer_cow: std::borrow::Cow<'_, EffectLayer> = if !raw_layer.animated_channels.is_empty() {
            let anim_ctx = crate::animation::AnimationEvalContext {
                sequence_frame: ctx.sequence_frame,
                clip_local_frame: ctx.clip_local_frame,
                source_frame: ctx.source_frame,
                comp_local_frame: ctx.comp_local_frame,
                loop_start_frame: ctx.loop_start_frame,
                loop_period_frames: ctx.loop_period_frames,
                fps: ctx.fps,
                seed: project_seed,
                audio: audio_frame,
                prior_values: &prior_resolved,
            };
            let mut cl = raw_layer.clone();
            let mut layer_resolved: HashMap<String, f64> = HashMap::new();
            crate::animation::apply_channels_to_layer_ctx(
                &mut cl,
                &anim_ctx,
                Some(&mut layer_resolved),
            );
            prior_resolved.extend(layer_resolved);
            std::borrow::Cow::Owned(cl)
        } else {
            std::borrow::Cow::Borrowed(raw_layer)
        };
        let layer: &EffectLayer = layer_cow.as_ref();
        let mut op = if crate::animation::layer_has_active_channel(layer, "opacity") {
            layer.opacity
        } else {
            layer.eval_opacity(frame_idx)
        };
        let mut eval_nums = layer.evaluated_params(frame_idx);
        for drv in drivers {
            if drv.enabled && drv.target_layer_id == layer.id {
                if crate::animation::layer_has_active_channel(layer, &drv.target_param) {
                    continue;
                }
                if drv.target_param == "opacity" {
                    op = evaluate_driver(drv, op, ctx.time_seconds, project_seed, audio_frame, marker_times_sec).clamp(0.0, 1.0);
                } else {
                    let base_v = eval_nums.get(&drv.target_param).copied().unwrap_or(0.0);
                    let mod_v = evaluate_driver(drv, base_v, ctx.time_seconds, project_seed, audio_frame, marker_times_sec);
                    eval_nums.insert(drv.target_param.clone(), mod_v);
                }
            }
        }
        if op <= 0.0 {
            continue;
        }
        if layer.has_active_field_bindings() {
            return None;
        }
        let gpu_op = crate::gpu::try_build_gpu_op(
            layer,
            &eval_nums,
            &layer.string_params,
            op,
            ctx,
            &eval_base,
        )?;
        match &gpu_op {
            crate::gpu::GpuOp::DitherOrdered { .. } => {
                dither_cnt += 1;
                if dither_cnt > 1 {
                    return None;
                }
            }
            crate::gpu::GpuOp::DuotoneMap { .. } => {
                duotone_cnt += 1;
                if duotone_cnt > 2 {
                    return None;
                }
            }
            crate::gpu::GpuOp::ScreenShake {
                rolling_shutter,
                motion_blur,
                blur_samples,
                ..
            } if *rolling_shutter > 0.001 || (*motion_blur > 0.001 && *blur_samples > 1) => {
                multi_shake_cnt += 1;
                if multi_shake_cnt > 1 {
                    return None;
                }
            }
            _ => {}
        }
        ops.push(gpu_op);
    }
    if ops.is_empty() {
        None
    } else {
        Some(ops)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn apply_effect_layers_v2_with_fields(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    ctx: &RenderContext,
    is_video: bool,
    base_cfg: &RenderConfig,
    layers: &[EffectLayer],
    custom_pattern: Option<&CustomThresholdPattern>,
    mut history: Option<&mut LayerHistoryStore>,
    drivers: &[ProceduralDriver],
    project_seed: u64,
    audio_frame: Option<AudioAnalysisFrame>,
    marker_times_sec: &[f64],
    field_sources: Option<&crate::signal::FieldSourceMap<'_>>,
) -> Vec<u8> {
    let frame_idx = ctx.frame_idx;
    if layers.is_empty() && is_video {
        return src_rgba.to_vec();
    }
    // Lazy buffer materialization: avoids an 8.3 MB clone at 1080p when the first pass runs on GPU!
    let mut buf_opt: Option<Vec<u8>> = None;
    let eval_base = evaluate_config_at_frame(base_cfg, frame_idx);
    let mut prior_resolved: HashMap<String, f64> = HashMap::new();

    let gpu_enabled = crate::gpu::is_gpu_active();
    let mut pending_gpu_ops: Vec<crate::gpu::GpuOp> = Vec::new();
    let mut pending_gpu_stages: Vec<EvalEffectStage<'_>> = Vec::new();
    let mut pending_has_dither = false;

    let flush_gpu = |buf_opt: &mut Option<Vec<u8>>,
                     ops: &mut Vec<crate::gpu::GpuOp>,
                     stages: &mut Vec<EvalEffectStage<'_>>,
                     has_dither: &mut bool,
                     history: &mut Option<&mut LayerHistoryStore>| {
        if ops.is_empty() {
            return;
        }
        let in_slice: &[u8] = buf_opt.as_deref().unwrap_or(src_rgba);
        if let Some(out) = crate::gpu::run_gpu_batch(in_slice, w, h, ops) {
            *buf_opt = Some(out);
        } else {
            let buf = buf_opt.get_or_insert_with(|| src_rgba.to_vec());
            for st in stages.iter() {
                apply_single_effect_layer_cpu(
                    buf,
                    w,
                    h,
                    ctx,
                    is_video,
                    &eval_base,
                    st.layer.as_ref(),
                    st.op,
                    &st.eval_nums,
                    custom_pattern,
                    history,
                    field_sources,
                    audio_frame,
                    marker_times_sec,
                );
            }
        }
        ops.clear();
        stages.clear();
        *has_dither = false;
    };

    for raw_layer in layers {
        if !raw_layer.is_active_at(frame_idx, is_video) {
            continue;
        }
        let layer_cow: std::borrow::Cow<'_, EffectLayer> = if !raw_layer.animated_channels.is_empty() {
            let anim_ctx = crate::animation::AnimationEvalContext {
                sequence_frame: ctx.sequence_frame,
                clip_local_frame: ctx.clip_local_frame,
                source_frame: ctx.source_frame,
                comp_local_frame: ctx.comp_local_frame,
                loop_start_frame: ctx.loop_start_frame,
                loop_period_frames: ctx.loop_period_frames,
                fps: ctx.fps,
                seed: project_seed,
                audio: audio_frame,
                prior_values: &prior_resolved,
            };
            let mut cl = raw_layer.clone();
            let mut layer_resolved: HashMap<String, f64> = HashMap::new();
            crate::animation::apply_channels_to_layer_ctx(
                &mut cl,
                &anim_ctx,
                Some(&mut layer_resolved),
            );
            prior_resolved.extend(layer_resolved);
            std::borrow::Cow::Owned(cl)
        } else {
            std::borrow::Cow::Borrowed(raw_layer)
        };
        let layer: &EffectLayer = layer_cow.as_ref();
        let mut op = if crate::animation::layer_has_active_channel(layer, "opacity") {
            layer.opacity
        } else {
            layer.eval_opacity(frame_idx)
        };
        let mut eval_nums = layer.evaluated_params(frame_idx);
        // ENG-03: Authoritative `animated_channels` take precedence over legacy `ProceduralDriver` on the same path!
        for drv in drivers {
            if drv.enabled && drv.target_layer_id == layer.id {
                if crate::animation::layer_has_active_channel(layer, &drv.target_param) {
                    continue;
                }
                if drv.target_param == "opacity" {
                    op = evaluate_driver(drv, op, ctx.time_seconds, project_seed, audio_frame, marker_times_sec).clamp(0.0, 1.0);
                } else {
                    let base_v = eval_nums.get(&drv.target_param).copied().unwrap_or(0.0);
                    let mod_v = evaluate_driver(drv, base_v, ctx.time_seconds, project_seed, audio_frame, marker_times_sec);
                    eval_nums.insert(drv.target_param.clone(), mod_v);
                }
            }
        }
        if op <= 0.0 {
            // Opacity = 0 is guaranteed bit-identical bypass (Modulation Spec §6.3!)
            continue;
        }

        if gpu_enabled && !layer.has_active_field_bindings() {
            if let Some(gpu_op) = crate::gpu::try_build_gpu_op(
                layer,
                &eval_nums,
                &layer.string_params,
                op,
                ctx,
                &eval_base,
            ) {
                let is_dither = matches!(gpu_op, crate::gpu::GpuOp::DitherOrdered { .. });
                if is_dither && pending_has_dither {
                    flush_gpu(
                        &mut buf_opt,
                        &mut pending_gpu_ops,
                        &mut pending_gpu_stages,
                        &mut pending_has_dither,
                        &mut history,
                    );
                }
                if is_dither {
                    pending_has_dither = true;
                }
                pending_gpu_ops.push(gpu_op);
                pending_gpu_stages.push(EvalEffectStage {
                    layer: layer_cow,
                    op,
                    eval_nums,
                });
                continue;
            }
        }

        // Flush any queued GPU ops before running a CPU-only or masked layer
        flush_gpu(
            &mut buf_opt,
            &mut pending_gpu_ops,
            &mut pending_gpu_stages,
            &mut pending_has_dither,
            &mut history,
        );
        let buf = buf_opt.get_or_insert_with(|| src_rgba.to_vec());
        apply_single_effect_layer_cpu(
            buf,
            w,
            h,
            ctx,
            is_video,
            &eval_base,
            layer_cow.as_ref(),
            op,
            &eval_nums,
            custom_pattern,
            &mut history,
            field_sources,
            audio_frame,
            marker_times_sec,
        );
    }

    flush_gpu(
        &mut buf_opt,
        &mut pending_gpu_ops,
        &mut pending_gpu_stages,
        &mut pending_has_dither,
        &mut history,
    );

    if let Some(h) = history {
        h.enforce_budget();
    }

    let mut buf = buf_opt.unwrap_or_else(|| src_rgba.to_vec());

    // Global Post-FX only applies in non-video fallback; Video NLE uses explicit FX layers
    if !is_video {
        let fx = &eval_base.effects;
        let has_global_fx = fx.scanlines > 0.005
            || fx.crt_curvature > 0.005
            || fx.bloom > 0.005
            || fx.chromatic_aberration > 0.2
            || fx.pixel_grid > 0.005
            || fx.vignette > 0.005
            || fx.film_grain > 0.005
            || (fx.effect_mix - 1.0).abs() > 0.005;
        if has_global_fx {
            buf = apply_post_effects(&buf, src_rgba, w, h, eval_base.adjust.pixel_scale.max(1), fx, frame_idx);
        }
    }

    buf
}

/// Composite all active VideoTracks at `timeline_frame` into a single raw RGBA canvas,
/// supporting rational source frame mapping, Clip FX, Track FX, Adjustment Clips,
/// Text/Solid/Generator clips, two-input Transitions, and offline placeholders (Doc 3 §7.5–§7.7, V08/V09/V18).
/// True when an `ImageDocument` is a single untouched visible `PrimaryMedia` layer with no effects,
/// masks, transforms, or master FX — allows Video clips to skip compositor overhead cleanly.
fn is_identity_primary_comp(comp: &ImageDocument) -> bool {
    if !comp.master_fx.is_empty() || comp.layers.len() != 1 {
        return false;
    }
    let l = &comp.layers[0];
    matches!(l.content, ImageLayerContent::PrimaryMedia)
        && l.visible
        && !l.field_only
        && !l.guide_layer
        && l.effects.is_empty()
        && (l.opacity - 1.0).abs() < 1e-4
        && l.blend_mode == BlendMode::Normal
        && l.transform.is_identity()
        && l.mask.mode == crate::render_core::LayerMaskMode::None
        && l.in_frame == 0
        && l.out_frame == 0
}

pub fn composite_nle_frame(
    project: &NleProject,
    timeline_frame: u32,
    max_preview_w: u32,
    video_cache: &mut HashMap<String, VideoInfo>,
    image_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
    streams: &mut HashMap<u64, PreviewStream>,
) -> (Vec<u8>, u32, u32) {
    let default_cfg = RenderConfig::default();
    composite_nle_frame_full(
        project,
        timeline_frame,
        max_preview_w,
        &default_cfg,
        None,
        video_cache,
        image_cache,
        streams,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn composite_nle_frame_full(
    project: &NleProject,
    timeline_frame: u32,
    max_preview_w: u32,
    base_cfg: &RenderConfig,
    custom_pattern: Option<&CustomThresholdPattern>,
    video_cache: &mut HashMap<String, VideoInfo>,
    image_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
    streams: &mut HashMap<u64, PreviewStream>,
    history: Option<&mut LayerHistoryStore>,
    audio_frame: Option<AudioAnalysisFrame>,
) -> (Vec<u8>, u32, u32) {
    let (rgba, cw, ch, _) = composite_nle_frame_with_prefix(
        project,
        timeline_frame,
        max_preview_w,
        base_cfg,
        custom_pattern,
        video_cache,
        image_cache,
        streams,
        history,
        audio_frame,
        0,
        None,
        None,
    );
    (rgba, cw, ch)
}

/// Same as `composite_nle_frame_full`, with explicit control over `opaque_bg` (false = transparent `[0,0,0,0]` stage for alpha exports).
#[allow(clippy::too_many_arguments)]
pub fn composite_nle_frame_ex(
    project: &NleProject,
    timeline_frame: u32,
    max_preview_w: u32,
    base_cfg: &RenderConfig,
    custom_pattern: Option<&CustomThresholdPattern>,
    video_cache: &mut HashMap<String, VideoInfo>,
    image_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
    streams: &mut HashMap<u64, PreviewStream>,
    history: Option<&mut LayerHistoryStore>,
    audio_frame: Option<AudioAnalysisFrame>,
    opaque_bg: bool,
) -> (Vec<u8>, u32, u32) {
    let (rgba, cw, ch, _) = composite_tracks_slice_inner(
        &project.tracks,
        project,
        timeline_frame,
        max_preview_w,
        base_cfg,
        custom_pattern,
        video_cache,
        image_cache,
        streams,
        history,
        audio_frame,
        0,
        None,
        None,
        opaque_bg,
        0,
    );
    (rgba, cw, ch)
}

/// Same as `composite_nle_frame_full`, with optional lower-track prefix caching:
/// - `start_track` + `initial_canvas`: skip compositing tracks `0..start_track` by reusing a cached canvas.
/// - `capture_prefix_at`: if `Some(k)` (`k > start_track`), clones the canvas right before track `k`
///   so subsequent edits to upper tracks (e.g. Adjustment Layers on V2+) bypass V1 decode/FX completely!
#[allow(clippy::too_many_arguments)]
pub fn composite_nle_frame_with_prefix(
    project: &NleProject,
    timeline_frame: u32,
    max_preview_w: u32,
    base_cfg: &RenderConfig,
    custom_pattern: Option<&CustomThresholdPattern>,
    video_cache: &mut HashMap<String, VideoInfo>,
    image_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
    streams: &mut HashMap<u64, PreviewStream>,
    history: Option<&mut LayerHistoryStore>,
    audio_frame: Option<AudioAnalysisFrame>,
    start_track: usize,
    initial_canvas: Option<Vec<u8>>,
    capture_prefix_at: Option<usize>,
) -> (Vec<u8>, u32, u32, Option<Vec<u8>>) {
    composite_tracks_slice_inner(
        &project.tracks,
        project,
        timeline_frame,
        max_preview_w,
        base_cfg,
        custom_pattern,
        video_cache,
        image_cache,
        streams,
        history,
        audio_frame,
        start_track,
        initial_canvas,
        capture_prefix_at,
        !project.transparent_stage,
        0,
    )
}

#[allow(clippy::too_many_arguments)]
fn composite_tracks_slice_inner(
    tracks: &[VideoTrack],
    project: &NleProject,
    timeline_frame: u32,
    max_preview_w: u32,
    base_cfg: &RenderConfig,
    custom_pattern: Option<&CustomThresholdPattern>,
    video_cache: &mut HashMap<String, VideoInfo>,
    image_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
    streams: &mut HashMap<u64, PreviewStream>,
    mut history: Option<&mut LayerHistoryStore>,
    audio_frame: Option<AudioAnalysisFrame>,
    start_track: usize,
    initial_canvas: Option<Vec<u8>>,
    capture_prefix_at: Option<usize>,
    opaque_bg: bool,
    depth: u32,
) -> (Vec<u8>, u32, u32, Option<Vec<u8>>) {
    let proj_rate = project.project_rate();
    let proj_fps = proj_rate.to_f64();
    let marker_times: Vec<f64> = project
        .markers
        .iter()
        .map(|m| RationalTime::from_frames(m.frame as i64, proj_rate).to_seconds())
        .collect();

    let (cw, ch) = if max_preview_w > 0 && project.width > max_preview_w {
        let nw = (max_preview_w / 2).max(1) * 2;
        let nh = (((project.height as f64 * nw as f64 / project.width.max(1) as f64).round() as u32) / 2).max(1) * 2;
        (nw, nh)
    } else {
        (project.width.max(2), project.height.max(2))
    };

    let need_bytes = (cw as usize) * (ch as usize) * 4;
    let (mut canvas, mut canvas_touched) = match initial_canvas {
        Some(buf) if buf.len() == need_bytes => (buf, true),
        _ => {
            let mut b = vec![0u8; need_bytes];
            if opaque_bg {
                // True pitch-black stage background filled in parallel (avoids scalar 2M-pixel loop!)
                b.par_chunks_exact_mut(4096).for_each(|chunk| {
                    for px in chunk.chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                });
                for px in b.chunks_exact_mut(4).skip((need_bytes / 4096) * 1024) {
                    px[3] = 255;
                }
            }
            (b, false)
        }
    };
    let mut captured_prefix: Option<Vec<u8>> = None;

    let any_solo = tracks.iter().any(|t| t.solo && t.visible);

    // Helper to decode/synthesize a single clip frame onto `(cw, ch)` with Clip FX & Transform applied!
    #[allow(clippy::too_many_arguments)]
    fn render_clip_canvas(
        clip: &VideoClip,
        tracks: &[VideoTrack],
        timeline_frame: u32,
        src_f: u32,
        rel_f: u32,
        cw: u32,
        ch: u32,
        proj_fps: f64,
        max_preview_w: u32,
        base_cfg: &RenderConfig,
        custom_pattern: Option<&CustomThresholdPattern>,
        project: &NleProject,
        marker_times: &[f64],
        audio_frame: Option<AudioAnalysisFrame>,
        video_cache: &mut HashMap<String, VideoInfo>,
        image_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
        streams: &mut HashMap<u64, PreviewStream>,
        mut history: Option<&mut LayerHistoryStore>,
        depth: u32,
    ) -> Option<Vec<u8>> {
        let work_in = project.work_in.unwrap_or(0);
        let work_period = project
            .work_out
            .and_then(|o| o.checked_sub(work_in))
            .filter(|&d| d > 0);
        // Logical source frame for `TimeDomain::Source` (honors clip.in_frame, speed, reverse, freeze, loop & rate ratio even on stills/comps!)
        let anim_src_f: f64 = if clip.clip_kind == ClipKind::Media && !clip.is_image {
            if clip.loop_media && clip.source_frames > 0 {
                (src_f % clip.source_frames) as f64
            } else {
                src_f as f64
            }
        } else if let Some(ff) = clip.freeze_frame {
            ff as f64
        } else {
            let rate_ratio = if clip.source_fps.is_finite() && clip.source_fps > 0.1 {
                clip.source_fps / proj_fps.max(1.0)
            } else {
                1.0
            };
            let scaled = (rel_f as f64) * (clip.speed.clamp(0.1, 16.0) as f64) * rate_ratio;
            let raw_f = if clip.reverse {
                (clip.out_frame as f64 - 1.0 - scaled).max(0.0)
            } else {
                clip.in_frame as f64 + scaled
            };
            if clip.loop_media && !clip.is_image && clip.source_frames > 0 {
                raw_f.rem_euclid(clip.source_frames as f64)
            } else {
                raw_f
            }
        };
        let (raw, sw, sh): (Vec<u8>, u32, u32) = match clip.clip_kind {
            ClipKind::Adjustment | ClipKind::Null => return None,
            ClipKind::Precomp => {
                if depth >= 8 || clip.nested_tracks.is_empty() {
                    return None;
                }
                let mut precomp_f = if let Some(ff) = clip.freeze_frame {
                    ff
                } else {
                    let scaled = ((rel_f as f64) * (clip.speed.clamp(0.1, 16.0) as f64)).round() as u32;
                    if clip.reverse {
                        clip.out_frame.saturating_sub(1).saturating_sub(scaled)
                    } else {
                        clip.in_frame.saturating_add(scaled)
                    }
                };
                if clip.loop_media && !clip.is_image && clip.source_frames > 0 && clip.freeze_frame.is_none() {
                    precomp_f %= clip.source_frames;
                }
                let (nested_rgba, nw, nh, _) = composite_tracks_slice_inner(
                    &clip.nested_tracks,
                    project,
                    precomp_f,
                    max_preview_w,
                    base_cfg,
                    custom_pattern,
                    video_cache,
                    image_cache,
                    streams,
                    history.as_deref_mut(),
                    audio_frame,
                    0,
                    None,
                    None,
                    false,
                    depth + 1,
                );
                (nested_rgba, nw, nh)
            }
            ClipKind::Solid => {
                let mut b = vec![0u8; (cw as usize) * (ch as usize) * 4];
                for px in b.chunks_exact_mut(4) {
                    px.copy_from_slice(&clip.solid_color);
                }
                (b, cw, ch)
            }
            ClipKind::Text => {
                let align_str = if clip.text_align.is_empty() { "center" } else { clip.text_align.as_str() };
                let out_col = if clip.text_outline > 0.0 && clip.text_outline_color[3] == 0 {
                    [0, 0, 0, 220]
                } else {
                    clip.text_outline_color
                };
                // Scale font size proportionally when previewing at half/third/quarter viewport resolution
                let res_scale = (cw as f32 / project.width.max(cw).max(1) as f32).clamp(0.1, 1.0);
                (
                    render_text_rgba_with_font(
                        cw,
                        ch,
                        &clip.text,
                        &clip.text_font,
                        clip.text_size * res_scale,
                        clip.text_color,
                        align_str,
                        clip.text_tracking * res_scale,
                        1.25,
                        clip.text_outline * res_scale,
                        out_col,
                        clip.text_shadow * res_scale,
                        clip.text_bg_color,
                    ),
                    cw,
                    ch,
                )
            }
            ClipKind::Generator => (render_generator_rgba(cw, ch, clip.generator_kind, project.project_seed ^ clip.id, 16.0), cw, ch),
            ClipKind::Composition => {
                // Live evaluation of shared ImageComposition in clip-local time (Studio Redesign §3.4, ST-09!)
                let comp_opt = clip.source_comp_id.as_deref().and_then(|cid| {
                    project
                        .compositions
                        .iter()
                        .find(|c| c.comp_id == cid)
                        .or_else(|| {
                            project
                                .image_doc
                                .as_ref()
                                .filter(|d| d.comp_id == cid || cid == "comp-main")
                        })
                });
                if let Some(comp) = comp_opt {
                    let mut lookup: HashMap<String, &ImageDocument> = project
                        .compositions
                        .iter()
                        .map(|c| (c.comp_id.clone(), c))
                        .collect();
                    if let Some(ref d) = project.image_doc {
                        lookup.entry(d.comp_id.clone()).or_insert(d);
                    }
                    // Target-resolution composition rendering: if the composition canvas exceeds the
                    // sequence target `(cw, ch)` (e.g. 5016x2823 comp playing at 960x540 or exporting
                    // at 1920x1080), render directly at the aspect-matched target dimensions and cache
                    // the downscaled primary image ONCE instead of shading 14+ MP every frame!
                    let mut full_w = comp.canvas_width;
                    let mut full_h = comp.canvas_height;
                    if (full_w == 0 || full_h == 0) && !clip.path.is_empty() {
                        if let Some((_, iw, ih)) = image_cache.get(&clip.path) {
                            full_w = *iw;
                            full_h = *ih;
                        } else if let Ok((iw, ih)) = image::image_dimensions(&clip.path) {
                            full_w = iw;
                            full_h = ih;
                        }
                    }
                    let full_w = full_w.max(1);
                    let full_h = full_h.max(1);
                    let downscale_comp = full_w > cw || full_h > ch;
                    let (tcw, tch, comp_scale) = if downscale_comp {
                        let s = (cw as f32 / full_w as f32).min(ch as f32 / full_h as f32);
                        let mut tw = (full_w as f32 * s).round().max(2.0) as u32;
                        let mut th = (full_h as f32 * s).round().max(2.0) as u32;
                        // Snap within 1px of canvas so downstream transform hits zero-copy identity!
                        if tw.abs_diff(cw) <= 1 && th.abs_diff(ch) <= 1 {
                            tw = cw;
                            th = ch;
                        }
                        (tw, th, tw as f32 / full_w as f32)
                    } else {
                        (full_w, full_h, 1.0f32)
                    };

                    // Only load/clone primary_rgba if a layer in the comp actually uses PrimaryMedia!
                    fn doc_uses_primary(layers: &[crate::compositor::ImageLayer]) -> bool {
                        layers.iter().any(|l| match &l.content {
                            ImageLayerContent::PrimaryMedia => true,
                            ImageLayerContent::Group { children } => doc_uses_primary(children),
                            _ => false,
                        })
                    }
                    let need_primary = doc_uses_primary(&comp.layers);
                    let (prim_buf, pw, ph) = if need_primary && !clip.path.is_empty() {
                        let cache_key = if downscale_comp {
                            format!("{}@@{}x{}", clip.path, tcw, tch)
                        } else {
                            clip.path.clone()
                        };
                        if let Some(c) = image_cache.get(&cache_key) {
                            c.clone()
                        } else {
                            // Ensure base full-res is loaded once, then downscale once for target size
                            if !image_cache.contains_key(&clip.path) {
                                if let Ok(im) = image::open(&clip.path) {
                                    let rgba = im.to_rgba8();
                                    let tup = (rgba.as_raw().clone(), rgba.width(), rgba.height());
                                    image_cache.insert(clip.path.clone(), tup);
                                }
                            }
                            if let Some((base_rgba, bw, bh)) = image_cache.get(&clip.path) {
                                if downscale_comp && (*bw != tcw || *bh != tch) {
                                    let scaled = transform_rgba_to_canvas(
                                        base_rgba,
                                        *bw,
                                        *bh,
                                        tcw,
                                        tch,
                                        &Transform2D::default(),
                                    );
                                    let tup = (scaled, tcw, tch);
                                    image_cache.insert(cache_key, tup.clone());
                                    tup
                                } else {
                                    (base_rgba.clone(), *bw, *bh)
                                }
                            } else {
                                (Vec::new(), 0, 0)
                            }
                        }
                    } else {
                        (Vec::new(), 0, 0)
                    };

                    let comp_fps = comp.timing.as_ref().map(|t| t.fps()).unwrap_or(proj_fps);
                    let mut comp_f = if let Some(ff) = clip.freeze_frame {
                        ff
                    } else {
                        let scaled = ((rel_f as f64) * (clip.speed.clamp(0.1, 16.0) as f64)).round() as u32;
                        if clip.reverse {
                            clip.out_frame.saturating_sub(1).saturating_sub(scaled)
                        } else {
                            clip.in_frame.saturating_add(scaled)
                        }
                    };
                    if clip.loop_media && !clip.is_image && clip.source_frames > 0 && clip.freeze_frame.is_none() {
                        comp_f %= clip.source_frames;
                    }
                    let mut comp_ctx = RenderContext::for_frame(comp_f, comp_fps, tcw, tch).with_domains(
                        timeline_frame as f64,
                        Some(rel_f as f64),
                        Some(anim_src_f),
                        Some(comp_f as f64),
                        work_in,
                        work_period,
                    );
                    comp_ctx.preview_scale = comp_scale;
                    if downscale_comp {
                        let mut scaled_comp = comp.clone();
                        scaled_comp.canvas_width = tcw;
                        scaled_comp.canvas_height = tch;
                        render_image_document_ex(
                            &scaled_comp,
                            &prim_buf,
                            pw,
                            ph,
                            base_cfg,
                            &comp_ctx,
                            true,
                            false,
                            &lookup,
                            custom_pattern,
                            image_cache,
                            history.as_deref_mut(),
                            0,
                        )
                    } else {
                        render_image_document_ex(
                            comp,
                            &prim_buf,
                            pw,
                            ph,
                            base_cfg,
                            &comp_ctx,
                            true,
                            false,
                            &lookup,
                            custom_pattern,
                            image_cache,
                            history.as_deref_mut(),
                            0,
                        )
                    }
                } else {
                    // Missing composition placeholder stripe
                    let mut miss = vec![0u8; (cw as usize) * (ch as usize) * 4];
                    for y in 0..ch {
                        for x in 0..cw {
                            let i = (y as usize * cw as usize + x as usize) * 4;
                            let s = ((x + y) / 14) % 2 == 0;
                            miss[i] = if s { 165 } else { 22 };
                            miss[i + 1] = 18;
                            miss[i + 2] = if s { 120 } else { 26 };
                            miss[i + 3] = 255;
                        }
                    }
                    (miss, cw, ch)
                }
            }
            ClipKind::Media => {
                if clip.offline {
                    // Explicit missing-media placeholder stripe pattern (never silent black/crash — V18!)
                    let mut miss = vec![0u8; (cw as usize) * (ch as usize) * 4];
                    for y in 0..ch {
                        for x in 0..cw {
                            let i = (y as usize * cw as usize + x as usize) * 4;
                            let s = ((x + y) / 14) % 2 == 0;
                            miss[i] = if s { 165 } else { 22 };
                            miss[i + 1] = 18;
                            miss[i + 2] = if s { 120 } else { 26 };
                            miss[i + 3] = 255;
                        }
                    }
                    (miss, cw, ch)
                } else if clip.is_image {
                    let entry = if let Some(c) = image_cache.get(&clip.path) {
                        Some(c.clone())
                    } else if let Ok(im) = image::open(&clip.path) {
                        let rgba = im.to_rgba8();
                        let tup = (rgba.as_raw().clone(), rgba.width(), rgba.height());
                        image_cache.insert(clip.path.clone(), tup.clone());
                        Some(tup)
                    } else {
                        None
                    };
                    entry?
                } else {
                    let info_opt = if let Some(i) = video_cache.get(&clip.path) {
                        Some(i.clone())
                    } else if let Ok(probed) = probe_video(&clip.path) {
                        video_cache.insert(clip.path.clone(), probed.clone());
                        Some(probed)
                    } else {
                        None
                    };
                    let info = info_opt?;
                    let decoded = if let Some(st) = streams.get_mut(&clip.id) {
                        if let Some(hit) = st.cached_frame(src_f) {
                            Some(hit)
                        } else if src_f >= st.next_frame_idx && src_f <= st.next_frame_idx.saturating_add(16) {
                            let mut got = None;
                            while st.next_frame_idx <= src_f {
                                match st.read_next() {
                                    Ok(Some(bytes)) => {
                                        if st.next_frame_idx - 1 == src_f {
                                            got = Some((bytes, st.width, st.height));
                                            break;
                                        }
                                    }
                                    _ => {
                                        got = None;
                                        break;
                                    }
                                }
                            }
                            if got.is_some() {
                                got
                            } else {
                                streams.remove(&clip.id);
                                decode_video_frame(&info, src_f, max_preview_w).ok()
                            }
                        } else {
                            streams.remove(&clip.id);
                            if let Ok(mut ns) = PreviewStream::open(&info, src_f, max_preview_w) {
                                if let Ok(Some(bytes)) = ns.read_next() {
                                    let (w0, h0) = (ns.width, ns.height);
                                    streams.insert(clip.id, ns);
                                    Some((bytes, w0, h0))
                                } else {
                                    decode_video_frame(&info, src_f, max_preview_w).ok()
                                }
                            } else {
                                decode_video_frame(&info, src_f, max_preview_w).ok()
                            }
                        }
                    } else if let Ok(mut ns) = PreviewStream::open(&info, src_f, max_preview_w) {
                        if let Ok(Some(bytes)) = ns.read_next() {
                            let (w0, h0) = (ns.width, ns.height);
                            streams.insert(clip.id, ns);
                            Some((bytes, w0, h0))
                        } else {
                            decode_video_frame(&info, src_f, max_preview_w).ok()
                        }
                    } else {
                        decode_video_frame(&info, src_f, max_preview_w).ok()
                    };
                    let (raw_media, sw_media, sh_media) = decoded?;
                    // Two-way linked ImageDocument on Video/GIF clip: fast-path skip if untouched identity
                    // at matching canvas aspect, otherwise run all Image Editor layers, stage size & FX live!
                    let linked_comp = clip.source_comp_id.as_deref().and_then(|cid| {
                        project
                            .compositions
                            .iter()
                            .find(|c| c.comp_id == cid)
                            .or_else(|| {
                                project
                                    .image_doc
                                    .as_ref()
                                    .filter(|d| d.comp_id == cid)
                            })
                    });
                    let comp_matches_media_dims = |c: &ImageDocument| -> bool {
                        let cw_c = c.canvas_width;
                        let ch_c = c.canvas_height;
                        (cw_c == 0 || cw_c == clip.source_width || cw_c == sw_media)
                            && (ch_c == 0 || ch_c == clip.source_height || ch_c == sh_media)
                    };
                    if let Some(comp) = linked_comp.filter(|c| !is_identity_primary_comp(c) || !comp_matches_media_dims(c)) {
                        let mut lookup: HashMap<String, &ImageDocument> = project
                            .compositions
                            .iter()
                            .map(|c| (c.comp_id.clone(), c))
                            .collect();
                        if let Some(ref d) = project.image_doc {
                            lookup.entry(d.comp_id.clone()).or_insert(d);
                        }
                        let full_w = if comp.canvas_width > 0 { comp.canvas_width } else { sw_media.max(1) };
                        let full_h = if comp.canvas_height > 0 { comp.canvas_height } else { sh_media.max(1) };
                        let downscale_comp = full_w > cw || full_h > ch;
                        let (tcw, tch, comp_scale) = if downscale_comp {
                            let s = (cw as f32 / full_w as f32).min(ch as f32 / full_h as f32);
                            let mut tw = (full_w as f32 * s).round().max(2.0) as u32;
                            let mut th = (full_h as f32 * s).round().max(2.0) as u32;
                            if tw.abs_diff(cw) <= 1 && th.abs_diff(ch) <= 1 {
                                tw = cw;
                                th = ch;
                            }
                            (tw, th, tw as f32 / full_w as f32)
                        } else {
                            (full_w, full_h, 1.0f32)
                        };
                        let comp_fps = comp.timing.as_ref().map(|t| t.fps()).unwrap_or(proj_fps);
                        let mut comp_ctx = RenderContext::for_frame(src_f, comp_fps, tcw, tch)
                            .with_domains(
                                timeline_frame as f64,
                                Some(rel_f as f64),
                                Some(anim_src_f),
                                Some(src_f as f64),
                                work_in,
                                work_period,
                            );
                        comp_ctx.preview_scale = comp_scale.clamp(0.05, 1.0);
                        let mut scaled_comp = comp.clone();
                        scaled_comp.canvas_width = tcw;
                        scaled_comp.canvas_height = tch;
                        render_image_document_ex(
                            &scaled_comp,
                            &raw_media,
                            sw_media,
                            sh_media,
                            base_cfg,
                            &comp_ctx,
                            true,
                            false,
                            &lookup,
                            custom_pattern,
                            image_cache,
                            history.as_deref_mut(),
                            0,
                        )
                    } else {
                        (raw_media, sw_media, sh_media)
                    }
                }
            }
        };

        // 1. Apply clip crop (zero-copy fast path when uncropped)
        let (cropped, crw, crh) = if clip.crop_left.abs() < 1e-4
            && clip.crop_right.abs() < 1e-4
            && clip.crop_top.abs() < 1e-4
            && clip.crop_bottom.abs() < 1e-4
        {
            (raw, sw, sh)
        } else {
            let edit_crop = VideoEditSettings {
                crop_left: clip.crop_left,
                crop_right: clip.crop_right,
                crop_top: clip.crop_top,
                crop_bottom: clip.crop_bottom,
                ..VideoEditSettings::default()
            };
            apply_crop(&raw, sw, sh, &edit_crop)
        };

        // 2. Transform clip into canvas coordinates (with parenting + optional 5-sample motion blur; zero-copy fast path when identity!)
        let base_f = timeline_frame as f64;
        let mut on_canvas = if clip.motion_blur && clip_chain_has_transform_keyframes(clip, tracks) {
            const SHUTTER_OFFSETS: [f64; 5] = [-0.25, -0.125, 0.0, 0.125, 0.25];
            let tfs = [
                resolve_world_transform(clip, tracks, base_f + SHUTTER_OFFSETS[0]),
                resolve_world_transform(clip, tracks, base_f + SHUTTER_OFFSETS[1]),
                resolve_world_transform(clip, tracks, base_f + SHUTTER_OFFSETS[2]),
                resolve_world_transform(clip, tracks, base_f + SHUTTER_OFFSETS[3]),
                resolve_world_transform(clip, tracks, base_f + SHUTTER_OFFSETS[4]),
            ];
            if tfs.iter().all(|t| transforms_close(t, &tfs[2])) {
                if crw == cw && crh == ch && tfs[2].is_identity() {
                    cropped
                } else {
                    transform_rgba_to_canvas(&cropped, crw, crh, cw, ch, &tfs[2])
                }
            } else {
                let samples = [
                    transform_rgba_to_canvas(&cropped, crw, crh, cw, ch, &tfs[0]),
                    transform_rgba_to_canvas(&cropped, crw, crh, cw, ch, &tfs[1]),
                    transform_rgba_to_canvas(&cropped, crw, crh, cw, ch, &tfs[2]),
                    transform_rgba_to_canvas(&cropped, crw, crh, cw, ch, &tfs[3]),
                    transform_rgba_to_canvas(&cropped, crw, crh, cw, ch, &tfs[4]),
                ];
                let mut accum = vec![0u8; (cw as usize) * (ch as usize) * 4];
                let row_bytes = (cw as usize) * 4;
                accum
                    .par_chunks_exact_mut(row_bytes)
                    .enumerate()
                    .for_each(|(y, out_row)| {
                        let base = y * row_bytes;
                        for x in 0..(cw as usize) {
                            let idx = x * 4;
                            let off = base + idx;
                            let mut sr = 0.0f32;
                            let mut sg = 0.0f32;
                            let mut sb = 0.0f32;
                            let mut sa = 0.0f32;
                            for s in &samples {
                                let a = s[off + 3] as f32 / 255.0;
                                if a > 0.0 {
                                    sr += (s[off] as f32 / 255.0) * a;
                                    sg += (s[off + 1] as f32 / 255.0) * a;
                                    sb += (s[off + 2] as f32 / 255.0) * a;
                                    sa += a;
                                }
                            }
                            let avg_a = sa * 0.2;
                            if avg_a > 1e-6 {
                                out_row[idx] = ((sr / sa) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                                out_row[idx + 1] = ((sg / sa) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                                out_row[idx + 2] = ((sb / sa) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                                out_row[idx + 3] = (avg_a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                            }
                        }
                    });
                accum
            }
        } else {
            let tf = resolve_world_transform(clip, tracks, base_f);
            if crw == cw && crh == ch && tf.is_identity() {
                cropped
            } else {
                transform_rgba_to_canvas(&cropped, crw, crh, cw, ch, &tf)
            }
        };

        // 3. Apply Clip-scope FX with full 5-domain evaluation context (V1-007!)
        if !clip.effects.is_empty() {
            let clip_ctx = RenderContext::for_frame(rel_f, proj_fps, cw, ch).with_domains(
                timeline_frame as f64,
                Some(rel_f as f64),
                Some(anim_src_f),
                if clip.clip_kind == ClipKind::Composition || clip.source_comp_id.is_some() { Some(anim_src_f) } else { None },
                work_in,
                work_period,
            );
            on_canvas = apply_effect_layers_v2_driven(
                &on_canvas,
                cw,
                ch,
                &clip_ctx,
                true,
                base_cfg,
                &clip.effects,
                custom_pattern,
                history,
                &project.procedural_drivers,
                project.project_seed,
                audio_frame,
                marker_times,
            );
        }
        Some(on_canvas)
    }

    // Helper to render active enabled clip(s) on a matte track (`tracks[ti + 1]`) into a transparent RGBA buffer
    #[allow(clippy::too_many_arguments)]
    fn render_track_matte_rgba(
        matte_track: &VideoTrack,
        tracks: &[VideoTrack],
        timeline_frame: u32,
        proj_rate: Rate,
        cw: u32,
        ch: u32,
        proj_fps: f64,
        max_preview_w: u32,
        base_cfg: &RenderConfig,
        custom_pattern: Option<&CustomThresholdPattern>,
        project: &NleProject,
        marker_times: &[f64],
        audio_frame: Option<AudioAnalysisFrame>,
        video_cache: &mut HashMap<String, VideoInfo>,
        image_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
        streams: &mut HashMap<u64, PreviewStream>,
        mut history: Option<&mut LayerHistoryStore>,
        depth: u32,
    ) -> Vec<u8> {
        let mut matte_buf = vec![0u8; (cw as usize) * (ch as usize) * 4];
        if matte_track.muted || matte_track.opacity <= 0.001 {
            return matte_buf;
        }
        let has_fx = !matte_track.effects.is_empty();
        let mut touched = false;
        for mclip in &matte_track.clips {
            if !mclip.enabled || matches!(mclip.clip_kind, ClipKind::Adjustment | ClipKind::Null) {
                continue;
            }
            let Some((m_sf, _pts, m_rf, m_dur)) = mclip.source_frame_at_rate(timeline_frame, proj_rate) else {
                continue;
            };
            let Some(m_rgba) = render_clip_canvas(
                mclip,
                tracks,
                timeline_frame,
                m_sf,
                m_rf,
                cw,
                ch,
                proj_fps,
                max_preview_w,
                base_cfg,
                custom_pattern,
                project,
                marker_times,
                audio_frame,
                video_cache,
                image_cache,
                streams,
                history.as_deref_mut(),
                depth,
            ) else {
                continue;
            };
            let m_op = mclip.eval_opacity(timeline_frame);
            let mut fade = 1.0f32;
            if mclip.fade_in > 0 && m_rf < mclip.fade_in {
                fade = fade.min(m_rf as f32 / mclip.fade_in as f32);
            }
            if mclip.fade_out > 0 && m_dur > 0 {
                let rem = m_dur.saturating_sub(1).saturating_sub(m_rf);
                if rem < mclip.fade_out {
                    fade = fade.min(rem as f32 / mclip.fade_out as f32);
                }
            }
            let m_mask = if mclip.mask.is_active() {
                Some(mclip.mask.compute_plane(&m_rgba, cw, ch))
            } else {
                None
            };
            let op = if has_fx {
                (m_op * fade).clamp(0.0, 1.0)
            } else {
                (m_op * matte_track.opacity * fade).clamp(0.0, 1.0)
            };
            composite_rgba_premul_linear(&mut matte_buf, &m_rgba, cw, ch, op, mclip.blend_mode, m_mask.as_deref());
            touched = true;
        }
        if has_fx && touched {
            let work_in = project.work_in.unwrap_or(0);
            let work_period = project.work_out.and_then(|o| o.checked_sub(work_in)).filter(|&d| d > 0);
            let ctx = RenderContext::for_frame(timeline_frame, proj_fps, cw, ch).with_domains(
                timeline_frame as f64,
                None,
                None,
                None,
                work_in,
                work_period,
            );
            let processed = apply_effect_layers_v2_driven(
                &matte_buf,
                cw,
                ch,
                &ctx,
                true,
                base_cfg,
                &matte_track.effects,
                custom_pattern,
                history,
                &project.procedural_drivers,
                project.project_seed,
                audio_frame,
                marker_times,
            );
            let mut out = vec![0u8; (cw as usize) * (ch as usize) * 4];
            composite_rgba_premul_linear(&mut out, &processed, cw, ch, matte_track.opacity, BlendMode::Normal, None);
            return out;
        }
        matte_buf
    }

    // Bottom-to-top track compositing (V1 -> V2 -> V3...), resuming from `start_track` when prefix-cached
    for (ti, track) in tracks.iter().enumerate() {
        if ti < start_track {
            continue;
        }
        if capture_prefix_at == Some(ti) && captured_prefix.is_none() {
            captured_prefix = Some(canvas.clone());
        }
        // If track directly below (`ti - 1`) has an active enabled clip consuming this track as a track matte,
        // skip drawing this track directly onto `canvas`!
        if ti > 0 {
            let below = &tracks[ti - 1];
            let below_active = below.visible
                && !below.muted
                && below.opacity > 0.001
                && (!any_solo || below.solo);
            let consumed_as_matte = below_active
                && below.clips.iter().any(|bc| {
                    bc.enabled
                        && bc.clip_kind != ClipKind::Null
                        && is_valid_track_matte_mode(bc.track_matte_mode.as_str())
                        && bc.source_frame_at_rate(timeline_frame, proj_rate).is_some()
                });
            if consumed_as_matte {
                continue;
            }
        }
        if !track.visible || track.muted || track.opacity <= 0.001 {
            continue;
        }
        if any_solo && !track.solo {
            continue;
        }

        let has_track_fx = !track.effects.is_empty();
        let mut track_buf = if has_track_fx {
            vec![0u8; (cw as usize) * (ch as usize) * 4]
        } else {
            Vec::new()
        };
        let mut track_touched = false;
        let mut cached_matte_buf: Option<Vec<u8>> = None;

        // QA-020: Pre-resolve active two-input transitions on this track for BOTH:
        //   (a) overlapping clips (`prev_end > curr_start`), blending over real overlapping frames
        //   (b) adjacent cuts (`prev_end == curr_start`), honoring `alignment` ("start" | "center" | "end")
        //       and sampling real outgoing/incoming source handles when available!
        struct ActiveTransition {
            prev_idx: usize,
            curr_idx: usize,
            progress: f32,
        }
        let mut active_transitions: Vec<ActiveTransition> = Vec::new();
        let mut suppressed_clip_indices: Vec<usize> = Vec::new();

        for ci in 1..track.clips.len() {
            let clip = &track.clips[ci];
            if !clip.enabled {
                continue;
            }
            let Some(ref tr) = clip.transition_in else { continue; };
            if tr.duration_frames == 0 || matches!(clip.clip_kind, ClipKind::Adjustment | ClipKind::Null) {
                continue;
            }
            let prev_clip = &track.clips[ci - 1];
            if !prev_clip.enabled || matches!(prev_clip.clip_kind, ClipKind::Adjustment | ClipKind::Null) {
                continue;
            }
            let prev_dur = prev_clip.timeline_duration_at(proj_rate);
            let prev_end = prev_clip.timeline_start.saturating_add(prev_dur);
            let curr_start = clip.timeline_start;
            let curr_dur = clip.timeline_duration_at(proj_rate);
            let curr_end = curr_start.saturating_add(curr_dur);

            if prev_end > curr_start && curr_start >= prev_clip.timeline_start {
                // Overlapping clip transition: spans [curr_start, curr_start + eff_dur)
                let ov_len = prev_end.min(curr_end).saturating_sub(curr_start);
                let eff_dur = tr.duration_frames.min(ov_len.max(1));
                if eff_dur > 0 && timeline_frame >= curr_start && timeline_frame < curr_start + eff_dur {
                    let progress = ((timeline_frame - curr_start) as f32 + 0.5) / eff_dur as f32;
                    active_transitions.push(ActiveTransition { prev_idx: ci - 1, curr_idx: ci, progress });
                    suppressed_clip_indices.push(ci - 1);
                    suppressed_clip_indices.push(ci);
                }
            } else if prev_end == curr_start {
                // Adjacent cut transition honoring alignment: "start" | "center" | "end"
                let (win_start, eff_dur) = match tr.alignment.as_str() {
                    "start" => {
                        let d = tr.duration_frames.min(curr_dur.max(1));
                        (curr_start, d)
                    }
                    "end" => {
                        let d = tr.duration_frames.min(prev_dur.max(1));
                        (curr_start.saturating_sub(d), d)
                    }
                    _ => {
                        // "center"
                        let max_before = prev_dur;
                        let max_after = curr_dur;
                        let desired_before = tr.duration_frames / 2;
                        let desired_after = tr.duration_frames.saturating_sub(desired_before);
                        let before = desired_before.min(max_before);
                        let after = desired_after.min(max_after);
                        let d = before.saturating_add(after);
                        (curr_start.saturating_sub(before), d)
                    }
                };
                if eff_dur > 0 && timeline_frame >= win_start && timeline_frame < win_start + eff_dur {
                    let progress = ((timeline_frame - win_start) as f32 + 0.5) / eff_dur as f32;
                    active_transitions.push(ActiveTransition { prev_idx: ci - 1, curr_idx: ci, progress });
                    suppressed_clip_indices.push(ci - 1);
                    suppressed_clip_indices.push(ci);
                }
            }
        }

        // Helper to sample a clip's source frame either normally inside its span or via its real handle!
        let sample_clip_for_transition = |c: &VideoClip, is_incoming: bool| -> (u32, u32) {
            if let Some((sf, _pts, rf, _dur)) = c.source_frame_at_rate(timeline_frame, proj_rate) {
                return (sf, rf);
            }
            let c_dur = c.timeline_duration_at(proj_rate);
            let c_end = c.timeline_start.saturating_add(c_dur);
            if !is_incoming {
                // Outgoing clip past its cut point -> step into outgoing handle if available
                let delta = timeline_frame.saturating_sub(c_end);
                let last_valid = c.source_frames.saturating_sub(1);
                let mut sf = if c.is_image {
                    0
                } else if c.reverse {
                    c.in_frame.saturating_sub(delta).min(last_valid)
                } else {
                    c.out_frame.saturating_add(delta)
                };
                if !c.is_image {
                    sf = if c.loop_media && c.source_frames > 0 {
                        sf % c.source_frames
                    } else {
                        sf.min(last_valid)
                    };
                }
                (sf, c_dur)
            } else {
                // Incoming clip before its cut point -> step back into incoming handle if available
                let delta = c.timeline_start.saturating_sub(timeline_frame);
                let last_valid = c.source_frames.saturating_sub(1);
                let mut sf = if c.is_image {
                    0
                } else if c.reverse {
                    c.out_frame.saturating_add(delta)
                } else {
                    c.in_frame.saturating_sub(delta).min(last_valid)
                };
                if !c.is_image {
                    sf = if c.loop_media && c.source_frames > 0 {
                        sf % c.source_frames
                    } else {
                        sf.min(last_valid)
                    };
                }
                (sf, 0)
            }
        };

        // Render active transition pairs cleanly first (no double-compositing!)
        for at in &active_transitions {
            let prev_clip = &track.clips[at.prev_idx];
            let clip = &track.clips[at.curr_idx];
            let tr = clip.transition_in.as_ref().unwrap();
            let (prev_sf, prev_rf) = sample_clip_for_transition(prev_clip, false);
            let (curr_sf, curr_rf) = sample_clip_for_transition(clip, true);
            let prev_rgba_opt = render_clip_canvas(
                prev_clip, tracks, timeline_frame, prev_sf, prev_rf, cw, ch, proj_fps, max_preview_w, base_cfg,
                custom_pattern, project, &marker_times, audio_frame, video_cache, image_cache,
                streams, history.as_deref_mut(), depth,
            );
            let curr_rgba_opt = render_clip_canvas(
                clip, tracks, timeline_frame, curr_sf, curr_rf, cw, ch, proj_fps, max_preview_w, base_cfg,
                custom_pattern, project, &marker_times, audio_frame, video_cache, image_cache,
                streams, history.as_deref_mut(), depth,
            );
            let Some(blended) = (match (prev_rgba_opt, curr_rgba_opt) {
                (Some(a), Some(b)) => Some(apply_transition(&a, &b, cw, ch, at.progress, tr)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }) else {
                continue;
            };
            let mode = if clip.blend_mode != BlendMode::Normal {
                clip.blend_mode
            } else {
                track.blend_mode
            };
            let clip_op = clip.eval_opacity(timeline_frame);
            if has_track_fx {
                let op = clip_op.clamp(0.0, 1.0);
                composite_rgba_premul_linear(&mut track_buf, &blended, cw, ch, op, clip.blend_mode, None);
                track_touched = true;
            } else {
                let op = (clip_op * track.opacity).clamp(0.0, 1.0);
                composite_rgba_premul_linear(&mut canvas, &blended, cw, ch, op, mode, None);
            }
        }

        for (ci, clip) in track.clips.iter().enumerate() {
            if suppressed_clip_indices.contains(&ci) || !clip.enabled || clip.clip_kind == ClipKind::Null {
                continue;
            }
            let Some((src_f, _pts, rel_f, dur)) = clip.source_frame_at_rate(timeline_frame, proj_rate) else {
                continue;
            };

            // Adjustment clip processes accumulated lower canvas, then mixes back by opacity × mask!
            if clip.clip_kind == ClipKind::Adjustment {
                if !clip.effects.is_empty() && (opaque_bg || canvas_touched) {
                    let work_in = project.work_in.unwrap_or(0);
                    let work_period = project.work_out.and_then(|o| o.checked_sub(work_in)).filter(|&d| d > 0);
                    let ctx = RenderContext::for_frame(timeline_frame, proj_fps, cw, ch).with_domains(
                        timeline_frame as f64,
                        Some(rel_f as f64),
                        Some(clip.in_frame as f64 + rel_f as f64),
                        None,
                        work_in,
                        work_period,
                    );
                    let processed = apply_effect_layers_v2_driven(
                        &canvas,
                        cw,
                        ch,
                        &ctx,
                        true,
                        base_cfg,
                        &clip.effects,
                        custom_pattern,
                        history.as_deref_mut(),
                        &project.procedural_drivers,
                        project.project_seed,
                        audio_frame,
                        &marker_times,
                    );
                    let mut mask_plane = if clip.mask.is_active() {
                        Some(clip.mask.compute_plane(&canvas, cw, ch))
                    } else {
                        None
                    };
                    if is_valid_track_matte_mode(clip.track_matte_mode.as_str()) && ti + 1 < tracks.len() {
                        if cached_matte_buf.is_none() {
                            cached_matte_buf = Some(render_track_matte_rgba(
                                &tracks[ti + 1],
                                tracks,
                                timeline_frame,
                                proj_rate,
                                cw,
                                ch,
                                proj_fps,
                                max_preview_w,
                                base_cfg,
                                custom_pattern,
                                project,
                                &marker_times,
                                audio_frame,
                                video_cache,
                                image_cache,
                                streams,
                                history.as_deref_mut(),
                                depth,
                            ));
                        }
                        let matte_plane = compute_track_matte_plane(
                            cached_matte_buf.as_deref().unwrap(),
                            cw,
                            ch,
                            clip.track_matte_mode.as_str(),
                        );
                        mask_plane = match mask_plane {
                            Some(mut mp) => {
                                for (m, mm) in mp.iter_mut().zip(matte_plane.iter()) {
                                    *m *= *mm;
                                }
                                Some(mp)
                            }
                            None => Some(matte_plane),
                        };
                    }
                    let clip_op = clip.eval_opacity(timeline_frame);
                    let op = (clip_op * track.opacity).clamp(0.0, 1.0);
                    if op >= 0.9999 && clip.blend_mode == BlendMode::Normal && mask_plane.is_none() && processed.len() == canvas.len() {
                        canvas = processed;
                    } else {
                        blend_buffers_masked(&mut canvas, &processed, op, clip.blend_mode, mask_plane.as_deref());
                    }
                    canvas_touched = true;
                }
                continue;
            }

            let Some(clip_rgba) = render_clip_canvas(
                clip,
                tracks,
                timeline_frame,
                src_f,
                rel_f,
                cw,
                ch,
                proj_fps,
                max_preview_w,
                base_cfg,
                custom_pattern,
                project,
                &marker_times,
                audio_frame,
                video_cache,
                image_cache,
                streams,
                history.as_deref_mut(),
                depth,
            ) else {
                continue;
            };

            // Compute fade-in/out & effective opacity (honoring keyframed clip opacity!)
            let clip_op = clip.eval_opacity(timeline_frame);
            let mut fade = 1.0f32;
            if clip.fade_in > 0 && rel_f < clip.fade_in {
                fade = fade.min(rel_f as f32 / clip.fade_in as f32);
            }
            if clip.fade_out > 0 && dur > 0 {
                let rem = dur.saturating_sub(1).saturating_sub(rel_f);
                if rem < clip.fade_out {
                    fade = fade.min(rem as f32 / clip.fade_out as f32);
                }
            }
            let mode = if clip.blend_mode != BlendMode::Normal {
                clip.blend_mode
            } else {
                track.blend_mode
            };
            let mut mask_plane = if clip.mask.is_active() {
                Some(clip.mask.compute_plane(&clip_rgba, cw, ch))
            } else {
                None
            };
            if is_valid_track_matte_mode(clip.track_matte_mode.as_str()) && ti + 1 < tracks.len() {
                if cached_matte_buf.is_none() {
                    cached_matte_buf = Some(render_track_matte_rgba(
                        &tracks[ti + 1],
                        tracks,
                        timeline_frame,
                        proj_rate,
                        cw,
                        ch,
                        proj_fps,
                        max_preview_w,
                        base_cfg,
                        custom_pattern,
                        project,
                        &marker_times,
                        audio_frame,
                        video_cache,
                        image_cache,
                        streams,
                        history.as_deref_mut(),
                        depth,
                    ));
                }
                let matte_plane = compute_track_matte_plane(
                    cached_matte_buf.as_deref().unwrap(),
                    cw,
                    ch,
                    clip.track_matte_mode.as_str(),
                );
                mask_plane = match mask_plane {
                    Some(mut mp) => {
                        for (m, mm) in mp.iter_mut().zip(matte_plane.iter()) {
                            *m *= *mm;
                        }
                        Some(mp)
                    }
                    None => Some(matte_plane),
                };
            }

            if has_track_fx {
                let op = (clip_op * fade).clamp(0.0, 1.0);
                composite_rgba_premul_linear(&mut track_buf, &clip_rgba, cw, ch, op, clip.blend_mode, mask_plane.as_deref());
                track_touched = true;
            } else {
                let op = (clip_op * track.opacity * fade).clamp(0.0, 1.0);
                if !canvas_touched
                    && op >= 0.9999
                    && mode == BlendMode::Normal
                    && mask_plane.is_none()
                    && clip_rgba.len() == canvas.len()
                    && clip_rgba.par_chunks_exact(4).all(|px| px[3] == 255)
                {
                    canvas = clip_rgba;
                } else {
                    composite_rgba_premul_linear(&mut canvas, &clip_rgba, cw, ch, op, mode, mask_plane.as_deref());
                }
                canvas_touched = true;
            }
        }

        // Apply Track-scope FX if any clip rendered on this track (Doc 3 §7.5, V08!)
        if has_track_fx && track_touched {
            let work_in = project.work_in.unwrap_or(0);
            let work_period = project.work_out.and_then(|o| o.checked_sub(work_in)).filter(|&d| d > 0);
            let ctx = RenderContext::for_frame(timeline_frame, proj_fps, cw, ch).with_domains(
                timeline_frame as f64,
                None,
                None,
                None,
                work_in,
                work_period,
            );
            let processed_tr = apply_effect_layers_v2_driven(
                &track_buf,
                cw,
                ch,
                &ctx,
                true,
                base_cfg,
                &track.effects,
                custom_pattern,
                history.as_deref_mut(),
                &project.procedural_drivers,
                project.project_seed,
                audio_frame,
                &marker_times,
            );
            composite_rgba_premul_linear(&mut canvas, &processed_tr, cw, ch, track.opacity, track.blend_mode, None);
            canvas_touched = true;
        }
    }

    (canvas, cw, ch, captured_prefix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ColorSpace, PaletteSettings, PaletteSource};

    #[test]
    fn track_add_delete_and_renumber() {
        let mut p = NleProject::default();
        assert_eq!(p.tracks.len(), 1);
        assert!(!p.delete_track(0), "cannot delete the only remaining track");

        p.add_video_track();
        p.add_video_track();
        assert_eq!(p.tracks.len(), 3);
        assert_eq!(p.tracks[2].name, "V3");

        assert!(p.delete_track(1), "should delete middle track V2");
        assert_eq!(p.tracks.len(), 2);
        assert_eq!(p.tracks[0].name, "V1");
        assert_eq!(p.tracks[1].name, "V2");
        assert!(!p.delete_track(99), "out-of-bounds delete returns false");
    }

    #[test]
    fn clip_split_and_ripple_delete() {
        let mut p = NleProject::default();
        p.tracks[0].clips.push(VideoClip {
            id: 10,
            name: "test".into(),
            source_frames: 100,
            timeline_start: 0,
            in_frame: 0,
            out_frame: 100,
            ..VideoClip::default()
        });
        let right_id = p.split_clip_at(0, 10, 40).expect("split should succeed");
        assert_eq!(p.tracks[0].clips.len(), 2);
        assert_eq!(p.tracks[0].clips[0].out_frame, 40);
        assert_eq!(p.tracks[0].clips[1].id, right_id);
        assert_eq!(p.tracks[0].clips[1].timeline_start, 40);

        assert!(p.delete_clip(0, 10, true));
        assert_eq!(p.tracks[0].clips.len(), 1);
        assert_eq!(p.tracks[0].clips[0].timeline_start, 0);
    }

    #[test]
    fn effect_layer_keyframes_interpolate() {
        let mut layer = EffectLayer::new(1, EffectKind::GlitchSlice);
        layer.keyframes.push(KeyframeTrack {
            param: "intensity".into(),
            keyframes: vec![
                Keyframe { frame: 0, value: 0.0, easing: Easing::Linear, bezier: [0.42, 0.0, 0.58, 1.0] },
                Keyframe { frame: 10, value: 1.0, easing: Easing::Linear, bezier: [0.42, 0.0, 0.58, 1.0] },
            ],
        });
        assert!((layer.eval_param("intensity", 5, 0.0) - 0.5).abs() < 1e-4);
    }

    #[test]
    fn palette_lut_matches_exact_endpoints() {
        let mut ps = PaletteSettings::default();
        ps.source = PaletteSource::Custom;
        ps.custom_colors = vec![[18, 42, 168], [236, 30, 50]];
        let pal = CompiledPalette::from_settings(&ps, ColorSpace::OkLab);
        assert_eq!(pal.nearest_index([18.0 / 255.0, 42.0 / 255.0, 168.0 / 255.0]), 0);
        assert_eq!(pal.nearest_index([236.0 / 255.0, 30.0 / 255.0, 50.0 / 255.0]), 1);
    }

    #[test]
    fn image_clip_extends_arbitrarily_and_nle_starts_clean() {
        let proj = NleProject::default();
        assert!(proj.effect_layers.is_empty(), "video project starts clean with no dither layer");

        let img_clip = VideoClip {
            id: 5,
            is_image: true,
            source_frames: 10_000_000,
            timeline_start: 0,
            in_frame: 0,
            out_frame: 12000,
            ..VideoClip::default()
        };
        assert_eq!(img_clip.timeline_duration(), 12000);
        assert_eq!(img_clip.source_frame_at(11999), Some((0, 11999, 12000)));
        assert_eq!(img_clip.source_frame_at(12000), None);
    }

    #[test]
    fn dither_layer_uses_own_config_not_image_config() {
        let src = vec![128u8, 128, 128, 255, 128, 128, 128, 255];
        let mut image_cfg = RenderConfig::default();
        image_cfg.palette.source = PaletteSource::Custom;
        image_cfg.palette.custom_colors = vec![[0, 255, 0], [0, 200, 0]]; // green in Image mode

        let mut layer = EffectLayer::new(1, EffectKind::Dither);
        let mut lcfg = RenderConfig::default();
        lcfg.palette.source = PaletteSource::Custom;
        lcfg.palette.custom_colors = vec![[255, 0, 0], [200, 0, 0]]; // red in Video Dither layer
        layer.dither_config = Some(lcfg);

        let out = apply_effect_layers(&src, 2, 1, 0, true, &image_cfg, &[layer], None, None);
        assert!(out[0] >= 200 && out[1] == 0, "video dither layer must use its own red palette, not image green");
    }

    #[test]
    fn signal_fx_and_bloom_and_temporal_ring_work() {
        let mut frame = vec![0u8; 32 * 32 * 4];
        for y in 0..32usize {
            for x in 0..32usize {
                let o = (y * 32 + x) * 4;
                frame[o] = (x * 8) as u8;
                frame[o + 1] = (y * 8) as u8;
                frame[o + 2] = 180;
                frame[o + 3] = 255;
            }
        }
        let bloom = crate::signal_fx::fx_bloom(&frame, 32, 32, 0.4, 1.0, 3);
        assert_eq!(bloom.len(), frame.len());
        let rutt = crate::signal_fx::fx_rutt_etra(&frame, 32, 32, 4.0, 1.0, 1.5, 0.5, None);
        assert_eq!(rutt.len(), frame.len());
        let dct = crate::signal_fx::fx_jpeg_dct(&frame, 32, 32, 3.0, 2.0);
        assert_eq!(dct.len(), frame.len());
        let rd = crate::signal_fx::fx_reaction_diffusion(&frame, 32, 32, 8, 0.036, 0.062, 1.0, None);
        assert_eq!(rd.len(), frame.len());

        let mut hist = crate::signal_fx::TemporalHistory::default();
        hist.push_frame(0, &frame, 32, 32);
        hist.push_frame(1, &frame, 32, 32);
        let slit = crate::signal_fx::fx_slit_scan(&frame, 32, 32, 12.0, 1, 2.0, Some(&hist));
        assert_eq!(slit.len(), frame.len());
        let mosh = crate::signal_fx::fx_datamosh(&frame, 32, 32, 0.7, 12.0, 0.2, Some(&mut hist));
        assert_eq!(mosh.len(), frame.len());
    }

    #[test]
    fn ensure_clip_composition_links_images_and_videos_two_way() {
        let mut proj = NleProject::default();
        // 1. Existing Image Editor composition for `/tmp/test_art.png` with an effect
        let img_cid = proj.ensure_primary_composition("test_art", 320, 240, "/tmp/test_art.png");
        proj.compositions[0].layers[0].effects.push(EffectLayer::new(501, EffectKind::Pixelate));
        proj.image_doc = Some(proj.compositions[0].clone());

        // Adding `/tmp/test_art.png` to the timeline MUST reuse `img_cid` as a live Composition clip!
        let mut img_clip = VideoClip {
            id: proj.alloc_id(),
            name: "test_art.png".into(),
            path: "/tmp/test_art.png".into(),
            is_image: true,
            clip_kind: ClipKind::Media,
            source_width: 320,
            source_height: 240,
            out_frame: 150,
            ..VideoClip::default()
        };
        let linked_img = proj.ensure_clip_composition(&mut img_clip);
        assert_eq!(linked_img.as_deref(), Some(img_cid.as_str()));
        assert_eq!(img_clip.clip_kind, ClipKind::Composition);
        assert_eq!(img_clip.source_comp_id.as_deref(), Some(img_cid.as_str()));
        proj.tracks[0].clips.push(img_clip);

        // 2. Adding a video / GIF clip MUST keep `ClipKind::Media` AND link a `PrimaryMedia` ImageDocument!
        let mut vid_clip = VideoClip {
            id: proj.alloc_id(),
            name: "blackhole.gif".into(),
            path: "/tmp/blackhole.gif".into(),
            is_image: false,
            clip_kind: ClipKind::Media,
            source_width: 640,
            source_height: 360,
            source_fps: 24.0,
            source_frames: 92,
            out_frame: 92,
            ..VideoClip::default()
        };
        let vid_cid = proj.ensure_clip_composition(&mut vid_clip).expect("video clip must get a linked comp");
        assert_eq!(vid_clip.clip_kind, ClipKind::Media);
        assert_eq!(vid_clip.source_comp_id.as_deref(), Some(vid_cid.as_str()));
        let vid_comp = proj.compositions.iter().find(|c| c.comp_id == vid_cid).expect("video comp exists");
        assert!(is_identity_primary_comp(vid_comp), "untouched video comp must hit fast identity path");
        proj.tracks[0].clips.push(vid_clip);

        // Graph validator must accept Media clips with valid `source_comp_id`
        assert!(crate::project_io::validate_nle_graph(&proj, None).is_ok());

        // Adding an effect to the linked video comp makes `is_identity_primary_comp` false so it renders live!
        let vc_mut = proj.compositions.iter_mut().find(|c| c.comp_id == vid_cid).unwrap();
        vc_mut.layers[0].effects.push(EffectLayer::new(777, EffectKind::Dither));
        assert!(!is_identity_primary_comp(vc_mut));
    }

    #[test]
    fn zoomed_out_stage_is_pitch_black_and_ttf_text_renders() {
        // 1. Empty NLE canvas must be pitch black [0, 0, 0, 255] so Bayer dithering produces zero border dots!
        let proj = NleProject {
            width: 64,
            height: 64,
            ..NleProject::default()
        };
        let cfg = RenderConfig::default();
        let mut vc = HashMap::new();
        let mut ic = HashMap::new();
        let mut st = HashMap::new();
        let (raw, w, h) = composite_nle_frame_full(&proj, 0, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        assert_eq!((w, h), (64, 64));
        assert!(
            raw.chunks_exact(4).all(|px| px == [0, 0, 0, 255]),
            "NLE stage background must be pitch black [0,0,0,255]"
        );

        // 2. Both TrueType/OpenType font catalog and Pixel 5x7 rasterize non-empty glyphs cleanly
        let fonts = crate::compositor::list_available_fonts();
        assert!(fonts.iter().any(|f| f.id == "Pixel 5x7"));
        assert!(fonts.iter().any(|f| !f.path.is_empty()), "at least one TTF/OTF font discovered");
        let ttf_rgba = render_text_rgba_with_font(
            240, 120, "KIRA", "", 64.0, [255, 255, 255, 255], "center", 2.0, 1.25, 2.0, [0, 0, 0, 255], 2.0, [0, 0, 0, 0],
        );
        let px_rgba = render_text_rgba_with_font(
            240, 120, "KIRA", "Pixel 5x7", 64.0, [255, 255, 255, 255], "center", 2.0, 1.25, 2.0, [0, 0, 0, 255], 2.0, [0, 0, 0, 0],
        );
        assert!(ttf_rgba.chunks_exact(4).any(|p| p[3] > 128), "TTF text must render visible pixels");
        assert!(px_rgba.chunks_exact(4).any(|p| p[3] > 128), "Pixel 5x7 text must render visible pixels");
        assert_ne!(ttf_rgba, px_rgba, "TTF font rendering must differ from 5x7 bitmap fallback");
    }

    #[test]
    fn resize_stage_preserves_media_pixel_dimensions_1_to_1() {
        let mut proj = NleProject {
            width: 1040,
            height: 600,
            ..NleProject::default()
        };
        let mut vid_clip = VideoClip {
            id: proj.alloc_id(),
            name: "clip.gif".into(),
            path: "/tmp/clip.gif".into(),
            is_image: false,
            clip_kind: ClipKind::Media,
            source_width: 1040,
            source_height: 600,
            source_fps: 24.0,
            source_frames: 92,
            out_frame: 92,
            ..VideoClip::default()
        };
        let cid = proj.ensure_clip_composition(&mut vid_clip).unwrap();
        proj.tracks[0].clips.push(vid_clip);

        // Resize stage 1040x600 -> 1920x1080 with keep_media_size=true
        let (nw, nh) = proj.resize_stage(1920, 1080, true, Some(&cid));
        assert_eq!((nw, nh), (1920, 1080));
        assert!(proj.lock_canvas);
        let c1 = proj.compositions.iter().find(|c| c.comp_id == cid).unwrap();
        assert_eq!((c1.canvas_width, c1.canvas_height), (1920, 1080));
        // fit_scale(1920,1080,1040,600) = min(1920/1040, 1080/600) = 1.80 -> scale_x = 1/1.80
        let sx1 = c1.layers[0].transform.scale_x;
        let rendered_w1 = 1040.0 * (1920.0_f32 / 1040.0).min(1080.0_f32 / 600.0) * sx1;
        let rendered_h1 = 600.0 * (1920.0_f32 / 1040.0).min(1080.0_f32 / 600.0) * sx1;
        assert!((rendered_w1 - 1040.0).abs() < 0.1 && (rendered_h1 - 600.0).abs() < 0.1);

        // Resize stage 1920x1080 -> 1080x1920 (9:16 vertical) and back to 1040x600 -> exact 1.0 round-trip!
        proj.resize_stage(1080, 1920, true, Some(&cid));
        let c2 = proj.compositions.iter().find(|c| c.comp_id == cid).unwrap();
        let fit2 = (1080.0_f32 / 1040.0).min(1920.0_f32 / 600.0);
        assert!((1040.0 * fit2 * c2.layers[0].transform.scale_x - 1040.0).abs() < 0.1);

        proj.resize_stage(1040, 600, true, Some(&cid));
        let c3 = proj.compositions.iter().find(|c| c.comp_id == cid).unwrap();
        assert!((c3.layers[0].transform.scale_x - 1.0).abs() < 1e-4);
    }

    #[test]
    fn clip_opacity_keyframes_interpolate_and_render() {
        let mut proj = NleProject {
            width: 16,
            height: 16,
            ..NleProject::default()
        };
        let mut clip = VideoClip {
            id: proj.alloc_id(),
            name: "White".into(),
            clip_kind: ClipKind::Solid,
            solid_color: [255, 255, 255, 255],
            in_frame: 0,
            out_frame: 20,
            source_frames: 20,
            opacity: 1.0,
            keyframes: vec![crate::keyframes::KeyframeTrack {
                param: "opacity".into(),
                keyframes: vec![
                    crate::keyframes::Keyframe {
                        frame: 0,
                        value: 0.0,
                        easing: crate::keyframes::Easing::Linear,
                        bezier: [0.42, 0.0, 0.58, 1.0],
                    },
                    crate::keyframes::Keyframe {
                        frame: 10,
                        value: 1.0,
                        easing: crate::keyframes::Easing::Linear,
                        bezier: [0.42, 0.0, 0.58, 1.0],
                    },
                ],
            }],
            ..VideoClip::default()
        };
        assert!((clip.eval_opacity(0) - 0.0).abs() < 1e-4);
        assert!((clip.eval_opacity(5) - 0.5).abs() < 1e-4);
        assert!((clip.eval_opacity(10) - 1.0).abs() < 1e-4);
        clip.timeline_start = 0;
        proj.tracks[0].clips.push(clip);

        let cfg = RenderConfig::default();
        let mut vc = HashMap::new();
        let mut ic = HashMap::new();
        let mut st = HashMap::new();
        let (f0, _, _) = composite_nle_frame_full(&proj, 0, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        let (f5, _, _) = composite_nle_frame_full(&proj, 5, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        let (f10, _, _) = composite_nle_frame_full(&proj, 10, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        assert_eq!(f0[0], 0, "Frame 0 opacity 0.0 should stay black");
        assert!(f5[0] > 100 && f5[0] < 220, "Frame 5 opacity 0.5 should blend mid-gray (got {})", f5[0]);
        assert_eq!(f10[0], 255, "Frame 10 opacity 1.0 should be full white");
    }

    #[test]
    fn precomp_isolates_adjustment_layer_from_lower_outer_tracks() {
        let mut proj = NleProject {
            width: 32,
            height: 32,
            ..NleProject::default()
        };
        // Outer V1: full-frame pure RED [255, 0, 0, 255]
        let bg_red = VideoClip {
            id: proj.alloc_id(),
            name: "Outer Red".into(),
            clip_kind: ClipKind::Solid,
            solid_color: [255, 0, 0, 255],
            in_frame: 0,
            out_frame: 20,
            source_frames: 20,
            ..VideoClip::default()
        };
        proj.tracks[0].clips.push(bg_red);

        // Inside Precomp:
        //   Inner V1: half-size centered BLUE [0, 0, 255, 255] (leaves outer corners transparent!)
        //   Inner V2: Adjustment Layer with Invert effect (should invert inner blue -> yellow, NOT outer red!)
        let inner_blue = VideoClip {
            id: proj.alloc_id(),
            name: "Inner Blue".into(),
            clip_kind: ClipKind::Solid,
            solid_color: [0, 0, 255, 255],
            scale: 0.5,
            in_frame: 0,
            out_frame: 20,
            source_frames: 20,
            ..VideoClip::default()
        };
        let mut adj_fx = EffectLayer::new(proj.alloc_id(), EffectKind::ColorGrade);
        adj_fx.params.insert("hue_shift".into(), 180.0); // Blue -> Yellow (red stays red if untouched!)
        let inner_adj = VideoClip {
            id: proj.alloc_id(),
            name: "Inner Adj".into(),
            clip_kind: ClipKind::Adjustment,
            in_frame: 0,
            out_frame: 20,
            source_frames: 20,
            effects: vec![adj_fx],
            ..VideoClip::default()
        };
        let mut inner_t1 = VideoTrack {
            id: proj.alloc_id(),
            name: "Inner V1".into(),
            ..VideoTrack::default()
        };
        inner_t1.clips.push(inner_blue);
        let mut inner_t2 = VideoTrack {
            id: proj.alloc_id(),
            name: "Inner V2".into(),
            ..VideoTrack::default()
        };
        inner_t2.clips.push(inner_adj);

        let precomp = VideoClip {
            id: proj.alloc_id(),
            name: "Pre-Comp".into(),
            clip_kind: ClipKind::Precomp,
            in_frame: 0,
            out_frame: 20,
            source_frames: 20,
            nested_tracks: vec![inner_t1, inner_t2],
            ..VideoClip::default()
        };
        let mut outer_t2 = VideoTrack {
            id: proj.alloc_id(),
            name: "V2".into(),
            ..VideoTrack::default()
        };
        outer_t2.clips.push(precomp);
        proj.tracks.push(outer_t2);

        let cfg = RenderConfig::default();
        let mut vc = HashMap::new();
        let mut ic = HashMap::new();
        let mut st = HashMap::new();
        let (raw, w, h) = composite_nle_frame_full(&proj, 0, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        assert_eq!((w, h), (32, 32));
        // Outer corner (2, 2): MUST remain pure RED [255, 0, 0] — unaffected by Precomp's Adjustment Layer!
        let corner = ((2 * 32 + 2) * 4) as usize;
        assert!(
            raw[corner] > 240 && raw[corner + 1] < 15 && raw[corner + 2] < 15,
            "Outer V1 pixel must stay pure red, got {:?}",
            &raw[corner..corner + 4]
        );
        // Center (16, 16): inner blue shifted 180 deg by inner Adjustment -> yellow [~170, ~170, 0]
        let center = ((16 * 32 + 16) * 4) as usize;
        assert!(
            raw[center] > 140 && raw[center + 1] > 140 && raw[center + 2] < 40,
            "Inner Precomp pixel must be hue-shifted from blue to yellow, got {:?}",
            &raw[center..center + 4]
        );
    }

    #[test]
    fn clip_disabled_is_skipped() {
        // Backward-compatibility: legacy JSON without `enabled` must default to `enabled = true`
        let legacy: VideoClip = serde_json::from_str(r#"{"id":7,"name":"Legacy"}"#).expect("legacy json deserializes");
        assert!(legacy.enabled, "omitted enabled field must default to true");

        let mut proj = NleProject {
            width: 16,
            height: 16,
            ..NleProject::default()
        };
        let white_disabled = VideoClip {
            id: proj.alloc_id(),
            name: "Disabled White".into(),
            clip_kind: ClipKind::Solid,
            solid_color: [255, 255, 255, 255],
            in_frame: 0,
            out_frame: 20,
            source_frames: 20,
            enabled: false,
            ..VideoClip::default()
        };
        proj.tracks[0].clips.push(white_disabled);

        let cfg = RenderConfig::default();
        let mut vc = HashMap::new();
        let mut ic = HashMap::new();
        let mut st = HashMap::new();
        let (raw, _, _) = composite_nle_frame_full(&proj, 0, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        assert!(
            raw.chunks_exact(4).all(|px| px == [0, 0, 0, 255]),
            "disabled clip must be skipped and leave pitch-black stage"
        );

        // Re-enabling renders full white
        proj.tracks[0].clips[0].enabled = true;
        let (raw_on, _, _) = composite_nle_frame_full(&proj, 0, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        assert_eq!(&raw_on[0..4], &[255, 255, 255, 255]);
    }

    #[test]
    fn clip_loop_media_wraps_source_frames() {
        let rate = Rate::new(30, 1);
        let mut clip = VideoClip {
            id: 21,
            clip_kind: ClipKind::Media,
            is_image: false,
            source_fps: 30.0,
            source_frames: 10,
            timeline_start: 0,
            in_frame: 0,
            out_frame: 30, // Stretched 3x past 10-frame source
            loop_media: true,
            ..VideoClip::default()
        };
        assert_eq!(clip.timeline_duration_at(rate), 30);
        for f in 0..30u32 {
            let (sf, _pts, rel, dur) = clip
                .source_frame_at_rate(f, rate)
                .expect("stretched looping clip must cover all 30 frames");
            assert_eq!(dur, 30);
            assert_eq!(rel, f);
            assert_eq!(sf, f % 10, "frame {f} should wrap to {}", f % 10);
        }
        assert!(clip.source_frame_at_rate(30, rate).is_none());

        // Reverse looping wraps seamlessly backwards (9, 8, ..., 0, 9, ...)
        clip.reverse = true;
        assert_eq!(clip.source_frame_at_rate(0, rate).unwrap().0, 9);
        assert_eq!(clip.source_frame_at_rate(9, rate).unwrap().0, 0);
        assert_eq!(clip.source_frame_at_rate(10, rate).unwrap().0, 9);

        // With loop_media = false, stretching past source_frames clamps to last valid frame (9)
        clip.reverse = false;
        clip.loop_media = false;
        assert_eq!(clip.source_frame_at_rate(15, rate).unwrap().0, 9);
    }

    #[test]
    fn clip_parenting_with_null_moves_child() {
        assert_eq!(serde_json::to_string(&ClipKind::Null).unwrap(), "\"null\"");

        let mut proj = NleProject {
            width: 32,
            height: 32,
            ..NleProject::default()
        };
        let null_id = proj.alloc_id();
        let child_id = proj.alloc_id();

        // Null parent on V2 shifted right by +0.25 (8 px) and down by +0.25 (8 px), scaling child 1x
        let null_parent = VideoClip {
            id: null_id,
            name: "Null Controller".into(),
            clip_kind: ClipKind::Null,
            pos_x: 0.25,
            pos_y: 0.25,
            in_frame: 0,
            out_frame: 20,
            source_frames: 20,
            ..VideoClip::default()
        };
        // Small 8x8 white solid (`scale = 0.25`) centered at local (0, 0), parented to `null_id`
        let child_solid = VideoClip {
            id: child_id,
            name: "Child Square".into(),
            clip_kind: ClipKind::Solid,
            solid_color: [255, 255, 255, 255],
            scale: 0.25,
            parent_clip_id: Some(null_id),
            in_frame: 0,
            out_frame: 20,
            source_frames: 20,
            ..VideoClip::default()
        };
        proj.tracks[0].clips.push(child_solid);
        let mut t2 = VideoTrack {
            id: proj.alloc_id(),
            name: "V2".into(),
            ..VideoTrack::default()
        };
        t2.clips.push(null_parent);
        proj.tracks.push(t2);

        let cfg = RenderConfig::default();
        let mut vc = HashMap::new();
        let mut ic = HashMap::new();
        let mut st = HashMap::new();
        let (raw, _, _) = composite_nle_frame_full(&proj, 0, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);

        // Original center (16, 16) should now be black because child moved to (24, 24)!
        let old_center = ((16 * 32 + 16) * 4) as usize;
        assert_eq!(raw[old_center], 0, "original center must be black after parent shift");
        // New center (24, 24) must be bright white
        let new_center = ((24 * 32 + 24) * 4) as usize;
        assert!(
            raw[new_center] > 240,
            "parented child must move to (24, 24), got {:?}",
            &raw[new_center..new_center + 4]
        );

        // Verify cycle-safety (parent -> child -> parent terminates cleanly!)
        proj.tracks[1].clips[0].parent_clip_id = Some(child_id);
        let tf = resolve_world_transform(&proj.tracks[0].clips[0], &proj.tracks, 0.0);
        assert!(tf.pos_x.is_finite() && tf.pos_y.is_finite());
    }

    #[test]
    fn clip_track_matte_alpha_and_luma() {
        let mut proj = NleProject {
            width: 32,
            height: 32,
            ..NleProject::default()
        };
        // V1: full-frame pure RED [255, 0, 0, 255] with alpha track matte
        let red_clip = VideoClip {
            id: proj.alloc_id(),
            name: "Base Red".into(),
            clip_kind: ClipKind::Solid,
            solid_color: [255, 0, 0, 255],
            in_frame: 0,
            out_frame: 20,
            source_frames: 20,
            track_matte_mode: "alpha".into(),
            ..VideoClip::default()
        };
        proj.tracks[0].clips.push(red_clip);

        // V2: half-size centered WHITE [255, 255, 255, 255] (center opaque, corners transparent)
        let matte_clip = VideoClip {
            id: proj.alloc_id(),
            name: "Matte Shape".into(),
            clip_kind: ClipKind::Solid,
            solid_color: [255, 255, 255, 255],
            scale: 0.5,
            in_frame: 0,
            out_frame: 20,
            source_frames: 20,
            ..VideoClip::default()
        };
        let mut t2 = VideoTrack {
            id: proj.alloc_id(),
            name: "V2".into(),
            ..VideoTrack::default()
        };
        t2.clips.push(matte_clip);
        proj.tracks.push(t2);

        let cfg = RenderConfig::default();
        let mut vc = HashMap::new();
        let mut ic = HashMap::new();
        let mut st = HashMap::new();
        let corner = ((2 * 32 + 2) * 4) as usize;
        let center = ((16 * 32 + 16) * 4) as usize;

        // 1. Alpha matte: center shows RED (V2 white NOT drawn directly!), corner stays black
        let (alpha_out, _, _) = composite_nle_frame_full(&proj, 0, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        assert!(
            alpha_out[center] > 240 && alpha_out[center + 1] < 10 && alpha_out[center + 2] < 10,
            "alpha matte center must be pure red (matte track must not draw directly), got {:?}",
            &alpha_out[center..center + 4]
        );
        assert_eq!(&alpha_out[corner..corner + 4], &[0, 0, 0, 255], "alpha matte corner must be masked out");

        // 2. Alpha inverted matte: corner shows RED, center stays black
        proj.tracks[0].clips[0].track_matte_mode = "alpha_inverted".into();
        let (inv_out, _, _) = composite_nle_frame_full(&proj, 0, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        assert!(inv_out[corner] > 240 && inv_out[corner + 1] < 10, "alpha_inverted corner must be red");
        assert_eq!(&inv_out[center..center + 4], &[0, 0, 0, 255], "alpha_inverted center must be masked out");

        // 3. Luma matte with mid-gray full-frame matte [128, 128, 128, 255]: dims red to ~50%
        proj.tracks[0].clips[0].track_matte_mode = "luma".into();
        proj.tracks[1].clips[0].scale = 1.0;
        proj.tracks[1].clips[0].solid_color = [128, 128, 128, 255];
        let (luma_out, _, _) = composite_nle_frame_full(&proj, 0, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        assert!(
            luma_out[center] > 100 && luma_out[center] < 220 && luma_out[center + 1] < 10,
            "luma matte should dim red proportionally to gray luma, got {:?}",
            &luma_out[center..center + 4]
        );

        // 4. Luma inverted with pure white matte: completely masks out V1 red
        proj.tracks[0].clips[0].track_matte_mode = "luma_inverted".into();
        proj.tracks[1].clips[0].solid_color = [255, 255, 255, 255];
        let (luma_inv_out, _, _) = composite_nle_frame_full(&proj, 0, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        assert_eq!(&luma_inv_out[center..center + 4], &[0, 0, 0, 255]);
    }

    #[test]
    fn clip_motion_blur_blends_moving_keyframes() {
        let mut proj = NleProject {
            width: 64,
            height: 16,
            ..NleProject::default()
        };
        let moving = VideoClip {
            id: proj.alloc_id(),
            name: "Fast Mover".into(),
            clip_kind: ClipKind::Solid,
            solid_color: [255, 255, 255, 255],
            scale: 0.25,
            in_frame: 0,
            out_frame: 10,
            source_frames: 10,
            motion_blur: false,
            keyframes: vec![KeyframeTrack {
                param: "pos_x".into(),
                keyframes: vec![
                    Keyframe {
                        frame: 0,
                        value: -0.4,
                        easing: Easing::Linear,
                        bezier: [0.42, 0.0, 0.58, 1.0],
                    },
                    Keyframe {
                        frame: 2,
                        value: 0.4,
                        easing: Easing::Linear,
                        bezier: [0.42, 0.0, 0.58, 1.0],
                    },
                ],
            }],
            ..VideoClip::default()
        };
        proj.tracks[0].clips.push(moving);

        let cfg = RenderConfig::default();
        let mut vc = HashMap::new();
        let mut ic = HashMap::new();
        let mut st = HashMap::new();

        // Render frame 1 without motion blur (sharp box)
        let (sharp, _, _) = composite_nle_frame_full(&proj, 1, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        // Enable motion blur and render frame 1 (5 shutter samples across [0.75, 1.25])
        proj.tracks[0].clips[0].motion_blur = true;
        let (blurred, _, _) = composite_nle_frame_full(&proj, 1, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);

        assert_ne!(sharp, blurred, "motion blur on fast keyframed clip must differ from unblurred frame");

        // Along center row y=8, blurred frame must have intermediate semi-blended trail pixels and wider lit span
        let row_y = 8usize;
        let sharp_lit = (0..64usize).filter(|&x| sharp[(row_y * 64 + x) * 4] > 0).count();
        let blur_lit = (0..64usize).filter(|&x| blurred[(row_y * 64 + x) * 4] > 0).count();
        let blur_mid = (0..64usize)
            .filter(|&x| {
                let r = blurred[(row_y * 64 + x) * 4];
                r > 10 && r < 245
            })
            .count();
        assert!(
            blur_lit > sharp_lit,
            "motion blur must widen lit horizontal footprint (sharp={sharp_lit}, blurred={blur_lit})"
        );
        assert!(
            blur_mid >= 4,
            "motion blur must produce blended intermediate trail pixels (got {blur_mid})"
        );
    }
}
