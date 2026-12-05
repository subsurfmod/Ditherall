// SPDX-License-Identifier: GPL-3.0-or-later
//! Authoritative library of all 28 editable built-in Advanced Glitch presets (`G-014`, `G-028`,
//! §18.1–§18.5, `GLT-076`, `GLT-077`).
//!
//! Includes:
//! - 4 Flagship Reference Recipes (§18.1–§18.4):
//!   1. `cybernetic_interference`  — Preset A: Cybernetic Interference
//!   2. `neural_overload`          — Preset B: Neural Overload (reduced-flash preview on by default)
//!   3. `optical_implant_failure`  — Preset C: Optical Implant Failure / Signal Termination
//!   4. `digital_title_assembly`   — Preset D: Digital Title Assembly / System Reboot
//! - All 24 Broader Library Presets (§18.5):
//!   5..28 with distinct multi-module graphs, macros, timing, and dependency metadata.
//!
//! Zero aliases, zero color-only duplicates; every preset validates cleanly under
//! `validate_glitch_group` and exports a validated v2 `PresetRecord`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::preset_store::{
    MacroBinding, MacroCurve, PresetKind, PresetMacro, PresetRecord, RecipeStage,
    PRESET_FORMAT_TAG, PRESET_SCHEMA_VERSION,
};

use super::events::{
    BindingCombine, EnvelopeEasing, EventBinding, EventOutputField, EventTrack, GlitchEvent,
    OverlapMode, TriggerMode,
};
use super::settings::{
    make_glitch_effect_layer, EventClock, FailureStage, GlitchCapability, GlitchGroup, GlitchMacro,
    GlitchMacroTarget, GlitchModuleInstance, GlitchModuleKind, OutputView, TimingMode,
    GLITCH_GROUP_SCHEMA_VERSION,
};

/// Complete metadata + editable `GlitchGroup` recipe for a built-in glitch preset (§17.3, §18).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GlitchPresetMeta {
    pub id: String,
    pub name: String,
    pub category: String,
    pub tags: Vec<String>,
    pub description: String,
    pub requires_temporal: bool,
    pub history_frames: u32,
    pub is_transition: bool,
    pub flash_warning: bool,
    /// Deterministic `[clean, peak, recovery]` frame indices for thumbnail / contact-sheet QA (§17.3).
    pub preview_frames: [i64; 3],
    pub group: GlitchGroup,
}

// ============================================================================
// Authoring Helpers (kept concise & strictly schema-validated)
// ============================================================================

fn mk_mod(
    id: &str,
    kind: GlitchModuleKind,
    name: &str,
    nums: &[(&str, f32)],
    strs: &[(&str, &str)],
    pal: &[&str],
    event_bind: Option<&str>,
) -> GlitchModuleInstance {
    let mut m = GlitchModuleInstance::new(id, kind);
    m.name = name.to_string();
    for &(k, v) in nums {
        m.params.insert(k.to_string(), v);
    }
    for &(k, v) in strs {
        m.string_params.insert(k.to_string(), v.to_string());
    }
    if !pal.is_empty() {
        m.palette_srgb = pal.iter().map(|s| (*s).to_string()).collect();
    }
    m.event_binding = event_bind.map(|s| s.to_string());
    m
}

fn mk_event(
    id: &str,
    name: &str,
    start: i64,
    duration: u32,
    attack: u32,
    release: u32,
    peak: f32,
    easing: EnvelopeEasing,
    seed: u32,
    color: [u8; 3],
    overrides: &[(&str, f32)],
) -> GlitchEvent {
    let d = duration.max(1);
    let max_ar = d.saturating_sub(1);
    let a = attack.min(max_ar);
    let r = release.min(max_ar.saturating_sub(a));
    let mut ov = HashMap::new();
    for &(k, v) in overrides {
        ov.insert(k.to_string(), v);
    }
    GlitchEvent {
        id: id.to_string(),
        name: name.to_string(),
        start_frame: start,
        duration: d,
        attack: a,
        release: r,
        peak,
        easing,
        seed,
        muted: false,
        color,
        overrides: ov,
    }
}

fn bind_amount(module_id: &str) -> EventBinding {
    EventBinding {
        module_id: module_id.to_string(),
        property: "amount".to_string(),
        source: EventOutputField::Energy,
        combine: BindingCombine::Replace,
        out_min: 0.0,
        out_max: 1.0,
        weight: 1.0,
        inactive_value: 0.0,
    }
}

fn bind_prop(
    module_id: &str,
    property: &str,
    source: EventOutputField,
    combine: BindingCombine,
    out_min: f32,
    out_max: f32,
    inactive_value: f32,
) -> EventBinding {
    EventBinding {
        module_id: module_id.to_string(),
        property: property.to_string(),
        source,
        combine,
        out_min,
        out_max,
        weight: 1.0,
        inactive_value,
    }
}

fn mk_macro(
    id: &str,
    label: &str,
    default_value: f32,
    targets: &[(&str, &str, f32, f32)],
) -> GlitchMacro {
    GlitchMacro {
        id: id.to_string(),
        label: label.to_string(),
        value: default_value,
        default_value,
        targets: targets
            .iter()
            .map(|&(mid, pid, lo, hi)| GlitchMacroTarget {
                module_id: mid.to_string(),
                param_id: pid.to_string(),
                min_val: lo,
                max_val: hi,
                weight: 1.0,
            })
            .collect(),
    }
}

#[allow(clippy::too_many_arguments)]
fn mk_stage(
    id: &str,
    name: &str,
    duration: u32,
    vis: (f32, f32),
    inj: (f32, f32),
    cov: (f32, f32),
    stream: (f32, f32),
    drop: (f32, f32),
    res: (f32, f32),
    glare: f32,
    curve: &str,
) -> FailureStage {
    FailureStage {
        id: id.to_string(),
        name: name.to_string(),
        duration_frames: duration.max(1),
        source_visibility_start: vis.0,
        source_visibility_end: vis.1,
        injected_gain_start: inj.0,
        injected_gain_end: inj.1,
        coverage_start: cov.0,
        coverage_end: cov.1,
        stream_collapse_start: stream.0,
        stream_collapse_end: stream.1,
        dropout_start: drop.0,
        dropout_end: drop.1,
        residual_gain_start: res.0,
        residual_gain_end: res.1,
        hud_visibility: vis.0,
        glare_gain: glare,
        reset_temporal: false,
        curve: curve.to_string(),
    }
}

fn base_group(preset_id: &str, seed: u32, timing: TimingMode, preview_ref: i64) -> GlitchGroup {
    GlitchGroup {
        version: GLITCH_GROUP_SCHEMA_VERSION,
        preset_id: preset_id.to_string(),
        master_mix: 1.0,
        seed,
        clock: EventClock::Source,
        timing_mode: timing,
        reference_extent: [1920, 1080],
        output_view: OutputView::Combined,
        preview_flash_attenuate: false,
        preview_flash_cap: 1.5,
        preview_ref_frame: preview_ref,
        loop_period_frames: 0,
        sequence_reverse: false,
        sequence_start_frame: 0,
        sequence_time_scale: 1.0,
        modules: Vec::new(),
        event_tracks: Vec::new(),
        failure_stages: Vec::new(),
        macros: Vec::new(),
        group_mask: None,
        shared_glare_enabled: false,
        shared_glare_strength: 0.28,
        shared_glare_threshold: 0.70,
        shared_glare_knee: 0.20,
        shared_glare_near_px: 2.5,
        shared_glare_med_px: 8.0,
        shared_glare_wide_px: 22.0,
    }
}

fn authored_burst_track(
    id: &str,
    name: &str,
    seed: u32,
    events: Vec<GlitchEvent>,
    bindings: Vec<EventBinding>,
) -> EventTrack {
    EventTrack {
        id: id.to_string(),
        name: name.to_string(),
        mode: TriggerMode::Authored,
        enabled: true,
        solo: false,
        muted: false,
        overlap: OverlapMode::Max,
        add_cap: 1.0,
        seed,
        events,
        bindings,
        ..EventTrack::default()
    }
}

// ============================================================================
// Flagship Reference Recipes A, B, C, D (§18.1–§18.4)
// ============================================================================

/// Preset 1 (§18.1): Preset A — Cybernetic Interference (first cyan band).
fn preset_cybernetic_interference() -> GlitchPresetMeta {
    let mut g = base_group("cybernetic_interference", 4287, TimingMode::Events, 2);
    g.shared_glare_enabled = true;
    g.shared_glare_strength = 0.28;
    g.shared_glare_threshold = 0.70;
    g.shared_glare_knee = 0.20;
    g.shared_glare_near_px = 2.5;
    g.shared_glare_med_px = 8.0;
    g.shared_glare_wide_px = 22.0;

    g.modules = vec![
        mk_mod(
            "mod_frag_01",
            GlitchModuleKind::Fragment,
            "Directional Fragmentation",
            &[
                ("coverage", 0.12),
                ("min_thickness", 4.0),
                ("max_thickness", 26.0),
                ("dx", 22.0),
                ("dy", 1.0),
                ("clustering", 0.50),
                ("hold_frames", 2.0),
                ("severity", 0.45),
            ],
            &[("layout", "horizontal")],
            &[],
            Some("evt_cyber_main"),
        ),
        mk_mod(
            "mod_block_01",
            GlitchModuleKind::BlockDamage,
            "Macroblock Damage",
            &[
                ("block_w", 32.0),
                ("block_h", 12.0),
                ("coverage", 0.10),
                ("clustering", 0.60),
                ("shift_px", 18.0),
                ("w_displace", 0.0),
                ("w_duplicate", 0.40),
                ("w_dropout", 0.35),
                ("w_chroma", 0.25),
                ("hold_frames", 2.0),
            ],
            &[("layout", "rect_grid")],
            &[],
            Some("evt_cyber_main"),
        ),
        mk_mod(
            "mod_inject_01",
            GlitchModuleKind::SignalInject,
            "Cyan Signal Injection",
            &[
                ("band_count", 2.0),
                ("center_y", 0.36),
                ("center_jitter", 0.15),
                ("min_thickness", 32.0),
                ("max_thickness", 115.0),
                ("length_frac", 1.0),
                ("coarse_hole_coverage", 0.22),
                ("hole_w", 45.0),
                ("hole_h", 10.0),
                ("fine_dropout", 0.14),
                ("detached_count", 22.0),
                ("detached_min_len", 8.0),
                ("detached_max_len", 72.0),
                ("detached_min_thick", 1.0),
                ("detached_max_thick", 5.0),
                ("vline_count", 2.0),
                ("carrier_freq", 140.0),
                ("carrier_contrast", 0.22),
                ("static_amount", 0.30),
                ("emission_gain", 2.8),
                ("white_core", 0.18),
                ("hold_frames", 2.0),
            ],
            &[
                ("orientation", "horizontal"),
                ("distribution", "clustered"),
                ("waveform", "pulse"),
                ("blend", "replace"),
                ("hole_policy", "reveal_source"),
                ("alpha_policy", "generate_coverage"),
            ],
            &["#1734A0", "#24DDEB", "#D6FFFF"],
            Some("evt_cyber_main"),
        ),
        mk_mod(
            "mod_desync_01",
            GlitchModuleKind::ChannelDesync,
            "Affected-Region Channel Desync",
            &[
                ("region_only", 1.0),
                ("r_dx", -2.0),
                ("g_dx", 0.0),
                ("b_dx", 4.0),
                ("b_gain", 1.20),
                ("r_delay", 0.0),
                ("g_delay", 0.0),
                ("b_delay", 0.0),
            ],
            &[("color_domain", "rgb")],
            &[],
            Some("evt_cyber_main"),
        ),
        mk_mod(
            "mod_static_01",
            GlitchModuleKind::Static,
            "Correlated Electronic Static",
            &[
                ("density", 0.06),
                ("amplitude", 0.24),
                ("coarse_scale", 48.0),
                ("fine_scale", 1.0),
                ("anisotropy", 0.70),
                ("use_damage_mask", 1.0),
            ],
            &[
                ("mode", "clustered_speckle"),
                ("placement", "separate_emission"),
                ("alpha_policy", "respect_source_alpha"),
            ],
            &["#24DDEB", "#1734A0", "#D6FFFF"],
            Some("evt_cyber_main"),
        ),
    ];

    // Exact §18.1 frame table: clean at f=-1, bursts f=0..5 with stepped positions at f4/f5,
    // clean at f=6..8, 1-frame bright top accent at f=9, clean at f=10+.
    let cyan = [36, 221, 235];
    g.event_tracks = vec![authored_burst_track(
        "evt_cyber_main",
        "Cybernetic Interference Bursts",
        4287,
        vec![
            mk_event(
                "cyber_f0", "Dim Blue Onset", 0, 1, 0, 0, 0.35, EnvelopeEasing::Stepped, 100, cyan,
                &[("center_y", 0.36), ("emission_gain", 1.5), ("band_count", 1.0)],
            ),
            mk_event(
                "cyber_f1", "Cyan Band Coherent Holes", 1, 1, 0, 0, 0.85, EnvelopeEasing::Stepped, 101, cyan,
                &[("center_y", 0.36), ("emission_gain", 2.6), ("coarse_hole_coverage", 0.24)],
            ),
            mk_event(
                "cyber_f2", "Peak Cyan Detached", 2, 1, 0, 0, 1.00, EnvelopeEasing::Stepped, 102, cyan,
                &[("center_y", 0.36), ("emission_gain", 3.0), ("detached_count", 28.0)],
            ),
            mk_event(
                "cyber_f3", "Carrier Static Emphasis", 3, 1, 0, 0, 0.85, EnvelopeEasing::Stepped, 103, cyan,
                &[("center_y", 0.36), ("static_amount", 0.45), ("carrier_contrast", 0.35)],
            ),
            mk_event(
                "cyber_f4", "Stepped Upper Band", 4, 1, 0, 0, 0.65, EnvelopeEasing::Stepped, 104, cyan,
                &[("center_y", 0.20), ("band_count", 2.0), ("emission_gain", 2.2)],
            ),
            mk_event(
                "cyber_f5", "Centered Broken Strip", 5, 1, 0, 0, 0.75, EnvelopeEasing::Stepped, 105, cyan,
                &[("center_y", 0.50), ("band_count", 1.0), ("coarse_hole_coverage", 0.30)],
            ),
            mk_event(
                "cyber_f9", "Top Narrow Accent", 9, 1, 0, 0, 0.85, EnvelopeEasing::Stepped, 109, cyan,
                &[
                    ("center_y", 0.14),
                    ("band_count", 1.0),
                    ("min_thickness", 14.0),
                    ("max_thickness", 36.0),
                    ("emission_gain", 3.2),
                ],
            ),
        ],
        vec![
            bind_amount("mod_frag_01"),
            bind_amount("mod_block_01"),
            bind_amount("mod_inject_01"),
            bind_amount("mod_desync_01"),
            bind_amount("mod_static_01"),
        ],
    )];

    g.macros = vec![
        mk_macro("severity", "Intensity", 0.50, &[
            ("mod_frag_01", "severity", 0.10, 0.95),
            ("mod_inject_01", "emission_gain", 1.0, 5.0),
        ]),
        mk_macro("band_height", "Band Height", 0.50, &[
            ("mod_inject_01", "max_thickness", 36.0, 200.0),
        ]),
        mk_macro("internal_damage", "Internal Holes", 0.45, &[
            ("mod_inject_01", "coarse_hole_coverage", 0.0, 0.50),
            ("mod_inject_01", "fine_dropout", 0.0, 0.35),
        ]),
        mk_macro("band_position", "Band Position", 0.36, &[
            ("mod_inject_01", "center_y", 0.08, 0.92),
        ]),
    ];

    GlitchPresetMeta {
        id: "cybernetic_interference".into(),
        name: "Cybernetic Interference".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["flagship".into(), "hud".into(), "cyan".into(), "bands".into(), "stateless".into()],
        description: "Short HUD-style cyan signal interruption with coherent rectangular holes, detached fragments, stepped f4/f5 band jumps, and a 1-frame top accent at f9. Exact clean bypass outside events.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 2, 10],
        group: g,
    }
}

/// Preset 2 (§18.2): Preset B — Neural Overload (severe white/cyan breakdown, 14-frame sequence).
fn preset_neural_overload() -> GlitchPresetMeta {
    let mut g = base_group("neural_overload", 6183, TimingMode::Sequence, 5);
    g.preview_flash_attenuate = true;
    g.preview_flash_cap = 1.5;
    g.shared_glare_enabled = true;
    g.shared_glare_strength = 0.45;
    g.shared_glare_threshold = 0.80;
    g.shared_glare_knee = 0.25;
    g.shared_glare_near_px = 3.0;
    g.shared_glare_med_px = 12.0;
    g.shared_glare_wide_px = 35.0;

    g.modules = vec![
        mk_mod(
            "mod_block_01",
            GlitchModuleKind::BlockDamage,
            "Macroblock & Subblock Damage",
            &[
                ("block_w", 48.0),
                ("block_h", 24.0),
                ("subblock_size", 8.0),
                ("coverage", 0.28),
                ("clustering", 0.75),
                ("shift_px", 30.0),
                ("w_displace", 0.0),
                ("w_duplicate", 0.35),
                ("w_dropout", 0.40),
                ("w_chroma", 0.25),
                ("hold_frames", 1.0),
            ],
            &[("layout", "rect_grid")],
            &[],
            Some("evt_overload_window"),
        ),
        mk_mod(
            "mod_gate_01",
            GlitchModuleKind::SourceGate,
            "Independent Source Visibility Gate",
            &[
                ("visibility", 1.0),
                ("gate_generated", 0.0),
                ("gate_emission", 0.0),
                ("blackout_all", 0.0),
            ],
            &[("blackout_mode", "opaque_black")],
            &[],
            None,
        ),
        mk_mod(
            "mod_inject_01",
            GlitchModuleKind::SignalInject,
            "Multi-Band HDR Cyan/White Injection",
            &[
                ("band_count", 5.0),
                ("center_y", 0.48),
                ("center_jitter", 0.35),
                ("min_thickness", 18.0),
                ("max_thickness", 260.0),
                ("length_frac", 1.0),
                ("coarse_hole_coverage", 0.18),
                ("hole_w", 64.0),
                ("hole_h", 12.0),
                ("fine_dropout", 0.08),
                ("detached_count", 45.0),
                ("detached_min_len", 10.0),
                ("detached_max_len", 110.0),
                ("vline_count", 5.0),
                ("vline_width", 1.5),
                ("vline_length", 0.80),
                ("carrier_freq", 160.0),
                ("edge_jitter", 4.0),
                ("emission_gain", 4.5),
                ("white_core", 0.55),
                ("hold_frames", 1.0),
            ],
            &[
                ("orientation", "horizontal"),
                ("distribution", "random"),
                ("overlap_mode", "over"),
                ("blend", "replace"),
                ("hole_policy", "reveal_source"),
                ("alpha_policy", "generate_coverage"),
            ],
            &["#1A54D5", "#5AF3F4", "#F1FFFF"],
            None,
        ),
        mk_mod(
            "mod_overload_01",
            GlitchModuleKind::Overload,
            "HDR Signal Overload (Rail 6)",
            &[
                ("gain", 1.8),
                ("rail", 6.0),
                ("chroma_gain", 1.1),
                ("source_attenuation", 0.0),
                ("white_core", 0.35),
                ("emission_mix", 1.0),
            ],
            &[("target", "injected"), ("shaper", "soft_clip")],
            &[],
            Some("evt_overload_window"),
        ),
        mk_mod(
            "mod_static_01",
            GlitchModuleKind::Static,
            "Clustered Electronic Static",
            &[
                ("density", 0.13),
                ("amplitude", 0.40),
                ("coarse_scale", 32.0),
                ("fine_scale", 1.0),
                ("hold_frames", 1.0),
            ],
            &[
                ("mode", "clustered_speckle"),
                ("placement", "separate_emission"),
            ],
            &["#5AF3F4", "#1A54D5", "#7B5CFF"],
            Some("evt_overload_window"),
        ),
        mk_mod(
            "mod_residual_01",
            GlitchModuleKind::Residual,
            "Blue/Purple Residual Bursts",
            &[
                ("count", 28.0),
                ("coverage", 0.03),
                ("hdr_gain", 0.45),
                ("burst_duration", 2.0),
                ("hold_frames", 1.0),
            ],
            &[("quiet_mode", "true")],
            &["#1A54D5", "#6145FF", "#E336EB"],
            None,
        ),
    ];

    // Exact 14-frame §18.2 sequence + clean recovery hold at f14+
    g.failure_stages = vec![
        mk_stage("ov_f0", "Onset", 1, (1.00, 1.00), (0.20, 0.20), (0.10, 0.10), (0.0, 0.0), (0.0, 0.0), (0.10, 0.10), 0.18, "step"),
        mk_stage("ov_f1", "Surge", 1, (0.90, 0.90), (0.80, 0.80), (0.45, 0.45), (0.0, 0.0), (0.0, 0.0), (0.20, 0.20), 0.35, "step"),
        mk_stage("ov_f2", "Expand", 1, (0.65, 0.65), (1.00, 1.00), (0.70, 0.70), (0.0, 0.0), (0.0, 0.0), (0.20, 0.20), 0.42, "step"),
        mk_stage("ov_f3", "Dip", 1, (0.95, 0.95), (0.65, 0.65), (0.25, 0.25), (0.0, 0.0), (0.0, 0.0), (0.40, 0.40), 0.30, "step"),
        mk_stage("ov_f4", "Pre-Peak", 1, (0.90, 0.90), (0.70, 0.70), (0.35, 0.35), (0.0, 0.0), (0.0, 0.0), (0.45, 0.45), 0.34, "step"),
        mk_stage("ov_f5", "Peak Saturation", 1, (0.15, 0.15), (1.00, 1.00), (0.95, 0.95), (0.0, 0.0), (0.0, 0.0), (0.15, 0.15), 0.45, "step"),
        mk_stage("ov_f6", "Sustained Peak", 1, (0.10, 0.10), (1.00, 1.00), (0.92, 0.92), (0.0, 0.0), (0.0, 0.0), (0.15, 0.15), 0.45, "step"),
        mk_stage("ov_f7", "Fracture", 1, (0.35, 0.35), (0.90, 0.90), (0.78, 0.78), (0.0, 0.0), (0.0, 0.0), (0.30, 0.30), 0.40, "step"),
        mk_stage("ov_f8", "Breakup", 1, (0.50, 0.50), (0.85, 0.85), (0.65, 0.65), (0.0, 0.0), (0.0, 0.0), (0.45, 0.45), 0.36, "step"),
        mk_stage("ov_f9", "Residual Peak", 1, (0.85, 0.85), (0.50, 0.50), (0.35, 0.35), (0.0, 0.0), (0.0, 0.0), (0.75, 0.75), 0.26, "step"),
        mk_stage("ov_f10", "Residual Tail", 1, (0.95, 0.95), (0.25, 0.25), (0.18, 0.18), (0.0, 0.0), (0.0, 0.0), (0.85, 0.85), 0.18, "step"),
        mk_stage("ov_f11", "Clearing", 1, (1.00, 1.00), (0.05, 0.05), (0.06, 0.06), (0.0, 0.0), (0.0, 0.0), (0.55, 0.55), 0.10, "step"),
        mk_stage("ov_f12_13", "Decay", 2, (1.00, 1.00), (0.15, 0.00), (0.10, 0.00), (0.0, 0.0), (0.0, 0.0), (0.35, 0.00), 0.06, "linear"),
        mk_stage("ov_f14_clean", "Clean Recovery", 1, (1.00, 1.00), (0.00, 0.00), (0.00, 0.00), (0.0, 0.0), (0.0, 0.0), (0.00, 0.00), 0.00, "step"),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_overload_window",
        "Overload Active Window",
        6183,
        vec![mk_event(
            "ov_active",
            "Overload Burst",
            0,
            14,
            1,
            3,
            1.0,
            EnvelopeEasing::Linear,
            6183,
            [90, 243, 244],
            &[],
        )],
        vec![
            bind_amount("mod_block_01"),
            bind_amount("mod_overload_01"),
            bind_amount("mod_static_01"),
        ],
    )];

    g.macros = vec![
        mk_macro("signal_energy", "Signal Energy", 0.65, &[
            ("mod_inject_01", "emission_gain", 1.5, 8.0),
            ("mod_overload_01", "gain", 1.0, 3.5),
        ]),
        mk_macro("overload_rail", "Overload Rail", 0.50, &[
            ("mod_overload_01", "rail", 1.5, 10.0),
            ("mod_overload_01", "white_core", 0.10, 0.80),
        ]),
        mk_macro("residual_amount", "Residual Bursts", 0.45, &[
            ("mod_residual_01", "hdr_gain", 0.0, 1.2),
        ]),
    ];

    GlitchPresetMeta {
        id: "neural_overload".into(),
        name: "Neural Overload".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["flagship".into(), "overload".into(), "hdr".into(), "cyan".into(), "flash-warning".into()],
        description: "Multi-layer HDR white/cyan signal saturation with 48x24 + 8x8 subblock damage, vertical hairlines, rail-6 soft saturation, and blue/purple residual recovery across a 14-frame sequence. Preview flash attenuation enabled by default.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: true,
        preview_frames: [-1, 5, 14],
        group: g,
    }
}

/// Preset 3 (§18.3): Preset C — Optical Implant Failure / Signal Termination (19-frame shutdown to black).
fn preset_optical_implant_failure() -> GlitchPresetMeta {
    let mut g = base_group("optical_implant_failure", 6256, TimingMode::Sequence, 5);
    g.shared_glare_enabled = true;
    g.shared_glare_strength = 0.45;
    g.shared_glare_threshold = 0.70;
    g.shared_glare_knee = 0.22;
    g.shared_glare_near_px = 2.0;
    g.shared_glare_med_px = 8.0;
    g.shared_glare_wide_px = 24.0;

    g.modules = vec![
        mk_mod(
            "mod_desync_01",
            GlitchModuleKind::ChannelDesync,
            "Blue-Bias Optical Desync",
            &[
                ("r_gain", 0.65),
                ("g_gain", 0.80),
                ("b_gain", 1.60),
                ("r_dx", -5.0),
                ("g_dx", 0.0),
                ("b_dx", 8.0),
                ("r_delay", 0.0),
                ("g_delay", 0.0),
                ("b_delay", 0.0),
            ],
            &[("color_domain", "rgb")],
            &[],
            Some("evt_implant_desync"),
        ),
        mk_mod(
            "mod_stream_01",
            GlitchModuleKind::PixelStream,
            "Vertical Optical Collapse",
            &[
                ("source_pos", 0.40),
                ("source_variation", 0.10),
                ("strip_width", 6.0),
                ("stream_width", 48.0),
                ("coverage", 0.75),
                ("address_jitter", 1.5),
                ("collapse", 0.0),
            ],
            &[
                ("direction", "vertical"),
                ("source_select", "manual"),
                ("variant", "single_sample"),
                ("sampling", "linear"),
            ],
            &[],
            None,
        ),
        mk_mod(
            "mod_disint_01",
            GlitchModuleKind::Disintegrate,
            "Hybrid Signal Disintegration",
            &[
                ("progress", 0.0),
                ("line_width", 2.5),
                ("point_size", 2.0),
                ("emission_gain", 1.8),
                ("source_color_mix", 0.50),
                ("line_conv_point", 0.55),
            ],
            &[
                ("layout", "hybrid"),
                ("survival_order", "random"),
                ("alpha_mode", "opaque_black"),
            ],
            &["#2738CD", "#6145FF", "#E336EB"],
            None,
        ),
        mk_mod(
            "mod_gate_01",
            GlitchModuleKind::SourceGate,
            "Termination Source Gate",
            &[
                ("visibility", 1.0),
                ("gate_generated", 0.0),
                ("gate_emission", 0.0),
                ("blackout_all", 0.0),
            ],
            &[("blackout_mode", "opaque_black")],
            &[],
            None,
        ),
        mk_mod(
            "mod_inject_01",
            GlitchModuleKind::SignalInject,
            "Magenta Collapse Bands & Vertical Lines",
            &[
                ("band_count", 3.0),
                ("center_y", 0.48),
                ("center_jitter", 0.30),
                ("min_thickness", 30.0),
                ("max_thickness", 360.0),
                ("emission_gain", 3.8),
                ("coarse_hole_coverage", 0.08),
                ("feather", 2.0),
                ("vline_count", 6.0),
                ("vline_width", 2.5),
                ("vline_length", 0.85),
                ("detached_count", 24.0),
                ("white_core", 0.30),
            ],
            &[
                ("orientation", "horizontal"),
                ("distribution", "clustered"),
                ("blend", "replace"),
                ("hole_policy", "reveal_source"),
                ("alpha_policy", "generate_coverage"),
            ],
            &["#6131BB", "#E83AD7", "#FFE0FF"],
            None,
        ),
        mk_mod(
            "mod_residual_01",
            GlitchModuleKind::Residual,
            "Sparse Residual Termination Ticks",
            &[
                ("count", 12.0),
                ("coverage", 0.006),
                ("hdr_gain", 0.55),
                ("burst_duration", 1.0),
                ("quiet_interval", 3.0),
            ],
            &[("quiet_mode", "true")],
            &["#2738CD", "#6145FF", "#E83AD7"],
            None,
        ),
    ];

    // Exact 19-frame §18.3 failure sequence resolving to exact true black at f9 with sparse ticks at f10..18
    g.failure_stages = vec![
        mk_stage("imp_f0", "Magenta Shock", 1, (0.75, 0.75), (0.80, 0.80), (0.60, 0.60), (0.10, 0.10), (0.00, 0.00), (0.15, 0.15), 0.40, "step"),
        mk_stage("imp_f1", "Magenta Surge", 1, (0.35, 0.35), (1.00, 1.00), (0.80, 0.80), (0.25, 0.25), (0.05, 0.05), (0.25, 0.25), 0.45, "step"),
        mk_stage("imp_f2", "Vertical Pull", 1, (0.70, 0.70), (0.15, 0.15), (0.25, 0.25), (0.85, 0.85), (0.10, 0.10), (0.55, 0.55), 0.35, "step"),
        mk_stage("imp_f3", "Column Stretch", 1, (0.60, 0.60), (0.25, 0.25), (0.30, 0.30), (0.90, 0.90), (0.25, 0.25), (0.60, 0.60), 0.35, "step"),
        mk_stage("imp_f4", "Mid Disintegrate", 1, (0.40, 0.40), (0.20, 0.20), (0.35, 0.35), (0.95, 0.95), (0.45, 0.45), (0.55, 0.55), 0.30, "step"),
        mk_stage("imp_f5", "Secondary Flash", 1, (0.25, 0.25), (0.85, 0.85), (0.75, 0.75), (0.95, 0.95), (0.65, 0.65), (0.80, 0.80), 0.45, "step"),
        mk_stage("imp_f6", "Column Survival", 1, (0.02, 0.02), (0.05, 0.05), (0.12, 0.12), (1.00, 1.00), (0.90, 0.90), (1.00, 1.00), 0.30, "step"),
        mk_stage("imp_f7", "Line Decay", 1, (0.00, 0.00), (0.00, 0.00), (0.00, 0.00), (1.00, 1.00), (0.98, 0.98), (0.80, 0.80), 0.18, "step"),
        mk_stage("imp_f8", "Final Sparks", 1, (0.00, 0.00), (0.00, 0.00), (0.00, 0.00), (1.00, 1.00), (1.00, 1.00), (0.40, 0.40), 0.08, "step"),
        mk_stage("imp_f9_black", "Signal Blackout", 1, (0.00, 0.00), (0.00, 0.00), (0.00, 0.00), (1.00, 1.00), (1.00, 1.00), (0.00, 0.00), 0.00, "step"),
        mk_stage("imp_f10", "Black Hold 1", 1, (0.00, 0.00), (0.00, 0.00), (0.00, 0.00), (1.00, 1.00), (1.00, 1.00), (0.00, 0.00), 0.00, "step"),
        mk_stage("imp_f11_tick", "Sparse Tick A", 1, (0.00, 0.00), (0.00, 0.00), (0.00, 0.00), (1.00, 1.00), (1.00, 1.00), (0.03, 0.03), 0.02, "step"),
        mk_stage("imp_f12_13", "Black Hold 2", 2, (0.00, 0.00), (0.00, 0.00), (0.00, 0.00), (1.00, 1.00), (1.00, 1.00), (0.00, 0.00), 0.00, "step"),
        mk_stage("imp_f14_tick", "Sparse Tick B", 1, (0.00, 0.00), (0.00, 0.00), (0.00, 0.00), (1.00, 1.00), (1.00, 1.00), (0.025, 0.025), 0.02, "step"),
        mk_stage("imp_f15_16", "Black Hold 3", 2, (0.00, 0.00), (0.00, 0.00), (0.00, 0.00), (1.00, 1.00), (1.00, 1.00), (0.00, 0.00), 0.00, "step"),
        mk_stage("imp_f17_tick", "Sparse Tick C", 1, (0.00, 0.00), (0.00, 0.00), (0.00, 0.00), (1.00, 1.00), (1.00, 1.00), (0.02, 0.02), 0.01, "step"),
        mk_stage("imp_f18_end", "Terminated Black", 1, (0.00, 0.00), (0.00, 0.00), (0.00, 0.00), (1.00, 1.00), (1.00, 1.00), (0.00, 0.00), 0.00, "step"),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_implant_desync",
        "Collapse Channel Desync",
        6256,
        vec![mk_event(
            "imp_desync_evt",
            "Pre-Blackout Desync",
            0,
            9,
            0,
            2,
            1.0,
            EnvelopeEasing::Linear,
            6256,
            [232, 58, 215],
            &[],
        )],
        vec![bind_amount("mod_desync_01")],
    )];

    g.macros = vec![
        mk_macro("collapse_strength", "Collapse Strength", 0.75, &[
            ("mod_stream_01", "coverage", 0.20, 1.0),
            ("mod_desync_01", "b_gain", 1.0, 2.2),
        ]),
        mk_macro("magenta_energy", "Magenta Injection", 0.60, &[
            ("mod_inject_01", "emission_gain", 1.2, 6.0),
        ]),
        mk_macro("residual_ticks", "Residual Ticks", 0.50, &[
            ("mod_residual_01", "hdr_gain", 0.0, 1.2),
        ]),
    ];

    GlitchPresetMeta {
        id: "optical_implant_failure".into(),
        name: "Optical Implant Failure".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["flagship".into(), "magenta".into(), "shutdown".into(), "collapse".into(), "blackout".into()],
        description: "Stateless 19-frame optical shutdown sequence: blue-biased channel desync, vertical source column collapse, hybrid violet/magenta disintegration, layered magenta bands, and true mathematical black at f9 with sparse optional ticks at f10..18.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: true,
        preview_frames: [-1, 5, 9],
        group: g,
    }
}

/// Preset 4 (§18.4): Preset D — Digital Title Assembly / System Reboot (126-frame assembly timeline).
fn preset_digital_title_assembly() -> GlitchPresetMeta {
    let mut g = base_group("digital_title_assembly", 7042, TimingMode::Events, 30);
    g.shared_glare_enabled = true;
    g.shared_glare_strength = 0.55;
    g.shared_glare_threshold = 0.75;
    g.shared_glare_knee = 0.25;
    g.shared_glare_near_px = 2.0;
    g.shared_glare_med_px = 8.0;
    g.shared_glare_wide_px = 20.0;

    let mut glyph_mod = mk_mod(
        "mod_glyph_01",
        GlitchModuleKind::GlyphDamage,
        "Optional Text Glyph Damage",
        &[
            ("cluster_prob", 0.12),
            ("cadence_frames", 2.0),
            ("dup_prob", 0.15),
        ],
        &[("layout_mode", "preserve_layout"), ("sub_mode", "scramble")],
        &[],
        Some("evt_assembly_accents"),
    );
    // Optional for text layers only (§18.4); disabled by default for raster logo assets
    glyph_mod.enabled = false;

    g.modules = vec![
        mk_mod(
            "mod_reveal_01",
            GlitchModuleKind::FragmentReveal,
            "Edge-Weighted Fragment Reveal",
            &[
                ("progress", 1.0),
                ("min_size", 6.0),
                ("max_size", 40.0),
                ("softness", 0.03),
                ("settle_frames", 6.0),
                ("init_dx", 24.0),
                ("init_dy", 4.0),
                ("dup_prob", 0.22),
                ("dup_copies", 2.0),
                ("temp_color_mix", 0.80),
                ("emission_gain", 1.8),
                ("preserve_final", 1.0),
            ],
            &[
                ("layout", "horizontal_blocks"),
                ("order", "edge_first"),
                ("hidden_fill", "transparent"),
            ],
            &["#D9381E", "#FF8A2B", "#24DDEB"],
            None,
        ),
        glyph_mod,
        mk_mod(
            "mod_inject_01",
            GlitchModuleKind::SignalInject,
            "Orange/Cyan Assembly Accents",
            &[
                ("band_count", 2.0),
                ("min_thickness", 4.0),
                ("max_thickness", 18.0),
                ("detached_count", 22.0),
                ("emission_gain", 1.7),
                ("white_core", 0.20),
            ],
            &[
                ("orientation", "horizontal"),
                ("alpha_policy", "respect_source_alpha"),
                ("blend", "add_emission"),
            ],
            &["#D9381E", "#FF8A2B", "#24DDEB"],
            Some("evt_assembly_accents"),
        ),
        mk_mod(
            "mod_desync_01",
            GlitchModuleKind::ChannelDesync,
            "Assembly Chromatic Snap",
            &[
                ("r_dx", -2.0),
                ("g_dx", 0.0),
                ("b_dx", 3.0),
                ("r_delay", 0.0),
                ("g_delay", 0.0),
                ("b_delay", 0.0),
            ],
            &[("color_domain", "rgb"), ("alpha_policy", "follow_source")],
            &[],
            Some("evt_assembly_accents"),
        ),
    ];

    let orange = [255, 138, 43];
    let cyan = [36, 221, 235];
    // 126-frame timeline (f0..125): f0..75 progressive luminous assembly -> f76..95 stabilized
    // with brief event interruption at f82..84 -> f96..125 exact clean source (zero active tracks -> exact bypass!)
    g.event_tracks = vec![
        authored_burst_track(
            "evt_reveal_progress",
            "Title Assembly Spine (f0..75)",
            7042,
            vec![mk_event(
                "rev_main",
                "Fragment Assembly",
                0,
                76,
                10,
                18,
                1.0,
                EnvelopeEasing::Smoothstep,
                7042,
                orange,
                &[],
            )],
            vec![
                bind_prop(
                    "mod_reveal_01",
                    "progress",
                    EventOutputField::Progress,
                    BindingCombine::Replace,
                    0.0,
                    1.0,
                    1.0,
                ),
                bind_prop(
                    "mod_reveal_01",
                    "temp_color_mix",
                    EventOutputField::Progress,
                    BindingCombine::Replace,
                    1.0,
                    0.0,
                    0.0,
                ),
                bind_prop(
                    "mod_reveal_01",
                    "emission_gain",
                    EventOutputField::Energy,
                    BindingCombine::Replace,
                    0.5,
                    2.5,
                    0.0,
                ),
            ],
        ),
        authored_burst_track(
            "evt_assembly_accents",
            "Interruptions & Cyan Accents",
            7043,
            vec![
                mk_event("asm_orange", "Luminous Assembly", 10, 15, 2, 3, 0.85, EnvelopeEasing::Linear, 710, orange, &[]),
                mk_event("asm_int_28", "Interrupt f28", 28, 1, 0, 0, 0.90, EnvelopeEasing::Stepped, 728, orange, &[]),
                mk_event("asm_int_34", "Interrupt f34", 34, 1, 0, 0, 0.85, EnvelopeEasing::Stepped, 734, orange, &[]),
                mk_event("asm_cyan", "Cyan Data Ticks", 40, 20, 3, 5, 0.70, EnvelopeEasing::Linear, 740, cyan, &[]),
                mk_event("asm_int_82", "Late Glitch Accent", 82, 3, 0, 1, 0.65, EnvelopeEasing::Linear, 782, cyan, &[]),
            ],
            vec![
                bind_amount("mod_inject_01"),
                bind_amount("mod_desync_01"),
                bind_amount("mod_glyph_01"),
            ],
        ),
    ];

    g.macros = vec![
        mk_macro("displacement", "Initial Scatter", 0.50, &[
            ("mod_reveal_01", "init_dx", 4.0, 64.0),
            ("mod_reveal_01", "dup_prob", 0.0, 0.50),
        ]),
        mk_macro("assembly_glow", "Assembly Emission", 0.55, &[
            ("mod_inject_01", "emission_gain", 0.4, 3.5),
        ]),
    ];

    GlitchPresetMeta {
        id: "digital_title_assembly".into(),
        name: "Digital Title Assembly".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["flagship".into(), "reveal".into(), "title".into(), "logo".into(), "alpha".into()],
        description: "126-frame luminous logo/title reconstruction from sparse red-orange edge fragments through cyan glitch accents to pixel-identical original source at f96..125. Respects transparent alpha.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: false,
        preview_frames: [2, 30, 110],
        group: g,
    }
}

// ============================================================================
// Broader Library Presets 5..28 (§18.5)
// ============================================================================

/// Preset 5: Cybernetic Breakdown
fn preset_cybernetic_breakdown() -> GlitchPresetMeta {
    let mut g = base_group("cybernetic_breakdown", 5005, TimingMode::Events, 3);
    g.shared_glare_enabled = true;
    g.shared_glare_strength = 0.24;

    let mut tf_opt = mk_mod(
        "mod_time_01",
        GlitchModuleKind::TimeFragments,
        "Optional Temporal Freeze (2-4f)",
        &[("delay_min", 2.0), ("delay_max", 4.0), ("coverage", 0.16), ("hold_duration", 3.0)],
        &[("layout", "rect_grid"), ("mode", "fixed_delay")],
        &[],
        Some("evt_cb_burst"),
    );
    tf_opt.enabled = false;

    g.modules = vec![
        mk_mod(
            "mod_frag_01",
            GlitchModuleKind::Fragment,
            "Cross H/V Fragmentation",
            &[("min_thickness", 14.0), ("max_thickness", 40.0), ("coverage", 0.22), ("dx", 32.0), ("dy", 5.0), ("severity", 0.60)],
            &[("layout", "cross_grid")],
            &[],
            Some("evt_cb_burst"),
        ),
        mk_mod(
            "mod_block_01",
            GlitchModuleKind::BlockDamage,
            "Macroblock 24x16 Damage",
            &[("block_w", 24.0), ("block_h", 16.0), ("coverage", 0.15), ("shift_px", 24.0)],
            &[],
            &[],
            Some("evt_cb_burst"),
        ),
        mk_mod(
            "mod_inject_01",
            GlitchModuleKind::SignalInject,
            "Dual Cyan Breakdown Bands",
            &[("band_count", 2.0), ("min_thickness", 40.0), ("max_thickness", 90.0), ("emission_gain", 2.2)],
            &[("orientation", "horizontal")],
            &["#1734A0", "#24DDEB", "#D6FFFF"],
            Some("evt_cb_burst"),
        ),
        mk_mod(
            "mod_desync_01",
            GlitchModuleKind::ChannelDesync,
            "Channel Split (-4 / 0 / +6)",
            &[("r_dx", -4.0), ("g_dx", 0.0), ("b_dx", 6.0)],
            &[],
            &[],
            Some("evt_cb_burst"),
        ),
        tf_opt,
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_cb_burst",
        "8-Frame Breakdown Burst",
        5005,
        vec![mk_event("cb_01", "Breakdown Burst", 0, 8, 1, 3, 1.0, EnvelopeEasing::Linear, 5005, [36, 221, 235], &[])],
        vec![
            bind_amount("mod_frag_01"),
            bind_amount("mod_block_01"),
            bind_amount("mod_inject_01"),
            bind_amount("mod_desync_01"),
            bind_amount("mod_time_01"),
        ],
    )];

    g.macros = vec![
        mk_macro("severity", "Severity", 0.60, &[("mod_frag_01", "severity", 0.1, 1.2), ("mod_block_01", "coverage", 0.05, 0.45)]),
        mk_macro("band_energy", "Band Energy", 0.50, &[("mod_inject_01", "emission_gain", 0.5, 4.5)]),
        mk_macro("temporal_mix", "Temporal Mix", 0.25, &[("mod_time_01", "coverage", 0.0, 0.50)]),
    ];

    GlitchPresetMeta {
        id: "cybernetic_breakdown".into(),
        name: "Cybernetic Breakdown".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["cybernetic".into(), "cyan".into(), "burst".into(), "blocks".into()],
        description: "Punchy 8-frame cross-grid fragmentation, 24x16 macroblocks, dual cyan injection bands, wide RGB split, and optional 2-4f temporal freeze.".into(),
        requires_temporal: false,
        history_frames: 4,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 3, 10],
        group: g,
    }
}

/// Preset 6: Neural Link Failure
fn preset_neural_link_failure() -> GlitchPresetMeta {
    let mut g = base_group("neural_link_failure", 5006, TimingMode::Events, 13);
    g.modules = vec![
        mk_mod(
            "mod_frag_01",
            GlitchModuleKind::Fragment,
            "Edge/Luma Local Fragmentation",
            &[("min_thickness", 6.0), ("max_thickness", 18.0), ("coverage", 0.12), ("dx", 15.0), ("dy", 2.0)],
            &[("layout", "luma_edge")],
            &[],
            Some("evt_nlf_double"),
        ),
        mk_mod(
            "mod_time_01",
            GlitchModuleKind::TimeFragments,
            "Delayed Neural Fragments (1-4f)",
            &[("delay_min", 1.0), ("delay_max", 4.0), ("coverage", 0.20), ("hold_duration", 2.0)],
            &[("layout", "rect_grid")],
            &[],
            Some("evt_nlf_double"),
        ),
        mk_mod(
            "mod_static_01",
            GlitchModuleKind::Static,
            "Fine Neural Static",
            &[("density", 0.05), ("amplitude", 0.22)],
            &[("mode", "clustered_speckle")],
            &["#3BF0FF", "#6145FF", "#FFFFFF"],
            Some("evt_nlf_double"),
        ),
        mk_mod(
            "mod_glyph_01",
            GlitchModuleKind::GlyphDamage,
            "HUD Glyph Dropout",
            &[("cluster_prob", 0.15), ("dup_prob", 0.12), ("cadence_frames", 2.0)],
            &[("sub_mode", "dropout"), ("layout_mode", "preserve_layout")],
            &[],
            Some("evt_nlf_double"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_nlf_double",
        "Double Link Drop",
        5006,
        vec![
            mk_event("nlf_a", "Drop A (f12)", 12, 4, 1, 1, 1.0, EnvelopeEasing::Linear, 601, [97, 69, 255], &[]),
            mk_event("nlf_b", "Aftershock (f21)", 21, 2, 0, 1, 0.80, EnvelopeEasing::Linear, 602, [97, 69, 255], &[]),
        ],
        vec![
            bind_amount("mod_frag_01"),
            bind_amount("mod_time_01"),
            bind_amount("mod_static_01"),
            bind_amount("mod_glyph_01"),
        ],
    )];

    g.macros = vec![
        mk_macro("mask_coverage", "Local Coverage", 0.40, &[("mod_frag_01", "coverage", 0.04, 0.45), ("mod_time_01", "coverage", 0.05, 0.50)]),
        mk_macro("recovery", "HUD Dropout", 0.35, &[("mod_glyph_01", "cluster_prob", 0.0, 0.50)]),
    ];

    GlitchPresetMeta {
        id: "neural_link_failure".into(),
        name: "Neural Link Failure".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["temporal".into(), "hud".into(), "luma-mask".into(), "double-tap".into()],
        description: "Edge/luma-masked fragmentation, 1-4f delayed temporal fragments, light electronic static, and HUD glyph dropout triggered in a f12 (4f) + f21 (2f) double drop.".into(),
        requires_temporal: true,
        history_frames: 4,
        is_transition: false,
        flash_warning: false,
        preview_frames: [0, 13, 25],
        group: g,
    }
}

/// Preset 7: Corrupted Broadcast
fn preset_corrupted_broadcast() -> GlitchPresetMeta {
    let mut g = base_group("corrupted_broadcast", 5007, TimingMode::Events, 6);
    g.modules = vec![
        mk_mod(
            "mod_block_01",
            GlitchModuleKind::BlockDamage,
            "Broadcast Macroblocks (32x16)",
            &[("block_w", 32.0), ("block_h", 16.0), ("coverage", 0.20), ("clustering", 0.65)],
            &[],
            &[],
            Some("evt_bcast"),
        ),
        mk_mod(
            "mod_pkt_01",
            GlitchModuleKind::PacketLoss,
            "Packet-Loss Propagation",
            &[("block_w", 32.0), ("block_h", 16.0), ("ttl_min", 2.0), ("ttl_max", 8.0), ("prop_prob", 0.18), ("coverage", 0.14)],
            &[("topology", "four_neighbor"), ("conceal_mode", "previous_valid")],
            &[],
            Some("evt_bcast"),
        ),
        mk_mod(
            "mod_raster_01",
            GlitchModuleKind::RasterDamage,
            "Broadcast Sync & Chroma Phase",
            &[("hsync_amp", 12.0), ("hsync_tear", 0.30), ("chroma_phase_deg", 15.0), ("line_jitter", 4.0)],
            &[],
            &[],
            Some("evt_bcast"),
        ),
        mk_mod(
            "mod_static_01",
            GlitchModuleKind::Static,
            "Broadcast Scanline Static",
            &[("density", 0.07), ("amplitude", 0.22)],
            &[("mode", "scanline")],
            &["#FFFFFF", "#C8E6FF", "#90B8FF"],
            Some("evt_bcast"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_bcast",
        "18-Frame Broadcast Interference",
        5007,
        vec![mk_event("bc_01", "Signal Drop", 0, 18, 2, 6, 1.0, EnvelopeEasing::Linear, 5007, [245, 188, 56], &[])],
        vec![
            bind_amount("mod_block_01"),
            bind_amount("mod_pkt_01"),
            bind_amount("mod_raster_01"),
            bind_amount("mod_static_01"),
        ],
    )];

    g.macros = vec![
        mk_macro("signal_stability", "Signal Instability", 0.50, &[("mod_pkt_01", "prop_prob", 0.05, 0.45), ("mod_raster_01", "hsync_amp", 2.0, 32.0)]),
        mk_macro("block_size", "Block Size", 0.40, &[("mod_block_01", "block_w", 16.0, 64.0), ("mod_pkt_01", "block_w", 16.0, 64.0)]),
    ];

    GlitchPresetMeta {
        id: "corrupted_broadcast".into(),
        name: "Corrupted Broadcast".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["broadcast".into(), "packet-loss".into(), "raster".into(), "temporal".into()],
        description: "Single 18-frame broadcast transmission glitch with 32x16 macroblocks, 4-neighbor packet-loss propagation, 12 px H-sync jitter, 15 deg chroma phase shift, and scanline static.".into(),
        requires_temporal: true,
        history_frames: 8,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 6, 20],
        group: g,
    }
}

/// Preset 8: Digital Avalanche
fn preset_digital_avalanche() -> GlitchPresetMeta {
    let mut g = base_group("digital_avalanche", 5008, TimingMode::Events, 12);
    g.modules = vec![
        mk_mod(
            "mod_block_01",
            GlitchModuleKind::BlockDamage,
            "16x16 Block Cascade",
            &[
                ("block_w", 16.0),
                ("block_h", 16.0),
                ("coverage", 0.10),
                ("w_displace", 0.15),
                ("w_duplicate", 0.45),
                ("w_dropout", 0.40),
                ("w_chroma", 0.0),
            ],
            &[],
            &[],
            Some("evt_aval"),
        ),
        mk_mod(
            "mod_pkt_01",
            GlitchModuleKind::PacketLoss,
            "Avalanche Propagation (Max 65%)",
            &[
                ("block_w", 16.0),
                ("block_h", 16.0),
                ("coverage", 0.10),
                ("prop_prob", 0.30),
                ("max_coverage", 0.65),
                ("ttl_min", 3.0),
                ("ttl_max", 10.0),
                ("resync_interval", 24.0),
            ],
            &[("topology", "eight_neighbor"), ("conceal_mode", "nearest_neighbor")],
            &[],
            Some("evt_aval"),
        ),
        mk_mod(
            "mod_gate_01",
            GlitchModuleKind::SourceGate,
            "Peak Source Dip (0.65)",
            &[("visibility", 1.0)],
            &[("blackout_mode", "opaque_black")],
            &[],
            None,
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_aval",
        "24-Frame Avalanche Resync",
        5008,
        vec![mk_event("av_01", "Cascade", 0, 24, 6, 4, 1.0, EnvelopeEasing::ExpIn, 5008, [235, 64, 74], &[])],
        vec![
            bind_amount("mod_block_01"),
            bind_amount("mod_pkt_01"),
            bind_prop(
                "mod_gate_01",
                "visibility",
                EventOutputField::Energy,
                BindingCombine::Replace,
                1.0,
                0.65,
                1.0,
            ),
        ],
    )];

    g.macros = vec![
        mk_macro("propagation", "Propagation Rate", 0.55, &[("mod_pkt_01", "prop_prob", 0.10, 0.55), ("mod_pkt_01", "max_coverage", 0.30, 0.85)]),
        mk_macro("recovery", "Resync Cadence", 0.50, &[("mod_pkt_01", "ttl_max", 4.0, 16.0)]),
    ];

    GlitchPresetMeta {
        id: "digital_avalanche".into(),
        name: "Digital Avalanche".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["packet-loss".into(), "propagation".into(), "temporal".into(), "cascade".into()],
        description: "24-frame runaway 16x16 macroblock avalanche propagating up to 65% coverage with block duplication/dropout, peak source dip to 0.65, and clean keyframe resync at end.".into(),
        requires_temporal: true,
        history_frames: 10,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 12, 26],
        group: g,
    }
}

/// Preset 9: Holographic Interference
fn preset_holographic_interference() -> GlitchPresetMeta {
    let mut g = base_group("holographic_interference", 5009, TimingMode::Manual, 12);
    g.shared_glare_enabled = true;
    g.shared_glare_strength = 0.20;
    g.shared_glare_threshold = 0.65;
    g.shared_glare_near_px = 2.0;
    g.shared_glare_med_px = 6.0;
    g.shared_glare_wide_px = 14.0;

    g.modules = vec![
        mk_mod(
            "mod_frag_01",
            GlitchModuleKind::Fragment,
            "Fine Hologram Strips (1-6px)",
            &[("min_thickness", 1.0), ("max_thickness", 6.0), ("count", 96.0), ("coverage", 0.15), ("dx", 7.0), ("dy", 0.0), ("hold_frames", 2.0)],
            &[("layout", "horizontal"), ("random_mode", "hold")],
            &[],
            None,
        ),
        mk_mod(
            "mod_desync_01",
            GlitchModuleKind::ChannelDesync,
            "Hologram Chroma Split",
            &[("r_dx", -2.0), ("g_dx", 0.0), ("b_dx", 4.0), ("b_gain", 1.15), ("r_gain", 0.85)],
            &[],
            &[],
            None,
        ),
        mk_mod(
            "mod_raster_01",
            GlitchModuleKind::RasterDamage,
            "Fine Raster Carrier",
            &[("hsync_amp", 3.0), ("hsync_freq", 6.0), ("ringing", 0.12), ("ringing_freq", 0.45)],
            &[],
            &[],
            None,
        ),
        mk_mod(
            "mod_inject_01",
            GlitchModuleKind::SignalInject,
            "Subtle Cyan Carrier Glow",
            &[
                ("band_count", 3.0),
                ("min_thickness", 2.0),
                ("max_thickness", 10.0),
                ("emission_gain", 0.70),
                ("carrier_freq", 220.0),
                ("carrier_contrast", 0.35),
                ("coarse_hole_coverage", 0.25),
                ("detached_count", 10.0),
            ],
            &[("blend", "add_emission"), ("waveform", "raster"), ("random_mode", "hold")],
            &["#1250B5", "#24DDEB", "#9DFBFF"],
            None,
        ),
    ];

    g.macros = vec![
        mk_macro("fine_pitch", "Fine Pitch", 0.45, &[("mod_frag_01", "max_thickness", 2.0, 14.0), ("mod_inject_01", "carrier_freq", 80.0, 360.0)]),
        mk_macro("tint_energy", "Hologram Tint", 0.50, &[("mod_inject_01", "emission_gain", 0.15, 1.8), ("mod_desync_01", "b_dx", 1.0, 8.0)]),
    ];

    GlitchPresetMeta {
        id: "holographic_interference".into(),
        name: "Holographic Interference".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["hologram".into(), "continuous".into(), "cyan".into(), "fine".into(), "stateless".into()],
        description: "Continuous low-intensity holographic shimmer combining 1-6 px micro-strips, subtle RGB split, fine raster carrier, subdued cyan emission, and delicate Phosphor Glare.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: false,
        preview_frames: [0, 12, 24],
        group: g,
    }
}

/// Preset 10: Codec Meltdown
fn preset_codec_meltdown() -> GlitchPresetMeta {
    let mut g = base_group("codec_meltdown", 5010, TimingMode::Events, 7);
    g.modules = vec![
        mk_mod(
            "mod_motion_01",
            GlitchModuleKind::MotionDamage,
            "Artistic Motion-Vector Melt",
            &[
                ("block_w", 32.0),
                ("block_h", 16.0),
                ("coverage", 0.32),
                ("vector_gain", 1.6),
                ("vector_jitter", 12.0),
                ("retention", 0.80),
                ("residual_gain", 0.20),
                ("resync_interval", 15.0),
            ],
            &[("mode", "artistic"), ("cross_cut", "reset")],
            &[],
            Some("evt_codec"),
        ),
        mk_mod(
            "mod_comp_01",
            GlitchModuleKind::Compression,
            "DCT 8x8 AC Drop (25%)",
            &[("block_size", 8.0), ("ac_drop_prob", 0.25), ("coverage", 0.40), ("quant_step", 0.12)],
            &[("mode", "dct_blocks"), ("chroma_mode", "420")],
            &[],
            Some("evt_codec"),
        ),
        mk_mod(
            "mod_block_01",
            GlitchModuleKind::BlockDamage,
            "Chroma Macroblock Error",
            &[("block_w", 32.0), ("block_h", 16.0), ("coverage", 0.15), ("w_displace", 0.20), ("w_duplicate", 0.15), ("w_dropout", 0.05), ("w_chroma", 0.60)],
            &[],
            &[],
            Some("evt_codec"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_codec",
        "15-Frame Codec Meltdown",
        5010,
        vec![mk_event("cm_01", "Datamosh Burst", 0, 15, 2, 3, 1.0, EnvelopeEasing::Linear, 5010, [56, 224, 152], &[])],
        vec![bind_amount("mod_motion_01"), bind_amount("mod_comp_01"), bind_amount("mod_block_01")],
    )];

    g.macros = vec![
        mk_macro("motion", "Motion Smear", 0.60, &[("mod_motion_01", "vector_gain", 0.5, 3.0), ("mod_motion_01", "retention", 0.3, 0.95)]),
        mk_macro("residual", "DCT / Residual", 0.40, &[("mod_motion_01", "residual_gain", 0.0, 0.8), ("mod_comp_01", "ac_drop_prob", 0.05, 0.65)]),
        mk_macro("recovery", "Resync Window", 0.50, &[("mod_motion_01", "resync_interval", 6.0, 30.0)]),
    ];

    GlitchPresetMeta {
        id: "codec_meltdown".into(),
        name: "Codec Meltdown".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["datamosh".into(), "codec".into(), "dct".into(), "motion".into(), "temporal".into()],
        description: "15-frame artistic motion-vector datamosh with 32x16 flow gain 1.6, 8x8 DCT AC coefficient drop, chroma block errors, and explicit resync recovery.".into(),
        requires_temporal: true,
        history_frames: 16,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 7, 18],
        group: g,
    }
}

/// Preset 11: Data Stream
fn preset_data_stream() -> GlitchPresetMeta {
    let mut g = base_group("data_stream", 5011, TimingMode::Events, 5);
    g.modules = vec![
        mk_mod(
            "mod_sort_01",
            GlitchModuleKind::PixelSort,
            "Horizontal Luma Pixel Sort",
            &[("threshold_min", 0.25), ("threshold_max", 0.90), ("min_run", 6.0), ("max_run", 128.0)],
            &[("direction", "horizontal"), ("sort_key", "luma"), ("order", "ascending"), ("mode", "sort")],
            &[],
            Some("evt_dstream"),
        ),
        mk_mod(
            "mod_stream_01",
            GlitchModuleKind::PixelStream,
            "Horizontal Coordinate Stream",
            &[("collapse", 0.50), ("strip_width", 3.0), ("address_jitter", 0.0), ("coverage", 0.35), ("stream_length", 0.85)],
            &[("direction", "horizontal"), ("source_select", "bright_edge"), ("variant", "strip_stretch")],
            &[],
            Some("evt_dstream"),
        ),
        mk_mod(
            "mod_inject_01",
            GlitchModuleKind::SignalInject,
            "Cyan/Orange Data Spark Emission",
            &[("band_count", 2.0), ("min_thickness", 2.0), ("max_thickness", 10.0), ("detached_count", 16.0), ("emission_gain", 1.25)],
            &[("orientation", "horizontal"), ("blend", "add_emission"), ("alpha_policy", "respect_source_alpha")],
            &["#24DDEB", "#FF8A2B", "#FFF0D0"],
            Some("evt_dstream"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_dstream",
        "12-Frame Data Stream",
        5011,
        vec![mk_event("ds_01", "Data Stream", 0, 12, 2, 3, 1.0, EnvelopeEasing::Smoothstep, 5011, [36, 221, 235], &[])],
        vec![bind_amount("mod_sort_01"), bind_amount("mod_stream_01"), bind_amount("mod_inject_01")],
    )];

    g.macros = vec![
        mk_macro("run_length", "Sort Run Length", 0.50, &[("mod_sort_01", "max_run", 24.0, 256.0)]),
        mk_macro("stream_coverage", "Stream Coverage", 0.50, &[("mod_stream_01", "coverage", 0.10, 0.80), ("mod_stream_01", "collapse", 0.15, 0.90)]),
    ];

    GlitchPresetMeta {
        id: "data_stream".into(),
        name: "Data Stream".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["pixel-sort".into(), "stream".into(), "smear".into(), "stateless".into()],
        description: "12-frame horizontal pixel sorting (0.25-0.90 luma threshold, 128 px runs) paired with bright-edge strip stretching and crisp cyan/orange emission ticks.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 5, 14],
        group: g,
    }
}

/// Preset 12: Analog Overdrive
fn preset_analog_overdrive() -> GlitchPresetMeta {
    let mut g = base_group("analog_overdrive", 5012, TimingMode::Events, 4);
    g.modules = vec![
        mk_mod(
            "mod_raster_01",
            GlitchModuleKind::RasterDamage,
            "Circuit Ringing & Sync Drift",
            &[("ringing", 0.25), ("ringing_freq", 0.38), ("hsync_amp", 9.0), ("chroma_phase_deg", 20.0), ("crosstalk", 0.20)],
            &[],
            &[],
            Some("evt_analog"),
        ),
        mk_mod(
            "mod_overload_01",
            GlitchModuleKind::Overload,
            "Source Rail Saturation (Gain 2 / Rail 3)",
            &[("gain", 2.0), ("rail", 3.0), ("chroma_gain", 1.30), ("white_core", 0.20), ("source_attenuation", 0.0)],
            &[("target", "source"), ("shaper", "soft_clip")],
            &[],
            Some("evt_analog"),
        ),
        mk_mod(
            "mod_static_01",
            GlitchModuleKind::Static,
            "Analog Line Noise",
            &[("density", 0.09), ("amplitude", 0.16), ("correlation", 0.75)],
            &[("mode", "scanline")],
            &["#FFF4E0", "#FFC288", "#FF7A59"],
            Some("evt_analog"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_analog",
        "10-Frame Analog Surge",
        5012,
        vec![mk_event("ao_01", "Overdrive", 0, 10, 2, 3, 1.0, EnvelopeEasing::Smoothstep, 5012, [255, 154, 64], &[])],
        vec![bind_amount("mod_raster_01"), bind_amount("mod_overload_01"), bind_amount("mod_static_01")],
    )];

    g.macros = vec![
        mk_macro("rail", "Saturation Rail", 0.50, &[("mod_overload_01", "rail", 1.0, 6.0), ("mod_overload_01", "gain", 1.0, 4.0)]),
        mk_macro("ringing", "Analog Ringing", 0.45, &[("mod_raster_01", "ringing", 0.0, 0.70)]),
        mk_macro("drift", "Sync Drift", 0.45, &[("mod_raster_01", "hsync_amp", 0.0, 24.0), ("mod_raster_01", "chroma_phase_deg", 0.0, 60.0)]),
    ];

    GlitchPresetMeta {
        id: "analog_overdrive".into(),
        name: "Analog Overdrive".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["analog".into(), "ringing".into(), "overload".into(), "raster".into(), "stateless".into()],
        description: "10-frame analog circuit overdrive with ringing 0.25, 9 px H-sync sway, 20 deg chroma phase drift, and soft-clip source rail saturation.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 4, 12],
        group: g,
    }
}

/// Preset 13: Terminal Corruption
fn preset_terminal_corruption() -> GlitchPresetMeta {
    let mut g = base_group("terminal_corruption", 5013, TimingMode::Events, 2);
    g.modules = vec![
        mk_mod(
            "mod_glyph_01",
            GlitchModuleKind::GlyphDamage,
            "Hex/Binary Glyph Scramble",
            &[("cluster_prob", 0.18), ("cadence_frames", 2.0), ("dup_prob", 0.10)],
            &[("alphabet", "010123456789ABCDEF"), ("sub_mode", "scramble"), ("layout_mode", "preserve_layout")],
            &[],
            Some("evt_term"),
        ),
        mk_mod(
            "mod_block_01",
            GlitchModuleKind::BlockDamage,
            "8x8 Terminal Cells",
            &[("block_w", 8.0), ("block_h", 8.0), ("coverage", 0.12), ("shift_px", 12.0)],
            &[],
            &[],
            Some("evt_term"),
        ),
        mk_mod(
            "mod_bit_01",
            GlitchModuleKind::BitDamage,
            "Low-Nibble 0x0F XOR",
            &[("bit_depth", 8.0), ("plane_mask", 15.0), ("operand", 15.0), ("coverage", 0.22), ("block_w", 8.0), ("block_h", 8.0)],
            &[("op", "xor"), ("hdr_mode", "preserve_residual")],
            &[],
            Some("evt_term"),
        ),
        mk_mod(
            "mod_inject_01",
            GlitchModuleKind::SignalInject,
            "Tiny Red/Cyan Terminal Bars",
            &[("band_count", 2.0), ("min_thickness", 2.0), ("max_thickness", 8.0), ("detached_count", 14.0), ("emission_gain", 1.45)],
            &[("orientation", "horizontal"), ("blend", "replace")],
            &["#FF3B4E", "#24DDEB", "#E8FFFF"],
            Some("evt_term"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_term",
        "6-Frame Terminal Glitch",
        5013,
        vec![mk_event("tc_01", "Terminal Burst", 0, 6, 1, 2, 1.0, EnvelopeEasing::Linear, 5013, [255, 59, 78], &[])],
        vec![
            bind_amount("mod_glyph_01"),
            bind_amount("mod_block_01"),
            bind_amount("mod_bit_01"),
            bind_amount("mod_inject_01"),
        ],
    )];

    g.macros = vec![
        mk_macro("corruption_density", "Corruption Density", 0.45, &[("mod_glyph_01", "cluster_prob", 0.05, 0.50), ("mod_bit_01", "coverage", 0.05, 0.65)]),
        mk_macro("bar_energy", "Alert Bars", 0.50, &[("mod_inject_01", "emission_gain", 0.4, 3.0)]),
    ];

    GlitchPresetMeta {
        id: "terminal_corruption".into(),
        name: "Terminal Corruption".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["terminal".into(), "glyphs".into(), "bit-damage".into(), "hud".into(), "stateless".into()],
        description: "6-frame terminal corruption combining layout-preserving hex/binary glyph substitution, 8x8 cell blocks, 0x0F low-nibble XOR bit-damage, and crisp red/cyan alert bars.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 2, 8],
        group: g,
    }
}

/// Preset 14: Satellite Dropout
fn preset_satellite_dropout() -> GlitchPresetMeta {
    let mut g = base_group("satellite_dropout", 5014, TimingMode::Events, 9);
    g.modules = vec![
        mk_mod(
            "mod_block_01",
            GlitchModuleKind::BlockDamage,
            "32x32 Satellite Freeze Blocks",
            &[("block_w", 32.0), ("block_h", 32.0), ("coverage", 0.18), ("w_displace", 0.0), ("w_duplicate", 0.15), ("w_dropout", 0.15), ("w_chroma", 0.15), ("w_freeze", 0.35), ("w_conceal", 0.20)],
            &[("conceal_mode", "previous_valid")],
            &[],
            Some("evt_sat"),
        ),
        mk_mod(
            "mod_pkt_01",
            GlitchModuleKind::PacketLoss,
            "Orbital Packet Loss (TTL 4-12)",
            &[("block_w", 32.0), ("block_h", 32.0), ("ttl_min", 4.0), ("ttl_max", 12.0), ("prop_prob", 0.12), ("coverage", 0.16)],
            &[("conceal_mode", "previous_valid"), ("topology", "four_neighbor")],
            &[],
            Some("evt_sat"),
        ),
        mk_mod(
            "mod_raster_01",
            GlitchModuleKind::RasterDamage,
            "Subtle Sync Jitter",
            &[("line_jitter", 3.5), ("hsync_amp", 3.0), ("hsync_tear", 0.12)],
            &[],
            &[],
            Some("evt_sat"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_sat",
        "20-Frame Satellite Dropout",
        5014,
        vec![mk_event("sat_01", "Link Fade", 0, 20, 3, 5, 1.0, EnvelopeEasing::Linear, 5014, [130, 180, 255], &[])],
        vec![bind_amount("mod_block_01"), bind_amount("mod_pkt_01"), bind_amount("mod_raster_01")],
    )];

    g.macros = vec![
        mk_macro("loss_prob", "Loss Probability", 0.40, &[("mod_pkt_01", "prop_prob", 0.04, 0.35), ("mod_block_01", "coverage", 0.06, 0.45)]),
        mk_macro("concealment", "Freeze Weight", 0.55, &[("mod_block_01", "w_freeze", 0.10, 0.85)]),
    ];

    GlitchPresetMeta {
        id: "satellite_dropout".into(),
        name: "Satellite Dropout".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["satellite".into(), "packet-loss".into(), "freeze".into(), "temporal".into()],
        description: "20-frame satellite transponder dropout with 32x32 block freezes, TTL 4-12 packet loss concealed from previous valid frames, light sync jitter, and clean recovery.".into(),
        requires_temporal: true,
        history_frames: 12,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 9, 22],
        group: g,
    }
}

/// Preset 15: Broken LCD
fn preset_broken_lcd() -> GlitchPresetMeta {
    let mut g = base_group("broken_lcd", 5015, TimingMode::Manual, 6);
    g.modules = vec![
        mk_mod(
            "mod_disp_01",
            GlitchModuleKind::DisplayFailure,
            "LCD Column Repeat & RGB Subpixel Mute",
            &[
                ("column_repeat_cov", 0.08),
                ("column_width", 2.5),
                ("rgb_col_mute", 0.35),
                ("mask_depth", 0.45),
                ("grid_pitch", 3.0),
                ("hold_frames", 12.0),
            ],
            &[("mask_type", "aperture"), ("random_mode", "hold")],
            &[],
            None,
        ),
        mk_mod(
            "mod_inject_01",
            GlitchModuleKind::SignalInject,
            "Stuck Vertical LCD Driver Streaks",
            &[
                ("band_count", 2.0),
                ("min_thickness", 1.5),
                ("max_thickness", 4.0),
                ("length_frac", 1.0),
                ("vline_count", 4.0),
                ("vline_width", 1.5),
                ("vline_length", 1.0),
                ("detached_count", 6.0),
                ("emission_gain", 1.55),
                ("coarse_hole_coverage", 0.06),
                ("hold_frames", 12.0),
            ],
            &[("orientation", "vertical"), ("distribution", "random"), ("blend", "replace"), ("random_mode", "hold")],
            &["#1BE3A0", "#42B6FF", "#FF4288"],
            None,
        ),
    ];

    g.macros = vec![
        mk_macro("column_count", "Damaged Columns", 0.40, &[("mod_disp_01", "column_repeat_cov", 0.02, 0.30), ("mod_inject_01", "vline_count", 1.0, 14.0)]),
        mk_macro("channel_damage", "Subpixel Mute", 0.45, &[("mod_disp_01", "rgb_col_mute", 0.0, 0.85), ("mod_disp_01", "mask_depth", 0.10, 0.80)]),
    ];

    GlitchPresetMeta {
        id: "broken_lcd".into(),
        name: "Broken LCD".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["lcd".into(), "display".into(), "columns".into(), "static-hold".into(), "stateless".into()],
        description: "Damaged flat-panel LCD matrix with 1-4 px repeated column addresses, independent RGB subpixel mutes, aperture display mask 0.45, and crisp stuck vertical driver streaks.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: false,
        preview_frames: [0, 6, 12],
        group: g,
    }
}

/// Preset 16: VHS Tracking Failure
fn preset_vhs_tracking_failure() -> GlitchPresetMeta {
    let mut g = base_group("vhs_tracking_failure", 5016, TimingMode::Events, 4);
    g.modules = vec![
        mk_mod(
            "mod_raster_01",
            GlitchModuleKind::RasterDamage,
            "VHS H-Sync Tear & Scanline Repeat",
            &[
                ("hsync_amp", 20.0),
                ("hsync_freq", 3.0),
                ("hsync_tear", 0.45),
                ("scanline_repeat", 5.0),
                ("ringing", 0.22),
                ("chroma_phase_deg", 12.0),
                ("dropout_cov", 0.06),
            ],
            &[],
            &[],
            Some("evt_vhs"),
        ),
        mk_mod(
            "mod_desync_01",
            GlitchModuleKind::ChannelDesync,
            "Tape Chroma Smear (2px)",
            &[("r_dx", -2.0), ("g_dx", 0.0), ("b_dx", 2.0)],
            &[("color_domain", "ycbcr"), ("sampling", "linear")],
            &[],
            Some("evt_vhs"),
        ),
        mk_mod(
            "mod_static_01",
            GlitchModuleKind::Static,
            "Head-Switching Tracking Snow",
            &[("density", 0.14), ("amplitude", 0.24), ("correlation", 0.78)],
            &[("mode", "scanline")],
            &["#FFFFFF", "#E2EAFF", "#B8C8FF"],
            Some("evt_vhs"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_vhs",
        "10-Frame VHS Tracking Slip",
        5016,
        vec![mk_event("vhs_01", "Tracking Slip", 0, 10, 2, 4, 1.0, EnvelopeEasing::Smoothstep, 5016, [220, 220, 240], &[])],
        vec![bind_amount("mod_raster_01"), bind_amount("mod_desync_01"), bind_amount("mod_static_01")],
    )];

    g.macros = vec![
        mk_macro("tracking_pos", "Sync Tear", 0.55, &[("mod_raster_01", "hsync_amp", 4.0, 48.0), ("mod_raster_01", "scanline_repeat", 1.0, 12.0)]),
        mk_macro("smear", "Chroma Smear", 0.40, &[("mod_desync_01", "b_dx", 0.5, 8.0), ("mod_raster_01", "ringing", 0.0, 0.60)]),
    ];

    GlitchPresetMeta {
        id: "vhs_tracking_failure".into(),
        name: "VHS Tracking Failure".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["vhs".into(), "analog".into(), "tracking".into(), "raster".into(), "stateless".into()],
        description: "10-frame VHS head-tracking failure with 20 px horizontal sync tear, 3-8 line scanline repeat, YCbCr chroma lag, ringing, and correlated tape snow.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 4, 12],
        group: g,
    }
}

/// Preset 17: Spectral Tearing
fn preset_spectral_tearing() -> GlitchPresetMeta {
    let mut g = base_group("spectral_tearing", 5017, TimingMode::Events, 3);
    g.modules = vec![
        mk_mod(
            "mod_spec_01",
            GlitchModuleKind::SpectralDamage,
            "Directional FFT Sector Drop",
            &[("band_low", 0.15), ("band_high", 0.70), ("sector_angle_deg", 15.0), ("sector_width_deg", 40.0), ("band_gain", 0.15), ("phase_scramble", 0.35)],
            &[("mode", "sector_gain"), ("window", "hann")],
            &[],
            Some("evt_spec"),
        ),
        mk_mod(
            "mod_frag_01",
            GlitchModuleKind::Fragment,
            "8px Line Displacement",
            &[("dx", 8.0), ("dy", 0.0), ("min_thickness", 2.0), ("max_thickness", 14.0), ("coverage", 0.22)],
            &[("layout", "horizontal")],
            &[],
            Some("evt_spec"),
        ),
        mk_mod(
            "mod_desync_01",
            GlitchModuleKind::ChannelDesync,
            "Spectral Hue Cross-Talk",
            &[("r_dx", -3.0), ("b_dx", 3.0), ("m00", 0.92), ("m01", 0.12), ("m21", -0.10), ("m22", 1.08)],
            &[],
            &[],
            Some("evt_spec"),
        ),
        mk_mod(
            "mod_block_01",
            GlitchModuleKind::BlockDamage,
            "Sparse Block Dropout (8%)",
            &[("block_w", 24.0), ("block_h", 16.0), ("coverage", 0.08), ("w_displace", 0.20), ("w_duplicate", 0.10), ("w_dropout", 0.60), ("w_chroma", 0.10)],
            &[],
            &[],
            Some("evt_spec"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_spec",
        "8-Frame Spectral Tear",
        5017,
        vec![mk_event("sp_01", "Spectral Tear", 0, 8, 1, 2, 1.0, EnvelopeEasing::Smoothstep, 5017, [160, 96, 255], &[])],
        vec![bind_amount("mod_spec_01"), bind_amount("mod_frag_01"), bind_amount("mod_desync_01"), bind_amount("mod_block_01")],
    )];

    g.macros = vec![
        mk_macro("freq_dir", "Frequency Direction", 0.50, &[("mod_spec_01", "sector_angle_deg", -90.0, 90.0)]),
        mk_macro("bandwidth", "Spectral Bandwidth", 0.55, &[("mod_spec_01", "sector_width_deg", 10.0, 90.0), ("mod_spec_01", "phase_scramble", 0.0, 0.85)]),
    ];

    GlitchPresetMeta {
        id: "spectral_tearing".into(),
        name: "Spectral Tearing".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["fft".into(), "spectral".into(), "frequency".into(), "stateless".into()],
        description: "8-frame frequency-domain directional FFT sector tearing combined with 8 px horizontal line jitter, cross-talk hue separation, and 8% block dropout.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 3, 10],
        group: g,
    }
}

/// Preset 18: Chromatic Stutter
fn preset_chromatic_stutter() -> GlitchPresetMeta {
    let mut g = base_group("chromatic_stutter", 5018, TimingMode::Events, 2);
    g.modules = vec![
        mk_mod(
            "mod_desync_01",
            GlitchModuleKind::ChannelDesync,
            "Temporal RGB Split (0 / -1f / -3f)",
            &[("r_delay", 0.0), ("g_delay", 1.0), ("b_delay", 3.0), ("r_dx", -2.0), ("g_dx", 0.0), ("b_dx", 3.0)],
            &[("color_domain", "rgb")],
            &[],
            Some("evt_cstut"),
        ),
        mk_mod(
            "mod_time_01",
            GlitchModuleKind::TimeFragments,
            "Block Time Stutter (1-3f)",
            &[("delay_min", 1.0), ("delay_max", 3.0), ("block_w", 32.0), ("block_h", 24.0), ("coverage", 0.22)],
            &[("layout", "rect_grid")],
            &[],
            Some("evt_cstut"),
        ),
        mk_mod(
            "mod_static_01",
            GlitchModuleKind::Static,
            "Restrained Speckle",
            &[("density", 0.04), ("amplitude", 0.12)],
            &[("mode", "clustered_speckle")],
            &["#FFFFFF", "#58E0FF", "#FF68B8"],
            Some("evt_cstut"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_cstut",
        "6-Frame Chromatic Stutter",
        5018,
        vec![mk_event("cs_01", "RGB Stutter", 0, 6, 1, 2, 1.0, EnvelopeEasing::Linear, 5018, [88, 224, 255], &[])],
        vec![bind_amount("mod_desync_01"), bind_amount("mod_time_01"), bind_amount("mod_static_01")],
    )];

    g.macros = vec![
        mk_macro("channel_timing", "Channel Delay", 0.50, &[("mod_desync_01", "b_delay", 1.0, 8.0), ("mod_time_01", "delay_max", 1.0, 8.0)]),
        mk_macro("offset", "Spatial Offset", 0.45, &[("mod_desync_01", "r_dx", -10.0, 0.0), ("mod_desync_01", "b_dx", 0.0, 12.0)]),
    ];

    GlitchPresetMeta {
        id: "chromatic_stutter".into(),
        name: "Chromatic Stutter".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["chromatic".into(), "rgb-delay".into(), "stutter".into(), "temporal".into()],
        description: "6-frame temporal channel desynchronization (R 0f, G -1f, B -3f) with spatial -2/0/+3 px split, 1-3f macroblock time stutter, and light sparkle static.".into(),
        requires_temporal: true,
        history_frames: 4,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 2, 8],
        group: g,
    }
}

/// Preset 19: Bitcrusher
fn preset_bitcrusher() -> GlitchPresetMeta {
    let mut g = base_group("bitcrusher", 5019, TimingMode::Manual, 4);
    g.modules = vec![
        mk_mod(
            "mod_bit_01",
            GlitchModuleKind::BitDamage,
            "Low Bit-Plane Strip (Planes 0-3)",
            &[("bit_depth", 8.0), ("plane_mask", 15.0), ("operand", 0.0), ("coverage", 0.65), ("block_w", 8.0), ("block_h", 8.0)],
            &[("op", "mask_clear"), ("hdr_mode", "preserve_residual"), ("random_mode", "static")],
            &[],
            None,
        ),
        mk_mod(
            "mod_bit_xor_02",
            GlitchModuleKind::BitDamage,
            "Sparse MSB Bit-Flip (5%)",
            &[("bit_depth", 8.0), ("plane_mask", 128.0), ("operand", 128.0), ("coverage", 0.05), ("block_w", 8.0), ("block_h", 8.0)],
            &[("op", "xor"), ("hdr_mode", "preserve_residual"), ("random_mode", "hold")],
            &[],
            None,
        ),
    ];

    g.macros = vec![
        mk_macro("bit_depth", "Bit-Plane Strip", 0.50, &[("mod_bit_01", "plane_mask", 3.0, 63.0)]),
        mk_macro("msb_corrupt", "High-Plane XOR", 0.25, &[("mod_bit_xor_02", "coverage", 0.0, 0.25)]),
    ];

    GlitchPresetMeta {
        id: "bitcrusher".into(),
        name: "Bitcrusher".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["bit-damage".into(), "quantize".into(), "xor".into(), "retro".into(), "stateless".into()],
        description: "Deterministic integer bit-plane corruption removing low 2-4 bit planes across 8x8 blocks with optional 5% high-plane MSB XOR glitches while preserving HDR residual.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: false,
        preview_frames: [0, 4, 8],
        group: g,
    }
}

/// Preset 20: Fragmented Memory
fn preset_fragmented_memory() -> GlitchPresetMeta {
    let mut g = base_group("fragmented_memory", 5020, TimingMode::Events, 8);
    g.modules = vec![
        mk_mod(
            "mod_time_01",
            GlitchModuleKind::TimeFragments,
            "Feathered Time Blocks (2-10f)",
            &[
                ("block_w", 40.0),
                ("block_h", 24.0),
                ("delay_min", 2.0),
                ("delay_max", 10.0),
                ("hold_duration", 6.0),
                ("feather", 2.0),
                ("feedback_mix", 0.35),
                ("coverage", 0.34),
            ],
            &[("layout", "rect_grid"), ("mode", "fixed_delay"), ("temporal_interp", "linear")],
            &[],
            Some("evt_fmem"),
        ),
        mk_mod(
            "mod_frag_01",
            GlitchModuleKind::Fragment,
            "Subtle Feathered Memory Shift",
            &[("block_w", 40.0), ("block_h", 24.0), ("dx", 10.0), ("dy", 2.0), ("feather", 2.0), ("coverage", 0.16)],
            &[("layout", "rect_grid"), ("sampling", "linear")],
            &[],
            Some("evt_fmem"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_fmem",
        "18-Frame Memory Fragmentation",
        5020,
        vec![mk_event("fm_01", "Memory Drift", 0, 18, 3, 5, 1.0, EnvelopeEasing::Smoothstep, 5020, [110, 160, 255], &[])],
        vec![bind_amount("mod_time_01"), bind_amount("mod_frag_01")],
    )];

    g.macros = vec![
        mk_macro("memory_delay", "Memory Delay", 0.55, &[("mod_time_01", "delay_max", 2.0, 20.0)]),
        mk_macro("coverage", "Coverage", 0.50, &[("mod_time_01", "coverage", 0.10, 0.70)]),
    ];

    GlitchPresetMeta {
        id: "fragmented_memory".into(),
        name: "Fragmented Memory".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["temporal".into(), "memory".into(), "time-fragments".into(), "feathered".into()],
        description: "18-frame memory fragmentation with 40x24 feathered blocks delayed 2-10 frames, 6f freeze holds, and soft spatial drift.".into(),
        requires_temporal: true,
        history_frames: 12,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 8, 20],
        group: g,
    }
}

/// Preset 21: Frozen Packets
fn preset_frozen_packets() -> GlitchPresetMeta {
    let mut g = base_group("frozen_packets", 5021, TimingMode::Events, 7);
    g.modules = vec![
        mk_mod(
            "mod_pkt_01",
            GlitchModuleKind::PacketLoss,
            "Anchored Frozen Packets (TTL 4-12)",
            &[("block_w", 32.0), ("block_h", 16.0), ("ttl_min", 4.0), ("ttl_max", 12.0), ("coverage", 0.22), ("prop_prob", 0.14), ("decay", 0.85)],
            &[("topology", "four_neighbor"), ("conceal_mode", "previous_valid")],
            &[],
            Some("evt_fpkt"),
        ),
        mk_mod(
            "mod_desync_01",
            GlitchModuleKind::ChannelDesync,
            "Frozen-Region Chroma Error",
            &[("region_only", 1.0), ("r_dx", -2.0), ("b_dx", 2.0), ("b_gain", 1.15)],
            &[],
            &[],
            Some("evt_fpkt"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_fpkt",
        "16-Frame Packet Freeze",
        5021,
        vec![mk_event("fp_01", "Packet Freeze", 0, 16, 2, 4, 1.0, EnvelopeEasing::Linear, 5021, [74, 212, 255], &[])],
        vec![bind_amount("mod_pkt_01"), bind_amount("mod_desync_01")],
    )];

    g.macros = vec![
        mk_macro("frozen_area", "Frozen Area", 0.45, &[("mod_pkt_01", "coverage", 0.05, 0.55)]),
        mk_macro("recovery", "Hold Duration", 0.50, &[("mod_pkt_01", "ttl_max", 4.0, 20.0)]),
    ];

    GlitchPresetMeta {
        id: "frozen_packets".into(),
        name: "Frozen Packets".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["packet-loss".into(), "freeze".into(), "temporal".into(), "concealment".into()],
        description: "16-frame frozen transport packet burst holding damaged 32x16 blocks for 4-12 frames via previous-frame concealment with subtle region-only chroma drift.".into(),
        requires_temporal: true,
        history_frames: 12,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 7, 18],
        group: g,
    }
}

/// Preset 22: Data Rot
fn preset_data_rot() -> GlitchPresetMeta {
    let mut g = base_group("data_rot", 5022, TimingMode::Events, 15);
    g.modules = vec![
        mk_mod(
            "mod_block_01",
            GlitchModuleKind::BlockDamage,
            "Hierarchical Quadtree Blocks (4-64)",
            &[("block_w", 32.0), ("block_h", 32.0), ("subblock_size", 4.0), ("coverage", 0.28), ("w_quantize", 0.30), ("w_dct", 0.30), ("w_dropout", 0.20), ("w_chroma", 0.20)],
            &[("layout", "hierarchical"), ("random_mode", "static")],
            &[],
            Some("evt_rot"),
        ),
        mk_mod(
            "mod_comp_01",
            GlitchModuleKind::Compression,
            "DCT Loss (30%) & DPCM Residual (0.5)",
            &[("block_size", 8.0), ("ac_drop_prob", 0.30), ("dpcm_residual_gain", 0.50), ("coverage", 0.35)],
            &[("mode", "dct_blocks"), ("random_mode", "static")],
            &[],
            Some("evt_rot"),
        ),
        mk_mod(
            "mod_bit_01",
            GlitchModuleKind::BitDamage,
            "Static Storage Bit-Flips (4%)",
            &[("bit_depth", 8.0), ("plane_mask", 240.0), ("operand", 85.0), ("coverage", 0.04)],
            &[("op", "xor"), ("random_mode", "static")],
            &[],
            Some("evt_rot"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_rot",
        "30-Frame Slow Data Rot",
        5022,
        vec![mk_event("dr_01", "Archive Decay", 0, 30, 12, 10, 1.0, EnvelopeEasing::Smoothstep, 5022, [214, 164, 76], &[])],
        vec![bind_amount("mod_block_01"), bind_amount("mod_comp_01"), bind_amount("mod_bit_01")],
    )];

    g.macros = vec![
        mk_macro("granularity", "Block Granularity", 0.50, &[("mod_block_01", "block_w", 8.0, 64.0), ("mod_block_01", "block_h", 8.0, 64.0)]),
        mk_macro("damage_type", "Bit-Rot Severity", 0.45, &[("mod_comp_01", "ac_drop_prob", 0.10, 0.70), ("mod_bit_01", "coverage", 0.01, 0.18)]),
    ];

    GlitchPresetMeta {
        id: "data_rot".into(),
        name: "Data Rot".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["bit-rot".into(), "dct".into(), "hierarchical".into(), "archive".into(), "stateless".into()],
        description: "Slow 30-frame archival bit-rot escalation combining hierarchical 4-64 px blocks, 30% DCT coefficient loss, DPCM residual decay, and static-seed bit flips.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 15, 32],
        group: g,
    }
}

/// Preset 23: Recursive Corruption
fn preset_recursive_corruption() -> GlitchPresetMeta {
    let mut g = base_group("recursive_corruption", 5023, TimingMode::Events, 10);
    // 8-degree linear RGB hue-rotation approximation matrix
    let ang = 8.0_f32.to_radians();
    let (s, c) = ang.sin_cos();
    g.modules = vec![
        mk_mod(
            "mod_time_01",
            GlitchModuleKind::TimeFragments,
            "Bounded Feedback Delay Tap",
            &[("delay_min", 1.0), ("delay_max", 3.0), ("feedback_mix", 0.70), ("coverage", 0.45), ("hold_duration", 2.0)],
            &[("mode", "feedback"), ("layout", "rect_grid")],
            &[],
            Some("evt_rec"),
        ),
        mk_mod(
            "mod_frag_01",
            GlitchModuleKind::Fragment,
            "Recursive Drift (dx 6)",
            &[("dx", 6.0), ("dy", 1.0), ("coverage", 0.25), ("min_thickness", 6.0), ("max_thickness", 28.0)],
            &[("layout", "horizontal")],
            &[],
            Some("evt_rec"),
        ),
        mk_mod(
            "mod_desync_01",
            GlitchModuleKind::ChannelDesync,
            "8-Degree Feedback Color Rotation",
            &[
                ("r_dx", -1.0), ("b_dx", 1.0),
                ("m00", c), ("m01", -s * 0.5), ("m02", s * 0.5),
                ("m10", s * 0.5), ("m11", c), ("m12", -s * 0.5),
                ("m20", -s * 0.5), ("m21", s * 0.5), ("m22", c),
            ],
            &[],
            &[],
            Some("evt_rec"),
        ),
        mk_mod(
            "mod_gate_01",
            GlitchModuleKind::SourceGate,
            "Optional Feedback Attenuation",
            &[("visibility", 0.92)],
            &[("blackout_mode", "preserve_alpha")],
            &[],
            None,
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_rec",
        "20-Frame Recursive Burst",
        5023,
        vec![mk_event("rc_01", "Feedback Loop", 0, 20, 3, 5, 1.0, EnvelopeEasing::Linear, 5023, [227, 54, 235], &[])],
        vec![
            bind_amount("mod_time_01"),
            bind_amount("mod_frag_01"),
            bind_amount("mod_desync_01"),
            bind_prop("mod_gate_01", "visibility", EventOutputField::Energy, BindingCombine::Replace, 1.0, 0.90, 1.0),
        ],
    )];

    g.macros = vec![
        mk_macro("retention", "Feedback Retention", 0.70, &[("mod_time_01", "feedback_mix", 0.20, 0.92)]),
        mk_macro("drift", "Feedback Shift", 0.40, &[("mod_frag_01", "dx", 2.0, 24.0)]),
    ];

    GlitchPresetMeta {
        id: "recursive_corruption".into(),
        name: "Recursive Corruption".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["feedback".into(), "recursive".into(), "temporal".into(), "color-rotation".into()],
        description: "20-frame bounded-history feedback corruption with 0.70 decay retention, 6 px horizontal drift, and 8-degree per-pass cross-talk color rotation.".into(),
        requires_temporal: true,
        history_frames: 6,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 10, 22],
        group: g,
    }
}

/// Preset 24: Frequency Collapse
fn preset_frequency_collapse() -> GlitchPresetMeta {
    let mut g = base_group("frequency_collapse", 5024, TimingMode::Events, 5);
    g.modules = vec![
        mk_mod(
            "mod_spec_01",
            GlitchModuleKind::SpectralDamage,
            "Band-Stop Frequency Collapse",
            &[("band_low", 0.08), ("band_high", 0.55), ("band_gain", 0.20), ("phase_scramble", 0.25)],
            &[("mode", "band_gain"), ("window", "hann")],
            &[],
            Some("evt_fcol"),
        ),
        mk_mod(
            "mod_stream_01",
            GlitchModuleKind::PixelStream,
            "Vertical Stream Collapse (0.4)",
            &[("collapse", 0.40), ("coverage", 0.45), ("strip_width", 4.0), ("stream_width", 18.0)],
            &[("direction", "vertical"), ("sampling", "linear")],
            &[],
            Some("evt_fcol"),
        ),
        mk_mod(
            "mod_overload_01",
            GlitchModuleKind::Overload,
            "Source Gain Recovery",
            &[("gain", 1.35), ("rail", 3.0), ("source_attenuation", 0.0), ("white_core", 0.15)],
            &[("target", "source"), ("shaper", "soft_clip")],
            &[],
            Some("evt_fcol"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_fcol",
        "12-Frame Frequency Collapse",
        5024,
        vec![mk_event("fc_01", "Spectral Collapse", 0, 12, 2, 4, 1.0, EnvelopeEasing::Smoothstep, 5024, [96, 140, 255], &[])],
        vec![bind_amount("mod_spec_01"), bind_amount("mod_stream_01"), bind_amount("mod_overload_01")],
    )];

    g.macros = vec![
        mk_macro("freq_band", "Frequency Band", 0.45, &[("mod_spec_01", "band_high", 0.20, 0.90)]),
        mk_macro("collapse", "Vertical Collapse", 0.40, &[("mod_stream_01", "collapse", 0.10, 0.95)]),
    ];

    GlitchPresetMeta {
        id: "frequency_collapse".into(),
        name: "Frequency Collapse".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["fft".into(), "stream".into(), "collapse".into(), "stateless".into()],
        description: "12-frame FFT band-gain attenuation paired with 0.40 vertical coordinate stream collapse and soft-clip source gain recovery.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 5, 14],
        group: g,
    }
}

/// Preset 25: Digital Ghost
fn preset_digital_ghost() -> GlitchPresetMeta {
    let mut g = base_group("digital_ghost", 5025, TimingMode::Events, 5);
    g.shared_glare_enabled = true;
    g.shared_glare_strength = 0.22;
    g.shared_glare_threshold = 0.72;

    g.modules = vec![
        mk_mod(
            "mod_time_01",
            GlitchModuleKind::TimeFragments,
            "Multi-Tap Delayed Silhouettes (1/3/6f)",
            &[("delay_min", 1.0), ("delay_max", 6.0), ("feedback_mix", 0.40), ("coverage", 0.35), ("feather", 3.0), ("hold_duration", 3.0)],
            &[("layout", "luma_edge"), ("mode", "fixed_delay"), ("temporal_interp", "linear")],
            &[],
            Some("evt_ghost"),
        ),
        mk_mod(
            "mod_desync_01",
            GlitchModuleKind::ChannelDesync,
            "Cyan Spectral Ghost Tint",
            &[("r_gain", 0.72), ("g_gain", 1.15), ("b_gain", 1.35), ("r_delay", 1.0), ("g_delay", 0.0), ("b_delay", 3.0), ("b_dx", 3.0)],
            &[("sampling", "linear")],
            &[],
            Some("evt_ghost"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_ghost",
        "12-Frame Digital Ghost",
        5025,
        vec![mk_event("dg_01", "Ghost Echo", 0, 12, 3, 5, 1.0, EnvelopeEasing::Smoothstep, 5025, [59, 240, 255], &[])],
        vec![bind_amount("mod_time_01"), bind_amount("mod_desync_01")],
    )];

    g.macros = vec![
        mk_macro("delay_span", "Ghost Delay", 0.50, &[("mod_time_01", "delay_max", 2.0, 12.0), ("mod_desync_01", "b_delay", 1.0, 6.0)]),
        mk_macro("ghost_weight", "Ghost Opacity", 0.45, &[("mod_time_01", "feedback_mix", 0.10, 0.75)]),
    ];

    GlitchPresetMeta {
        id: "digital_ghost".into(),
        name: "Digital Ghost".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["ghost".into(), "temporal".into(), "echo".into(), "cyan".into()],
        description: "12-frame delayed luma-masked silhouette echoes (1-6f) with cyan temporal channel offset and restrained downstream Glare.".into(),
        requires_temporal: true,
        history_frames: 8,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 5, 14],
        group: g,
    }
}

/// Preset 26: Residual Memory
fn preset_residual_memory() -> GlitchPresetMeta {
    let mut g = base_group("residual_memory", 5026, TimingMode::Events, 2);
    g.modules = vec![
        mk_mod(
            "mod_gate_01",
            GlitchModuleKind::SourceGate,
            "Opaque Black Background Gate",
            &[("visibility", 0.0), ("gate_generated", 0.0), ("gate_emission", 0.0), ("blackout_all", 0.0)],
            &[("blackout_mode", "opaque_black")],
            &[],
            None,
        ),
        mk_mod(
            "mod_residual_01",
            GlitchModuleKind::Residual,
            "Sparse Violet/Blue Memory Ticks",
            &[("count", 10.0), ("coverage", 0.003), ("hdr_gain", 0.30), ("burst_duration", 2.0), ("quiet_interval", 6.0)],
            &[("quiet_mode", "true")],
            &["#2738CD", "#6145FF", "#896BFF"],
            Some("evt_resmem"),
        ),
    ];

    let violet = [97, 69, 255];
    g.event_tracks = vec![authored_burst_track(
        "evt_resmem",
        "Sparse Residual Events",
        5026,
        vec![
            mk_event("rm_01", "Tick A", 2, 2, 0, 1, 1.0, EnvelopeEasing::Linear, 2601, violet, &[]),
            mk_event("rm_02", "Tick B", 11, 1, 0, 0, 0.85, EnvelopeEasing::Stepped, 2602, violet, &[]),
            mk_event("rm_03", "Tick C", 19, 2, 0, 1, 0.70, EnvelopeEasing::Linear, 2603, violet, &[]),
        ],
        vec![bind_amount("mod_residual_01")],
    )];

    g.macros = vec![
        mk_macro("quiet_interval", "Quiet Interval", 0.50, &[("mod_residual_01", "quiet_interval", 2.0, 16.0)]),
        mk_macro("energy", "Residual Energy", 0.35, &[("mod_residual_01", "hdr_gain", 0.10, 1.0)]),
    ];

    GlitchPresetMeta {
        id: "residual_memory".into(),
        name: "Residual Memory".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["residual".into(), "blackout".into(), "minimal".into(), "violet".into(), "stateless".into()],
        description: "Sparse 1-2 frame violet/blue residual signal ticks firing over true opaque black with zero continuous background static.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: false,
        preview_frames: [0, 2, 8],
        group: g,
    }
}

/// Preset 27: Corrupted HUD
fn preset_corrupted_hud() -> GlitchPresetMeta {
    let mut g = base_group("corrupted_hud", 5027, TimingMode::Events, 2);
    g.modules = vec![
        mk_mod(
            "mod_glyph_01",
            GlitchModuleKind::GlyphDamage,
            "HUD Glyph Fragmentation (4-16px)",
            &[("frag_size", 10.0), ("cluster_prob", 0.12), ("dup_prob", 0.20), ("dup_dx", 5.0), ("dup_dy", 1.0), ("cadence_frames", 2.0)],
            &[("layout_mode", "preserve_layout"), ("sub_mode", "scramble")],
            &[],
            Some("evt_hud"),
        ),
        mk_mod(
            "mod_diag_01",
            GlitchModuleKind::Diagnostics,
            "Warning Brackets & Telemetry",
            &[("pos_x", 0.50), ("pos_y", 0.50), ("size", 0.40), ("stroke_px", 2.0), ("emission_gain", 1.30)],
            &[("component", "angular_brackets"), ("label", "WARN::SIGNAL_LOSS")],
            &["#FF3B4E", "#24DDEB"],
            Some("evt_hud"),
        ),
        mk_mod(
            "mod_inject_01",
            GlitchModuleKind::SignalInject,
            "HUD Signal Accent Strip",
            &[("band_count", 1.0), ("min_thickness", 4.0), ("max_thickness", 14.0), ("detached_count", 12.0), ("emission_gain", 1.50)],
            &[("orientation", "horizontal"), ("alpha_policy", "separate_emission"), ("blend", "add_emission")],
            &["#FF3B4E", "#24DDEB", "#FFFFFF"],
            Some("evt_hud"),
        ),
    ];

    g.event_tracks = vec![authored_burst_track(
        "evt_hud",
        "5-Frame HUD Burst",
        5027,
        vec![mk_event("hud_01", "HUD Fault", 0, 5, 1, 1, 1.0, EnvelopeEasing::Linear, 5027, [255, 59, 78], &[])],
        vec![bind_amount("mod_glyph_01"), bind_amount("mod_diag_01"), bind_amount("mod_inject_01")],
    )];

    g.macros = vec![
        mk_macro("hud_damage", "HUD Damage", 0.45, &[("mod_glyph_01", "cluster_prob", 0.04, 0.40), ("mod_glyph_01", "dup_prob", 0.05, 0.45)]),
        mk_macro("signal_energy", "Alert Glow", 0.50, &[("mod_diag_01", "emission_gain", 0.4, 2.5), ("mod_inject_01", "emission_gain", 0.4, 3.0)]),
    ];

    GlitchPresetMeta {
        id: "corrupted_hud".into(),
        name: "Corrupted HUD".into(),
        category: "Signal & Glitch".into(),
        tags: vec!["hud".into(), "glyphs".into(), "diagnostics".into(), "brackets".into(), "stateless".into()],
        description: "5-frame layout-preserving HUD corruption with 4-16 px glyph fragmentation, 5 px horizontal ghost duplication, angular warning brackets, and separate-emission accent bars.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: false,
        flash_warning: false,
        preview_frames: [-1, 2, 7],
        group: g,
    }
}

/// Preset 28: Signal Reboot Transition (two-source A -> Blackout -> B reveal)
fn preset_signal_reboot_transition() -> GlitchPresetMeta {
    let mut g = base_group("signal_reboot_transition", 5028, TimingMode::Events, 15);
    g.shared_glare_enabled = true;
    g.shared_glare_strength = 0.35;
    g.shared_glare_threshold = 0.72;

    g.modules = vec![
        mk_mod(
            "mod_trans_01",
            GlitchModuleKind::Transition,
            "Signal Reboot A -> Black -> B",
            &[("progress", 0.5), ("severity", 0.85), ("preserve_endpoints", 1.0), ("direction_deg", 0.0)],
            &[("transition_type", "signal_reboot"), ("handle_policy", "freeze")],
            &[],
            Some("evt_reboot_tr"),
        ),
        mk_mod(
            "mod_residual_01",
            GlitchModuleKind::Residual,
            "Mid-Transition Blackout Ticks",
            &[("count", 14.0), ("coverage", 0.008), ("hdr_gain", 0.45), ("burst_duration", 2.0)],
            &[("quiet_mode", "true")],
            &["#6145FF", "#E83AD7", "#24DDEB"],
            Some("evt_reboot_tr"),
        ),
        mk_mod(
            "mod_reveal_01",
            GlitchModuleKind::FragmentReveal,
            "Incoming Source B Reveal",
            &[("progress", 0.5), ("min_size", 6.0), ("max_size", 36.0), ("init_dx", 20.0), ("preserve_final", 1.0), ("emission_gain", 1.4)],
            &[("layout", "horizontal_blocks"), ("order", "edge_first"), ("hidden_fill", "transparent")],
            &["#D9381E", "#FF8A2B", "#24DDEB"],
            Some("evt_reboot_tr"),
        ),
    ];

    g.event_tracks = vec![EventTrack {
        id: "evt_reboot_tr".into(),
        name: "Reboot Transition Envelope".into(),
        mode: TriggerMode::Transition,
        enabled: true,
        min_duration: 30,
        max_duration: 45,
        default_attack: 6,
        default_release: 6,
        default_peak: 1.0,
        easing: EnvelopeEasing::Smoothstep,
        seed: 5028,
        bindings: vec![
            bind_prop("mod_trans_01", "progress", EventOutputField::Progress, BindingCombine::Replace, 0.0, 1.0, 0.0),
            bind_amount("mod_residual_01"),
            bind_prop("mod_reveal_01", "progress", EventOutputField::Progress, BindingCombine::Replace, 0.0, 1.0, 1.0),
        ],
        ..EventTrack::default()
    }];

    g.macros = vec![
        mk_macro("blackout_severity", "Collapse Severity", 0.70, &[("mod_trans_01", "severity", 0.30, 1.0)]),
        mk_macro("reveal_energy", "Reveal Glow", 0.50, &[("mod_reveal_01", "emission_gain", 0.4, 3.0), ("mod_residual_01", "hdr_gain", 0.1, 1.0)]),
    ];

    GlitchPresetMeta {
        id: "signal_reboot_transition".into(),
        name: "Signal Reboot Transition".into(),
        category: "Glitch Transitions".into(),
        tags: vec!["transition".into(), "two-source".into(), "reboot".into(), "blackout".into(), "reveal".into()],
        description: "Two-source 30-frame reboot transition collapsing Source A through a blackout residual gap into an edge-weighted Fragment Reveal of Source B with exact A/B endpoints.".into(),
        requires_temporal: false,
        history_frames: 0,
        is_transition: true,
        flash_warning: false,
        preview_frames: [0, 15, 29],
        group: g,
    }
}

// ============================================================================
// Public Preset Registry & Preset v2 Integration (§18, G-014, G-028)
// ============================================================================

/// Return all 28 built-in editable Advanced Glitch presets (Flagship A-D + 24 §18.5 library presets).
pub fn builtin_glitch_presets() -> Vec<GlitchPresetMeta> {
    vec![
        // 4 Flagship Reference Recipes (§18.1–§18.4)
        preset_cybernetic_interference(),
        preset_neural_overload(),
        preset_optical_implant_failure(),
        preset_digital_title_assembly(),
        // 24 Broader Library Presets (§18.5)
        preset_cybernetic_breakdown(),
        preset_neural_link_failure(),
        preset_corrupted_broadcast(),
        preset_digital_avalanche(),
        preset_holographic_interference(),
        preset_codec_meltdown(),
        preset_data_stream(),
        preset_analog_overdrive(),
        preset_terminal_corruption(),
        preset_satellite_dropout(),
        preset_broken_lcd(),
        preset_vhs_tracking_failure(),
        preset_spectral_tearing(),
        preset_chromatic_stutter(),
        preset_bitcrusher(),
        preset_fragmented_memory(),
        preset_frozen_packets(),
        preset_data_rot(),
        preset_recursive_corruption(),
        preset_frequency_collapse(),
        preset_digital_ghost(),
        preset_residual_memory(),
        preset_corrupted_hud(),
        preset_signal_reboot_transition(),
    ]
}

/// Find a built-in glitch preset by ID (accepts bare ID or `"builtin:glitch_<id>"`).
pub fn find_glitch_preset(id: &str) -> Option<GlitchPresetMeta> {
    let key = id
        .trim()
        .strip_prefix("builtin:glitch_")
        .unwrap_or_else(|| id.trim());
    builtin_glitch_presets().into_iter().find(|p| p.id == key)
}

/// Convert all 28 built-in glitch presets into validated v2 `PresetRecord` entries for `preset_store`.
pub fn build_glitch_preset_v2_records() -> Vec<PresetRecord> {
    builtin_glitch_presets()
        .into_iter()
        .map(|meta| {
            let stage_local_id = "glitch_group_1".to_string();
            let mut layer = make_glitch_effect_layer(1, &meta.name, meta.group.clone());

            let has_gpu_module = meta
                .group
                .modules
                .iter()
                .any(|m| m.kind.capabilities().contains(&GlitchCapability::Gpu));

            let mut tags = vec!["builtin".to_string(), meta.category.clone()];
            for t in &meta.tags {
                if !tags.iter().any(|x| x == t) {
                    tags.push(t.clone());
                }
            }
            if meta.requires_temporal && !tags.iter().any(|x| x == "temporal") {
                tags.push("temporal".into());
            }
            if meta.history_frames > 0 {
                tags.push(format!("history:{}f", meta.history_frames));
            }
            if has_gpu_module {
                tags.push("gpu-capable".into());
            }
            if meta.flash_warning && !tags.iter().any(|x| x == "flash-warning") {
                tags.push("flash-warning".into());
            }

            // Build validated PresetMacros calibrated strictly to the group's default values
            let mut macros = vec![PresetMacro {
                id: "master_mix".into(),
                label: "Master Mix".into(),
                min: 0.0,
                max: 1.0,
                default: meta.group.master_mix.clamp(0.0, 1.0),
                value: meta.group.master_mix.clamp(0.0, 1.0),
                bindings: vec![MacroBinding {
                    effect_local_id: stage_local_id.clone(),
                    parameter: "master_mix".into(),
                    curve: MacroCurve::Linear,
                    out_min: 0.0,
                    out_max: 1.0,
                }],
            }];

            for gm in &meta.group.macros {
                let param_key = format!("macro_{}", gm.id);
                let val = gm.value.clamp(0.0, 1.0);
                layer.params.insert(param_key.clone(), val);
                if macros.iter().any(|m| m.id == gm.id) {
                    continue;
                }
                macros.push(PresetMacro {
                    id: gm.id.clone(),
                    label: gm.label.clone(),
                    min: 0.0,
                    max: 1.0,
                    default: gm.default_value.clamp(0.0, 1.0),
                    value: val,
                    bindings: vec![MacroBinding {
                        effect_local_id: stage_local_id.clone(),
                        parameter: param_key,
                        curve: MacroCurve::Linear,
                        out_min: 0.0,
                        out_max: 1.0,
                    }],
                });
            }

            PresetRecord {
                format: PRESET_FORMAT_TAG.to_string(),
                schema_version: PRESET_SCHEMA_VERSION,
                preset_id: format!("builtin:glitch_{}", meta.id),
                revision: 1,
                name: meta.name,
                description: meta.description,
                author: "Undithered".to_string(),
                kind: PresetKind::Effect,
                builtin: true,
                favorite: false,
                tags,
                requires_temporal: meta.requires_temporal,
                origin: None,
                stages: vec![RecipeStage {
                    local_id: stage_local_id,
                    layer,
                    unknown_kind_raw: None,
                    unknown_raw_json: None,
                }],
                macros,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::glitch::{execute_glitch_group_f32, validate_glitch_group, GlitchExecContext, GlitchFrame};

    #[test]
    fn all_28_presets_unique_and_strictly_valid() {
        let presets = builtin_glitch_presets();
        assert_eq!(presets.len(), 28, "Expected exactly 28 built-in glitch presets");

        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for p in &presets {
            assert!(ids.insert(p.id.clone()), "Duplicate preset id '{}'", p.id);
            assert!(names.insert(p.name.clone()), "Duplicate preset name '{}'", p.name);
            assert!(!p.group.modules.is_empty(), "Preset '{}' has no modules", p.id);

            let rep = validate_glitch_group(&p.group);
            assert!(
                rep.ok && rep.errors.is_empty() && rep.warnings.is_empty(),
                "Preset '{}' failed strict group validation: errors={:?} warnings={:?}",
                p.id,
                rep.errors,
                rep.warnings
            );

            assert!(find_glitch_preset(&p.id).is_some());
            assert!(find_glitch_preset(&format!("builtin:glitch_{}", p.id)).is_some());
        }

        let records = build_glitch_preset_v2_records();
        assert_eq!(records.len(), 28);
        for rec in &records {
            let warns = rec
                .validate()
                .unwrap_or_else(|e| panic!("PresetRecord '{}' failed validate: {e}", rec.preset_id));
            assert!(
                warns.is_empty(),
                "PresetRecord '{}' emitted warnings: {:?}",
                rec.preset_id,
                warns
            );
            assert!(!rec.stages.is_empty());
            assert!(rec.stages[0].layer.glitch_group.is_some());
        }
    }

    #[test]
    fn flagship_presets_a_b_c_d_verify_clean_peak_and_endpoints() {
        let w = 64u32;
        let h = 48u32;
        let mut rgba = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                rgba.push([0.15 + 0.5 * (x as f32 / w as f32), 0.12, 0.20 + 0.4 * (y as f32 / h as f32), 1.0]);
            }
        }
        let base = GlitchFrame::with_rgba(w, h, rgba);

        // Preset A: Cybernetic Interference
        let pa = find_glitch_preset("cybernetic_interference").unwrap();
        for &clean_f in &[-1i64, 6, 8, 10] {
            let mut ctx = GlitchExecContext { source_frame: clean_f, is_video: true, prefer_gpu: false, ..Default::default() };
            let (out, diag) = execute_glitch_group_f32(&base, &pa.group, &mut ctx);
            assert!(diag.bypassed, "Preset A should bypass cleanly at f={clean_f}");
            assert_eq!(out.rgba, base.rgba);
        }
        for &peak_f in &[2i64, 9] {
            let mut ctx = GlitchExecContext { source_frame: peak_f, is_video: true, prefer_gpu: false, ..Default::default() };
            let (out, diag) = execute_glitch_group_f32(&base, &pa.group, &mut ctx);
            assert!(!diag.bypassed, "Preset A should be active at f={peak_f}");
            let max_em = out.emission.iter().fold(0.0f32, |a, e| a.max(e[0]).max(e[1]).max(e[2]));
            assert!(max_em > 0.5, "Preset A should emit cyan HDR energy at f={peak_f}, got {max_em}");
        }

        // Preset B: Neural Overload
        let pb = find_glitch_preset("neural_overload").unwrap();
        assert!(pb.flash_warning && pb.group.preview_flash_attenuate);
        {
            let mut ctx = GlitchExecContext { source_frame: -1, is_video: true, prefer_gpu: false, ..Default::default() };
            let (out, diag) = execute_glitch_group_f32(&base, &pb.group, &mut ctx);
            assert!(diag.bypassed);
            assert_eq!(out.rgba, base.rgba);
        }
        {
            let mut ctx = GlitchExecContext { source_frame: 5, is_video: true, prefer_gpu: false, ..Default::default() };
            let (out, _) = execute_glitch_group_f32(&base, &pb.group, &mut ctx);
            let max_em = out.emission.iter().fold(0.0f32, |a, e| a.max(e[0]).max(e[1]).max(e[2]));
            assert!(max_em > 1.5, "Preset B peak f=5 should have HDR > 1.5, got {max_em}");
        }

        // Preset C: Optical Implant Failure -> exact true black at f=9
        let pc = find_glitch_preset("optical_implant_failure").unwrap();
        {
            let mut ctx = GlitchExecContext { source_frame: 9, is_video: true, prefer_gpu: false, ..Default::default() };
            let (out, _) = execute_glitch_group_f32(&base, &pc.group, &mut ctx);
            for (p, e) in out.rgba.iter().zip(out.emission.iter()) {
                assert_eq!(*p, [0.0, 0.0, 0.0, 1.0], "Preset C f=9 must be exact opaque black");
                assert_eq!(*e, [0.0, 0.0, 0.0], "Preset C f=9 must have zero emission");
            }
        }

        // Preset D: Digital Title Assembly -> exact original logo at f=110
        let pd = find_glitch_preset("digital_title_assembly").unwrap();
        {
            let mut ctx = GlitchExecContext { source_frame: 110, is_video: true, prefer_gpu: false, ..Default::default() };
            let (out, diag) = execute_glitch_group_f32(&base, &pd.group, &mut ctx);
            assert!(diag.bypassed, "Preset D f=110 must return exact clean source");
            assert_eq!(out.rgba, base.rgba);
        }
    }
}

