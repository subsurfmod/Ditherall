//! First-Class Editable Versioned Preset System & Macro Controls (Doc 3 §4.1–§4.6, P01–P10, P15).
//! - Immutable built-in recipes converted cleanly from built-in presets (every pass inspectable!).
//! - Atomic user preset persistence in OS application data dir (`$XDG_DATA_HOME/undithered/presets`).
//! - Macro bindings with deterministic evaluation order, linear/log/inverted mapping & cycle check.
//! - Unknown effect placeholder preservation and safe legacy v1 `_effect_layers` migration.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::{builtin_style_presets, Algorithm, EffectsSettings, GrayscaleMode, PaletteSource, RenderConfig};
use crate::nle::{EffectKind, EffectLayer, NleProject};

pub const PRESET_FORMAT_TAG: &str = "undithered.preset";
pub const PRESET_SCHEMA_VERSION: u32 = 2;
pub const MAX_PRESET_BYTES: usize = 4 * 1024 * 1024;
pub const GRADIENT_STOP_IDS_KEY: &str = "gradient_stop_ids";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PresetKind {
    Effect,
    #[default]
    EffectStack,
    Composition,
    PaletteGradient,
    Animation,
    ExportProfile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ApplyPresetMode {
    #[default]
    Append,
    InsertAfter,
    ReplaceSelected,
    ReplaceStack,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PresetOrigin {
    pub base_preset_id: String,
    pub base_revision: u32,
}

impl Default for PresetOrigin {
    fn default() -> Self {
        Self {
            base_preset_id: String::new(),
            base_revision: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MacroCurve {
    #[default]
    Linear,
    Log,
    Inverted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MacroBinding {
    pub effect_local_id: String,
    pub parameter: String,
    pub curve: MacroCurve,
    pub out_min: f32,
    pub out_max: f32,
}

impl Default for MacroBinding {
    fn default() -> Self {
        Self {
            effect_local_id: String::new(),
            parameter: String::new(),
            curve: MacroCurve::Linear,
            out_min: 0.0,
            out_max: 1.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PresetMacro {
    pub id: String,
    pub label: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub value: f32,
    pub bindings: Vec<MacroBinding>,
}

impl Default for PresetMacro {
    fn default() -> Self {
        Self {
            id: "macro_1".to_string(),
            label: "Macro 1".to_string(),
            min: 0.0,
            max: 1.0,
            default: 0.5,
            value: 0.5,
            bindings: Vec::new(),
        }
    }
}

/// One stage inside a reusable preset recipe, carrying a stable `local_id` and
/// optional `unknown_raw` payload for forward-compatible unknown effects (Doc 3 §4.3, P09).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RecipeStage {
    pub local_id: String,
    pub layer: EffectLayer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_kind_raw: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_raw_json: Option<serde_json::Value>,
}

impl Default for RecipeStage {
    fn default() -> Self {
        Self {
            local_id: "stage_1".to_string(),
            layer: EffectLayer::new(1, EffectKind::Dither),
            unknown_kind_raw: None,
            unknown_raw_json: None,
        }
    }
}

/// Count gradient stops on an `EffectLayer` across top-level `gradient`, standalone `spectral_config`,
/// and nested `dither_config.dither.spectral`.
pub fn layer_gradient_stop_count(layer: &EffectLayer) -> usize {
    if !layer.gradient.is_empty() {
        layer.gradient.len()
    } else if let Some(ref spec) = layer.spectral_config {
        spec.gradient.len()
    } else if let Some(ref dc) = layer.dither_config {
        dc.dither
            .spectral
            .as_ref()
            .map(|s| s.gradient.len())
            .unwrap_or(0)
    } else {
        0
    }
}

/// Normalize & preserve stable, unique gradient stop IDs on an `EffectLayer` (`ENG-T21` / `ENG-T22`)
/// without altering existing stop IDs or gradient colors/positions.
pub fn ensure_stable_gradient_stop_ids(layer: &mut EffectLayer) {
    let stop_count = layer_gradient_stop_count(layer);
    if stop_count == 0 {
        return;
    }

    let existing: Vec<String> = layer
        .string_params
        .get(GRADIENT_STOP_IDS_KEY)
        .map(|raw| {
            raw.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let mut used: HashSet<String> = HashSet::with_capacity(stop_count);
    let mut final_ids: Vec<String> = Vec::with_capacity(stop_count);
    let mut next_num = 1usize;

    for i in 0..stop_count {
        if let Some(cand) = existing.get(i) {
            if used.insert(cand.clone()) {
                final_ids.push(cand.clone());
                continue;
            }
        }
        loop {
            let gen_id = format!("stop_{next_num}");
            next_num += 1;
            if used.insert(gen_id.clone()) {
                final_ids.push(gen_id);
                break;
            }
        }
    }

    layer
        .string_params
        .insert(GRADIENT_STOP_IDS_KEY.to_string(), final_ids.join(","));
}

fn bump_next_id_above_existing(project: &mut NleProject) {
    let mut max_seen = project.next_id;
    let mut observe = |id: u64| {
        if id >= max_seen {
            max_seen = id.saturating_add(1);
        }
    };
    for fx in &project.effect_layers {
        observe(fx.id);
    }
    for fx in &project.image_effect_layers {
        observe(fx.id);
    }
    for tr in &project.tracks {
        observe(tr.id);
        for fx in &tr.effects {
            observe(fx.id);
        }
        for cl in &tr.clips {
            observe(cl.id);
            for fx in &cl.effects {
                observe(fx.id);
            }
        }
    }
    for atr in &project.audio_tracks {
        observe(atr.id);
        for ac in &atr.clips {
            observe(ac.id);
        }
    }
    if let Some(ref doc) = project.image_doc {
        for fx in &doc.master_fx {
            observe(fx.id);
        }
        for l in &doc.layers {
            observe(l.id);
            for fx in &l.effects {
                observe(fx.id);
            }
        }
    }
    for c in &project.compositions {
        for fx in &c.master_fx {
            observe(fx.id);
        }
        for l in &c.layers {
            observe(l.id);
            for fx in &l.effects {
                observe(fx.id);
            }
        }
    }
    project.next_id = max_seen.max(1);
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PresetRecord {
    pub format: String,
    pub schema_version: u32,
    pub preset_id: String,
    pub revision: u32,
    pub name: String,
    pub description: String,
    pub author: String,
    pub kind: PresetKind,
    pub builtin: bool,
    pub favorite: bool,
    pub tags: Vec<String>,
    pub requires_temporal: bool,
    pub origin: Option<PresetOrigin>,
    pub stages: Vec<RecipeStage>,
    pub macros: Vec<PresetMacro>,
}

impl Default for PresetRecord {
    fn default() -> Self {
        Self {
            format: PRESET_FORMAT_TAG.to_string(),
            schema_version: PRESET_SCHEMA_VERSION,
            preset_id: "usr:untitled".to_string(),
            revision: 1,
            name: "Untitled Preset".to_string(),
            description: String::new(),
            author: "User".to_string(),
            kind: PresetKind::EffectStack,
            builtin: false,
            favorite: false,
            tags: Vec::new(),
            requires_temporal: false,
            origin: None,
            stages: Vec::new(),
            macros: Vec::new(),
        }
    }
}

impl PresetRecord {
    /// Strict validation (Doc 3 §4.3, P09): finite numbers, unique local IDs, valid macro references,
    /// finite gradient stops, supported schema version, and no dependency errors.
    pub fn validate(&self) -> Result<Vec<String>, String> {
        let mut warnings = Vec::new();
        if self.preset_id.trim().is_empty() {
            return Err("preset_id must not be empty".into());
        }
        if self.name.trim().is_empty() {
            return Err("preset name must not be empty".into());
        }
        if self.schema_version > PRESET_SCHEMA_VERSION {
            warnings.push(format!(
                "Preset schema v{} is newer than supported v{}; unknown effects preserved as placeholders",
                self.schema_version, PRESET_SCHEMA_VERSION
            ));
        }
        let mut local_ids: HashSet<&str> = HashSet::new();
        for st in &self.stages {
            if st.local_id.trim().is_empty() {
                return Err("Every recipe stage must have a non-empty local_id".into());
            }
            if !local_ids.insert(st.local_id.as_str()) {
                return Err(format!("Duplicate stage local_id '{}'", st.local_id));
            }
            if !st.layer.opacity.is_finite() {
                return Err(format!("Non-finite opacity in stage '{}'", st.local_id));
            }
            for (k, &v) in &st.layer.params {
                if !v.is_finite() {
                    return Err(format!("Non-finite parameter '{}' in stage '{}'", k, st.local_id));
                }
            }
            for (gi, gstop) in st.layer.gradient.iter().enumerate() {
                if !gstop.position.is_finite() || !(0.0..=1.0).contains(&gstop.position) {
                    return Err(format!(
                        "Invalid gradient stop #{gi} position {} in stage '{}'",
                        gstop.position, st.local_id
                    ));
                }
            }
            if let Some(ref uk) = st.unknown_kind_raw {
                warnings.push(format!(
                    "Unknown effect kind '{}' preserved disabled as placeholder",
                    uk
                ));
            }
        }
        let mut macro_ids: HashSet<&str> = HashSet::new();
        for m in &self.macros {
            if !macro_ids.insert(m.id.as_str()) {
                return Err(format!("Duplicate macro id '{}'", m.id));
            }
            if !m.min.is_finite() || !m.max.is_finite() || m.max <= m.min {
                return Err(format!("Invalid macro range on '{}'", m.id));
            }
            for b in &m.bindings {
                if !local_ids.contains(b.effect_local_id.as_str()) {
                    warnings.push(format!(
                        "Macro '{}' targets missing stage '{}'",
                        m.id, b.effect_local_id
                    ));
                }
            }
        }
        Ok(warnings)
    }

    /// Evaluate macro bindings onto cloned stage layers in deterministic order (Doc 3 §4.6).
    /// Never mutates `self` (built-in or user `PresetRecord` stays 100% untouched).
    pub fn evaluate_stages_with_macros(&self) -> Vec<EffectLayer> {
        let mut by_local: HashMap<&str, usize> = HashMap::new();
        let mut out: Vec<EffectLayer> = Vec::with_capacity(self.stages.len());
        for (i, st) in self.stages.iter().enumerate() {
            by_local.insert(st.local_id.as_str(), i);
            let mut l = st.layer.clone();
            if st.unknown_kind_raw.is_some() {
                l.enabled = false;
            }
            ensure_stable_gradient_stop_ids(&mut l);
            out.push(l);
        }

        for m in &self.macros {
            let norm = ((m.value - m.min) / (m.max - m.min).max(1e-6)).clamp(0.0, 1.0);
            for b in &m.bindings {
                let Some(&idx) = by_local.get(b.effect_local_id.as_str()) else {
                    continue;
                };
                let v = match b.curve {
                    MacroCurve::Linear => b.out_min + (b.out_max - b.out_min) * norm,
                    MacroCurve::Inverted => b.out_min + (b.out_max - b.out_min) * (1.0 - norm),
                    MacroCurve::Log => {
                        if b.out_min > 0.0 && b.out_max > b.out_min {
                            let ratio = (b.out_max / b.out_min).ln();
                            b.out_min * (ratio * norm).exp()
                        } else {
                            b.out_min + (b.out_max - b.out_min) * (norm * norm)
                        }
                    }
                };
                if b.parameter == "opacity" {
                    out[idx].opacity = v.clamp(0.0, 1.0);
                } else {
                    out[idx].params.insert(b.parameter.clone(), v);
                    if let Some(ref mut g) = out[idx].glitch_group {
                        if b.parameter == "master_mix" {
                            g.master_mix = v.clamp(0.0, 1.0);
                        } else if b.parameter == "seed" {
                            g.seed = v.round().max(0.0) as u32;
                        } else if let Some(mid) = b
                            .parameter
                            .strip_prefix("macro.")
                            .or_else(|| b.parameter.strip_prefix("macro_"))
                        {
                            if let Some(gm) = g.macros.iter_mut().find(|x| x.id == mid) {
                                gm.value = v.clamp(0.0, 1.0);
                            }
                        } else if let Some(rest) = b.parameter.strip_prefix("mod.") {
                            if let Some((mod_id, param_id)) = rest.split_once('.') {
                                if let Some(m) = g.modules.iter_mut().find(|m| m.id == mod_id) {
                                    if param_id == "seed_offset" {
                                        m.seed_offset = v.round().max(0.0) as u32;
                                    } else {
                                        m.params.insert(param_id.to_string(), v);
                                    }
                                }
                            }
                        } else if let Some(rest) = b.parameter.strip_prefix("evt.") {
                            if let Some((track_id, field)) = rest.split_once('.') {
                                if field == "peak" {
                                    if let Some(tr) = g.event_tracks.iter_mut().find(|t| t.id == track_id) {
                                        tr.default_peak = v.clamp(0.0, 10.0);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// Instantiate this recipe into fresh document-unique EffectLayers (allocating new monotonic IDs
    /// and preserving stable gradient stop IDs, P06 / ENG-T21!).
    pub fn instantiate(&self, project: &mut NleProject) -> Vec<EffectLayer> {
        bump_next_id_above_existing(project);
        let evaluated = self.evaluate_stages_with_macros();
        evaluated
            .into_iter()
            .map(|mut l| {
                l.id = project.alloc_id();
                ensure_stable_gradient_stop_ids(&mut l);
                l
            })
            .collect()
    }
}

/// Authoritative validated v2 preset instantiation (`ENG-T21`):
/// - Validates `preset` without mutating `project` on error.
/// - Never mutates built-in or source `PresetRecord`s.
/// - Assigns strictly unique monotonic effect IDs above all existing IDs in `project`.
/// - Preserves stable gradient stop IDs across every stage.
pub fn instantiate_preset_v2(
    preset: &PresetRecord,
    project: &mut NleProject,
) -> Result<Vec<EffectLayer>, String> {
    preset.validate()?;
    Ok(preset.instantiate(project))
}

/// Clean canonical tool title for a Dither Engine stage based on its real algorithm name
/// (never wraps the preset name like `"Dither: Cyber Phosphor CRT"`).
pub fn canonical_dither_stage_name(algo: Algorithm) -> String {
    if algo == Algorithm::SpectralPhosphor {
        "Spectral Phosphor".to_string()
    } else {
        format!("Dither · {}", algo.info().name)
    }
}

/// Decompose a monolithic `RenderConfig` into explicit, individually inspectable `EffectLayer`
/// stages in exact rendering order:
///   Pre-dither (`ColorGrade` -> `Blur` -> `Sharpen` -> `SobelEdge`)
///   -> Core `Dither` (retaining `pixel_scale`/`upscale_output`, with unpacked fields zeroed)
///   -> Post-dither (`ChromaticAberration` -> `Bloom` -> `CrtScanlines` -> `Pixelate` -> `Vignette` -> `FilmGrain`)
///
/// Guarantees zero double-application of unpacked adjustments or post-effects.
pub fn decompose_render_config_to_stages(cfg: RenderConfig) -> Vec<EffectLayer> {
    let mut out = Vec::new();
    let mut dither_cfg = cfg;
    let adj = dither_cfg.adjust.clone();
    let post_fx = dither_cfg.effects.clone();
    let pixel_scale = adj.pixel_scale.max(1);

    // 1. Pre-dither Color Grade (tonal/color adjustments + Rec709 grayscale -> saturation = -1.0)
    let unpack_rec709 = adj.grayscale == GrayscaleMode::Rec709;
    let has_grade = adj.exposure.abs() > 1e-4
        || adj.brightness.abs() > 1e-4
        || adj.contrast.abs() > 1e-4
        || (adj.gamma - 1.0).abs() > 1e-4
        || adj.highlights.abs() > 1e-4
        || adj.shadows.abs() > 1e-4
        || adj.saturation.abs() > 1e-4
        || adj.hue_shift.abs() > 1e-4
        || adj.temperature.abs() > 1e-4
        || adj.tint.abs() > 1e-4
        || unpack_rec709;
    if has_grade {
        let mut cg = EffectLayer::new(1, EffectKind::ColorGrade);
        // Overwrite ALL tonal params explicitly so schema defaults (e.g. contrast = 0.15) never leak in.
        cg.params.insert("exposure".into(), adj.exposure);
        cg.params.insert("brightness".into(), adj.brightness);
        cg.params.insert("contrast".into(), adj.contrast);
        cg.params.insert("gamma".into(), adj.gamma);
        cg.params.insert("highlights".into(), adj.highlights);
        cg.params.insert("shadows".into(), adj.shadows);
        cg.params.insert(
            "saturation".into(),
            if unpack_rec709 { -1.0 } else { adj.saturation },
        );
        cg.params.insert("hue_shift".into(), adj.hue_shift);
        cg.params.insert("temperature".into(), adj.temperature);
        cg.params.insert("tint".into(), adj.tint);
        out.push(cg);

        dither_cfg.adjust.exposure = 0.0;
        dither_cfg.adjust.brightness = 0.0;
        dither_cfg.adjust.contrast = 0.0;
        dither_cfg.adjust.gamma = 1.0;
        dither_cfg.adjust.highlights = 0.0;
        dither_cfg.adjust.shadows = 0.0;
        dither_cfg.adjust.saturation = 0.0;
        dither_cfg.adjust.hue_shift = 0.0;
        dither_cfg.adjust.temperature = 0.0;
        dither_cfg.adjust.tint = 0.0;
        if unpack_rec709 {
            dither_cfg.adjust.grayscale = GrayscaleMode::None;
        }
    }

    // 2. Pre-dither Blur
    if adj.blur >= 0.5 {
        let mut bl = EffectLayer::new(1, EffectKind::Blur);
        bl.params.insert("radius".into(), adj.blur.clamp(0.0, 32.0));
        bl.string_params.insert("kernel".into(), "gaussian".into());
        out.push(bl);
        dither_cfg.adjust.blur = 0.0;
    }

    // 3. Pre-dither Sharpen
    if adj.sharpen > 0.01 {
        let mut sh = EffectLayer::new(1, EffectKind::Sharpen);
        sh.params.insert("amount".into(), adj.sharpen.clamp(0.0, 3.0));
        sh.params.insert("radius".into(), 1.0);
        sh.params.insert("threshold".into(), 0.0);
        out.push(sh);
        dither_cfg.adjust.sharpen = 0.0;
    }

    // 4. Pre-dither Sobel Ink Edge overlay
    if adj.sobel_edge_mix > 0.01 {
        let mut se = EffectLayer::new(1, EffectKind::SobelEdge);
        se.params
            .insert("strength".into(), adj.sobel_edge_mix.clamp(0.0, 1.0));
        se.string_params.insert("operator".into(), "sobel".into());
        se.string_params
            .insert("display".into(), "ink_overlay".into());
        out.push(se);
        dither_cfg.adjust.sobel_edge_mix = 0.0;
    }

    // 5. Core Dither Engine stage (effects cleared so post-FX are never double-applied)
    dither_cfg.effects = EffectsSettings::default();
    let mut d = EffectLayer::new(1, EffectKind::Dither);
    d.name = canonical_dither_stage_name(dither_cfg.dither.algorithm);
    if (post_fx.effect_mix - 1.0).abs() > 0.005 {
        d.opacity = post_fx.effect_mix.clamp(0.0, 1.0);
    }
    d.dither_config = Some(dither_cfg);
    ensure_stable_gradient_stop_ids(&mut d);
    out.push(d);

    // 6. Post-dither effects in exact `apply_post_effects` order
    if post_fx.chromatic_aberration > 0.2 {
        let mut ca = EffectLayer::new(1, EffectKind::ChromaticAberration);
        ca.params
            .insert("amount".into(), post_fx.chromatic_aberration.clamp(-32.0, 32.0));
        ca.params.insert("green_offset".into(), 0.0);
        ca.params.insert("angle_deg".into(), 0.0);
        ca.string_params.insert("mode".into(), "linear".into());
        out.push(ca);
    }

    if post_fx.bloom > 0.01 {
        let mut bm = EffectLayer::new(1, EffectKind::Bloom);
        bm.string_params.insert("glare_mode".into(), "phosphor".into());
        bm.params
            .insert("intensity".into(), post_fx.bloom.clamp(0.0, 4.0));
        bm.params
            .insert("threshold".into(), post_fx.bloom_threshold.clamp(0.05, 0.98));
        bm.params
            .insert("radius".into(), (post_fx.bloom_radius as f32).clamp(0.5, 48.0));
        bm.params.insert("near_weight".into(), 0.55);
        bm.params.insert("medium_weight".into(), 0.28);
        bm.params.insert("wide_weight".into(), 0.14);
        bm.params.insert("air_weight".into(), 0.03);
        out.push(bm);
    }

    if post_fx.scanlines > 0.005 || post_fx.crt_curvature > 0.005 {
        let mut crt = EffectLayer::new(1, EffectKind::CrtScanlines);
        crt.params
            .insert("scanlines".into(), post_fx.scanlines.clamp(0.0, 1.0));
        crt.params
            .insert("pitch".into(), post_fx.scanline_spacing.clamp(2, 10) as f32);
        crt.params
            .insert("curvature".into(), post_fx.crt_curvature.clamp(0.0, 0.65));
        // Zero CRT's bundled secondary passes so standalone Bloom / Chromatic / Vignette stages stay authoritative.
        crt.params.insert("bloom".into(), 0.0);
        crt.params.insert("vignette".into(), 0.0);
        crt.params.insert("convergence_x".into(), 0.0);
        crt.params.insert("convergence_y".into(), 0.0);
        crt.params.insert("mask_strength".into(), 0.0);
        crt.params.insert(
            "corner_radius".into(),
            if post_fx.crt_curvature > 0.005 { 0.04 } else { 0.0 },
        );
        crt.string_params.insert("mask_type".into(), "none".into());
        out.push(crt);
    }

    if post_fx.pixel_grid > 0.005 {
        let mut pg = EffectLayer::new(1, EffectKind::Pixelate);
        pg.params.insert("scale".into(), pixel_scale.max(2) as f32);
        pg.params.insert("aspect".into(), 1.0);
        pg.params
            .insert("grid_outline".into(), post_fx.pixel_grid.clamp(0.0, 1.0));
        pg.string_params.insert("shape".into(), "square".into());
        pg.string_params
            .insert("sample_mode".into(), "nearest".into());
        out.push(pg);
    }

    if post_fx.vignette > 0.005 {
        let mut vig = EffectLayer::new(1, EffectKind::Vignette);
        vig.params
            .insert("strength".into(), post_fx.vignette.clamp(-1.0, 1.5));
        out.push(vig);
    }

    if post_fx.film_grain > 0.005 {
        let mut fg = EffectLayer::new(1, EffectKind::FilmGrain);
        fg.params
            .insert("amount".into(), post_fx.film_grain.clamp(0.0, 0.65));
        fg.params.insert("chroma_mix".into(), 0.0);
        out.push(fg);
    }

    out
}

/// Convert all immutable built-in `StylePreset`s into inspectable v2 `PresetRecord` recipes (Doc 3 §4.5, P01/P07).
/// Every built-in preset is unpacked into real, individually editable effect stages with canonical tool names.
pub fn builtin_preset_records() -> Vec<PresetRecord> {
    let builtin_records = builtin_style_presets()
        .into_iter()
        .map(|sp| {
            let mut raw_layers: Vec<EffectLayer> = Vec::new();
            if !sp.effect_chain.is_empty() {
                for mut layer in sp.effect_chain {
                    if layer.kind == EffectKind::Dither {
                        if let Some(dc) = layer.dither_config.take() {
                            let mut unpacked = decompose_render_config_to_stages(dc);
                            // Preserve original blend_mode/opacity on the core Dither stage if customized
                            if let Some(core) = unpacked.iter_mut().find(|l| l.kind == EffectKind::Dither) {
                                core.blend_mode = layer.blend_mode;
                                if (layer.opacity - 1.0).abs() > 1e-4 {
                                    core.opacity = layer.opacity;
                                }
                            }
                            raw_layers.extend(unpacked);
                        } else {
                            layer.name = layer.kind.label().to_string();
                            raw_layers.push(layer);
                        }
                    } else {
                        layer.name = layer.kind.label().to_string();
                        raw_layers.push(layer);
                    }
                }
            } else {
                raw_layers = decompose_render_config_to_stages(sp.config);
            }

            let mut stages = Vec::with_capacity(raw_layers.len());
            let mut requires_temporal = false;
            for (i, mut layer) in raw_layers.into_iter().enumerate() {
                if matches!(
                    layer.kind,
                    EffectKind::Datamosh
                        | EffectKind::SlitScan
                        | EffectKind::VideoFeedback
                        | EffectKind::RgbTimeSplit
                        | EffectKind::FrameHold
                        | EffectKind::TemporalEcho
                        | EffectKind::TimeDisplacement
                        | EffectKind::OpticalFlowFx
                ) {
                    requires_temporal = true;
                }
                ensure_stable_gradient_stop_ids(&mut layer);
                stages.push(RecipeStage {
                    local_id: format!("stage_{}", i + 1),
                    layer,
                    unknown_kind_raw: None,
                    unknown_raw_json: None,
                });
            }

            // Provide helpful artist-facing Macro controls calibrated strictly to the original stage
            // defaults so macro evaluation at default reproduces the exact curated recipe (QA-030)!
            let mut macros = Vec::new();
            if let Some(bloom_st) = stages.iter().find(|s| s.layer.kind == EffectKind::Bloom) {
                let out_min = 0.0f32;
                let out_max = 3.5f32;
                let orig_int = bloom_st.layer.params.get("intensity").copied().unwrap_or(1.2);
                let cal_norm = ((orig_int - out_min) / (out_max - out_min)).clamp(0.0, 1.0);
                macros.push(PresetMacro {
                    id: "glow_intensity".into(),
                    label: "Glow Intensity".into(),
                    min: 0.0,
                    max: 1.0,
                    default: cal_norm,
                    value: cal_norm,
                    bindings: vec![MacroBinding {
                        effect_local_id: bloom_st.local_id.clone(),
                        parameter: "intensity".into(),
                        curve: MacroCurve::Linear,
                        out_min,
                        out_max,
                    }],
                });
            }
            if let Some(sp_st) = stages.iter().find(|s| s.layer.kind == EffectKind::SpectralPhosphor) {
                let out_min = 0.0f32;
                let out_max = 4.0f32;
                let orig_glow = sp_st
                    .layer
                    .params
                    .get("glow_strength")
                    .copied()
                    .or_else(|| sp_st.layer.spectral_config.as_ref().map(|s| s.glow.strength))
                    .unwrap_or(1.2);
                let cal_norm = ((orig_glow - out_min) / (out_max - out_min)).clamp(0.0, 1.0);
                macros.push(PresetMacro {
                    id: "phosphor_glow".into(),
                    label: "Phosphor Glow".into(),
                    min: 0.0,
                    max: 1.0,
                    default: cal_norm,
                    value: cal_norm,
                    bindings: vec![MacroBinding {
                        effect_local_id: sp_st.local_id.clone(),
                        parameter: "glow_strength".into(),
                        curve: MacroCurve::Linear,
                        out_min,
                        out_max,
                    }],
                });
            }

            PresetRecord {
                format: PRESET_FORMAT_TAG.to_string(),
                schema_version: PRESET_SCHEMA_VERSION,
                preset_id: format!("builtin:{}", sp.id),
                revision: 1,
                name: sp.name,
                description: sp.description,
                author: "Ditherall".to_string(),
                kind: if stages.len() > 1 {
                    PresetKind::EffectStack
                } else {
                    PresetKind::Effect
                },
                builtin: true,
                favorite: false,
                tags: vec!["builtin".into()],
                requires_temporal,
                origin: None,
                stages,
                macros,
            }
        })
        .collect::<Vec<_>>();

    // Milestone 1-3 Flagship Procedural Synthesis & Print Presets (SYN-018 + SYN-019 + SYN-027)
    let mut records = builtin_records;
    records.push(build_spectral_portrait_preset());
    records.push(build_three_carrier_interference_preset());
    records.push(build_smooth_spectral_bands_preset());
    records.push(build_circuit_bent_portrait_preset());
    records.push(build_organic_mirrored_signal_preset());
    records.push(build_keyed_synthetic_bg_preset());
    records.push(build_risograph_poster_preset());
    records.push(build_flow_banknote_engraving_preset());
    records.push(build_dsp_directional_electronic_preset());
    records.push(build_dsp_digital_spectral_glitch_preset());
    records.push(build_dsp_recursive_sdf_outlines_preset());
    records.extend(build_15_optical_glare_presets());
    records.extend(crate::glitch::presets::build_glitch_preset_v2_records());
    records.push(build_blackwall_breach_preset());
    records.extend(build_19_glitch_dither_hybrid_presets());
    records.extend(build_electronic_material_preset_records());
    records.extend(build_modulation_studio_preset_records());
    records
}

/// Flagship `Emissive Lattice — Spectral Silhouette` + 8 companion Modulation Studio presets (§8, CC-17).
fn build_modulation_studio_preset_records() -> Vec<PresetRecord> {
    crate::modulation_studio::modulation_studio_presets()
        .iter()
        .map(|spec| {
            let settings = crate::modulation_studio::modulation_studio_preset_by_id(spec.id);
            let mut l = EffectLayer::new(1, EffectKind::ModulationStudio);
            l.name = spec.name.to_string();
            l.string_params.insert("preset_id".into(), spec.id.to_string());
            l.modulation_studio = Some(settings);
            let mut tags = vec!["builtin".into(), "modulation_studio".into(), "creative_control".into()];
            if spec.id == "emissive_lattice" {
                tags.push("flagship".into());
                tags.push("loop".into());
            }
            PresetRecord {
                format: PRESET_FORMAT_TAG.to_string(),
                schema_version: PRESET_SCHEMA_VERSION,
                preset_id: format!("ms_{}", spec.id),
                revision: 1,
                name: spec.name.to_string(),
                description: spec.description.to_string(),
                author: "Ditherall".into(),
                kind: PresetKind::Effect,
                builtin: true,
                favorite: spec.id == "emissive_lattice",
                tags,
                requires_temporal: false,
                origin: None,
                stages: vec![RecipeStage {
                    local_id: "ms_main".into(),
                    layer: l,
                    unknown_kind_raw: None,
                    unknown_raw_json: None,
                }],
                macros: vec![
                    PresetMacro {
                        id: "coarse_density".into(),
                        label: "Coarse Density".into(),
                        min: 0.2,
                        max: 4.0,
                        default: 1.0,
                        value: 1.0,
                        bindings: vec![MacroBinding {
                            effect_local_id: "ms_main".into(),
                            parameter: "coarse_density".into(),
                            curve: MacroCurve::Linear,
                            out_min: 0.2,
                            out_max: 4.0,
                        }],
                    },
                    PresetMacro {
                        id: "fine_density".into(),
                        label: "Fine Density".into(),
                        min: 0.25,
                        max: 4.0,
                        default: 1.0,
                        value: 1.0,
                        bindings: vec![MacroBinding {
                            effect_local_id: "ms_main".into(),
                            parameter: "fine_density".into(),
                            curve: MacroCurve::Linear,
                            out_min: 0.25,
                            out_max: 4.0,
                        }],
                    },
                    PresetMacro {
                        id: "emission_boost".into(),
                        label: "Emission Boost".into(),
                        min: 0.0,
                        max: 3.0,
                        default: 1.0,
                        value: 1.0,
                        bindings: vec![MacroBinding {
                            effect_local_id: "ms_main".into(),
                            parameter: "emission_boost".into(),
                            curve: MacroCurve::Linear,
                            out_min: 0.0,
                            out_max: 3.0,
                        }],
                    },
                ],
            }
        })
        .collect()
}

/// All 10 Procedural Electronic Material Synthesis presets (§16, §17, §18):
/// - Composition presets: Spectral Orb (576f), Seamless Orb (120f loop), Optical Feedback Orb
/// - Reusable material presets: Granular Spectral Surface, Raster Weave — Chromatic,
///   Spectral Silhouette, Analog Raster Breakdown, Optical Rescan Material,
///   Red-Green Electronic Material, Clean Spectral Display.
fn build_electronic_material_preset_records() -> Vec<PresetRecord> {
    crate::electronic_material::builtin_electronic_material_presets()
        .into_iter()
        .map(|spec| {
            let mut l = EffectLayer::new(1, EffectKind::ElectronicMaterial);
            l.name = spec.display_name.clone();
            spec.settings.sync_to_params_map(&mut l.params);
            l.string_params.insert("preset_id".into(), spec.id.clone());
            l.electronic_material = Some(spec.settings.clone());

            let mut tags = vec!["builtin".into(), "electronic_material".into()];
            if spec.is_composition {
                tags.push("composition".into());
                tags.push("assetless".into());
            }
            if spec.seamless_loop {
                tags.push("loop".into());
            }

            PresetRecord {
                format: PRESET_FORMAT_TAG.to_string(),
                schema_version: PRESET_SCHEMA_VERSION,
                preset_id: spec.id.clone(),
                revision: 1,
                name: spec.display_name,
                description: spec.description,
                author: "Ditherall".into(),
                kind: if spec.is_composition {
                    PresetKind::Composition
                } else {
                    PresetKind::Effect
                },
                builtin: true,
                favorite: spec.id == crate::electronic_material::PRESET_SPECTRAL_ORB_ID
                    || spec.id == crate::electronic_material::PRESET_SEAMLESS_ORB_ID,
                tags,
                requires_temporal: spec.settings.feedback.enabled,
                origin: None,
                stages: vec![RecipeStage {
                    local_id: "em_main".into(),
                    layer: l,
                    unknown_kind_raw: None,
                    unknown_raw_json: None,
                }],
                macros: vec![
                    PresetMacro {
                        id: "texture_amount".into(),
                        label: "Texture Character".into(),
                        min: 0.0,
                        max: 2.0,
                        default: spec.settings.masters.texture_amount,
                        value: spec.settings.masters.texture_amount,
                        bindings: vec![MacroBinding {
                            effect_local_id: "em_main".into(),
                            parameter: "texture_amount".into(),
                            curve: MacroCurve::Linear,
                            out_min: 0.0,
                            out_max: 2.0,
                        }],
                    },
                    PresetMacro {
                        id: "breakdown_amount".into(),
                        label: "Breakdown Amount".into(),
                        min: 0.0,
                        max: 1.0,
                        default: spec.settings.masters.breakdown_amount,
                        value: spec.settings.masters.breakdown_amount,
                        bindings: vec![MacroBinding {
                            effect_local_id: "em_main".into(),
                            parameter: "breakdown_amount".into(),
                            curve: MacroCurve::Linear,
                            out_min: 0.0,
                            out_max: 1.0,
                        }],
                    },
                ],
            }
        })
        .collect()
}

fn build_spectral_portrait_preset() -> PresetRecord {
    let mut osc = EffectLayer::new(1, EffectKind::SignalOscillator);
    osc.name = "Portrait Carrier Oscillator".into();
    osc.string_params.insert("waveform".into(), "sine".into());
    osc.string_params.insert("coord_mode".into(), "linear".into());
    osc.string_params.insert("mod_mode".into(), "pm".into());
    osc.string_params.insert("output_mode".into(), "unipolar".into());
    osc.params.insert("cycles".into(), 26.0);
    osc.params.insert("phase_turns".into(), 0.0);
    osc.params.insert("angle_deg".into(), 84.0);
    osc.params.insert("mod_depth".into(), 2.8);
    osc.params.insert("fine_enable".into(), 1.0);
    osc.params.insert("fine_ratio".into(), 4.0);
    osc.params.insert("fine_gain".into(), 0.42);

    let mut fold = EffectLayer::new(2, EffectKind::Wavefolder);
    fold.name = "Harmonic Sine Fold".into();
    fold.string_params.insert("mode".into(), "sine_fold".into());
    fold.string_params.insert("domain".into(), "luma_signed".into());
    fold.params.insert("gain".into(), 1.85);
    fold.params.insert("bias".into(), 0.08);

    let mut enc = EffectLayer::new(3, EffectKind::SignalColorEncoder);
    enc.name = "Orange/Violet Spectral Encoder".into();
    enc.string_params.insert("mode".into(), "spectral_gradient".into());
    enc.params.insert("hue_offset".into(), 0.0);
    enc.params.insert("luma_gain".into(), 1.05);
    enc.params.insert("bg_mix".into(), 0.72);

    let mut bloom = EffectLayer::new(4, EffectKind::Bloom);
    bloom.name = "Phosphor Glare".into();
    bloom.string_params.insert("glare_mode".into(), "phosphor".into());
    bloom.params.insert("intensity".into(), 0.85);
    bloom.params.insert("threshold".into(), 0.48);
    bloom.params.insert("radius".into(), 14.0);
    bloom.params.insert("near_weight".into(), 0.45);
    bloom.params.insert("medium_weight".into(), 0.30);
    bloom.params.insert("wide_weight".into(), 0.20);
    bloom.params.insert("air_weight".into(), 0.05);

    PresetRecord {
        format: PRESET_FORMAT_TAG.to_string(),
        schema_version: PRESET_SCHEMA_VERSION,
        preset_id: "builtin:spectral_portrait".into(),
        revision: 1,
        name: "Spectral Portrait (Orange/Violet)".into(),
        description: "Dual-carrier PM scanline portrait with harmonic wavefolding and burnt-orange / violet spectral encoding.".into(),
        author: "Ditherall".into(),
        kind: PresetKind::EffectStack,
        builtin: true,
        favorite: false,
        tags: vec!["builtin".into(), "synthesis".into(), "analog".into(), "spectral".into()],
        requires_temporal: false,
        origin: None,
        stages: vec![
            RecipeStage { local_id: "stage_1".into(), layer: osc, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_2".into(), layer: fold, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_3".into(), layer: enc, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_4".into(), layer: bloom, unknown_kind_raw: None, unknown_raw_json: None },
        ],
        macros: vec![
            PresetMacro {
                id: "carrier_depth".into(),
                label: "Modulation Depth".into(),
                min: 0.0,
                max: 1.0,
                default: 0.35,
                value: 0.35,
                bindings: vec![MacroBinding {
                    effect_local_id: "stage_1".into(),
                    parameter: "mod_depth".into(),
                    curve: MacroCurve::Linear,
                    out_min: 0.0,
                    out_max: 8.0,
                }],
            },
            PresetMacro {
                id: "fold_drive".into(),
                label: "Wavefold Drive".into(),
                min: 0.0,
                max: 1.0,
                default: 0.3,
                value: 0.3,
                bindings: vec![MacroBinding {
                    effect_local_id: "stage_2".into(),
                    parameter: "gain".into(),
                    curve: MacroCurve::Linear,
                    out_min: 0.5,
                    out_max: 5.0,
                }],
            },
        ],
    }
}

fn build_three_carrier_interference_preset() -> PresetRecord {
    let mut osc = EffectLayer::new(1, EffectKind::SignalOscillator);
    osc.name = "Symmetric Mirror Carrier".into();
    osc.string_params.insert("waveform".into(), "triangle".into());
    osc.string_params.insert("coord_mode".into(), "mirror_xy".into());
    osc.string_params.insert("mod_mode".into(), "pm".into());
    osc.string_params.insert("output_mode".into(), "unipolar".into());
    osc.params.insert("cycles".into(), 14.0);
    osc.params.insert("angle_deg".into(), 45.0);
    osc.params.insert("mod_depth".into(), 1.6);
    osc.params.insert("fine_enable".into(), 1.0);
    osc.params.insert("fine_ratio".into(), 2.5);
    osc.params.insert("fine_gain".into(), 0.55);

    let mut mix = EffectLayer::new(2, EffectKind::SignalMixer);
    mix.name = "Cross-Carrier Ring Mod".into();
    mix.string_params.insert("op".into(), "ring_mul".into());
    mix.params.insert("level_a".into(), 1.15);
    mix.params.insert("level_b".into(), 1.15);
    mix.params.insert("carrier_cycles".into(), 11.0);

    let mut fold = EffectLayer::new(3, EffectKind::Wavefolder);
    fold.name = "Triangle Wavefold".into();
    fold.string_params.insert("mode".into(), "fold".into());
    fold.string_params.insert("domain".into(), "luma_signed".into());
    fold.params.insert("gain".into(), 2.4);

    let mut enc = EffectLayer::new(4, EffectKind::SignalColorEncoder);
    enc.name = "Chromatic Band Encoder".into();
    enc.string_params.insert("mode".into(), "hsv_bands".into());
    enc.params.insert("hue_cycles".into(), 1.6);
    enc.params.insert("hue_offset".into(), 0.12);
    enc.params.insert("saturation".into(), 0.92);
    enc.params.insert("luma_gain".into(), 1.05);

    PresetRecord {
        format: PRESET_FORMAT_TAG.to_string(),
        schema_version: PRESET_SCHEMA_VERSION,
        preset_id: "builtin:three_carrier_interference".into(),
        revision: 1,
        name: "3-Carrier Geometric Interference".into(),
        description: "Mirror-symmetric oscillator ring-modulated against an orthogonal carrier, wavefolded into iridescent geometric bands.".into(),
        author: "Ditherall".into(),
        kind: PresetKind::EffectStack,
        builtin: true,
        favorite: false,
        tags: vec!["builtin".into(), "synthesis".into(), "geometric".into(), "op-art".into()],
        requires_temporal: false,
        origin: None,
        stages: vec![
            RecipeStage { local_id: "stage_1".into(), layer: osc, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_2".into(), layer: mix, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_3".into(), layer: fold, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_4".into(), layer: enc, unknown_kind_raw: None, unknown_raw_json: None },
        ],
        macros: vec![
            PresetMacro {
                id: "fold_drive".into(),
                label: "Fold Drive".into(),
                min: 0.0,
                max: 1.0,
                default: 0.4,
                value: 0.4,
                bindings: vec![MacroBinding {
                    effect_local_id: "stage_3".into(),
                    parameter: "gain".into(),
                    curve: MacroCurve::Linear,
                    out_min: 0.6,
                    out_max: 5.1,
                }],
            },
        ],
    }
}

fn build_smooth_spectral_bands_preset() -> PresetRecord {
    let mut osc = EffectLayer::new(1, EffectKind::SignalOscillator);
    osc.name = "Smooth Spiral Carrier".into();
    osc.string_params.insert("waveform".into(), "sine".into());
    osc.string_params.insert("coord_mode".into(), "spiral".into());
    osc.string_params.insert("mod_mode".into(), "pm".into());
    osc.params.insert("cycles".into(), 9.0);
    osc.params.insert("mod_depth".into(), 1.8);

    let mut flt = EffectLayer::new(2, EffectKind::AnalogFilter);
    flt.name = "Smooth Bandwidth LP".into();
    flt.params.insert("bandwidth".into(), 0.35);
    flt.params.insert("ringing".into(), 0.08);

    let mut enc = EffectLayer::new(3, EffectKind::SignalColorEncoder);
    enc.name = "HSV Spectral Bands".into();
    enc.string_params.insert("mode".into(), "hsv_bands".into());
    enc.params.insert("hue_cycles".into(), 1.25);
    enc.params.insert("saturation".into(), 0.85);

    PresetRecord {
        format: PRESET_FORMAT_TAG.to_string(),
        schema_version: PRESET_SCHEMA_VERSION,
        preset_id: "builtin:smooth_spectral_bands".into(),
        revision: 1,
        name: "Smooth Spectral Bands".into(),
        description: "Bandwidth-smoothed spiral phase carrier encoded into continuous chromatic spectral ribbons.".into(),
        author: "Ditherall".into(),
        kind: PresetKind::EffectStack,
        builtin: true,
        favorite: false,
        tags: vec!["builtin".into(), "synthesis".into(), "spectral".into()],
        requires_temporal: false,
        origin: None,
        stages: vec![
            RecipeStage { local_id: "stage_1".into(), layer: osc, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_2".into(), layer: flt, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_3".into(), layer: enc, unknown_kind_raw: None, unknown_raw_json: None },
        ],
        macros: vec![],
    }
}

fn build_circuit_bent_portrait_preset() -> PresetRecord {
    let mut bend = EffectLayer::new(1, EffectKind::AnalogCircuitBend);
    bend.name = "Analog Circuit Bend".into();
    bend.string_params.insert("recipe".into(), "custom".into());
    bend.params.insert("rail_burn".into(), 0.55);
    bend.params.insert("smear".into(), 0.32);
    bend.params.insert("ringing".into(), 0.58);
    bend.params.insert("sync_jitter".into(), 12.0);
    bend.params.insert("chroma_delay".into(), 6.5);
    bend.params.insert("crosstalk".into(), 0.28);

    let mut comp = EffectLayer::new(2, EffectKind::CompositeVideo);
    comp.name = "NTSC Composite Stage".into();
    comp.string_params.insert("standard".into(), "ntsc".into());
    comp.params.insert("luma_bleed".into(), 0.42);
    comp.params.insert("chroma_bw".into(), 0.28);

    PresetRecord {
        format: PRESET_FORMAT_TAG.to_string(),
        schema_version: PRESET_SCHEMA_VERSION,
        preset_id: "builtin:circuit_bent_portrait".into(),
        revision: 1,
        name: "Circuit-Bent Portrait".into(),
        description: "Overdriven analog rail burn, horizontal sync tearing, chroma delay, and NTSC composite demodulation.".into(),
        author: "Ditherall".into(),
        kind: PresetKind::EffectStack,
        builtin: true,
        favorite: false,
        tags: vec!["builtin".into(), "analog".into(), "glitch".into()],
        requires_temporal: false,
        origin: None,
        stages: vec![
            RecipeStage { local_id: "stage_1".into(), layer: bend, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_2".into(), layer: comp, unknown_kind_raw: None, unknown_raw_json: None },
        ],
        macros: vec![],
    }
}

fn build_organic_mirrored_signal_preset() -> PresetRecord {
    let mut warp = EffectLayer::new(1, EffectKind::GeometricWarp);
    warp.name = "Kaleidoscope Fold".into();
    warp.string_params.insert("mode".into(), "kaleidoscope".into());
    warp.params.insert("segments".into(), 6.0);
    warp.params.insert("swirl".into(), 1.4);

    let mut fold = EffectLayer::new(2, EffectKind::Wavefolder);
    fold.name = "Organic Sine Fold".into();
    fold.string_params.insert("mode".into(), "sine_fold".into());
    fold.params.insert("gain".into(), 2.2);

    let mut col = EffectLayer::new(3, EffectKind::ColorLab);
    col.name = "OKLCH Chroma Boost".into();
    col.params.insert("chroma_mul".into(), 1.35);
    col.params.insert("hue_shift".into(), 28.0);

    PresetRecord {
        format: PRESET_FORMAT_TAG.to_string(),
        schema_version: PRESET_SCHEMA_VERSION,
        preset_id: "builtin:organic_mirrored_signal".into(),
        revision: 1,
        name: "Organic Mirrored Signal".into(),
        description: "Swirled 6-fold kaleidoscope mirror routed into sine wavefolding and perceptual OKLCH color enhancement.".into(),
        author: "Ditherall".into(),
        kind: PresetKind::EffectStack,
        builtin: true,
        favorite: false,
        tags: vec!["builtin".into(), "synthesis".into(), "kaleidoscope".into()],
        requires_temporal: false,
        origin: None,
        stages: vec![
            RecipeStage { local_id: "stage_1".into(), layer: warp, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_2".into(), layer: fold, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_3".into(), layer: col, unknown_kind_raw: None, unknown_raw_json: None },
        ],
        macros: vec![],
    }
}

fn build_keyed_synthetic_bg_preset() -> PresetRecord {
    let mut key = EffectLayer::new(1, EffectKind::SignalKeyer);
    key.name = "Luma Key + Synth Backdrop".into();
    key.string_params.insert("key_mode".into(), "luma".into());
    key.string_params.insert("output_mode".into(), "synth_bg".into());
    key.params.insert("clip_low".into(), 0.22);
    key.params.insert("clip_high".into(), 0.56);
    key.params.insert("bg_hue".into(), 0.62);
    key.params.insert("bg_cycles".into(), 12.0);

    let mut flt = EffectLayer::new(2, EffectKind::AnalogFilter);
    flt.name = "Broadcast Glue".into();
    flt.params.insert("bandwidth".into(), 0.72);
    flt.params.insert("ringing".into(), 0.18);

    PresetRecord {
        format: PRESET_FORMAT_TAG.to_string(),
        schema_version: PRESET_SCHEMA_VERSION,
        preset_id: "builtin:keyed_synthetic_bg".into(),
        revision: 1,
        name: "Keyed Synthetic BG".into(),
        description: "Soft luma-keyed foreground composited onto a live synthetic wave backdrop with analog broadcast glue.".into(),
        author: "Ditherall".into(),
        kind: PresetKind::EffectStack,
        builtin: true,
        favorite: false,
        tags: vec!["builtin".into(), "analog".into(), "keyer".into()],
        requires_temporal: false,
        origin: None,
        stages: vec![
            RecipeStage { local_id: "stage_1".into(), layer: key, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_2".into(), layer: flt, unknown_kind_raw: None, unknown_raw_json: None },
        ],
        macros: vec![],
    }
}

fn build_risograph_poster_preset() -> PresetRecord {
    let mut riso = EffectLayer::new(1, EffectKind::RisographPrint);
    riso.name = "Risograph 3-Plate Spot Print".into();
    riso.string_params.insert("ink_set".into(), "pink_blue_yellow".into());
    riso.params.insert("misregistration".into(), 3.0);
    riso.params.insert("screen_px".into(), 5.0);
    riso.params.insert("paper_grain".into(), 0.22);
    riso.params.insert("reg_marks".into(), 1.0);

    PresetRecord {
        format: PRESET_FORMAT_TAG.to_string(),
        schema_version: PRESET_SCHEMA_VERSION,
        preset_id: "builtin:risograph_poster".into(),
        revision: 1,
        name: "Risograph 3-Plate Poster".into(),
        description: "Fluorescent Pink, Medium Blue, and Yellow soy-ink overprint with drum misregistration and registration marks.".into(),
        author: "Ditherall".into(),
        kind: PresetKind::Effect,
        builtin: true,
        favorite: false,
        tags: vec!["builtin".into(), "print".into(), "risograph".into()],
        requires_temporal: false,
        origin: None,
        stages: vec![
            RecipeStage { local_id: "stage_1".into(), layer: riso, unknown_kind_raw: None, unknown_raw_json: None },
        ],
        macros: vec![],
    }
}

fn build_flow_banknote_engraving_preset() -> PresetRecord {
    let mut eng = EffectLayer::new(1, EffectKind::FlowEngraving);
    eng.name = "Structure-Tensor Flow Engraving".into();
    eng.string_params.insert("style".into(), "banknote".into());
    eng.params.insert("spacing".into(), 6.5);
    eng.params.insert("stroke_len".into(), 32.0);
    eng.params.insert("crosshatch".into(), 1.0);

    PresetRecord {
        format: PRESET_FORMAT_TAG.to_string(),
        schema_version: PRESET_SCHEMA_VERSION,
        preset_id: "builtin:flow_banknote_engraving".into(),
        revision: 1,
        name: "Flow-Field Banknote Engraving".into(),
        description: "RK2 streamlines aligned to image structure tensors with shadow crosshatching and vector SVG export parity.".into(),
        author: "Ditherall".into(),
        kind: PresetKind::Effect,
        builtin: true,
        favorite: false,
        tags: vec!["builtin".into(), "print".into(), "engraving".into(), "vector".into()],
        requires_temporal: false,
        origin: None,
        stages: vec![
            RecipeStage { local_id: "stage_1".into(), layer: eng, unknown_kind_raw: None, unknown_raw_json: None },
        ],
        macros: vec![],
    }
}

fn build_dsp_directional_electronic_preset() -> PresetRecord {
    let mut osc = EffectLayer::new(1, EffectKind::SignalOscillator);
    osc.name = "Carrier A (PM Raster)".into();
    osc.string_params.insert("waveform".into(), "sine".into());
    osc.string_params.insert("mod_mode".into(), "pm".into());
    osc.params.insert("cycles".into(), 32.0);
    osc.params.insert("angle_deg".into(), 6.0);
    osc.params.insert("mod_depth".into(), 1.8);

    let mut wv = EffectLayer::new(2, EffectKind::WaveletProcessor);
    wv.name = "Haar Scale Emphasis".into();
    wv.params.insert("levels".into(), 2.0);
    wv.params.insert("lh_gain".into(), 2.1);
    wv.params.insert("hl_gain".into(), 1.8);

    let mut fold = EffectLayer::new(3, EffectKind::TransferFunction);
    fold.name = "Nonlinear Wavefold".into();
    fold.string_params.insert("mode".into(), "wavefold".into());
    fold.params.insert("gain".into(), 2.1);

    let mut enc = EffectLayer::new(4, EffectKind::SignalColorEncoder);
    enc.name = "Spectral Electronic Color".into();
    enc.string_params.insert("mode".into(), "spectral_gradient".into());
    enc.params.insert("bg_mix".into(), 0.35);

    PresetRecord {
        format: PRESET_FORMAT_TAG.to_string(),
        schema_version: PRESET_SCHEMA_VERSION,
        preset_id: "builtin:dsp_directional_electronic".into(),
        revision: 1,
        name: "DSP Directional Electronic Texture".into(),
        description: "Dual-scale PM carrier, Haar wavelet detail isolation, wavefold shaping, and spectral encoding (§14.1).".into(),
        author: "Ditherall".into(),
        kind: PresetKind::EffectStack,
        builtin: true,
        favorite: false,
        tags: vec!["builtin".into(), "dsp".into(), "synthesis".into()],
        requires_temporal: false,
        origin: None,
        stages: vec![
            RecipeStage { local_id: "stage_1".into(), layer: osc, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_2".into(), layer: wv, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_3".into(), layer: fold, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_4".into(), layer: enc, unknown_kind_raw: None, unknown_raw_json: None },
        ],
        macros: vec![],
    }
}

fn build_dsp_digital_spectral_glitch_preset() -> PresetRecord {
    let mut bp = EffectLayer::new(1, EffectKind::BitPlaneProcessor);
    bp.name = "Bit-Plane Spatial Shift".into();
    bp.string_params.insert("mode".into(), "spatial_plane_shift".into());
    bp.params.insert("bit_mask".into(), 248.0);
    bp.params.insert("plane_shift_x".into(), 6.0);

    let mut dct = EffectLayer::new(2, EffectKind::DctDpcmLab);
    dct.name = "8x8 DCT-II Band Gain".into();
    dct.string_params.insert("mode".into(), "dct_blocks".into());
    dct.params.insert("block_size".into(), 8.0);
    dct.params.insert("zigzag_keep".into(), 18.0);
    dct.params.insert("ac_gain".into(), 1.65);

    let mut fft = EffectLayer::new(3, EffectKind::FrequencyProcessor);
    fft.name = "FFT Spectral Notch".into();
    fft.string_params.insert("mode".into(), "notch".into());
    fft.params.insert("notch_u".into(), 0.14);
    fft.params.insert("notch_v".into(), 0.08);
    fft.params.insert("bandwidth".into(), 0.06);

    PresetRecord {
        format: PRESET_FORMAT_TAG.to_string(),
        schema_version: PRESET_SCHEMA_VERSION,
        preset_id: "builtin:dsp_digital_spectral_glitch".into(),
        revision: 1,
        name: "DSP Digital Spectral Glitch".into(),
        description: "Deterministic bit-plane shift, 8x8 DCT-II band gain, and conjugate 2-D FFT frequency notch (§14.4).".into(),
        author: "Ditherall".into(),
        kind: PresetKind::EffectStack,
        builtin: true,
        favorite: false,
        tags: vec!["builtin".into(), "dsp".into(), "glitch".into()],
        requires_temporal: false,
        origin: None,
        stages: vec![
            RecipeStage { local_id: "stage_1".into(), layer: bp, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_2".into(), layer: dct, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_3".into(), layer: fft, unknown_kind_raw: None, unknown_raw_json: None },
        ],
        macros: vec![],
    }
}

fn build_dsp_recursive_sdf_outlines_preset() -> PresetRecord {
    let mut sdf = EffectLayer::new(1, EffectKind::MorphologyLab);
    sdf.name = "Signed Distance Field".into();
    sdf.string_params.insert("mode".into(), "distance_sdf".into());
    sdf.params.insert("thresh_hi".into(), 0.42);
    sdf.params.insert("sdf_scale".into(), 28.0);

    let mut ctr = EffectLayer::new(2, EffectKind::TopographicContours);
    ctr.name = "Chromatic SDF Isolines".into();
    ctr.string_params.insert("palette".into(), "neon_radar".into());
    ctr.params.insert("levels".into(), 14.0);
    ctr.params.insert("line_width".into(), 0.14);

    PresetRecord {
        format: PRESET_FORMAT_TAG.to_string(),
        schema_version: PRESET_SCHEMA_VERSION,
        preset_id: "builtin:dsp_recursive_sdf_outlines".into(),
        revision: 1,
        name: "DSP Recursive SDF Outlines".into(),
        description: "Exact 2-pass Chamfer signed distance field contoured into glowing chromatic silhouette rings (§14.3).".into(),
        author: "Ditherall".into(),
        kind: PresetKind::EffectStack,
        builtin: true,
        favorite: false,
        tags: vec!["builtin".into(), "dsp".into(), "contours".into()],
        requires_temporal: false,
        origin: None,
        stages: vec![
            RecipeStage { local_id: "stage_1".into(), layer: sdf, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_2".into(), layer: ctr, unknown_kind_raw: None, unknown_raw_json: None },
        ],
        macros: vec![],
    }
}

/// All 15 Curated Optical Glare Presets from Part I §8 (GL-13 / G31).
fn build_15_optical_glare_presets() -> Vec<PresetRecord> {
    let mk = |id: &str, name: &str, desc: &str, mode: &str, nums: &[(&str, f32)], strs: &[(&str, &str)]| -> PresetRecord {
        let mut l = EffectLayer::new(1, EffectKind::Bloom);
        l.name = name.into();
        l.string_params.insert("glare_mode".into(), mode.into());
        for &(k, v) in nums {
            l.params.insert(k.into(), v);
        }
        for &(k, v) in strs {
            l.string_params.insert(k.into(), v.into());
        }
        let orig_int = l.params.get("intensity").copied().unwrap_or(0.8);
        let norm_int = (orig_int / 4.0).clamp(0.0, 1.0);
        PresetRecord {
            format: PRESET_FORMAT_TAG.to_string(),
            schema_version: PRESET_SCHEMA_VERSION,
            preset_id: format!("builtin:{id}"),
            revision: 1,
            name: name.into(),
            description: desc.into(),
            author: "Ditherall".into(),
            kind: PresetKind::Effect,
            builtin: true,
            favorite: false,
            tags: vec!["builtin".into(), "glare".into(), "optical".into(), "hdr".into()],
            requires_temporal: false,
            origin: None,
            stages: vec![RecipeStage { local_id: "stage_1".into(), layer: l, unknown_kind_raw: None, unknown_raw_json: None }],
            macros: vec![PresetMacro {
                id: "glare_strength".into(),
                label: "Glare Strength".into(),
                min: 0.0,
                max: 1.0,
                default: norm_int,
                value: norm_int,
                bindings: vec![MacroBinding {
                    effect_local_id: "stage_1".into(),
                    parameter: "intensity".into(),
                    curve: MacroCurve::Linear,
                    out_min: 0.0,
                    out_max: 4.0,
                }],
            }],
        }
    };

    vec![
        mk("glare_soft_optical", "Glare: Soft Optical", "Clear crisp source with a faint multi-scale 4-band optical halo.", "multiscale",
           &[("threshold", 0.90), ("knee", 0.20), ("intensity", 0.35), ("radius", 16.0), ("near_weight", 0.50), ("medium_weight", 0.30), ("wide_weight", 0.15), ("air_weight", 0.05)], &[]),
        mk("glare_optical_fog", "Glare: Optical Fog", "Extended smooth long-tail fog glow inspired by optical scattering.", "fog_glow",
           &[("threshold", 0.80), ("knee", 0.25), ("intensity", 0.80), ("radius", 24.0), ("fog_tail", 0.65)], &[]),
        mk("glare_neon_tube", "Glare: Neon Tube", "Tight high-energy core glow keeping individual neon lines distinct.", "multiscale",
           &[("threshold", 0.50), ("knee", 0.20), ("intensity", 1.20), ("radius", 12.0), ("near_weight", 0.65), ("medium_weight", 0.23), ("wide_weight", 0.10), ("air_weight", 0.02)], &[]),
        mk("glare_spectral_phosphor", "Glare: Spectral Phosphor", "Layered phosphor emission glow tailored for thin wave traces.", "phosphor",
           &[("threshold", 0.35), ("knee", 0.18), ("intensity", 1.20), ("radius", 18.0), ("near_weight", 0.45), ("medium_weight", 0.30), ("wide_weight", 0.20), ("air_weight", 0.05)], &[]),
        mk("glare_crt_glass", "Glare: CRT Glass", "Subtle CRT phosphor glass bleed without washing out raster masks.", "phosphor",
           &[("threshold", 0.45), ("knee", 0.15), ("intensity", 0.55), ("radius", 9.0), ("near_weight", 0.50), ("medium_weight", 0.32), ("wide_weight", 0.15), ("air_weight", 0.03)], &[]),
        mk("glare_anamorphic_lens", "Glare: Anamorphic Lens", "Horizontal elongated anamorphic streak reflections with cool cyan tint.", "streaks",
           &[("threshold", 0.75), ("knee", 0.25), ("intensity", 0.85), ("ray_angle_deg", 0.0), ("ray_length", 140.0), ("ray_decay", 0.72), ("tint_r", 0.72), ("tint_g", 0.92), ("tint_b", 1.25)], &[]),
        mk("glare_star_filter", "Glare: Star Filter", "Six-ray optical diffraction star filter with subtle chromatic fringes.", "starburst",
           &[("threshold", 0.80), ("knee", 0.25), ("intensity", 0.75), ("ray_count", 6.0), ("ray_angle_deg", 15.0), ("ray_length", 72.0), ("chroma_spread", 0.45)], &[]),
        mk("glare_dream_bloom", "Glare: Dream Bloom", "Broad low-threshold dreamy atmospheric mist with warm highlight bloom.", "fog_glow",
           &[("threshold", 0.30), ("knee", 0.25), ("intensity", 1.10), ("radius", 36.0), ("fog_tail", 0.85)], &[]),
        mk("glare_photographic_halation", "Glare: Photographic Halation", "Warm red/orange film-base edge halation around intense highlights.", "halation",
           &[("threshold", 0.75), ("knee", 0.20), ("intensity", 0.75), ("radius", 16.0), ("edge_sensitivity", 0.60)], &[]),
        mk("glare_overdriven_signal", "Glare: Overdriven Signal", "Boosted +1 EV source gain producing intense emissive glow without clipping core.", "multiscale",
           &[("threshold", 0.30), ("knee", 0.20), ("intensity", 2.40), ("source_gain_ev", 1.0), ("radius", 24.0), ("near_weight", 0.45), ("medium_weight", 0.30), ("wide_weight", 0.18), ("air_weight", 0.07)], &[]),
        mk("glare_chromatic_atmosphere", "Glare: Chromatic Atmosphere", "Long-tail fog glow with wavelength-dependent R/G/B atmospheric dispersion.", "fog_glow",
           &[("threshold", 0.65), ("knee", 0.20), ("intensity", 1.00), ("radius", 28.0), ("fog_tail", 0.75), ("chroma_spread", 0.85)], &[]),
        mk("glare_pixel_perfect_glow", "Glare: Pixel Perfect Glow", "Ultra-tight core glow preserving razor-sharp dither cells.", "multiscale",
           &[("threshold", 0.60), ("knee", 0.15), ("intensity", 0.45), ("radius", 5.0), ("near_weight", 0.75), ("medium_weight", 0.18), ("wide_weight", 0.06), ("air_weight", 0.01)], &[]),
        mk("glare_custom_aperture", "Glare: Custom Aperture", "Six-blade procedural diffraction pupil PSF convolution.", "custom_aperture",
           &[("threshold", 0.75), ("knee", 0.20), ("intensity", 0.90), ("ray_count", 6.0), ("ray_angle_deg", 0.0)], &[]),
        mk("glare_prism_ghost", "Glare: Prism Ghost", "Four chromatic internal lens reflections mirrored across optical center.", "ghosts",
           &[("threshold", 0.78), ("knee", 0.20), ("intensity", 0.65), ("ghost_count", 4.0), ("center_x", 0.5), ("center_y", 0.5), ("chroma_spread", 0.75)], &[]),
        mk("glare_radial_light_shafts", "Glare: Radial Light Shafts", "Sun beams radiating smoothly from an animatable optical center.", "sun_beams",
           &[("threshold", 0.75), ("knee", 0.20), ("intensity", 0.65), ("center_x", 0.5), ("center_y", 0.5), ("ray_length", 120.0), ("ray_decay", 0.70)], &[]),
    ]
}

/// Flagship Blackwall Breach Preset (Cyberpunk 2077 Militech Canto / Blackwall Gateway):
/// Powered by the dedicated `EffectKind::Blackwall` custom-math GPU/CPU engine (Kiroshi 9-tap
/// radial spectral prism smear + side scanline tears, top/bottom crimson micro-dashed breach lines
/// & electric neon-magenta surges, plus subject-targeted obsidian/crimson digital corruption blocks,
/// rising firewall needles & molten plasma embers) paired with crimson halation & clean contrast.
fn build_blackwall_breach_preset() -> PresetRecord {
    let mut bw = EffectLayer::new(1, EffectKind::Blackwall);
    bw.name = "Blackwall Gateway".into();
    bw.string_params.insert("target_mode".into(), "auto_subject".into());
    bw.string_params.insert("seed".into(), "2077".into());
    bw.params.insert("intensity".into(), 0.90);
    bw.params.insert("prism_dispersion".into(), 0.86);
    bw.params.insert("prism_curl".into(), 0.56);
    bw.params.insert("side_tear".into(), 0.55);
    bw.params.insert("border_breach".into(), 0.78);
    bw.params.insert("border_depth".into(), 0.30);
    bw.params.insert("magenta_surge".into(), 0.72);
    bw.params.insert("side_pillars".into(), 0.0);
    bw.params.insert("subject_corrupt".into(), 0.90);
    bw.params.insert("subject_char".into(), 0.62);
    bw.params.insert("firewall_spires".into(), 0.86);
    bw.params.insert("plasma_fire".into(), 0.65);
    bw.params.insert("beam_strike".into(), 0.0);
    bw.params.insert("block_scale".into(), 1.0);
    bw.params.insert("subject_x".into(), 0.50);
    bw.params.insert("subject_y".into(), 0.54);
    bw.params.insert("subject_radius".into(), 0.38);
    bw.params.insert("edge_sensitivity".into(), 0.58);
    bw.params.insert("hold_frames".into(), 2.0);
    bw.params.insert("lock_seed".into(), 0.0);

    // Stage 2: Subtle crimson/magenta optical halation around molten plasma & magenta surges
    let mut bloom = EffectLayer::new(2, EffectKind::Bloom);
    bloom.name = "Blackwall Crimson Halation".into();
    bloom.string_params.insert("glare_mode".into(), "halation".into());
    bloom.params.insert("intensity".into(), 0.42);
    bloom.params.insert("threshold".into(), 0.60);
    bloom.params.insert("knee".into(), 0.22);
    bloom.params.insert("radius".into(), 14.0);
    bloom.params.insert("edge_sensitivity".into(), 0.40);
    bloom.params.insert("tint_r".into(), 1.38);
    bloom.params.insert("tint_g".into(), 0.22);
    bloom.params.insert("tint_b".into(), 0.28);

    // Stage 3: Clean punchy contrast preserving center clarity
    let mut grade = EffectLayer::new(3, EffectKind::ColorGrade);
    grade.name = "Blackwall Contrast Grade".into();
    grade.params.insert("black_point".into(), 0.015);
    grade.params.insert("shadows".into(), -0.06);
    grade.params.insert("contrast".into(), 0.14);
    grade.params.insert("saturation".into(), 0.12);
    grade.params.insert("temperature".into(), 0.04);
    grade.params.insert("tint".into(), 0.05);
    grade.params.insert("highlights".into(), 0.08);

    let default_scale_norm = ((1.0f32 - 0.35) / (2.60 - 0.35)).clamp(0.0, 1.0);

    PresetRecord {
        format: PRESET_FORMAT_TAG.to_string(),
        schema_version: PRESET_SCHEMA_VERSION,
        preset_id: "builtin:blackwall_breach".into(),
        revision: 1,
        name: "Blackwall Breach".into(),
        description: "Cyberpunk 2077 Blackwall Gateway: dedicated custom-math Kiroshi radial prism dispersion, top/bottom crimson & neon-magenta surge streaks, plus subject-targeted obsidian/crimson digital corruption blocks, rising firewall spires & molten plasma embers.".into(),
        author: "Ditherall".into(),
        kind: PresetKind::EffectStack,
        builtin: true,
        favorite: false,
        tags: vec!["builtin".into(), "glitch".into(), "blackwall".into(), "crimson".into(), "cyber".into()],
        requires_temporal: false,
        origin: None,
        stages: vec![
            RecipeStage { local_id: "stage_1".into(), layer: bw, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_2".into(), layer: bloom, unknown_kind_raw: None, unknown_raw_json: None },
            RecipeStage { local_id: "stage_3".into(), layer: grade, unknown_kind_raw: None, unknown_raw_json: None },
        ],
        macros: vec![
            PresetMacro {
                id: "breach_intensity".into(),
                label: "Breach Intensity".into(),
                min: 0.0,
                max: 1.0,
                default: 0.90 / 1.5,
                value: 0.90 / 1.5,
                bindings: vec![MacroBinding {
                    effect_local_id: "stage_1".into(),
                    parameter: "intensity".into(),
                    curve: MacroCurve::Linear,
                    out_min: 0.0,
                    out_max: 1.5,
                }],
            },
            PresetMacro {
                id: "pillar_coarseness".into(),
                label: "Detail / Block Scale".into(),
                min: 0.0,
                max: 1.0,
                default: default_scale_norm,
                value: default_scale_norm,
                bindings: vec![MacroBinding {
                    effect_local_id: "stage_1".into(),
                    parameter: "block_scale".into(),
                    curve: MacroCurve::Linear,
                    out_min: 0.35,
                    out_max: 2.60,
                }],
            },
            PresetMacro {
                id: "subject_breach".into(),
                label: "Subject Corruption".into(),
                min: 0.0,
                max: 1.0,
                default: 0.90 / 1.5,
                value: 0.90 / 1.5,
                bindings: vec![
                    MacroBinding {
                        effect_local_id: "stage_1".into(),
                        parameter: "subject_corrupt".into(),
                        curve: MacroCurve::Linear,
                        out_min: 0.0,
                        out_max: 1.5,
                    },
                    MacroBinding {
                        effect_local_id: "stage_1".into(),
                        parameter: "plasma_fire".into(),
                        curve: MacroCurve::Linear,
                        out_min: 0.0,
                        out_max: 1.08,
                    },
                ],
            },
            PresetMacro {
                id: "radial_dispersion".into(),
                label: "Kiroshi Prism".into(),
                min: 0.0,
                max: 1.0,
                default: 0.86 / 1.5,
                value: 0.86 / 1.5,
                bindings: vec![MacroBinding {
                    effect_local_id: "stage_1".into(),
                    parameter: "prism_dispersion".into(),
                    curve: MacroCurve::Linear,
                    out_min: 0.0,
                    out_max: 1.5,
                }],
            },
        ],
    }
}

/// 19 Curated Hybrid Presets fusing Advanced Glitch & Signal Corruption with Dither Engine
/// and analog/optical FX stacks (brings total built-in catalog to exactly 100 presets).
fn build_19_glitch_dither_hybrid_presets() -> Vec<PresetRecord> {
    let mk_dither = |algo: Algorithm, pal_id: &str, scale: u32, spread: f32| -> EffectLayer {
        let mut l = EffectLayer::new(1, EffectKind::Dither);
        l.name = format!("Dither · {algo:?}");
        let mut cfg = RenderConfig::default();
        cfg.dither.algorithm = algo;
        cfg.dither.spread = spread;
        cfg.palette.source = PaletteSource::Preset;
        cfg.palette.preset_id = pal_id.to_string();
        cfg.adjust.pixel_scale = scale.clamp(1, 8);
        cfg.effects = EffectsSettings::default();
        l.dither_config = Some(cfg);
        l
    };

    let mk_glitch = |glitch_preset_id: &str, mix: f32, seed: u32| -> (EffectLayer, bool) {
        let meta = crate::glitch::presets::find_glitch_preset(glitch_preset_id)
            .unwrap_or_else(|| crate::glitch::presets::builtin_glitch_presets().remove(0));
        let mut grp = meta.group;
        grp.master_mix = mix.clamp(0.1, 1.0);
        grp.seed = seed;
        // Continuous Manual mode by default: strip one-shot 12-frame collapse/event cutoffs
        crate::glitch::make_group_continuous(&mut grp);
        let req_t = meta.requires_temporal;
        let mut l = EffectLayer::new(2, EffectKind::AdvancedGlitch);
        l.name = format!("Glitch · {}", meta.name);
        l.params.insert("master_mix".into(), grp.master_mix);
        l.params.insert("seed".into(), grp.seed as f32);
        l.glitch_group = Some(grp);
        (l, req_t)
    };

    let mk_fx = |kind: EffectKind, name: &str, nums: &[(&str, f32)], strs: &[(&str, &str)]| -> EffectLayer {
        let mut l = EffectLayer::new(3, kind);
        l.name = name.into();
        for &(k, v) in nums {
            l.params.insert(k.into(), v);
        }
        for &(k, v) in strs {
            l.string_params.insert(k.into(), v.into());
        }
        l
    };

    let build = |id: &str,
                 name: &str,
                 desc: &str,
                 tags: &[&str],
                 dither_first: bool,
                 dither_layer: EffectLayer,
                 glitch_id: &str,
                 glitch_mix: f32,
                 seed: u32,
                 extra: EffectLayer|
     -> PresetRecord {
        let (gl_layer, req_t) = mk_glitch(glitch_id, glitch_mix, seed);
        let glitch_stage_id = if dither_first { "stage_2" } else { "stage_1" };
        let ordered = if dither_first {
            vec![dither_layer, gl_layer, extra]
        } else {
            vec![gl_layer, dither_layer, extra]
        };
        let stages = ordered
            .into_iter()
            .enumerate()
            .map(|(i, mut layer)| {
                layer.id = (i + 1) as u64;
                RecipeStage {
                    local_id: format!("stage_{}", i + 1),
                    layer,
                    unknown_kind_raw: None,
                    unknown_raw_json: None,
                }
            })
            .collect::<Vec<_>>();
        let mut tvec = vec!["builtin".into(), "hybrid".into(), "glitch".into(), "dither".into()];
        for &t in tags {
            tvec.push(t.into());
        }
        PresetRecord {
            format: PRESET_FORMAT_TAG.to_string(),
            schema_version: PRESET_SCHEMA_VERSION,
            preset_id: format!("builtin:{id}"),
            revision: 1,
            name: name.into(),
            description: desc.into(),
            author: "Ditherall".into(),
            kind: PresetKind::EffectStack,
            builtin: true,
            favorite: false,
            tags: tvec,
            requires_temporal: req_t,
            origin: None,
            stages,
            macros: vec![PresetMacro {
                id: "glitch_intensity".into(),
                label: "Glitch Intensity".into(),
                min: 0.0,
                max: 1.0,
                default: glitch_mix,
                value: glitch_mix,
                bindings: vec![MacroBinding {
                    effect_local_id: glitch_stage_id.into(),
                    parameter: "master_mix".into(),
                    curve: MacroCurve::Linear,
                    out_min: 0.0,
                    out_max: 1.0,
                }],
            }],
        }
    };

    vec![
        build(
            "hybrid_cyber_bayer_terminal", "Cyber Bayer Terminal",
            "Green phosphor Bayer 4x4 terminal interrupted by cyan cybernetic interference bands and phosphor glare.",
            &["cyber", "terminal"], true,
            mk_dither(Algorithm::Bayer4, "phosphor_green", 2, 0.35),
            "cybernetic_interference", 0.85, 9101,
            mk_fx(EffectKind::Bloom, "Phosphor Bloom", &[("intensity", 0.75), ("threshold", 0.45), ("radius", 12.0)], &[("glare_mode", "phosphor")]),
        ),
        build(
            "hybrid_neural_atkinson_mac", "Neural Atkinson 1-Bit",
            "Classic crisp 1-bit Atkinson diffusion shattered by high-energy neural overload cutouts and CRT scanlines.",
            &["1bit", "retro"], false,
            mk_dither(Algorithm::Atkinson, "obra_dinn_2", 2, 0.35),
            "neural_overload", 0.80, 9102,
            mk_fx(EffectKind::CrtScanlines, "CRT Mask", &[("scanline_intensity", 0.32), ("curvature", 0.08)], &[]),
        ),
        build(
            "hybrid_gameboy_cart_tilt", "GameBoy Cartridge Tilt",
            "Tilted GameBoy DMG cartridge pin corruption combining 8-bit bit-plane XOR glitches, Bayer 4x4, and tape warp.",
            &["gameboy", "bitcrush"], false,
            mk_dither(Algorithm::Bayer4, "gameboy_dmg", 3, 0.40),
            "bitcrusher", 0.90, 9103,
            mk_fx(EffectKind::VhsWarp, "Cartridge Sync Warp", &[("jitter", 0.35), ("chroma_bleed", 0.20)], &[]),
        ),
        build(
            "hybrid_cga_cyber_breakdown", "CGA Cyber Breakdown",
            "Cyan/magenta CGA Mode 4 Bayer 8x8 dither torn by macroblock displacement and CRT raster mask.",
            &["cga", "cyber"], true,
            mk_dither(Algorithm::Bayer8, "cga_m4", 2, 0.38),
            "cybernetic_breakdown", 0.85, 9104,
            mk_fx(EffectKind::CrtScanlines, "CGA Raster", &[("scanline_intensity", 0.38), ("curvature", 0.05)], &[]),
        ),
        build(
            "hybrid_blue_noise_hologram", "Blue-Noise Hologram",
            "Fine blue-noise cyan/amber dither layered with holographic interference bands and tight neon bloom.",
            &["hologram", "neon"], true,
            mk_dither(Algorithm::KritaBlueNoise64, "cyan_amber_2", 1, 0.45),
            "holographic_interference", 0.85, 9105,
            mk_fx(EffectKind::Bloom, "Neon Tube Glare", &[("intensity", 0.95), ("threshold", 0.50), ("radius", 12.0)], &[("glare_mode", "multiscale")]),
        ),
        build(
            "hybrid_floyd_vhs_tracking", "Vaporwave VHS Tracking",
            "Vaporwave Floyd-Steinberg diffusion degraded by VHS head-tracking tears and authentic camcorder OSD.",
            &["vhs", "vaporwave"], true,
            mk_dither(Algorithm::FloydSteinberg, "vaporwave", 2, 0.35),
            "vhs_tracking_failure", 0.80, 9106,
            mk_fx(EffectKind::VhsOverlay, "VHS Deck OSD", &[("osd_opacity", 0.72), ("scanlines", 0.25), ("tape_noise", 0.16)], &[("style", "vcr_deck")]),
        ),
        build(
            "hybrid_virtual_boy_implant", "Virtual Boy Implant",
            "Red monochrome Virtual Boy Bayer dither failing through optical implant cascades and crimson halation.",
            &["red", "implant"], false,
            mk_dither(Algorithm::Bayer4, "virtual_boy", 2, 0.35),
            "optical_implant_failure", 0.75, 9107,
            mk_fx(EffectKind::Bloom, "Crimson Halation", &[("intensity", 0.85), ("threshold", 0.45), ("radius", 16.0)], &[("glare_mode", "halation")]),
        ),
        build(
            "hybrid_ascii_terminal_hack", "ASCII Terminal Intrusion",
            "Live phosphor-green ASCII mosaic hijacked by grapheme glyph corruption and diagnostic HUD overlays.",
            &["ascii", "hud"], true,
            mk_dither(Algorithm::AsciiMosaic, "phosphor_green", 1, 0.35),
            "terminal_corruption", 0.90, 9108,
            mk_fx(EffectKind::CrtScanlines, "Terminal Scanlines", &[("scanline_intensity", 0.30)], &[]),
        ),
        build(
            "hybrid_cmyk_broken_lcd", "CMYK Shattered Panel",
            "Halftone CMYK print texture fractured by Broken LCD cracks, dead subpixels, and subtle film grain.",
            &["print", "lcd"], true,
            mk_dither(Algorithm::CmykHalftone, "cmyk_pure", 1, 0.35),
            "broken_lcd", 0.85, 9109,
            mk_fx(EffectKind::FilmGrain, "Print Grain", &[("amount", 0.22), ("size", 1.2)], &[]),
        ),
        build(
            "hybrid_thermal_avalanche", "Thermal Data Avalanche",
            "Thermal-palette Sierra error diffusion melting into vertical pixel-stream avalanches with optical bloom.",
            &["thermal", "stream"], false,
            mk_dither(Algorithm::Sierra, "thermal", 2, 0.35),
            "digital_avalanche", 0.85, 9110,
            mk_fx(EffectKind::Bloom, "Heat Bloom", &[("intensity", 0.80), ("threshold", 0.55), ("radius", 18.0)], &[("glare_mode", "multiscale")]),
        ),
        build(
            "hybrid_pico8_codec_melt", "PICO-8 Codec Meltdown",
            "Chunky PICO-8 Bayer 4x4 pixel art datamoshed through packet-loss blocks and analog chroma delay.",
            &["pico8", "codec"], true,
            mk_dither(Algorithm::Bayer4, "pico8", 3, 0.38),
            "codec_meltdown", 0.85, 9111,
            mk_fx(EffectKind::ChromaDelay, "Chroma Lag", &[("shift", 6.0), ("blur", 4.0), ("chroma_gain", 1.2)], &[]),
        ),
        build(
            "hybrid_amber_spectral_tear", "Amber CRT Spectral Tear",
            "Amber CRT horizontal-line dither ripped apart by directional 2-D FFT spectral sector tears.",
            &["amber", "fft"], true,
            mk_dither(Algorithm::HorizontalLines4, "amber_crt", 2, 0.40),
            "spectral_tearing", 0.85, 9112,
            mk_fx(EffectKind::Bloom, "Amber Phosphor", &[("intensity", 0.65), ("threshold", 0.45), ("radius", 10.0)], &[("glare_mode", "phosphor")]),
        ),
        build(
            "hybrid_riso_broadcast_glitch", "Risograph Broadcast",
            "Halftone Risograph zine print disrupted by corrupted broadcast macroblocks and ink misregistration.",
            &["risograph", "print"], true,
            mk_dither(Algorithm::HalftoneDot, "risograph", 2, 0.35),
            "corrupted_broadcast", 0.78, 9113,
            mk_fx(EffectKind::RisographPrint, "Riso Misregister", &[("misregister", 3.0), ("grain", 0.25)], &[]),
        ),
        build(
            "hybrid_c64_satellite_feed", "C64 Satellite Dropout",
            "Commodore 64 ordered dither transmitted over a degrading satellite link with packet-loss freeze blocks.",
            &["c64", "satellite"], true,
            mk_dither(Algorithm::Bayer8, "c64", 2, 0.38),
            "satellite_dropout", 0.85, 9114,
            mk_fx(EffectKind::VhsWarp, "Transponder Drift", &[("jitter", 0.28), ("chroma_bleed", 0.25)], &[]),
        ),
        build(
            "hybrid_noir_data_stream", "Crimson Noir Datastream",
            "High-contrast crimson-noir Stucki error diffusion streaking through pixel-stream collapse and vignette.",
            &["noir", "stream"], false,
            mk_dither(Algorithm::Stucki, "crimson_noir_3", 1, 0.35),
            "data_stream", 0.82, 9115,
            mk_fx(EffectKind::Vignette, "Noir Vignette", &[("strength", 0.55), ("softness", 0.60)], &[]),
        ),
        build(
            "hybrid_cyanotype_memory", "Cyanotype Fragmented Memory",
            "Architectural cyanotype blue-noise dither fractured by feathered memory blocks and tactile film grain.",
            &["cyanotype", "memory"], true,
            mk_dither(Algorithm::BlueNoiseTemporal, "cyanotype", 1, 0.40),
            "fragmented_memory", 0.80, 9116,
            mk_fx(EffectKind::FilmGrain, "Blueprint Paper Grain", &[("amount", 0.20), ("size", 1.1)], &[]),
        ),
        build(
            "hybrid_rutt_etra_cyber", "Rutt/Etra Cyber Signal",
            "Emissive Rutt/Etra height-field scanlines fused with cybernetic signal injection and magenta/lime blue noise.",
            &["rutt_etra", "cyber"], false,
            mk_dither(Algorithm::KritaBlueNoise64, "magenta_lime_2", 1, 0.35),
            "cybernetic_interference", 0.78, 9117,
            mk_fx(EffectKind::RuttEtra, "Rutt/Etra Scanlines", &[("line_spacing", 6.0), ("elevation", 0.90), ("glow", 0.45)], &[("mode", "emissive_trace")]),
        ),
        build(
            "hybrid_engraved_overdrive", "Engraved Signal Overdrive",
            "Noir-chalk banknote streamline engraving pushed through analog sync overdrive and chroma dispersion.",
            &["engraving", "analog"], false,
            mk_dither(Algorithm::Burkes, "sepia_ink", 1, 0.35),
            "analog_overdrive", 0.75, 9118,
            mk_fx(EffectKind::FlowEngraving, "Noir Banknote Lines", &[("spacing", 8.0), ("stroke_len", 24.0)], &[("style", "noir_chalk")]),
        ),
        build(
            "hybrid_nes_chromatic_stutter", "NES Chromatic Stutter",
            "Retro NES clustered-dot dither layered with RGB chromatic stutter and curved CRT glass mask.",
            &["nes", "retro"], true,
            mk_dither(Algorithm::ClusteredDot4, "nes", 2, 0.40),
            "chromatic_stutter", 0.85, 9119,
            mk_fx(EffectKind::CrtScanlines, "NES CRT Glass", &[("scanline_intensity", 0.36), ("curvature", 0.10)], &[]),
        ),
    ]
}

/// Default OS application data directory for user presets (`$XDG_DATA_HOME/undithered/presets` on Linux).
pub fn default_user_preset_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("undithered").join("presets");
        }
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata).join("Undithered").join("presets");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("undithered")
            .join("presets");
    }
    PathBuf::from("undithered_presets")
}

fn sanitize_filename_slug(id: &str) -> String {
    let clean: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() {
        "preset".to_string()
    } else {
        clean
    }
}

/// Atomic save via same-directory temp file + flush + rename (Doc 3 §4.4).
pub fn save_user_preset_to_dir(dir: &Path, preset: &PresetRecord) -> Result<PathBuf, String> {
    if preset.builtin {
        return Err("Built-in presets are immutable; fork as a user variant first".into());
    }
    preset.validate()?;
    std::fs::create_dir_all(dir).map_err(|e| format!("create preset dir failed: {e}"))?;
    let slug = sanitize_filename_slug(&preset.preset_id);
    let final_path = dir.join(format!("{slug}.undither-preset.json"));
    let json = serde_json::to_vec_pretty(preset).map_err(|e| format!("serialize preset failed: {e}"))?;
    if json.len() > MAX_PRESET_BYTES {
        return Err("Preset exceeds maximum allowed size (4 MiB)".into());
    }
    crate::project_io::atomic_write_verified(&final_path, &json)?;
    Ok(final_path)
}

pub fn delete_user_preset_from_dir(dir: &Path, preset_id: &str) -> Result<bool, String> {
    if preset_id.starts_with("builtin:") {
        return Err("Cannot delete immutable built-in preset".into());
    }
    let slug = sanitize_filename_slug(preset_id);
    let path = dir.join(format!("{slug}.undither-preset.json"));
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| format!("delete preset failed: {e}"))?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Load a preset JSON file supporting BOTH v2 `.undither-preset.json` AND legacy v1 `RenderConfig`
/// (`_effect_layers`), preserving unknown effects as disabled placeholders instead of corrupting (P09/P10).
pub fn parse_preset_json(raw: &str) -> Result<(PresetRecord, Vec<String>), String> {
    if raw.len() > MAX_PRESET_BYTES {
        return Err("Preset JSON exceeds maximum size (4 MiB)".into());
    }
    let val: serde_json::Value = serde_json::from_str(raw).map_err(|e| format!("Invalid preset JSON: {e}"))?;
    let obj = val.as_object().ok_or_else(|| "Preset JSON root must be an object".to_string())?;

    // Check for v2 `undithered.preset` format
    if obj.get("format").and_then(|v| v.as_str()) == Some(PRESET_FORMAT_TAG) {
        if let Ok(mut rec) = serde_json::from_value::<PresetRecord>(val.clone()) {
            let raw_stages = obj.get("stages").and_then(|v| v.as_array());
            for (i, st) in rec.stages.iter_mut().enumerate() {
                ensure_stable_gradient_stop_ids(&mut st.layer);
                if st.layer.kind == EffectKind::Unknown {
                    st.layer.enabled = false;
                    let uk = raw_stages
                        .and_then(|arr| arr.get(i))
                        .and_then(|sv| sv.get("layer"))
                        .and_then(|lv| lv.get("kind"))
                        .and_then(|kv| kv.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| st.layer.unknown_kind.clone())
                        .unwrap_or_else(|| "UnknownEffect".into());
                    st.layer.unknown_kind = Some(uk.clone());
                    st.unknown_kind_raw = Some(uk);
                    if let Some(sv) = raw_stages.and_then(|arr| arr.get(i)) {
                        st.unknown_raw_json = Some(sv.clone());
                    }
                }
            }
            let warns = rec.validate()?;
            return Ok((rec, warns));
        }
        // Fallback tolerant parser for forward-compatible unknown effect kinds
        let mut rec = PresetRecord {
            format: PRESET_FORMAT_TAG.to_string(),
            schema_version: obj.get("schema_version").and_then(|v| v.as_u64()).unwrap_or(2) as u32,
            preset_id: obj.get("preset_id").and_then(|v| v.as_str()).unwrap_or("usr:imported").to_string(),
            revision: obj.get("revision").and_then(|v| v.as_u64()).unwrap_or(1) as u32,
            name: obj.get("name").and_then(|v| v.as_str()).unwrap_or("Imported Preset").to_string(),
            description: obj.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            author: obj.get("author").and_then(|v| v.as_str()).unwrap_or("Imported").to_string(),
            builtin: false,
            ..PresetRecord::default()
        };
        let mut warns = Vec::new();
        if let Some(arr) = obj.get("stages").and_then(|v| v.as_array()) {
            for (i, st_v) in arr.iter().enumerate() {
                if let Ok(mut st) = serde_json::from_value::<RecipeStage>(st_v.clone()) {
                    ensure_stable_gradient_stop_ids(&mut st.layer);
                    rec.stages.push(st);
                } else {
                    let lid = st_v
                        .get("local_id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| format!("unknown_{}", i + 1));
                    let uk = st_v
                        .get("layer")
                        .and_then(|l| l.get("kind"))
                        .and_then(|k| k.as_str())
                        .unwrap_or("UnknownEffect")
                        .to_string();
                    let mut placeholder = EffectLayer::new(1, EffectKind::ColorGrade);
                    placeholder.enabled = false;
                    placeholder.name = format!("[Unknown: {uk}]");
                    warns.push(format!("Unknown effect '{uk}' preserved as disabled placeholder"));
                    rec.stages.push(RecipeStage {
                        local_id: lid,
                        layer: placeholder,
                        unknown_kind_raw: Some(uk),
                        unknown_raw_json: Some(st_v.clone()),
                    });
                }
            }
        }
        let v_warns = rec.validate()?;
        warns.extend(v_warns);
        return Ok((rec, warns));
    }

    // Legacy v1 preset JSON migration (`RenderConfig` + optional `_effect_layers`)
    let mut warnings = Vec::new();
    let cfg: RenderConfig = serde_json::from_value(val.clone())
        .map_err(|e| format!("Unrecognized preset format (neither v2 preset nor v1 RenderConfig): {e}"))?;
    let mut stages = Vec::new();
    if let Some(arr) = obj.get("_effect_layers").and_then(|v| v.as_array()) {
        if !arr.is_empty() {
            warnings.push(
                "Migrated legacy v1 _effect_layers chain into v2 recipe (explicit workspace target required)"
                    .into(),
            );
            for (i, lv) in arr.iter().enumerate() {
                if let Ok(mut layer) = serde_json::from_value::<EffectLayer>(lv.clone()) {
                    ensure_stable_gradient_stop_ids(&mut layer);
                    stages.push(RecipeStage {
                        local_id: format!("legacy_{}", i + 1),
                        layer,
                        unknown_kind_raw: None,
                        unknown_raw_json: None,
                    });
                }
            }
        }
    }
    if stages.is_empty() {
        for (i, layer) in decompose_render_config_to_stages(cfg).into_iter().enumerate() {
            stages.push(RecipeStage {
                local_id: format!("legacy_stage_{}", i + 1),
                layer,
                unknown_kind_raw: None,
                unknown_raw_json: None,
            });
        }
    }
    let rec = PresetRecord {
        preset_id: "usr:migrated_v1".into(),
        name: "Migrated v1 Preset".into(),
        description: "Imported from legacy v1 preset JSON".into(),
        stages,
        ..PresetRecord::default()
    };
    Ok((rec, warnings))
}

pub fn load_favorite_preset_ids(user_dir: &Path) -> std::collections::HashSet<String> {
    let mut set = std::collections::HashSet::new();
    let p = user_dir.join("favorites.txt");
    if let Ok(raw) = std::fs::read_to_string(p) {
        for line in raw.lines() {
            let id = line.trim();
            if !id.is_empty() {
                set.insert(id.to_string());
            }
        }
    }
    set
}

pub fn toggle_favorite_preset_in_dir(user_dir: &Path, preset_id: &str) -> Result<bool, String> {
    let id = preset_id.trim();
    if id.is_empty() {
        return Err("Empty preset_id".into());
    }
    std::fs::create_dir_all(user_dir).map_err(|e| format!("Failed creating preset dir: {e}"))?;
    let mut favs = load_favorite_preset_ids(user_dir);
    let now_fav = if favs.contains(id) {
        favs.remove(id);
        false
    } else {
        favs.insert(id.to_string());
        true
    };
    let mut sorted: Vec<String> = favs.into_iter().collect();
    sorted.sort();
    let body = sorted.join("\n");
    std::fs::write(user_dir.join("favorites.txt"), body).map_err(|e| format!("Failed writing favorites: {e}"))?;
    Ok(now_fav)
}

/// Load all built-in + user presets from `user_dir`, returning combined catalog + any load warnings.
pub fn load_all_presets(user_dir: &Path) -> (Vec<PresetRecord>, Vec<String>) {
    let favs = load_favorite_preset_ids(user_dir);
    let mut out = builtin_preset_records();
    let mut warnings = Vec::new();
    if let Ok(entries) = std::fs::read_dir(user_dir) {
        let mut files: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
            .collect();
        files.sort();
        for p in files {
            match std::fs::read_to_string(&p) {
                Ok(raw) => match parse_preset_json(&raw) {
                    Ok((mut rec, w)) => {
                        rec.builtin = false;
                        warnings.extend(w);
                        out.push(rec);
                    }
                    Err(e) => warnings.push(format!("Skipping {}: {e}", p.display())),
                },
                Err(e) => warnings.push(format!("Unreadable {}: {e}", p.display())),
            }
        }
    }
    for rec in &mut out {
        if favs.contains(&rec.preset_id) {
            rec.favorite = true;
        }
    }
    (out, warnings)
}

/// Create a user-editable fork of any preset (e.g. built-in Phosphor Modulation -> `usr:spectral-garden`, P07).
pub fn fork_preset_as_user(base: &PresetRecord, new_name: &str) -> PresetRecord {
    let slug = sanitize_filename_slug(new_name);
    let mut copy = base.clone();
    copy.builtin = false;
    copy.preset_id = format!("usr:{slug}");
    copy.name = new_name.to_string();
    copy.revision = 1;
    copy.origin = Some(PresetOrigin {
        base_preset_id: base.preset_id.clone(),
        base_revision: base.revision,
    });
    copy.tags.retain(|t| t != "builtin");
    if !copy.tags.iter().any(|t| t == "custom") {
        copy.tags.push("custom".into());
    }
    for st in &mut copy.stages {
        ensure_stable_gradient_stop_ids(&mut st.layer);
    }
    copy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instantiate_preset_v2_assigns_unique_ids_preserves_stop_ids_and_keeps_builtins_immutable() {
        let builtins = builtin_preset_records();
        let spectral_preset = builtins
            .iter()
            .find(|p| p.stages.iter().any(|s| layer_gradient_stop_count(&s.layer) > 0))
            .expect("At least one built-in preset has gradient stops")
            .clone();
        let before_json = serde_json::to_string(&spectral_preset).unwrap();

        let mut proj = NleProject::default();
        // Pre-populate an effect with high ID 500 while next_id is still 10 to test collision safety!
        proj.effect_layers.push(EffectLayer::new(500, EffectKind::Blur));

        let inst1 = instantiate_preset_v2(&spectral_preset, &mut proj).expect("instantiate 1");
        let inst2 = instantiate_preset_v2(&spectral_preset, &mut proj).expect("instantiate 2");

        // Built-in record must remain 100% byte-for-byte untouched
        assert_eq!(serde_json::to_string(&spectral_preset).unwrap(), before_json);

        // Every instantiated EffectLayer ID must be > 500 and globally unique
        let mut ids = HashSet::new();
        ids.insert(500u64);
        for l in inst1.iter().chain(inst2.iter()) {
            assert!(l.id > 500, "Instantiated ID {} collided below 500", l.id);
            assert!(ids.insert(l.id), "Duplicate instantiated effect ID {}", l.id);
        }

        // Gradient-bearing stage must preserve identical stable stop IDs across instantiations,
        // and custom user stop IDs must survive untouched!
        for (l1, l2) in inst1.iter().zip(inst2.iter()) {
            let n_stops = layer_gradient_stop_count(l1);
            if n_stops > 0 {
                let s1 = l1.string_params.get(GRADIENT_STOP_IDS_KEY).expect("stop IDs present");
                let s2 = l2.string_params.get(GRADIENT_STOP_IDS_KEY).expect("stop IDs present");
                assert_eq!(s1, s2);
                assert_eq!(s1.split(',').count(), n_stops);
            }
        }

        let mut forked = fork_preset_as_user(&spectral_preset, "Custom Stops");
        let grad_stage = forked
            .stages
            .iter_mut()
            .find(|s| layer_gradient_stop_count(&s.layer) > 0)
            .unwrap();
        let n_stops = layer_gradient_stop_count(&grad_stage.layer);
        let custom_ids: Vec<String> = (0..n_stops)
            .map(|i| format!("custom_anchor_{i}"))
            .collect();
        let expected_custom = custom_ids.join(",");
        grad_stage
            .layer
            .string_params
            .insert(GRADIENT_STOP_IDS_KEY.into(), expected_custom.clone());

        let inst_custom = instantiate_preset_v2(&forked, &mut proj).unwrap();
        let inst_grad = inst_custom
            .iter()
            .find(|l| layer_gradient_stop_count(l) > 0)
            .unwrap();
        assert_eq!(
            inst_grad.string_params.get(GRADIENT_STOP_IDS_KEY).map(|s| s.as_str()),
            Some(expected_custom.as_str())
        );
    }

    #[test]
    fn builtin_presets_decompose_into_real_individual_effect_stages() {
        let builtins = builtin_preset_records();
        assert!(builtins.len() >= 27);

        // 1. Cyber Phosphor CRT must unpack into all 6 constituent real effects in pipeline order
        let cyber = builtins
            .iter()
            .find(|p| p.preset_id == "builtin:cyber_crt")
            .expect("cyber_crt preset exists");
        let cyber_kinds: Vec<EffectKind> = cyber.stages.iter().map(|s| s.layer.kind).collect();
        assert_eq!(
            cyber_kinds,
            vec![
                EffectKind::ColorGrade,
                EffectKind::Dither,
                EffectKind::ChromaticAberration,
                EffectKind::Bloom,
                EffectKind::CrtScanlines,
                EffectKind::Vignette,
            ],
            "Cyber Phosphor CRT must list every individual tool used"
        );
        let cyber_names: Vec<&str> = cyber.stages.iter().map(|s| s.layer.name.as_str()).collect();
        assert_eq!(
            cyber_names,
            vec![
                "Color Grade",
                "Dither · Bayer 8x8",
                "Chromatic Shift",
                "Glare & Bloom",
                "CRT & Scanlines",
                "Vignette",
            ]
        );
        // Verify exact unpacked values and zero double-application
        assert!((cyber.stages[0].layer.params["contrast"] - 0.22).abs() < 1e-4);
        assert!(cyber.stages[0].layer.params["saturation"].abs() < 1e-4);
        let d_cfg = cyber.stages[1].layer.dither_config.as_ref().unwrap();
        assert_eq!(d_cfg.dither.algorithm, Algorithm::Bayer8);
        assert_eq!(d_cfg.adjust.pixel_scale, 2);
        assert!(d_cfg.adjust.contrast.abs() < 1e-4);
        assert!(d_cfg.effects.is_identity(), "Unpacked Dither stage must have zero leftover post-effects");
        assert!((cyber.stages[2].layer.params["amount"] - 2.0).abs() < 1e-4);
        assert!((cyber.stages[3].layer.params["intensity"] - 0.55).abs() < 1e-4);
        assert!((cyber.stages[3].layer.params["threshold"] - 0.45).abs() < 1e-4);
        assert!((cyber.stages[4].layer.params["scanlines"] - 0.45).abs() < 1e-4);
        assert!((cyber.stages[4].layer.params["curvature"] - 0.12).abs() < 1e-4);
        assert!(cyber.stages[4].layer.params["bloom"].abs() < 1e-4, "CRT internal bloom zeroed to avoid doubling");
        assert!(cyber.stages[4].layer.params["vignette"].abs() < 1e-4, "CRT internal vignette zeroed to avoid doubling");
        assert!((cyber.stages[5].layer.params["strength"] - 0.45).abs() < 1e-4);
        assert!(cyber.macros.iter().any(|m| m.id == "glow_intensity"), "Glow Intensity macro binds to unpacked Bloom");

        // 2. GameBoy DMG LCD unpacks Pixelate (LCD pixel grid) + Vignette + ColorGrade + Dither
        let gb = builtins.iter().find(|p| p.preset_id == "builtin:gameboy_dmg").unwrap();
        let gb_kinds: Vec<EffectKind> = gb.stages.iter().map(|s| s.layer.kind).collect();
        assert_eq!(
            gb_kinds,
            vec![EffectKind::ColorGrade, EffectKind::Dither, EffectKind::Pixelate, EffectKind::Vignette]
        );
        assert!((gb.stages[2].layer.params["grid_outline"] - 0.35).abs() < 1e-4);

        // 3. Obra Dinn 1-Bit unpacks ColorGrade (grayscale) + SobelEdge + Dither
        let obra = builtins.iter().find(|p| p.preset_id == "builtin:obra_dinn_1bit").unwrap();
        let obra_kinds: Vec<EffectKind> = obra.stages.iter().map(|s| s.layer.kind).collect();
        assert_eq!(
            obra_kinds,
            vec![EffectKind::ColorGrade, EffectKind::SobelEdge, EffectKind::Dither]
        );
        assert!((obra.stages[0].layer.params["saturation"] - (-1.0)).abs() < 1e-4);
        assert!((obra.stages[1].layer.params["strength"] - 0.18).abs() < 1e-4);

        // 4. Every built-in preset must validate, avoid legacy "Dither: <Preset>" labels,
        //    and leave zero hidden post-effects inside any Dither stage.
        for pr in &builtins {
            let warns = pr.validate().unwrap_or_else(|e| panic!("Preset {} invalid: {e}", pr.preset_id));
            assert!(warns.is_empty(), "Preset {} warnings: {:?}", pr.preset_id, warns);
            if pr.kind != PresetKind::Composition {
                assert_eq!(
                    pr.kind,
                    if pr.stages.len() > 1 { PresetKind::EffectStack } else { PresetKind::Effect },
                    "Preset {} kind mismatch",
                    pr.preset_id
                );
            }
            for st in &pr.stages {
                assert!(
                    !st.layer.name.starts_with("Dither: "),
                    "Preset {} still has legacy opaque stage label '{}'",
                    pr.preset_id,
                    st.layer.name
                );
                if st.layer.kind == EffectKind::Dither {
                    let dc = st.layer.dither_config.as_ref().expect("dither_config present");
                    assert!(
                        dc.effects.is_identity(),
                        "Preset {} still hides post-effects inside Dither stage",
                        pr.preset_id
                    );
                }
            }
        }
    }

    #[test]
    fn builtin_catalog_reaches_100_presets_and_hybrids_modify_pixels() {
        let builtins = builtin_preset_records();
        assert_eq!(builtins.len(), 120, "expected 120 built-in presets (incl. Blackwall Breach + 10 Electronic Material + 9 Modulation Studio)");
        let mut ids = HashSet::new();
        for p in &builtins {
            assert!(ids.insert(p.preset_id.clone()), "duplicate preset_id: {}", p.preset_id);
        }
        // Verify all 19 hybrid presets + Blackwall Breach instantiate & modify a 64x48 test frame cleanly
        let (w, h) = (64u32, 48u32);
        let mut src = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let o = ((y * w + x) * 4) as usize;
                src[o] = ((x * 4) & 255) as u8;
                src[o + 1] = ((y * 5) & 255) as u8;
                src[o + 2] = (((x + y) * 3) & 255) as u8;
                src[o + 3] = 255;
            }
        }
        let ctx = crate::render_core::RenderContext::for_frame(2, 30.0, w, h);
        let cfg = RenderConfig::default();
        let new_presets: Vec<_> = builtins
            .iter()
            .filter(|p| p.preset_id.starts_with("builtin:hybrid_") || p.preset_id == "builtin:blackwall_breach")
            .collect();
        assert_eq!(new_presets.len(), 20);
        for pr in new_presets {
            let layers = pr.evaluate_stages_with_macros();
            assert!(layers.len() >= 3, "preset {} should have >= 3 editable stages", pr.preset_id);
            let out = crate::nle::apply_effect_layers_v2(&src, w, h, &ctx, false, &cfg, &layers, None, None);
            assert_eq!(out.len(), src.len());
            assert_ne!(out, src, "preset {} produced zero pixel change", pr.preset_id);
        }

        // Verify Blackwall Breach pillar_coarseness macro visibly sweeps fine vs coarse pillar texture
        let mut bw_fine = builtins
            .iter()
            .find(|p| p.preset_id == "builtin:blackwall_breach")
            .unwrap()
            .clone();
        let mut bw_coarse = bw_fine.clone();
        bw_fine.macros.iter_mut().find(|m| m.id == "pillar_coarseness").unwrap().value = 0.0;
        bw_coarse.macros.iter_mut().find(|m| m.id == "pillar_coarseness").unwrap().value = 1.0;
        let out_fine = crate::nle::apply_effect_layers_v2(
            &src, w, h, &ctx, false, &cfg, &bw_fine.evaluate_stages_with_macros(), None, None,
        );
        let out_coarse = crate::nle::apply_effect_layers_v2(
            &src, w, h, &ctx, false, &cfg, &bw_coarse.evaluate_stages_with_macros(), None, None,
        );
        assert_ne!(out_fine, out_coarse, "pillar_coarseness macro must visibly change Blackwall pillar detail");
    }
}
