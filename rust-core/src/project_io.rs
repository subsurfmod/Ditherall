//! Native `.dith` Project Format (Schema v3), Atomic Durability, Staged Load,
//! Legacy `.undither` v1/v2 Migration, Missing Media Relink & Collect Project (ST-06 / ST-25).

use crate::compositor::{ImageDocument, ImageLayer, ImageLayerContent, ImageStackMode};
use crate::config::RenderConfig;
use crate::nle::{AssetRecord, ClipKind, NleProject};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DITH_FORMAT_ID: &str = "undithered.project";
pub const DITH_SCHEMA_VERSION: u32 = 3;
pub const MAX_PROJECT_BYTES: u64 = 64 * 1024 * 1024;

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
    format!("proj-{pid:x}-{nanos:x}")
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

/// Atomic file write: exclusive sibling temp -> write_all -> fsync -> atomic rename -> parent dir sync.
/// Guarantees existing file at `dest` is NEVER truncated or partially overwritten on crash/error.
pub fn atomic_write_verified(dest: &Path, bytes: &[u8]) -> Result<String, String> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| format!("create parent dir '{}': {e}", parent.display()))?;

    let fname = dest
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("project.dith");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let tmp_path = parent.join(format!(".{fname}.tmp.{pid}.{nanos}"));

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
        // Verify temp file size & readability before atomic replacement
        let meta = std::fs::metadata(&tmp_path)
            .map_err(|e| format!("stat temp file: {e}"))?;
        if meta.len() as usize != bytes.len() {
            return Err(format!(
                "short write verification failed (expected {} bytes, got {})",
                bytes.len(),
                meta.len()
            ));
        }
        std::fs::rename(&tmp_path, dest)
            .map_err(|e| format!("atomic replace '{}': {e}", dest.display()))?;
        // Best-effort sync parent directory for power-loss durability
        if let Ok(dir_f) = std::fs::File::open(parent) {
            let _ = dir_f.sync_all();
        }
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(fnv1a_hex(bytes))
}

/// Validate structural integrity of a `.dith` project before saving or swapping active session.
pub fn validate_dith_project(proj: &DithProjectFile) -> Result<Vec<String>, String> {
    if proj.schema_version > DITH_SCHEMA_VERSION {
        return Err(format!(
            "Project schema_version {} is newer than supported version {} — please upgrade Undithered",
            proj.schema_version, DITH_SCHEMA_VERSION
        ));
    }
    let mut warns = Vec::new();
    // Validate image_doc & all shared compositions (parent cycles, matte cycles, nested comp cycles)
    let mut comp_map: HashMap<String, &ImageDocument> = HashMap::new();
    for c in &proj.nle.compositions {
        if c.comp_id.is_empty() {
            return Err("Composition has empty comp_id".into());
        }
        if comp_map.contains_key(&c.comp_id) {
            return Err(format!("Duplicate composition id '{}'", c.comp_id));
        }
        comp_map.insert(c.comp_id.clone(), c);
    }
    if let Some(ref doc) = proj.nle.image_doc {
        doc.validate_graph(&comp_map)?;
    }
    for c in &proj.nle.compositions {
        c.validate_graph(&comp_map)?;
    }
    // S04-013 / SAVE-04: Validate `active_comp_id` and `view_state.active_composition` references!
    let has_comp_ref = |cid: &str| -> bool {
        comp_map.contains_key(cid)
            || proj
                .nle
                .image_doc
                .as_ref()
                .map(|d| !d.comp_id.is_empty() && d.comp_id == cid)
                .unwrap_or(false)
    };
    if let Some(ref cid) = proj.nle.active_comp_id {
        if !cid.is_empty() && !has_comp_ref(cid) {
            return Err(format!(
                "Invalid project reference: nle.active_comp_id '{}' does not exist in compositions",
                cid
            ));
        }
    }
    if let Some(ref cid) = proj.view_state.active_composition {
        if !cid.is_empty() && !has_comp_ref(cid) {
            return Err(format!(
                "Invalid project reference: view_state.active_composition '{}' does not exist in compositions",
                cid
            ));
        }
    }
    // Validate video tracks & clips
    let mut seen_track_ids = HashSet::new();
    for tr in &proj.nle.tracks {
        if !seen_track_ids.insert(tr.id) {
            return Err(format!("Duplicate video track id {}", tr.id));
        }
        for cl in &tr.clips {
            if cl.out_frame < cl.in_frame {
                return Err(format!(
                    "Clip '{}' (id {}) has out_frame {} < in_frame {}",
                    cl.name, cl.id, cl.out_frame, cl.in_frame
                ));
            }
            if cl.clip_kind == ClipKind::Composition {
                if let Some(ref cid) = cl.source_comp_id {
                    if !cid.is_empty() && !has_comp_ref(cid) {
                        return Err(format!(
                            "Clip '{}' references missing composition '{}'",
                            cl.name, cid
                        ));
                    }
                }
            }
        }
    }
    // Check for preserved unknown/future effects (SAVE-05) and emit explicit diagnostics
    let check_fx_slice = |slice: &[crate::nle::EffectLayer], w: &mut Vec<String>| {
        for fx in slice {
            if fx.kind == crate::nle::EffectKind::Unknown {
                let raw_k = fx.unknown_kind.as_deref().unwrap_or("Unknown");
                w.push(format!(
                    "Preserved unsupported effect '{}' (kind '{}') as disabled placeholder",
                    fx.name, raw_k
                ));
            }
        }
    };
    check_fx_slice(&proj.nle.effect_layers, &mut warns);
    check_fx_slice(&proj.nle.image_effect_layers, &mut warns);
    if let Some(ref doc) = proj.nle.image_doc {
        check_fx_slice(&doc.master_fx, &mut warns);
        for l in &doc.layers {
            check_fx_slice(&l.effects, &mut warns);
        }
    }
    for c in &proj.nle.compositions {
        check_fx_slice(&c.master_fx, &mut warns);
        for l in &c.layers {
            check_fx_slice(&l.effects, &mut warns);
        }
    }
    for tr in &proj.nle.tracks {
        check_fx_slice(&tr.effects, &mut warns);
        for cl in &tr.clips {
            check_fx_slice(&cl.effects, &mut warns);
        }
    }
    Ok(warns)
}

/// Save a `.dith` v3 project atomically after validation and temp roundtrip verification.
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
    // Verify canonical JSON parses cleanly before touching disk
    let _: DithProjectFile = serde_json::from_slice(&bytes)
        .map_err(|e| format!("verify serialized .dith manifest: {e}"))?;
    let hash = atomic_write_verified(dest, &bytes)?;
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
        // Pre-preserve any unknown future effect kind strings as disabled placeholders (SAVE-05)
        let mut val_mut = val;
        fn tag_unknown_effects(v: &mut serde_json::Value) {
            match v {
                serde_json::Value::Object(map) => {
                    if let Some(kind_str) = map.get("kind").and_then(|k| k.as_str()).map(|s| s.to_string()) {
                        let is_fx_obj = map.contains_key("params") || map.contains_key("opacity") || map.contains_key("blend_mode");
                        if is_fx_obj && serde_json::from_value::<crate::nle::EffectKind>(serde_json::Value::String(kind_str.clone())).map(|k| k == crate::nle::EffectKind::Unknown).unwrap_or(true) {
                            map.insert("unknown_kind".into(), serde_json::Value::String(kind_str));
                            map.insert("enabled".into(), serde_json::Value::Bool(false));
                        }
                    }
                    for child in map.values_mut() {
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
    } else if obj.contains_key("nle") || obj.contains_key("image_config") || obj.get("app").and_then(|v| v.as_str()) == Some("Undithered") {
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
        // Populate shared AssetRecord for legacy primary image if not already registered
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
        // Populate shared composition from legacy image_doc if compositions empty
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
        warnings.push(format!("Migrated legacy .undither v{schema_ver} project into .dith v{DITH_SCHEMA_VERSION} in memory"));
        (p, Some(schema_ver), format!("undither_v{schema_ver}"))
    } else {
        return Err("Unrecognized file format: expected Undithered .dith or .undither project".into());
    };

    // Sanitize duplicate IDs if any legacy save had collisions
    let id_warns = crate::nle_edit::sanitize_project_unique_ids(&mut proj.nle);
    warnings.extend(id_warns);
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

/// Relink missing media in a project by mapping old_path -> new_path (or searching a directory by filename
/// ONLY when explicitly requested by user, confirming existence).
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
        while used_names.contains(&cand) {
            cand = format!("{stem}_{idx}{ext}");
            idx += 1;
        }
        used_names.insert(cand.clone());
        let dst = assets_dir.join(&cand);
        let n = std::fs::copy(src, &dst)
            .map_err(|e| format!("copy '{}' -> '{}': {e}", src.display(), dst.display()))?;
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
