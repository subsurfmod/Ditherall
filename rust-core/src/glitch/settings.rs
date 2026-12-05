// SPDX-License-Identifier: GPL-3.0-or-later
//! Versioned schema, capability declarations, validation, and legacy migration
//! for Undithered's Advanced Glitch & Signal Corruption system (`G-002`, §2, §3.3, §17.3).

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::nle::{BlendMode, EffectKind, EffectLayer};
use crate::signal::FieldBinding;

pub const GLITCH_GROUP_SCHEMA_VERSION: u32 = 1;
pub const GLITCH_MODULE_SCHEMA_VERSION: u32 = 1;
pub const MAX_GLITCH_MODULES: usize = 64;
pub const MAX_GLITCH_EVENT_TRACKS: usize = 32;
pub const MAX_GLITCH_EVENTS_PER_TRACK: usize = 1024;
pub const MAX_GLITCH_REGIONS: usize = 4096;
pub const MAX_HISTORY_DELAY_FRAMES: u32 = 120;

/// Module capability flags (§2.1) — metadata drives UI visibility, diagnostics, and scheduling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GlitchCapability {
    ImageLinear,
    Emission,
    Mask,
    FieldScalar,
    FieldVec2,
    RegionIds,
    Geometry,
    HistoryRead,
    Stateful,
    FrameRandomAccess,
    Gpu,
    Cpu,
    TwoInput,
    TextLayout,
    Animatable,
    TileSafe,
    NeedsFullFrame,
}

/// Complete catalog of all 26 core module kinds + optional Codec Lab + Unknown placeholder (§2, §17.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GlitchModuleKind {
    LegacySlice,
    Fragment,
    BlockDamage,
    SignalInject,
    ChannelDesync,
    PixelStream,
    Static,
    Overload,
    SourceGate,
    Disintegrate,
    Residual,
    EventDriver,
    FailureSequence,
    PixelSort,
    TimeFragments,
    PacketLoss,
    MotionDamage,
    RasterDamage,
    Compression,
    BitDamage,
    SpectralDamage,
    DisplayFailure,
    GlyphDamage,
    Diagnostics,
    FragmentReveal,
    Transition,
    CodecExperiment,
    #[serde(other)]
    Unknown,
}

impl GlitchModuleKind {
    pub const ALL: &'static [GlitchModuleKind] = &[
        GlitchModuleKind::LegacySlice,
        GlitchModuleKind::Fragment,
        GlitchModuleKind::BlockDamage,
        GlitchModuleKind::SignalInject,
        GlitchModuleKind::ChannelDesync,
        GlitchModuleKind::PixelStream,
        GlitchModuleKind::Static,
        GlitchModuleKind::Overload,
        GlitchModuleKind::SourceGate,
        GlitchModuleKind::Disintegrate,
        GlitchModuleKind::Residual,
        GlitchModuleKind::EventDriver,
        GlitchModuleKind::FailureSequence,
        GlitchModuleKind::PixelSort,
        GlitchModuleKind::TimeFragments,
        GlitchModuleKind::PacketLoss,
        GlitchModuleKind::MotionDamage,
        GlitchModuleKind::RasterDamage,
        GlitchModuleKind::Compression,
        GlitchModuleKind::BitDamage,
        GlitchModuleKind::SpectralDamage,
        GlitchModuleKind::DisplayFailure,
        GlitchModuleKind::GlyphDamage,
        GlitchModuleKind::Diagnostics,
        GlitchModuleKind::FragmentReveal,
        GlitchModuleKind::Transition,
        GlitchModuleKind::CodecExperiment,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::LegacySlice => "legacy_slice",
            Self::Fragment => "fragment",
            Self::BlockDamage => "block_damage",
            Self::SignalInject => "signal_inject",
            Self::ChannelDesync => "channel_desync",
            Self::PixelStream => "pixel_stream",
            Self::Static => "static",
            Self::Overload => "overload",
            Self::SourceGate => "source_gate",
            Self::Disintegrate => "disintegrate",
            Self::Residual => "residual",
            Self::EventDriver => "event_driver",
            Self::FailureSequence => "failure_sequence",
            Self::PixelSort => "pixel_sort",
            Self::TimeFragments => "time_fragments",
            Self::PacketLoss => "packet_loss",
            Self::MotionDamage => "motion_damage",
            Self::RasterDamage => "raster_damage",
            Self::Compression => "compression",
            Self::BitDamage => "bit_damage",
            Self::SpectralDamage => "spectral_damage",
            Self::DisplayFailure => "display_failure",
            Self::GlyphDamage => "glyph_damage",
            Self::Diagnostics => "diagnostics",
            Self::FragmentReveal => "fragment_reveal",
            Self::Transition => "transition",
            Self::CodecExperiment => "codec_experiment",
            Self::Unknown => "unknown",
        }
    }

    pub fn from_id(s: &str) -> Self {
        match s {
            "legacy_slice" => Self::LegacySlice,
            "fragment" => Self::Fragment,
            "block_damage" => Self::BlockDamage,
            "signal_inject" => Self::SignalInject,
            "channel_desync" => Self::ChannelDesync,
            "pixel_stream" => Self::PixelStream,
            "static" => Self::Static,
            "overload" => Self::Overload,
            "source_gate" => Self::SourceGate,
            "disintegrate" => Self::Disintegrate,
            "residual" => Self::Residual,
            "event_driver" => Self::EventDriver,
            "failure_sequence" => Self::FailureSequence,
            "pixel_sort" => Self::PixelSort,
            "time_fragments" => Self::TimeFragments,
            "packet_loss" => Self::PacketLoss,
            "motion_damage" => Self::MotionDamage,
            "raster_damage" => Self::RasterDamage,
            "compression" => Self::Compression,
            "bit_damage" => Self::BitDamage,
            "spectral_damage" => Self::SpectralDamage,
            "display_failure" => Self::DisplayFailure,
            "glyph_damage" => Self::GlyphDamage,
            "diagnostics" => Self::Diagnostics,
            "fragment_reveal" => Self::FragmentReveal,
            "transition" => Self::Transition,
            "codec_experiment" => Self::CodecExperiment,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::LegacySlice => "Legacy Slice",
            Self::Fragment => "Directional Fragmentation",
            Self::BlockDamage => "Macroblock Damage",
            Self::SignalInject => "Synthetic Signal Injection",
            Self::ChannelDesync => "Channel Desynchronization",
            Self::PixelStream => "Pixel Stretch & Signal Stream",
            Self::Static => "Correlated Electronic Static",
            Self::Overload => "Signal Saturation & Overload",
            Self::SourceGate => "Source Visibility / Blackout",
            Self::Disintegrate => "Signal Disintegration",
            Self::Residual => "Residual Signal Bursts",
            Self::EventDriver => "Glitch Events",
            Self::FailureSequence => "Failure & Recovery",
            Self::PixelSort => "Pixel Sorting / Data Smear",
            Self::TimeFragments => "Temporal Fragmentation",
            Self::PacketLoss => "Packet-loss Propagation",
            Self::MotionDamage => "Motion-vector Datamosh",
            Self::RasterDamage => "Raster Address & Sync Failure",
            Self::Compression => "DCT / Predictive Damage",
            Self::BitDamage => "Bit-plane Corruption",
            Self::SpectralDamage => "Frequency Corruption",
            Self::DisplayFailure => "Virtual Display Failure",
            Self::GlyphDamage => "HUD & Glyph Corruption",
            Self::Diagnostics => "Diagnostic Graphics",
            Self::FragmentReveal => "Fragment Reveal",
            Self::Transition => "Two-source Glitch Transition",
            Self::CodecExperiment => "Codec Lab (Offline)",
            Self::Unknown => "Unknown Module (Placeholder)",
        }
    }

    pub fn domain(self) -> &'static str {
        match self {
            Self::LegacySlice => "Compatibility",
            Self::Fragment => "Region sampling",
            Self::BlockDamage => "Region / time",
            Self::SignalInject => "Generated emission",
            Self::ChannelDesync => "Channels / time",
            Self::PixelStream => "Coordinates",
            Self::Static => "Field synthesis",
            Self::Overload => "Color / emission",
            Self::SourceGate => "Composite",
            Self::Disintegrate => "Masks / emission",
            Self::Residual => "Procedural / time",
            Self::EventDriver | Self::FailureSequence => "Control / timeline",
            Self::PixelSort => "Data smear",
            Self::TimeFragments => "History sampling",
            Self::PacketLoss => "Stateful blocks",
            Self::MotionDamage => "Motion vectors",
            Self::RasterDamage => "Coordinate / signal",
            Self::Compression => "DCT / DPCM",
            Self::BitDamage => "Integer representation",
            Self::SpectralDamage => "Frequency domain",
            Self::DisplayFailure => "Virtual display",
            Self::GlyphDamage => "Text / HUD",
            Self::Diagnostics => "Vector / graphics",
            Self::FragmentReveal => "Source mask / reveal",
            Self::Transition => "Two-source transition",
            Self::CodecExperiment => "External codec lab",
            Self::Unknown => "Unsupported",
        }
    }

    pub fn is_stateful(self) -> bool {
        matches!(
            self,
            Self::TimeFragments | Self::PacketLoss | Self::MotionDamage
        )
    }

    pub fn uses_history(self) -> bool {
        matches!(
            self,
            Self::TimeFragments
                | Self::PacketLoss
                | Self::MotionDamage
                | Self::ChannelDesync
                | Self::BlockDamage
                | Self::PixelStream
                | Self::BitDamage
        )
    }

    pub fn capabilities(self) -> Vec<GlitchCapability> {
        use GlitchCapability::*;
        match self {
            Self::LegacySlice => vec![ImageLinear, FrameRandomAccess, Cpu, Animatable, TileSafe],
            Self::Fragment => vec![ImageLinear, Mask, RegionIds, FieldVec2, FrameRandomAccess, Gpu, Cpu, Animatable, TileSafe],
            Self::BlockDamage => vec![ImageLinear, Mask, RegionIds, HistoryRead, FrameRandomAccess, Gpu, Cpu, Animatable, TileSafe],
            Self::SignalInject => vec![ImageLinear, Emission, Mask, RegionIds, FieldScalar, FrameRandomAccess, Gpu, Cpu, Animatable, TileSafe],
            Self::ChannelDesync => vec![ImageLinear, Mask, HistoryRead, FrameRandomAccess, Gpu, Cpu, Animatable, TileSafe],
            Self::PixelStream => vec![ImageLinear, Emission, Mask, FieldVec2, HistoryRead, FrameRandomAccess, Gpu, Cpu, Animatable, NeedsFullFrame],
            Self::Static => vec![ImageLinear, Emission, Mask, FieldScalar, FrameRandomAccess, Gpu, Cpu, Animatable, TileSafe],
            Self::Overload => vec![ImageLinear, Emission, Mask, FieldScalar, FrameRandomAccess, Gpu, Cpu, Animatable, TileSafe],
            Self::SourceGate => vec![ImageLinear, Emission, Mask, FrameRandomAccess, Gpu, Cpu, Animatable, TileSafe],
            Self::Disintegrate => vec![ImageLinear, Emission, Mask, RegionIds, FrameRandomAccess, Cpu, Animatable, TileSafe],
            Self::Residual => vec![ImageLinear, Emission, Mask, FrameRandomAccess, Cpu, Animatable, TileSafe],
            Self::EventDriver | Self::FailureSequence => vec![FieldScalar, FrameRandomAccess, Cpu, Animatable],
            Self::PixelSort => vec![ImageLinear, Mask, FrameRandomAccess, Cpu, Animatable, NeedsFullFrame],
            Self::TimeFragments => vec![ImageLinear, Mask, RegionIds, HistoryRead, Stateful, Cpu, Animatable, NeedsFullFrame],
            Self::PacketLoss => vec![ImageLinear, Mask, RegionIds, HistoryRead, Stateful, Cpu, Animatable, NeedsFullFrame],
            Self::MotionDamage => vec![ImageLinear, Mask, FieldVec2, HistoryRead, Stateful, Cpu, Animatable, NeedsFullFrame],
            Self::RasterDamage => vec![ImageLinear, Mask, FrameRandomAccess, Cpu, Animatable, NeedsFullFrame],
            Self::Compression => vec![ImageLinear, Mask, RegionIds, FrameRandomAccess, Cpu, Animatable, NeedsFullFrame],
            Self::BitDamage => vec![ImageLinear, Mask, HistoryRead, FrameRandomAccess, Cpu, Animatable, TileSafe],
            Self::SpectralDamage => vec![ImageLinear, Mask, FrameRandomAccess, Gpu, Cpu, Animatable, NeedsFullFrame],
            Self::DisplayFailure => vec![ImageLinear, Emission, Mask, FrameRandomAccess, Cpu, Animatable, NeedsFullFrame],
            Self::GlyphDamage => vec![ImageLinear, Mask, Geometry, TextLayout, FrameRandomAccess, Cpu, Animatable, NeedsFullFrame],
            Self::Diagnostics => vec![ImageLinear, Emission, Geometry, FrameRandomAccess, Cpu, Animatable, TileSafe],
            Self::FragmentReveal => vec![ImageLinear, Emission, Mask, RegionIds, FrameRandomAccess, Cpu, Animatable, TileSafe],
            Self::Transition => vec![ImageLinear, Emission, TwoInput, HistoryRead, FrameRandomAccess, Cpu, Animatable, NeedsFullFrame],
            Self::CodecExperiment => vec![ImageLinear, Cpu, NeedsFullFrame],
            Self::Unknown => vec![],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventClock {
    Source,
    ClipLocal,
    Composition,
    Project,
}

impl Default for EventClock {
    fn default() -> Self {
        Self::Source
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimingMode {
    Manual,
    Events,
    Sequence,
}

impl Default for TimingMode {
    fn default() -> Self {
        Self::Manual
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RandomMode {
    Static,
    Event,
    Hold,
    Frame,
    Periodic,
}

impl Default for RandomMode {
    fn default() -> Self {
        Self::Event
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordSpace {
    Source,
    Layer,
    Composition,
}

impl Default for CoordSpace {
    fn default() -> Self {
        Self::Layer
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SampleFilter {
    Nearest,
    Linear,
}

impl Default for SampleFilter {
    fn default() -> Self {
        Self::Nearest
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgePolicy {
    Clamp,
    Wrap,
    Mirror,
    Transparent,
}

impl Default for EdgePolicy {
    fn default() -> Self {
        Self::Clamp
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputView {
    Combined,
    DamageMask,
    Signal,
    Emission,
    Regions,
    FlowDebug,
    BlockState,
}

impl Default for OutputView {
    fn default() -> Self {
        Self::Combined
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InjectionAlphaPolicy {
    GenerateCoverage,
    RespectSourceAlpha,
    SeparateEmission,
}

impl Default for InjectionAlphaPolicy {
    fn default() -> Self {
        Self::GenerateCoverage
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HolePolicy {
    RevealSource,
    RevealLower,
    Black,
    Transparent,
}

impl Default for HolePolicy {
    fn default() -> Self {
        Self::RevealSource
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GlitchBlendMode {
    Replace,
    AddEmission,
    Screen,
    Subtract,
    Over,
}

impl Default for GlitchBlendMode {
    fn default() -> Self {
        Self::Replace
    }
}

/// Editable macro definition on a `GlitchGroup` (§17.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlitchMacroTarget {
    pub module_id: String,
    pub param_id: String,
    pub min_val: f32,
    pub max_val: f32,
    pub weight: f32,
}

impl Default for GlitchMacroTarget {
    fn default() -> Self {
        Self {
            module_id: String::new(),
            param_id: String::new(),
            min_val: 0.0,
            max_val: 1.0,
            weight: 1.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlitchMacro {
    pub id: String,
    pub label: String,
    pub value: f32,
    pub default_value: f32,
    pub targets: Vec<GlitchMacroTarget>,
}

impl Default for GlitchMacro {
    fn default() -> Self {
        Self {
            id: "severity".into(),
            label: "Severity".into(),
            value: 0.5,
            default_value: 0.5,
            targets: Vec::new(),
        }
    }
}

/// Editable stage inside a Failure & Recovery sequence (§4.4).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FailureStage {
    pub id: String,
    pub name: String,
    pub duration_frames: u32,
    pub source_visibility_start: f32,
    pub source_visibility_end: f32,
    pub injected_gain_start: f32,
    pub injected_gain_end: f32,
    pub coverage_start: f32,
    pub coverage_end: f32,
    pub stream_collapse_start: f32,
    pub stream_collapse_end: f32,
    pub dropout_start: f32,
    pub dropout_end: f32,
    pub residual_gain_start: f32,
    pub residual_gain_end: f32,
    pub hud_visibility: f32,
    pub glare_gain: f32,
    pub reset_temporal: bool,
    pub curve: String, // "linear" | "smoothstep" | "step" | "exp_in" | "exp_out"
}

impl Default for FailureStage {
    fn default() -> Self {
        Self {
            id: "stage_1".into(),
            name: "Stable".into(),
            duration_frames: 6,
            source_visibility_start: 1.0,
            source_visibility_end: 1.0,
            injected_gain_start: 0.0,
            injected_gain_end: 0.0,
            coverage_start: 0.0,
            coverage_end: 0.0,
            stream_collapse_start: 0.0,
            stream_collapse_end: 0.0,
            dropout_start: 0.0,
            dropout_end: 0.0,
            residual_gain_start: 0.0,
            residual_gain_end: 0.0,
            hud_visibility: 1.0,
            glare_gain: 0.0,
            reset_temporal: false,
            curve: "linear".into(),
        }
    }
}

/// Reusable module instance inside a `GlitchGroup` (§3.3, §17.3).
/// Unknown future module kinds are retained intact as disabled placeholders (`GLT-063`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlitchModuleInstance {
    pub id: String,
    pub kind: GlitchModuleKind,
    pub version: u32,
    pub name: String,
    pub enabled: bool,
    pub solo: bool,
    pub seed_offset: u32,
    #[serde(deserialize_with = "crate::nle::deserialize_map_or_empty_seq")]
    pub params: HashMap<String, f32>,
    #[serde(deserialize_with = "crate::nle::deserialize_map_or_empty_seq")]
    pub string_params: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub palette_srgb: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_binding: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldBinding>,
    /// Preserved raw kind & JSON payload when deserializing a future/unsupported module (`GLT-063`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_kind_raw: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_raw_json: Option<serde_json::Value>,
}

impl Default for GlitchModuleInstance {
    fn default() -> Self {
        Self::new("mod_inject_01", GlitchModuleKind::SignalInject)
    }
}

impl GlitchModuleInstance {
    pub fn new(id: impl Into<String>, kind: GlitchModuleKind) -> Self {
        let mut params = HashMap::new();
        let mut string_params = HashMap::new();
        let mut palette_srgb = Vec::new();
        populate_module_defaults(kind, &mut params, &mut string_params, &mut palette_srgb);
        Self {
            id: id.into(),
            kind,
            version: GLITCH_MODULE_SCHEMA_VERSION,
            name: kind.label().to_string(),
            enabled: kind != GlitchModuleKind::Unknown,
            solo: false,
            seed_offset: 0,
            params,
            string_params,
            palette_srgb,
            event_binding: None,
            fields: Vec::new(),
            unknown_kind_raw: None,
            unknown_raw_json: None,
        }
    }

    pub fn param(&self, key: &str, fallback: f32) -> f32 {
        self.params
            .get(key)
            .copied()
            .filter(|v| v.is_finite())
            .unwrap_or(fallback)
    }

    pub fn str_param<'a>(&'a self, key: &str, fallback: &'a str) -> &'a str {
        self.string_params
            .get(key)
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback)
    }
}

/// Top-level versioned Advanced Glitch & Signal Corruption group attached to an `EffectLayer` (§3.3, §17.3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlitchGroup {
    pub version: u32,
    pub preset_id: String,
    pub master_mix: f32,
    pub seed: u32,
    pub clock: EventClock,
    pub timing_mode: TimingMode,
    pub reference_extent: [u32; 2],
    pub output_view: OutputView,
    /// Preview-only flash attenuation (NEVER alters export! §0, §18.2).
    pub preview_flash_attenuate: bool,
    pub preview_flash_cap: f32,
    /// Optional Image-workspace reference preview frame (`§4.5`, `§17.4`).
    pub preview_ref_frame: i64,
    /// Optional loop period in frames (0 = non-looping).
    pub loop_period_frames: u32,
    /// Reverse failure sequence curve flag (`§4.4`).
    pub sequence_reverse: bool,
    pub sequence_start_frame: i64,
    pub sequence_time_scale: f32,
    pub modules: Vec<GlitchModuleInstance>,
    pub event_tracks: Vec<super::events::EventTrack>,
    pub failure_stages: Vec<FailureStage>,
    pub macros: Vec<GlitchMacro>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_mask: Option<FieldBinding>,
    /// Optional shared downstream Glare gain multiplier driven by failure sequence / preset.
    pub shared_glare_enabled: bool,
    pub shared_glare_strength: f32,
    pub shared_glare_threshold: f32,
    pub shared_glare_knee: f32,
    pub shared_glare_near_px: f32,
    pub shared_glare_med_px: f32,
    pub shared_glare_wide_px: f32,
}

impl Default for GlitchGroup {
    fn default() -> Self {
        Self {
            version: GLITCH_GROUP_SCHEMA_VERSION,
            preset_id: "cybernetic_interference".into(),
            master_mix: 1.0,
            seed: 4287,
            clock: EventClock::Source,
            timing_mode: TimingMode::Manual,
            reference_extent: [1920, 1080],
            output_view: OutputView::Combined,
            preview_flash_attenuate: false,
            preview_flash_cap: 1.5,
            preview_ref_frame: 0,
            loop_period_frames: 0,
            sequence_reverse: false,
            sequence_start_frame: 0,
            sequence_time_scale: 1.0,
            modules: vec![
                GlitchModuleInstance::new("mod_frag_01", GlitchModuleKind::Fragment),
                GlitchModuleInstance::new("mod_inject_01", GlitchModuleKind::SignalInject),
                GlitchModuleInstance::new("mod_desync_01", GlitchModuleKind::ChannelDesync),
            ],
            event_tracks: Vec::new(),
            failure_stages: Vec::new(),
            macros: Vec::new(),
            group_mask: None,
            shared_glare_enabled: false,
            shared_glare_strength: 0.28,
            shared_glare_threshold: 0.7,
            shared_glare_knee: 0.2,
            shared_glare_near_px: 2.5,
            shared_glare_med_px: 8.0,
            shared_glare_wide_px: 22.0,
        }
    }
}

/// Populate authoritative module default params, string_params, and palette swatches (§2.3, §§5–15).
pub fn populate_module_defaults(
    kind: GlitchModuleKind,
    p: &mut HashMap<String, f32>,
    s: &mut HashMap<String, String>,
    pal: &mut Vec<String>,
) {
    // Common conventions (§2.3)
    p.insert("amount".into(), 1.0);
    p.insert("severity".into(), 0.35);
    p.insert("coverage".into(), 0.25);
    p.insert("hold_frames".into(), 2.0);
    p.insert("feather".into(), 0.0);
    s.insert("random_mode".into(), "event".into());
    s.insert("space".into(), "layer".into());
    s.insert("size_units".into(), "reference_px".into());
    s.insert("sampling".into(), "nearest".into());
    s.insert("edge_mode".into(), "clamp".into());
    s.insert("blend".into(), "replace".into());

    match kind {
        GlitchModuleKind::LegacySlice => {
            p.insert("intensity".into(), 0.45);
            p.insert("slices".into(), 18.0);
            p.insert("rgb_split".into(), 6.0);
            p.insert("lock_seed".into(), 0.0);
            s.insert("direction".into(), "horizontal".into());
            s.insert("slice_op".into(), "shift".into());
            s.insert("seed".into(), "77".into());
        }
        GlitchModuleKind::Fragment => {
            s.insert("layout".into(), "horizontal".into());
            s.insert("fill_mode".into(), "source".into());
            s.insert("transform_mode".into(), "sample_displacement".into());
            p.insert("count".into(), 20.0);
            p.insert("min_thickness".into(), 3.0);
            p.insert("max_thickness".into(), 22.0);
            p.insert("block_w".into(), 32.0);
            p.insert("block_h".into(), 16.0);
            p.insert("angle_deg".into(), 0.0);
            p.insert("center_x".into(), 0.5);
            p.insert("center_y".into(), 0.5);
            p.insert("coverage".into(), 0.20);
            p.insert("clustering".into(), 0.35);
            p.insert("dx".into(), 24.0);
            p.insert("dy".into(), 2.0);
            p.insert("variation".into(), 0.70);
            p.insert("rotation_deg".into(), 0.0);
            p.insert("scale_x".into(), 1.0);
            p.insert("scale_y".into(), 1.0);
            p.insert("shear_x".into(), 0.0);
            p.insert("shear_y".into(), 0.0);
            p.insert("flip_prob".into(), 0.0);
            p.insert("dup_prob".into(), 0.0);
            p.insert("op_invert_w".into(), 0.0);
            p.insert("op_tint_w".into(), 0.0);
            p.insert("op_swap_w".into(), 0.0);
            p.insert("op_pixelate_w".into(), 0.0);
            p.insert("op_erase_w".into(), 0.0);
            p.insert("exact_area_budget".into(), 0.0);
        }
        GlitchModuleKind::BlockDamage => {
            p.insert("block_w".into(), 32.0);
            p.insert("block_h".into(), 16.0);
            p.insert("subblock_size".into(), 0.0);
            p.insert("coverage".into(), 0.18);
            p.insert("severity".into(), 0.50);
            p.insert("clustering".into(), 0.55);
            p.insert("shift_px".into(), 32.0);
            p.insert("w_displace".into(), 0.35);
            p.insert("w_duplicate".into(), 0.25);
            p.insert("w_dropout".into(), 0.20);
            p.insert("w_chroma".into(), 0.20);
            p.insert("w_freeze".into(), 0.0);
            p.insert("w_invert".into(), 0.0);
            p.insert("w_quantize".into(), 0.0);
            p.insert("w_noise".into(), 0.0);
            p.insert("w_scale".into(), 0.0);
            p.insert("w_dct".into(), 0.0);
            p.insert("w_conceal".into(), 0.0);
            p.insert("quant_levels".into(), 6.0);
            s.insert("dropout_fill".into(), "black".into());
            s.insert("conceal_mode".into(), "nearest_neighbor".into());
            s.insert("layout".into(), "rect_grid".into());
        }
        GlitchModuleKind::SignalInject => {
            s.insert("signal_source".into(), "procedural".into());
            s.insert("orientation".into(), "horizontal".into());
            s.insert("distribution".into(), "clustered".into());
            s.insert("hole_policy".into(), "reveal_source".into());
            s.insert("waveform".into(), "pulse".into());
            s.insert("alpha_policy".into(), "generate_coverage".into());
            s.insert("overlap_mode".into(), "over".into());
            p.insert("band_count".into(), 2.0);
            p.insert("center_y".into(), 0.36);
            p.insert("center_jitter".into(), 0.15);
            p.insert("min_thickness".into(), 12.0);
            p.insert("max_thickness".into(), 64.0);
            p.insert("length_frac".into(), 1.0);
            p.insert("edge_jitter".into(), 3.0);
            p.insert("feather".into(), 1.0);
            p.insert("coarse_hole_coverage".into(), 0.18);
            p.insert("hole_w".into(), 40.0);
            p.insert("hole_h".into(), 8.0);
            p.insert("fine_dropout".into(), 0.12);
            p.insert("fine_cell_size".into(), 3.0);
            p.insert("detail_scale".into(), 1.0);
            p.insert("detached_count".into(), 18.0);
            p.insert("detached_min_len".into(), 8.0);
            p.insert("detached_max_len".into(), 60.0);
            p.insert("detached_min_thick".into(), 1.0);
            p.insert("detached_max_thick".into(), 5.0);
            p.insert("detached_spread".into(), 0.20);
            p.insert("vline_count".into(), 0.0);
            p.insert("vline_width".into(), 1.5);
            p.insert("vline_length".into(), 0.60);
            p.insert("carrier_freq".into(), 90.0);
            p.insert("carrier_phase".into(), 0.0);
            p.insert("carrier_contrast".into(), 0.25);
            p.insert("static_amount".into(), 0.25);
            p.insert("white_core".into(), 0.25);
            p.insert("emission_gain".into(), 2.5);
            p.insert("source_attenuation".into(), 0.0);
            p.insert("drift_px_s".into(), 0.0);
            p.insert("angle_deg".into(), 0.0);
            pal.extend([
                "#1734A0".to_string(),
                "#24DDEB".to_string(),
                "#D6FFFF".to_string(),
            ]);
        }
        GlitchModuleKind::ChannelDesync => {
            s.insert("color_domain".into(), "rgb".into());
            s.insert("alpha_policy".into(), "follow_source".into());
            p.insert("r_dx".into(), -2.0);
            p.insert("r_dy".into(), 0.0);
            p.insert("g_dx".into(), 0.0);
            p.insert("g_dy".into(), 0.0);
            p.insert("b_dx".into(), 2.0);
            p.insert("b_dy".into(), 0.0);
            p.insert("r_delay".into(), 0.0);
            p.insert("g_delay".into(), 0.0);
            p.insert("b_delay".into(), 0.0);
            p.insert("r_gain".into(), 1.0);
            p.insert("g_gain".into(), 1.0);
            p.insert("b_gain".into(), 1.0);
            p.insert("r_bias".into(), 0.0);
            p.insert("g_bias".into(), 0.0);
            p.insert("b_bias".into(), 0.0);
            p.insert("r_scale".into(), 1.0);
            p.insert("g_scale".into(), 1.0);
            p.insert("b_scale".into(), 1.0);
            p.insert("r_pixelate".into(), 1.0);
            p.insert("g_pixelate".into(), 1.0);
            p.insert("b_pixelate".into(), 1.0);
            // 3x3 identity cross-talk matrix
            p.insert("m00".into(), 1.0);
            p.insert("m01".into(), 0.0);
            p.insert("m02".into(), 0.0);
            p.insert("m10".into(), 0.0);
            p.insert("m11".into(), 1.0);
            p.insert("m12".into(), 0.0);
            p.insert("m20".into(), 0.0);
            p.insert("m21".into(), 0.0);
            p.insert("m22".into(), 1.0);
            p.insert("region_only".into(), 0.0);
            p.insert("coverage".into(), 1.0);
            p.insert("quant_bits".into(), 0.0);
            p.insert("r_mute".into(), 0.0);
            p.insert("g_mute".into(), 0.0);
            p.insert("b_mute".into(), 0.0);
            p.insert("r_invert".into(), 0.0);
            p.insert("g_invert".into(), 0.0);
            p.insert("b_invert".into(), 0.0);
        }
        GlitchModuleKind::PixelStream => {
            s.insert("direction".into(), "vertical".into());
            s.insert("source_select".into(), "manual".into());
            s.insert("variant".into(), "single_sample".into());
            s.insert("sampling".into(), "linear".into());
            p.insert("angle_deg".into(), 90.0);
            p.insert("source_pos".into(), 0.5);
            p.insert("source_variation".into(), 0.0);
            p.insert("strip_width".into(), 2.0);
            p.insert("collapse".into(), 0.5);
            p.insert("coverage".into(), 0.30);
            p.insert("stream_width".into(), 8.0);
            p.insert("stream_length".into(), 0.80);
            p.insert("address_jitter".into(), 1.0);
            p.insert("step_px".into(), 1.0);
            p.insert("decay".into(), 0.30);
            p.insert("channel_variation".into(), 0.0);
            p.insert("feedback".into(), 0.0);
            p.insert("emission_boost".into(), 0.0);
        }
        GlitchModuleKind::Static => {
            s.insert("mode".into(), "clustered_speckle".into());
            s.insert("placement".into(), "overlay".into());
            s.insert("alpha_policy".into(), "respect_source_alpha".into());
            p.insert("density".into(), 0.10);
            p.insert("amplitude".into(), 0.20);
            p.insert("coarse_scale".into(), 32.0);
            p.insert("fine_scale".into(), 1.0);
            p.insert("correlation".into(), 0.60);
            p.insert("anisotropy".into(), 0.70);
            p.insert("direction_deg".into(), 90.0);
            p.insert("channel_corr".into(), 0.80);
            p.insert("impulse_tail".into(), 0.0);
            p.insert("use_damage_mask".into(), 0.0);
            pal.extend([
                "#FFFFFF".to_string(),
                "#3BF0FF".to_string(),
                "#7B5CFF".to_string(),
            ]);
        }
        GlitchModuleKind::Overload => {
            s.insert("target".into(), "injected".into());
            s.insert("shaper".into(), "soft_clip".into());
            p.insert("gain".into(), 3.0);
            p.insert("rail".into(), 4.0);
            p.insert("bias".into(), 0.0);
            p.insert("chroma_gain".into(), 1.2);
            p.insert("white_core".into(), 0.35);
            p.insert("luma_floor".into(), 0.0);
            p.insert("source_attenuation".into(), 0.25);
            p.insert("coverage".into(), 0.50);
            p.insert("emission_mix".into(), 1.0);
        }
        GlitchModuleKind::SourceGate => {
            s.insert("blackout_mode".into(), "opaque_black".into());
            p.insert("visibility".into(), 1.0);
            p.insert("gate_generated".into(), 0.0);
            p.insert("gate_emission".into(), 0.0);
            p.insert("blackout_all".into(), 0.0);
        }
        GlitchModuleKind::Disintegrate => {
            s.insert("layout".into(), "hybrid".into());
            s.insert("survival_order".into(), "random".into());
            s.insert("alpha_mode".into(), "opaque_black".into());
            p.insert("progress".into(), 0.0);
            p.insert("min_size".into(), 4.0);
            p.insert("max_size".into(), 48.0);
            p.insert("softness".into(), 0.04);
            p.insert("line_conv_point".into(), 0.55);
            p.insert("line_width".into(), 2.0);
            p.insert("point_size".into(), 2.0);
            p.insert("source_color_mix".into(), 0.50);
            p.insert("emission_gain".into(), 1.8);
            p.insert("persistence_frames".into(), 0.0);
            p.insert("collapse_angle_deg".into(), 90.0);
            pal.extend([
                "#2738CD".to_string(),
                "#6145FF".to_string(),
                "#E336EB".to_string(),
            ]);
        }
        GlitchModuleKind::Residual => {
            s.insert("quiet_mode".into(), "true".into());
            p.insert("count".into(), 12.0);
            p.insert("coverage".into(), 0.01);
            p.insert("min_length".into(), 2.0);
            p.insert("max_length".into(), 60.0);
            p.insert("min_thick".into(), 1.0);
            p.insert("max_thick".into(), 3.0);
            p.insert("hv_mix".into(), 0.50);
            p.insert("hdr_gain".into(), 0.30);
            p.insert("burst_duration".into(), 2.0);
            p.insert("decay".into(), 0.45);
            p.insert("cluster_strength".into(), 0.40);
            p.insert("quiet_interval".into(), 6.0);
            pal.extend([
                "#2738CD".to_string(),
                "#6145FF".to_string(),
                "#E336EB".to_string(),
                "#24DDEB".to_string(),
            ]);
        }
        GlitchModuleKind::EventDriver => {
            s.insert("trigger".into(), "one_shot".into());
            s.insert("overlap".into(), "max".into());
            p.insert("start_frame".into(), 0.0);
            p.insert("duration".into(), 6.0);
            p.insert("attack".into(), 1.0);
            p.insert("release".into(), 2.0);
            p.insert("peak".into(), 1.0);
            p.insert("period".into(), 30.0);
            p.insert("probability".into(), 0.25);
        }
        GlitchModuleKind::FailureSequence => {
            p.insert("time_scale".into(), 1.0);
            p.insert("reverse".into(), 0.0);
        }
        GlitchModuleKind::PixelSort => {
            s.insert("direction".into(), "horizontal".into());
            s.insert("sort_key".into(), "luma".into());
            s.insert("order".into(), "ascending".into());
            s.insert("mode".into(), "sort".into());
            p.insert("threshold_min".into(), 0.25);
            p.insert("threshold_max".into(), 0.85);
            p.insert("min_run".into(), 4.0);
            p.insert("max_run".into(), 128.0);
            p.insert("tail_decay".into(), 0.25);
            p.insert("angle_deg".into(), 0.0);
        }
        GlitchModuleKind::TimeFragments => {
            s.insert("layout".into(), "rect_grid".into());
            s.insert("mode".into(), "fixed_delay".into());
            s.insert("boundary".into(), "hold".into());
            s.insert("temporal_interp".into(), "nearest".into());
            p.insert("block_w".into(), 40.0);
            p.insert("block_h".into(), 24.0);
            p.insert("delay_min".into(), 1.0);
            p.insert("delay_max".into(), 6.0);
            p.insert("hold_duration".into(), 4.0);
            p.insert("coverage".into(), 0.20);
            p.insert("feedback_mix".into(), 0.0);
            p.insert("feather".into(), 0.0);
        }
        GlitchModuleKind::PacketLoss => {
            s.insert("topology".into(), "four_neighbor".into());
            s.insert("conceal_mode".into(), "previous_valid".into());
            p.insert("block_w".into(), 32.0);
            p.insert("block_h".into(), 16.0);
            p.insert("coverage".into(), 0.12);
            p.insert("prop_prob".into(), 0.18);
            p.insert("ttl_min".into(), 2.0);
            p.insert("ttl_max".into(), 8.0);
            p.insert("decay".into(), 0.75);
            p.insert("max_coverage".into(), 0.60);
            p.insert("resync_interval".into(), 0.0);
            p.insert("dir_bias_x".into(), 0.0);
            p.insert("dir_bias_y".into(), 0.0);
        }
        GlitchModuleKind::MotionDamage => {
            s.insert("mode".into(), "artistic".into());
            s.insert("cross_cut".into(), "reset".into());
            p.insert("block_w".into(), 32.0);
            p.insert("block_h".into(), 16.0);
            p.insert("coverage".into(), 0.18);
            p.insert("vector_gain".into(), 1.4);
            p.insert("vector_angle_deg".into(), 0.0);
            p.insert("vector_quant".into(), 0.0);
            p.insert("vector_jitter".into(), 8.0);
            p.insert("residual_gain".into(), 0.35);
            p.insert("retention".into(), 0.75);
            p.insert("confidence_thresh".into(), 0.30);
            p.insert("resync_interval".into(), 0.0);
            p.insert("freeze_vectors".into(), 0.0);
        }
        GlitchModuleKind::RasterDamage => {
            s.insert("field_order".into(), "top_first".into());
            p.insert("line_offset".into(), 0.0);
            p.insert("line_jitter".into(), 0.0);
            p.insert("pixel_jump".into(), 0.0);
            p.insert("scanline_repeat".into(), 0.0);
            p.insert("raster_skip".into(), 0.0);
            p.insert("vertical_roll".into(), 0.0);
            p.insert("hsync_amp".into(), 8.0);
            p.insert("hsync_freq".into(), 4.0);
            p.insert("hsync_tear".into(), 0.20);
            p.insert("clock_jitter".into(), 0.0);
            p.insert("chroma_phase_deg".into(), 0.0);
            p.insert("crosstalk".into(), 0.0);
            p.insert("ringing".into(), 0.0);
            p.insert("ringing_freq".into(), 0.35);
            p.insert("dropout_cov".into(), 0.0);
            p.insert("interlace_offset".into(), 0.0);
            p.insert("interlace_enable".into(), 0.0);
        }
        GlitchModuleKind::Compression => {
            s.insert("mode".into(), "dct_blocks".into());
            s.insert("predictor".into(), "left".into());
            s.insert("recon_predictor".into(), "left".into());
            s.insert("chroma_mode".into(), "444".into());
            p.insert("block_size".into(), 8.0);
            p.insert("coverage".into(), 0.15);
            p.insert("dc_gain".into(), 1.0);
            p.insert("ac_low_gain".into(), 1.0);
            p.insert("ac_mid_gain".into(), 1.0);
            p.insert("ac_high_gain".into(), 1.0);
            p.insert("ac_drop_prob".into(), 0.30);
            p.insert("sign_flip_prob".into(), 0.0);
            p.insert("scramble".into(), 0.0);
            p.insert("quant_step".into(), 0.0);
            p.insert("block_swap".into(), 0.0);
            p.insert("dpcm_residual_gain".into(), 1.0);
            p.insert("dpcm_quant".into(), 0.0);
            p.insert("dpcm_reset_rows".into(), 16.0);
        }
        GlitchModuleKind::BitDamage => {
            s.insert("op".into(), "xor".into());
            s.insert("hdr_mode".into(), "preserve_residual".into());
            p.insert("bit_depth".into(), 8.0);
            p.insert("plane_mask".into(), 15.0);
            p.insert("operand".into(), 85.0);
            p.insert("shift_bits".into(), 0.0);
            p.insert("channel_mask".into(), 7.0); // bit0=R, bit1=G, bit2=B
            p.insert("coverage".into(), 0.25);
            p.insert("displace_x".into(), 0.0);
            p.insert("displace_y".into(), 0.0);
            p.insert("delay_frames".into(), 0.0);
            p.insert("block_w".into(), 8.0);
            p.insert("block_h".into(), 8.0);
        }
        GlitchModuleKind::SpectralDamage => {
            s.insert("mode".into(), "sector_gain".into());
            s.insert("window".into(), "hann".into());
            p.insert("band_low".into(), 0.10);
            p.insert("band_high".into(), 0.65);
            p.insert("sector_angle_deg".into(), 0.0);
            p.insert("sector_width_deg".into(), 35.0);
            p.insert("band_gain".into(), 0.25);
            p.insert("phase_scramble".into(), 0.0);
            p.insert("notch_freq".into(), 0.0);
            p.insert("coverage".into(), 1.0);
        }
        GlitchModuleKind::DisplayFailure => {
            s.insert("mask_type".into(), "aperture".into());
            s.insert("stage_space".into(), "display_space".into());
            p.insert("grid_pitch".into(), 3.0);
            p.insert("mask_depth".into(), 0.35);
            p.insert("rolling_shutter".into(), 0.0);
            p.insert("curvature".into(), 0.0);
            p.insert("column_repeat_cov".into(), 0.0);
            p.insert("column_width".into(), 2.0);
            p.insert("rgb_col_mute".into(), 0.0);
            p.insert("display_gain".into(), 1.0);
            p.insert("jitter_px".into(), 0.0);
        }
        GlitchModuleKind::GlyphDamage => {
            s.insert("alphabet".into(), "0123456789ABCDEF#@/%*".into());
            s.insert("sub_mode".into(), "scramble".into());
            s.insert("layout_mode".into(), "preserve_layout".into());
            s.insert("source_text".into(), "".into());
            p.insert("cluster_prob".into(), 0.18);
            p.insert("cadence_frames".into(), 2.0);
            p.insert("dup_prob".into(), 0.15);
            p.insert("dup_dx".into(), 6.0);
            p.insert("dup_dy".into(), 1.0);
            p.insert("frag_size".into(), 8.0);
            p.insert("outline_dx".into(), 0.0);
            p.insert("outline_dy".into(), 0.0);
            p.insert("reveal_progress".into(), 1.0);
            p.insert("stagger_frames".into(), 0.0);
        }
        GlitchModuleKind::Diagnostics => {
            s.insert("component".into(), "angular_brackets".into());
            s.insert("label".into(), "SYS::SIGNAL_SYNC".into());
            p.insert("pos_x".into(), 0.5);
            p.insert("pos_y".into(), 0.5);
            p.insert("size".into(), 0.35);
            p.insert("stroke_px".into(), 2.0);
            p.insert("spacing".into(), 12.0);
            p.insert("progress".into(), 0.65);
            p.insert("emission_gain".into(), 1.2);
            p.insert("grid_cols".into(), 8.0);
            p.insert("grid_rows".into(), 4.0);
            pal.extend(["#FF3B4E".to_string(), "#24DDEB".to_string()]);
        }
        GlitchModuleKind::FragmentReveal => {
            s.insert("layout".into(), "horizontal_blocks".into());
            s.insert("order".into(), "edge_first".into());
            s.insert("hidden_fill".into(), "transparent".into());
            p.insert("progress".into(), 0.5);
            p.insert("min_size".into(), 6.0);
            p.insert("max_size".into(), 40.0);
            p.insert("softness".into(), 0.03);
            p.insert("settle_frames".into(), 6.0);
            p.insert("init_dx".into(), 24.0);
            p.insert("init_dy".into(), 4.0);
            p.insert("dup_prob".into(), 0.22);
            p.insert("dup_copies".into(), 2.0);
            p.insert("temp_color_mix".into(), 0.80);
            p.insert("emission_gain".into(), 1.8);
            p.insert("preserve_final".into(), 1.0);
            pal.extend([
                "#D9381E".to_string(),
                "#FF8A2B".to_string(),
                "#24DDEB".to_string(),
            ]);
        }
        GlitchModuleKind::Transition => {
            s.insert("transition_type".into(), "digital_breakdown".into());
            s.insert("handle_policy".into(), "freeze".into());
            p.insert("progress".into(), 0.5);
            p.insert("direction_deg".into(), 0.0);
            p.insert("severity".into(), 0.65);
            p.insert("preserve_endpoints".into(), 1.0);
        }
        GlitchModuleKind::CodecExperiment => {
            s.insert("codec".into(), "mpeg4".into());
            s.insert("corrupt_mode".into(), "drop_p_frames".into());
            s.insert("source_path".into(), "".into());
            p.insert("corrupt_rate".into(), 0.15);
            p.insert("max_seconds".into(), 10.0);
        }
        GlitchModuleKind::Unknown => {}
    }
}

/// Validation result for a `GlitchGroup` (`GLT-008`, `GLT-043`, `GLT-063`, `GLT-064`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GlitchValidationReport {
    pub ok: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// Strict pre-allocation validation of a `GlitchGroup`: finite floats, unique IDs, bounds,
/// unknown module preservation warnings, and resource caps (`GLT-008`, `GLT-043`, `GLT-063`, `GLT-064`).
pub fn validate_glitch_group(group: &GlitchGroup) -> GlitchValidationReport {
    let mut rep = GlitchValidationReport {
        ok: true,
        errors: Vec::new(),
        warnings: Vec::new(),
    };
    if group.version > GLITCH_GROUP_SCHEMA_VERSION {
        rep.warnings.push(format!(
            "GlitchGroup schema version {} is newer than supported version {}; unsupported fields/modules preserved as placeholders",
            group.version, GLITCH_GROUP_SCHEMA_VERSION
        ));
    }
    if !group.master_mix.is_finite() {
        rep.errors.push("master_mix must be finite".into());
    }
    if group.reference_extent[0] == 0 || group.reference_extent[1] == 0 {
        rep.errors.push("reference_extent must be non-zero".into());
    }
    if group.modules.len() > MAX_GLITCH_MODULES {
        rep.errors.push(format!(
            "module count {} exceeds cap {}",
            group.modules.len(),
            MAX_GLITCH_MODULES
        ));
    }
    if group.event_tracks.len() > MAX_GLITCH_EVENT_TRACKS {
        rep.errors.push(format!(
            "event_tracks count {} exceeds cap {}",
            group.event_tracks.len(),
            MAX_GLITCH_EVENT_TRACKS
        ));
    }

    let mut seen_mod_ids = HashSet::new();
    for m in &group.modules {
        if m.id.trim().is_empty() {
            rep.errors.push("module has empty id".into());
        } else if !seen_mod_ids.insert(m.id.clone()) {
            rep.errors
                .push(format!("duplicate module id '{}'", m.id));
        }
        if m.kind == GlitchModuleKind::Unknown {
            let rk = m.unknown_kind_raw.as_deref().unwrap_or("unknown");
            rep.warnings.push(format!(
                "Unsupported module '{}' (kind='{}', v={}) preserved as disabled placeholder",
                m.id, rk, m.version
            ));
        } else if m.version > GLITCH_MODULE_SCHEMA_VERSION {
            rep.warnings.push(format!(
                "Module '{}' schema version {} is newer than supported version {}",
                m.id, m.version, GLITCH_MODULE_SCHEMA_VERSION
            ));
        }
        for (k, v) in &m.params {
            if !v.is_finite() {
                rep.errors
                    .push(format!("module '{}' param '{}' is non-finite", m.id, k));
            }
        }
        // Validate specific structural bounds
        if let (Some(&mn), Some(&mx)) = (m.params.get("min_thickness"), m.params.get("max_thickness")) {
            if mn < 0.0 || mx < 0.0 || mn > mx {
                rep.errors.push(format!(
                    "module '{}' invalid thickness bounds min={} max={}",
                    m.id, mn, mx
                ));
            }
        }
        if let Some(&bw) = m.params.get("block_w") {
            if bw < 1.0 || bw > 2048.0 {
                rep.errors.push(format!(
                    "module '{}' invalid block_w={} (must be 1..=2048)",
                    m.id, bw
                ));
            }
        }
        if let Some(&bh) = m.params.get("block_h") {
            if bh < 1.0 || bh > 2048.0 {
                rep.errors.push(format!(
                    "module '{}' invalid block_h={} (must be 1..=2048)",
                    m.id, bh
                ));
            }
        }
        if let Some(&ttl_min) = m.params.get("ttl_min") {
            if ttl_min < 0.0 {
                rep.errors
                    .push(format!("module '{}' negative ttl_min={}", m.id, ttl_min));
            }
        }
        if let Some(&dmax) = m.params.get("delay_max") {
            if dmax < 0.0 || dmax > MAX_HISTORY_DELAY_FRAMES as f32 {
                rep.errors.push(format!(
                    "module '{}' delay_max={} exceeds history budget {}",
                    m.id, dmax, MAX_HISTORY_DELAY_FRAMES
                ));
            }
        }
        for delay_key in ["r_delay", "g_delay", "b_delay", "a_delay", "delay_frames", "max_delay"] {
            if let Some(&dv) = m.params.get(delay_key) {
                if dv.abs() > MAX_HISTORY_DELAY_FRAMES as f32 {
                    rep.warnings.push(format!(
                        "module '{}' {}={} exceeds history delay budget {} and will be clamped",
                        m.id, delay_key, dv, MAX_HISTORY_DELAY_FRAMES
                    ));
                }
            }
        }
        if let Some(&dc) = m.params.get("detached_count") {
            if dc < 0.0 || dc > MAX_GLITCH_REGIONS as f32 {
                rep.errors.push(format!(
                    "module '{}' detached_count={} exceeds cap {}",
                    m.id, dc, MAX_GLITCH_REGIONS
                ));
            }
        }
    }

    let mut seen_track_ids = HashSet::new();
    for tr in &group.event_tracks {
        if tr.id.trim().is_empty() {
            rep.errors.push("event track has empty id".into());
        } else if !seen_track_ids.insert(tr.id.clone()) {
            rep.errors
                .push(format!("duplicate event track id '{}'", tr.id));
        }
        if tr.mode == super::events::TriggerMode::MidiOsc && tr.events.is_empty() {
            rep.warnings.push(format!(
                "Live MIDI/OSC event track '{}' has no recorded/baked events; record timestamps before export for deterministic output",
                tr.id
            ));
        }
        if tr.events.len() > MAX_GLITCH_EVENTS_PER_TRACK {
            rep.errors.push(format!(
                "event track '{}' event count {} exceeds cap {}",
                tr.id,
                tr.events.len(),
                MAX_GLITCH_EVENTS_PER_TRACK
            ));
        }
        for ev in &tr.events {
            if ev.duration == 0 {
                rep.errors.push(format!(
                    "event '{}' in track '{}' has duration 0 (must be >= 1)",
                    ev.id, tr.id
                ));
            }
            if !ev.peak.is_finite() {
                rep.errors.push(format!(
                    "event '{}' in track '{}' has non-finite peak",
                    ev.id, tr.id
                ));
            }
            if ev.duration > 1 && ev.attack + ev.release > ev.duration - 1 {
                rep.warnings.push(format!(
                    "event '{}' attack ({}) + release ({}) exceeds duration-1 ({}); proportionally scaled",
                    ev.id,
                    ev.attack,
                    ev.release,
                    ev.duration.saturating_sub(1)
                ));
            }
        }
        for b in &tr.bindings {
            if !b.module_id.is_empty() && !seen_mod_ids.contains(&b.module_id) {
                rep.warnings.push(format!(
                    "event track '{}' binding references missing module '{}'",
                    tr.id, b.module_id
                ));
            }
        }
    }

    rep.ok = rep.errors.is_empty();
    rep
}

/// Explicitly upgrade a legacy `EffectKind::GlitchSlice` layer into an `EffectKind::AdvancedGlitch`
/// wrapping a `legacy_slice` module with exact settings, keyframes, and appearance (`GLT-062`, §17.3).
pub fn upgrade_legacy_glitch_slice(legacy: &EffectLayer) -> Result<EffectLayer, String> {
    if legacy.kind != EffectKind::GlitchSlice {
        return Err(format!(
            "Cannot upgrade effect '{}' of kind {:?}; expected GlitchSlice",
            legacy.name, legacy.kind
        ));
    }
    let mut mod_inst = GlitchModuleInstance::new("mod_legacy_slice_01", GlitchModuleKind::LegacySlice);
    mod_inst.name = "Legacy Slice (Migrated)".into();
    mod_inst.enabled = true;
    for (k, v) in &legacy.params {
        mod_inst.params.insert(k.clone(), *v);
    }
    for (k, v) in &legacy.string_params {
        mod_inst.string_params.insert(k.clone(), v.clone());
    }
    let group = GlitchGroup {
        version: GLITCH_GROUP_SCHEMA_VERSION,
        preset_id: "legacy_slice_migrated".into(),
        master_mix: 1.0,
        seed: legacy
            .string_params
            .get("seed")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(77),
        clock: EventClock::Source,
        timing_mode: TimingMode::Manual,
        modules: vec![mod_inst],
        ..GlitchGroup::default()
    };

    let mut out = legacy.clone();
    out.kind = EffectKind::AdvancedGlitch;
    out.name = if legacy.name.is_empty() || legacy.name == "Glitch Slice" {
        "Advanced Glitch (Legacy Slice)".into()
    } else {
        legacy.name.clone()
    };
    out.glitch_group = Some(group);

    // Preserve old animation channel paths by remapping legacy parameter names onto mod_legacy_slice_01
    for ch in &mut out.animated_channels {
        if !ch.path.starts_with("mod.") && ch.path != "opacity" && ch.path != "master_mix" {
            ch.path = format!("mod.mod_legacy_slice_01.{}", ch.path);
        }
    }
    for kf in &mut out.keyframes {
        if !kf.param.starts_with("mod.") && kf.param != "opacity" && kf.param != "master_mix" {
            kf.param = format!("mod.mod_legacy_slice_01.{}", kf.param);
        }
    }
    Ok(out)
}

/// Build an `EffectLayer` wrapping a `GlitchGroup` with clean metadata.
pub fn make_glitch_effect_layer(id: u64, name: impl Into<String>, group: GlitchGroup) -> EffectLayer {
    let mut layer = EffectLayer::new(id, EffectKind::AdvancedGlitch);
    layer.name = name.into();
    layer.blend_mode = BlendMode::Normal;
    layer.opacity = 1.0;
    layer.params.insert("master_mix".into(), group.master_mix);
    layer.params.insert("seed".into(), group.seed as f32);
    layer.glitch_group = Some(group);
    layer
}
