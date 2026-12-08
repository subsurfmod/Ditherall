//! Native `.dith` Project Format (Schema v3), Atomic Durability, Staged Load,
//! Legacy `.undither` v1/v2 Migration, Missing Media Relink & Collect Project (ST-06 / ST-25).

use crate::compositor::{ImageDocument, ImageLayer, ImageLayerContent, ImageStackMode};
use crate::config::RenderConfig;
use crate::nle::{AssetRecord, ClipKind, EffectKind, EffectLayer, NleProject};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DITH_FORMAT_ID: &str = "undithered.project";
pub const DITH_SCHEMA_VERSION: u32 = 3;
pub const MAX_PROJECT_BYTES: u64 = 64 * 1024 * 1024;

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DithViewState {
    pub workspace: String, // "image" | "video" | "motion" | "preset_lab"
    pub active_composition: Option<String>,
    pub current_frame: u32,
}

impl Default for DithViewState {
    fn default() -> Self {
        Self {
            workspace: "image".into(),
            active_composition: None,
            current_frame: 0,
        }
    }
}

/// Canonical `.dith` v3 manifest (lossless string revisions/IDs at boundary, full shared project graph).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DithProjectFile {
    pub format: String,
    pub schema_version: u32,
    pub created_with: String,
    pub project_id: String,
    /// Lossless decimal string so arbitrary 64-bit revisions survive LuaJIT / JSON intact.
    pub revision: String,
    pub title: String,
    pub workspace_tab: String,
    pub image_source_path: String,
    pub image_config: RenderConfig,
    pub nle: NleProject,
    pub view_state: DithViewState,
    /// Opaque forward-compatible extension bag preserved untouched across save cycles.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub extra: HashMap<String, serde_json::Value>,
}

impl Default for DithProjectFile {
    fn default() -> Self {
        Self {
            format: DITH_FORMAT_ID.into(),
            schema_version: DITH_SCHEMA_VERSION,
            created_with: env!("CARGO_PKG_VERSION").into(),
            project_id: generate_project_id(),
            revision: "1".into(),
            title: "Untitled".into(),
            workspace_tab: "image".into(),
            image_source_path: String::new(),
            image_config: RenderConfig::default(),
            nle: NleProject::default(),
            view_state: DithViewState::default(),
            extra: HashMap::new(),
        }
    }
}

pub fn generate_project_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("proj-{pid:x}-{nanos:x}-{seq:x}")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissingMediaItem {
    pub kind: String, // "asset" | "video_clip" | "audio_clip" | "image_layer" | "primary_image"
    pub owner_id: String,
    pub name: String,
    pub last_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadedProject {
    pub project: DithProjectFile,
    pub migrated_from_version: Option<u32>,
    pub source_format: String, // "dith_v3" | "undither_v2" | "undither_v1"
    pub warnings: Vec<String>,
    pub missing_media: Vec<MissingMediaItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveReceipt {
    pub path: String,
    pub revision: String,
    pub bytes: usize,
    pub sha256_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectReport {
    pub ok: bool,
    pub dest_project_path: String,
    pub copied_files: usize,
    pub total_bytes: u64,
    pub omitted_missing: Vec<String>,
    pub warnings: Vec<String>,
}

/// Fast deterministic 64-bit FNV-1a content fingerprint (zero external crate bloat).
pub fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn atomic_write_verified_with<F>(dest: &Path, bytes: &[u8], verify_fn: F) -> Result<String, String>
where
    F: FnOnce(&[u8]) -> Result<(), String>,
{
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("create parent dir '{}': {e}", parent.display()))?;

    let fname = dest
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("project.dith");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{fname}.tmp.{pid}.{nanos}.{seq}"));

    let write_res: Result<(), String> = (|| {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| format!("create temp file '{}': {e}", tmp_path.display()))?;
        f.write_all(bytes)
            .map_err(|e| format!("write temp file: {e}"))?;
        f.flush().map_err(|e| format!("flush temp file: {e}"))?;
        f.sync_all().map_err(|e| format!("fsync temp file: {e}"))?;
        drop(f);

        // Read back staged bytes from disk and verify exact byte & structural parity BEFORE rename!
        let staged = std::fs::read(&tmp_path)
            .map_err(|e| format!("read back staged temp file: {e}"))?;
        if staged.len() != bytes.len() || staged.as_slice() != bytes {
            return Err(format!(
                "staged write verification failed (expected {} bytes, got {})",
                bytes.len(),
                staged.len()
            ));
        }
        verify_fn(&staged)?;

        std::fs::rename(&tmp_path, dest)
            .map_err(|e| format!("atomic replace '{}': {e}", dest.display()))?;
        // Best-effort sync parent directory for power-loss durability
        let _ = std::fs::File::open(parent).and_then(|d| d.sync_all());
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(fnv1a_hex(bytes))
}

/// Atomic file write: exclusive sibling temp -> write_all -> fsync -> read-back verify -> atomic rename -> parent dir sync.
/// Guarantees existing file at `dest` is NEVER truncated or partially overwritten on crash/error.
pub fn atomic_write_verified(dest: &Path, bytes: &[u8]) -> Result<String, String> {
    atomic_write_verified_with(dest, bytes, |_| Ok(()))
}

fn validate_effect_stack(
    slice: &[EffectLayer],
    stack_label: &str,
    warns: &mut Vec<String>,
) -> Result<(), String> {
    let mut seen_fx_ids = HashSet::new();
    for fx in slice {
        if fx.id == 0 {
            return Err(format!("Effect '{}' in {stack_label} has invalid id 0", fx.name));
        }
        if !seen_fx_ids.insert(fx.id) {
            return Err(format!(
                "Duplicate effect id {} in {stack_label} ('{}')",
                fx.id, fx.name
            ));
        }
        if !fx.opacity.is_finite() {
            return Err(format!(
                "Effect '{}' (id {}) in {stack_label} has non-finite opacity",
                fx.name, fx.id
            ));
        }
        for (k, &v) in &fx.params {
            if !v.is_finite() {
                return Err(format!(
                    "Effect '{}' (id {}) in {stack_label} has non-finite parameter '{}'",
                    fx.name, fx.id, k
                ));
            }
        }
        for (si, st) in fx.gradient.iter().enumerate() {
            if !st.position.is_finite() {
                return Err(format!(
                    "Effect '{}' (id {}) gradient stop #{si} has non-finite position",
                    fx.name, fx.id
                ));
            }
        }
        if fx.kind == EffectKind::Unknown {
            let raw_k = fx.unknown_kind.as_deref().unwrap_or("Unknown");
            warns.push(format!(
                "Preserved unsupported effect '{}' (kind '{}') as disabled placeholder",
                fx.name, raw_k
            ));
        }
        if fx.kind == EffectKind::AdvancedGlitch {
            if let Some(ref grp) = fx.glitch_group {
                let rep = crate::glitch::validate_glitch_group(grp);
                warns.extend(rep.warnings);
                if !rep.ok {
                    return Err(format!(
                        "Effect '{}' (id {}) in {stack_label} has invalid glitch_group: {}",
                        fx.name,
                        fx.id,
                        rep.errors.join("; ")
                    ));
                }
            }
        }
    }
    Ok(())
}

fn validate_composition_doc(
    doc: &ImageDocument,
    comp_map: &HashMap<String, &ImageDocument>,
    has_comp_ref: &dyn Fn(&str) -> bool,
    warns: &mut Vec<String>,
) -> Result<(), String> {
    let comp_label = if doc.comp_id.is_empty() {
        doc.name.as_str()
    } else {
        doc.comp_id.as_str()
    };
    if let Some(ref timing) = doc.timing {
        if timing.fps_num == 0 || timing.fps_den == 0 || timing.duration_frames == 0 {
            return Err(format!(
                "Composition '{}' has invalid non-positive timing ({}/{}, {} frames)",
                comp_label, timing.fps_num, timing.fps_den, timing.duration_frames
            ));
        }
    }

    let mut seen_layer_ids: HashSet<u64> = HashSet::new();
    let mut flat_layers: HashMap<u64, &ImageLayer> = HashMap::new();

    #[allow(clippy::too_many_arguments)]
    fn walk_layers<'a>(
        layers: &'a [ImageLayer],
        comp_label: &str,
        seen: &mut HashSet<u64>,
        flat: &mut HashMap<u64, &'a ImageLayer>,
        has_comp_ref: &dyn Fn(&str) -> bool,
        warns: &mut Vec<String>,
    ) -> Result<(), String> {
        for l in layers {
            if l.id == 0 {
                return Err(format!(
                    "Layer '{}' in composition '{}' has invalid id 0",
                    l.name, comp_label
                ));
            }
            if !seen.insert(l.id) {
                return Err(format!(
                    "Duplicate layer id {} ('{}') in composition '{}'",
                    l.id, l.name, comp_label
                ));
            }
            flat.insert(l.id, l);
            if !l.opacity.is_finite() {
                return Err(format!(
                    "Layer '{}' (id {}) in composition '{}' has non-finite opacity",
                    l.name, l.id, comp_label
                ));
            }
            let t = &l.transform;
            if !t.pos_x.is_finite()
                || !t.pos_y.is_finite()
                || !t.scale_x.is_finite()
                || !t.scale_y.is_finite()
                || !t.rotation_deg.is_finite()
                || !t.anchor_x.is_finite()
                || !t.anchor_y.is_finite()
                || t.scale_x <= 0.0
                || t.scale_y <= 0.0
            {
                return Err(format!(
                    "Layer '{}' (id {}) in composition '{}' has invalid transform",
                    l.name, l.id, comp_label
                ));
            }
            validate_effect_stack(
                &l.effects,
                &format!("composition '{comp_label}' layer {}", l.id),
                warns,
            )?;
            match &l.content {
                ImageLayerContent::Composition { comp_id } => {
                    if comp_id.trim().is_empty() || !has_comp_ref(comp_id) {
                        return Err(format!(
                            "Layer '{}' (id {}) in composition '{}' references missing or empty composition '{}'",
                            l.name, l.id, comp_label, comp_id
                        ));
                    }
                }
                ImageLayerContent::Group { children } => {
                    walk_layers(children, comp_label, seen, flat, has_comp_ref, warns)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    walk_layers(
        &doc.layers,
        comp_label,
        &mut seen_layer_ids,
        &mut flat_layers,
        has_comp_ref,
        warns,
    )?;
    validate_effect_stack(
        &doc.master_fx,
        &format!("composition '{comp_label}' master_fx"),
        warns,
    )?;

    // Validate parent, track-matte, and nested-comp cycles via compositor + cross-edge cycle check
    doc.validate_graph(comp_map)?;

    for (&lid, layer) in &flat_layers {
        if let Some(pid) = layer.parent_id {
            if pid == 0 || !flat_layers.contains_key(&pid) {
                return Err(format!(
                    "Layer {} in composition '{}' has dangling parent_id {}",
                    lid, comp_label, pid
                ));
            }
            if pid == lid {
                return Err(format!(
                    "Self-parent cycle on layer {} in composition '{}'",
                    lid, comp_label
                ));
            }
        }
        if let Some(ref tm) = layer.track_matte {
            if tm.source_layer_id != 0 {
                if tm.source_layer_id == lid {
                    return Err(format!(
                        "Self track-matte cycle on layer {} in composition '{}'",
                        lid, comp_label
                    ));
                }
                if !flat_layers.contains_key(&tm.source_layer_id) {
                    return Err(format!(
                        "Layer {} in composition '{}' references missing matte layer {}",
                        lid, comp_label, tm.source_layer_id
                    ));
                }
            }
        }

        // Combined parent + matte dependency traversal to reject cross-coupled parent/matte cycles
        let mut stack = vec![lid];
        let mut visited = HashSet::new();
        visited.insert(lid);
        while let Some(cur) = stack.pop() {
            if let Some(cl) = flat_layers.get(&cur) {
                let deps = [
                    cl.parent_id,
                    cl.track_matte
                        .as_ref()
                        .map(|m| m.source_layer_id)
                        .filter(|&id| id != 0),
                ];
                for dep in deps.into_iter().flatten() {
                    if dep == lid {
                        return Err(format!(
                            "Parent/matte dependency cycle detected involving layer {} in composition '{}'",
                            lid, comp_label
                        ));
                    }
                    if visited.insert(dep) {
                        stack.push(dep);
                    }
                }
            }
        }
    }

    Ok(())
}

/// Comprehensive structural graph validator for `NleProject` (`ENG-04` / `ENG-T16`).
/// Callable both from `.dith` file load/save (`validate_dith_project`) and live FFI ingress (`ds_set_nle_json`).
pub fn validate_nle_graph(
    nle: &NleProject,
    active_comp_view: Option<&str>,
) -> Result<Vec<String>, String> {
    if nle.width == 0 || nle.height == 0 || nle.width > 65_536 || nle.height > 65_536 {
        return Err(format!(
            "Invalid project dimensions {}x{} (must be positive and <= 65536)",
            nle.width, nle.height
        ));
    }
    if !nle.fps.is_finite() || nle.fps <= 0.0 {
        return Err(format!("Invalid project fps '{}' (must be finite and > 0)", nle.fps));
    }
    if !nle.fps_rational.trim().is_empty()
        && crate::timecode::Rate::parse_rational(&nle.fps_rational).is_none()
    {
        return Err(format!(
            "Invalid project fps_rational '{}' (expected positive num/den)",
            nle.fps_rational
        ));
    }

    let mut warns = Vec::new();

    // 1. Composition registry & duplicate comp_id check
    let mut comp_map: HashMap<String, &ImageDocument> = HashMap::new();
    for c in &nle.compositions {
        if c.comp_id.trim().is_empty() {
            return Err("Composition has empty comp_id".into());
        }
        if comp_map.contains_key(&c.comp_id) {
            return Err(format!("Duplicate composition id '{}'", c.comp_id));
        }
        comp_map.insert(c.comp_id.clone(), c);
    }

    let has_comp_ref = |cid: &str| -> bool {
        comp_map.contains_key(cid)
            || nle
                .image_doc
                .as_ref()
                .map(|d| !d.comp_id.trim().is_empty() && d.comp_id == cid)
                .unwrap_or(false)
    };

    if let Some(ref cid) = nle.active_comp_id {
        if !cid.is_empty() && !has_comp_ref(cid) {
            return Err(format!(
                "Invalid project reference: nle.active_comp_id '{}' does not exist in compositions",
                cid
            ));
        }
    }
    if let Some(cid) = active_comp_view {
        if !cid.is_empty() && !has_comp_ref(cid) {
            return Err(format!(
                "Invalid project reference: view_state.active_composition '{}' does not exist in compositions",
                cid
            ));
        }
    }

    // 2. Validate image_doc & all shared compositions (layer IDs, effect IDs, parent/matte/comp cycles)
    if let Some(ref doc) = nle.image_doc {
        validate_composition_doc(doc, &comp_map, &has_comp_ref, &mut warns)?;
    }
    for c in &nle.compositions {
        // Avoid duplicating unknown-effect warnings when `image_doc` mirrors the active composition
        let mut comp_warns = Vec::new();
        validate_composition_doc(c, &comp_map, &has_comp_ref, &mut comp_warns)?;
        let mirrors_image_doc = nle
            .image_doc
            .as_ref()
            .map(|d| d.comp_id == c.comp_id)
            .unwrap_or(false);
        if !mirrors_image_doc {
            warns.extend(comp_warns);
        }
    }

    // 3. Validate Project Bin assets
    let mut seen_asset_ids = HashSet::new();
    for a in &nle.assets {
        if a.id == 0 || !seen_asset_ids.insert(a.id) {
            return Err(format!("Invalid or duplicate asset id {} ('{}')", a.id, a.name));
        }
        if !a.fps.is_finite() || a.fps < 0.0 {
            return Err(format!("Asset '{}' (id {}) has invalid fps {}", a.name, a.id, a.fps));
        }
    }

    // 4. Validate video tracks, clips, composition references, sync groups, and effect stacks
    let mut seen_video_track_ids = HashSet::new();
    let mut seen_video_clip_ids = HashSet::new();
    for tr in &nle.tracks {
        if tr.id == 0 || !seen_video_track_ids.insert(tr.id) {
            return Err(format!("Invalid or duplicate video track id {}", tr.id));
        }
        if !tr.opacity.is_finite() {
            return Err(format!("Video track '{}' (id {}) has non-finite opacity", tr.name, tr.id));
        }
        validate_effect_stack(&tr.effects, &format!("video track {}", tr.id), &mut warns)?;

        for cl in &tr.clips {
            if cl.id == 0 || !seen_video_clip_ids.insert(cl.id) {
                return Err(format!(
                    "Invalid or duplicate video clip id {} ('{}')",
                    cl.id, cl.name
                ));
            }
            if !cl.speed.is_finite() || cl.speed <= 0.0 {
                return Err(format!(
                    "Clip '{}' (id {}) has non-finite or non-positive speed {}",
                    cl.name, cl.id, cl.speed
                ));
            }
            if !cl.source_fps.is_finite() || cl.source_fps <= 0.0 {
                return Err(format!(
                    "Clip '{}' (id {}) has non-finite or non-positive source_fps {}",
                    cl.name, cl.id, cl.source_fps
                ));
            }
            if !cl.opacity.is_finite() {
                return Err(format!(
                    "Clip '{}' (id {}) has non-finite opacity",
                    cl.name, cl.id
                ));
            }
            if cl.out_frame <= cl.in_frame {
                return Err(format!(
                    "Clip '{}' (id {}) has empty or inverted frame range ({}..{})",
                    cl.name, cl.id, cl.in_frame, cl.out_frame
                ));
            }
            if cl.sync_group == Some(0) {
                return Err(format!(
                    "Clip '{}' (id {}) has corrupt zero sync_group",
                    cl.name, cl.id
                ));
            }
            if cl.clip_kind == ClipKind::Composition {
                let Some(ref cid) = cl.source_comp_id else {
                    return Err(format!(
                        "Composition clip '{}' (id {}) is missing source_comp_id",
                        cl.name, cl.id
                    ));
                };
                if cid.trim().is_empty() || !has_comp_ref(cid) {
                    return Err(format!(
                        "Composition clip '{}' (id {}) references empty or missing composition '{}'",
                        cl.name, cl.id, cid
                    ));
                }
            } else if let Some(ref cid) = cl.source_comp_id {
                if cid.trim().is_empty() || !has_comp_ref(cid) {
                    return Err(format!(
                        "Media clip '{}' (id {}) references empty or missing composition '{}'",
                        cl.name, cl.id, cid
                    ));
                }
            }
            validate_effect_stack(&cl.effects, &format!("video clip {}", cl.id), &mut warns)?;
        }
    }

    // 5. Validate audio tracks, audio clips, and sync_group integrity
    let mut seen_audio_track_ids = HashSet::new();
    let mut seen_audio_clip_ids = HashSet::new();
    for atr in &nle.audio_tracks {
        if atr.id == 0 || !seen_audio_track_ids.insert(atr.id) {
            return Err(format!("Invalid or duplicate audio track id {}", atr.id));
        }
        if !atr.gain_db.is_finite() || !atr.pan.is_finite() {
            return Err(format!(
                "Audio track '{}' (id {}) has non-finite gain/pan",
                atr.name, atr.id
            ));
        }
        for ac in &atr.clips {
            if ac.id == 0 || !seen_audio_clip_ids.insert(ac.id) {
                return Err(format!(
                    "Invalid or duplicate audio clip id {} ('{}')",
                    ac.id, ac.name
                ));
            }
            if !ac.speed.is_finite() || ac.speed <= 0.0 {
                return Err(format!(
                    "Audio clip '{}' (id {}) has non-finite or non-positive speed {}",
                    ac.name, ac.id, ac.speed
                ));
            }
            if !ac.source_fps.is_finite() || ac.source_fps <= 0.0 {
                return Err(format!(
                    "Audio clip '{}' (id {}) has non-finite or non-positive source_fps {}",
                    ac.name, ac.id, ac.source_fps
                ));
            }
            if !ac.gain_db.is_finite() {
                return Err(format!(
                    "Audio clip '{}' (id {}) has non-finite gain_db",
                    ac.name, ac.id
                ));
            }
            if ac.out_frame <= ac.in_frame {
                return Err(format!(
                    "Audio clip '{}' (id {}) has empty or inverted frame range ({}..{})",
                    ac.name, ac.id, ac.in_frame, ac.out_frame
                ));
            }
            if ac.sync_group == Some(0) {
                return Err(format!(
                    "Audio clip '{}' (id {}) has corrupt zero sync_group",
                    ac.name, ac.id
                ));
            }
        }
    }

    // 6. Validate top-level effect stacks & procedural drivers
    validate_effect_stack(&nle.effect_layers, "video master effect_layers", &mut warns)?;
    validate_effect_stack(&nle.image_effect_layers, "image_effect_layers", &mut warns)?;
    for drv in &nle.procedural_drivers {
        if !drv.clamp_min.is_finite() || !drv.clamp_max.is_finite() || drv.clamp_min > drv.clamp_max {
            return Err(format!(
                "Procedural driver '{}' has invalid clamp bounds ({}..{})",
                drv.name, drv.clamp_min, drv.clamp_max
            ));
        }
        if !drv.depth.is_finite() || !drv.offset.is_finite() {
            return Err(format!("Procedural driver '{}' has non-finite parameters", drv.name));
        }
    }

    Ok(warns)
}

/// Validate structural integrity of a `.dith` project before saving or swapping active session.
pub fn validate_dith_project(proj: &DithProjectFile) -> Result<Vec<String>, String> {
    if proj.schema_version > DITH_SCHEMA_VERSION {
        return Err(format!(
            "Project schema_version {} is newer than supported version {} — please upgrade Ditherall",
            proj.schema_version, DITH_SCHEMA_VERSION
        ));
    }
    if proj.project_id.contains('/') || proj.project_id.contains('\\') || proj.project_id.contains("..") {
        return Err(format!("Invalid project_id '{}': path separators not allowed", proj.project_id));
    }
    validate_nle_graph(&proj.nle, proj.view_state.active_composition.as_deref())
}

/// Save a `.dith` v3 project atomically after validation and staged on-disk deserialize verification.
pub fn save_dith_atomic(dest: &Path, proj: &DithProjectFile) -> Result<SaveReceipt, String> {
    let mut canon = proj.clone();
    canon.format = DITH_FORMAT_ID.into();
    canon.schema_version = DITH_SCHEMA_VERSION;
    if canon.project_id.is_empty() {
        canon.project_id = generate_project_id();
    }
    if canon.nle.project_id.is_empty() {
        canon.nle.project_id = canon.project_id.clone();
    }
    validate_dith_project(&canon)?;
    let bytes = serde_json::to_vec_pretty(&canon)
        .map_err(|e| format!("serialize .dith project: {e}"))?;

    // Write staged `.tmp` in same target directory, fsync, read back & deserialize-verify BEFORE rename!
    let hash = atomic_write_verified_with(dest, &bytes, |staged_bytes| {
        let reparsed: DithProjectFile = serde_json::from_slice(staged_bytes)
            .map_err(|e| format!("verify staged .dith manifest deserialize: {e}"))?;
        validate_dith_project(&reparsed)?;
        Ok(())
    })?;

    Ok(SaveReceipt {
        path: dest.display().to_string(),
        revision: canon.revision,
        bytes: bytes.len(),
        sha256_hint: hash,
    })
}

fn resolve_media_path(raw: &str, base_dir: &Path) -> Option<PathBuf> {
    if raw.is_empty() || raw.starts_with('<') {
        return None;
    }
    let p = Path::new(raw);
    if !p.is_absolute() {
        let rel = base_dir.join(p);
        if rel.exists() {
            return Some(rel);
        }
    }
    if p.exists() {
        return Some(p.to_path_buf());
    }
    None
}

fn resolve_layer_media(
    layers: &mut [ImageLayer],
    base_dir: &Path,
    missing: &mut Vec<MissingMediaItem>,
) {
    for l in layers {
        match &mut l.content {
            ImageLayerContent::Media { path } | ImageLayerContent::Asset { path, .. } => {
                if !path.is_empty() && !path.starts_with('<') {
                    if let Some(resolved) = resolve_media_path(path, base_dir) {
                        *path = resolved.display().to_string();
                    } else {
                        missing.push(MissingMediaItem {
                            kind: "image_layer".into(),
                            owner_id: l.id.to_string(),
                            name: l.name.clone(),
                            last_path: path.clone(),
                        });
                    }
                }
            }
            ImageLayerContent::Group { children } => {
                resolve_layer_media(children, base_dir, missing);
            }
            _ => {}
        }
    }
}

/// Resolve project-relative & absolute media references cleanly; mark missing media offline
/// without ever substituting the studio demo test chart!
pub fn resolve_project_media(proj: &mut DithProjectFile, project_dir: &Path) -> Vec<MissingMediaItem> {
    let mut missing = Vec::new();
    if !proj.image_source_path.is_empty() && !proj.image_source_path.starts_with('<') {
        if let Some(res) = resolve_media_path(&proj.image_source_path, project_dir) {
            proj.image_source_path = res.display().to_string();
        } else {
            missing.push(MissingMediaItem {
                kind: "primary_image".into(),
                owner_id: "primary".into(),
                name: Path::new(&proj.image_source_path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Primary Image")
                    .into(),
                last_path: proj.image_source_path.clone(),
            });
        }
    }
    for a in &mut proj.nle.assets {
        if !a.path.is_empty() && !a.path.starts_with('<') {
            if let Some(res) = resolve_media_path(&a.path, project_dir) {
                a.path = res.display().to_string();
                a.offline = false;
            } else {
                a.offline = true;
                missing.push(MissingMediaItem {
                    kind: "asset".into(),
                    owner_id: a.id.to_string(),
                    name: a.name.clone(),
                    last_path: a.path.clone(),
                });
            }
        }
    }
    for tr in &mut proj.nle.tracks {
        for cl in &mut tr.clips {
            if cl.clip_kind == ClipKind::Media && !cl.path.is_empty() {
                if let Some(res) = resolve_media_path(&cl.path, project_dir) {
                    cl.path = res.display().to_string();
                    cl.offline = false;
                } else {
                    cl.offline = true;
                    missing.push(MissingMediaItem {
                        kind: "video_clip".into(),
                        owner_id: cl.id.to_string(),
                        name: cl.name.clone(),
                        last_path: cl.path.clone(),
                    });
                }
            }
        }
    }
    for atr in &mut proj.nle.audio_tracks {
        for ac in &mut atr.clips {
            if !ac.path.is_empty() {
                if let Some(res) = resolve_media_path(&ac.path, project_dir) {
                    ac.path = res.display().to_string();
                    ac.offline = false;
                } else {
                    ac.offline = true;
                    missing.push(MissingMediaItem {
                        kind: "audio_clip".into(),
                        owner_id: ac.id.to_string(),
                        name: ac.name.clone(),
                        last_path: ac.path.clone(),
                    });
                }
            }
        }
    }
    if let Some(ref mut doc) = proj.nle.image_doc {
        resolve_layer_media(&mut doc.layers, project_dir, &mut missing);
    }
    for comp in &mut proj.nle.compositions {
        resolve_layer_media(&mut comp.layers, project_dir, &mut missing);
    }
    missing
}

/// Staged load: sniff JSON content (`.dith` v3 OR legacy `.undither` v1/v2), validate, resolve media,
/// and return a completely validated `LoadedProject` BEFORE mutating live engine state.
pub fn load_project_staged(path: &Path) -> Result<LoadedProject, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("Cannot read project '{}': {e}", path.display()))?;
    if meta.len() > MAX_PROJECT_BYTES {
        return Err(format!(
            "Project file exceeds safety limit ({} > {} bytes)",
            meta.len(),
            MAX_PROJECT_BYTES
        ));
    }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("Failed reading '{}': {e}", path.display()))?;
    let project_dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    parse_project_str_staged(&raw, project_dir, path)
}

pub fn parse_project_str_staged(
    raw: &str,
    project_dir: &Path,
    source_path: &Path,
) -> Result<LoadedProject, String> {
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("Malformed project JSON: {e}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "Project root must be a JSON object".to_string())?;

    let mut warnings = Vec::new();
    let format_str = obj.get("format").and_then(|v| v.as_str()).unwrap_or("");
    let schema_ver = obj
        .get("schema_version")
        .and_then(|v| v.as_u64())
        .or_else(|| obj.get("version").and_then(|v| v.as_u64()))
        .unwrap_or(2) as u32;

    if format_str == DITH_FORMAT_ID && schema_ver > DITH_SCHEMA_VERSION {
        return Err(format!(
            "Unsupported future .dith schema_version {schema_ver} (this build supports up to {DITH_SCHEMA_VERSION})"
        ));
    }

    let (mut proj, migrated_from, src_fmt) = if format_str == DITH_FORMAT_ID && schema_ver >= 3 {
        // Pre-preserve any unknown future effect kind strings and unknown GlitchModuleKind entries as disabled placeholders (SAVE-05 / GLT-063)
        let mut val_mut = val;
        fn tag_unknown_glitch_group(v: &mut serde_json::Value) {
            let Some(gmap) = v.as_object_mut() else {
                return;
            };
            let Some(mods) = gmap.get_mut("modules").and_then(|m| m.as_array_mut()) else {
                return;
            };
            for mval in mods.iter_mut() {
                let Some(mmap) = mval.as_object_mut() else {
                    continue;
                };
                let Some(kind_str) = mmap.get("kind").and_then(|k| k.as_str()).map(|s| s.to_string()) else {
                    continue;
                };
                if crate::glitch::GlitchModuleKind::from_id(&kind_str) == crate::glitch::GlitchModuleKind::Unknown {
                    if !mmap.contains_key("unknown_raw_json") {
                        let raw_snapshot = serde_json::Value::Object(mmap.clone());
                        mmap.insert("unknown_raw_json".into(), raw_snapshot);
                    }
                    if !mmap.contains_key("unknown_kind_raw") && kind_str != "unknown" {
                        mmap.insert("unknown_kind_raw".into(), serde_json::Value::String(kind_str));
                    }
                    mmap.insert("enabled".into(), serde_json::Value::Bool(false));
                }
            }
        }
        fn tag_unknown_effects(v: &mut serde_json::Value) {
            match v {
                serde_json::Value::Object(map) => {
                    if let Some(kind_str) = map.get("kind").and_then(|k| k.as_str()).map(|s| s.to_string()) {
                        let is_fx_obj = map.contains_key("params") || map.contains_key("opacity") || map.contains_key("blend_mode");
                        if is_fx_obj
                            && serde_json::from_value::<EffectKind>(serde_json::Value::String(kind_str.clone()))
                                .map(|k| k == EffectKind::Unknown)
                                .unwrap_or(true)
                        {
                            map.insert("unknown_kind".into(), serde_json::Value::String(kind_str));
                            map.insert("enabled".into(), serde_json::Value::Bool(false));
                        }
                    }
                    for (k, child) in map.iter_mut() {
                        // Preserve opaque user metadata in `extra` untouched across save cycles
                        if k == "extra" || k == "unknown_raw_json" {
                            continue;
                        }
                        if k == "glitch_group" {
                            tag_unknown_glitch_group(child);
                            continue;
                        }
                        tag_unknown_effects(child);
                    }
                }
                serde_json::Value::Array(arr) => {
                    for child in arr.iter_mut() {
                        tag_unknown_effects(child);
                    }
                }
                _ => {}
            }
        }
        tag_unknown_effects(&mut val_mut);
        let p: DithProjectFile = serde_json::from_value(val_mut)
            .map_err(|e| format!("Invalid .dith v3 manifest: {e}"))?;
        (p, None, "dith_v3".to_string())
    } else if obj.contains_key("nle")
        || obj.contains_key("image_config")
        || obj.get("app").and_then(|v| v.as_str()) == Some("Ditherall")
        || obj.get("app").and_then(|v| v.as_str()) == Some("Undithered")
    {
        // Legacy `.undither` v1 / v2 migration: preserve BOTH image AND video state cleanly!
        let ws = obj
            .get("workspace_tab")
            .and_then(|v| v.as_str())
            .unwrap_or("image")
            .to_string();
        let img_src = obj
            .get("image_source_path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let img_cfg: RenderConfig = obj
            .get("image_config")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| format!("Legacy image_config parse error: {e}"))?
            .unwrap_or_default();
        let mut nle: NleProject = obj
            .get("nle")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| format!("Legacy nle parse error: {e}"))?
            .unwrap_or_default();
        let title = source_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Migrated Project")
            .to_string();
        if nle.project_id.is_empty() {
            nle.project_id = generate_project_id();
        }
        if nle.title.is_empty() {
            nle.title = title.clone();
        }
        if !img_src.is_empty() && !img_src.starts_with('<') && !nle.assets.iter().any(|a| a.path == img_src) {
            let aid = nle.alloc_id();
            let aname = Path::new(&img_src)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("Image")
                .to_string();
            nle.assets.push(AssetRecord {
                id: aid,
                name: aname,
                path: img_src.clone(),
                kind: "image".into(),
                width: 0,
                height: 0,
                fps: nle.fps,
                duration_frames: 150,
                has_audio: false,
                offline: false,
                ..AssetRecord::default()
            });
        }
        if nle.compositions.is_empty() {
            if let Some(ref doc) = nle.image_doc {
                let mut comp = doc.clone();
                if comp.comp_id.is_empty() {
                    comp.comp_id = "comp-main".into();
                }
                if comp.name.is_empty() {
                    comp.name = "Main Artwork".into();
                }
                nle.compositions.push(comp);
                nle.active_comp_id = Some("comp-main".into());
            }
        }
        // Sanitize duplicate IDs only during legacy v1/v2 migration (ENG-04: never mask corrupt v3 IDs!)
        let id_warns = crate::nle_edit::sanitize_project_unique_ids(&mut nle);
        warnings.extend(id_warns);

        let p = DithProjectFile {
            format: DITH_FORMAT_ID.into(),
            schema_version: DITH_SCHEMA_VERSION,
            created_with: env!("CARGO_PKG_VERSION").into(),
            project_id: nle.project_id.clone(),
            revision: "1".into(),
            title,
            workspace_tab: ws.clone(),
            image_source_path: img_src,
            image_config: img_cfg,
            nle,
            view_state: DithViewState {
                workspace: ws,
                active_composition: None,
                current_frame: 0,
            },
            extra: HashMap::new(),
        };
        warnings.push(format!(
            "Migrated legacy .undither v{schema_ver} project into .dith v{DITH_SCHEMA_VERSION} in memory"
        ));
        (p, Some(schema_ver), format!("undither_v{schema_ver}"))
    } else {
        return Err("Unrecognized file format: expected Ditherall .dith or legacy .undither project".into());
    };

    if proj.nle.image_stack_mode == ImageStackMode::LegacySinglePipeline
        && (!proj.nle.image_effect_layers.is_empty() || proj.nle.image_doc.is_some())
    {
        // Keep exact stored stack_mode for pixel parity!
    }

    let missing_media = resolve_project_media(&mut proj, project_dir);
    let val_warns = validate_dith_project(&proj)?;
    warnings.extend(val_warns);

    Ok(LoadedProject {
        project: proj,
        migrated_from_version: migrated_from,
        source_format: src_fmt,
        warnings,
        missing_media,
    })
}

/// Relink missing media in a project by mapping old_path -> new_path.
pub fn relink_project_media(proj: &mut DithProjectFile, mapping: &HashMap<String, String>) -> usize {
    let mut updated = 0usize;
    let try_remap = |p: &mut String, offline: Option<&mut bool>, cnt: &mut usize| {
        if let Some(new_p) = mapping.get(p.as_str()) {
            if Path::new(new_p).exists() {
                *p = new_p.clone();
                if let Some(off) = offline {
                    *off = false;
                }
                *cnt += 1;
            }
        }
    };
    try_remap(&mut proj.image_source_path, None, &mut updated);
    for a in &mut proj.nle.assets {
        try_remap(&mut a.path, Some(&mut a.offline), &mut updated);
    }
    for tr in &mut proj.nle.tracks {
        for cl in &mut tr.clips {
            try_remap(&mut cl.path, Some(&mut cl.offline), &mut updated);
        }
    }
    for atr in &mut proj.nle.audio_tracks {
        for ac in &mut atr.clips {
            try_remap(&mut ac.path, Some(&mut ac.offline), &mut updated);
        }
    }
    fn remap_layers(layers: &mut [ImageLayer], mapping: &HashMap<String, String>, cnt: &mut usize) {
        for l in layers {
            match &mut l.content {
                ImageLayerContent::Media { path } | ImageLayerContent::Asset { path, .. } => {
                    if let Some(new_p) = mapping.get(path.as_str()) {
                        if Path::new(new_p).exists() {
                            *path = new_p.clone();
                            *cnt += 1;
                        }
                    }
                }
                ImageLayerContent::Group { children } => remap_layers(children, mapping, cnt),
                _ => {}
            }
        }
    }
    if let Some(ref mut doc) = proj.nle.image_doc {
        remap_layers(&mut doc.layers, mapping, &mut updated);
    }
    for c in &mut proj.nle.compositions {
        remap_layers(&mut c.layers, mapping, &mut updated);
    }
    updated
}

/// Collect Project: copy all referenced media into `<dest_dir>/Assets/` with unique safe filenames,
/// rewrite relative locators in a NEW `.dith` manifest without mutating the source project!
pub fn collect_project_to_dir(
    proj: &DithProjectFile,
    dest_dir: &Path,
) -> Result<CollectReport, String> {
    let assets_dir = dest_dir.join("Assets");
    std::fs::create_dir_all(&assets_dir)
        .map_err(|e| format!("create Assets dir '{}': {e}", assets_dir.display()))?;

    let mut cloned = proj.clone();
    let mut copied_map: HashMap<String, String> = HashMap::new();
    let mut used_names: HashSet<String> = HashSet::new();
    let mut omitted_missing = Vec::new();
    let mut total_bytes = 0u64;

    let mut copy_one = |raw_path: &mut String| -> Result<(), String> {
        if raw_path.is_empty() || raw_path.starts_with('<') {
            return Ok(());
        }
        if let Some(rel) = copied_map.get(raw_path.as_str()) {
            *raw_path = rel.clone();
            return Ok(());
        }
        let src = Path::new(raw_path.as_str());
        if !src.exists() {
            omitted_missing.push(raw_path.clone());
            return Ok(());
        }
        let stem = src
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("asset")
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect::<String>();
        let ext = src
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let mut cand = format!("{stem}{ext}");
        let mut idx = 2u32;
        let src_canon = std::fs::canonicalize(src).ok();
        let mut dst = assets_dir.join(&cand);
        let mut same_file = false;
        loop {
            if let (Some(sc), Ok(dc)) = (&src_canon, std::fs::canonicalize(&dst)) {
                if *sc == dc {
                    same_file = true;
                    break;
                }
            }
            if !used_names.contains(&cand) && !dst.exists() {
                break;
            }
            cand = format!("{stem}_{idx}{ext}");
            dst = assets_dir.join(&cand);
            idx += 1;
        }
        used_names.insert(cand.clone());
        let n = if same_file {
            std::fs::metadata(src).map(|m| m.len()).unwrap_or(0)
        } else {
            std::fs::copy(src, &dst)
                .map_err(|e| format!("copy '{}' -> '{}': {e}", src.display(), dst.display()))?
        };
        total_bytes += n;
        let rel = format!("Assets/{cand}");
        copied_map.insert(raw_path.clone(), rel.clone());
        *raw_path = rel;
        Ok(())
    };

    copy_one(&mut cloned.image_source_path)?;
    for a in &mut cloned.nle.assets {
        copy_one(&mut a.path)?;
    }
    for tr in &mut cloned.nle.tracks {
        for cl in &mut tr.clips {
            if cl.clip_kind == ClipKind::Media {
                copy_one(&mut cl.path)?;
            }
        }
    }
    for atr in &mut cloned.nle.audio_tracks {
        for ac in &mut atr.clips {
            copy_one(&mut ac.path)?;
        }
    }
    fn collect_layers(
        layers: &mut [ImageLayer],
        f: &mut impl FnMut(&mut String) -> Result<(), String>,
    ) -> Result<(), String> {
        for l in layers {
            match &mut l.content {
                ImageLayerContent::Media { path } | ImageLayerContent::Asset { path, .. } => f(path)?,
                ImageLayerContent::Group { children } => collect_layers(children, f)?,
                _ => {}
            }
        }
        Ok(())
    }
    if let Some(ref mut doc) = cloned.nle.image_doc {
        collect_layers(&mut doc.layers, &mut copy_one)?;
    }
    for c in &mut cloned.nle.compositions {
        collect_layers(&mut c.layers, &mut copy_one)?;
    }

    let safe_title: String = cloned
        .title
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    let proj_name = if safe_title.is_empty() { "Project" } else { &safe_title };
    let dest_proj = dest_dir.join(format!("{proj_name}.dith"));
    save_dith_atomic(&dest_proj, &cloned)?;

    Ok(CollectReport {
        ok: true,
        dest_project_path: dest_proj.display().to_string(),
        copied_files: copied_map.len(),
        total_bytes,
        omitted_missing,
        warnings: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::AudioClip;
    use crate::compositor::TrackMatte;
    use crate::nle::VideoClip;

    #[test]
    fn validate_nle_graph_rejects_duplicate_ids_missing_comp_cycles_and_zero_clips() {
        let base = NleProject::default();
        assert!(validate_nle_graph(&base, None).is_ok());

        // 1. Duplicate video clip IDs across tracks
        let mut dup_clips = base.clone();
        dup_clips.add_video_track();
        dup_clips.tracks[0].clips.push(VideoClip { id: 42, in_frame: 0, out_frame: 10, ..VideoClip::default() });
        dup_clips.tracks[1].clips.push(VideoClip { id: 42, in_frame: 0, out_frame: 10, ..VideoClip::default() });
        assert!(validate_nle_graph(&dup_clips, None).is_err(), "Duplicate clip IDs across tracks must fail");

        // 2. Duplicate audio clip IDs
        let mut dup_audio = base.clone();
        dup_audio.audio_tracks[0].clips.push(AudioClip { id: 77, in_frame: 0, out_frame: 10, ..AudioClip::default() });
        dup_audio.audio_tracks[0].clips.push(AudioClip { id: 77, in_frame: 10, out_frame: 20, ..AudioClip::default() });
        assert!(validate_nle_graph(&dup_audio, None).is_err(), "Duplicate audio clip IDs must fail");

        // 3. Duplicate effect IDs within same stack
        let mut dup_fx = base.clone();
        dup_fx.effect_layers.push(EffectLayer::new(55, EffectKind::Blur));
        dup_fx.effect_layers.push(EffectLayer::new(55, EffectKind::Sharpen));
        assert!(validate_nle_graph(&dup_fx, None).is_err(), "Duplicate effect IDs in stack must fail");

        // 4. Composition clip with None / empty / missing source_comp_id
        for bad_ref in [None, Some(String::new()), Some("missing-comp".to_string())] {
            let mut bad_comp_clip = base.clone();
            bad_comp_clip.tracks[0].clips.push(VideoClip {
                id: 88,
                clip_kind: ClipKind::Composition,
                source_comp_id: bad_ref,
                in_frame: 0,
                out_frame: 30,
                ..VideoClip::default()
            });
            assert!(
                validate_nle_graph(&bad_comp_clip, None).is_err(),
                "Composition clip with invalid source_comp_id must be rejected"
            );
        }

        // 5. Self-parent cycle & matte cycle & duplicate layer IDs in ImageDocument
        let mut self_parent = base.clone();
        let mut doc = ImageDocument::default();
        doc.layers[0].id = 10;
        doc.layers[0].parent_id = Some(10);
        self_parent.image_doc = Some(doc);
        assert!(validate_nle_graph(&self_parent, None).is_err(), "Self-parent cycle must fail");

        let mut matte_cycle = base.clone();
        let mut doc_m = ImageDocument::default();
        doc_m.layers = vec![
            ImageLayer {
                id: 10,
                parent_id: Some(11),
                ..ImageLayer::default()
            },
            ImageLayer {
                id: 11,
                track_matte: Some(TrackMatte { source_layer_id: 10, ..TrackMatte::default() }),
                ..ImageLayer::default()
            },
        ];
        matte_cycle.image_doc = Some(doc_m);
        assert!(validate_nle_graph(&matte_cycle, None).is_err(), "Cross parent+matte cycle must fail");

        // 6. Zero-length clip (out_frame == in_frame) and non-positive speed/fps
        let mut zero_clip = base.clone();
        zero_clip.tracks[0].clips.push(VideoClip {
            id: 91,
            in_frame: 15,
            out_frame: 15,
            ..VideoClip::default()
        });
        assert!(validate_nle_graph(&zero_clip, None).is_err(), "Zero-length clip must fail");

        let mut bad_speed = base.clone();
        bad_speed.tracks[0].clips.push(VideoClip {
            id: 92,
            speed: 0.0,
            ..VideoClip::default()
        });
        assert!(validate_nle_graph(&bad_speed, None).is_err(), "Zero speed must fail");

        let mut zero_sg = base.clone();
        zero_sg.tracks[0].clips.push(VideoClip {
            id: 93,
            sync_group: Some(0),
            ..VideoClip::default()
        });
        assert!(validate_nle_graph(&zero_sg, None).is_err(), "Zero sync_group must fail");
    }

    #[test]
    fn save_dith_atomic_preserves_existing_file_on_validation_or_path_failure() {
        let dir = std::env::temp_dir().join(format!(
            "undithered_proj_io_unit_{}_{}",
            std::process::id(),
            TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let dest = dir.join("important.dith");
        let mut good = DithProjectFile::default();
        good.title = "Original Intact".into();
        save_dith_atomic(&dest, &good).unwrap();
        let orig_bytes = std::fs::read(&dest).unwrap();

        // Attempt to overwrite `dest` with an invalid graph -> existing `dest` MUST stay 100% untouched!
        let mut corrupt = good.clone();
        corrupt.nle.tracks[0].clips.push(VideoClip {
            id: 500,
            in_frame: 20,
            out_frame: 20, // invalid zero-length clip
            ..VideoClip::default()
        });
        assert!(save_dith_atomic(&dest, &corrupt).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), orig_bytes);

        // Ensure zero `.tmp` leftovers in target directory
        let tmp_leftovers = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .count();
        assert_eq!(tmp_leftovers, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
