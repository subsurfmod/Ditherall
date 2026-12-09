//! C ABI FFI layer for Love2D (LuaJIT `ffi.load("dither_core")`).
//! Unifies Image Mode & Shotcut-inspired Multi-Track Video NLE Mode + Layered Effects Stack.

use crate::animation::{
    builtin_motion_presets, eval_sandboxed_expression, normalize_channel_path_for_layer,
    property_wrap_period, resolve_recipe_for_layer, sample_layer_channel_curve_with,
    validate_and_normalize_channels_for_layer, validate_seamless_loop_ex, AnimationEvalContext,
    ExprEnv, LoopCertification, LoopValidationReport,
};
use crate::audio::{
    analyze_audio_timeline, decode_audio_pcm_48k, mix_audio_block, probe_audio_info,
    AudioAnalysisFrame, AudioBuffer, PROJECT_SAMPLE_RATE,
};
use crate::compositor::{
    render_image_document_ex, CompositionTiming, GeneratorKind, ImageDocument, ImageLayer,
    ImageLayerContent, ImageStackMode, ShapeKind,
};
use crate::config::{builtin_style_presets, Algorithm, QuantizeMethod, RenderConfig};
use crate::effects::{compute_histogram_64, generate_test_image};
use crate::export_queue::{builtin_export_profiles, ExportProfileId, ExportProfileSpec, ExportQueue};
use crate::krita::CustomThresholdPattern;
use crate::modulation::SpectralSettings;
use crate::nle::{
    apply_effect_layers_v2, apply_effect_layers_v2_driven, collect_stack_warnings,
    composite_nle_frame_full, EffectKind, EffectLayer, NleProject,
};
use crate::nle_edit::{
    delete_clip_lift, freeze_clip_at, insert_clip, lift_or_extract_range, move_clip, overwrite_clip,
    rate_stretch_clip, ripple_delete_clip, roll_edit, sanitize_project_unique_ids, set_clip_reverse,
    set_clip_speed, slide_clip, slip_clip, split_video_clip, trim_clip, unlink_clip, EditOutcome,
    UndoHistory,
};
use crate::palette::{builtin_palettes, extract_palette, format_gpl, parse_palette_file};
use crate::preferences::{
    load_preferences_from, save_preferences_atomic, xdg_config_dir, xdg_state_dir, AppPreferences,
};
use crate::preset_store::{
    default_user_preset_dir, delete_user_preset_from_dir, instantiate_preset_v2, load_all_presets,
    parse_preset_json, save_user_preset_to_dir, PresetRecord,
};
use crate::project_io::{
    collect_project_to_dir, generate_project_id, load_project_staged, relink_project_media,
    resolve_project_media, save_dith_atomic, validate_nle_graph, DithProjectFile, DithViewState,
    MissingMediaItem,
};
use crate::recovery::{
    dismiss_recovery_session, load_recent_projects, load_recovery_snapshot, record_recent_project,
    remove_recent_project, scan_recoverable_sessions, toggle_pin_recent_project, RecoverySession,
};
use crate::registry::{build_effect_schemas, EffectSchema, CATALOG_SCHEMA_VERSION};
use crate::render_core::RenderContext;
use crate::scopes::{render_scope_rgba, ScopeKind};
use crate::signal_fx::LayerHistoryStore;
use crate::timecode::{format_smpte_timecode, parse_smpte_timecode, Rate, RationalTime};
use crate::transitions::TransitionKind;
use crate::video::{
    decode_video_frame, probe_video, spawn_nle_video_render, spawn_video_render, PreviewStream,
    VideoExportOptions, VideoInfo, VideoRenderHandle,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Instant;

/// Bounded RAM preview frame cache for smooth high-resolution Video/Motion playback.
/// shortcut: 320 MiB cap (~38 1080p frames or ~150 960p frames) fits 7.1 GiB hosts safely;
/// make user-configurable in Preferences when targeting >16 GiB workstations.
const PREVIEW_CACHE_MAX_BYTES: usize = 320 * 1024 * 1024;

fn available_memory_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb = meminfo.lines().find_map(|line| {
            let rest = line.strip_prefix("MemAvailable:")?;
            rest.split_whitespace().next()?.parse::<u64>().ok()
        })?;
        return kb.checked_mul(1024);
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

pub struct PreviewFrameCache {
    pub sig: u64,
    pub entries: HashMap<u32, (Vec<u8>, u32, u32)>,
    pub order: std::collections::VecDeque<u32>,
    pub total_bytes: usize,
    pub max_bytes: usize,
}

impl Default for PreviewFrameCache {
    fn default() -> Self {
        Self {
            sig: 0,
            entries: HashMap::new(),
            order: std::collections::VecDeque::new(),
            total_bytes: 0,
            max_bytes: PREVIEW_CACHE_MAX_BYTES,
        }
    }
}

impl PreviewFrameCache {
    pub fn set_max_bytes(&mut self, max_bytes: usize) {
        self.max_bytes = max_bytes.max(32 * 1024 * 1024);
        while self.total_bytes > self.max_bytes {
            let Some(evict_f) = self.order.pop_front() else { break; };
            if let Some((old, _, _)) = self.entries.remove(&evict_f) {
                self.total_bytes = self.total_bytes.saturating_sub(old.len());
            }
        }
    }

    pub fn clear(&mut self, next_sig: u64) {
        self.sig = next_sig;
        self.entries.clear();
        self.order.clear();
        self.total_bytes = 0;
    }

    pub fn sync_sig(&mut self, sig: u64) {
        if self.sig != sig {
            self.clear(sig);
        }
    }

    pub fn insert(&mut self, sig: u64, frame: u32, rgba: Vec<u8>, w: u32, h: u32) {
        self.sync_sig(sig);
        let bytes = rgba.len();
        if bytes == 0 || bytes > self.max_bytes {
            return;
        }
        if let Some((old, _, _)) = self.entries.remove(&frame) {
            self.total_bytes = self.total_bytes.saturating_sub(old.len());
            self.order.retain(|&f| f != frame);
        }
        while self.total_bytes.saturating_add(bytes) > self.max_bytes {
            let Some(evict_f) = self.order.pop_front() else { break; };
            if let Some((old, _, _)) = self.entries.remove(&evict_f) {
                self.total_bytes = self.total_bytes.saturating_sub(old.len());
            }
        }
        self.total_bytes += bytes;
        self.entries.insert(frame, (rgba, w, h));
        self.order.push_back(frame);
    }

    pub fn can_fit_more(&self, est_bytes: usize) -> bool {
        est_bytes > 0 && self.total_bytes.saturating_add(est_bytes) <= self.max_bytes
    }

    pub fn merged_ranges(&self) -> Vec<[u32; 2]> {
        if self.entries.is_empty() {
            return Vec::new();
        }
        let mut keys: Vec<u32> = self.entries.keys().copied().collect();
        keys.sort_unstable();
        let mut out = Vec::new();
        let mut s = keys[0];
        let mut e = keys[0];
        for &k in &keys[1..] {
            if k <= e.saturating_add(1) {
                e = k;
            } else {
                out.push([s, e]);
                s = k;
                e = k;
            }
        }
        out.push([s, e]);
        out
    }
}

pub struct DitherEngine {
    pub workspace_mode: u32, // 0 = Image, 1 = Video (Multi-Track NLE)
    pub config: RenderConfig,
    pub nle: NleProject,
    pub src_rgba: Vec<u8>,
    pub src_f32_rgba: Option<Vec<f32>>,
    pub src_is_hdr: bool,
    pub src_bit_depth: u8,
    pub src_w: u32,
    pub src_h: u32,
    pub out_rgba: Vec<u8>,
    pub orig_matched_rgba: Vec<u8>,
    pub orig_w: u32,
    pub orig_h: u32,
    pub orig_rev: u64,
    pub orig_matched_key: (u64, u32, u32),
    pub interactive_drag: bool,
    pub last_render_proxy: bool,
    pub preview_src_cache: Option<(u64, u32, u32, Vec<u8>)>,
    pub out_w: u32,
    pub out_h: u32,
    pub last_render_ms: f32,
    pub last_error: String,
    pub source_path: String,
    pub is_video: bool,
    pub video_info: Option<VideoInfo>,
    pub preview_stream: Option<PreviewStream>,
    pub nle_video_cache: HashMap<String, VideoInfo>,
    pub nle_image_cache: HashMap<String, (Vec<u8>, u32, u32)>,
    pub nle_streams: HashMap<u64, PreviewStream>,
    pub nle_tracks_rev: u64,
    pub nle_state_rev: u64,
    pub rendered_state_rev: u64,
    pub rendered_frame: u32,
    pub cached_nle_raw: Option<(u32, u64, Vec<u8>, u32, u32)>,
    /// Lower-track composite prefix cache `(frame, eff_max_w, split_track, prefix_hash, rgba, w, h)`
    /// so editing Adjustment / overlay / Text layers on V2+ skips re-decoding & re-compositing lower tracks!
    pub cached_track_prefix: Option<(u32, u32, usize, u64, Vec<u8>, u32, u32)>,
    pub last_edited_track_idx: Option<usize>,
    pub primary_video_frame_key: Option<(String, u32)>,
    pub preview_cache: PreviewFrameCache,
    pub temporal_history: LayerHistoryStore,
    /// Actual frame index `temporal_history` was last stepped to (preserved across background cache swaps!).
    pub temporal_head_frame: u32,
    pub current_frame: u32,
    pub preview_max_width: u32,
    pub custom_pattern: Option<CustomThresholdPattern>,
    pub custom_pattern_path: String,
    pub render_job: Option<VideoRenderHandle>,
    // Studio v2 services
    pub undo_history: UndoHistory,
    pub export_queue: ExportQueue,
    pub audio_cache: HashMap<String, AudioBuffer>,
    pub audio_tracks_rev: u64,
    pub cached_audio_analysis: Option<(u64, Vec<AudioAnalysisFrame>)>,
    pub user_preset_dir: PathBuf,
    // Studio v3 services (Redesign: unified .dith, autosave/recovery, preferences, shared comps)
    pub project_path: String,
    pub saved_state_rev: u64,
    pub has_user_media: bool,
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub prefs: AppPreferences,
    pub recovery: RecoverySession,
    pub missing_media: Vec<MissingMediaItem>,
    // Studio Labs & Live I/O services (strictly opt-in / idle by default — A58)
    pub brush_layer: crate::authoring::NonDestructiveBrushLayer,
    pub brush_next_id: u64,
    pub graph_state: crate::graph::GraphExecState,
    pub scene_bank: crate::graph::SceneBank,
    pub cue_runner: crate::live_io::CueShowRunner,
    pub auto_recorder: crate::live_io::AutomationRecorder,
    pub live_capture: crate::live_io::LiveCaptureManager,
    pub last_capture_seq: u64,
    pub custom_diffusion_asset: Option<crate::authoring::CausalDiffusionAsset>,
    pub live_controllers: crate::live_io::LiveControllerHub,
    pub shared_monitor: Option<crate::live_io::SharedFramePublisher>,
    /// Automatic GitHub Releases updater (silent check + verified download/install)
    pub updater: crate::updater::AutoUpdater,
}

fn blank_canvas_rgba(w: u32, h: u32, color: [u8; 4]) -> Vec<u8> {
    let n = (w as usize) * (h as usize);
    let mut buf = Vec::with_capacity(n * 4);
    for _ in 0..n {
        buf.extend_from_slice(&color);
    }
    buf
}

impl DitherEngine {
    fn new() -> Self {
        let w = 960;
        let h = 640;
        // Cold start: neutral dark canvas with zero hidden demo sphere (Part I §4.1 HOME-01)!
        let blank_img = blank_canvas_rgba(w, h, [18, 20, 26, 255]);
        let config_dir = xdg_config_dir();
        let state_dir = xdg_state_dir();
        let (prefs, _pw) = load_preferences_from(&config_dir);
        crate::gpu::configure_gpu(&prefs.playback.render_backend, &prefs.playback.gpu_adapter);
        let mut export_queue = ExportQueue::default();
        export_queue.set_hardware_encoder(&prefs.export.hardware_encoder);
        let mut nle = NleProject::default();
        if nle.project_id.is_empty() {
            nle.project_id = crate::project_io::generate_project_id();
        }
        nle.image_stack_mode = ImageStackMode::ExplicitStack;
        let recovery = RecoverySession::new(&state_dir, &nle.project_id, &nle.title, "");
        let mut engine = Self {
            workspace_mode: 0,
            config: RenderConfig::default(),
            nle,
            src_rgba: blank_img,
            src_f32_rgba: None,
            src_is_hdr: false,
            src_bit_depth: 8,
            src_w: w,
            src_h: h,
            out_rgba: Vec::new(),
            orig_matched_rgba: Vec::new(),
            orig_w: w,
            orig_h: h,
            orig_rev: 0,
            orig_matched_key: (0, 0, 0),
            interactive_drag: false,
            last_render_proxy: false,
            preview_src_cache: None,
            out_w: w,
            out_h: h,
            last_render_ms: 0.0,
            last_error: String::new(),
            source_path: String::new(),
            is_video: false,
            video_info: None,
            preview_stream: None,
            nle_video_cache: HashMap::new(),
            nle_image_cache: HashMap::new(),
            nle_streams: HashMap::new(),
            nle_tracks_rev: 1,
            nle_state_rev: 1,
            rendered_state_rev: 0,
            rendered_frame: u32::MAX,
            cached_nle_raw: None,
            cached_track_prefix: None,
            last_edited_track_idx: None,
            primary_video_frame_key: None,
            preview_cache: PreviewFrameCache::default(),
            temporal_history: LayerHistoryStore::default(),
            temporal_head_frame: u32::MAX,
            current_frame: 0,
            preview_max_width: 960,
            custom_pattern: None,
            custom_pattern_path: String::new(),
            render_job: None,
            undo_history: UndoHistory::default(),
            export_queue,
            audio_cache: HashMap::new(),
            audio_tracks_rev: 1,
            cached_audio_analysis: None,
            user_preset_dir: default_user_preset_dir(),
            project_path: String::new(),
            saved_state_rev: 1,
            has_user_media: false,
            config_dir,
            updater: crate::updater::AutoUpdater::new(state_dir.clone()),
            state_dir,
            prefs,
            recovery,
            missing_media: Vec::new(),
            brush_layer: crate::authoring::NonDestructiveBrushLayer::new(),
            brush_next_id: 1,
            graph_state: crate::graph::GraphExecState::default(),
            scene_bank: crate::graph::SceneBank::default(),
            cue_runner: crate::live_io::CueShowRunner::new(Vec::new()),
            auto_recorder: crate::live_io::AutomationRecorder::new(),
            live_capture: crate::live_io::LiveCaptureManager::new(),
            last_capture_seq: 0,
            custom_diffusion_asset: None,
            live_controllers: crate::live_io::LiveControllerHub::new(),
            shared_monitor: None,
        };
        engine.apply_runtime_prefs();
        engine.render_now();
        engine
    }

    fn apply_runtime_prefs(&mut self) {
        crate::gpu::configure_gpu(&self.prefs.gpu.render_backend, &self.prefs.gpu.gpu_adapter);
        self.export_queue.set_hardware_encoder(&self.prefs.export.hardware_encoder);
        self.preview_cache
            .set_max_bytes((self.prefs.cache.ram_cache_mb as usize) * 1024 * 1024);
        self.undo_history.set_max_depth(self.prefs.general.undo_max_steps);
        crate::video::set_custom_tool_paths(&self.prefs.tools.ffmpeg_path, &self.prefs.tools.ffprobe_path);
        let max_audio_bytes = (self.prefs.audio.cache_max_mb as usize) * 1024 * 1024;
        let cur_audio_bytes: usize = self.audio_cache.values().map(|b| b.samples.len() * 4).sum();
        if cur_audio_bytes > max_audio_bytes {
            self.audio_cache.clear();
        }
    }

    /// Keep active `image_doc` synchronized into `nle.compositions` so Video `ClipKind::Composition`
    /// clips reflect live Image/Motion edits immediately (ST-09 / ASSET-02)!
    fn sync_active_comp_to_registry(&mut self) {
        if let Some(ref doc) = self.nle.image_doc {
            let cid = if doc.comp_id.is_empty() {
                self.nle
                    .active_comp_id
                    .clone()
                    .unwrap_or_else(|| "comp-main".into())
            } else {
                doc.comp_id.clone()
            };
            let mut copy = doc.clone();
            copy.comp_id = cid.clone();
            if let Some(slot) = self.nle.compositions.iter_mut().find(|c| c.comp_id == cid) {
                *slot = copy;
            } else {
                self.nle.compositions.push(copy);
            }
            self.nle.active_comp_id = Some(cid);
        }
    }

    /// FU-09: Mirror canonical `nle.compositions[cid]` back into `nle.image_doc` whenever `image_doc`
    /// views `cid`, preventing Video source-artwork edits from being overwritten by stale `image_doc`.
    fn sync_comp_to_active_doc(&mut self, comp_id: &str) {
        if let Some(comp) = self.nle.compositions.iter().find(|c| c.comp_id == comp_id).cloned() {
            let matches_active = self.nle.active_comp_id.as_deref() == Some(comp_id)
                || self.nle.image_doc.as_ref().map(|d| d.comp_id.as_str()) == Some(comp_id);
            if matches_active {
                self.nle.image_doc = Some(comp);
            }
        }
    }

    /// FU-09: Sync `compositions[active_comp_id]` -> `image_doc` (registry-canonical direction).
    fn sync_registry_to_active_comp(&mut self) {
        let active_cid = self
            .nle
            .active_comp_id
            .clone()
            .or_else(|| self.nle.image_doc.as_ref().map(|d| d.comp_id.clone()))
            .unwrap_or_default();
        if !active_cid.is_empty() {
            self.sync_comp_to_active_doc(&active_cid);
        }
    }

    /// FU-09: Bidirectional sync helper after any targeted mutation.
    fn sync_comp_bidirectional(&mut self, comp_id: Option<&str>) {
        if let Some(cid) = comp_id.filter(|s| !s.is_empty()) {
            self.sync_comp_to_active_doc(cid);
        } else {
            self.sync_active_comp_to_registry();
        }
    }

    /// When Image Editor displays a `PrimaryMedia`-backed composition linked to a Video/GIF timeline clip,
    /// decode that clip's current frame at native resolution into `self.src_rgba` so Image Editor edits
    /// the exact live video/GIF frame with full two-way FX parity.
    fn sync_primary_media_for_active_comp(
        &mut self,
        clip_id: Option<u64>,
        timeline_frame: Option<u32>,
    ) {
        fn uses_primary(layers: &[ImageLayer]) -> bool {
            layers.iter().any(|l| match &l.content {
                ImageLayerContent::PrimaryMedia => true,
                ImageLayerContent::Group { children } => uses_primary(children),
                _ => false,
            })
        }
        let Some(ref doc) = self.nle.image_doc else { return; };
        if !uses_primary(&doc.layers) {
            return;
        }
        let cid = doc.comp_id.clone();
        let matched_clip = clip_id
            .filter(|&id| id > 0)
            .and_then(|id| {
                self.nle
                    .tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .find(|c| {
                        c.id == id
                            && !c.is_image
                            && !c.path.is_empty()
                            && c.source_comp_id.as_deref() == Some(cid.as_str())
                    })
                    .cloned()
            })
            .or_else(|| {
                self.nle
                    .tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .find(|c| {
                        !c.is_image
                            && !c.path.is_empty()
                            && c.source_comp_id.as_deref() == Some(cid.as_str())
                    })
                    .cloned()
            });
        let Some(cl) = matched_clip else { return; };
        let tf = timeline_frame.unwrap_or(self.current_frame);
        let proj_rate = self.nle.project_rate();
        let proj_fps = proj_rate.to_f64().max(1.0);
        let clip_dur = cl.timeline_duration_at(proj_rate).max(1);
        let rel_f = tf.saturating_sub(cl.timeline_start).min(clip_dur.saturating_sub(1));
        let src_f = if let Some(ff) = cl.freeze_frame {
            ff
        } else {
            let rate_ratio = if cl.source_fps.is_finite() && cl.source_fps > 0.1 {
                cl.source_fps / proj_fps
            } else {
                1.0
            };
            let scaled = ((rel_f as f64) * (cl.speed.clamp(0.1, 16.0) as f64) * rate_ratio).round() as u32;
            let raw_f = if cl.reverse {
                cl.out_frame.saturating_sub(1).saturating_sub(scaled)
            } else {
                cl.in_frame.saturating_add(scaled)
            };
            raw_f.clamp(cl.in_frame, cl.out_frame.saturating_sub(1).max(cl.in_frame))
        };

        if self.primary_video_frame_key.as_ref() == Some(&(cl.path.clone(), src_f))
            && !self.src_rgba.is_empty()
        {
            return;
        }
        let info_opt = if let Some(cached) = self.nle_video_cache.get(&cl.path) {
            Some(cached.clone())
        } else if let Ok(probed) = probe_video(&cl.path) {
            self.nle_video_cache.insert(cl.path.clone(), probed.clone());
            Some(probed)
        } else {
            None
        };
        if let Some(info) = info_opt {
            if let Ok((rgba, w, h)) = decode_video_frame(&info, src_f, 0) {
                self.clear_high_bitdepth_source();
                self.src_rgba = rgba;
                self.src_w = w;
                self.src_h = h;
                self.source_path = cl.path.clone();
                self.preview_src_cache = None;
                self.orig_matched_key = (0, 0, 0);
                self.primary_video_frame_key = Some((cl.path, src_f));
            }
        }
    }

    fn clear_high_bitdepth_source(&mut self) {
        self.src_f32_rgba = None;
        self.src_is_hdr = false;
        self.src_bit_depth = 8;
    }

    fn build_dith_manifest(&mut self, workspace_tab: &str) -> DithProjectFile {
        self.sync_active_comp_to_registry();
        DithProjectFile {
            format: crate::project_io::DITH_FORMAT_ID.into(),
            schema_version: crate::project_io::DITH_SCHEMA_VERSION,
            created_with: env!("CARGO_PKG_VERSION").into(),
            project_id: self.nle.project_id.clone(),
            revision: self.nle_state_rev.to_string(),
            title: self.nle.title.clone(),
            workspace_tab: workspace_tab.to_string(),
            image_source_path: self.source_path.clone(),
            image_config: self.config.clone(),
            nle: self.nle.clone(),
            view_state: DithViewState {
                workspace: workspace_tab.to_string(),
                active_composition: self.nle.active_comp_id.clone(),
                current_frame: self.current_frame,
            },
            extra: HashMap::new(),
        }
    }

    /// Evict decoded media caches cleanly when memory exceeds budget (protects 7.1 GiB hosts!).
    fn enforce_cache_budgets(&mut self) {
        const MAX_IMG_BYTES: usize = 128 * 1024 * 1024;
        const MAX_AUDIO_BYTES: usize = 64 * 1024 * 1024;
        let img_bytes: usize = self.nle_image_cache.values().map(|(b, _, _)| b.len()).sum();
        if img_bytes > MAX_IMG_BYTES {
            self.nle_image_cache.clear();
        }
        let aud_bytes: usize = self.audio_cache.values().map(|b| b.samples.len() * 4).sum();
        if aud_bytes > MAX_AUDIO_BYTES {
            self.audio_cache.clear();
        }
    }

    fn clear_session_media_caches(&mut self) {
        self.nle_image_cache.clear();
        self.nle_video_cache.clear();
        self.audio_cache.clear();
        self.nle_streams.clear();
        self.cached_nle_raw = None;
        self.cached_track_prefix = None;
        self.primary_video_frame_key = None;
        self.preview_cache.clear(0);
        self.cached_audio_analysis = None;
        self.temporal_history.clear();
    }

    fn active_comp_timing(&self) -> (u32, f64) {
        if let Some(ref doc) = self.nle.image_doc {
            if let Some(ref t) = doc.timing {
                return (t.duration_frames.max(1), t.fps());
            }
        }
        (self.nle.total_frames().max(1), self.nle.project_rate().to_f64())
    }

    fn quick_buf_fingerprint(buf: &[u8]) -> u64 {
        let len = buf.len();
        let mut h = (len as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        if len == 0 {
            return h;
        }
        let step = (len / 32).max(1);
        let mut i = 0usize;
        while i < len {
            let v = buf[i] as u64;
            h = h.rotate_left(7) ^ v.wrapping_mul(0xBF58_476D_1CE4_E5B9);
            i += step;
        }
        h ^ (buf[len - 1] as u64)
    }

    fn update_orig_matched_if_changed(&mut self, cw: u32, ch: u32) {
        let fp = Self::quick_buf_fingerprint(&self.src_rgba);
        let key = (fp, cw, ch);
        if self.orig_matched_key == key && self.orig_matched_rgba.len() == (cw as usize) * (ch as usize) * 4 {
            return;
        }
        self.orig_matched_rgba = if cw == self.src_w && ch == self.src_h {
            self.src_rgba.clone()
        } else {
            crate::compositor::transform_rgba_to_canvas(
                &self.src_rgba,
                self.src_w,
                self.src_h,
                cw,
                ch,
                &crate::compositor::Transform2D::default(),
            )
        };
        self.orig_w = cw;
        self.orig_h = ch;
        self.orig_matched_key = key;
        self.orig_rev = self.orig_rev.wrapping_add(1);
    }

    /// True if any enabled effect on the active workspace/document holds temporal frame history (`BUG-006`).
    fn has_active_temporal_fx(&self) -> bool {
        let is_stateful = |l: &crate::nle::EffectLayer| -> bool {
            crate::signal_fx::effect_layer_is_temporal(l, &self.config)
        };
        if self.workspace_mode == 1 {
            self.nle.effect_layers.iter().any(&is_stateful)
                || self.nle.tracks.iter().any(|t| {
                    t.effects.iter().any(&is_stateful)
                        || t.clips.iter().any(|c| c.effects.iter().any(&is_stateful))
                })
                || self.nle.compositions.iter().any(|c| {
                    c.master_fx.iter().any(&is_stateful)
                        || c.layers.iter().any(|l| l.effects.iter().any(&is_stateful))
                })
        } else if let Some(ref doc) = self.nle.image_doc {
            fn walk(layers: &[ImageLayer], pred: &dyn Fn(&crate::nle::EffectLayer) -> bool) -> bool {
                for l in layers {
                    if !l.visible { continue; }
                    if l.effects.iter().any(pred) { return true; }
                    if let ImageLayerContent::Group { children } = &l.content {
                        if walk(children, pred) { return true; }
                    }
                }
                false
            }
            doc.master_fx.iter().any(&is_stateful) || walk(&doc.layers, &is_stateful)
        } else {
            self.nle.image_effect_layers.iter().any(&is_stateful)
        }
    }

    fn preview_cache_sig(&self) -> u64 {
        let mut h: u64 = 0x9E37_79B9_7F4A_7C15;
        let mix = |acc: &mut u64, v: u64| {
            *acc ^= v.wrapping_add(0x9E37_79B9_7F4A_7C15).wrapping_add(*acc << 6).wrapping_add(*acc >> 2);
        };
        mix(&mut h, self.nle_state_rev);
        mix(&mut h, self.nle_tracks_rev);
        mix(&mut h, self.audio_tracks_rev);
        mix(&mut h, self.preview_max_width as u64);
        mix(&mut h, self.workspace_mode as u64);
        mix(&mut h, if self.interactive_drag { 1 } else { 0 });
        mix(&mut h, if self.custom_pattern.is_some() { 1 } else { 0 });
        for b in self.custom_pattern_path.bytes() {
            mix(&mut h, b as u64);
        }
        h.max(1)
    }

    /// Deterministically reconstruct temporal state on non-sequential / backward seeks (`BUG-006`, `A25`).
    /// Uses RAM preview cache hits first for locked-FPS playback, then periodic checkpoints.
    fn seek_with_temporal_reconstruction(&mut self, target_frame: u32) {
        self.seek_with_temporal_reconstruction_ex(target_frame, 16);
    }

    fn seek_with_temporal_reconstruction_ex(&mut self, target_frame: u32, max_preroll_frames: u32) {
        let sig = self.preview_cache_sig();
        self.preview_cache.sync_sig(sig);
        if let Some((buf, w, h)) = self.preview_cache.entries.get(&target_frame) {
            let t0 = Instant::now();
            self.current_frame = target_frame;
            self.out_rgba.resize(buf.len(), 0);
            self.out_rgba.copy_from_slice(buf);
            self.out_w = *w;
            self.out_h = *h;
            self.rendered_state_rev = self.nle_state_rev;
            self.rendered_frame = target_frame;
            self.last_render_ms = t0.elapsed().as_secs_f32() * 1000.0;
            return;
        }
        let has_temporal = self.has_active_temporal_fx();
        let is_seq_next = !self.temporal_history.layers.is_empty()
            && self.temporal_head_frame != u32::MAX
            && target_frame == self.temporal_head_frame.saturating_add(1);
        if has_temporal && !is_seq_next {
            if max_preroll_frames == 0 {
                // Background RAM cache: never run a blocking multi-frame preroll loop on the UI thread!
                if target_frame == 0 {
                    self.temporal_history.clear();
                    self.temporal_head_frame = u32::MAX;
                }
            } else {
                let mut restored_frame: Option<u32> = None;
                if !self.temporal_history.layers.is_empty() && self.out_w > 0 && self.out_h > 0 {
                    let mut all_ok = true;
                    let mut common_f: Option<u32> = None;
                    for st in self.temporal_history.layers.values_mut() {
                        if let Some(cf) = st.restore_nearest_checkpoint(target_frame, self.out_w, self.out_h) {
                            common_f = Some(common_f.map(|a| a.min(cf)).unwrap_or(cf));
                        } else {
                            all_ok = false;
                            break;
                        }
                    }
                    if all_ok {
                        restored_frame = common_f;
                    }
                }
                let start_f = if let Some(cf) = restored_frame {
                    cf.saturating_add(1)
                } else {
                    self.temporal_history.clear();
                    self.temporal_head_frame = u32::MAX;
                    target_frame.saturating_sub(max_preroll_frames)
                };
                // Configurable wall-clock budget so interactive seeks can NEVER stall the UI for seconds!
                let preroll_cap_ms = self.prefs.cache.temporal_preroll_ms.clamp(50, 2000) as u128;
                let preroll_t0 = Instant::now();
                let mut pf = start_f;
                while pf < target_frame {
                    if preroll_t0.elapsed().as_millis() >= preroll_cap_ms {
                        break;
                    }
                    self.current_frame = pf;
                    self.render_now();
                    pf += 1;
                }
            }
        }
        self.current_frame = target_frame;
        self.render_now();
        if has_temporal && target_frame % 15 == 0 {
            for st in self.temporal_history.layers.values_mut() {
                st.save_checkpoint(target_frame, 6);
            }
        }
    }

    fn render_now(&mut self) {
        let t0 = Instant::now();
        self.last_render_proxy = false;
        if self.workspace_mode == 1 {
            // Video Mode: composite multi-track NLE (Clip FX -> Transforms -> Transitions -> Track FX -> Adjustment Clips)
            // then run Master FX layers with Procedural/Audio Drivers!
            let proj_rate = self.nle.project_rate();
            let proj_fps = proj_rate.to_f64();
            let marker_times: Vec<f64> = self
                .nle
                .markers
                .iter()
                .map(|m| RationalTime::from_frames(m.frame as i64, proj_rate).to_seconds())
                .collect();

            // Lazily compute & cache timeline audio analysis when procedural OR channel audio drivers exist so preview matches export (QA-023 / A56!)
            let audio_frame_opt: Option<AudioAnalysisFrame> = if crate::signal_fx::nle_has_audio_drivers(&self.nle) {
                let need_compute = self
                    .cached_audio_analysis
                    .as_ref()
                    .map(|(rev, _)| *rev != self.audio_tracks_rev)
                    .unwrap_or(true);
                if need_compute {
                    let eff_audio = self.nle.effective_audio_tracks();
                    let has_audio_clips = eff_audio.iter().any(|t| !t.clips.is_empty());
                    let analysis = if has_audio_clips {
                        for tr in &eff_audio {
                            for cl in &tr.clips {
                                if !cl.path.is_empty() && !self.audio_cache.contains_key(&cl.path) {
                                    if let Ok(buf) = decode_audio_pcm_48k(&cl.path) {
                                        self.audio_cache.insert(cl.path.clone(), buf);
                                    }
                                }
                            }
                        }
                        let tf = self.nle.total_frames().max(1);
                        let total_samples = RationalTime::from_frames(tf as i64, proj_rate)
                            .to_audio_sample(PROJECT_SAMPLE_RATE, crate::timecode::RoundPolicy::Ceil)
                            .max(1) as usize;
                        let (mixed, _) = mix_audio_block(
                            &eff_audio,
                            proj_rate,
                            0,
                            total_samples,
                            PROJECT_SAMPLE_RATE,
                            &self.audio_cache,
                        );
                        analyze_audio_timeline(&mixed, PROJECT_SAMPLE_RATE, proj_rate, tf)
                    } else {
                        Vec::new()
                    };
                    self.cached_audio_analysis = Some((self.audio_tracks_rev, analysis));
                }
                self.cached_audio_analysis
                    .as_ref()
                    .and_then(|(_, v)| v.get(self.current_frame as usize).copied())
            } else {
                None
            };

            // Fast interactive drag proxy on high-res video (>960px), auto-refined to full-res on release!
            let eff_max_w = if self.interactive_drag
                && (self.preview_max_width == 0 || self.preview_max_width > 960)
                && self.nle.width > 960
            {
                self.last_render_proxy = true;
                960
            } else {
                self.preview_max_width
            };

            let has_temporal_tracks = self.nle.tracks.iter().any(|t| {
                t.effects.iter().any(|l| crate::signal_fx::effect_layer_is_temporal(l, &self.config))
                    || t.clips.iter().any(|c| c.has_temporal_fx(&self.config))
            });

            // Cache raw full composite across Master FX edits (ds_set_nle_json invalidates `cached_nle_raw`
            // whenever tracks or linked compositions change, so it's safe even with linked source_comp_id!)
            let can_use_full_raw_cache = !has_temporal_tracks && !self.interactive_drag;

            let (raw, cw, ch) = match self.cached_nle_raw {
                Some((cf, rev, ref buf, w, h))
                    if can_use_full_raw_cache && cf == self.current_frame && rev == self.nle_tracks_rev =>
                {
                    (buf.clone(), w, h)
                }
                _ => {
                    // Lower-track prefix cache: prefer splitting right below the track currently being edited
                    // (e.g., editing V3 Text skips BOTH V1 video AND V2 Adjustment Layer!), falling back to
                    // the first Adjustment Layer track or top overlay track.
                    let split_idx: Option<usize> = if !has_temporal_tracks && self.nle.tracks.len() >= 2 {
                        self.last_edited_track_idx
                            .filter(|&i| i >= 1 && i < self.nle.tracks.len())
                            .or_else(|| {
                                self.nle
                                    .tracks
                                    .iter()
                                    .enumerate()
                                    .skip(1)
                                    .find(|(_, t)| t.clips.iter().any(|c| c.clip_kind == crate::nle::ClipKind::Adjustment))
                                    .map(|(i, _)| i)
                            })
                            .or(Some(self.nle.tracks.len() - 1))
                    } else {
                        None
                    };

                    let prefix_hash: Option<u64> = split_idx.map(|si| {
                        let mut h: u64 = 0xcbf29ce484222325;
                        let mix_bytes = |acc: &mut u64, bytes: &[u8]| {
                            for &b in bytes {
                                *acc ^= b as u64;
                                *acc = acc.wrapping_mul(0x100000001b3);
                            }
                        };
                        mix_bytes(&mut h, &self.nle.width.to_le_bytes());
                        mix_bytes(&mut h, &self.nle.height.to_le_bytes());
                        mix_bytes(&mut h, &self.nle.fps.to_bits().to_le_bytes());
                        mix_bytes(&mut h, &self.nle.project_seed.to_le_bytes());
                        mix_bytes(&mut h, &eff_max_w.to_le_bytes());
                        if let Ok(tb) = serde_json::to_vec(&self.nle.tracks[..si]) {
                            mix_bytes(&mut h, &tb);
                        }
                        if !self.nle.procedural_drivers.is_empty() {
                            if let Ok(db) = serde_json::to_vec(&self.nle.procedural_drivers) {
                                mix_bytes(&mut h, &db);
                            }
                        }
                        for tr in &self.nle.tracks[..si] {
                            for cl in &tr.clips {
                                if let Some(ref cid) = cl.source_comp_id {
                                    if let Some(comp) = self
                                        .nle
                                        .compositions
                                        .iter()
                                        .find(|c| &c.comp_id == cid)
                                        .or_else(|| self.nle.image_doc.as_ref().filter(|d| &d.comp_id == cid))
                                    {
                                        if let Ok(cb) = serde_json::to_vec(comp) {
                                            mix_bytes(&mut h, &cb);
                                        }
                                    }
                                }
                            }
                        }
                        h
                    });

                    let (start_track, init_canvas, capture_at) = match (split_idx, prefix_hash, &self.cached_track_prefix) {
                        (Some(si), Some(ph), Some((cf, cmw, csi, cph, cbuf, _, _)))
                            if *cf == self.current_frame && *cmw == eff_max_w && *csi == si && *cph == ph =>
                        {
                            (si, Some(cbuf.clone()), None)
                        }
                        (Some(si), Some(_), _) => (0, None, Some(si)),
                        _ => (0, None, None),
                    };

                    let (buf, w, h, captured) = crate::nle::composite_nle_frame_with_prefix(
                        &self.nle,
                        self.current_frame,
                        eff_max_w,
                        &self.config,
                        self.custom_pattern.as_ref(),
                        &mut self.nle_video_cache,
                        &mut self.nle_image_cache,
                        &mut self.nle_streams,
                        Some(&mut self.temporal_history),
                        audio_frame_opt,
                        start_track,
                        init_canvas,
                        capture_at,
                    );
                    if let (Some(si), Some(ph), Some(pfx_buf)) = (split_idx, prefix_hash, captured) {
                        self.cached_track_prefix = Some((self.current_frame, eff_max_w, si, ph, pfx_buf, w, h));
                    }
                    if can_use_full_raw_cache {
                        self.cached_nle_raw = Some((self.current_frame, self.nle_tracks_rev, buf.clone(), w, h));
                    }
                    (buf, w, h)
                }
            };
            let work_in = self.nle.work_in.unwrap_or(0);
            let work_period = self.nle.work_out.and_then(|o| o.checked_sub(work_in)).filter(|&d| d > 0);
            let ctx = RenderContext::for_frame(self.current_frame, proj_fps, cw, ch).with_domains(
                self.current_frame as f64,
                None,
                None,
                None,
                work_in,
                work_period,
            );
            let final_rgba = if self.nle.effect_layers.is_empty() {
                if !self.interactive_drag {
                    self.orig_matched_rgba = raw.clone();
                }
                raw
            } else {
                let out = apply_effect_layers_v2_driven(
                    &raw,
                    cw,
                    ch,
                    &ctx,
                    true,
                    &self.config,
                    &self.nle.effect_layers,
                    self.custom_pattern.as_ref(),
                    Some(&mut self.temporal_history),
                    &self.nle.procedural_drivers,
                    self.nle.project_seed,
                    audio_frame_opt,
                    &marker_times,
                );
                self.orig_matched_rgba = raw;
                out
            };
            self.orig_w = cw;
            self.orig_h = ch;
            self.orig_matched_key = (0, 0, 0);
            self.orig_rev = self.orig_rev.wrapping_add(1);
            self.out_rgba = final_rgba;
            self.out_w = cw;
            self.out_h = ch;
            if !self.interactive_drag && self.nle.has_clips() && cw > 0 && ch > 0 {
                let sig = self.preview_cache_sig();
                self.preview_cache.insert(sig, self.current_frame, self.out_rgba.clone(), cw, ch);
            }
        } else if self.nle.image_doc_enabled && self.nle.image_doc.is_some() {
            // Non-destructive Multi-Layer Image & Motion Composition (ST-05/ST-09/ST-19, P14, QA-015/016!)
            let mut img_doc = self.nle.image_doc.as_ref().unwrap().clone();
            let comp_lookup: HashMap<String, &ImageDocument> = self
                .nle
                .compositions
                .iter()
                .map(|c| (c.comp_id.clone(), c))
                .collect();
            let (is_timed, comp_fps) = match img_doc.timing {
                Some(ref t) => (true, t.fps()),
                None => (false, self.nle.project_rate().to_f64()),
            };
            let full_cw = if img_doc.canvas_width > 0 { img_doc.canvas_width } else { self.src_w.max(1) };
            let full_ch = if img_doc.canvas_height > 0 { img_doc.canvas_height } else { self.src_h.max(1) };
            let work_in = self.nle.work_in.unwrap_or(0);
            let work_period = self.nle.work_out.and_then(|o| o.checked_sub(work_in)).filter(|&d| d > 0);

            // Fast interactive drag proxy on high-res images (> preview_max_width), auto-refined to full-res on release!
            let proxy_cap = self.preview_max_width.clamp(480, 1920);
            let use_proxy = self.interactive_drag && full_cw > proxy_cap && full_ch >= 64;
            let (final_rgba, cw, ch) = if use_proxy {
                let scale = proxy_cap as f32 / full_cw as f32;
                let pw = proxy_cap.max(2);
                let ph = ((full_ch as f32 * scale).round() as u32).max(2);
                img_doc.canvas_width = pw;
                img_doc.canvas_height = ph;
                // Cache downsampled primary RGBA once per loaded source image
                let src_fp = Self::quick_buf_fingerprint(&self.src_rgba);
                let need_rebuild = match self.preview_src_cache {
                    Some((cfp, cpw, cph, _)) => cfp != src_fp || cpw != pw || cph != ph,
                    None => true,
                };
                if need_rebuild {
                    let proxy_src = crate::compositor::transform_rgba_to_canvas(
                        &self.src_rgba,
                        self.src_w,
                        self.src_h,
                        pw,
                        ph,
                        &crate::compositor::Transform2D::default(),
                    );
                    self.preview_src_cache = Some((src_fp, pw, ph, proxy_src));
                }
                let proxy_slice = &self.preview_src_cache.as_ref().unwrap().3;
                let mut ctx = RenderContext::for_frame(self.current_frame, comp_fps, pw, ph).with_domains(
                    self.current_frame as f64,
                    Some(self.current_frame as f64),
                    Some(self.current_frame as f64),
                    Some(self.current_frame as f64),
                    work_in,
                    work_period,
                );
                ctx.preview_scale = scale;
                self.last_render_proxy = true;
                render_image_document_ex(
                    &img_doc,
                    proxy_slice,
                    pw,
                    ph,
                    &self.config,
                    &ctx,
                    is_timed,
                    false,
                    &comp_lookup,
                    self.custom_pattern.as_ref(),
                    &mut self.nle_image_cache,
                    if is_timed { Some(&mut self.temporal_history) } else { None },
                    0,
                )
            } else {
                let ctx = RenderContext::for_frame(self.current_frame, comp_fps, full_cw, full_ch).with_domains(
                    self.current_frame as f64,
                    Some(self.current_frame as f64),
                    Some(self.current_frame as f64),
                    Some(self.current_frame as f64),
                    work_in,
                    work_period,
                );
                let out = render_image_document_ex(
                    &img_doc,
                    &self.src_rgba,
                    self.src_w,
                    self.src_h,
                    &self.config,
                    &ctx,
                    is_timed,
                    false,
                    &comp_lookup,
                    self.custom_pattern.as_ref(),
                    &mut self.nle_image_cache,
                    if is_timed { Some(&mut self.temporal_history) } else { None },
                    0,
                );
                // QA-016: Update original compare buffer ONLY when source image or canvas size changed (avoids 33-96 MB clone per slider tick!)
                self.update_orig_matched_if_changed(out.1, out.2);
                out
            };
            self.out_rgba = final_rgba;
            self.out_w = cw;
            self.out_h = ch;
            if is_timed && !use_proxy && cw > 0 && ch > 0 {
                let sig = self.preview_cache_sig();
                self.preview_cache.insert(sig, self.current_frame, self.out_rgba.clone(), cw, ch);
            }
        } else if self.nle.image_stack_mode == ImageStackMode::ExplicitStack {
            // Explicit Image Stack: empty stack == exact identity (NO hidden automatic dithering! Doc 3 §3.2, P11!)
            let fps = self.nle.project_rate().to_f64();
            let ctx = RenderContext::for_frame(self.current_frame, fps, self.src_w, self.src_h);
            let final_rgba = if self.nle.image_effect_layers.is_empty() {
                self.src_rgba.clone()
            } else {
                apply_effect_layers_v2(
                    &self.src_rgba,
                    self.src_w,
                    self.src_h,
                    &ctx,
                    self.current_frame > 0,
                    &self.config,
                    &self.nle.image_effect_layers,
                    self.custom_pattern.as_ref(),
                    None,
                )
            };
            self.update_orig_matched_if_changed(self.src_w, self.src_h);
            self.out_rgba = final_rgba;
            self.out_w = self.src_w;
            self.out_h = self.src_h;
        } else if !self.nle.image_effect_layers.is_empty() {
            // Legacy Image Mode running a multi-pass preset chain
            let ctx = RenderContext::for_frame(0, 30.0, self.src_w, self.src_h);
            let final_rgba = apply_effect_layers_v2(
                &self.src_rgba,
                self.src_w,
                self.src_h,
                &ctx,
                false,
                &self.config,
                &self.nle.image_effect_layers,
                self.custom_pattern.as_ref(),
                None,
            );
            self.update_orig_matched_if_changed(self.src_w, self.src_h);
            self.out_rgba = final_rgba;
            self.out_w = self.src_w;
            self.out_h = self.src_h;
        } else {
            // LegacySinglePipeline fallback (preserves 100% v1 compatibility — P10!)
            let ctx = RenderContext::for_frame(0, 30.0, self.src_w, self.src_h);
            let pf = crate::pipeline::process_frame_with_ctx(
                &self.src_rgba,
                self.src_w,
                self.src_h,
                &self.config,
                &ctx,
                self.custom_pattern.as_ref(),
                None,
            );
            self.orig_matched_rgba = pf.original_rgba;
            self.orig_w = pf.width;
            self.orig_h = pf.height;
            self.orig_matched_key = (0, 0, 0);
            self.orig_rev = self.orig_rev.wrapping_add(1);
            self.out_rgba = pf.rgba;
            self.out_w = pf.width;
            self.out_h = pf.height;
        }
        // Custom Causal Diffusion kernel asset (DSP-08) persists across renders once applied
        if let Some(ref diff_asset) = self.custom_diffusion_asset {
            if self.out_w > 0 && self.out_h > 0 && !self.out_rgba.is_empty() {
                let pal_cfg = active_effects_snapshot(self)
                    .into_iter()
                    .find(|fx| fx.enabled && fx.kind == EffectKind::Dither)
                    .and_then(|fx| fx.dither_config)
                    .unwrap_or_else(|| self.config.clone());
                let pal = crate::palette::CompiledPalette::from_settings(
                    &pal_cfg.palette,
                    pal_cfg.dither.color_space,
                );
                if let Ok(diff_out) = diff_asset.apply(&self.out_rgba, self.out_w, self.out_h, &pal) {
                    self.out_rgba = diff_out;
                }
            }
        }
        // Non-destructive regional brush mask overlay (SYN-026) when user has painted scalar mask strokes
        let has_mask_brush = self.brush_layer.strokes.iter().any(|s| {
            matches!(
                s.mode,
                crate::authoring::BrushMode::DitherMask
                    | crate::authoring::BrushMode::EffectMask
                    | crate::authoring::BrushMode::Density
            )
        });
        if has_mask_brush
            && self.out_w > 0
            && self.out_h > 0
            && self.orig_matched_rgba.len() == self.out_rgba.len()
        {
            let mask = self.brush_layer.rasterize_mask(self.out_w, self.out_h, None);
            self.out_rgba = crate::authoring::apply_regional_blend(
                &self.orig_matched_rgba,
                &self.out_rgba,
                &mask,
            );
        }
        // Opt-in Shared Clean Monitor transport (IO-03)
        if let Some(ref mut mon) = self.shared_monitor {
            let _ = mon.publish(&self.out_rgba, self.out_w, self.out_h);
        }
        self.rendered_state_rev = self.nle_state_rev;
        self.rendered_frame = self.current_frame;
        self.temporal_head_frame = self.current_frame;
        self.temporal_history.enforce_budget();
        self.enforce_cache_budgets();
        self.last_render_ms = t0.elapsed().as_secs_f32() * 1000.0;
    }
}

/// Panic boundary for `extern "C"` entry points so Rust panics NEVER unwind UB into LuaJIT.
fn ffi_catch_int(f: impl FnOnce() -> c_int) -> c_int {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(0)
}

fn ffi_catch_json(fallback: &str, f: impl FnOnce() -> *mut c_char) -> *mut c_char {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(ptr) => ptr,
        Err(_) => string_to_c(fallback.to_string()),
    }
}

fn cstr_to_str<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr).to_str().ok() }
}

fn string_to_c(s: String) -> *mut c_char {
    CString::new(s)
        .unwrap_or_else(|_| CString::new("").unwrap())
        .into_raw()
}

#[no_mangle]
pub extern "C" fn ds_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        unsafe {
            let _ = CString::from_raw(ptr);
        }
    }
}

#[no_mangle]
pub extern "C" fn ds_engine_new() -> *mut DitherEngine {
    Box::into_raw(Box::new(DitherEngine::new()))
}

#[no_mangle]
pub extern "C" fn ds_engine_free(engine: *mut DitherEngine) {
    if !engine.is_null() {
        unsafe {
            let mut b = Box::from_raw(engine);
            if let Some(ref job) = b.render_job {
                job.cancel_flag.store(true, Ordering::Relaxed);
            }
            b.render_job = None;
            b.nle_streams.clear();
        }
    }
}

#[no_mangle]
pub extern "C" fn ds_set_workspace_mode(engine: *mut DitherEngine, mode: u32) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let new_mode = if mode != 0 { 1 } else { 0 };
    e.workspace_mode = new_mode;
    if new_mode == 0 {
        e.sync_registry_to_active_comp();
        e.sync_primary_media_for_active_comp(None, Some(e.current_frame));
    } else {
        e.sync_active_comp_to_registry();
        e.cached_nle_raw = None;
        e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
    }
    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
    e.render_now();
    1
}

#[no_mangle]
pub extern "C" fn ds_load_test_pattern(engine: *mut DitherEngine, w: u32, h: u32) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let w = w.clamp(64, 4096);
    let h = h.clamp(64, 4096);
    e.clear_high_bitdepth_source();
    e.src_rgba = generate_test_image(w, h);
    e.src_w = w;
    e.src_h = h;
    e.is_video = false;
    e.video_info = None;
    e.preview_stream = None;
    e.current_frame = 0;
    e.source_path = format!("<Studio Test Pattern {}x{}>", w, h);
    e.has_user_media = true;
    e.nle.ensure_primary_composition("Studio Sample", w, h, "");
    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
    e.temporal_history.clear();
    e.last_error.clear();
    e.render_now();
    1
}

#[no_mangle]
pub extern "C" fn ds_load_image(engine: *mut DitherEngine, path: *const c_char) -> c_int {
    ffi_catch_int(|| ds_load_image_inner(engine, path))
}

fn ds_load_image_inner(engine: *mut DitherEngine, path: *const c_char) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let Some(p) = cstr_to_str(path) else {
        e.last_error = "Invalid path string".into();
        return 0;
    };

    // BUG-002: Native Radiance `.hdr` linear float import (preserves HDR intensities > 1.0!)
    let decoded: Result<(Vec<u8>, Option<Vec<f32>>, bool, u8, u32, u32), String> = (|| {
        let lower = p.to_ascii_lowercase();
        let meta = std::fs::metadata(p).map_err(|err| format!("{err}"))?;
        if !meta.is_file() {
            return Err("Image path is not a regular file".into());
        }
        if meta.len() > 256 * 1024 * 1024 {
            return Err(format!("Image file exceeds 256 MB safety cap ({} bytes)", meta.len()));
        }
        if let Some(available) = available_memory_bytes() {
            if meta.len() as u64 > available / 3 {
                return Err("Not enough available memory to safely read this image. Close other applications or try a smaller image.".into());
            }
        }
        let raw_head = std::fs::read(p).map_err(|err| format!("{err}"))?;
        if lower.ends_with(".exr") || raw_head.starts_with(&crate::exr_io::EXR_MAGIC) {
            let (lin_f32, w, h) = crate::exr_io::decode_exr_rgba_f32(&raw_head)?;
            let mut disp = vec![0u8; (w as usize) * (h as usize) * 4];
            for i in 0..((w as usize) * (h as usize)) {
                let o = i * 4;
                let tm = crate::render_core::tonemap_linear(
                    [lin_f32[o], lin_f32[o + 1], lin_f32[o + 2]],
                    0.0,
                    crate::render_core::ToneMapMode::Shoulder,
                );
                disp[o] = crate::color::linear_to_srgb_u8(tm[0]);
                disp[o + 1] = crate::color::linear_to_srgb_u8(tm[1]);
                disp[o + 2] = crate::color::linear_to_srgb_u8(tm[2]);
                disp[o + 3] = (lin_f32[o + 3] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
            return Ok((disp, Some(lin_f32), true, 32, w, h));
        }
        if lower.ends_with(".hdr") || raw_head.starts_with(b"#?RADIANCE") || raw_head.starts_with(b"#?RGBE") {
            let (lin_f32, w, h) = crate::vector_export::decode_radiance_hdr(&raw_head)?;
            let mut disp = vec![0u8; (w as usize) * (h as usize) * 4];
            for i in 0..((w as usize) * (h as usize)) {
                let o = i * 4;
                let tm = crate::render_core::tonemap_linear(
                    [lin_f32[o], lin_f32[o + 1], lin_f32[o + 2]],
                    0.0,
                    crate::render_core::ToneMapMode::Shoulder,
                );
                disp[o] = crate::color::linear_to_srgb_u8(tm[0]);
                disp[o + 1] = crate::color::linear_to_srgb_u8(tm[1]);
                disp[o + 2] = crate::color::linear_to_srgb_u8(tm[2]);
                disp[o + 3] = (lin_f32[o + 3] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
            return Ok((disp, Some(lin_f32), true, 32, w, h));
        }
        let mut reader = image::ImageReader::new(std::io::Cursor::new(&raw_head))
            .with_guessed_format()
            .map_err(|err| format!("{err}"))?;
        let decode_budget = available_memory_bytes()
            .map(|available| (available / 3).min(2 * 1024 * 1024 * 1024))
            .unwrap_or(512 * 1024 * 1024);
        if decode_budget < 32 * 1024 * 1024 {
            return Err("Not enough available memory to safely decode this image. Close other applications or try a smaller image.".into());
        }
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(decode_budget);
        reader.limits(limits);
        let img = reader.decode().map_err(|err| format!("{err}"))?;
        let is_16 = matches!(
            img,
            image::DynamicImage::ImageLuma16(_)
                | image::DynamicImage::ImageLumaA16(_)
                | image::DynamicImage::ImageRgb16(_)
                | image::DynamicImage::ImageRgba16(_)
        );
        let is_f32 = matches!(
            img,
            image::DynamicImage::ImageRgb32F(_) | image::DynamicImage::ImageRgba32F(_)
        );
        let w = img.width();
        let h = img.height();
        if let Some(available) = available_memory_bytes() {
            let pixels = u64::from(w).saturating_mul(u64::from(h));
            // This is additional conversion memory; decoder allocations are separately capped above.
            let bytes_per_pixel = if is_16 { 28 } else if is_f32 { 20 } else { 4 };
            let needed = pixels.saturating_mul(bytes_per_pixel);
            if needed > available / 2 {
                return Err(format!(
                    "This image needs about {} MiB of additional working memory, but only {} MiB is safely available. Close other applications or try a downscaled copy.",
                    needed / (1024 * 1024), available / (2 * 1024 * 1024)
                ));
            }
        }
        let (f32_opt, is_hdr, bits, rgba) = if is_16 {
            // Consume the decoded image and convert the 16-bit channel buffer once; keeping
            // both the source image and a separate `to_rgba16()` copy needlessly spikes RAM.
            let rgba16 = img.into_rgba16().into_raw();
            let mut f32_buf = Vec::with_capacity(rgba16.len());
            let mut rgba8 = Vec::with_capacity(rgba16.len());
            for value in rgba16 {
                f32_buf.push(value as f32 / 65535.0);
                rgba8.push(((value as u32 + 128) / 257) as u8);
            }
            (Some(f32_buf), false, 16u8, rgba8)
        } else if is_f32 {
            let f = img.to_rgba32f();
            (Some(f.into_raw()), true, 32u8, img.to_rgba8().into_raw())
        } else {
            (None, false, 8u8, img.into_rgba8().into_raw())
        };
        Ok((rgba, f32_opt, is_hdr, bits, w, h))
    })();

    match decoded {
        Ok((disp_rgba, f32_opt, is_hdr, bits, w, h)) => {
            e.src_w = w;
            e.src_h = h;
            e.src_rgba = disp_rgba;
            e.src_f32_rgba = f32_opt;
            e.src_is_hdr = is_hdr;
            e.src_bit_depth = bits;
            e.is_video = false;
            e.video_info = None;
            e.preview_stream = None;
            e.current_frame = 0;
            e.source_path = p.to_string();
            e.has_user_media = true;
            // S04-002: Ensure stable non-empty project_id & live recovery session BEFORE import!
            if e.nle.project_id.is_empty() {
                e.nle.project_id = crate::project_io::generate_project_id();
            }
            if e.recovery.project_id.is_empty() || e.recovery.project_id != e.nle.project_id {
                e.recovery = RecoverySession::new(&e.state_dir, &e.nle.project_id, &e.nle.title, &e.project_path);
            }
            // ST-05 / ST-09 / S04-001: Register image once in shared Project Bin and NEVER overwrite
            // an existing composition (especially one linked into the Video timeline)!
            let stem = std::path::Path::new(p)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Artwork")
                .to_string();
            if e.nle.title == "Untitled" || e.nle.title.is_empty() {
                e.nle.title = stem.clone();
            }
            let existing_is_empty = e.nle.image_doc.as_ref().map(|d| {
                d.layers.is_empty()
                    || (d.layers.len() == 1
                        && matches!(d.layers[0].content, ImageLayerContent::Solid { .. })
                        && d.layers[0].effects.is_empty()
                        && d.master_fx.is_empty())
            }).unwrap_or(true);
            let existing_is_referenced = e.nle.image_doc.as_ref().map(|d| {
                e.nle.tracks.iter().any(|t| {
                    t.clips.iter().any(|c| c.source_comp_id.as_deref() == Some(d.comp_id.as_str()))
                })
            }).unwrap_or(false);

            if e.nle.image_doc.is_none() {
                e.nle.ensure_primary_composition(&stem, w, h, p);
            } else if existing_is_empty && !existing_is_referenced {
                // Fresh blank canvas not referenced anywhere -> place image cleanly onto it
                let dur = (e.nle.fps.round() as u32).max(1) * 5;
                e.nle.register_asset_path(p, "image", w, h, e.nle.fps, dur, false);
                if let Some(ref mut doc) = e.nle.image_doc {
                    doc.canvas_width = w;
                    doc.canvas_height = h;
                    doc.background_rgba = [0, 0, 0, 0];
                    doc.name = stem.clone();
                    if let Some(first) = doc.layers.first_mut() {
                        first.content = ImageLayerContent::Media { path: p.to_string() };
                        first.name = stem;
                    }
                }
                e.sync_active_comp_to_registry();
            } else {
                // S04-001: Preserve existing composition intact and create a NEW independent composition!
                e.sync_active_comp_to_registry();
                let dur = (e.nle.fps.round() as u32).max(1) * 5;
                e.nle.register_asset_path(p, "image", w, h, e.nle.fps, dur, false);
                let cid = format!("comp-{}", e.nle.alloc_id());
                let lid = e.nle.alloc_id();
                let new_doc = ImageDocument {
                    comp_id: cid.clone(),
                    name: stem.clone(),
                    canvas_width: w,
                    canvas_height: h,
                    layers: vec![ImageLayer {
                        id: lid,
                        name: stem,
                        content: ImageLayerContent::Media { path: p.to_string() },
                        ..ImageLayer::default()
                    }],
                    ..ImageDocument::default()
                };
                e.nle.compositions.push(new_doc.clone());
                e.nle.active_comp_id = Some(cid);
                e.nle.image_doc = Some(new_doc);
                e.nle.image_doc_enabled = true;
            }
            e.enforce_cache_budgets();
            e.nle_image_cache.insert(p.to_string(), (e.src_rgba.clone(), w, h));
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.cached_nle_raw = None;
            e.primary_video_frame_key = None;
            e.temporal_history.clear();
            e.last_error.clear();
            e.render_now();
            1
        }
        Err(err) => {
            e.last_error = format!("Failed to open image '{}': {}", p, err);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn ds_load_video(
    engine: *mut DitherEngine,
    path: *const c_char,
    max_preview_width: u32,
) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let Some(p) = cstr_to_str(path) else {
        e.last_error = "Invalid path string".into();
        return 0;
    };
    e.preview_max_width = if max_preview_width == 0 { 960 } else { max_preview_width.clamp(240, 1920) };
    match probe_video(p) {
        Ok(info) => match decode_video_frame(&info, 0, e.preview_max_width) {
            Ok((rgba, w, h)) => {
                e.clear_high_bitdepth_source();
                e.src_rgba = rgba;
                e.src_w = w;
                e.src_h = h;
                e.is_video = true;
                e.video_info = Some(info.clone());
                e.preview_stream = None;
                e.current_frame = 0;
                e.source_path = p.to_string();
                e.has_user_media = true;
                // S04-002: Ensure valid project_id & recovery session on direct video import!
                if e.nle.project_id.is_empty() {
                    e.nle.project_id = crate::project_io::generate_project_id();
                }
                if e.recovery.project_id.is_empty() || e.recovery.project_id != e.nle.project_id {
                    e.recovery = RecoverySession::new(&e.state_dir, &e.nle.project_id, &e.nle.title, &e.project_path);
                }
                if e.nle.title == "Untitled" || e.nle.title.is_empty() {
                    if let Some(stem) = std::path::Path::new(p).file_stem().and_then(|s| s.to_str()) {
                        e.nle.title = stem.to_string();
                    }
                }
                // Automatically switch to Video NLE mode and populate V1 if empty!
                e.workspace_mode = 1;
                if !e.nle.has_clips() {
                    let _ = e.nle.add_clip_from_path(
                        0,
                        p,
                        0,
                        &mut e.nle_video_cache,
                        &mut e.nle_image_cache,
                    );
                    if p.to_ascii_lowercase().ends_with(".gif") {
                        e.nle.loop_work_area = true;
                    }
                }
                e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
                e.audio_tracks_rev = e.audio_tracks_rev.wrapping_add(1);
                e.cached_nle_raw = None;
                e.primary_video_frame_key = None;
                e.cached_audio_analysis = None;
                e.temporal_history.clear();
                e.last_error.clear();
                e.render_now();
                1
            }
            Err(err) => {
                e.last_error = err;
                0
            }
        },
        Err(err) => {
            e.last_error = err;
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn ds_seek_video_frame(engine: *mut DitherEngine, frame_idx: u32) -> c_int {
    ffi_catch_int(|| ds_seek_video_frame_inner(engine, frame_idx))
}

fn ds_seek_video_frame_inner(engine: *mut DitherEngine, frame_idx: u32) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    if e.workspace_mode == 1 {
        let total = if e.nle.has_clips() { e.nle.total_frames().max(1) } else { 150 };
        let clamped = frame_idx.min(total.saturating_sub(1));
        // QA-029: NEVER skip render when committed state/config/FX revision changed since last render!
        if clamped == e.current_frame
            && e.rendered_frame == clamped
            && e.rendered_state_rev == e.nle_state_rev
            && e.cached_nle_raw.is_some()
        {
            return 1;
        }
        e.last_error.clear();
        e.seek_with_temporal_reconstruction(clamped);
        return 1;
    }
    let Some(ref info) = e.video_info else {
        // Timed Image/Motion Composition or Animated Stack scrubbing in workspace_mode == 0 (ST-18/ST-19)!
        let total = if let Some(ref doc) = e.nle.image_doc {
            doc.timing
                .as_ref()
                .map(|t| t.duration_frames.max(1))
                .unwrap_or_else(|| e.nle.work_out.unwrap_or(150).max(1))
        } else {
            e.nle.work_out.unwrap_or(150).max(1)
        };
        let clamped = frame_idx.min(total.saturating_sub(1));
        if clamped == e.current_frame
            && e.rendered_frame == clamped
            && e.rendered_state_rev == e.nle_state_rev
        {
            return 1;
        }
        e.last_error.clear();
        e.seek_with_temporal_reconstruction(clamped);
        return 1;
    };
    let clamped = frame_idx.min(info.total_frames.saturating_sub(1));

    let is_sequential = clamped == e.current_frame.saturating_add(1) && clamped > 0;
    if is_sequential {
        if e.preview_stream.is_none() || e.preview_stream.as_ref().map(|s| s.next_frame_idx) != Some(clamped) {
            e.preview_stream = PreviewStream::open(info, clamped, e.preview_max_width).ok();
        }
        if let Some(ref mut stream) = e.preview_stream {
            if let Ok(Some(rgba)) = stream.read_next() {
                let (sw, sh) = (stream.width, stream.height);
                e.clear_high_bitdepth_source();
                e.src_rgba = rgba;
                e.src_w = sw;
                e.src_h = sh;
                e.current_frame = clamped;
                e.last_error.clear();
                e.render_now();
                return 1;
            }
            e.preview_stream = None;
        }
    } else {
        e.preview_stream = None;
    }

    match decode_video_frame(info, clamped, e.preview_max_width) {
        Ok((rgba, w, h)) => {
            e.clear_high_bitdepth_source();
            e.src_rgba = rgba;
            e.src_w = w;
            e.src_h = h;
            e.current_frame = clamped;
            e.last_error.clear();
            e.render_now();
            1
        }
        Err(err) => {
            e.last_error = err;
            0
        }
    }
}

// ---------------------------------------------------------------------------
// Shotcut-Inspired Multi-Track NLE & Layered Effects FFI
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn ds_get_nle_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else { return string_to_c("{}".into()); };
    string_to_c(serde_json::to_string(&e.nle).unwrap_or_else(|_| "{}".into()))
}

#[no_mangle]
pub extern "C" fn ds_reset_project(
    engine: *mut DitherEngine,
    width: u32,
    height: u32,
    fps: f64,
    workspace_mode: u32,
) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let w = (width.clamp(64, 3840) / 2).max(1) * 2;
    let h = (height.clamp(64, 2160) / 2).max(1) * 2;
    let f = fps.clamp(1.0, 120.0);
    let fps_rat = if (f - 29.97).abs() < 0.02 {
        "30000/1001".to_string()
    } else if (f - 23.976).abs() < 0.02 {
        "24000/1001".to_string()
    } else {
        format!("{}/1", f.round() as u32)
    };
    e.nle = NleProject {
        width: w,
        height: h,
        fps: f,
        fps_rational: fps_rat,
        lock_canvas: true,
        ..NleProject::default()
    };
    e.clear_session_media_caches();
    e.clear_high_bitdepth_source();
    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
    e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
    e.audio_tracks_rev = e.audio_tracks_rev.wrapping_add(1);
    e.current_frame = 0;
    e.workspace_mode = if workspace_mode != 0 { 1 } else { 0 };
    if e.workspace_mode == 0 {
        let iw = w.min(1920);
        let ih = h.min(1920);
        e.src_rgba = generate_test_image(iw, ih);
        e.src_w = iw;
        e.src_h = ih;
        e.source_path = format!("<New Canvas {}x{}>", iw, ih);
    } else {
        e.source_path = format!("<New Video {}x{} @ {:.2}fps>", w, h, f);
    }
    e.is_video = e.workspace_mode == 1;
    e.video_info = None;
    e.preview_stream = None;
    e.last_error.clear();
    e.render_now();
    1
}

/// Normalize & validate all animated channels across an entire `NleProject` (ENG-01 / ENG-T04).
fn normalize_all_nle_channels(nle: &mut NleProject) -> Vec<String> {
    fn norm_list(list: &mut Vec<EffectLayer>, out: &mut Vec<String>) {
        for fx in list.iter_mut() {
            if !fx.animated_channels.is_empty() {
                if let Ok(w) = validate_and_normalize_channels_for_layer(fx, false) {
                    out.extend(w);
                }
            }
        }
    }
    fn norm_layers(layers: &mut Vec<ImageLayer>, out: &mut Vec<String>) {
        for il in layers.iter_mut() {
            norm_list(&mut il.effects, out);
            if let ImageLayerContent::Group { ref mut children } = il.content {
                norm_layers(children, out);
            }
        }
    }
    let mut warnings = Vec::new();
    norm_list(&mut nle.effect_layers, &mut warnings);
    norm_list(&mut nle.image_effect_layers, &mut warnings);
    for tr in &mut nle.tracks {
        norm_list(&mut tr.effects, &mut warnings);
        for cl in &mut tr.clips {
            norm_list(&mut cl.effects, &mut warnings);
        }
    }
    if let Some(ref mut doc) = nle.image_doc {
        norm_layers(&mut doc.layers, &mut warnings);
        norm_list(&mut doc.master_fx, &mut warnings);
    }
    for comp in &mut nle.compositions {
        norm_layers(&mut comp.layers, &mut warnings);
        norm_list(&mut comp.master_fx, &mut warnings);
    }
    warnings
}

#[no_mangle]
pub extern "C" fn ds_set_nle_json(engine: *mut DitherEngine, json_str: *const c_char) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let Some(j) = cstr_to_str(json_str) else { return 0; };
    match serde_json::from_str::<NleProject>(j) {
        Ok(mut proj) => {
            // ENG-04 & ENG-01: Validate graph invariants and normalize channels BEFORE mutating live state!
            if let Err(err) = validate_nle_graph(&proj, None) {
                e.last_error = format!("NLE graph validation failed: {}", err);
                return 0;
            }
            let _ = normalize_all_nle_channels(&mut proj);
            // Invalidate raw composite, temporal history, and audio analysis on relevant edits (QA-022 / QA-023)
            let canvas_changed = e.nle.width != proj.width
                || e.nle.height != proj.height
                || (e.nle.fps - proj.fps).abs() > 1e-4
                || e.nle.fps_rational != proj.fps_rational;
            let first_diff_track: Option<usize> = if canvas_changed {
                None
            } else {
                let common = e.nle.tracks.len().min(proj.tracks.len());
                let mut diff = None;
                for ti in 0..common {
                    if serde_json::to_value(&e.nle.tracks[ti]).ok()
                        != serde_json::to_value(&proj.tracks[ti]).ok()
                    {
                        diff = Some(ti);
                        break;
                    }
                }
                if diff.is_none() && e.nle.tracks.len() != proj.tracks.len() {
                    diff = Some(common);
                }
                diff
            };
            let tracks_changed = canvas_changed || first_diff_track.is_some();
            if first_diff_track.is_some() {
                e.last_edited_track_idx = first_diff_track;
            } else if canvas_changed {
                e.last_edited_track_idx = None;
            }
            let image_doc_changed = serde_json::to_value(&e.nle.image_doc).ok()
                != serde_json::to_value(&proj.image_doc).ok();
            let comps_changed = serde_json::to_value(&e.nle.compositions).ok()
                != serde_json::to_value(&proj.compositions).ok();
            let active_cid = proj
                .active_comp_id
                .clone()
                .or_else(|| proj.image_doc.as_ref().map(|d| d.comp_id.clone()))
                .unwrap_or_default();
            let active_comp_changed = !active_cid.is_empty()
                && serde_json::to_value(e.nle.compositions.iter().find(|c| c.comp_id == active_cid)).ok()
                    != serde_json::to_value(proj.compositions.iter().find(|c| c.comp_id == active_cid)).ok();
            let fx_changed = image_doc_changed
                || comps_changed
                || serde_json::to_value(&e.nle.effect_layers).ok()
                    != serde_json::to_value(&proj.effect_layers).ok()
                || serde_json::to_value(&e.nle.image_effect_layers).ok()
                    != serde_json::to_value(&proj.image_effect_layers).ok();
            let audio_changed = canvas_changed
                || serde_json::to_value(&e.nle.audio_tracks).ok()
                    != serde_json::to_value(&proj.audio_tracks).ok();
            let has_comp_clips = proj.tracks.iter().any(|t| {
                t.clips
                    .iter()
                    .any(|c| c.clip_kind == crate::nle::ClipKind::Composition || c.source_comp_id.is_some())
            });
            e.nle = proj;
            // FU-09: Respect whichever workspace actually edited so Video edits to a linked composition
            // NEVER get clobbered by a stale `image_doc` copy and Image edits sync cleanly back to Video!
            if comps_changed && (!image_doc_changed || (e.workspace_mode == 1 && (active_comp_changed || comps_changed))) {
                e.sync_registry_to_active_comp();
            } else {
                e.sync_active_comp_to_registry();
            }
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            // Keep cached raw video composite intact when ONLY Master FX changed (fast Master FX slider drag!)
            if tracks_changed || ((image_doc_changed || comps_changed) && has_comp_clips) {
                e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
                e.cached_nle_raw = None;
            }
            if tracks_changed || fx_changed {
                e.temporal_history.clear();
                e.temporal_head_frame = u32::MAX;
            }
            if audio_changed {
                e.audio_tracks_rev = e.audio_tracks_rev.wrapping_add(1);
                e.cached_audio_analysis = None;
            }
            e.last_error.clear();
            1
        }
        Err(err) => {
            e.last_error = format!("NLE JSON error: {}", err);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn ds_nle_add_track(engine: *mut DitherEngine) -> u64 {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
    e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
    e.nle.add_video_track()
}

#[no_mangle]
pub extern "C" fn ds_nle_delete_track(engine: *mut DitherEngine, track_idx: u32) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    if e.nle.delete_track(track_idx as usize) {
        e.nle_streams.clear();
        e.cached_nle_raw = None;
        e.temporal_history.clear();
        e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
        e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
        e.render_now();
        1
    } else {
        0
    }
}

#[no_mangle]
pub extern "C" fn ds_nle_add_clip(
    engine: *mut DitherEngine,
    track_idx: u32,
    path: *const c_char,
    timeline_start: u32,
) -> u64 {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let Some(p) = cstr_to_str(path) else {
        e.last_error = "Invalid clip path".into();
        return 0;
    };
    match e.nle.add_clip_from_path(
        track_idx as usize,
        p,
        timeline_start,
        &mut e.nle_video_cache,
        &mut e.nle_image_cache,
    ) {
        Ok(id) => {
            e.workspace_mode = 1;
            e.is_video = true;
            e.has_user_media = true;
            e.source_path = p.to_string();
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.audio_tracks_rev = e.audio_tracks_rev.wrapping_add(1);
            e.cached_nle_raw = None;
            e.cached_audio_analysis = None;
            e.temporal_history.clear();
            e.last_error.clear();
            e.render_now();
            id
        }
        Err(err) => {
            e.last_error = err;
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn ds_nle_split_clip(
    engine: *mut DitherEngine,
    track_idx: u32,
    clip_id: u64,
    playhead: u32,
) -> u64 {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    if let Some(new_id) = e.nle.split_clip_at(track_idx as usize, clip_id, playhead) {
        e.nle_streams.clear();
        e.cached_nle_raw = None;
        e.cached_audio_analysis = None;
        e.temporal_history.clear();
        e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
        e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
        e.audio_tracks_rev = e.audio_tracks_rev.wrapping_add(1);
        e.render_now();
        new_id
    } else {
        0
    }
}

#[no_mangle]
pub extern "C" fn ds_nle_delete_clip(
    engine: *mut DitherEngine,
    track_idx: u32,
    clip_id: u64,
    ripple: c_int,
) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    if e.nle.delete_clip(track_idx as usize, clip_id, ripple != 0) {
        e.nle_streams.clear();
        e.cached_nle_raw = None;
        e.cached_audio_analysis = None;
        e.temporal_history.clear();
        e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
        e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
        e.audio_tracks_rev = e.audio_tracks_rev.wrapping_add(1);
        e.render_now();
        1
    } else {
        0
    }
}

#[no_mangle]
pub extern "C" fn ds_nle_start_export(
    engine: *mut DitherEngine,
    opts_json: *const c_char,
) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let Some(j) = cstr_to_str(opts_json) else { return 0; };
    let mut opts: VideoExportOptions = match serde_json::from_str(j) {
        Ok(o) => o,
        Err(err) => {
            e.last_error = format!("Export options error: {}", err);
            return 0;
        }
    };
    if e.prefs.export.hardware_encoder == "cpu" && opts.format == "mp4_nvenc" {
        opts.format = "mp4_x264".into();
    }
    if !e.nle.has_clips() {
        e.last_error = "No clips on video timeline".into();
        return 0;
    }
    if let Some(ref old) = e.render_job {
        old.cancel_flag.store(true, Ordering::Relaxed);
    }
    e.render_job = Some(spawn_nle_video_render(
        e.nle.clone(),
        e.config.clone(),
        opts,
        e.custom_pattern.clone(),
    ));
    e.last_error.clear();
    1
}

// ---------------------------------------------------------------------------
// Pattern, Config, Palette, Image, Legacy Single-Video Export, Telemetry
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn ds_load_custom_pattern(engine: *mut DitherEngine, path: *const c_char) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let Some(p) = cstr_to_str(path) else { return 0; };
    match image::open(p) {
        Ok(img) => {
            let rgba = img.to_rgba8();
            e.custom_pattern = Some(CustomThresholdPattern::from_rgba(
                rgba.width(),
                rgba.height(),
                rgba.as_raw(),
            ));
            e.custom_pattern_path = p.to_string();
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.last_error.clear();
            e.render_now();
            1
        }
        Err(err) => {
            e.last_error = format!("Failed to load pattern '{}': {}", p, err);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn ds_get_config_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else { return string_to_c("{}".into()); };
    string_to_c(serde_json::to_string(&e.config).unwrap_or_else(|_| "{}".into()))
}

#[no_mangle]
pub extern "C" fn ds_get_evaluated_config_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else { return string_to_c("{}".into()); };
    let eval = crate::keyframes::evaluate_config_at_frame(&e.config, e.current_frame);
    string_to_c(serde_json::to_string(&eval).unwrap_or_else(|_| "{}".into()))
}

#[no_mangle]
pub extern "C" fn ds_set_config_json(engine: *mut DitherEngine, json: *const c_char) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let Some(j) = cstr_to_str(json) else { return 0; };
    match serde_json::from_str::<RenderConfig>(j) {
        Ok(cfg) => {
            e.config = cfg;
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.last_error.clear();
            1
        }
        Err(err) => {
            e.last_error = format!("Config JSON error: {}", err);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn ds_render(engine: *mut DitherEngine) -> c_int {
    ffi_catch_int(|| {
        let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
        e.render_now();
        1
    })
}

#[no_mangle]
pub extern "C" fn ds_get_output_width(engine: *mut DitherEngine) -> u32 {
    unsafe { engine.as_ref() }.map(|e| e.out_w).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn ds_get_output_height(engine: *mut DitherEngine) -> u32 {
    unsafe { engine.as_ref() }.map(|e| e.out_h).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn ds_get_orig_width(engine: *mut DitherEngine) -> u32 {
    unsafe { engine.as_ref() }.map(|e| e.orig_w).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn ds_get_orig_height(engine: *mut DitherEngine) -> u32 {
    unsafe { engine.as_ref() }.map(|e| e.orig_h).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn ds_get_orig_rev(engine: *mut DitherEngine) -> u64 {
    unsafe { engine.as_ref() }.map(|e| e.orig_rev).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn ds_set_preview_cap(engine: *mut DitherEngine, max_w: u32) {
    if let Some(e) = unsafe { engine.as_mut() } {
        let next = if max_w == 0 { 960 } else { max_w.clamp(240, 4096) };
        if e.preview_max_width != next {
            e.preview_max_width = next;
            e.cached_nle_raw = None;
            e.nle_streams.clear();
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
        }
    }
}

#[no_mangle]
pub extern "C" fn ds_set_interactive_drag(engine: *mut DitherEngine, dragging: c_int) {
    if let Some(e) = unsafe { engine.as_mut() } {
        e.interactive_drag = dragging != 0;
    }
}

/// Actively render & cache the next uncached frame in `[range_start, range_end)` without
/// disturbing the displayed viewport frame. Returns `1` if a frame was cached, `0` if done/full.
#[no_mangle]
pub extern "C" fn ds_cache_next_frame(
    engine: *mut DitherEngine,
    range_start: u32,
    range_end: u32,
) -> c_int {
    ffi_catch_int(|| {
        let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
        if e.workspace_mode != 1 || !e.nle.has_clips() || e.interactive_drag {
            return 0;
        }
        let total = e.nle.total_frames().max(1);
        let lo = range_start.min(total.saturating_sub(1));
        let hi = if range_end > lo { range_end.min(total) } else { total };
        if hi <= lo {
            return 0;
        }
        let sig = e.preview_cache_sig();
        e.preview_cache.sync_sig(sig);
        let est_bytes = (e.out_w as usize)
            .saturating_mul(e.out_h as usize)
            .saturating_mul(4)
            .max(64 * 64 * 4);
        if !e.preview_cache.can_fit_more(est_bytes) {
            return 0;
        }

        // Scan forward for the next uncached frame. When temporal FX are active, step sequentially
        // from `temporal_head_frame + 1` so background caching stays strictly O(1) (1 render/tick, zero preroll!).
        let span = hi - lo;
        let has_temporal = e.has_active_temporal_fx();
        let anchor = if has_temporal
            && e.temporal_head_frame != u32::MAX
            && e.temporal_head_frame.saturating_add(1) >= lo
            && e.temporal_head_frame.saturating_add(1) < hi
        {
            e.temporal_head_frame.saturating_add(1)
        } else if e.current_frame >= lo && e.current_frame < hi {
            e.current_frame
        } else {
            lo
        };
        let mut target_opt = None;
        for off in 0..span {
            let f = lo + ((anchor - lo + off) % span);
            if !e.preview_cache.entries.contains_key(&f) {
                target_opt = Some(f);
                break;
            }
        }
        let Some(target_f) = target_opt else { return 0; };

        // Preserve visible monitor frame via O(1) swap so background caching never flickers UI
        // (intentionally preserves `temporal_head_frame` so sequential caching stays O(1)!).
        let saved_frame = e.current_frame;
        let saved_rendered_frame = e.rendered_frame;
        let saved_out = std::mem::take(&mut e.out_rgba);
        let saved_ow = e.out_w;
        let saved_oh = e.out_h;
        let saved_orig = std::mem::take(&mut e.orig_matched_rgba);
        let saved_orig_w = e.orig_w;
        let saved_orig_h = e.orig_h;
        let saved_ms = e.last_render_ms;

        e.seek_with_temporal_reconstruction_ex(target_f, 0);

        if saved_frame != target_f && !saved_out.is_empty() {
            e.current_frame = saved_frame;
            e.rendered_frame = saved_rendered_frame;
            e.out_rgba = saved_out;
            e.out_w = saved_ow;
            e.out_h = saved_oh;
            e.orig_matched_rgba = saved_orig;
            e.orig_w = saved_orig_w;
            e.orig_h = saved_orig_h;
            e.last_render_ms = saved_ms;
        }
        1
    })
}

#[no_mangle]
pub extern "C" fn ds_clear_preview_cache(engine: *mut DitherEngine) {
    if let Some(e) = unsafe { engine.as_mut() } {
        e.preview_cache.clear(0);
    }
}

#[no_mangle]
pub extern "C" fn ds_copy_output_rgba(
    engine: *mut DitherEngine,
    dst_ptr: *mut u8,
    dst_len: usize,
) -> c_int {
    let Some(e) = (unsafe { engine.as_ref() }) else { return 0; };
    if dst_ptr.is_null() || dst_len < e.out_rgba.len() {
        return 0;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(e.out_rgba.as_ptr(), dst_ptr, e.out_rgba.len());
    }
    1
}

#[no_mangle]
pub extern "C" fn ds_copy_original_rgba(
    engine: *mut DitherEngine,
    dst_ptr: *mut u8,
    dst_len: usize,
) -> c_int {
    let Some(e) = (unsafe { engine.as_ref() }) else { return 0; };
    if dst_ptr.is_null() || dst_len < e.orig_matched_rgba.len() {
        return 0;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(
            e.orig_matched_rgba.as_ptr(),
            dst_ptr,
            e.orig_matched_rgba.len(),
        );
    }
    1
}

#[no_mangle]
pub extern "C" fn ds_extract_palette(
    engine: *mut DitherEngine,
    count: u32,
    use_kmeans: c_int,
) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let method = if use_kmeans != 0 {
        QuantizeMethod::KMeansOkLab
    } else {
        QuantizeMethod::MedianCut
    };
    let sample_buf = if e.workspace_mode == 1 && !e.orig_matched_rgba.is_empty() {
        &e.orig_matched_rgba
    } else {
        &e.src_rgba
    };
    let colors = extract_palette(sample_buf, count.clamp(2, 256) as usize, method);
    e.config.palette.source = crate::config::PaletteSource::Custom;
    e.config.palette.custom_colors = colors;
    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
    e.render_now();
    1
}

#[no_mangle]
pub extern "C" fn ds_import_palette_file(engine: *mut DitherEngine, path: *const c_char) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let Some(p) = cstr_to_str(path) else { return 0; };
    match std::fs::read_to_string(p) {
        Ok(text) => {
            let colors = parse_palette_file(&text);
            if colors.is_empty() {
                e.last_error = format!("No valid colors parsed from '{}'", p);
                return 0;
            }
            e.config.palette.source = crate::config::PaletteSource::Custom;
            e.config.palette.custom_colors = colors;
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.last_error.clear();
            e.render_now();
            1
        }
        Err(err) => {
            e.last_error = format!("Failed to read palette '{}': {}", p, err);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn ds_export_palette_gpl(
    engine: *mut DitherEngine,
    path: *const c_char,
    name: *const c_char,
) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let Some(p) = cstr_to_str(path) else { return 0; };
    let nm = cstr_to_str(name).unwrap_or("DitherStudio Palette");
    let pal = crate::palette::CompiledPalette::from_settings(&e.config.palette, e.config.dither.color_space);
    let gpl = format_gpl(nm, &pal.srgb_u8);
    match std::fs::write(p, gpl) {
        Ok(()) => {
            e.last_error.clear();
            1
        }
        Err(err) => {
            e.last_error = format!("Failed to write GPL palette: {}", err);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn ds_save_image(engine: *mut DitherEngine, path: *const c_char) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let Some(p) = cstr_to_str(path) else { return 0; };
    if e.last_render_proxy {
        e.interactive_drag = false;
        e.render_now();
    }
    if let Some(img) = image::RgbaImage::from_raw(e.out_w, e.out_h, e.out_rgba.clone()) {
        let lower = p.to_lowercase();
        let res = if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
            image::DynamicImage::ImageRgba8(img).to_rgb8().save(p)
        } else {
            img.save(p)
        };
        match res {
            Ok(()) => {
                e.last_error.clear();
                1
            }
            Err(err) => {
                e.last_error = format!("Save failed: {}", err);
                0
            }
        }
    } else {
        e.last_error = "Invalid output image buffer".into();
        0
    }
}

#[no_mangle]
pub extern "C" fn ds_start_video_export(
    engine: *mut DitherEngine,
    opts_json: *const c_char,
) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    if e.workspace_mode == 1 && e.nle.has_clips() {
        return ds_nle_start_export(engine, opts_json);
    }
    let Some(ref info) = e.video_info else {
        e.last_error = "No video loaded".into();
        return 0;
    };
    let Some(j) = cstr_to_str(opts_json) else { return 0; };
    let mut opts: VideoExportOptions = match serde_json::from_str(j) {
        Ok(o) => o,
        Err(err) => {
            e.last_error = format!("Export options JSON error: {}", err);
            return 0;
        }
    };
    if e.prefs.export.hardware_encoder == "cpu" && opts.format == "mp4_nvenc" {
        opts.format = "mp4_x264".into();
    }
    if let Some(ref old) = e.render_job {
        old.cancel_flag.store(true, Ordering::Relaxed);
    }
    e.render_job = Some(spawn_video_render(
        info.clone(),
        e.config.clone(),
        opts,
        e.custom_pattern.clone(),
    ));
    e.last_error.clear();
    1
}

#[no_mangle]
pub extern "C" fn ds_cancel_video_export(engine: *mut DitherEngine) {
    if let Some(e) = unsafe { engine.as_mut() } {
        if let Some(ref job) = e.render_job {
            job.cancel_flag.store(true, Ordering::Relaxed);
        }
    }
}

#[no_mangle]
pub extern "C" fn ds_get_video_export_status_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else {
        return string_to_c("{\"active\":false,\"done\":false}".into());
    };
    if let Some(ref job) = e.render_job {
        string_to_c(serde_json::to_string(&job.status()).unwrap_or_else(|_| "{}".into()))
    } else {
        string_to_c("{\"active\":false,\"done\":false,\"cancelled\":false,\"current_frame\":0,\"total_frames\":0,\"fps\":0.0,\"output_path\":\"\",\"error\":\"\"}".into())
    }
}

#[derive(Serialize)]
struct EngineStatus {
    workspace_mode: u32,
    source_path: String,
    src_w: u32,
    src_h: u32,
    out_w: u32,
    out_h: u32,
    last_render_ms: f32,
    last_error: String,
    is_video: bool,
    current_frame: u32,
    nle_total_frames: u32,
    nle_fps: f64,
    video_info: Option<VideoInfo>,
    custom_pattern_path: String,
    warnings: Vec<String>,
    history_bytes: usize,
    history_frames: HashMap<u64, usize>,
    revision: u64,
    rendered_revision: u64,
    state_revision: u64,
    can_undo: bool,
    can_redo: bool,
    undo_label: String,
    redo_label: String,
    smpte_tc: String,
    // Studio v3 status fields
    dirty: bool,
    saved_revision: u64,
    project_path: String,
    project_id: String,
    title: String,
    has_user_media: bool,
    active_comp_id: String,
    active_comp_frames: u32,
    active_comp_fps: f64,
    missing_media_count: usize,
    missing_field_bindings: Vec<crate::compositor::MissingFieldBinding>,
    src_bit_depth: u8,
    src_is_hdr: bool,
    // Active RAM preview frame cache status (Video / Motion playback)
    cached_frame_ranges: Vec<[u32; 2]>,
    cached_frame_count: usize,
    cache_bytes_mb: f32,
    cache_budget_mb: f32,
}

#[no_mangle]
pub extern "C" fn ds_get_status_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else { return string_to_c("{}".into()); };
    let active_layers = if e.workspace_mode == 1 {
        &e.nle.effect_layers
    } else {
        &e.nle.image_effect_layers
    };
    let mut warnings = collect_stack_warnings(active_layers, &e.config, e.custom_pattern.is_some());
    let missing_field_bindings = e
        .nle
        .image_doc
        .as_ref()
        .map(|d| d.find_missing_field_bindings())
        .unwrap_or_default();
    for mb in &missing_field_bindings {
        warnings.push(format!(
            "Missing field source layer #{} on '{}' ({}.{})",
            mb.missing_source_layer_id, mb.owner_layer_name, mb.effect_name, mb.param_id
        ));
    }
    let rate = e.nle.project_rate();
    let smpte_tc = format_smpte_timecode(e.current_frame as u64, rate, e.nle.drop_frame_tc);
    let (comp_frames, comp_fps) = e.active_comp_timing();
    let st = EngineStatus {
        workspace_mode: e.workspace_mode,
        source_path: e.source_path.clone(),
        src_w: e.src_w,
        src_h: e.src_h,
        out_w: e.out_w,
        out_h: e.out_h,
        last_render_ms: e.last_render_ms,
        last_error: e.last_error.clone(),
        is_video: e.is_video || e.nle.has_clips(),
        current_frame: e.current_frame,
        nle_total_frames: if e.nle.has_clips() { e.nle.total_frames().max(1) } else { comp_frames },
        nle_fps: e.nle.fps,
        video_info: e.video_info.clone(),
        custom_pattern_path: e.custom_pattern_path.clone(),
        warnings,
        history_bytes: e.temporal_history.total_bytes(),
        history_frames: e.temporal_history.layer_frame_counts(),
        revision: e.undo_history.revision,
        rendered_revision: e.rendered_state_rev,
        state_revision: e.nle_state_rev,
        can_undo: e.undo_history.can_undo(),
        can_redo: e.undo_history.can_redo(),
        undo_label: e.undo_history.undo_label().unwrap_or("").to_string(),
        redo_label: e.undo_history.redo_label().unwrap_or("").to_string(),
        smpte_tc,
        dirty: e.nle_state_rev != e.saved_state_rev,
        saved_revision: e.saved_state_rev,
        project_path: e.project_path.clone(),
        project_id: e.nle.project_id.clone(),
        title: e.nle.title.clone(),
        has_user_media: e.has_user_media,
        active_comp_id: e.nle.active_comp_id.clone().unwrap_or_default(),
        active_comp_frames: comp_frames,
        active_comp_fps: comp_fps,
        missing_media_count: e.missing_media.len(),
        missing_field_bindings,
        src_bit_depth: e.src_bit_depth,
        src_is_hdr: e.src_is_hdr,
        cached_frame_ranges: if e.preview_cache.sig == e.preview_cache_sig() {
            e.preview_cache.merged_ranges()
        } else {
            Vec::new()
        },
        cached_frame_count: if e.preview_cache.sig == e.preview_cache_sig() {
            e.preview_cache.entries.len()
        } else {
            0
        },
        cache_bytes_mb: if e.preview_cache.sig == e.preview_cache_sig() {
            (e.preview_cache.total_bytes as f32) / (1024.0 * 1024.0)
        } else {
            0.0
        },
        cache_budget_mb: (PREVIEW_CACHE_MAX_BYTES as f32) / (1024.0 * 1024.0),
    };
    string_to_c(serde_json::to_string(&st).unwrap_or_else(|_| "{}".into()))
}

#[no_mangle]
pub extern "C" fn ds_get_histogram_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else { return string_to_c("{}".into()); };
    let (r, g, b, l) = compute_histogram_64(&e.out_rgba);
    #[derive(Serialize)]
    struct Hist {
        r: Vec<f32>,
        g: Vec<f32>,
        b: Vec<f32>,
        l: Vec<f32>,
    }
    let h = Hist {
        r: r.to_vec(),
        g: g.to_vec(),
        b: b.to_vec(),
        l: l.to_vec(),
    };
    string_to_c(serde_json::to_string(&h).unwrap_or_else(|_| "{}".into()))
}

#[no_mangle]
pub extern "C" fn ds_render_algo_preview(
    algo_id: *const c_char,
    w: u32,
    h: u32,
    dst_ptr: *mut u8,
    dst_len: usize,
) -> c_int {
    let Some(id_str) = cstr_to_str(algo_id) else { return 0; };
    if dst_ptr.is_null() { return 0; }
    let pw = w.clamp(32, 320);
    let ph = h.clamp(32, 320);
    let need = (pw as usize) * (ph as usize) * 4;
    if dst_len < need { return 0; }

    let algo: Algorithm = match serde_json::from_str(&format!("\"{}\"", id_str)) {
        Ok(a) => a,
        Err(_) => return 0,
    };

    // Cache the default studio test image once at requested preview size
    static PREVIEW_SRC: std::sync::Mutex<Option<(u32, u32, Vec<u8>)>> = std::sync::Mutex::new(None);
    let src = {
        let mut guard = PREVIEW_SRC.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some((cw, ch, buf)) if *cw == pw && *ch == ph => buf.clone(),
            _ => {
                let buf = generate_test_image(pw, ph);
                *guard = Some((pw, ph, buf.clone()));
                buf
            }
        }
    };

    let mut cfg = RenderConfig::default();
    cfg.dither.algorithm = algo;
    // Pick clear, recognizable default framing for signal/modulation modes in the gallery
    match algo {
        Algorithm::SpectralPhosphor => {
            let mut spec = SpectralSettings::preset_floral_spectral();
            spec.background_spacing_px = 52.0;
            spec.highlight_spacing_px = 6.5;
            spec.line_width_px = 1.6;
            spec.fine_width_px = 1.1;
            cfg.dither.spectral = Some(spec);
        }
        Algorithm::ModulationWave => {
            cfg.dither.halftone_cell = 9.0;
            cfg.dither.halftone_angle = 135.0;
            cfg.dither.spread = 0.72;
            cfg.palette.source = crate::config::PaletteSource::Custom;
            cfg.palette.custom_colors = vec![[8, 11, 11], [156, 252, 232]];
        }
        Algorithm::RuttEtraScanline => {
            cfg.dither.halftone_cell = 4.0;
            cfg.dither.spread = 0.75;
            cfg.palette.source = crate::config::PaletteSource::Custom;
            cfg.palette.custom_colors = vec![[6, 9, 10], [168, 255, 240]];
        }
        Algorithm::LineEngraving | Algorithm::VoronoiStipple | Algorithm::ReactionDiffusion => {
            cfg.palette.source = crate::config::PaletteSource::Custom;
            cfg.palette.custom_colors = vec![[12, 12, 14], [242, 240, 232]];
        }
        _ => {}
    }

    let pf = crate::pipeline::process_frame(&src, pw, ph, &cfg, 0, None);
    if pf.rgba.len() != need { return 0; }
    unsafe {
        std::ptr::copy_nonoverlapping(pf.rgba.as_ptr(), dst_ptr, need);
    }
    1
}

#[no_mangle]
pub extern "C" fn ds_get_catalog_json() -> *mut c_char {
    #[derive(Serialize)]
    struct TransitionInfo {
        id: TransitionKind,
        label: &'static str,
    }
    #[derive(Serialize)]
    struct Catalog {
        schema_version: u32,
        creative_control_version: u32,
        algorithms: Vec<crate::config::AlgorithmInfo>,
        palettes: Vec<crate::palette::PalettePresetInfo>,
        presets: Vec<crate::config::StylePreset>,
        effect_schemas: Vec<EffectSchema>,
        generator_schemas: Vec<crate::creative_control::GeneratorSchema>,
        transitions: Vec<TransitionInfo>,
        export_profiles: Vec<ExportProfileSpec>,
        fonts: Vec<crate::compositor::FontInfo>,
    }
    let cat = Catalog {
        schema_version: CATALOG_SCHEMA_VERSION,
        creative_control_version: crate::creative_control::CREATIVE_CONTROL_VERSION,
        algorithms: Algorithm::ALL.iter().map(|a| a.info()).collect(),
        palettes: builtin_palettes(),
        presets: builtin_style_presets(),
        effect_schemas: build_effect_schemas(),
        generator_schemas: crate::creative_control::build_generator_schemas(),
        transitions: TransitionKind::ALL
            .iter()
            .map(|&id| TransitionInfo { id, label: id.label() })
            .collect(),
        export_profiles: builtin_export_profiles(),
        fonts: crate::compositor::list_available_fonts(),
    };
    string_to_c(serde_json::to_string(&cat).unwrap_or_else(|_| "{}".into()))
}

// ===========================================================================
// Studio v2 FFI Services: Undo/Redo, NLE Edit Commands, Preset Lab, Scopes,
// Timecode, Audio Peaks & Snapshot Export Queue (Doc 3 §§3–11)
// ===========================================================================

#[no_mangle]
pub extern "C" fn ds_push_undo(engine: *mut DitherEngine, label_ptr: *const c_char) -> u64 {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let label = cstr_to_str(label_ptr).unwrap_or("Edit");
    e.undo_history.push_before_edit(label, &e.config, &e.nle)
}

#[no_mangle]
pub extern "C" fn ds_undo(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else { return string_to_c("".into()); };
    if let Some(lbl) = e.undo_history.undo(&mut e.config, &mut e.nle) {
        e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
        e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
        e.audio_tracks_rev = e.audio_tracks_rev.wrapping_add(1);
        e.cached_nle_raw = None;
        e.cached_audio_analysis = None;
        e.temporal_history.clear();
        e.render_now();
        return string_to_c(lbl);
    }
    string_to_c("".into())
}

#[no_mangle]
pub extern "C" fn ds_redo(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else { return string_to_c("".into()); };
    if let Some(lbl) = e.undo_history.redo(&mut e.config, &mut e.nle) {
        e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
        e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
        e.audio_tracks_rev = e.audio_tracks_rev.wrapping_add(1);
        e.cached_nle_raw = None;
        e.cached_audio_analysis = None;
        e.temporal_history.clear();
        e.render_now();
        return string_to_c(lbl);
    }
    string_to_c("".into())
}

fn find_clip_in_tracks_ref(tracks: &[crate::nle::VideoTrack], clip_id: u64) -> Option<&crate::nle::VideoClip> {
    for tr in tracks {
        for cl in &tr.clips {
            if cl.id == clip_id {
                return Some(cl);
            }
            if !cl.nested_tracks.is_empty() {
                if let Some(hit) = find_clip_in_tracks_ref(&cl.nested_tracks, clip_id) {
                    return Some(hit);
                }
            }
        }
    }
    None
}

fn find_clip_in_tracks_mut(tracks: &mut [crate::nle::VideoTrack], clip_id: u64) -> Option<&mut crate::nle::VideoClip> {
    for tr in tracks {
        for cl in &mut tr.clips {
            if cl.id == clip_id {
                return Some(cl);
            }
            if !cl.nested_tracks.is_empty() {
                if let Some(hit) = find_clip_in_tracks_mut(&mut cl.nested_tracks, clip_id) {
                    return Some(hit);
                }
            }
        }
    }
    None
}

fn find_track_in_tracks_mut(tracks: &mut [crate::nle::VideoTrack], track_id: u64) -> Option<&mut crate::nle::VideoTrack> {
    for tr in tracks {
        if tr.id == track_id {
            return Some(tr);
        }
        for cl in &mut tr.clips {
            if !cl.nested_tracks.is_empty() {
                if let Some(hit) = find_track_in_tracks_mut(&mut cl.nested_tracks, track_id) {
                    return Some(hit);
                }
            }
        }
    }
    None
}

/// Find the owning Pre-Comp clip ID whose immediate `nested_tracks` contains `track_id` or `clip_id`.
fn find_precomp_owner_id(tracks: &[crate::nle::VideoTrack], track_id: u64, clip_id: u64) -> Option<u64> {
    for tr in tracks {
        for cl in &tr.clips {
            if !cl.nested_tracks.is_empty() {
                let direct_hit = (track_id > 0 && cl.nested_tracks.iter().any(|nt| nt.id == track_id))
                    || (clip_id > 0 && cl.nested_tracks.iter().any(|nt| nt.clips.iter().any(|nc| nc.id == clip_id)));
                if direct_hit {
                    return Some(cl.id);
                }
                if let Some(deeper) = find_precomp_owner_id(&cl.nested_tracks, track_id, clip_id) {
                    return Some(deeper);
                }
            }
        }
    }
    None
}

fn tracks_max_end_frame(tracks: &[crate::nle::VideoTrack], proj_rate: crate::timecode::Rate) -> u32 {
    let mut max_end = 0u32;
    for tr in tracks {
        for cl in &tr.clips {
            let e = cl.timeline_start.saturating_add(cl.timeline_duration_at(proj_rate));
            if e > max_end {
                max_end = e;
            }
        }
    }
    max_end
}

#[no_mangle]
pub extern "C" fn ds_nle_command_json(engine: *mut DitherEngine, cmd_json: *const c_char) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"message\":\"null engine\"}".into());
    };
    let Some(raw) = cstr_to_str(cmd_json) else {
        return string_to_c("{\"ok\":false,\"message\":\"null json\"}".into());
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return string_to_c("{\"ok\":false,\"message\":\"invalid command json\"}".into());
    };
    let op = val.get("op").and_then(|v| v.as_str()).unwrap_or("");
    let u64_f = |k: &str| val.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
    let u32_f = |k: &str| val.get(k).and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let i32_f = |k: &str| val.get(k).and_then(|v| v.as_i64()).unwrap_or(0) as i32;

    // QA-021: Execute command transactionally on a candidate clone so failed commands NEVER
    // mutate `e.nle`, advance `revision`, wipe `redo_stack`, or dirty `undo_stack`!
    let mut candidate = e.nle.clone();

    // Transparent Pre-Comp routing: if `precomp_clip_id` is provided OR `track_id`/`clip_id` belongs to a
    // Pre-Comp's `nested_tracks`, swap `candidate.tracks` with that Pre-Comp's tracks so EVERY NLE command works identically inside Pre-Comps!
    let explicit_pc_id = val.get("precomp_clip_id").and_then(|v| v.as_u64()).filter(|&id| id > 0);
    let req_tid = u64_f("track_id");
    let req_cid = u64_f("clip_id");
    let in_top_tracks = (req_tid > 0 && candidate.tracks.iter().any(|t| t.id == req_tid))
        || (req_cid > 0 && candidate.tracks.iter().any(|t| t.clips.iter().any(|c| c.id == req_cid)));
    let target_precomp_id = explicit_pc_id.or_else(|| {
        if !in_top_tracks && (req_tid > 0 || req_cid > 0) {
            find_precomp_owner_id(&candidate.tracks, req_tid, req_cid)
        } else {
            None
        }
    });

    let mut saved_outer_tracks: Option<(u64, Vec<crate::nle::VideoTrack>)> = None;
    if let Some(pc_id) = target_precomp_id {
        if let Some(pc) = find_clip_in_tracks_mut(&mut candidate.tracks, pc_id) {
            let nested = std::mem::take(&mut pc.nested_tracks);
            let outer = std::mem::replace(&mut candidate.tracks, nested);
            saved_outer_tracks = Some((pc_id, outer));
        }
    }

    let mut outcome = match op {
        "add_track" => {
            let idx = candidate.tracks.len() + 1;
            let tid = candidate.alloc_id();
            candidate.tracks.push(crate::nle::VideoTrack {
                id: tid,
                name: format!("V{idx}"),
                ..crate::nle::VideoTrack::default()
            });
            EditOutcome::success(format!("Added track V{idx}"), vec![tid])
        }
        "add_media_path" => {
            let path = val.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let tid = u64_f("track_id");
            let track_idx = if tid > 0 {
                candidate.tracks.iter().position(|t| t.id == tid).unwrap_or(0)
            } else {
                val.get("track_idx").and_then(|v| v.as_u64()).unwrap_or(0) as usize
            };
            let start_f = u32_f("frame");
            match candidate.add_clip_from_path(
                track_idx,
                path,
                start_f,
                &mut e.nle_video_cache,
                &mut e.nle_image_cache,
            ) {
                Ok(new_id) => EditOutcome::success(format!("Added clip id={new_id}"), vec![new_id]),
                Err(err) => EditOutcome::err(err),
            }
        }
        "split" => split_video_clip(&mut candidate, u64_f("track_id"), u64_f("clip_id"), u32_f("frame")),
        "delete" => delete_clip_lift(&mut candidate, u64_f("track_id"), u64_f("clip_id")),
        "ripple_delete" => ripple_delete_clip(&mut candidate, u64_f("track_id"), u64_f("clip_id")),
        "move" => {
            let target_tid = val.get("target_track_id").and_then(|v| v.as_u64());
            move_clip(&mut candidate, u64_f("track_id"), u64_f("clip_id"), u32_f("new_start"), target_tid)
        }
        "trim" => trim_clip(
            &mut candidate,
            u64_f("track_id"),
            u64_f("clip_id"),
            u32_f("new_start"),
            u32_f("in_frame"),
            u32_f("out_frame"),
        ),
        "unlink" => unlink_clip(&mut candidate, u64_f("track_id"), u64_f("clip_id")),
        "roll" => roll_edit(&mut candidate, u64_f("track_id"), u64_f("left_clip_id"), u64_f("right_clip_id"), i32_f("delta")),
        "slip" => slip_clip(&mut candidate, u64_f("track_id"), u64_f("clip_id"), i32_f("delta")),
        "slide" => slide_clip(&mut candidate, u64_f("track_id"), u64_f("clip_id"), i32_f("delta")),
        "lift" => lift_or_extract_range(&mut candidate, u64_f("track_id"), u32_f("start"), u32_f("end"), false),
        "extract" => lift_or_extract_range(&mut candidate, u64_f("track_id"), u32_f("start"), u32_f("end"), true),
        "rate_stretch" => rate_stretch_clip(&mut candidate, u64_f("track_id"), u64_f("clip_id"), u32_f("target_duration")),
        "set_speed" | "set_clip_speed" => {
            let speed = val.get("speed").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32;
            let preserve_dur = val.get("preserve_timeline_dur").and_then(|v| v.as_bool()).unwrap_or(false);
            set_clip_speed(&mut candidate, u64_f("track_id"), u64_f("clip_id"), speed, preserve_dur)
        }
        "set_reverse" | "set_clip_reverse" => {
            let rev = val.get("reverse").and_then(|v| v.as_bool()).unwrap_or(false);
            set_clip_reverse(&mut candidate, u64_f("track_id"), u64_f("clip_id"), rev)
        }
        "freeze" => freeze_clip_at(&mut candidate, u64_f("track_id"), u64_f("clip_id"), u32_f("frame")),
        "insert" => {
            match serde_json::from_value::<crate::nle::VideoClip>(val.get("clip").cloned().unwrap_or_default()) {
                Ok(mut clip) => {
                    if clip.clip_kind == crate::nle::ClipKind::Media
                        && clip.source_comp_id.is_none()
                        && !clip.path.is_empty()
                    {
                        candidate.ensure_clip_composition(&mut clip);
                    }
                    let outcome = insert_clip(&mut candidate, u64_f("track_id"), clip, u32_f("frame"));
                    if outcome.ok && saved_outer_tracks.is_none() {
                        if let Some(&new_cid) = outcome.created_ids.first() {
                            if let Some(found) = candidate
                                .tracks
                                .iter_mut()
                                .flat_map(|t| t.clips.iter_mut())
                                .find(|c| c.id == new_cid)
                                .cloned()
                            {
                                let mut c_clone = found;
                                if candidate
                                    .attach_linked_audio_for_clip(
                                        &mut c_clone,
                                        e.prefs.editor.link_audio_on_import,
                                        &mut e.nle_video_cache,
                                    )
                                    .is_some()
                                {
                                    if let Some(c_mut) = candidate
                                        .tracks
                                        .iter_mut()
                                        .flat_map(|t| t.clips.iter_mut())
                                        .find(|c| c.id == new_cid)
                                    {
                                        c_mut.sync_group = c_clone.sync_group;
                                    }
                                }
                            }
                        }
                    }
                    outcome
                }
                Err(err) => EditOutcome::err(format!("invalid clip: {err}")),
            }
        }
        "overwrite" => {
            match serde_json::from_value::<crate::nle::VideoClip>(val.get("clip").cloned().unwrap_or_default()) {
                Ok(mut clip) => {
                    if clip.clip_kind == crate::nle::ClipKind::Media
                        && clip.source_comp_id.is_none()
                        && !clip.path.is_empty()
                    {
                        candidate.ensure_clip_composition(&mut clip);
                    }
                    let outcome = overwrite_clip(&mut candidate, u64_f("track_id"), clip, u32_f("frame"));
                    if outcome.ok && saved_outer_tracks.is_none() {
                        if let Some(&new_cid) = outcome.created_ids.first() {
                            if let Some(found) = candidate
                                .tracks
                                .iter_mut()
                                .flat_map(|t| t.clips.iter_mut())
                                .find(|c| c.id == new_cid)
                                .cloned()
                            {
                                let mut c_clone = found;
                                if candidate
                                    .attach_linked_audio_for_clip(
                                        &mut c_clone,
                                        e.prefs.editor.link_audio_on_import,
                                        &mut e.nle_video_cache,
                                    )
                                    .is_some()
                                {
                                    if let Some(c_mut) = candidate
                                        .tracks
                                        .iter_mut()
                                        .flat_map(|t| t.clips.iter_mut())
                                        .find(|c| c.id == new_cid)
                                    {
                                        c_mut.sync_group = c_clone.sync_group;
                                    }
                                }
                            }
                        }
                    }
                    outcome
                }
                Err(err) => EditOutcome::err(format!("invalid clip: {err}")),
            }
        }
        "sanitize_ids" => {
            let warns = sanitize_project_unique_ids(&mut candidate);
            let mut o = EditOutcome::success("Sanitized project IDs", Vec::new());
            o.warnings = warns;
            o
        }
        "set_transition" => {
            let clip_id = u64_f("clip_id");
            let track_idx_opt = val.get("track_idx").and_then(|v| v.as_u64()).map(|v| v as usize);
            let track_id_opt = val.get("track_id").and_then(|v| v.as_u64()).filter(|&id| id > 0);
            let kind_res: Result<TransitionKind, _> = val
                .get("kind")
                .cloned()
                .ok_or_else(|| "missing transition kind".to_string())
                .and_then(|kv| serde_json::from_value::<TransitionKind>(kv).map_err(|e| format!("invalid transition kind: {e}")));
            match kind_res {
                Err(err) => EditOutcome::err(err),
                Ok(kind) => {
                    let handle_policy = val
                        .get("handle_policy")
                        .and_then(|v| v.as_str())
                        .unwrap_or("freeze")
                        .to_string();
                    if !matches!(handle_policy.as_str(), "freeze" | "shorten" | "fade" | "error") {
                        EditOutcome::err(format!("invalid handle_policy '{handle_policy}'"))
                    } else {
                        let glitch_group_res: Result<Option<crate::glitch::GlitchGroup>, String> = match val.get("glitch_group") {
                            Some(gv) if !gv.is_null() => serde_json::from_value(gv.clone())
                                .map(Some)
                                .map_err(|e| format!("invalid glitch_group: {e}")),
                            _ => Ok(None),
                        };
                        match glitch_group_res {
                            Err(err) => EditOutcome::err(err),
                            Ok(glitch_group) => {
                                let duration_frames = val
                                    .get("duration_frames")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(15)
                                    .clamp(1, 600) as u32;
                                let severity = val
                                    .get("severity")
                                    .and_then(|v| v.as_f64())
                                    .unwrap_or(0.65)
                                    .clamp(0.0, 2.0) as f32;
                                let seed = val.get("seed").and_then(|v| v.as_u64()).unwrap_or(42);
                                let angle_deg = val.get("angle_deg").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                                let alignment = val
                                    .get("alignment")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("center")
                                    .to_string();
                                let cell_size = val.get("cell_size").and_then(|v| v.as_f64()).unwrap_or(4.0) as f32;
                                let softness = val.get("softness").and_then(|v| v.as_f64()).unwrap_or(0.04) as f32;
                                let audio_crossfade = val.get("audio_crossfade").and_then(|v| v.as_bool()).unwrap_or(true);
                                let color = val
                                    .get("color")
                                    .and_then(|v| v.as_array())
                                    .filter(|a| a.len() >= 3)
                                    .map(|a| [
                                        a[0].as_u64().unwrap_or(0).clamp(0, 255) as u8,
                                        a[1].as_u64().unwrap_or(0).clamp(0, 255) as u8,
                                        a[2].as_u64().unwrap_or(0).clamp(0, 255) as u8,
                                    ])
                                    .unwrap_or([0, 0, 0]);
                                let tr = crate::transitions::ClipTransition {
                                    kind,
                                    duration_frames,
                                    alignment,
                                    angle_deg,
                                    cell_size,
                                    softness,
                                    seed,
                                    color,
                                    audio_crossfade,
                                    severity,
                                    handle_policy,
                                    glitch_group,
                                };
                                let clip_opt = if let Some(tidx) = track_idx_opt {
                                    candidate
                                        .tracks
                                        .get_mut(tidx)
                                        .and_then(|t| t.clips.iter_mut().find(|c| c.id == clip_id))
                                } else if let Some(tid) = track_id_opt {
                                    candidate
                                        .tracks
                                        .iter_mut()
                                        .find(|t| t.id == tid)
                                        .and_then(|t| t.clips.iter_mut().find(|c| c.id == clip_id))
                                } else {
                                    candidate
                                        .tracks
                                        .iter_mut()
                                        .flat_map(|t| t.clips.iter_mut())
                                        .find(|c| c.id == clip_id)
                                };
                                if let Some(clip) = clip_opt {
                                    clip.transition_in = Some(tr);
                                    EditOutcome::success(
                                        format!("Set {} transition on clip {}", kind.label(), clip_id),
                                        vec![clip_id],
                                    )
                                } else {
                                    EditOutcome::err(format!("Clip id={} not found for set_transition", clip_id))
                                }
                            }
                        }
                    }
                }
            }
        }
        "remove_transition" => {
            let clip_id = u64_f("clip_id");
            let track_idx_opt = val.get("track_idx").and_then(|v| v.as_u64()).map(|v| v as usize);
            let track_id_opt = val.get("track_id").and_then(|v| v.as_u64()).filter(|&id| id > 0);
            let clip_opt = if let Some(tidx) = track_idx_opt {
                candidate
                    .tracks
                    .get_mut(tidx)
                    .and_then(|t| t.clips.iter_mut().find(|c| c.id == clip_id))
            } else if let Some(tid) = track_id_opt {
                candidate
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == tid)
                    .and_then(|t| t.clips.iter_mut().find(|c| c.id == clip_id))
            } else {
                candidate
                    .tracks
                    .iter_mut()
                    .flat_map(|t| t.clips.iter_mut())
                    .find(|c| c.id == clip_id)
            };
            if let Some(clip) = clip_opt {
                clip.transition_in = None;
                EditOutcome::success(format!("Removed transition on clip {}", clip_id), vec![clip_id])
            } else {
                EditOutcome::err(format!("Clip id={} not found for remove_transition", clip_id))
            }
        }
        _ => EditOutcome::err(format!("Unknown NLE command '{op}'")),
    };

    if let Some((pc_id, outer_tracks)) = saved_outer_tracks {
        let proj_rate = candidate.project_rate();
        let nested_max_end = tracks_max_end_frame(&candidate.tracks, proj_rate);
        let edited_nested = std::mem::replace(&mut candidate.tracks, outer_tracks);
        if let Some(pc) = find_clip_in_tracks_mut(&mut candidate.tracks, pc_id) {
            pc.nested_tracks = edited_nested;
            if nested_max_end > 0 {
                let min_out = pc.in_frame.saturating_add(nested_max_end);
                if min_out > pc.out_frame {
                    pc.out_frame = min_out;
                }
                if min_out > pc.source_frames {
                    pc.source_frames = min_out;
                }
            }
        }
    }

    if outcome.ok {
        e.undo_history.push_before_edit(op, &e.config, &e.nle);
        e.nle = candidate;
        if e.nle.has_clips() {
            e.has_user_media = true;
            e.is_video = true;
        }
        e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
        e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
        e.audio_tracks_rev = e.audio_tracks_rev.wrapping_add(1);
        e.cached_nle_raw = None;
        e.cached_audio_analysis = None;
        e.temporal_history.clear();
        e.render_now();
    }
    outcome.revision = e.undo_history.revision;
    string_to_c(serde_json::to_string(&outcome).unwrap_or_else(|_| "{}".into()))
}

#[no_mangle]
pub extern "C" fn ds_get_presets_v2_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else { return string_to_c("[]".into()); };
    let (presets, warnings) = load_all_presets(&e.user_preset_dir);
    #[derive(Serialize)]
    struct PresetListReply {
        presets: Vec<PresetRecord>,
        warnings: Vec<String>,
        user_dir: String,
    }
    let reply = PresetListReply {
        presets,
        warnings,
        user_dir: e.user_preset_dir.display().to_string(),
    };
    string_to_c(serde_json::to_string(&reply).unwrap_or_else(|_| "{}".into()))
}

#[no_mangle]
pub extern "C" fn ds_toggle_preset_favorite(engine: *mut DitherEngine, id_ptr: *const c_char) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return -1; };
    let Some(pid) = cstr_to_str(id_ptr) else { return -1; };
    let dir = if e.user_preset_dir.as_os_str().is_empty() {
        default_user_preset_dir()
    } else {
        e.user_preset_dir.clone()
    };
    match crate::preset_store::toggle_favorite_preset_in_dir(&dir, pid) {
        Ok(true) => 1,
        Ok(false) => 0,
        Err(_) => -1,
    }
}

#[no_mangle]
pub extern "C" fn ds_save_preset_v2_json(engine: *mut DitherEngine, json_ptr: *const c_char) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let Some(raw) = cstr_to_str(json_ptr) else {
        return string_to_c("{\"ok\":false,\"error\":\"null json\"}".into());
    };
    match serde_json::from_str::<PresetRecord>(raw) {
        Ok(rec) => match save_user_preset_to_dir(&e.user_preset_dir, &rec) {
            Ok(p) => string_to_c(
                serde_json::json!({"ok": true, "path": p.display().to_string(), "preset_id": rec.preset_id}).to_string(),
            ),
            Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
        },
        Err(err) => string_to_c(serde_json::json!({"ok": false, "error": format!("parse preset: {err}")}).to_string()),
    }
}

#[no_mangle]
pub extern "C" fn ds_delete_preset_v2(engine: *mut DitherEngine, id_ptr: *const c_char) -> c_int {
    let Some(e) = (unsafe { engine.as_ref() }) else { return 0; };
    let Some(pid) = cstr_to_str(id_ptr) else { return 0; };
    match delete_user_preset_from_dir(&e.user_preset_dir, pid) {
        Ok(true) => 1,
        _ => 0,
    }
}

#[no_mangle]
pub extern "C" fn ds_parse_preset_json(json_ptr: *const c_char) -> *mut c_char {
    let Some(raw) = cstr_to_str(json_ptr) else {
        return string_to_c("{\"ok\":false,\"error\":\"null json\"}".into());
    };
    match parse_preset_json(raw) {
        Ok((preset, warnings)) => {
            string_to_c(serde_json::json!({"ok": true, "preset": preset, "warnings": warnings}).to_string())
        }
        Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
    }
}

/// Evaluate a v2 `PresetRecord` with all macro bindings and assign fresh monotonic IDs
/// above `e.nle.next_id` so preview, apply, and CLI produce 100% identical effect stages (QA-011).
#[no_mangle]
pub extern "C" fn ds_instantiate_preset_v2_json(
    engine: *mut DitherEngine,
    preset_json: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let Some(raw) = cstr_to_str(preset_json) else {
        return string_to_c("{\"ok\":false,\"error\":\"null json\"}".into());
    };
    let preset: PresetRecord = match serde_json::from_str(raw) {
        Ok(p) => p,
        Err(err) => {
            return string_to_c(
                serde_json::json!({"ok": false, "error": format!("parse preset: {err}")}).to_string(),
            );
        }
    };
    let layers = match instantiate_preset_v2(&preset, &mut e.nle) {
        Ok(l) => l,
        Err(err) => {
            return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string());
        }
    };
    string_to_c(
        serde_json::json!({
            "ok": true,
            "layers": layers,
            "next_id": e.nle.next_id,
        })
        .to_string(),
    )
}

/// Probe real audio stream metadata (duration, sample rate, channels) via `ffprobe` (QA-019).
#[no_mangle]
pub extern "C" fn ds_probe_audio_json(path_ptr: *const c_char) -> *mut c_char {
    let Some(path) = cstr_to_str(path_ptr) else {
        return string_to_c("{\"ok\":false,\"has_audio\":false,\"duration_sec\":0,\"error\":\"null path\"}".into());
    };
    let info = probe_audio_info(path);
    string_to_c(serde_json::to_string(&info).unwrap_or_else(|_| "{\"ok\":false}".into()))
}

/// Isolated Preset Lab renderer: renders any draft `PresetRecord` on either the studio test chart
/// or the currently loaded image WITHOUT modifying `self.config` or `self.nle` (Doc 3 §4.2, P15!).
#[no_mangle]
pub extern "C" fn ds_render_preset_draft(
    engine: *mut DitherEngine,
    preset_json: *const c_char,
    use_current_image: c_int,
    w: u32,
    h: u32,
    dst_ptr: *mut u8,
    dst_len: usize,
) -> c_int {
    let Some(e) = (unsafe { engine.as_ref() }) else { return 0; };
    let Some(raw) = cstr_to_str(preset_json) else { return 0; };
    if dst_ptr.is_null() { return 0; }
    let Ok(preset) = serde_json::from_str::<PresetRecord>(raw) else { return 0; };

    let pw = w.clamp(64, 960);
    let ph = h.clamp(64, 960);
    let need = (pw as usize) * (ph as usize) * 4;
    if dst_len < need { return 0; }

    // QA-031: In Video workspace, preview the ACTUAL current video timeline frame (`orig_matched_rgba`
    // at `e.current_frame` & project FPS) instead of the Image workspace's studio sphere chart!
    let use_video_frame = use_current_image != 0
        && e.workspace_mode == 1
        && !e.orig_matched_rgba.is_empty()
        && e.out_w > 0
        && e.out_h > 0;

    let src = if use_video_frame {
        if e.out_w == pw && e.out_h == ph {
            e.orig_matched_rgba.clone()
        } else {
            crate::compositor::transform_rgba_to_canvas(
                &e.orig_matched_rgba,
                e.out_w,
                e.out_h,
                pw,
                ph,
                &crate::compositor::Transform2D::default(),
            )
        }
    } else if use_current_image != 0 && !e.src_rgba.is_empty() && e.src_w > 0 && e.src_h > 0 {
        if e.src_w == pw && e.src_h == ph {
            e.src_rgba.clone()
        } else {
            crate::compositor::transform_rgba_to_canvas(
                &e.src_rgba,
                e.src_w,
                e.src_h,
                pw,
                ph,
                &crate::compositor::Transform2D::default(),
            )
        }
    } else {
        generate_test_image(pw, ph)
    };

    let layers = preset.evaluate_stages_with_macros();
    let (frame_i, fps_v, is_vid) = if use_video_frame {
        (e.current_frame, e.nle.project_rate().to_f64(), true)
    } else {
        (0, 30.0, false)
    };
    let ctx = RenderContext::for_frame(frame_i, fps_v, pw, ph);
    let rendered = if layers.is_empty() {
        src
    } else {
        apply_effect_layers_v2(
            &src,
            pw,
            ph,
            &ctx,
            is_vid,
            &RenderConfig::default(),
            &layers,
            e.custom_pattern.as_ref(),
            None,
        )
    };
    if rendered.len() != need { return 0; }
    unsafe {
        std::ptr::copy_nonoverlapping(rendered.as_ptr(), dst_ptr, need);
    }
    1
}

/// Isolated Preset Lab renderer at an explicit `frame_idx` using a fresh temporary
/// `LayerHistoryStore` (NEVER mutates live editor `temporal_history`! `GLT-053`),
/// enabling deterministic Clean / Peak / Recovery contact sheets.
#[no_mangle]
pub extern "C" fn ds_render_preset_draft_at_frame(
    engine: *mut DitherEngine,
    preset_json: *const c_char,
    use_current_image: c_int,
    frame_idx: u32,
    w: u32,
    h: u32,
    dst_ptr: *mut u8,
    dst_len: usize,
) -> c_int {
    let Some(e) = (unsafe { engine.as_ref() }) else { return 0; };
    let Some(raw) = cstr_to_str(preset_json) else { return 0; };
    if dst_ptr.is_null() { return 0; }
    let Ok(preset) = serde_json::from_str::<PresetRecord>(raw) else { return 0; };

    let pw = w.clamp(64, 960);
    let ph = h.clamp(64, 960);
    let need = (pw as usize) * (ph as usize) * 4;
    if dst_len < need { return 0; }

    let use_video_frame = use_current_image != 0
        && e.workspace_mode == 1
        && !e.orig_matched_rgba.is_empty()
        && e.out_w > 0
        && e.out_h > 0;

    let src = if use_video_frame {
        if e.out_w == pw && e.out_h == ph {
            e.orig_matched_rgba.clone()
        } else {
            crate::compositor::transform_rgba_to_canvas(
                &e.orig_matched_rgba,
                e.out_w,
                e.out_h,
                pw,
                ph,
                &crate::compositor::Transform2D::default(),
            )
        }
    } else if use_current_image != 0 && !e.src_rgba.is_empty() && e.src_w > 0 && e.src_h > 0 {
        if e.src_w == pw && e.src_h == ph {
            e.src_rgba.clone()
        } else {
            crate::compositor::transform_rgba_to_canvas(
                &e.src_rgba,
                e.src_w,
                e.src_h,
                pw,
                ph,
                &crate::compositor::Transform2D::default(),
            )
        }
    } else {
        generate_test_image(pw, ph)
    };

    let layers = preset.evaluate_stages_with_macros();
    let fps_v = if e.workspace_mode == 1 {
        e.nle.project_rate().to_f64()
    } else {
        30.0
    };
    let ctx = RenderContext::for_frame(frame_idx, fps_v, pw, ph);
    let mut temp_history = LayerHistoryStore::default();
    let rendered = if layers.is_empty() {
        src
    } else {
        apply_effect_layers_v2(
            &src,
            pw,
            ph,
            &ctx,
            true,
            &RenderConfig::default(),
            &layers,
            e.custom_pattern.as_ref(),
            Some(&mut temp_history),
        )
    };
    if rendered.len() != need { return 0; }
    unsafe {
        std::ptr::copy_nonoverlapping(rendered.as_ptr(), dst_ptr, need);
    }
    1
}

/// Render live Scope RGBA buffer (0=Histogram, 1=LumaWaveform, 2=RgbParade, 3=Vectorscope).
#[no_mangle]
pub extern "C" fn ds_render_scope_rgba(
    engine: *mut DitherEngine,
    kind_idx: c_int,
    w: u32,
    h: u32,
    dst_ptr: *mut u8,
    dst_len: usize,
) -> c_int {
    let Some(e) = (unsafe { engine.as_ref() }) else { return 0; };
    if dst_ptr.is_null() { return 0; }
    let sw = w.clamp(64, 512);
    let sh = h.clamp(48, 384);
    let need = (sw as usize) * (sh as usize) * 4;
    if dst_len < need { return 0; }
    let kind = match kind_idx {
        1 => ScopeKind::LumaWaveform,
        2 => ScopeKind::RgbParade,
        3 => ScopeKind::Vectorscope,
        _ => ScopeKind::Histogram,
    };
    let buf = render_scope_rgba(&e.out_rgba, e.out_w, e.out_h, sw, sh, kind);
    if buf.len() != need { return 0; }
    unsafe {
        std::ptr::copy_nonoverlapping(buf.as_ptr(), dst_ptr, need);
    }
    1
}

#[no_mangle]
pub extern "C" fn ds_format_timecode(frame: u32, fps_rat: *const c_char, drop_frame: c_int) -> *mut c_char {
    let rat = cstr_to_str(fps_rat).and_then(Rate::parse_rational).unwrap_or_default();
    string_to_c(format_smpte_timecode(frame as u64, rat, drop_frame != 0))
}

#[no_mangle]
pub extern "C" fn ds_parse_timecode(tc_ptr: *const c_char, fps_rat: *const c_char) -> i64 {
    let Some(tc) = cstr_to_str(tc_ptr) else { return -1; };
    let rat = cstr_to_str(fps_rat).and_then(Rate::parse_rational).unwrap_or_default();
    parse_smpte_timecode(tc, rat).map(|f| f as i64).unwrap_or(-1)
}

#[no_mangle]
pub extern "C" fn ds_get_audio_peaks_json(engine: *mut DitherEngine, path_ptr: *const c_char) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else { return string_to_c("[]".into()); };
    let Some(path) = cstr_to_str(path_ptr) else { return string_to_c("[]".into()); };
    if !e.audio_cache.contains_key(path) {
        if let Ok(buf) = decode_audio_pcm_48k(path) {
            e.audio_cache.insert(path.to_string(), buf);
        }
    }
    let peaks = e
        .audio_cache
        .get(path)
        .map(|b| b.peaks.clone())
        .unwrap_or_default();
    string_to_c(serde_json::to_string(&peaks).unwrap_or_else(|_| "[]".into()))
}

#[derive(Deserialize)]
struct EnqueueExportReq {
    label: Option<String>,
    output_path: String,
    #[serde(default)]
    profile: ExportProfileId,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
    #[serde(default)]
    fps: f64,
    #[serde(default)]
    start_frame: u32,
    #[serde(default)]
    end_frame: u32,
    #[serde(default = "default_true_ffi")]
    keep_audio: bool,
    #[serde(default = "default_crf_ffi")]
    crf: u32,
    /// "sequence" | "composition" | "loop" | "precomp" (ST-11 unified Deliver queue)
    #[serde(default)]
    source_mode: String,
    /// Optional target Pre-Comp clip ID for isolated Pre-Comp rendering (ignores all outer tracks & Master FX)
    #[serde(default)]
    precomp_clip_id: Option<u64>,
    /// "fit" | "fill" | "crop" | "stretch"
    #[serde(default)]
    fit_mode: String,
    /// "smooth" | "nearest"
    #[serde(default)]
    sampling: String,
    /// Optional per-job hardware encoder override ("auto" | "cpu")
    #[serde(default)]
    hardware_encoder: Option<String>,
    /// Explicit transparent background toggle (preserves alpha on alpha-capable profiles)
    #[serde(default)]
    transparent_background: Option<bool>,
}
fn default_true_ffi() -> bool { true }
fn default_crf_ffi() -> u32 { 18 }

#[no_mangle]
pub extern "C" fn ds_enqueue_export_json(engine: *mut DitherEngine, req_ptr: *const c_char) -> u64 {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let Some(raw) = cstr_to_str(req_ptr) else { return 0; };
    let Ok(req) = serde_json::from_str::<EnqueueExportReq>(raw) else { return 0; };
    e.sync_active_comp_to_registry();

    let use_precomp_snapshot = req.source_mode == "precomp" || req.precomp_clip_id.is_some();
    let use_comp_snapshot = !use_precomp_snapshot
        && (req.source_mode == "composition"
            || req.source_mode == "loop"
            || (!e.nle.has_clips() && e.nle.image_doc.is_some()));

    let (snapshot_nle, def_w, def_h, def_fps, def_end, auto_precomp_label) = if use_precomp_snapshot {
        let Some(pc_id) = req.precomp_clip_id.filter(|&id| id > 0) else {
            return 0;
        };
        let Some(pc) = find_clip_in_tracks_ref(&e.nle.tracks, pc_id).cloned() else {
            return 0;
        };
        // Strictly isolated Pre-Comp snapshot: ONLY nested tracks/clips/FX inside `pc` —
        // zero outer tracks, zero outer Adjustment layers, zero outer Master FX, zero outer audio!
        let mut temp = e.nle.clone();
        temp.tracks = pc.nested_tracks.clone();
        temp.effect_layers.clear();
        temp.audio_tracks.clear();
        temp.work_in = None;
        temp.work_out = None;
        temp.loop_work_area = false;
        let pc_dur = tracks_max_end_frame(&temp.tracks, temp.project_rate())
            .max(pc.out_frame.saturating_sub(pc.in_frame))
            .max(1);
        let cw = e.nle.width.max(16);
        let ch = e.nle.height.max(16);
        let cfps = e.nle.fps.max(1.0);
        let pc_name = if pc.name.trim().is_empty() {
            format!("Pre-Comp #{}", pc.id)
        } else {
            pc.name.clone()
        };
        (temp, cw, ch, cfps, pc_dur, Some(pc_name))
    } else if use_comp_snapshot {
        let mut temp = e.nle.clone();
        let comp_id = temp
            .active_comp_id
            .clone()
            .or_else(|| temp.image_doc.as_ref().map(|d| d.comp_id.clone()))
            .unwrap_or_else(|| "comp-main".into());
        let (cw, ch, cfps, cdur) = temp
            .image_doc
            .as_ref()
            .map(|d| {
                let (fps, dur) = d
                    .timing
                    .as_ref()
                    .map(|t| (t.fps(), t.duration_frames.max(2)))
                    .unwrap_or((temp.fps, 150));
                (d.canvas_width.max(e.out_w).max(16), d.canvas_height.max(e.out_h).max(16), fps, dur)
            })
            .unwrap_or((e.out_w.max(16), e.out_h.max(16), temp.fps, 150));
        temp.width = (cw / 2).max(1) * 2;
        temp.height = (ch / 2).max(1) * 2;
        temp.fps = cfps;
        temp.tracks.clear();
        temp.add_video_track();
        temp.effect_layers.clear();
        let _ = temp.add_composition_clip(0, &comp_id, 0, cdur, "editable", &e.source_path, None);
        (temp, cw, ch, cfps, cdur, None)
    } else {
        (
            e.nle.clone(),
            e.nle.width,
            e.nle.height,
            e.nle.fps,
            e.nle.total_frames().max(1),
            None,
        )
    };

    let w = if req.width >= 16 { req.width } else { def_w };
    let h = if req.height >= 16 { req.height } else { def_h };
    let fps = if req.fps >= 1.0 { req.fps } else { def_fps };
    let end_f = if req.end_frame > req.start_frame {
        req.end_frame
    } else {
        def_end
    };
    let lbl = req.label.or(auto_precomp_label).unwrap_or_else(|| {
        std::path::Path::new(&req.output_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Export Job")
            .to_string()
    });
    let jid = e.export_queue.enqueue_with_framing(
        lbl,
        req.output_path,
        req.profile,
        &snapshot_nle,
        &e.config,
        e.custom_pattern.as_ref(),
        w,
        h,
        fps,
        req.fit_mode,
        req.sampling,
        req.start_frame,
        end_f,
        req.keep_audio && !use_comp_snapshot,
        req.crf,
        e.undo_history.revision,
        req.hardware_encoder.as_deref(),
    );
    e.export_queue.set_job_source_mode(
        jid,
        if use_precomp_snapshot {
            "precomp"
        } else if req.source_mode == "loop" {
            "loop"
        } else {
            "sequence"
        },
    );
    if use_precomp_snapshot {
        e.export_queue.set_job_precomp_clip_id(jid, req.precomp_clip_id);
    }
    let want_alpha = req.transparent_background.unwrap_or_else(|| {
        req.profile.is_alpha_dedicated()
            || (req.profile.supports_alpha() && snapshot_nle.transparent_stage)
    });
    e.export_queue.set_job_transparent_background(jid, want_alpha);
    jid
}

#[no_mangle]
pub extern "C" fn ds_get_export_queue_json(engine: *mut DitherEngine) -> *mut c_char {
    ffi_catch_json("[]", || {
        let Some(e) = (unsafe { engine.as_mut() }) else { return string_to_c("[]".into()); };
        e.export_queue.poll_and_advance();
        string_to_c(serde_json::to_string(&e.export_queue.summaries()).unwrap_or_else(|_| "[]".into()))
    })
}

#[no_mangle]
pub extern "C" fn ds_cancel_export_job(engine: *mut DitherEngine, job_id: u64) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    if e.export_queue.cancel_job(job_id) { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn ds_clear_finished_exports(engine: *mut DitherEngine) {
    let Some(e) = (unsafe { engine.as_mut() }) else { return; };
    e.export_queue.clear_finished();
}

// ===========================================================================
// Studio v3 FFI Services: Unified `.dith` Persistence, Autosave & Crash Recovery,
// Recent Projects, Preferences, Shared Compositions, Motion & Loop Validation,
// Scoped Palette Extraction, Source Monitor Preview & Image Deliver Export
// ===========================================================================

#[derive(Deserialize)]
#[serde(default)]
struct NewProjectTemplateReq {
    template: String,
    title: String,
    width: Option<u32>,
    height: Option<u32>,
    fps_num: Option<u32>,
    fps_den: Option<u32>,
    fps_rational: Option<String>,
    duration_frames: Option<u32>,
    workspace: String,
    transparent_bg: bool,
    load_sample: bool,
}

impl Default for NewProjectTemplateReq {
    fn default() -> Self {
        Self {
            template: "blank".into(),
            title: "Untitled".into(),
            width: None,
            height: None,
            fps_num: None,
            fps_den: None,
            fps_rational: None,
            duration_frames: None,
            workspace: "image".into(),
            transparent_bg: true,
            load_sample: false,
        }
    }
}

#[no_mangle]
pub extern "C" fn ds_new_project_from_template(
    engine: *mut DitherEngine,
    req_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let req: NewProjectTemplateReq = cstr_to_str(req_ptr)
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();

    // Cleanly close current project back to fresh empty Welcome/Home state (discarding unsaved state after user confirmation)
    if req.template == "close" {
        e.recovery.mark_clean_exit();
        let mut nle = NleProject::default();
        nle.project_id = generate_project_id();
        nle.image_stack_mode = ImageStackMode::ExplicitStack;
        let (bw, bh) = (1280u32, 720u32);
        e.clear_high_bitdepth_source();
        e.src_rgba = blank_canvas_rgba(bw, bh, [18, 20, 26, 255]);
        e.src_w = bw;
        e.src_h = bh;
        e.source_path.clear();
        e.nle = nle;
        e.config = RenderConfig::default();
        e.workspace_mode = 0;
        e.is_video = false;
        e.video_info = None;
        e.preview_stream = None;
        e.clear_session_media_caches();
        e.undo_history = UndoHistory::default();
        e.current_frame = 0;
        e.project_path.clear();
        e.missing_media.clear();
        e.has_user_media = false;
        e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
        e.saved_state_rev = e.nle_state_rev;
        e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
        e.audio_tracks_rev = e.audio_tracks_rev.wrapping_add(1);
        e.recovery = RecoverySession::new(&e.state_dir, &e.nle.project_id, &e.nle.title, "");
        e.last_error.clear();
        e.render_now();
        return string_to_c(
            serde_json::json!({
                "ok": true,
                "project_id": e.nle.project_id,
                "title": e.nle.title,
                "workspace": "home",
            })
            .to_string(),
        );
    }

    let (dw, dh, dfn, dfd, ddur, target_ws, tpl_title) = match req.template.as_str() {
        "retro_pixel" => (1080, 1080, 30, 1, 150, "image", "Retro Pixel Art"),
        "riso_poster" => (1200, 1600, 30, 1, 150, "image", "Risograph Poster"),
        "spectral_art" => (1600, 1000, 30, 1, 150, "image", "Spectral Line Art"),
        "phosphor_loop" => (1080, 1080, 30, 1, 150, "motion", "Traveling Phosphor Loop"),
        "vertical_short" => (1080, 1920, 30, 1, 150, "video", "Vertical Short"),
        "wide_video" => (1920, 1080, 30, 1, 300, "video", "Widescreen Video"),
        "analog_title" => (1920, 1080, 30, 1, 150, "motion", "Analog Title Card"),
        _ => (
            1920,
            1080,
            30,
            1,
            150,
            if req.workspace.is_empty() { "image" } else { req.workspace.as_str() },
            if req.title.is_empty() { "Untitled" } else { req.title.as_str() },
        ),
    };
    let w = (req.width.unwrap_or(dw).clamp(64, 4096) / 2).max(1) * 2;
    let h = (req.height.unwrap_or(dh).clamp(64, 4096) / 2).max(1) * 2;
    let (rat_num, rat_den) = req
        .fps_rational
        .as_deref()
        .and_then(|s| {
            let mut parts = s.trim().split('/');
            let n = parts.next()?.trim().parse::<u32>().ok()?;
            let d = parts.next().and_then(|x| x.trim().parse::<u32>().ok()).unwrap_or(1);
            if n > 0 && d > 0 { Some((n, d)) } else { None }
        })
        .map(|(n, d)| (Some(n), Some(d)))
        .unwrap_or((None, None));
    let fps_num = req.fps_num.or(rat_num).unwrap_or(dfn).max(1);
    let fps_den = req.fps_den.or(rat_den).unwrap_or(dfd).max(1);
    let dur = req.duration_frames.unwrap_or(ddur).max(2);
    let fps = (fps_num as f64) / (fps_den as f64);

    let mut nle = NleProject::default();
    nle.project_id = generate_project_id();
    nle.title = if !req.title.is_empty() && req.title != "Untitled" {
        req.title.clone()
    } else {
        tpl_title.to_string()
    };
    nle.width = w;
    nle.height = h;
    nle.fps = fps;
    nle.fps_rational = format!("{fps_num}/{fps_den}");
    nle.lock_canvas = true;
    nle.image_stack_mode = ImageStackMode::ExplicitStack;
    nle.transparent_stage = req.transparent_bg;

    // Prepare starter buffer (sample only if requested or generative template, otherwise clean canvas)
    e.clear_high_bitdepth_source();
    let bg_color = if req.transparent_bg { [0, 0, 0, 0] } else { [0, 0, 0, 255] };
    if req.load_sample {
        e.src_rgba = generate_test_image(w.min(1280), h.min(1280));
        e.src_w = w.min(1280);
        e.src_h = h.min(1280);
        e.source_path = format!("<Studio Sample {}x{}>", e.src_w, e.src_h);
    } else {
        e.src_rgba = blank_canvas_rgba(w.min(1280), h.min(1280), bg_color);
        e.src_w = w.min(1280);
        e.src_h = h.min(1280);
        e.source_path.clear();
    }

    let mut doc = ImageDocument {
        id: nle.alloc_id(),
        comp_id: "comp-main".into(),
        name: nle.title.clone(),
        canvas_width: w,
        canvas_height: h,
        background_rgba: bg_color,
        stack_mode: ImageStackMode::ExplicitStack,
        timing: if target_ws == "motion" || req.template == "phosphor_loop" || req.template == "analog_title" {
            Some(CompositionTiming {
                fps_num,
                fps_den,
                duration_frames: dur,
            })
        } else {
            None
        },
        layers: Vec::new(),
        master_fx: Vec::new(),
        next_id: 20,
    };

    // Starter template curated non-destructive layers (real editable layers, zero magic hidden state!)
    match req.template.as_str() {
        "retro_pixel" => {
            let mut l = ImageLayer {
                id: doc.alloc_id(),
                name: "Artwork".into(),
                content: ImageLayerContent::Gradient {
                    angle_deg: 135.0,
                    stops: crate::render_core::floral_spectral_stops(),
                    radial: false,
                },
                ..ImageLayer::default()
            };
            let mut d = EffectLayer::new(nle.alloc_id(), EffectKind::Dither);
            let mut dc = RenderConfig::default();
            dc.dither.algorithm = Algorithm::Bayer4;
            dc.adjust.pixel_scale = 3;
            dc.palette.preset_id = "pico8".into();
            d.dither_config = Some(dc);
            l.effects.push(d);
            doc.layers.push(l);
        }
        "riso_poster" => {
            let mut l = ImageLayer {
                id: doc.alloc_id(),
                name: "Paper Base".into(),
                content: ImageLayerContent::Solid { color: [244, 238, 224, 255] },
                ..ImageLayer::default()
            };
            let mut g = EffectLayer::new(nle.alloc_id(), EffectKind::FilmGrain);
            g.params.insert("amount".into(), 0.24);
            l.effects.push(g);
            let txt = ImageLayer {
                id: doc.alloc_id(),
                name: "Title".into(),
                content: ImageLayerContent::Text {
                    text: "DITHERALL".into(),
                    font_family: String::new(),
                    color: [220, 48, 72, 255],
                    size_px: 88.0,
                    align: "center".into(),
                    tracking_px: 2.0,
                    line_spacing: 1.2,
                    outline_px: 0.0,
                    outline_color: [0, 0, 0, 255],
                    shadow_px: 0.0,
                    bg_color: [0, 0, 0, 0],
                },
                ..ImageLayer::default()
            };
            doc.layers.push(l);
            doc.layers.push(txt);
        }
        "spectral_art" | "phosphor_loop" => {
            let mut l = ImageLayer {
                id: doc.alloc_id(),
                name: "Spectral Field".into(),
                content: ImageLayerContent::Generator {
                    kind: GeneratorKind::RadialEdge,
                    seed: 42,
                    scale: 16.0,
                    phase_turns: 0.0,
                    speed_hz: 0.0,
                    params: HashMap::new(),
                    string_params: HashMap::new(),
                },
                ..ImageLayer::default()
            };
            let mut d = EffectLayer::new(nle.alloc_id(), EffectKind::Dither);
            let mut dc = RenderConfig::default();
            dc.dither.algorithm = Algorithm::SpectralPhosphor;
            dc.dither.spectral = Some(SpectralSettings::preset_floral_spectral());
            d.dither_config = Some(dc);
            if req.template == "phosphor_loop" {
                if let Some(mp) = builtin_motion_presets(dur, 1)
                    .into_iter()
                    .find(|p| p.id == "traveling_phosphor")
                {
                    d.animated_channels = crate::animation::filter_preset_channels_for_layer(&mp, &d);
                }
            }
            l.effects.push(d);
            doc.layers.push(l);
        }
        "analog_title" => {
            let bg = ImageLayer {
                id: doc.alloc_id(),
                name: "Backdrop".into(),
                content: ImageLayerContent::Solid { color: [10, 14, 18, 255] },
                ..ImageLayer::default()
            };
            let title = ImageLayer {
                id: doc.alloc_id(),
                name: "Title Card".into(),
                content: ImageLayerContent::Text {
                    text: "SIGNAL ONLINE".into(),
                    font_family: String::new(),
                    color: [160, 255, 226, 255],
                    size_px: 72.0,
                    align: "center".into(),
                    tracking_px: 4.0,
                    line_spacing: 1.2,
                    outline_px: 0.0,
                    outline_color: [0, 0, 0, 255],
                    shadow_px: 2.0,
                    bg_color: [0, 0, 0, 0],
                },
                ..ImageLayer::default()
            };
            let mut crt = EffectLayer::new(nle.alloc_id(), EffectKind::CrtScanlines);
            crt.params.insert("intensity".into(), 0.55);
            if let Some(mp) = builtin_motion_presets(dur, 1)
                .into_iter()
                .find(|p| p.id == "crt_roll")
            {
                crt.animated_channels = crate::animation::filter_preset_channels_for_layer(&mp, &crt);
            }
            doc.layers.push(bg);
            doc.layers.push(title);
            doc.master_fx.push(crt);
        }
        _ => {
            // Blank composition with one clean layer (no automatic dithering)
            let bg_id = doc.alloc_id();
            doc.layers.push(ImageLayer {
                id: bg_id,
                name: "Background".into(),
                content: if req.load_sample {
                    ImageLayerContent::PrimaryMedia
                } else {
                    ImageLayerContent::Solid { color: bg_color }
                },
                ..ImageLayer::default()
            });
        }
    }

    nle.image_doc = Some(doc.clone());
    nle.image_doc_enabled = true;
    nle.compositions = vec![doc];
    nle.active_comp_id = Some("comp-main".into());
    let mut created_clip_id: Option<u64> = None;
    if target_ws == "motion" {
        nle.work_in = Some(0);
        nle.work_out = Some(dur);
        nle.loop_work_area = true;
        if let Ok(cid) = nle.add_composition_clip(0, "comp-main", 0, dur, "editable", "", None) {
            created_clip_id = Some(cid);
        }
    }

    let is_video_ws = target_ws == "video" || target_ws == "motion";
    e.nle = nle;
    e.config = RenderConfig::default();
    e.workspace_mode = if is_video_ws { 1 } else { 0 };
    e.is_video = is_video_ws;
    e.video_info = None;
    e.preview_stream = None;
    e.clear_session_media_caches();
    e.clear_high_bitdepth_source();
    e.undo_history = UndoHistory::default();
    e.current_frame = 0;
    e.project_path.clear();
    e.missing_media.clear();
    e.has_user_media = true;
    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
    e.saved_state_rev = e.nle_state_rev;
    e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
    e.audio_tracks_rev = e.audio_tracks_rev.wrapping_add(1);
    e.recovery = RecoverySession::new(&e.state_dir, &e.nle.project_id, &e.nle.title, "");
    e.last_error.clear();
    e.render_now();

    string_to_c(
        serde_json::json!({
            "ok": true,
            "workspace": target_ws,
            "comp_id": "comp-main",
            "clip_id": created_clip_id,
            "title": e.nle.title,
            "width": w,
            "height": h,
            "fps": fps,
            "duration_frames": dur,
        })
        .to_string(),
    )
}

#[no_mangle]
pub extern "C" fn ds_save_project_dith(
    engine: *mut DitherEngine,
    path_ptr: *const c_char,
    workspace_tab_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let Some(raw_path) = cstr_to_str(path_ptr) else {
        return string_to_c("{\"ok\":false,\"error\":\"null path\"}".into());
    };
    let ws = cstr_to_str(workspace_tab_ptr).unwrap_or("image");
    let path_str = if raw_path.ends_with(".dith") || raw_path.ends_with(".undither") {
        raw_path.to_string()
    } else {
        format!("{raw_path}.dith")
    };
    let candidate_title = std::path::Path::new(&path_str)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| e.nle.title.clone());
    // S04-012: Build candidate manifest locally — NEVER mutate live title/path/recents before atomic write succeeds!
    let mut manifest = e.build_dith_manifest(ws);
    manifest.title = candidate_title.clone();
    manifest.nle.title = candidate_title.clone();
    match save_dith_atomic(std::path::Path::new(&path_str), &manifest) {
        Ok(receipt) => {
            e.nle.title = candidate_title;
            e.project_path = path_str.clone();
            e.saved_state_rev = e.nle_state_rev;
            e.recovery.index.original_path = path_str.clone();
            e.recovery.index.title = e.nle.title.clone();
            let _ = record_recent_project(
                &e.config_dir,
                &path_str,
                &e.nle.title,
                ws,
                e.prefs.general.recent_limit,
            );
            e.last_error.clear();
            string_to_c(
                serde_json::json!({
                    "ok": true,
                    "path": receipt.path,
                    "revision": receipt.revision,
                    "bytes": receipt.bytes,
                    "title": e.nle.title,
                })
                .to_string(),
            )
        }
        Err(err) => {
            e.last_error = err.clone();
            string_to_c(serde_json::json!({"ok": false, "error": err}).to_string())
        }
    }
}

fn install_loaded_project(
    e: &mut DitherEngine,
    loaded: crate::project_io::LoadedProject,
    opened_path: &str,
    mark_dirty: bool,
) -> String {
    let mut loaded = loaded;
    let proj = loaded.project;
    e.config = proj.image_config;
    e.nle = proj.nle;
    let chan_warns = normalize_all_nle_channels(&mut e.nle);
    loaded.warnings.extend(chan_warns);
    if e.nle.title.is_empty() {
        e.nle.title = proj.title.clone();
    }
    if e.nle.project_id.is_empty() {
        e.nle.project_id = proj.project_id.clone();
    }
    e.source_path = proj.image_source_path.clone();
    e.missing_media = loaded.missing_media.clone();

    // Load primary source image if valid on disk; NEVER inject procedural demo sphere on missing media!
    if !e.source_path.is_empty()
        && !e.source_path.starts_with('<')
        && std::path::Path::new(&e.source_path).exists()
    {
        if let Ok(im) = image::open(&e.source_path) {
            let rgba = im.to_rgba8();
            e.src_w = rgba.width();
            e.src_h = rgba.height();
            e.src_rgba = rgba.into_raw();
            e.nle_image_cache.insert(e.source_path.clone(), (e.src_rgba.clone(), e.src_w, e.src_h));
        }
    } else if !e.nle.has_clips() {
        let cw = e.nle.image_doc.as_ref().map(|d| d.canvas_width).unwrap_or(e.nle.width).clamp(64, 1920);
        let ch = e.nle.image_doc.as_ref().map(|d| d.canvas_height).unwrap_or(e.nle.height).clamp(64, 1920);
        e.src_w = cw;
        e.src_h = ch;
        e.src_rgba = blank_canvas_rgba(cw, ch, [22, 18, 28, 255]);
    }

    let ws = if !proj.view_state.workspace.is_empty() {
        proj.view_state.workspace.clone()
    } else if !proj.workspace_tab.is_empty() {
        proj.workspace_tab.clone()
    } else if e.nle.has_clips() {
        "video".into()
    } else {
        "image".into()
    };
    e.workspace_mode = if ws == "video" { 1 } else { 0 };
    e.is_video = e.workspace_mode == 1 || e.nle.has_clips();
    e.current_frame = proj.view_state.current_frame;
    e.video_info = None;
    e.preview_stream = None;
    e.clear_session_media_caches();
    e.clear_high_bitdepth_source();
    e.undo_history = UndoHistory::default();
    e.has_user_media = true;

    e.project_path = if opened_path.ends_with(".dith") {
        opened_path.to_string()
    } else {
        String::new()
    };
    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
    e.saved_state_rev = if mark_dirty {
        e.nle_state_rev.wrapping_sub(1)
    } else {
        e.nle_state_rev
    };
    e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
    e.audio_tracks_rev = e.audio_tracks_rev.wrapping_add(1);
    e.recovery = RecoverySession::new(&e.state_dir, &e.nle.project_id, &e.nle.title, &e.project_path);

    if !opened_path.is_empty() && !mark_dirty {
        let _ = record_recent_project(
            &e.config_dir,
            opened_path,
            &e.nle.title,
            &ws,
            e.prefs.general.recent_limit,
        );
    }
    e.last_error.clear();
    if e.workspace_mode == 0 {
        e.sync_primary_media_for_active_comp(None, Some(e.current_frame));
    }
    e.render_now();

    serde_json::json!({
        "ok": true,
        "source_format": loaded.source_format,
        "migrated_from_version": loaded.migrated_from_version,
        "workspace_tab": ws,
        "title": e.nle.title,
        "project_path": e.project_path,
        "warnings": loaded.warnings,
        "missing_media": loaded.missing_media,
    })
    .to_string()
}

#[no_mangle]
pub extern "C" fn ds_load_project_dith(
    engine: *mut DitherEngine,
    path_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let Some(path) = cstr_to_str(path_ptr) else {
        return string_to_c("{\"ok\":false,\"error\":\"null path\"}".into());
    };
    match load_project_staged(std::path::Path::new(path)) {
        Ok(loaded) => string_to_c(install_loaded_project(e, loaded, path, false)),
        Err(err) => {
            // Staged load failure MUST leave existing live project completely untouched (SAVE-02)!
            e.last_error = err.clone();
            string_to_c(serde_json::json!({"ok": false, "error": err}).to_string())
        }
    }
}

#[no_mangle]
pub extern "C" fn ds_collect_project_json(
    engine: *mut DitherEngine,
    dest_dir_ptr: *const c_char,
    workspace_tab_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let Some(dest) = cstr_to_str(dest_dir_ptr) else {
        return string_to_c("{\"ok\":false,\"error\":\"null dir\"}".into());
    };
    let ws = cstr_to_str(workspace_tab_ptr).unwrap_or("image");
    let manifest = e.build_dith_manifest(ws);
    match collect_project_to_dir(&manifest, std::path::Path::new(dest)) {
        Ok(rep) => string_to_c(serde_json::to_string(&rep).unwrap_or_else(|_| "{\"ok\":true}".into())),
        Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
    }
}

#[no_mangle]
pub extern "C" fn ds_relink_media_json(
    engine: *mut DitherEngine,
    mapping_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let Some(raw) = cstr_to_str(mapping_ptr) else {
        return string_to_c("{\"ok\":false,\"error\":\"null json\"}".into());
    };
    let mapping: HashMap<String, String> = match serde_json::from_str(raw) {
        Ok(m) => m,
        Err(err) => {
            return string_to_c(serde_json::json!({"ok": false, "error": format!("parse mapping: {err}")}).to_string());
        }
    };
    let mut manifest = e.build_dith_manifest(if e.workspace_mode == 1 { "video" } else { "image" });
    let updated = relink_project_media(&mut manifest, &mapping);
    let base_dir = std::path::Path::new(&e.project_path)
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    let missing = resolve_project_media(&mut manifest, base_dir);
    e.nle = manifest.nle;
    e.source_path = manifest.image_source_path;
    e.missing_media = missing.clone();
    e.clear_high_bitdepth_source();
    if !e.source_path.is_empty() && std::path::Path::new(&e.source_path).exists() {
        if let Ok(im) = image::open(&e.source_path) {
            let rgba = im.to_rgba8();
            e.src_w = rgba.width();
            e.src_h = rgba.height();
            e.src_rgba = rgba.into_raw();
        }
    }
    e.nle_image_cache.clear();
    e.nle_video_cache.clear();
    e.nle_streams.clear();
    e.cached_nle_raw = None;
    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
    e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
    e.render_now();
    string_to_c(
        serde_json::json!({
            "ok": true,
            "updated": updated,
            "missing_media": missing,
        })
        .to_string(),
    )
}

#[no_mangle]
pub extern "C" fn ds_get_missing_media_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else {
        return string_to_c("[]".into());
    };
    string_to_c(serde_json::to_string(&e.missing_media).unwrap_or_else(|_| "[]".into()))
}

#[no_mangle]
pub extern "C" fn ds_write_autosave_snapshot(
    engine: *mut DitherEngine,
    workspace_tab_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    if !e.prefs.recovery.autosave_enabled || !e.has_user_media {
        return string_to_c("{\"ok\":false,\"skipped\":true}".into());
    }
    let ws = cstr_to_str(workspace_tab_ptr).unwrap_or("image");
    let manifest = e.build_dith_manifest(ws);
    let rev = e.nle_state_rev;
    let saved_rev = e.saved_state_rev;
    let orig_path = e.project_path.clone();
    let keep = e.prefs.recovery.retention_count.max(1);
    match e.recovery.write_snapshot(&manifest, rev, saved_rev, &orig_path, keep) {
        Ok(p) => string_to_c(
            serde_json::json!({
                "ok": true,
                "path": p.display().to_string(),
                "generation": e.recovery.generation,
            })
            .to_string(),
        ),
        Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
    }
}

#[no_mangle]
pub extern "C" fn ds_scan_recovery_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else {
        return string_to_c("[]".into());
    };
    let mut found = scan_recoverable_sessions(&e.state_dir);
    // Exclude the live currently running session itself
    found.retain(|s| s.session_id != e.recovery.session_id);
    string_to_c(serde_json::to_string(&found).unwrap_or_else(|_| "[]".into()))
}

#[no_mangle]
pub extern "C" fn ds_recover_session_json(
    engine: *mut DitherEngine,
    snapshot_path_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let Some(p) = cstr_to_str(snapshot_path_ptr) else {
        return string_to_c("{\"ok\":false,\"error\":\"null path\"}".into());
    };
    match load_recovery_snapshot(std::path::Path::new(p)) {
        Ok(loaded) => string_to_c(install_loaded_project(e, loaded, "", true)),
        Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
    }
}

#[no_mangle]
pub extern "C" fn ds_dismiss_recovery(
    engine: *mut DitherEngine,
    project_id_ptr: *const c_char,
    session_id_ptr: *const c_char,
) -> c_int {
    let Some(e) = (unsafe { engine.as_ref() }) else { return 0; };
    let Some(pid) = cstr_to_str(project_id_ptr) else { return 0; };
    let Some(sid) = cstr_to_str(session_id_ptr) else { return 0; };
    if dismiss_recovery_session(&e.state_dir, pid, sid) { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn ds_mark_clean_exit(engine: *mut DitherEngine) {
    if let Some(e) = unsafe { engine.as_mut() } {
        e.recovery.mark_clean_exit();
    }
}

#[no_mangle]
pub extern "C" fn ds_get_recent_projects_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else {
        return string_to_c("[]".into());
    };
    let list = load_recent_projects(&e.config_dir, e.prefs.general.recent_limit);
    string_to_c(serde_json::to_string(&list).unwrap_or_else(|_| "[]".into()))
}

#[no_mangle]
pub extern "C" fn ds_recent_project_action(
    engine: *mut DitherEngine,
    action_ptr: *const c_char,
    path_ptr: *const c_char,
) -> c_int {
    let Some(e) = (unsafe { engine.as_ref() }) else { return 0; };
    let Some(action) = cstr_to_str(action_ptr) else { return 0; };
    let Some(path) = cstr_to_str(path_ptr) else { return 0; };
    match action {
        "pin" => if toggle_pin_recent_project(&e.config_dir, path).is_ok() { 1 } else { 0 },
        "remove" => if remove_recent_project(&e.config_dir, path).is_ok() { 1 } else { 0 },
        _ => 0,
    }
}

#[no_mangle]
pub extern "C" fn ds_get_preferences_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else {
        return string_to_c("{}".into());
    };
    string_to_c(serde_json::to_string(&e.prefs).unwrap_or_else(|_| "{}".into()))
}

#[no_mangle]
pub extern "C" fn ds_set_preferences_json(
    engine: *mut DitherEngine,
    prefs_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let Some(raw) = cstr_to_str(prefs_ptr) else {
        return string_to_c("{\"ok\":false,\"error\":\"null json\"}".into());
    };
    match serde_json::from_str::<AppPreferences>(raw) {
        Ok(mut prefs) => {
            if let Err(err) = prefs.validate_and_normalize() {
                return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string());
            }
            match save_preferences_atomic(&e.config_dir, &prefs) {
                Ok(_) => {
                    // PREF-01: Updating app preferences MUST NEVER dirty or mutate open project!
                    e.prefs = prefs.clone();
                    e.apply_runtime_prefs();
                    string_to_c(serde_json::json!({"ok": true, "prefs": prefs}).to_string())
                }
                Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
            }
        }
        Err(err) => string_to_c(serde_json::json!({"ok": false, "error": format!("parse prefs: {err}")}).to_string()),
    }
}

#[no_mangle]
pub extern "C" fn ds_reset_preferences_category(
    engine: *mut DitherEngine,
    cat_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let cat = cstr_to_str(cat_ptr).unwrap_or("all");
    e.prefs.reset_category(cat);
    e.apply_runtime_prefs();
    let _ = save_preferences_atomic(&e.config_dir, &e.prefs);
    string_to_c(serde_json::json!({"ok": true, "prefs": e.prefs}).to_string())
}

#[no_mangle]
pub extern "C" fn ds_export_preferences_to(
    engine: *mut DitherEngine,
    path_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let Some(dest) = cstr_to_str(path_ptr).filter(|s| !s.trim().is_empty()) else {
        return string_to_c("{\"ok\":false,\"error\":\"empty destination path\"}".into());
    };
    match serde_json::to_vec_pretty(&e.prefs) {
        Ok(bytes) => match crate::project_io::atomic_write_verified(std::path::Path::new(dest), &bytes) {
            Ok(_) => string_to_c(serde_json::json!({"ok": true, "path": dest}).to_string()),
            Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
        },
        Err(err) => string_to_c(serde_json::json!({"ok": false, "error": format!("{err}")}).to_string()),
    }
}

#[no_mangle]
pub extern "C" fn ds_import_preferences_from(
    engine: *mut DitherEngine,
    path_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let Some(src) = cstr_to_str(path_ptr).filter(|s| !s.trim().is_empty()) else {
        return string_to_c("{\"ok\":false,\"error\":\"empty source path\"}".into());
    };
    let raw = match std::fs::read_to_string(src) {
        Ok(r) => r,
        Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": format!("{err}")}).to_string()),
    };
    match serde_json::from_str::<AppPreferences>(&raw) {
        Ok(mut prefs) => {
            if let Err(err) = prefs.validate_and_normalize() {
                return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string());
            }
            e.prefs = prefs.clone();
            e.apply_runtime_prefs();
            let _ = save_preferences_atomic(&e.config_dir, &e.prefs);
            string_to_c(serde_json::json!({"ok": true, "prefs": e.prefs}).to_string())
        }
        Err(err) => string_to_c(serde_json::json!({"ok": false, "error": format!("parse prefs: {err}")}).to_string()),
    }
}

/// Real-time stereo float32 audio mixer for live timeline playback & scrubbing (SDL2 audio callback/queue).
/// Mixes `e.nle.effective_audio_tracks()` at `sample_rate`, applies master monitoring gain, dim,
/// channel routing (`stereo`/`mono`/`swap_lr`/`left_only`/`right_only`), and optional `-0.3 dBFS` safety limiter.
#[no_mangle]
pub extern "C" fn ds_mix_audio_samples(
    engine: *mut DitherEngine,
    start_sample: i64,
    num_samples: u32,
    sample_rate: u32,
    out_f32: *mut f32,
    out_peak_l: *mut f32,
    out_peak_r: *mut f32,
) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    if out_f32.is_null() || num_samples == 0 {
        return 0;
    }
    let n = (num_samples as usize).min(96_000);
    let sr = sample_rate.clamp(8_000, 192_000) as i64;
    let out_slice = unsafe { std::slice::from_raw_parts_mut(out_f32, n * 2) };
    out_slice.fill(0.0);

    let eff_tracks = e.nle.effective_audio_tracks();
    let has_clips = eff_tracks.iter().any(|t| !t.clips.is_empty());
    if !has_clips {
        unsafe {
            if !out_peak_l.is_null() { *out_peak_l = 0.0; }
            if !out_peak_r.is_null() { *out_peak_r = 0.0; }
        }
        return n as c_int;
    }

    // Lazily decode any needed clip audio within the user's `audio.cache_max_mb` budget
    let max_audio_bytes = (e.prefs.audio.cache_max_mb as usize).clamp(32, 2048) * 1024 * 1024;
    let mut cur_bytes: usize = e.audio_cache.values().map(|b| b.samples.len() * 4).sum();
    for atr in &eff_tracks {
        for ac in &atr.clips {
            if !ac.path.is_empty() && !e.audio_cache.contains_key(&ac.path) {
                if let Ok(buf) = decode_audio_pcm_48k(&ac.path) {
                    let bsize = buf.samples.len() * 4;
                    if cur_bytes.saturating_add(bsize) > max_audio_bytes && !e.audio_cache.is_empty() {
                        e.audio_cache.clear();
                        cur_bytes = 0;
                    }
                    cur_bytes = cur_bytes.saturating_add(bsize);
                    e.audio_cache.insert(ac.path.clone(), buf);
                }
            }
        }
    }

    let rate = e.nle.project_rate();
    // Mix in native 48 kHz and linearly resample if user selected 44.1 kHz or 96 kHz
    let (mixed_48k, sr_ratio) = if sr == PROJECT_SAMPLE_RATE {
        let (buf, _) = mix_audio_block(&eff_tracks, rate, start_sample, n, PROJECT_SAMPLE_RATE, &e.audio_cache);
        (buf, 1.0f64)
    } else {
        let ratio = PROJECT_SAMPLE_RATE as f64 / sr as f64;
        let s48 = ((start_sample as f64) * ratio).floor() as i64;
        let n48 = (((n as f64) * ratio).ceil() as usize).saturating_add(2);
        let (buf, _) = mix_audio_block(&eff_tracks, rate, s48, n48, PROJECT_SAMPLE_RATE, &e.audio_cache);
        (buf, ratio)
    };

    let vol_db = e.prefs.audio.master_volume_db + if e.prefs.audio.dim_enabled { e.prefs.audio.dim_db } else { 0.0 };
    let gain = if vol_db <= -59.5 { 0.0 } else { 10.0f32.powf(vol_db / 20.0) };
    let chan_mode = e.prefs.audio.channel_mode.as_str();
    let limiter = e.prefs.audio.safety_limiter;
    let lim_ceil = 10.0f32.powf(-0.3 / 20.0); // -0.3 dBFS brickwall ceiling

    let mut peak_l = 0.0f32;
    let mut peak_r = 0.0f32;
    let n48_frames = mixed_48k.len() / 2;

    for i in 0..n {
        let (mut l, mut r) = if sr == PROJECT_SAMPLE_RATE {
            (
                mixed_48k.get(i * 2).copied().unwrap_or(0.0),
                mixed_48k.get(i * 2 + 1).copied().unwrap_or(0.0),
            )
        } else {
            let pos = (i as f64) * sr_ratio;
            let idx = (pos.floor() as usize).min(n48_frames.saturating_sub(1));
            let idx2 = (idx + 1).min(n48_frames.saturating_sub(1));
            let frac = (pos - pos.floor()) as f32;
            let l0 = mixed_48k.get(idx * 2).copied().unwrap_or(0.0);
            let r0 = mixed_48k.get(idx * 2 + 1).copied().unwrap_or(0.0);
            let l1 = mixed_48k.get(idx2 * 2).copied().unwrap_or(l0);
            let r1 = mixed_48k.get(idx2 * 2 + 1).copied().unwrap_or(r0);
            (l0 + (l1 - l0) * frac, r0 + (r1 - r0) * frac)
        };

        l *= gain;
        r *= gain;
        match chan_mode {
            "mono" => {
                let m = (l + r) * 0.5;
                l = m;
                r = m;
            }
            "swap_lr" => std::mem::swap(&mut l, &mut r),
            "left_only" => r = l,
            "right_only" => l = r,
            _ => {}
        }
        if limiter {
            // Smooth soft-knee brickwall at -0.3 dBFS
            if l.abs() > lim_ceil {
                l = l.signum() * lim_ceil;
            }
            if r.abs() > lim_ceil {
                r = r.signum() * lim_ceil;
            }
        }
        if !l.is_finite() { l = 0.0; }
        if !r.is_finite() { r = 0.0; }
        peak_l = peak_l.max(l.abs());
        peak_r = peak_r.max(r.abs());
        out_slice[i * 2] = l;
        out_slice[i * 2 + 1] = r;
    }

    unsafe {
        if !out_peak_l.is_null() { *out_peak_l = peak_l; }
        if !out_peak_r.is_null() { *out_peak_r = peak_r; }
    }
    n as c_int
}

/// Generate a crisp `-18 dBFS` stereo L -> R -> Center test chime (`0.80 s`) for verifying audio routing.
#[no_mangle]
pub extern "C" fn ds_generate_test_tone(
    sample_rate: u32,
    out_f32: *mut f32,
    num_samples: u32,
) -> c_int {
    if out_f32.is_null() || num_samples == 0 {
        return 0;
    }
    let sr = sample_rate.clamp(8_000, 192_000) as f32;
    let n = (num_samples as usize).min(192_000);
    let out = unsafe { std::slice::from_raw_parts_mut(out_f32, n * 2) };
    let amp = 0.126f32; // -18 dBFS
    let seg = (n / 3).max(1);
    let fade = ((sr * 0.015) as usize).max(1).min(seg / 2);

    for i in 0..n {
        let t = i as f32 / sr;
        let (freq, gl, gr, local_i, local_len) = if i < seg {
            (440.0f32, 1.0f32, 0.0f32, i, seg)
        } else if i < seg * 2 {
            (554.37f32, 0.0f32, 1.0f32, i - seg, seg)
        } else {
            (659.25f32, 0.85f32, 0.85f32, i - seg * 2, n - seg * 2)
        };
        let env = if local_i < fade {
            local_i as f32 / fade as f32
        } else if local_i + fade > local_len {
            (local_len.saturating_sub(local_i)) as f32 / fade as f32
        } else {
            1.0
        };
        let s = (std::f32::consts::TAU * freq * t).sin() * amp * env;
        out[i * 2] = s * gl;
        out[i * 2 + 1] = s * gr;
    }
    n as c_int
}

fn dir_size_and_files(dir: &std::path::Path) -> (u64, usize) {
    let mut bytes = 0u64;
    let mut files = 0usize;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.is_dir() {
                let (b, f) = dir_size_and_files(&p);
                bytes = bytes.saturating_add(b);
                files = files.saturating_add(f);
            } else if let Ok(md) = ent.metadata() {
                bytes = bytes.saturating_add(md.len());
                files += 1;
            }
        }
    }
    (bytes, files)
}

#[no_mangle]
pub extern "C" fn ds_get_cache_stats_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else {
        return string_to_c("{}".into());
    };
    let disk_dir = if e.prefs.cache.disk_cache_dir.trim().is_empty() {
        crate::preferences::xdg_cache_dir()
    } else {
        std::path::PathBuf::from(&e.prefs.cache.disk_cache_dir)
    };
    let rec_dir = if e.prefs.recovery.custom_recovery_dir.trim().is_empty() {
        e.state_dir.join("recovery")
    } else {
        std::path::PathBuf::from(&e.prefs.recovery.custom_recovery_dir)
    };
    let (disk_bytes, disk_files) = dir_size_and_files(&disk_dir);
    let (rec_bytes, rec_files) = dir_size_and_files(&rec_dir);
    let audio_bytes: usize = e.audio_cache.values().map(|b| b.samples.len() * 4).sum();
    let (ffmpeg_ver, ffmpeg_encs) = crate::video::probe_ffmpeg_info();
    let j = serde_json::json!({
        "ram_cache_bytes": e.preview_cache.total_bytes,
        "ram_cache_max_bytes": e.preview_cache.max_bytes,
        "ram_cache_frames": e.preview_cache.entries.len(),
        "audio_cache_bytes": audio_bytes,
        "audio_cache_clips": e.audio_cache.len(),
        "disk_cache_dir": disk_dir.to_string_lossy(),
        "disk_cache_bytes": disk_bytes,
        "disk_cache_files": disk_files,
        "recovery_dir": rec_dir.to_string_lossy(),
        "recovery_bytes": rec_bytes,
        "recovery_files": rec_files,
        "config_dir": e.config_dir.to_string_lossy(),
        "ffmpeg_version": ffmpeg_ver,
        "ffmpeg_encoders": ffmpeg_encs,
    });
    string_to_c(j.to_string())
}

#[no_mangle]
pub extern "C" fn ds_purge_caches(
    engine: *mut DitherEngine,
    which_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false}".into());
    };
    let which = cstr_to_str(which_ptr).unwrap_or("ram");
    let mut freed_bytes: u64 = 0;
    if which == "ram" || which == "all" {
        freed_bytes += e.preview_cache.total_bytes as u64;
        e.preview_cache.clear(0);
        e.cached_nle_raw = None;
        e.cached_track_prefix = None;
        e.preview_src_cache = None;
    }
    if which == "audio" || which == "all" {
        let ab: usize = e.audio_cache.values().map(|b| b.samples.len() * 4).sum();
        freed_bytes += ab as u64;
        e.audio_cache.clear();
    }
    if which == "disk" || which == "all" {
        let disk_dir = if e.prefs.cache.disk_cache_dir.trim().is_empty() {
            crate::preferences::xdg_cache_dir()
        } else {
            std::path::PathBuf::from(&e.prefs.cache.disk_cache_dir)
        };
        let (db, _) = dir_size_and_files(&disk_dir);
        if disk_dir.exists() {
            if let Ok(rd) = std::fs::read_dir(&disk_dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_dir() {
                        let _ = std::fs::remove_dir_all(&p);
                    } else {
                        let _ = std::fs::remove_file(&p);
                    }
                }
            }
            freed_bytes += db;
        }
    }
    if which == "recovery" {
        let rec_dir = if e.prefs.recovery.custom_recovery_dir.trim().is_empty() {
            e.state_dir.join("recovery")
        } else {
            std::path::PathBuf::from(&e.prefs.recovery.custom_recovery_dir)
        };
        let (rb, _) = dir_size_and_files(&rec_dir);
        if rec_dir.exists() {
            if let Ok(rd) = std::fs::read_dir(&rec_dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_file() {
                        let _ = std::fs::remove_file(&p);
                    }
                }
            }
            freed_bytes += rb;
        }
    }
    string_to_c(serde_json::json!({"ok": true, "which": which, "freed_bytes": freed_bytes}).to_string())
}

#[no_mangle]
pub extern "C" fn ds_get_gpu_info_json(_engine: *mut DitherEngine) -> *mut c_char {
    let info = crate::gpu::get_gpu_status();
    string_to_c(serde_json::to_string(&info).unwrap_or_else(|_| "{}".into()))
}

#[no_mangle]
pub extern "C" fn ds_rescan_gpu_json(_engine: *mut DitherEngine) -> *mut c_char {
    let info = crate::gpu::rescan_gpu();
    string_to_c(serde_json::to_string(&info).unwrap_or_else(|_| "{}".into()))
}

#[no_mangle]
pub extern "C" fn ds_composition_command_json(
    engine: *mut DitherEngine,
    cmd_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let Some(raw) = cstr_to_str(cmd_ptr) else {
        return string_to_c("{\"ok\":false,\"error\":\"null json\"}".into());
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return string_to_c("{\"ok\":false,\"error\":\"invalid json\"}".into());
    };
    let op = val.get("op").and_then(|v| v.as_str()).unwrap_or("");
    let str_f = |k: &str| val.get(k).and_then(|v| v.as_str()).unwrap_or("");
    let u64_f = |k: &str| val.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
    let u32_f = |k: &str| val.get(k).and_then(|v| v.as_u64()).unwrap_or(0) as u32;

    e.sync_active_comp_to_registry();

    match op {
        "ensure_primary" => {
            let nm = if !str_f("name").is_empty() { str_f("name").to_string() } else { e.nle.title.clone() };
            let cid = e.nle.ensure_primary_composition(&nm, e.src_w.max(64), e.src_h.max(64), &e.source_path);
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.render_now();
            string_to_c(serde_json::json!({"ok": true, "comp_id": cid}).to_string())
        }
        "select_comp" => {
            let cid = str_f("comp_id");
            let clip_id_opt = val.get("clip_id").and_then(|v| v.as_u64()).filter(|&id| id > 0);
            let frame_opt = val.get("frame").and_then(|v| v.as_u64()).map(|v| v as u32);
            if let Some(found) = e.nle.compositions.iter().find(|c| c.comp_id == cid).cloned() {
                e.nle.image_doc = Some(found);
                e.nle.image_doc_enabled = true;
                e.nle.active_comp_id = Some(cid.to_string());
                e.sync_primary_media_for_active_comp(clip_id_opt, frame_opt);
                e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                e.render_now();
                string_to_c(serde_json::json!({"ok": true, "comp_id": cid}).to_string())
            } else {
                string_to_c(serde_json::json!({"ok": false, "error": format!("Composition '{cid}' not found")}).to_string())
            }
        }
        "link_clip_to_comp" => {
            let clip_id = u64_f("clip_id");
            let frame_opt = val.get("frame").and_then(|v| v.as_u64()).map(|v| v as u32);
            let mut candidate = e.nle.clone();
            let mut found_loc: Option<(usize, usize)> = None;
            for (ti, tr) in candidate.tracks.iter().enumerate() {
                if let Some(ci) = tr.clips.iter().position(|c| c.id == clip_id) {
                    found_loc = Some((ti, ci));
                    break;
                }
            }
            if let Some((ti, ci)) = found_loc {
                let mut clip_copy = candidate.tracks[ti].clips[ci].clone();
                let migrated_fx = std::mem::take(&mut clip_copy.effects);
                if let Some(cid) = candidate.ensure_clip_composition(&mut clip_copy) {
                    if !migrated_fx.is_empty() {
                        if let Some(comp) = candidate.compositions.iter_mut().find(|c| c.comp_id == cid) {
                            if let Some(first_layer) = comp.layers.first_mut() {
                                first_layer.effects.extend(migrated_fx);
                            } else {
                                comp.master_fx.extend(migrated_fx);
                            }
                        }
                    }
                    candidate.tracks[ti].clips[ci] = clip_copy;
                    if let Some(comp_doc) = candidate.compositions.iter().find(|c| c.comp_id == cid).cloned() {
                        candidate.image_doc = Some(comp_doc);
                        candidate.image_doc_enabled = true;
                        candidate.active_comp_id = Some(cid.clone());
                    }
                    e.undo_history.push_before_edit("Link Clip to Image Editor", &e.config, &e.nle);
                    e.nle = candidate;
                    e.sync_primary_media_for_active_comp(Some(clip_id), frame_opt);
                    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                    e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
                    e.cached_nle_raw = None;
                    e.render_now();
                    string_to_c(serde_json::json!({"ok": true, "comp_id": cid, "clip_id": clip_id}).to_string())
                } else {
                    string_to_c(serde_json::json!({"ok": false, "error": "Clip has no linkable media path"}).to_string())
                }
            } else {
                string_to_c(serde_json::json!({"ok": false, "error": format!("Clip {} not found", clip_id)}).to_string())
            }
        }
        "resize_stage" => {
            let req_w = u32_f("width");
            let req_h = u32_f("height");
            let keep_media = val.get("keep_media_size").and_then(|v| v.as_bool()).unwrap_or(true);
            let cid_opt = val.get("comp_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
            if req_w < 64 || req_h < 64 {
                string_to_c(serde_json::json!({"ok": false, "error": "Stage width and height must be at least 64 px"}).to_string())
            } else {
                let mut candidate = e.nle.clone();
                let (nw, nh) = candidate.resize_stage(req_w, req_h, keep_media, cid_opt);
                e.undo_history.push_before_edit("Resize Stage", &e.config, &e.nle);
                e.nle = candidate;
                e.nle_streams.clear();
                e.cached_nle_raw = None;
                e.preview_src_cache = None;
                e.orig_matched_key = (0, 0, 0);
                e.temporal_history.clear();
                if e.workspace_mode == 0 {
                    e.sync_primary_media_for_active_comp(None, Some(e.current_frame));
                }
                e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
                e.render_now();
                string_to_c(serde_json::json!({"ok": true, "width": nw, "height": nh, "keep_media_size": keep_media}).to_string())
            }
        }
        "add_to_sequence" => {
            let comp_id = if !str_f("comp_id").is_empty() {
                str_f("comp_id").to_string()
            } else {
                e.nle.ensure_primary_composition(&e.nle.title.clone(), e.src_w.max(64), e.src_h.max(64), &e.source_path)
            };
            let track_idx = u32_f("track_idx") as usize;
            let start = u32_f("timeline_start");
            let dur = u32_f("duration_frames").max((e.nle.fps.round() as u32).max(1) * 5);
            let mode = if str_f("source_mode").is_empty() { "editable" } else { str_f("source_mode") };

            let snap_path_owned = if mode == "snapshot" {
                let snap_dir = e.state_dir.join("snapshots");
                let _ = std::fs::create_dir_all(&snap_dir);
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let sp = snap_dir.join(format!("{comp_id}_{ts}.png"));
                if let Some(img) = image::RgbaImage::from_raw(e.out_w, e.out_h, e.out_rgba.clone()) {
                    let _ = img.save(&sp);
                }
                Some(sp.display().to_string())
            } else {
                None
            };

            let mut candidate = e.nle.clone();
            match candidate.add_composition_clip(
                track_idx,
                &comp_id,
                start,
                dur,
                mode,
                &e.source_path,
                snap_path_owned.as_deref(),
            ) {
                Ok(clip_id) => {
                    e.undo_history.push_before_edit("Add Artwork to Sequence", &e.config, &e.nle);
                    e.nle = candidate;
                    e.has_user_media = true;
                    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                    e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
                    e.cached_nle_raw = None;
                    e.render_now();
                    string_to_c(serde_json::json!({"ok": true, "clip_id": clip_id, "comp_id": comp_id, "mode": mode}).to_string())
                }
                Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
            }
        }
        "make_unique" => {
            let track_idx = u32_f("track_idx") as usize;
            let clip_id = u64_f("clip_id");
            let mut candidate = e.nle.clone();
            match candidate.make_clip_composition_unique(track_idx, clip_id) {
                Ok(new_cid) => {
                    e.undo_history.push_before_edit("Make Composition Unique", &e.config, &e.nle);
                    e.nle = candidate;
                    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                    e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
                    e.cached_nle_raw = None;
                    e.render_now();
                    string_to_c(serde_json::json!({"ok": true, "comp_id": new_cid}).to_string())
                }
                Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
            }
        }
        "animate_artwork" => {
            let comp_id = if !str_f("comp_id").is_empty() {
                str_f("comp_id").to_string()
            } else {
                e.nle.ensure_primary_composition(&e.nle.title.clone(), e.src_w.max(64), e.src_h.max(64), &e.source_path)
            };
            let fps_num = u32_f("fps_num").max(1);
            let fps_den = u32_f("fps_den").max(1);
            let dur = u32_f("duration_frames").max(2);
            let add_seq = val.get("add_to_sequence").and_then(|v| v.as_bool()).unwrap_or(false);
            let mut candidate = e.nle.clone();
            match candidate.animate_composition(&comp_id, fps_num, fps_den, dur, add_seq, &e.source_path) {
                Ok((cid, clip_opt)) => {
                    e.undo_history.push_before_edit("Animate Artwork", &e.config, &e.nle);
                    e.nle = candidate;
                    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                    e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
                    e.cached_nle_raw = None;
                    e.render_now();
                    string_to_c(serde_json::json!({"ok": true, "comp_id": cid, "clip_id": clip_opt}).to_string())
                }
                Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
            }
        }
        "precompose" => {
            let comp_id = if !str_f("comp_id").is_empty() {
                str_f("comp_id").to_string()
            } else {
                e.nle.active_comp_id.clone().unwrap_or_else(|| "comp-main".into())
            };
            let ids: Vec<u64> = val
                .get("layer_ids")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|x| x.as_u64()).collect())
                .unwrap_or_default();
            let name = if str_f("name").is_empty() { "Pre-Comp" } else { str_f("name") };
            let mut candidate = e.nle.clone();
            match candidate.precompose_layers(&comp_id, &ids, name) {
                Ok(new_cid) => {
                    e.undo_history.push_before_edit("Precompose Layers", &e.config, &e.nle);
                    e.nle = candidate;
                    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                    e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
                    e.cached_nle_raw = None;
                    e.render_now();
                    string_to_c(serde_json::json!({"ok": true, "comp_id": new_cid}).to_string())
                }
                Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
            }
        }
        "remove_effect" => {
            // UX-008: Strict owner-scoped removal (clip | track | master | image_layer | image_master | image_legacy)
            let scope = str_f("scope");
            let owner_id = u64_f("owner_id");
            let effect_id = u64_f("effect_id");
            let mut candidate = e.nle.clone();
            let removed = match scope {
                "master" => {
                    let before = candidate.effect_layers.len();
                    candidate.effect_layers.retain(|fx| fx.id != effect_id);
                    candidate.effect_layers.len() < before
                }
                "image_legacy" => {
                    let before = candidate.image_effect_layers.len();
                    candidate.image_effect_layers.retain(|fx| fx.id != effect_id);
                    candidate.image_effect_layers.len() < before
                }
                "image_master" => {
                    if let Some(ref mut doc) = candidate.image_doc {
                        let before = doc.master_fx.len();
                        doc.master_fx.retain(|fx| fx.id != effect_id);
                        doc.master_fx.len() < before
                    } else {
                        false
                    }
                }
                "image_layer" => {
                    if let Some(ref mut doc) = candidate.image_doc {
                        // Recurse into Group children via `find_layer_mut` so grouped layers can delete effects too!
                        if let Some(l) = doc.find_layer_mut(owner_id) {
                            let before = l.effects.len();
                            l.effects.retain(|fx| fx.id != effect_id);
                            if l.effects.len() < before {
                                e.temporal_history.clear_layer(effect_id);
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                "track" => {
                    if let Some(tr) = find_track_in_tracks_mut(&mut candidate.tracks, owner_id) {
                        let before = tr.effects.len();
                        tr.effects.retain(|fx| fx.id != effect_id);
                        tr.effects.len() < before
                    } else {
                        false
                    }
                }
                "clip" => {
                    if let Some(cl) = find_clip_in_tracks_mut(&mut candidate.tracks, owner_id) {
                        let before = cl.effects.len();
                        cl.effects.retain(|fx| fx.id != effect_id);
                        cl.effects.len() < before
                    } else {
                        false
                    }
                }
                _ => false,
            };
            if removed {
                e.undo_history.push_before_edit("Remove Effect", &e.config, &e.nle);
                e.nle = candidate;
                e.sync_active_comp_to_registry();
                e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
                e.cached_nle_raw = None;
                e.temporal_history.clear();
                e.render_now();
                string_to_c(serde_json::json!({"ok": true, "removed": true}).to_string())
            } else {
                string_to_c(serde_json::json!({"ok": false, "error": "Effect not found on specified owner"}).to_string())
            }
        }
        "add_image_layer" => {
            let kind = str_f("layer_kind");
            if e.nle.image_doc.is_none() {
                e.nle.ensure_primary_composition(&e.nle.title.clone(), e.src_w.max(64), e.src_h.max(64), &e.source_path);
            }
            e.undo_history.push_before_edit("Add Layer", &e.config, &e.nle);
            let new_id = if let Some(ref mut doc) = e.nle.image_doc {
                let lid = doc.alloc_id();
                let (name, content) = match kind {
                    "null" => ("Null Control".into(), ImageLayerContent::Null),
                    "group" => ("Group Layer".into(), ImageLayerContent::Group { children: Vec::new() }),
                    "shape" => {
                        let sk = match str_f("shape") {
                            "ellipse" => ShapeKind::Ellipse,
                            "rounded_rect" => ShapeKind::RoundedRect,
                            "triangle" => ShapeKind::Triangle,
                            "diamond" => ShapeKind::Diamond,
                            "star" => ShapeKind::Star,
                            "ring" => ShapeKind::Ring,
                            _ => ShapeKind::Rect,
                        };
                        ("Shape Layer".into(), ImageLayerContent::Shape {
                            shape: sk,
                            fill: [240, 240, 250, 255],
                            stroke: [40, 230, 200, 255],
                            stroke_px: 0.0,
                            corner_radius: 0.14,
                            width_frac: 0.45,
                            height_frac: 0.45,
                        })
                    }
                    "text" => {
                        let t = if str_f("text").is_empty() { "TITLE" } else { str_f("text") };
                        let auto_sz = (doc.canvas_height.max(480) as f32 * 0.085).round().clamp(48.0, 420.0);
                        let req_sz = u32_f("size_px");
                        ("Text Layer".into(), ImageLayerContent::Text {
                            text: t.into(),
                            font_family: str_f("font_family").to_string(),
                            color: [245, 245, 250, 255],
                            size_px: if req_sz > 0 { req_sz as f32 } else { auto_sz },
                            align: "center".into(),
                            tracking_px: 2.0,
                            line_spacing: 1.25,
                            outline_px: 3.0,
                            outline_color: [10, 12, 18, 255],
                            shadow_px: 4.0,
                            bg_color: [0, 0, 0, 0],
                        })
                    }
                    "solid" => ("Solid Fill".into(), ImageLayerContent::Solid { color: [36, 44, 62, 255] }),
                    "gradient" => ("Gradient".into(), ImageLayerContent::Gradient {
                        angle_deg: 135.0,
                        stops: crate::render_core::floral_spectral_stops(),
                        radial: false,
                    }),
                    "generator" => {
                        let gkind = match str_f("generator_kind") {
                            "color_bars" => GeneratorKind::ColorBars,
                            "checker" => GeneratorKind::Checker,
                            "noise" => GeneratorKind::Noise,
                            "luma_ramp" => GeneratorKind::LumaRamp,
                            "wave" => GeneratorKind::Wave,
                            "signal_ramp" => GeneratorKind::SignalRamp,
                            "smooth_noise" => GeneratorKind::SmoothNoise,
                            "fractal_noise" => GeneratorKind::FractalNoise,
                            "voronoi" => GeneratorKind::Voronoi,
                            "plasma" => GeneratorKind::Plasma,
                            "spiral" => GeneratorKind::Spiral,
                            "truchet" => GeneratorKind::Truchet,
                            "interference" => GeneratorKind::Interference,
                            "optical_test_card" => GeneratorKind::OpticalTestCard,
                            _ => GeneratorKind::RadialEdge,
                        };
                        let gscale = val.get("scale").and_then(|v| v.as_f64()).map(|v| v as f32).unwrap_or(16.0);
                        let gseed = val.get("seed").and_then(|v| v.as_u64()).unwrap_or(42);
                        let gphase = val.get("phase_turns").and_then(|v| v.as_f64()).map(|v| v as f32).unwrap_or(0.0);
                        let gspeed = val.get("speed_hz").and_then(|v| v.as_f64()).map(|v| v as f32).unwrap_or(0.0);
                        let label = str_f("name");
                        let nm = if !label.is_empty() { label.to_string() } else { "Generator".into() };
                        (nm, ImageLayerContent::Generator {
                            kind: gkind,
                            seed: gseed,
                            scale: gscale,
                            phase_turns: gphase,
                            speed_hz: gspeed,
                            params: HashMap::new(),
                            string_params: HashMap::new(),
                        })
                    }
                    "adjustment" => ("Adjustment Layer".into(), ImageLayerContent::Adjustment),
                    "media" => {
                        let p = str_f("path").to_string();
                        let nm = std::path::Path::new(&p)
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("Image Layer")
                            .to_string();
                        (nm, ImageLayerContent::Media { path: p })
                    }
                    _ => ("Solid Layer".into(), ImageLayerContent::Solid { color: [24, 28, 36, 255] }),
                };
                let field_only = val.get("field_only").and_then(|v| v.as_bool()).unwrap_or(false);
                doc.layers.push(ImageLayer {
                    id: lid,
                    name,
                    content,
                    field_only,
                    ..ImageLayer::default()
                });
                lid
            } else {
                0
            };
            e.sync_active_comp_to_registry();
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.cached_nle_raw = None;
            e.render_now();
            string_to_c(serde_json::json!({"ok": new_id > 0, "layer_id": new_id}).to_string())
        }
        "delete_image_layer" => {
            let lid = u64_f("layer_id");
            let mut candidate = e.nle.clone();
            let mut removed = false;
            if let Some(ref mut doc) = candidate.image_doc {
                fn remove_rec(list: &mut Vec<ImageLayer>, lid: u64) -> bool {
                    let before = list.len();
                    list.retain(|l| l.id != lid);
                    let mut hit = list.len() < before;
                    for l in list.iter_mut() {
                        if l.parent_id == Some(lid) {
                            l.parent_id = None;
                        }
                        if l.track_matte.as_ref().map(|m| m.source_layer_id) == Some(lid) {
                            l.track_matte = None;
                        }
                        if let ImageLayerContent::Group { ref mut children } = l.content {
                            if remove_rec(children, lid) {
                                hit = true;
                            }
                        }
                    }
                    hit
                }
                removed = remove_rec(&mut doc.layers, lid);
            }
            if removed {
                e.undo_history.push_before_edit("Delete Layer", &e.config, &e.nle);
                e.nle = candidate;
                e.sync_active_comp_to_registry();
                e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
                e.cached_nle_raw = None;
                e.render_now();
            }
            string_to_c(serde_json::json!({"ok": removed}).to_string())
        }
        "import_bin_asset" => {
            let path = str_f("path");
            if path.is_empty() || !std::path::Path::new(path).exists() {
                return string_to_c("{\"ok\":false,\"error\":\"Asset file does not exist\"}".into());
            }
            let lower = path.to_lowercase();
            let is_img = lower.ends_with(".png")
                || lower.ends_with(".jpg")
                || lower.ends_with(".jpeg")
                || lower.ends_with(".webp")
                || lower.ends_with(".bmp");
            let is_aud = lower.ends_with(".wav")
                || lower.ends_with(".mp3")
                || lower.ends_with(".flac")
                || lower.ends_with(".ogg")
                || lower.ends_with(".m4a");
            let (kind, w, h, fps, dur, has_audio) = if is_img {
                match image::open(path) {
                    Ok(im) => ("image", im.width(), im.height(), e.nle.fps, (e.nle.fps.round() as u32).max(1) * 5, false),
                    Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": format!("{err}")}).to_string()),
                }
            } else if is_aud {
                let info = probe_audio_info(path);
                let dur_f = ((info.duration_sec * e.nle.fps).round() as u32).max(1);
                ("audio", 0, 0, e.nle.fps, dur_f, true)
            } else {
                match probe_video(path) {
                    Ok(info) => {
                        e.nle_video_cache.insert(path.to_string(), info.clone());
                        ("video", info.width, info.height, info.fps, info.total_frames, info.has_audio)
                    }
                    Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
                }
            };
            let aid = e.nle.register_asset_path(path, kind, w, h, fps, dur, has_audio);
            e.has_user_media = true;
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            string_to_c(serde_json::json!({"ok": true, "asset_id": aid, "kind": kind, "width": w, "height": h, "duration_frames": dur}).to_string())
        }
        _ => string_to_c(serde_json::json!({"ok": false, "error": format!("Unknown composition op '{op}'")}).to_string()),
    }
}

#[no_mangle]
pub extern "C" fn ds_get_motion_presets_json(period_frames: u32, cycles: i32) -> *mut c_char {
    let list = builtin_motion_presets(period_frames.max(2), if cycles == 0 { 1 } else { cycles });
    string_to_c(serde_json::to_string(&list).unwrap_or_else(|_| "[]".into()))
}

fn validate_loop_internal(
    e: &mut DitherEngine,
    start_frame: u32,
    period_frames: u32,
    fps: f64,
    full_resolution: bool,
) -> serde_json::Value {
    let n = period_frames.max(2);
    let end_frame = start_frame.saturating_add(n);
    let eff_fps = if fps >= 1.0 { fps } else { e.active_comp_timing().1 };
    let proj_rate = e.nle.project_rate();

    // Shared loop-safety inspector for stateful layers & non-periodic drivers/modifiers
    let check_fx_list = |list: &[EffectLayer], st_out: &mut Vec<String>, np_out: &mut Vec<String>| {
        for l in list {
            if !l.enabled { continue; }
            let is_glitch_stateful = l.kind == EffectKind::AdvancedGlitch
                && l.glitch_group
                    .as_ref()
                    .map(|g| g.modules.iter().any(|m| m.enabled && m.kind.is_stateful()))
                    .unwrap_or(false);
            let is_em_stateful = l.kind == EffectKind::ElectronicMaterial
                && l.electronic_material
                    .as_ref()
                    .map(|em| em.feedback.enabled)
                    .unwrap_or(false);
            if is_glitch_stateful
                || is_em_stateful
                || matches!(
                    l.kind,
                    EffectKind::Datamosh
                        | EffectKind::VideoFeedback
                        | EffectKind::SlitScan
                        | EffectKind::RgbTimeSplit
                        | EffectKind::FrameHold
                        | EffectKind::ReactionDiffusion
                )
            {
                st_out.push(format!("{} ({:?})", l.name, l.kind));
            }
            for ch in &l.animated_channels {
                if !ch.enabled || ch.orphan_reason.is_some() { continue; }
                if matches!(ch.driver, Some(crate::animation::MotionDriver::LinearDrift { .. } | crate::animation::MotionDriver::AudioEnvelope { .. })) {
                    np_out.push(format!("{}.{}", l.name, ch.path));
                }
                for m in &ch.modifiers {
                    if !m.enabled || m.influence <= 0.0 { continue; }
                    match &m.kind {
                        crate::animation::FCurveModifierKind::Noise { periodic: false, .. } => {
                            np_out.push(format!("{}.{} (non-periodic noise)", l.name, ch.path));
                        }
                        crate::animation::FCurveModifierKind::Noise { periodic: true, period_frames: pf, .. }
                            if *pf == 0 || n % (*pf) != 0 =>
                        {
                            np_out.push(format!("{}.{} (noise period {} does not divide {})", l.name, ch.path, pf, n));
                        }
                        _ => {}
                    }
                }
            }
        }
    };
    let build_report_json = |f0: &[u8], f1: &[u8], fmid: &[u8], flast: &[u8], fvirt: &[u8], vw: u32, vh: u32, nw: u32, nh: u32, stateful_layers: Vec<String>, nonperiodic: Vec<String>| -> serde_json::Value {
        let cmp = |a: &[u8], b: &[u8]| -> (u8, f64) {
            if a.len() != b.len() || a.is_empty() { return (255, 255.0); }
            let mut max_d = 0u8;
            let mut sum = 0u64;
            for (&x, &y) in a.iter().zip(b.iter()) {
                let d = x.abs_diff(y);
                if d > max_d { max_d = d; }
                sum += d as u64;
            }
            (max_d, sum as f64 / a.len().max(1) as f64)
        };
        let (ep_max, ep_mae) = cmp(f0, fvirt);
        let (_, step_0_1) = cmp(f0, f1);
        let (_, step_0_mid) = cmp(f0, fmid);
        let (_, step_last_0) = cmp(flast, f0);
        let has_motion = step_0_1 > 0.05 || step_0_mid > 0.05 || step_last_0 > 0.05;
        let is_native = vw == nw && vh == nh;
        let mut notes = Vec::new();
        let certification = if !stateful_layers.is_empty() {
            notes.push(format!("Stateful temporal layers present: {}", stateful_layers.join(", ")));
            LoopCertification::NotCertified
        } else if !nonperiodic.is_empty() {
            notes.push(format!("Non-periodic driver/modifier prevents exact loop certification: {}", nonperiodic.join(", ")));
            LoopCertification::NotCertified
        } else if ep_max <= 1 && ep_mae < 0.02 {
            if has_motion {
                notes.push(format!(
                    "Exact seamless loop verified ({}x{} {}): frame {} == virtual frame {}; export {}..{}",
                    vw, vh, if is_native { "native" } else { "preview" },
                    start_frame, end_frame, start_frame, end_frame.saturating_sub(1)
                ));
            } else {
                notes.push("Endpoints match identically; add an animated parameter or Motion Preset for visible motion".into());
            }
            if !is_native {
                notes.push(format!(
                    "Sampled preview match at {}x{}; enable Native Exact to verify full {}x{} pixels",
                    vw, vh, nw, nh
                ));
            }
            LoopCertification::ExactSeamless
        } else {
            notes.push(format!("Seam mismatch: frame {} vs virtual frame {} max diff {}/255 (MAE {:.2})", start_frame, end_frame, ep_max, ep_mae));
            LoopCertification::NotCertified
        };
        let report = LoopValidationReport {
            certification,
            period_frames: n,
            fps: eff_fps,
            actual_duration_sec: n as f64 / eff_fps.max(1.0),
            endpoint_max_diff: ep_max,
            endpoint_mae: ep_mae,
            step_0_to_1_mae: step_0_1,
            step_last_to_0_mae: step_last_0,
            has_motion,
            stateful_layers,
            notes,
        };
        let mut obj = serde_json::to_value(&report).unwrap_or_else(|_| serde_json::json!({}));
        if let Some(m) = obj.as_object_mut() {
            m.insert("start_frame".into(), serde_json::json!(start_frame));
            m.insert("end_frame".into(), serde_json::json!(end_frame));
            m.insert("validated_width".into(), serde_json::json!(vw));
            m.insert("validated_height".into(), serde_json::json!(vh));
            m.insert("native_width".into(), serde_json::json!(nw));
            m.insert("native_height".into(), serde_json::json!(nh));
            m.insert("resolution_mode".into(), serde_json::json!(if is_native { "native_exact" } else { "sampled_preview" }));
        }
        obj
    };

    let mid_frame = start_frame.saturating_add(n / 2);
    let last_frame = end_frame.saturating_sub(1);

    // Validate full composition when image_doc is active, full Video composite when Video clips exist, otherwise active effect stack
    if e.workspace_mode == 0 && e.nle.image_doc_enabled && e.nle.image_doc.is_some() {
        let doc = e.nle.image_doc.as_ref().unwrap().clone();
        let nw = doc.canvas_width.max(16);
        let nh = doc.canvas_height.max(16);
        let comp_lookup: HashMap<String, &ImageDocument> = e
            .nle
            .compositions
            .iter()
            .map(|c| (c.comp_id.clone(), c))
            .collect();
        let mut stateful_layers = Vec::new();
        let mut nonperiodic = Vec::new();
        for il in &doc.layers {
            if il.visible { check_fx_list(&il.effects, &mut stateful_layers, &mut nonperiodic); }
        }
        check_fx_list(&doc.master_fx, &mut stateful_layers, &mut nonperiodic);

        let mut val_doc = doc.clone();
        if !full_resolution && val_doc.canvas_width > 384 {
            let s = 384.0 / val_doc.canvas_width as f32;
            val_doc.canvas_width = 384;
            val_doc.canvas_height = ((val_doc.canvas_height as f32 * s).round() as u32).max(16);
        }
        let (vw, vh) = (val_doc.canvas_width, val_doc.canvas_height);
        let mut render_f = |f: u32| -> Vec<u8> {
            let ctx = RenderContext::for_frame(f, eff_fps, vw, vh).with_domains(
                f as f64,
                Some(f as f64),
                Some(f as f64),
                Some(f as f64),
                start_frame,
                Some(n),
            );
            let (buf, _, _) = render_image_document_ex(
                &val_doc,
                &e.src_rgba,
                e.src_w,
                e.src_h,
                &e.config,
                &ctx,
                true,
                true,
                &comp_lookup,
                e.custom_pattern.as_ref(),
                &mut e.nle_image_cache,
                None,
                0,
            );
            buf
        };
        let f0 = render_f(start_frame);
        let f1 = render_f(start_frame.saturating_add(1));
        let fmid = render_f(mid_frame);
        let flast = render_f(last_frame);
        let fvirt = render_f(end_frame);
        build_report_json(&f0, &f1, &fmid, &flast, &fvirt, vw, vh, nw, nh, stateful_layers, nonperiodic)
    } else if e.workspace_mode == 1 && e.nle.has_clips() {
        let mut stateful_layers = Vec::new();
        let mut nonperiodic = Vec::new();
        check_fx_list(&e.nle.effect_layers, &mut stateful_layers, &mut nonperiodic);
        for tr in &e.nle.tracks {
            if tr.muted { continue; }
            check_fx_list(&tr.effects, &mut stateful_layers, &mut nonperiodic);
            for cl in &tr.clips {
                if cl.opacity <= 0.0 { continue; }
                check_fx_list(&cl.effects, &mut stateful_layers, &mut nonperiodic);
                if cl.clip_kind == crate::nle::ClipKind::Composition || cl.source_comp_id.is_some() {
                    if let Some(ref cid) = cl.source_comp_id {
                        if let Some(doc) = e.nle.compositions.iter().find(|c| &c.comp_id == cid) {
                            for il in &doc.layers {
                                if il.visible { check_fx_list(&il.effects, &mut stateful_layers, &mut nonperiodic); }
                            }
                            check_fx_list(&doc.master_fx, &mut stateful_layers, &mut nonperiodic);
                        }
                    }
                }
            }
        }
        // Read-only NLE clone with explicit work_in/work_out, optional preview cap, and rational tail extension for virtual endpoint `end_frame` (V1-009)
        let nw = e.nle.width.max(2);
        let nh = e.nle.height.max(2);
        let max_w = if full_resolution { 0 } else { 384 };
        let mut val_nle = e.nle.clone();
        val_nle.work_in = Some(start_frame);
        val_nle.work_out = Some(end_frame);
        if !full_resolution {
            for c in &mut val_nle.compositions {
                if c.canvas_width > 384 {
                    let s = 384.0 / c.canvas_width as f32;
                    c.canvas_width = 384;
                    c.canvas_height = ((c.canvas_height as f32 * s).round() as u32).max(16);
                }
            }
            if let Some(ref mut d) = val_nle.image_doc {
                if d.canvas_width > 384 {
                    let s = 384.0 / d.canvas_width as f32;
                    d.canvas_width = 384;
                    d.canvas_height = ((d.canvas_height as f32 * s).round() as u32).max(16);
                }
            }
        }
        // Extend any clip whose rational timeline end equals `end_frame` by enough source frames to cover 1 extra timeline frame (without mutating live project!)
        for tr in &mut val_nle.tracks {
            for cl in &mut tr.clips {
                let tl_dur = cl.timeline_duration_at(proj_rate);
                if cl.timeline_start.saturating_add(tl_dur) == end_frame {
                    let rate_ratio = if cl.source_fps.is_finite() && cl.source_fps > 0.1 {
                        (cl.source_fps / eff_fps.max(1.0)) * (cl.speed.clamp(0.1, 16.0) as f64)
                    } else {
                        cl.speed.clamp(0.1, 16.0) as f64
                    };
                    let extra_src = rate_ratio.ceil().max(1.0) as u32;
                    cl.out_frame = cl.out_frame.saturating_add(extra_src);
                    if cl.source_frames < cl.out_frame {
                        cl.source_frames = cl.out_frame;
                    }
                }
            }
        }
        let marker_times: Vec<f64> = val_nle.markers.iter().map(|m| m.frame as f64 / eff_fps.max(1.0)).collect();
        let mut last_dims = (nw, nh);
        let mut render_vid_f = |f: u32| -> Vec<u8> {
            let (raw, cw, ch) = composite_nle_frame_full(
                &val_nle,
                f,
                max_w,
                &e.config,
                e.custom_pattern.as_ref(),
                &mut e.nle_video_cache,
                &mut e.nle_image_cache,
                &mut e.nle_streams,
                None,
                None,
            );
            last_dims = (cw, ch);
            let ctx = RenderContext::for_frame(f, eff_fps, cw, ch).with_domains(
                f as f64,
                None,
                None,
                None,
                start_frame,
                Some(n),
            );
            apply_effect_layers_v2_driven(
                &raw,
                cw,
                ch,
                &ctx,
                true,
                &e.config,
                &val_nle.effect_layers,
                e.custom_pattern.as_ref(),
                None,
                &val_nle.procedural_drivers,
                val_nle.project_seed,
                None,
                &marker_times,
            )
        };
        let f0 = render_vid_f(start_frame);
        let f1 = render_vid_f(start_frame.saturating_add(1));
        let fmid = render_vid_f(mid_frame);
        let flast = render_vid_f(last_frame);
        let fvirt = render_vid_f(end_frame);
        build_report_json(&f0, &f1, &fmid, &flast, &fvirt, last_dims.0, last_dims.1, nw, nh, stateful_layers, nonperiodic)
    } else {
        let layers = if e.workspace_mode == 1 {
            &e.nle.effect_layers
        } else {
            &e.nle.image_effect_layers
        };
        let src = if !e.orig_matched_rgba.is_empty() && e.out_w > 0 && e.out_h > 0 {
            (&e.orig_matched_rgba, e.out_w, e.out_h)
        } else {
            (&e.src_rgba, e.src_w, e.src_h)
        };
        let rep = validate_seamless_loop_ex(src.0, src.1, src.2, eff_fps, start_frame, n, &e.config, layers, e.custom_pattern.as_ref());
        let mut obj = serde_json::to_value(&rep).unwrap_or_else(|_| serde_json::json!({}));
        if let Some(m) = obj.as_object_mut() {
            m.insert("start_frame".into(), serde_json::json!(start_frame));
            m.insert("end_frame".into(), serde_json::json!(end_frame));
            m.insert("validated_width".into(), serde_json::json!(src.1));
            m.insert("validated_height".into(), serde_json::json!(src.2));
            m.insert("native_width".into(), serde_json::json!(src.1));
            m.insert("native_height".into(), serde_json::json!(src.2));
            m.insert("resolution_mode".into(), serde_json::json!("native_exact"));
        }
        obj
    }
}

#[no_mangle]
pub extern "C" fn ds_validate_loop_json(
    engine: *mut DitherEngine,
    period_frames: u32,
    fps: f64,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"certification\":\"not_certified\"}".into());
    };
    let start_f = e.nle.work_in.unwrap_or(0);
    let rep = validate_loop_internal(e, start_f, period_frames, fps, false);
    string_to_c(rep.to_string())
}

/// V1-009: Structured loop validation supporting explicit `[start_frame, start_frame + period_frames)`
/// and `full_resolution` (`native_exact` vs `sampled_preview`) without mutating live project state.
#[no_mangle]
pub extern "C" fn ds_validate_loop_range_json(
    engine: *mut DitherEngine,
    req_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"certification\":\"not_certified\"}".into());
    };
    let val: serde_json::Value = cstr_to_str(req_ptr)
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    let start_f = val.get("start_frame").and_then(|v| v.as_u64()).map(|u| u as u32).unwrap_or_else(|| e.nle.work_in.unwrap_or(0));
    let period_f = val.get("period_frames").and_then(|v| v.as_u64()).map(|u| u as u32).unwrap_or_else(|| {
        e.nle.work_out.and_then(|o| o.checked_sub(start_f)).filter(|&d| d >= 2).unwrap_or(150)
    });
    let fps = val.get("fps").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let full_res = val.get("full_resolution").and_then(|v| v.as_bool()).unwrap_or(false);
    let rep = validate_loop_internal(e, start_f, period_f, fps, full_res);
    string_to_c(rep.to_string())
}

#[no_mangle]
pub extern "C" fn ds_eval_expression_json(
    expr_ptr: *const c_char,
    ctx_ptr: *const c_char,
) -> *mut c_char {
    let Some(expr) = cstr_to_str(expr_ptr) else {
        return string_to_c("{\"ok\":false,\"error\":\"null expr\"}".into());
    };
    let ctx: ExprEnv = cstr_to_str(ctx_ptr)
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    match eval_sandboxed_expression(expr, ctx) {
        Ok(v) => string_to_c(serde_json::json!({"ok": true, "value": v}).to_string()),
        Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
    }
}

fn find_layer_effect_mut_recursive<'a>(
    layers: &'a mut [ImageLayer],
    owner_id: u64,
    effect_id: u64,
) -> Option<&'a mut EffectLayer> {
    for il in layers.iter_mut() {
        if il.id == owner_id {
            if let Some(fx) = il.effects.iter_mut().find(|fx| fx.id == effect_id) {
                return Some(fx);
            }
        }
        if let ImageLayerContent::Group { ref mut children } = il.content {
            if let Some(fx) = find_layer_effect_mut_recursive(children, owner_id, effect_id) {
                return Some(fx);
            }
        }
    }
    None
}

fn layers_contain_id_recursive(layers: &[ImageLayer], owner_id: u64) -> bool {
    for il in layers {
        if il.id == owner_id {
            return true;
        }
        if let ImageLayerContent::Group { ref children } = il.content {
            if layers_contain_id_recursive(children, owner_id) {
                return true;
            }
        }
    }
    false
}

/// Resolve an explicit `(comp_id, scope, owner_id, effect_id)` to a mutable `EffectLayer` without ANY silent fallback (ANI-02 / FU-09!).
/// When `comp_id` is provided, resolves STRICTLY inside canonical `nle.compositions[comp_id]` so switching
/// Image compositions never causes wrong-composition mutations from Video!
fn resolve_effect_mut_in_comp<'a>(
    nle: &'a mut NleProject,
    comp_id: Option<&str>,
    scope: &str,
    owner_id: u64,
    effect_id: u64,
) -> Result<&'a mut EffectLayer, String> {
    let cid = comp_id.filter(|s| !s.is_empty());
    match scope {
        "image_layer" | "comp_layer" => {
            if let Some(target_cid) = cid {
                let comp = nle
                    .compositions
                    .iter_mut()
                    .find(|c| c.comp_id == target_cid)
                    .ok_or_else(|| format!("Composition '{}' not found", target_cid))?;
                return find_layer_effect_mut_recursive(&mut comp.layers, owner_id, effect_id)
                    .ok_or_else(|| format!("Effect id={} not found in comp='{}' layer={}", effect_id, target_cid, owner_id));
            }
            let in_doc = nle
                .image_doc
                .as_ref()
                .map(|d| layers_contain_id_recursive(&d.layers, owner_id))
                .unwrap_or(false);
            if in_doc {
                if let Some(ref mut doc) = nle.image_doc {
                    if let Some(fx) = find_layer_effect_mut_recursive(&mut doc.layers, owner_id, effect_id) {
                        return Ok(fx);
                    }
                }
            }
            for comp in &mut nle.compositions {
                if let Some(fx) = find_layer_effect_mut_recursive(&mut comp.layers, owner_id, effect_id) {
                    return Ok(fx);
                }
            }
            Err(format!("Effect id={} not found in scope='{}' owner_id={}", effect_id, scope, owner_id))
        }
        "image_master" | "comp_master" => {
            if let Some(target_cid) = cid {
                let comp = nle
                    .compositions
                    .iter_mut()
                    .find(|c| c.comp_id == target_cid)
                    .ok_or_else(|| format!("Composition '{}' not found", target_cid))?;
                return comp
                    .master_fx
                    .iter_mut()
                    .find(|fx| fx.id == effect_id)
                    .ok_or_else(|| format!("Effect id={} not found in comp='{}' master_fx", effect_id, target_cid));
            }
            let in_doc = nle
                .image_doc
                .as_ref()
                .map(|d| d.master_fx.iter().any(|fx| fx.id == effect_id))
                .unwrap_or(false);
            if in_doc {
                if let Some(fx) = nle
                    .image_doc
                    .as_mut()
                    .and_then(|d| d.master_fx.iter_mut().find(|fx| fx.id == effect_id))
                {
                    return Ok(fx);
                }
            }
            for comp in &mut nle.compositions {
                if let Some(fx) = comp.master_fx.iter_mut().find(|fx| fx.id == effect_id) {
                    return Ok(fx);
                }
            }
            Err(format!("Effect id={} not found in scope='{}'", effect_id, scope))
        }
        "image_legacy" => nle
            .image_effect_layers
            .iter_mut()
            .find(|fx| fx.id == effect_id)
            .ok_or_else(|| format!("Effect id={} not found in scope='image_legacy'", effect_id)),
        "clip" | "video_clip" => find_clip_in_tracks_mut(&mut nle.tracks, owner_id)
            .ok_or_else(|| format!("Animation target scope='{}' owner_id={} not found", scope, owner_id))?
            .effects
            .iter_mut()
            .find(|fx| fx.id == effect_id)
            .ok_or_else(|| format!("Effect id={} not found in scope='{}' owner_id={}", effect_id, scope, owner_id)),
        "track" | "video_track" => find_track_in_tracks_mut(&mut nle.tracks, owner_id)
            .ok_or_else(|| format!("Animation target scope='{}' owner_id={} not found", scope, owner_id))?
            .effects
            .iter_mut()
            .find(|fx| fx.id == effect_id)
            .ok_or_else(|| format!("Effect id={} not found in scope='{}' owner_id={}", effect_id, scope, owner_id)),
        "master" | "video_master" => nle
            .effect_layers
            .iter_mut()
            .find(|fx| fx.id == effect_id)
            .ok_or_else(|| format!("Effect id={} not found in scope='{}'", effect_id, scope)),
        other => Err(format!("Unknown animation target scope '{}'", other)),
    }
}

/// Validate any expressions embedded inside a channel or its F-Curve modifiers BEFORE mutating project state (A13).
fn validate_channel_expressions(ch: &crate::animation::AnimatedChannel, base: f64, fps: f64, seed: u64) -> Result<(), String> {
    let check_expr = |src: &str, pf: u32| -> Result<(), String> {
        let env = ExprEnv {
            time: 0.0,
            local_time: 0.0,
            frame: 0.0,
            period: (pf.max(1) as f64) / fps.max(1.0),
            loop_t: 0.0,
            base,
            seed,
        };
        eval_sandboxed_expression(src, env).map(|_| ())
    };
    if let Some(crate::animation::MotionDriver::Expression { ref source, period_frames }) = ch.driver {
        check_expr(source, period_frames)?;
    }
    for m in &ch.modifiers {
        if let crate::animation::FCurveModifierKind::Expression { ref source, period_frames, .. } = m.kind {
            check_expr(source, period_frames)?;
        }
    }
    Ok(())
}

fn resolve_domain_frames_for_target(
    nle: &NleProject,
    comp_id: Option<&str>,
    clip_id: Option<u64>,
    scope: &str,
    owner_id: u64,
    seq_frame: f64,
    fps: f64,
) -> (f64, Option<f64>, Option<f64>, Option<f64>, u32, Option<u32>) {
    let work_in = nle.work_in.unwrap_or(0);
    let work_period = nle.work_out.and_then(|o| o.checked_sub(work_in)).filter(|&d| d > 0);
    let map_clip = |cl: &crate::nle::VideoClip| -> (f64, f64) {
        let rel = seq_frame - cl.timeline_start as f64;
        let src = if let Some(ff) = cl.freeze_frame {
            ff as f64
        } else {
            let rate_ratio = if cl.source_fps.is_finite() && cl.source_fps > 0.1 {
                cl.source_fps / fps.max(1.0)
            } else {
                1.0
            };
            let scaled = rel * (cl.speed.clamp(0.1, 16.0) as f64) * rate_ratio;
            if cl.reverse {
                (cl.out_frame as f64 - 1.0 - scaled).max(0.0)
            } else {
                cl.in_frame as f64 + scaled
            }
        };
        (rel, src)
    };
    match scope {
        "clip" | "video_clip" => {
            if let Some(cl) = find_clip_in_tracks_ref(&nle.tracks, owner_id) {
                let (rel, src) = map_clip(cl);
                let comp = if cl.clip_kind == crate::nle::ClipKind::Composition || cl.source_comp_id.is_some() { Some(src) } else { None };
                return (seq_frame, Some(rel), Some(src), comp, work_in, work_period);
            }
            (seq_frame, Some(seq_frame), Some(seq_frame), None, work_in, work_period)
        }
        "image_layer" | "image_master" | "comp_layer" | "comp_master" => {
            // FU-09 / §14.4 / FU-T19: Prefer explicit `clip_id` when inspecting a linked composition through a Video clip!
            if let Some(cid_u64) = clip_id.filter(|&id| id > 0) {
                if let Some(cl) = find_clip_in_tracks_ref(&nle.tracks, cid_u64) {
                    let (rel, comp_f) = map_clip(cl);
                    return (seq_frame, Some(rel), Some(comp_f), Some(comp_f), work_in, work_period);
                }
            }
            let comp_id_opt = comp_id.filter(|s| !s.is_empty()).or_else(|| {
                nle.compositions
                    .iter()
                    .find(|c| {
                        ((scope == "image_layer" || scope == "comp_layer") && layers_contain_id_recursive(&c.layers, owner_id))
                            || ((scope == "image_master" || scope == "comp_master") && !c.master_fx.is_empty())
                    })
                    .map(|c| c.comp_id.as_str())
                    .or(nle.active_comp_id.as_deref())
            });
            if let Some(cid) = comp_id_opt {
                if let Some(cl) = nle.tracks.iter().flat_map(|t| t.clips.iter()).find(|c| {
                    (c.clip_kind == crate::nle::ClipKind::Composition || c.source_comp_id.is_some())
                        && c.source_comp_id.as_deref() == Some(cid)
                }) {
                    let (rel, comp_f) = map_clip(cl);
                    return (seq_frame, Some(rel), Some(comp_f), Some(comp_f), work_in, work_period);
                }
            }
            (seq_frame, Some(seq_frame), Some(seq_frame), Some(seq_frame), work_in, work_period)
        }
        _ => (seq_frame, None, None, None, work_in, work_period),
    }
}

/// FU-02 / FU-T08: Build authoritative list of EVERY registry-eligible animatable numeric property on `fx`
/// (even when `fx.animated_channels` is empty!) with exact base, evaluated, range, and channel metadata.
fn list_animatable_properties_for_effect(
    fx: &EffectLayer,
    anim_ctx: &AnimationEvalContext<'_>,
) -> Vec<serde_json::Value> {
    let mut probe = fx.clone();
    let mut resolved = HashMap::new();
    crate::animation::apply_channels_to_layer_ctx(&mut probe, anim_ctx, Some(&mut resolved));

    let mut out = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut push_prop = |raw_path: &str, label: &str, group: &str, unit: &str| {
        let canon = normalize_channel_path_for_layer(fx, raw_path);
        if !seen.insert(canon.clone()) {
            return;
        }
        let Ok((base, lo, hi)) = crate::animation::validate_channel_path_for_layer(fx, &canon) else {
            return;
        };
        let evaluated = crate::animation::read_layer_param_path(&probe, &canon).unwrap_or(base);
        let ch_opt = fx.animated_channels.iter().find(|c| {
            c.orphan_reason.is_none() && normalize_channel_path_for_layer(fx, &c.path) == canon
        });
        out.push(serde_json::json!({
            "path": canon,
            "label": label,
            "group": group,
            "unit": unit,
            "min": lo,
            "max": hi,
            "base": base,
            "evaluated": evaluated,
            "has_channel": ch_opt.is_some(),
            "enabled": ch_opt.map(|c| c.enabled).unwrap_or(false),
            "key_count": ch_opt.map(|c| c.keys.len()).unwrap_or(0),
            "has_driver": ch_opt.and_then(|c| c.driver.as_ref()).is_some(),
        }));
    };

    push_prop("opacity", "Mix / Opacity", "Blend", "");

    match fx.kind {
        EffectKind::Dither => {
            if let Some(ref dc) = fx.dither_config {
                let algo = dc.dither.algorithm;
                if algo == Algorithm::SpectralPhosphor {
                    for sid in crate::modulation::ALL_SPECTRAL_NUMERIC_IDS {
                        let p = format!("dither.spectral.{}", sid);
                        let lbl = sid.replace('_', " ");
                        let unit = if sid.ends_with("_px") { "px" } else if sid.ends_with("_deg") { "°" } else if sid.ends_with("_rad") { "rad" } else { "" };
                        push_prop(&p, &lbl, "Spectral Phosphor", unit);
                    }
                    if let Some(ref sp) = dc.dither.spectral {
                        let stop_ids = sp.resolved_stop_ids();
                        for (i, sid) in stop_ids.iter().enumerate() {
                            push_prop(&format!("dither.spectral.gradient.{}.pos", sid), &format!("Stop {} Position", i + 1), "Emission Gradient", "");
                        }
                    }
                } else {
                    let info = algo.info();
                    push_prop("dither.pixel_scale", "Pixel Scale", "Dither", "x");
                    if info.uses_spread { push_prop("dither.spread", "Dither Spread", "Dither", ""); }
                    if info.uses_threshold_bias { push_prop("dither.threshold_bias", "Threshold Bias", "Dither", ""); }
                    if info.uses_jitter { push_prop("dither.noise_jitter", "Noise Jitter", "Dither", ""); }
                    if info.uses_error_strength { push_prop("dither.error_strength", "Error Strength", "Diffusion", ""); }
                    if info.uses_error_clamp { push_prop("dither.error_limit", "Error Limit", "Diffusion", ""); }
                    if info.uses_pattern_offset {
                        push_prop("dither.pattern_scale", "Pattern Scale", "Pattern", "x");
                        push_prop("dither.pattern_offset_x", "Pattern Origin X", "Pattern", "px");
                        push_prop("dither.pattern_offset_y", "Pattern Origin Y", "Pattern", "px");
                    }
                    if info.uses_temporal { push_prop("dither.temporal_stability", "Temporal Stability", "Temporal", ""); }
                    if info.uses_halftone {
                        push_prop("dither.halftone_cell", "Halftone Cell", "Halftone", "px");
                        push_prop("dither.halftone_angle", "Halftone Angle", "Halftone", "°");
                        push_prop("dither.halftone_softness", "Halftone Softness", "Halftone", "");
                        push_prop("dither.halftone_dot_gain", "Halftone Dot Gain", "Halftone", "");
                        push_prop("dither.halftone_aspect", "Halftone Aspect", "Halftone", "");
                    }
                    if info.uses_cmyk {
                        push_prop("dither.cmyk_gcr", "CMYK GCR", "CMYK", "");
                        push_prop("dither.cmyk_ink_limit", "CMYK Ink Limit", "CMYK", "");
                    }
                    if info.uses_riemersma {
                        push_prop("dither.riemersma_queue", "Riemersma Queue", "Riemersma", "");
                        push_prop("dither.riemersma_ratio", "Riemersma Ratio", "Riemersma", "");
                    }
                    if info.uses_wave_phase {
                        push_prop("dither.phase_turns", "Wave Phase", "Signal Wave", "turns");
                    }
                    if info.supports_ascii {
                        push_prop("dither.ascii_cell_size", "ASCII Cell Size", "ASCII", "px");
                    }
                    push_prop("dither.alpha_clip", "Alpha Clip", "Alpha", "");
                }
                for (aid, albl, aunit) in [
                    ("dither.adjust.exposure", "Pre Exposure", "EV"),
                    ("dither.adjust.brightness", "Pre Brightness", ""),
                    ("dither.adjust.contrast", "Pre Contrast", ""),
                    ("dither.adjust.gamma", "Pre Gamma", ""),
                    ("dither.adjust.highlights", "Pre Highlights", ""),
                    ("dither.adjust.shadows", "Pre Shadows", ""),
                    ("dither.adjust.saturation", "Pre Saturation", ""),
                    ("dither.adjust.hue_shift", "Pre Hue Shift", "°"),
                    ("dither.adjust.temperature", "Pre Temperature", ""),
                    ("dither.adjust.tint", "Pre Tint", ""),
                    ("dither.adjust.sharpen", "Pre Sharpen", ""),
                    ("dither.adjust.blur", "Pre Blur", "px"),
                    ("dither.adjust.sobel_edge_mix", "Pre Edge Mix", ""),
                ] {
                    push_prop(aid, albl, "Pre-Dither Adjust", aunit);
                }
            }
        }
        EffectKind::SpectralPhosphor => {
            for sid in crate::modulation::ALL_SPECTRAL_NUMERIC_IDS {
                let lbl = sid.replace('_', " ");
                let unit = if sid.ends_with("_px") { "px" } else if sid.ends_with("_deg") { "°" } else if sid.ends_with("_rad") { "rad" } else { "" };
                push_prop(sid, &lbl, "Spectral Phosphor", unit);
            }
            for i in 0..fx.gradient.len() {
                push_prop(&format!("gradient.{}.pos", i), &format!("Stop {} Position", i + 1), "Emission Gradient", "");
            }
        }
        EffectKind::AdvancedGlitch => {
            push_prop("master_mix", "Master Mix", "Glitch Group", "");
            push_prop("seed", "Seed", "Glitch Group", "");
            push_prop("preview_ref_frame", "Preview Ref Frame", "Timing", "f");
            if let Some(ref g) = fx.glitch_group {
                for mac in &g.macros {
                    let p = format!("macro.{}", mac.id);
                    push_prop(&p, &mac.label, "Glitch Macros", "");
                }
                for m in &g.modules {
                    let grp = format!("Module: {}", m.name);
                    let mut keys: Vec<&String> = m.params.keys().collect();
                    keys.sort();
                    for k in keys {
                        let p = format!("mod.{}.{}", m.id, k);
                        let lbl = format!("{} · {}", m.name, k.replace('_', " "));
                        let unit = if k.ends_with("_px") || k == "dx" || k == "dy" {
                            "px"
                        } else if k.ends_with("_deg") {
                            "°"
                        } else if k.ends_with("_frames") {
                            "f"
                        } else {
                            ""
                        };
                        push_prop(&p, &lbl, &grp, unit);
                    }
                }
                for tr in &g.event_tracks {
                    let p = format!("evt.{}.peak", tr.id);
                    let lbl = format!("{} · Peak", tr.name);
                    push_prop(&p, &lbl, "Event Tracks", "");
                }
            }
        }
        EffectKind::ElectronicMaterial => {
            push_prop("material_amount", "Material Amount", "Electronic Material", "");
            push_prop("fg_phase_offset", "FG Phase Offset", "Electronic Material", "turns");
            push_prop("bg_phase_offset", "BG Phase Offset", "Electronic Material", "turns");
            push_prop("fg_speed_multiplier", "FG Speed", "Electronic Material", "x");
            push_prop("bg_speed_multiplier", "BG Speed", "Electronic Material", "x");
            push_prop("texture_amount", "Texture Character", "Electronic Material", "");
            push_prop("texture_directional", "Directional Gabor", "Electronic Material", "");
            push_prop("silhouette_distance", "Rim Displacement", "Electronic Material", "x");
            push_prop("silhouette_visibility", "Silhouette Visibility", "Electronic Material", "");
            push_prop("raster_amount", "Raster Interference", "Electronic Material", "");
            push_prop("breakdown_amount", "Breakdown Amount", "Electronic Material", "");
            push_prop("glare_amount", "Optical Glare", "Electronic Material", "");
            push_prop("rescan_amount", "Virtual Rescan", "Electronic Material", "");
            push_prop("fg_angle_deg", "FG Carrier Angle", "Foreground", "°");
            push_prop("fg_frequency", "FG Frequency", "Foreground", "cyc");
            push_prop("fg_pit_depth", "FG Pit Depth", "Foreground", "");
            push_prop("fg_spark_intensity", "FG Spark Intensity", "Foreground", "");
            push_prop("bg_angle_deg", "BG Carrier Angle", "Background", "°");
            push_prop("bg_frequency", "BG Frequency", "Background", "cyc");
            push_prop("bg_pit_depth", "BG Pit Depth", "Background", "");
            push_prop("bg_palette_mix_b", "BG Palette B Mix", "Background", "");
            push_prop("bg_palette_mix_c", "BG Palette C Mix", "Background", "");
            push_prop("radius_width", "Shape Radius", "Geometry", "w");
            push_prop("center_u", "Shape Center X", "Geometry", "u");
            push_prop("center_v", "Shape Center Y", "Geometry", "v");
            push_prop("beam_pitch_px", "Beam Pitch", "Deflection", "px");
            push_prop("beam_gain", "Beam Gain", "Deflection", "");
            push_prop("beam_mix", "Beam Mix", "Deflection", "");
            push_prop("collapse_scale_y", "Collapse Scale Y", "Collapse", "");
        }
        EffectKind::ModulationStudio => {
            push_prop("coarse_density", "Coarse Density", "Modulation Studio", "x");
            push_prop("fine_density", "Fine Density", "Modulation Studio", "x");
            push_prop("carrier_angle_offset", "Carrier Angle Offset", "Modulation Studio", "°");
            push_prop("fm_depth", "FM Depth", "Modulation Studio", "x");
            push_prop("phase_motion_speed", "Phase Motion Speed", "Modulation Studio", "x");
            push_prop("tonal_band_spread", "Tonal Band Spread", "Modulation Studio", "x");
            push_prop("grain_amount", "Grain Amount", "Modulation Studio", "x");
            push_prop("emission_boost", "Emission Boost", "Modulation Studio", "x");
            push_prop("glare_intensity", "Glare Intensity", "Modulation Studio", "x");
            push_prop("palette_shift", "Palette Shift", "Modulation Studio", "turns");
            push_prop("exposure", "Exposure", "Modulation Studio", "EV");
        }
        _ => {
            let kind_str = format!("{:?}", fx.kind);
            if let Some(sc) = crate::registry::cached_effect_schemas().iter().find(|s| s.kind == kind_str) {
                for p in &sc.params {
                    if matches!(p.kind.as_str(), "float" | "int" | "seed") {
                        push_prop(&p.id, &p.label, &p.group, &p.unit);
                    }
                }
            }
            for i in 0..fx.gradient.len() {
                push_prop(&format!("gradient.{}.pos", i), &format!("Stop {} Position", i + 1), "Gradient", "");
            }
        }
    }
    out
}

/// Ensure cached timeline audio analysis is ready and return the `AudioAnalysisFrame` for `frame_idx` (V1-007).
fn ensure_audio_analysis_for_frame(e: &mut DitherEngine, frame_idx: u32) -> Option<AudioAnalysisFrame> {
    let proj_rate = e.nle.project_rate();
    let audio_tracks = e.nle.effective_audio_tracks();
    let has_audio = audio_tracks.iter().any(|t| !t.muted && !t.clips.is_empty());
    if !has_audio {
        return None;
    }
    let need_reanalyze = match e.cached_audio_analysis {
        Some((rev, _)) => rev != e.audio_tracks_rev,
        None => true,
    };
    if need_reanalyze {
        for tr in &audio_tracks {
            for cl in &tr.clips {
                if !cl.path.is_empty() && !e.audio_cache.contains_key(&cl.path) {
                    if let Ok(buf) = decode_audio_pcm_48k(&cl.path) {
                        e.audio_cache.insert(cl.path.clone(), buf);
                    }
                }
            }
        }
        let tf = e.nle.total_frames().max(frame_idx.saturating_add(1)).max(1);
        let total_samples = ((tf as f64 / proj_rate.to_f64()) * PROJECT_SAMPLE_RATE as f64).ceil() as usize;
        let analysis = if total_samples > 0 && total_samples <= 48_000 * 600 {
            let (mixed, _meter) = mix_audio_block(&audio_tracks, proj_rate, 0, total_samples, PROJECT_SAMPLE_RATE, &e.audio_cache);
            analyze_audio_timeline(&mixed, PROJECT_SAMPLE_RATE, proj_rate, tf)
        } else {
            Vec::new()
        };
        e.cached_audio_analysis = Some((e.audio_tracks_rev, analysis));
    }
    e.cached_audio_analysis
        .as_ref()
        .and_then(|(_, v)| v.get(frame_idx as usize).copied())
}

/// Authoritative transactional animation command API (ANI-02..10, V1-001..007, ENG-01..03):
/// `set_channel`, `remove_channel`, `apply_recipe`, `check_recipe_compat`, `bake_channel`,
/// `eval_effect_channels`, `sample_property_curve`, `toggle_keyframe`, `set_keyframe_at`.
/// Strictly validates explicit target + path + expressions before mutating live state (zero silent fallback!).
#[no_mangle]
pub extern "C" fn ds_animation_command_json(
    engine: *mut DitherEngine,
    cmd_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let Some(raw) = cstr_to_str(cmd_ptr) else {
        return string_to_c("{\"ok\":false,\"error\":\"null json\"}".into());
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return string_to_c("{\"ok\":false,\"error\":\"invalid json\"}".into());
    };
    let op = val.get("op").and_then(|v| v.as_str()).unwrap_or("");
    let scope = val.get("scope").and_then(|v| v.as_str()).unwrap_or("");
    let comp_id = val.get("comp_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
    let clip_id = val.get("clip_id").and_then(|v| v.as_u64()).filter(|&id| id > 0);
    let owner_id = val.get("owner_id").and_then(|v| v.as_u64()).unwrap_or(0);
    let effect_id = val.get("effect_id").and_then(|v| v.as_u64()).unwrap_or(0);
    let fps = if e.workspace_mode == 1 {
        e.nle.project_rate().to_f64()
    } else {
        e.active_comp_timing().1
    };

    match op {
        "set_channel" => {
            let Some(ch_val) = val.get("channel") else {
                return string_to_c("{\"ok\":false,\"error\":\"missing channel\"}".into());
            };
            let mut ch: crate::animation::AnimatedChannel = match serde_json::from_value(ch_val.clone()) {
                Ok(c) => c,
                Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": format!("parse channel: {err}")}).to_string()),
            };
            let proj_seed = e.nle.project_seed;
            // Pre-validate on a cloned EffectLayer BEFORE pushing undo or mutating live state!
            let canonical_path = {
                let fx = match resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id) {
                    Ok(f) => f,
                    Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
                };
                let canon = normalize_channel_path_for_layer(fx, &ch.path);
                ch.path = canon.clone();
                ch.orphan_reason = None;
                let base = match crate::animation::validate_channel_path_for_layer(fx, &ch.path) {
                    Ok((b, _, _)) => b,
                    Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
                };
                if let Err(err) = validate_channel_expressions(&ch, base, fps, proj_seed ^ effect_id) {
                    return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string());
                }
                let mut probe = fx.clone();
                if let Some(slot) = probe.animated_channels.iter_mut().find(|c| normalize_channel_path_for_layer(fx, &c.path) == canon) {
                    *slot = ch.clone();
                } else {
                    probe.animated_channels.push(ch.clone());
                }
                if let Err(err) = validate_and_normalize_channels_for_layer(&mut probe, true) {
                    return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string());
                }
                canon
            };
            e.undo_history.push_before_edit(&format!("Animate {}", canonical_path), &e.config, &e.nle);
            let fx = resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id).unwrap();
            let pos = fx.animated_channels.iter().position(|c| normalize_channel_path_for_layer(fx, &c.path) == canonical_path);
            if let Some(i) = pos {
                fx.animated_channels[i] = ch.clone();
            } else {
                fx.animated_channels.push(ch.clone());
            }
            if canonical_path == "dither.phase_turns" {
                if let Some(ref mut dc) = fx.dither_config {
                    dc.dither.phase_override = true;
                }
            }
            let _ = validate_and_normalize_channels_for_layer(fx, false);
            e.sync_comp_bidirectional(comp_id);
            e.cached_nle_raw = None;
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.render_now();
            string_to_c(serde_json::json!({"ok": true, "path": canonical_path, "revision": e.nle_state_rev}).to_string())
        }
        "toggle_keyframe" | "set_keyframe_at" => {
            let raw_path = val.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let value = val.get("value").and_then(|v| v.as_f64()).unwrap_or(0.0);
            if !value.is_finite() {
                return string_to_c("{\"ok\":false,\"error\":\"non-finite keyframe value\"}".into());
            }
            let seq_f = val.get("frame").and_then(|v| v.as_f64()).unwrap_or(e.current_frame as f64);
            let (sf, clf, srcf, cmpf, ls, lp) = resolve_domain_frames_for_target(&e.nle, comp_id, clip_id, scope, owner_id, seq_f, fps);
            let canonical_path = {
                let fx = match resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id) {
                    Ok(f) => f,
                    Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
                };
                let canon = normalize_channel_path_for_layer(fx, raw_path);
                if let Err(err) = crate::animation::validate_channel_path_for_layer(fx, &canon) {
                    return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string());
                }
                canon
            };
            let proj_seed = e.nle.project_seed;
            let skip_undo = val.get("skip_undo").and_then(|v| v.as_bool()).unwrap_or(false);
            if !skip_undo {
                e.undo_history.push_before_edit(&format!("Keyframe {}", canonical_path), &e.config, &e.nle);
            }
            let fx = resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id).unwrap();
            let existing_idx = fx.animated_channels.iter().position(|c| normalize_channel_path_for_layer(fx, &c.path) == canonical_path);
            let ch_idx = match existing_idx {
                Some(i) => i,
                None => {
                    let default_domain = match scope {
                        "clip" | "video_clip" => crate::animation::TimeDomain::ClipLocal,
                        "image_layer" | "image_master" | "comp_layer" | "comp_master" => crate::animation::TimeDomain::Composition,
                        _ => crate::animation::TimeDomain::Sequence,
                    };
                    fx.animated_channels.push(crate::animation::AnimatedChannel {
                        path: canonical_path.clone(),
                        enabled: true,
                        domain: default_domain,
                        ..crate::animation::AnimatedChannel::default()
                    });
                    fx.animated_channels.len() - 1
                }
            };
            let empty_map = HashMap::new();
            let domain = fx.animated_channels[ch_idx].domain;
            let ctx = AnimationEvalContext {
                sequence_frame: sf,
                clip_local_frame: clf,
                source_frame: srcf,
                comp_local_frame: cmpf,
                loop_start_frame: ls,
                loop_period_frames: lp,
                fps,
                seed: proj_seed ^ effect_id,
                audio: None,
                prior_values: &empty_map,
            };
            let key_frame = ctx.frame_for_domain(domain);
            let ch = &mut fx.animated_channels[ch_idx];
            let mut action_taken = "added";
            let req_interp = match val.get("interp").and_then(|v| v.as_str()).unwrap_or("EaseInOut") {
                "Linear" | "linear" => crate::animation::KeyInterp::Linear,
                "Hold" | "hold" | "Step" => crate::animation::KeyInterp::Hold,
                "EaseIn" | "ease_in" => crate::animation::KeyInterp::EaseIn,
                "EaseOut" | "ease_out" => crate::animation::KeyInterp::EaseOut,
                "Bezier" | "bezier" => crate::animation::KeyInterp::Bezier,
                _ => crate::animation::KeyInterp::EaseInOut,
            };
            if let Some(pos) = ch.keys.iter().position(|k| (k.frame - key_frame).abs() < 0.5) {
                if op == "toggle_keyframe" {
                    ch.keys.remove(pos);
                    action_taken = "removed";
                } else {
                    ch.keys[pos].value = value;
                    action_taken = "updated";
                }
            } else {
                ch.keys.push(crate::animation::CurveKey {
                    frame: key_frame,
                    value,
                    interp: req_interp,
                    ..crate::animation::CurveKey::default()
                });
                ch.keys.sort_by(|a, b| a.frame.partial_cmp(&b.frame).unwrap_or(std::cmp::Ordering::Equal));
            }
            if canonical_path == "dither.phase_turns" {
                if let Some(ref mut dc) = fx.dither_config {
                    dc.dither.phase_override = true;
                }
            }
            e.sync_comp_bidirectional(comp_id);
            e.cached_nle_raw = None;
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.render_now();
            string_to_c(serde_json::json!({"ok": true, "path": canonical_path, "frame": key_frame, "action": action_taken, "revision": e.nle_state_rev}).to_string())
        }
        "remove_channel" => {
            let path = val.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let canon = match resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id) {
                Ok(fx) => normalize_channel_path_for_layer(fx, path),
                Err(_) => return string_to_c("{\"ok\":false,\"error\":\"target effect not found\"}".into()),
            };
            e.undo_history.push_before_edit(&format!("Clear Animation {}", canon), &e.config, &e.nle);
            let removed = {
                let fx = resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id).unwrap();
                let before = fx.animated_channels.len();
                let keep: Vec<bool> = fx
                    .animated_channels
                    .iter()
                    .map(|c| c.path != path && normalize_channel_path_for_layer(fx, &c.path) != canon)
                    .collect();
                let mut idx = 0usize;
                fx.animated_channels.retain(|_| {
                    let k = keep[idx];
                    idx += 1;
                    k
                });
                before.saturating_sub(fx.animated_channels.len())
            };
            e.sync_comp_bidirectional(comp_id);
            e.cached_nle_raw = None;
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.render_now();
            string_to_c(serde_json::json!({"ok": true, "removed": removed, "revision": e.nle_state_rev}).to_string())
        }
        "check_recipe_compat" => {
            let period_frames = val.get("period_frames").and_then(|v| v.as_u64()).unwrap_or(150).max(2) as u32;
            let cycles = val.get("cycles").and_then(|v| v.as_i64()).unwrap_or(1) as i32;
            let fx = match resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id) {
                Ok(f) => f.clone(),
                Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
            };
            let presets = builtin_motion_presets(period_frames, cycles);
            let items: Vec<serde_json::Value> = presets.iter().map(|p| {
                match resolve_recipe_for_layer(p, &fx) {
                    Ok(chs) => serde_json::json!({
                        "id": p.id, "name": p.name, "description": p.description,
                        "compatible": true, "reason": null,
                        "paths": chs.iter().map(|c| c.path.clone()).collect::<Vec<_>>(),
                    }),
                    Err(reason) => serde_json::json!({
                        "id": p.id, "name": p.name, "description": p.description,
                        "compatible": false, "reason": reason, "paths": [],
                    }),
                }
            }).collect();
            string_to_c(serde_json::json!({"ok": true, "recipes": items}).to_string())
        }
        "apply_recipe" => {
            let recipe_id = val.get("recipe_id").and_then(|v| v.as_str()).unwrap_or("");
            let period_frames = val.get("period_frames").and_then(|v| v.as_u64()).unwrap_or(150).max(2) as u32;
            let cycles = val.get("cycles").and_then(|v| v.as_i64()).unwrap_or(1) as i32;
            let presets = builtin_motion_presets(period_frames, cycles);
            let Some(preset) = presets.into_iter().find(|p| p.id == recipe_id) else {
                return string_to_c(serde_json::json!({"ok": false, "error": format!("Unknown motion recipe '{}'", recipe_id)}).to_string());
            };
            let matched = {
                let fx = match resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id) {
                    Ok(f) => f,
                    Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
                };
                match resolve_recipe_for_layer(&preset, fx) {
                    Ok(m) => m,
                    Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
                }
            };
            e.undo_history.push_before_edit(&format!("Apply Recipe: {}", preset.name), &e.config, &e.nle);
            let fx = resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id).unwrap();
            let mut applied_paths = Vec::new();
            for mut ch in matched {
                if matches!(scope, "image_layer" | "image_master" | "comp_layer" | "comp_master") {
                    ch.domain = crate::animation::TimeDomain::Composition;
                }
                let canon = normalize_channel_path_for_layer(fx, &ch.path);
                applied_paths.push(canon.clone());
                if canon == "dither.phase_turns" {
                    if let Some(ref mut dc) = fx.dither_config {
                        dc.dither.phase_override = true;
                    }
                }
                let pos = fx.animated_channels.iter().position(|c| normalize_channel_path_for_layer(fx, &c.path) == canon);
                if let Some(i) = pos {
                    fx.animated_channels[i] = ch;
                } else {
                    fx.animated_channels.push(ch);
                }
            }
            let _ = validate_and_normalize_channels_for_layer(fx, false);
            e.sync_comp_bidirectional(comp_id);
            e.cached_nle_raw = None;
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.render_now();
            string_to_c(serde_json::json!({"ok": true, "applied_paths": applied_paths, "revision": e.nle_state_rev}).to_string())
        }
        "change_dither_algorithm" => {
            // FU-05 / FU-T09: Switch an existing Dither effect's algorithm IN-PLACE without adding a duplicate pass!
            let algo_str = val.get("algorithm").and_then(|v| v.as_str()).unwrap_or("");
            let Some(new_algo) = Algorithm::ALL.iter().copied().find(|a| a.info().id == algo_str || a.info().name == algo_str) else {
                return string_to_c(serde_json::json!({"ok": false, "error": format!("Unknown dither algorithm '{}'", algo_str)}).to_string());
            };
            {
                let fx = match resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id) {
                    Ok(f) => f,
                    Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
                };
                if fx.kind != EffectKind::Dither {
                    return string_to_c(serde_json::json!({"ok": false, "error": format!("Effect id={} is {:?}, not a Dither effect", effect_id, fx.kind)}).to_string());
                }
            }
            e.undo_history.push_before_edit(&format!("Switch Algorithm -> {}", new_algo.info().name), &e.config, &e.nle);
            let fx = resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id).unwrap();
            let dc = fx.dither_config.get_or_insert_with(RenderConfig::default);
            dc.dither.algorithm = new_algo;
            let _ = validate_and_normalize_channels_for_layer(fx, false);
            let orphaned: Vec<serde_json::Value> = fx
                .animated_channels
                .iter()
                .filter_map(|c| c.orphan_reason.as_ref().map(|r| serde_json::json!({"path": c.path, "reason": r})))
                .collect();
            e.sync_comp_bidirectional(comp_id);
            e.cached_nle_raw = None;
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.render_now();
            string_to_c(serde_json::json!({
                "ok": true,
                "effect_id": effect_id,
                "algorithm": new_algo.info().id,
                "orphaned_channels": orphaned,
                "revision": e.nle_state_rev
            }).to_string())
        }
        "list_animatable_properties" => {
            // FU-02 / FU-T08: Return ALL eligible properties on the target effect (even with 0 channels!)
            let frame = val.get("frame").and_then(|v| v.as_f64()).unwrap_or(e.current_frame as f64);
            let fx = match resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id) {
                Ok(f) => f.clone(),
                Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
            };
            let aud = ensure_audio_analysis_for_frame(e, frame.max(0.0).round() as u32);
            let (sf, clf, srcf, cmpf, ls, lp) = resolve_domain_frames_for_target(&e.nle, comp_id, clip_id, scope, owner_id, frame, fps);
            let empty_map = HashMap::new();
            let anim_ctx = AnimationEvalContext {
                sequence_frame: sf,
                clip_local_frame: clf,
                source_frame: srcf,
                comp_local_frame: cmpf,
                loop_start_frame: ls,
                loop_period_frames: lp,
                fps,
                seed: e.nle.project_seed,
                audio: aud,
                prior_values: &empty_map,
            };
            let props = list_animatable_properties_for_effect(&fx, &anim_ctx);
            string_to_c(serde_json::json!({
                "ok": true,
                "effect_id": effect_id,
                "effect_name": fx.name,
                "mapped_source_frame": cmpf.or(srcf),
                "properties": props
            }).to_string())
        }
        "bake_channel" => {
            let raw_path = val.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let start_f = val.get("start_frame").and_then(|v| v.as_u64()).unwrap_or(0).min(1_000_000) as u32;
            let end_f = val
                .get("end_frame")
                .and_then(|v| v.as_u64())
                .unwrap_or(150)
                .clamp(start_f as u64 + 1, (start_f as u64).saturating_add(100_000)) as u32;
            let step = val.get("step").and_then(|v| v.as_u64()).unwrap_or(1).clamp(1, 10_000) as u32;
            let proj_seed = e.nle.project_seed;
            let (fx_clone, canon_path) = match resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id) {
                Ok(f) => {
                    let cp = normalize_channel_path_for_layer(f, raw_path);
                    (f.clone(), cp)
                }
                Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
            };
            let Some(ch) = fx_clone.animated_channels.iter().find(|c| normalize_channel_path_for_layer(&fx_clone, &c.path) == canon_path).cloned() else {
                return string_to_c(serde_json::json!({"ok": false, "error": format!("No animation channel '{}' to bake", canon_path)}).to_string());
            };
            let mut frames = Vec::new();
            let mut f = start_f;
            while f <= end_f && frames.len() < 100_000 {
                frames.push(f as f64);
                if f == end_f { break; }
                f = f.saturating_add(step).min(end_f);
            }
            let mut audio_per_frame: Vec<Option<AudioAnalysisFrame>> = Vec::with_capacity(frames.len());
            for &fr in &frames {
                audio_per_frame.push(ensure_audio_analysis_for_frame(e, fr.max(0.0).round() as u32));
            }
            let nle_snap = e.nle.clone();
            let empty_map = HashMap::new();
            let mut frame_idx_cursor = 0usize;
            let samples = match sample_layer_channel_curve_with(&fx_clone, &canon_path, &frames, |fr| {
                let (sf, clf, srcf, cmpf, ls, lp) = resolve_domain_frames_for_target(&nle_snap, comp_id, clip_id, scope, owner_id, fr, fps);
                let aud = audio_per_frame.get(frame_idx_cursor).copied().flatten();
                frame_idx_cursor = (frame_idx_cursor + 1).min(audio_per_frame.len().saturating_sub(1));
                AnimationEvalContext {
                    sequence_frame: sf,
                    clip_local_frame: clf,
                    source_frame: srcf,
                    comp_local_frame: cmpf,
                    loop_start_frame: ls,
                    loop_period_frames: lp,
                    fps,
                    seed: proj_seed ^ fx_clone.id,
                    audio: aud,
                    prior_values: &empty_map,
                }
            }) {
                Ok(s) => s,
                Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
            };
            let baked: Vec<crate::animation::CurveKey> = samples
                .into_iter()
                .map(|pt| crate::animation::CurveKey {
                    frame: pt.domain_frame,
                    value: pt.evaluated,
                    interp: crate::animation::KeyInterp::Linear,
                    ..crate::animation::CurveKey::default()
                })
                .collect();
            e.undo_history.push_before_edit(&format!("Bake Animation {}", canon_path), &e.config, &e.nle);
            let fx = resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id).unwrap();
            let pos = fx.animated_channels.iter().position(|c| normalize_channel_path_for_layer(fx, &c.path) == canon_path);
            if let Some(i) = pos {
                let slot = &mut fx.animated_channels[i];
                slot.path = canon_path.clone();
                slot.domain = ch.domain;
                slot.keys = baked;
                slot.driver = None;
                slot.modifiers.clear();
            }
            e.sync_comp_bidirectional(comp_id);
            e.cached_nle_raw = None;
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.render_now();
            string_to_c(serde_json::json!({"ok": true, "path": canon_path, "revision": e.nle_state_rev}).to_string())
        }
        "eval_effect_channels" => {
            let frame = val.get("frame").and_then(|v| v.as_f64()).unwrap_or(e.current_frame as f64);
            let fx = match resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id) {
                Ok(f) => f.clone(),
                Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
            };
            let aud = ensure_audio_analysis_for_frame(e, frame.max(0.0).round() as u32);
            let (sf, clf, srcf, cmpf, ls, lp) = resolve_domain_frames_for_target(&e.nle, comp_id, clip_id, scope, owner_id, frame, fps);
            let empty_map = HashMap::new();
            let anim_ctx = AnimationEvalContext {
                sequence_frame: sf,
                clip_local_frame: clf,
                source_frame: srcf,
                comp_local_frame: cmpf,
                loop_start_frame: ls,
                loop_period_frames: lp,
                fps,
                seed: e.nle.project_seed,
                audio: aud,
                prior_values: &empty_map,
            };
            let mut bases = serde_json::Map::new();
            let mut evaluated = serde_json::Map::new();
            let mut domain_frames = serde_json::Map::new();
            let mut probe = fx.clone();
            let mut resolved_cache: HashMap<String, f64> = HashMap::new();
            crate::animation::apply_channels_to_layer_ctx(&mut probe, &anim_ctx, Some(&mut resolved_cache));
            for ch in &fx.animated_channels {
                if ch.orphan_reason.is_some() { continue; }
                let b = crate::animation::read_layer_param_path(&fx, &ch.path).unwrap_or(0.0);
                let ev = crate::animation::read_layer_param_path(&probe, &ch.path).unwrap_or(b);
                bases.insert(ch.path.clone(), serde_json::json!(b));
                evaluated.insert(ch.path.clone(), serde_json::json!(ev));
                domain_frames.insert(ch.path.clone(), serde_json::json!(anim_ctx.frame_for_domain(ch.domain)));
            }
            string_to_c(serde_json::json!({
                "ok": true,
                "frame": frame,
                "mapped_source_frame": cmpf.or(srcf),
                "values": evaluated,
                "base_values": bases,
                "domain_frames": domain_frames
            }).to_string())
        }
        "sample_property_curve" => {
            // V1-005 / ENG-T10 / FU-09: Single authoritative Rust batch curve evaluator for Value & Speed graphs!
            let raw_path = val.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let fx = match resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, owner_id, effect_id) {
                Ok(f) => f.clone(),
                Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
            };
            let canon_path = normalize_channel_path_for_layer(&fx, raw_path);
            let sample_frames: Vec<f64> = if let Some(arr) = val.get("frames").and_then(|v| v.as_array()) {
                arr.iter().filter_map(|x| x.as_f64()).take(512).collect()
            } else {
                let start_f = val.get("start_frame").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let end_f = val.get("end_frame").and_then(|v| v.as_f64()).unwrap_or(149.0).max(start_f + 1.0);
                let count = val.get("samples").and_then(|v| v.as_u64()).unwrap_or(160).clamp(2, 512) as usize;
                (0..count)
                    .map(|i| start_f + (end_f - start_f) * (i as f64 / (count - 1) as f64))
                    .collect()
            };
            if sample_frames.is_empty() {
                return string_to_c("{\"ok\":false,\"error\":\"empty sample_frames\"}".into());
            }
            let mut audio_vec: Vec<Option<AudioAnalysisFrame>> = Vec::with_capacity(sample_frames.len());
            for &fr in &sample_frames {
                audio_vec.push(ensure_audio_analysis_for_frame(e, fr.max(0.0).round() as u32));
            }
            let nle_snap = e.nle.clone();
            let proj_seed = e.nle.project_seed;
            let empty_map = HashMap::new();
            let mut idx = 0usize;
            match sample_layer_channel_curve_with(&fx, &canon_path, &sample_frames, |fr| {
                let (sf, clf, srcf, cmpf, ls, lp) = resolve_domain_frames_for_target(&nle_snap, comp_id, clip_id, scope, owner_id, fr, fps);
                let aud = audio_vec.get(idx).copied().flatten();
                idx = (idx + 1).min(audio_vec.len().saturating_sub(1));
                AnimationEvalContext {
                    sequence_frame: sf,
                    clip_local_frame: clf,
                    source_frame: srcf,
                    comp_local_frame: cmpf,
                    loop_start_frame: ls,
                    loop_period_frames: lp,
                    fps,
                    seed: proj_seed,
                    audio: aud,
                    prior_values: &empty_map,
                }
            }) {
                Ok(pts) => {
                    let base = crate::animation::read_layer_param_path(&fx, &canon_path).unwrap_or(0.0);
                    let wrap = property_wrap_period(&fx, &canon_path);
                    string_to_c(serde_json::json!({
                        "ok": true,
                        "path": canon_path,
                        "base": base,
                        "wrap_period": wrap,
                        "samples": pts,
                    }).to_string())
                }
                Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
            }
        }
        _ => string_to_c(serde_json::json!({"ok": false, "error": format!("Unknown animation op '{}'", op)}).to_string()),
    }
}

/// UX-007: Extract a discrete palette from the current frame WITHOUT mutating `e.config`!
#[no_mangle]
pub extern "C" fn ds_extract_palette_scoped_json(
    engine: *mut DitherEngine,
    count: u32,
    use_kmeans: c_int,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else {
        return string_to_c("{\"ok\":false,\"colors\":[]}".into());
    };
    let method = if use_kmeans != 0 {
        QuantizeMethod::KMeansOkLab
    } else {
        QuantizeMethod::MedianCut
    };
    let sample_buf = if !e.orig_matched_rgba.is_empty() {
        &e.orig_matched_rgba
    } else {
        &e.src_rgba
    };
    let colors = extract_palette(sample_buf, count.clamp(2, 64) as usize, method);
    string_to_c(serde_json::json!({"ok": true, "colors": colors}).to_string())
}

#[derive(Deserialize)]
#[serde(default)]
struct ImageExportSpec {
    output_path: String,
    format: String, // "png" | "jpeg" | "webp"
    quality: u8,
    flatten_alpha: bool,
    flatten_bg: [u8; 3],
    /// Optional target export resolution (0 = native canvas)
    width: u32,
    height: u32,
    /// "fit" | "fill" | "crop" | "stretch"
    fit_mode: String,
    /// "smooth" | "nearest"
    sampling: String,
}

impl Default for ImageExportSpec {
    fn default() -> Self {
        Self {
            output_path: String::new(),
            format: "png".into(),
            quality: 92,
            flatten_alpha: false,
            flatten_bg: [0, 0, 0],
            width: 0,
            height: 0,
            fit_mode: "fit".into(),
            sampling: "smooth".into(),
        }
    }
}

/// Unified Deliver Still Image export (PNG / JPEG with flatten background / WebP) excluding guide layers!
#[no_mangle]
pub extern "C" fn ds_export_image_spec_json(
    engine: *mut DitherEngine,
    spec_ptr: *const c_char,
) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let Some(raw) = cstr_to_str(spec_ptr) else {
        return string_to_c("{\"ok\":false,\"error\":\"null spec\"}".into());
    };
    let spec: ImageExportSpec = match serde_json::from_str(raw) {
        Ok(s) => s,
        Err(err) => {
            return string_to_c(serde_json::json!({"ok": false, "error": format!("parse spec: {err}")}).to_string());
        }
    };
    if spec.output_path.is_empty() {
        return string_to_c("{\"ok\":false,\"error\":\"Output path is empty\"}".into());
    }

    // Re-render with `is_export = true` when image_doc is active so Guide Layers are excluded!
    let (mut rgba, mut w, mut h) = if e.workspace_mode == 0 && e.nle.image_doc_enabled && e.nle.image_doc.is_some() {
        let doc = e.nle.image_doc.as_ref().unwrap().clone();
        let comp_lookup: HashMap<String, &ImageDocument> = e
            .nle
            .compositions
            .iter()
            .map(|c| (c.comp_id.clone(), c))
            .collect();
        let (is_timed, comp_fps) = match doc.timing {
            Some(ref t) => (true, t.fps()),
            None => (false, e.nle.project_rate().to_f64()),
        };
        let cw = if doc.canvas_width > 0 { doc.canvas_width } else { e.src_w.max(1) };
        let ch = if doc.canvas_height > 0 { doc.canvas_height } else { e.src_h.max(1) };
        let (work_in, work_period) = match (e.nle.work_in, e.nle.work_out) {
            (Some(wi), Some(wo)) if wo > wi => (wi, (wo - wi).max(1)),
            _ => (0, doc.timing.as_ref().map(|t| t.duration_frames.max(1)).unwrap_or(150)),
        };
        let ctx = RenderContext::for_frame(e.current_frame, comp_fps, cw, ch)
            .with_domains(
                e.current_frame as f64,
                None,
                Some(e.current_frame as f64),
                Some(e.current_frame as f64),
                work_in,
                Some(work_period),
            );
        render_image_document_ex(
            &doc,
            &e.src_rgba,
            e.src_w,
            e.src_h,
            &e.config,
            &ctx,
            is_timed,
            true,
            &comp_lookup,
            e.custom_pattern.as_ref(),
            &mut e.nle_image_cache,
            None,
            0,
        )
    } else if e.workspace_mode != 0 && !spec.flatten_alpha && spec.format.to_lowercase() != "jpeg" && spec.format.to_lowercase() != "jpg" {
        // Re-render current NLE frame respecting transparent stage so Video still exports keep full alpha!
        let opaque_bg = !e.nle.transparent_stage;
        let (raw, cw, ch) = crate::nle::composite_nle_frame_ex(
            &e.nle,
            e.current_frame,
            0,
            &e.config,
            e.custom_pattern.as_ref(),
            &mut e.nle_video_cache,
            &mut e.nle_image_cache,
            &mut e.nle_streams,
            None,
            None,
            opaque_bg,
        );
        if e.nle.effect_layers.is_empty() {
            (raw, cw, ch)
        } else {
            let proj_fps = e.nle.project_rate().to_f64();
            let ctx = RenderContext::for_frame(e.current_frame, proj_fps, cw, ch);
            let marker_times: Vec<f64> = e
                .nle
                .markers
                .iter()
                .map(|m| crate::timecode::RationalTime::from_frames(m.frame as i64, e.nle.project_rate()).to_seconds())
                .collect();
            let fx_out = crate::nle::apply_effect_layers_v2_driven(
                &raw,
                cw,
                ch,
                &ctx,
                true,
                &e.config,
                &e.nle.effect_layers,
                e.custom_pattern.as_ref(),
                None,
                &e.nle.procedural_drivers,
                e.nle.project_seed,
                None,
                &marker_times,
            );
            (fx_out, cw, ch)
        }
    } else {
        if e.last_render_proxy {
            e.interactive_drag = false;
            e.render_now();
        }
        (e.out_rgba.clone(), e.out_w, e.out_h)
    };

    let fmt = spec.format.to_lowercase();
    let needs_flatten = spec.flatten_alpha || fmt == "jpeg" || fmt == "jpg";
    if spec.width >= 16 && spec.height >= 16 && (spec.width != w || spec.height != h) {
        let matte = if needs_flatten {
            [spec.flatten_bg[0], spec.flatten_bg[1], spec.flatten_bg[2], 255]
        } else {
            [0, 0, 0, 0]
        };
        let fit_mode = if spec.fit_mode.trim().is_empty() { "fit" } else { spec.fit_mode.trim() };
        let sampling = if spec.sampling.trim().is_empty() { "smooth" } else { spec.sampling.trim() };
        rgba = crate::compositor::rescale_frame_rgba(&rgba, w, h, spec.width, spec.height, fit_mode, sampling, matte);
        w = spec.width;
        h = spec.height;
    }
    if needs_flatten {
        let [br, bg, bb] = spec.flatten_bg;
        for px in rgba.chunks_exact_mut(4) {
            let a = px[3] as f32 / 255.0;
            let inv = 1.0 - a;
            px[0] = (px[0] as f32 * a + br as f32 * inv).round().clamp(0.0, 255.0) as u8;
            px[1] = (px[1] as f32 * a + bg as f32 * inv).round().clamp(0.0, 255.0) as u8;
            px[2] = (px[2] as f32 * a + bb as f32 * inv).round().clamp(0.0, 255.0) as u8;
            px[3] = 255;
        }
    }

    let Some(img) = image::RgbaImage::from_raw(w, h, rgba) else {
        return string_to_c("{\"ok\":false,\"error\":\"Invalid output buffer\"}".into());
    };
    let save_res: Result<(), String> = if fmt == "jpeg" || fmt == "jpg" {
        let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
        let mut out_bytes = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out_bytes, spec.quality.clamp(1, 100));
        enc.encode_image(&rgb)
            .map_err(|err| format!("JPEG encode failed: {err}"))
            .and_then(|_| {
                crate::project_io::atomic_write_verified(std::path::Path::new(&spec.output_path), &out_bytes)
                    .map(|_| ())
            })
    } else if fmt == "webp" {
        image::DynamicImage::ImageRgba8(img)
            .save_with_format(&spec.output_path, image::ImageFormat::WebP)
            .map_err(|err| format!("WebP save failed: {err}"))
    } else if fmt == "tiff" || fmt == "tif" {
        image::DynamicImage::ImageRgba8(img)
            .save_with_format(&spec.output_path, image::ImageFormat::Tiff)
            .map_err(|err| format!("TIFF save failed: {err}"))
    } else {
        img.save_with_format(&spec.output_path, image::ImageFormat::Png)
            .map_err(|err| format!("PNG save failed: {err}"))
    };

    match save_res {
        Ok(()) => {
            let bytes = std::fs::metadata(&spec.output_path).map(|m| m.len()).unwrap_or(0);
            string_to_c(
                serde_json::json!({
                    "ok": true,
                    "path": spec.output_path,
                    "width": w,
                    "height": h,
                    "format": fmt,
                    "bytes": bytes,
                })
                .to_string(),
            )
        }
        Err(err) => {
            e.last_error = err.clone();
            string_to_c(serde_json::json!({"ok": false, "error": err}).to_string())
        }
    }
}

/// Source Monitor preview renderer for Project Bin assets & editable compositions (ST-15)!
#[no_mangle]
pub extern "C" fn ds_render_source_preview(
    engine: *mut DitherEngine,
    source_id_or_path: *const c_char,
    frame_idx: u32,
    w: u32,
    h: u32,
    dst_ptr: *mut u8,
    dst_len: usize,
) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let Some(key) = cstr_to_str(source_id_or_path) else { return 0; };
    if dst_ptr.is_null() { return 0; }
    let pw = w.clamp(64, 960);
    let ph = h.clamp(48, 720);
    let need = (pw as usize) * (ph as usize) * 4;
    if dst_len < need { return 0; }

    // 1. Check if `key` matches an editable composition ID (`comp:...` or exact `comp_id`)
    let comp_key = key.strip_prefix("comp:").unwrap_or(key);
    if let Some(doc) = e.nle.compositions.iter().find(|c| c.comp_id == comp_key).cloned() {
        let comp_lookup: HashMap<String, &ImageDocument> = e
            .nle
            .compositions
            .iter()
            .map(|c| (c.comp_id.clone(), c))
            .collect();
        let fps = doc.timing.as_ref().map(|t| t.fps()).unwrap_or(e.nle.fps);
        let ctx = RenderContext::for_frame(frame_idx, fps, doc.canvas_width.max(64), doc.canvas_height.max(64));
        let (buf, cw, ch) = render_image_document_ex(
            &doc,
            &e.src_rgba,
            e.src_w,
            e.src_h,
            &e.config,
            &ctx,
            doc.timing.is_some(),
            false,
            &comp_lookup,
            e.custom_pattern.as_ref(),
            &mut e.nle_image_cache,
            None,
            0,
        );
        let fitted = crate::compositor::transform_rgba_to_canvas(
            &buf, cw, ch, pw, ph, &crate::compositor::Transform2D::default(),
        );
        if fitted.len() != need { return 0; }
        unsafe { std::ptr::copy_nonoverlapping(fitted.as_ptr(), dst_ptr, need); }
        return 1;
    }

    // 2. Otherwise inspect file path (image or video)
    let lower = key.to_lowercase();
    let is_img = lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".bmp");
    let raw_opt = if is_img {
        if let Some(cached) = e.nle_image_cache.get(key) {
            Some(cached.clone())
        } else if let Ok(im) = image::open(key) {
            let rgba = im.to_rgba8();
            let tup = (rgba.as_raw().clone(), rgba.width(), rgba.height());
            e.nle_image_cache.insert(key.to_string(), tup.clone());
            Some(tup)
        } else {
            None
        }
    } else {
        let info_opt = if let Some(cached) = e.nle_video_cache.get(key) {
            Some(cached.clone())
        } else if let Ok(probed) = probe_video(key) {
            e.nle_video_cache.insert(key.to_string(), probed.clone());
            Some(probed)
        } else {
            None
        };
        info_opt.and_then(|info| decode_video_frame(&info, frame_idx, pw).ok())
    };
    let Some((buf, sw, sh)) = raw_opt else { return 0; };
    let fitted = crate::compositor::transform_rgba_to_canvas(
        &buf, sw, sh, pw, ph, &crate::compositor::Transform2D::default(),
    );
    if fitted.len() != need { return 0; }
    unsafe { std::ptr::copy_nonoverlapping(fitted.as_ptr(), dst_ptr, need); }
    1
}

// ============================================================================
// Milestones 4–6 FFI Endpoints (SVG Vector, Riso Plates, 16-bit/HDR, Loop Cert,
// Flash Safety, Custom WGSL Validator, Signal Graph DAG — SYN-032..SYN-042)
// ============================================================================

#[no_mangle]
pub extern "C" fn ds_export_svg_json(engine: *mut DitherEngine, req_json: *const c_char) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let Some(raw) = cstr_to_str(req_json) else {
        return string_to_c("{\"ok\":false,\"error\":\"null json\"}".into());
    };
    let val: serde_json::Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": format!("parse: {err}")}).to_string()),
    };
    let out_path = val.get("path").and_then(|v| v.as_str()).unwrap_or("");
    if out_path.is_empty() {
        return string_to_c("{\"ok\":false,\"error\":\"missing output path\"}".into());
    }
    let opts: crate::vector_export::SvgExportOptions = serde_json::from_value(val.clone()).unwrap_or_default();
    if opts.mode.trim() == "composition_geometry" {
        let Some(ref doc) = e.nle.image_doc else {
            return string_to_c("{\"ok\":false,\"error\":\"no layered image composition active\"}".into());
        };
        return match crate::vector_export::export_composition_geometry_svg(
            doc,
            std::path::Path::new(out_path),
            opts.ppi,
            opts.bleed_mm,
            opts.crop_marks,
        ) {
            Ok(rep) => string_to_c(serde_json::json!({"ok": true, "report": rep}).to_string()),
            Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
        };
    }
    let (buf, w, h) = if !e.out_rgba.is_empty() && e.out_w > 0 && e.out_h > 0 {
        (&e.out_rgba, e.out_w, e.out_h)
    } else if !e.src_rgba.is_empty() && e.src_w > 0 && e.src_h > 0 {
        (&e.src_rgba, e.src_w, e.src_h)
    } else {
        return string_to_c("{\"ok\":false,\"error\":\"no rendered or source image loaded\"}".into());
    };
    match crate::vector_export::export_svg_file(buf, w, h, std::path::Path::new(out_path), &opts) {
        Ok(rep) => string_to_c(serde_json::json!({"ok": true, "report": rep}).to_string()),
        Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
    }
}

#[no_mangle]
pub extern "C" fn ds_export_riso_plates_json(engine: *mut DitherEngine, req_json: *const c_char) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let Some(raw) = cstr_to_str(req_json) else {
        return string_to_c("{\"ok\":false,\"error\":\"null json\"}".into());
    };
    let val: serde_json::Value = serde_json::from_str(raw).unwrap_or_default();
    let out_dir = val.get("dir").and_then(|v| v.as_str()).unwrap_or("");
    if out_dir.is_empty() {
        return string_to_c("{\"ok\":false,\"error\":\"missing output dir\"}".into());
    }
    let preset = val.get("ink_set").and_then(|v| v.as_str()).unwrap_or("pink_blue_yellow");
    let screen_px = val.get("screen_px").and_then(|v| v.as_f64()).unwrap_or(5.0) as f32;
    let (buf, w, h) = if !e.out_rgba.is_empty() && e.out_w > 0 && e.out_h > 0 {
        (&e.out_rgba, e.out_w, e.out_h)
    } else if !e.src_rgba.is_empty() && e.src_w > 0 && e.src_h > 0 {
        (&e.src_rgba, e.src_w, e.src_h)
    } else {
        return string_to_c("{\"ok\":false,\"error\":\"no image loaded\"}".into());
    };
    match crate::vector_export::export_riso_plates_dir(buf, w, h, std::path::Path::new(out_dir), preset, screen_px) {
        Ok(files) => string_to_c(serde_json::json!({"ok": true, "files": files}).to_string()),
        Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
    }
}

#[no_mangle]
pub extern "C" fn ds_export_high_bitdepth_json(engine: *mut DitherEngine, req_json: *const c_char) -> *mut c_char {
    ffi_catch_json("{\"ok\":false,\"error\":\"internal panic\"}", || {
        let Some(e) = (unsafe { engine.as_mut() }) else {
            return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
        };
        let Some(raw) = cstr_to_str(req_json) else {
            return string_to_c("{\"ok\":false,\"error\":\"null json\"}".into());
        };
        let val: serde_json::Value = serde_json::from_str(raw).unwrap_or_default();
        let path = val.get("path").and_then(|v| v.as_str()).unwrap_or("");
        let fmt = val.get("format").and_then(|v| v.as_str()).unwrap_or("png16");
        if path.is_empty() {
            return string_to_c("{\"ok\":false,\"error\":\"missing output path\"}".into());
        }

        // BUG-001 & BUG-002 & IMP-012: Preserve full 16-bit / scene-linear HDR float precision via `ImageSurface`
        // across any chain of float-compatible effects (Bloom/Glare v3, ColorGrade, Vignette, TransferFunction, Wavefolder, SignalMixer).
        let mut barrier_fx: Option<String> = None;
        let mut active_fx: Vec<crate::nle::EffectLayer> = Vec::new();
        if e.workspace_mode == 1 {
            barrier_fx = Some("VideoTimeline8Bit".into());
        } else if e.nle.image_doc_enabled {
            if let Some(ref doc) = e.nle.image_doc {
                let is_src_layer = doc.layers.first().map(|l| match &l.content {
                    ImageLayerContent::PrimaryMedia => true,
                    ImageLayerContent::Media { path } => path == &e.source_path,
                    ImageLayerContent::Asset { path, .. } => path == &e.source_path,
                    _ => false,
                }).unwrap_or(false);
                let single_primary_ok = doc.layers.len() == 1
                    && is_src_layer
                    && doc.layers[0].visible
                    && (doc.layers[0].opacity - 1.0).abs() <= 1e-3
                    && doc.layers[0].blend_mode == crate::nle::BlendMode::Normal
                    && doc.layers[0].transform.is_identity()
                    && !doc.layers[0].mask.is_active()
                    && (doc.canvas_width == 0 || doc.canvas_width == e.src_w)
                    && (doc.canvas_height == 0 || doc.canvas_height == e.src_h);
                if single_primary_ok {
                    active_fx.extend(doc.layers[0].effects.iter().filter(|fx| fx.enabled).cloned());
                    active_fx.extend(doc.master_fx.iter().filter(|fx| fx.enabled).cloned());
                } else {
                    barrier_fx = Some("Compositor8Bit".into());
                }
            }
        } else {
            active_fx.extend(e.nle.image_effect_layers.iter().filter(|fx| fx.enabled).cloned());
        }
        if barrier_fx.is_none() {
            barrier_fx = active_fx
                .iter()
                .find(|fx| !crate::signal::effect_layer_supports_f32(fx))
                .map(|fx| format!("{:?}", fx.kind));
        }

        if barrier_fx.is_none() {
            if let Some(ref f32_src) = e.src_f32_rgba {
                let w = e.src_w;
                let h = e.src_h;
                let exact_len = (w as usize).saturating_mul(h as usize).saturating_mul(4);
                if w > 0 && h > 0 && f32_src.len() == exact_len {
                    let is_linear_out = fmt == "hdr" || fmt == "exr";
                    let need_linear = is_linear_out || !active_fx.is_empty();
                    let out_rgba_f32 = if !need_linear {
                        f32_src.clone()
                    } else {
                        let mut surf = if e.src_is_hdr {
                            crate::signal::ImageSurface::from_f32_linear(
                                f32_src.clone(),
                                w,
                                h,
                                crate::signal::SurfacePrecision::F32Linear,
                            )
                        } else {
                            crate::signal::ImageSurface::from_f32_srgb(
                                f32_src,
                                w,
                                h,
                                crate::signal::SurfacePrecision::U16,
                            )
                        };
                        for fx in &active_fx {
                            surf = crate::signal::apply_effect_layer_f32(&surf, fx, None);
                        }
                        if is_linear_out {
                            surf.rgba_f32
                        } else {
                            let apply_tm = e.src_is_hdr || active_fx.iter().any(|fx| fx.kind == EffectKind::Bloom);
                            surf.to_srgb_f32(apply_tm)
                        }
                    };
                    let res = if fmt == "exr" {
                        crate::exr_io::write_exr_rgba_f32(&out_rgba_f32, w, h, std::path::Path::new(path))
                            .map(|_| path.to_string())
                    } else if fmt == "hdr" {
                        crate::vector_export::export_linear_hdr_f32(&out_rgba_f32, w, h, std::path::Path::new(path))
                    } else {
                        crate::vector_export::export_16bit_image_f32(&out_rgba_f32, w, h, std::path::Path::new(path))
                    };
                    return match res {
                        Ok(p) => string_to_c(serde_json::json!({
                            "ok": true,
                            "path": p,
                            "format": fmt,
                            "precision_preserved": true,
                            "source_bit_depth": e.src_bit_depth,
                            "quantization_barrier": serde_json::Value::Null
                        }).to_string()),
                        Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
                    };
                }
            }
        }

        let (buf, w, h) = if !e.out_rgba.is_empty() && e.out_w > 0 && e.out_h > 0 {
            (&e.out_rgba, e.out_w, e.out_h)
        } else if !e.src_rgba.is_empty() && e.src_w > 0 && e.src_h > 0 {
            (&e.src_rgba, e.src_w, e.src_h)
        } else {
            return string_to_c("{\"ok\":false,\"error\":\"no image loaded\"}".into());
        };
        let res = if fmt == "exr" {
            let surf = crate::signal::ImageSurface::from_u8_srgb(buf, w, h);
            crate::exr_io::write_exr_rgba_f32(&surf.rgba_f32, w, h, std::path::Path::new(path))
                .map(|_| path.to_string())
        } else if fmt == "hdr" {
            crate::vector_export::export_linear_hdr(buf, w, h, std::path::Path::new(path))
        } else {
            crate::vector_export::export_16bit_image(buf, w, h, std::path::Path::new(path))
        };
        match res {
            Ok(p) => string_to_c(serde_json::json!({
                "ok": true,
                "path": p,
                "format": fmt,
                "precision_preserved": false,
                "source_bit_depth": e.src_bit_depth,
                "quantization_barrier": barrier_fx.unwrap_or_else(|| "8-bit source or composite".into())
            }).to_string()),
            Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
        }
    })
}

#[no_mangle]
pub extern "C" fn ds_certify_loop_json(engine: *mut DitherEngine, period_frames: u32) -> *mut c_char {
    ffi_catch_json("{\"ok\":false,\"error\":\"internal panic\"}", || {
        let Some(e) = (unsafe { engine.as_mut() }) else {
            return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
        };
        let period = period_frames.clamp(2, 600);
        let saved_frame = e.current_frame;
        let saved_rendered_frame = e.rendered_frame;
        let saved_out = e.out_rgba.clone();
        let saved_w = e.out_w;
        let saved_h = e.out_h;
        let saved_hist = std::mem::take(&mut e.temporal_history);
        let is_stateful = e.has_active_temporal_fx();

        // BUG-013: Run in isolated temporal state; warm up stateful effects through a full cycle before testing seam!
        let (f0, fp) = if is_stateful {
            for f in 0..period {
                e.current_frame = f;
                e.render_now();
            }
            let end_cycle1 = e.out_rgba.clone();
            for f in period..(period * 2) {
                e.current_frame = f;
                e.render_now();
            }
            let end_cycle2 = e.out_rgba.clone();
            (end_cycle1, end_cycle2)
        } else {
            e.current_frame = 0;
            e.render_now();
            let a = e.out_rgba.clone();
            e.current_frame = period;
            e.render_now();
            let b = e.out_rgba.clone();
            (a, b)
        };

        // Restore live editor state untouched
        e.temporal_history = saved_hist;
        e.current_frame = saved_frame;
        e.rendered_frame = saved_rendered_frame;
        e.out_rgba = saved_out;
        e.out_w = saved_w;
        e.out_h = saved_h;
        let report = crate::temporal::certify_loop_frames(&f0, &fp);
        let converged = !matches!(report.status, crate::temporal::LoopCertification::NotCertified);
        string_to_c(serde_json::json!({
            "ok": true,
            "stateful": is_stateful,
            "converged": converged,
            "report": report
        }).to_string())
    })
}

#[no_mangle]
pub extern "C" fn ds_analyze_flash_json(engine: *mut DitherEngine, sample_frames: u32) -> *mut c_char {
    ffi_catch_json("{\"ok\":false,\"error\":\"internal panic\"}", || {
        let Some(e) = (unsafe { engine.as_mut() }) else {
            return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
        };
        let total_comp = if e.nle.has_clips() { e.nle.total_frames().max(2) } else { e.active_comp_timing().0.max(2) };
        let count = if sample_frames == 0 { total_comp.min(600) } else { sample_frames.clamp(2, 600) };
        let saved_frame = e.current_frame;
        let saved_rendered_frame = e.rendered_frame;
        let saved_out = e.out_rgba.clone();
        let saved_w = e.out_w;
        let saved_h = e.out_h;
        let saved_hist = std::mem::take(&mut e.temporal_history);

        // Stream linear relative luminance 1 frame at a time — ZERO multi-frame RAM clones (saves ~1–2 GiB at 4K!)
        let mut lumas: Vec<f32> = Vec::with_capacity(count as usize);
        for f in 0..count {
            e.current_frame = f;
            e.render_now();
            lumas.push(crate::graph::frame_mean_linear_luma(&e.out_rgba, e.out_w, e.out_h));
        }

        e.temporal_history = saved_hist;
        e.current_frame = saved_frame;
        e.rendered_frame = saved_rendered_frame;
        e.out_rgba = saved_out;
        e.out_w = saved_w;
        e.out_h = saved_h;
        let fps = (if e.nle.has_clips() { e.nle.fps } else { e.active_comp_timing().1 }).max(1.0) as f32;
        let report = crate::graph::analyze_photosensitivity_lumas(&lumas, fps, Some(total_comp));
        string_to_c(serde_json::json!({
            "ok": true,
            "analyzed_frames": count,
            "total_comp_frames": total_comp,
            "full_duration": count >= total_comp,
            "report": report
        }).to_string())
    })
}

#[no_mangle]
pub extern "C" fn ds_validate_shader_pkg_json(pkg_json: *const c_char) -> *mut c_char {
    let Some(raw) = cstr_to_str(pkg_json) else {
        return string_to_c("{\"valid\":false,\"placeholder_disabled\":true,\"errors\":[\"null json\"]}".into());
    };
    let rep = crate::graph::validate_custom_shader_package_json(raw);
    string_to_c(serde_json::to_string(&rep).unwrap_or_else(|_| "{\"valid\":false}".into()))
}

#[no_mangle]
pub extern "C" fn ds_execute_custom_shader_json(
    engine: *mut DitherEngine,
    pkg_json: *const c_char,
) -> *mut c_char {
    ffi_catch_json("{\"ok\":false,\"error\":\"internal panic\"}", || {
        let Some(e) = (unsafe { engine.as_mut() }) else {
            return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
        };
        let Some(raw) = cstr_to_str(pkg_json) else {
            return string_to_c("{\"ok\":false,\"error\":\"null json\"}".into());
        };
        let (buf, w, h) = if !e.out_rgba.is_empty() && e.out_w > 0 && e.out_h > 0 {
            (&e.out_rgba, e.out_w, e.out_h)
        } else if !e.src_rgba.is_empty() && e.src_w > 0 && e.src_h > 0 {
            (&e.src_rgba, e.src_w, e.src_h)
        } else {
            return string_to_c("{\"ok\":false,\"error\":\"no image loaded\"}".into());
        };
        match crate::gpu::execute_custom_wgsl_shader(buf, w, h, raw, &[]) {
            Ok(out) => {
                e.out_rgba = out;
                e.out_w = w;
                e.out_h = h;
                string_to_c(serde_json::json!({"ok": true, "width": w, "height": h}).to_string())
            }
            Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
        }
    })
}

#[no_mangle]
pub extern "C" fn ds_compile_signal_graph_json(graph_json: *const c_char) -> *mut c_char {
    let Some(raw) = cstr_to_str(graph_json) else {
        return string_to_c("{\"ok\":false,\"error\":\"null json\"}".into());
    };
    let g: crate::graph::SignalGraph = match serde_json::from_str(raw) {
        Ok(g) => g,
        Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": format!("parse: {err}")}).to_string()),
    };
    let plan = g.compile_plan();
    string_to_c(serde_json::to_string(&plan).unwrap_or_else(|_| "{\"ok\":false}".into()))
}

#[no_mangle]
pub extern "C" fn ds_signal_stats_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let same_len = e.src_rgba.len() == e.out_rgba.len();
    let stats = crate::dsp::compute_signal_statistics(
        &e.out_rgba,
        if same_len { Some(e.src_rgba.as_slice()) } else { None },
    );
    let qdiag = if same_len {
        Some(crate::dsp::compute_quantization_diagnostics(&e.src_rgba, &e.out_rgba))
    } else {
        None
    };
    string_to_c(serde_json::json!({"ok": true, "stats": stats, "quantization": qdiag}).to_string())
}

/// Redacted local studio diagnostics bundle (§23.3).
#[no_mangle]
pub extern "C" fn ds_export_diagnostics_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let gpu = crate::gpu::get_gpu_status();
    let schemas = crate::registry::cached_effect_schemas().len();
    let presets = crate::preset_store::builtin_preset_records().len();
    string_to_c(
        serde_json::json!({
            "ok": true,
            "schema_count": schemas,
            "builtin_preset_count": presets,
            "canvas": [e.out_w, e.out_h],
            "current_frame": e.current_frame,
            "gpu_active": crate::gpu::is_gpu_active(),
            "gpu_info": gpu,
            "redacted": true,
        })
        .to_string(),
    )
}

fn collect_layer_effects_mut<'a>(layers: &'a mut [ImageLayer], out: &mut Vec<&'a mut EffectLayer>) {
    for layer in layers {
        for fx in &mut layer.effects {
            out.push(fx);
        }
        if let ImageLayerContent::Group { children } = &mut layer.content {
            collect_layer_effects_mut(children, out);
        }
    }
}

fn collect_layer_effects_snapshot(layers: &[ImageLayer], out: &mut Vec<EffectLayer>) {
    for layer in layers {
        out.extend(layer.effects.iter().cloned());
        if let ImageLayerContent::Group { children } = &layer.content {
            collect_layer_effects_snapshot(children, out);
        }
    }
}

fn apply_params_to_layers(layers: &mut [ImageLayer], params: &HashMap<String, f32>) -> usize {
    let mut total = 0usize;
    for layer in layers {
        total += crate::graph::SceneBank::apply_params_to_effects(params, &mut layer.effects);
        if let ImageLayerContent::Group { children } = &mut layer.content {
            total += apply_params_to_layers(children, params);
        }
    }
    total
}

fn active_effects_mut(e: &mut DitherEngine) -> Vec<&mut EffectLayer> {
    let mut out: Vec<&mut EffectLayer> = Vec::new();
    if e.workspace_mode == 1 {
        for tr in &mut e.nle.tracks {
            for clip in &mut tr.clips {
                for fx in &mut clip.effects {
                    out.push(fx);
                }
            }
        }
        for fx in &mut e.nle.effect_layers {
            out.push(fx);
        }
    } else if e.nle.image_doc_enabled {
        if let Some(ref mut doc) = e.nle.image_doc {
            collect_layer_effects_mut(&mut doc.layers, &mut out);
            for fx in &mut doc.master_fx {
                out.push(fx);
            }
        }
    } else {
        for fx in &mut e.nle.image_effect_layers {
            out.push(fx);
        }
    }
    out
}

fn active_effects_snapshot(e: &DitherEngine) -> Vec<EffectLayer> {
    let mut out: Vec<EffectLayer> = Vec::new();
    if e.workspace_mode == 1 {
        for tr in &e.nle.tracks {
            for clip in &tr.clips {
                out.extend(clip.effects.iter().cloned());
            }
        }
        out.extend(e.nle.effect_layers.iter().cloned());
    } else if e.nle.image_doc_enabled {
        if let Some(ref doc) = e.nle.image_doc {
            collect_layer_effects_snapshot(&doc.layers, &mut out);
            out.extend(doc.master_fx.iter().cloned());
        }
    } else {
        out.extend(e.nle.image_effect_layers.iter().cloned());
    }
    out
}

fn apply_params_to_active_effects(e: &mut DitherEngine, params: &HashMap<String, f32>) -> usize {
    let mut total = 0usize;
    if e.workspace_mode == 1 {
        for tr in &mut e.nle.tracks {
            for clip in &mut tr.clips {
                total += crate::graph::SceneBank::apply_params_to_effects(params, &mut clip.effects);
            }
        }
        total += crate::graph::SceneBank::apply_params_to_effects(params, &mut e.nle.effect_layers);
    } else if e.nle.image_doc_enabled {
        if let Some(ref mut doc) = e.nle.image_doc {
            total += apply_params_to_layers(&mut doc.layers, params);
            total += crate::graph::SceneBank::apply_params_to_effects(params, &mut doc.master_fx);
        }
    } else {
        total += crate::graph::SceneBank::apply_params_to_effects(params, &mut e.nle.image_effect_layers);
    }
    total
}

/// Unified Studio Labs & Live I/O command dispatcher (SignalGraph, Matrix/Glyph/Diffusion Lab,
/// Non-Destructive Brush Masks, Cue Show Runner, Automation Recorder, Opt-in Capture/Monitor/OSC/MIDI).
#[no_mangle]
pub extern "C" fn ds_studio_labs_command_json(
    engine: *mut DitherEngine,
    cmd_json: *const c_char,
) -> *mut c_char {
    ffi_catch_json("{\"ok\":false,\"error\":\"internal panic\"}", || {
        let Some(e) = (unsafe { engine.as_mut() }) else {
            return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
        };
        let Some(raw) = cstr_to_str(cmd_json) else {
            return string_to_c("{\"ok\":false,\"error\":\"null json\"}".into());
        };
        let v: serde_json::Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": format!("parse: {err}")}).to_string()),
        };
        let cmd = v.get("cmd").and_then(|x| x.as_str()).unwrap_or("");
        match cmd {
            "compile_graph" => {
                let graph_val = v.get("graph").cloned().unwrap_or_else(|| v.clone());
                let g: crate::graph::SignalGraph = match serde_json::from_value(graph_val) {
                    Ok(g) => g,
                    Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": format!("graph parse: {err}")}).to_string()),
                };
                let plan = g.compile_plan();
                if !plan.ok {
                    let err_msg = plan.error.as_deref().unwrap_or("invalid graph").to_string();
                    return string_to_c(serde_json::json!({"ok": false, "error": err_msg, "plan": plan}).to_string());
                }
                let (w, h) = if e.src_w > 0 && e.src_h > 0 { (e.src_w, e.src_h) } else { (e.out_w, e.out_h) };
                let src_surf = if let Some(ref f32_buf) = e.src_f32_rgba {
                    if e.src_is_hdr {
                        crate::signal::ImageSurface::from_f32_linear(f32_buf.clone(), w, h, crate::signal::SurfacePrecision::F32Linear)
                    } else {
                        crate::signal::ImageSurface::from_f32_srgb(f32_buf, w, h, crate::signal::SurfacePrecision::U16)
                    }
                } else {
                    crate::signal::ImageSurface::from_u8_srgb(&e.src_rgba, w, h)
                };
                match crate::graph::execute_signal_graph(&g, &src_surf, &mut e.graph_state) {
                    Ok(outputs) => {
                        let out_node = g.nodes.iter().rev().find(|n| n.kind.trim() == "Output").map(|n| n.id.clone())
                            .or_else(|| plan.order.last().cloned());
                        if let Some(ref oid) = out_node {
                            if let Some(val) = outputs.get(oid) {
                                let img = val.as_image(w, h);
                                e.out_rgba = img.to_u8_srgb(e.src_is_hdr);
                                e.out_w = w;
                                e.out_h = h;
                                if let Some(ref mut mon) = e.shared_monitor {
                                    let _ = mon.publish(&e.out_rgba, e.out_w, e.out_h);
                                }
                            }
                        }
                        let mut keys: Vec<String> = outputs.keys().cloned().collect();
                        keys.sort();
                        string_to_c(serde_json::json!({
                            "ok": true,
                            "rendered": true,
                            "plan": plan,
                            "outputs": keys,
                            "output_node": out_node
                        }).to_string())
                    }
                    Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
                }
            }
            "run_custom_shader" => {
                let src = v.get("source").and_then(|x| x.as_str()).unwrap_or("");
                let (buf, w, h) = if !e.out_rgba.is_empty() && e.out_w > 0 && e.out_h > 0 {
                    (&e.out_rgba, e.out_w, e.out_h)
                } else {
                    (&e.src_rgba, e.src_w, e.src_h)
                };
                match crate::gpu::execute_custom_wgsl_shader(buf, w, h, src, &[]) {
                    Ok(out) => {
                        e.out_rgba = out;
                        e.out_w = w;
                        e.out_h = h;
                        string_to_c(serde_json::json!({"ok": true, "rendered": true, "width": w, "height": h}).to_string())
                    }
                    Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
                }
            }
            "apply_threshold_matrix" => {
                let csv = v.get("csv").and_then(|x| x.as_str()).unwrap_or("");
                let name = v
                    .get("name")
                    .or_else(|| v.get("preset"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("Custom Matrix");
                let glyph_ramp = v.get("glyph_ramp").and_then(|x| x.as_str()).unwrap_or("");
                match crate::authoring::ThresholdMatrixAsset::from_csv("studio_lab_matrix", name, csv) {
                    Ok(asset) => {
                        let w = asset.width;
                        let h = asset.height;
                        e.custom_pattern = Some(asset.to_custom_threshold_pattern());
                        e.custom_pattern_path = format!("lab:{name}");
                        e.custom_diffusion_asset = None;
                        e.config.dither.algorithm = Algorithm::CustomPattern;
                        // Propagate CustomPattern into active EffectKind::Dither layers so ImageDoc/Video immediately uses the matrix!
                        let mut updated_dither_layers = 0usize;
                        for fx in active_effects_mut(e) {
                            if fx.kind == EffectKind::Dither {
                                let cfg = fx.dither_config.get_or_insert_with(RenderConfig::default);
                                cfg.dither.algorithm = Algorithm::CustomPattern;
                                updated_dither_layers += 1;
                            }
                        }
                        e.sync_active_comp_to_registry();
                        e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                        e.render_now();
                        let mut glyph_applied = false;
                        let gr = glyph_ramp.trim();
                        if !gr.is_empty() {
                            let bank_res = if gr.contains('|') {
                                let pats: Vec<&str> = gr.split('|').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
                                crate::authoring::GlyphTileBank::from_ascii_ramps("lab_glyph", name, 4, 4, &pats)
                            } else {
                                // Map density ramp characters (e.g. " .:-=+*#%@") to ordered 4x4 tonal tiles
                                let chars: Vec<char> = glyph_ramp.chars().collect();
                                let n = chars.len().max(2);
                                let mut glyphs = Vec::with_capacity(n);
                                for idx in 0..n {
                                    let fill = ((idx as f32 / (n - 1) as f32) * 16.0).round() as usize;
                                    let mut tile = vec![0u8; 16];
                                    let order = [5, 6, 9, 10, 1, 2, 4, 7, 8, 11, 13, 14, 0, 3, 12, 15];
                                    for &pos in order.iter().take(fill.min(16)) {
                                        tile[pos] = 255;
                                    }
                                    glyphs.push(tile);
                                }
                                Ok(crate::authoring::GlyphTileBank {
                                    id: "lab_glyph".into(),
                                    name: name.into(),
                                    tile_w: 4,
                                    tile_h: 4,
                                    glyphs,
                                })
                            };
                            match bank_res {
                                Ok(bank) => {
                                    e.out_rgba = bank.render_glyph_mosaic(&e.out_rgba, e.out_w, e.out_h, [240, 240, 245], [16, 18, 24]);
                                    if let Some(ref mut mon) = e.shared_monitor {
                                        let _ = mon.publish(&e.out_rgba, e.out_w, e.out_h);
                                    }
                                    glyph_applied = true;
                                }
                                Err(err) => {
                                    return string_to_c(serde_json::json!({"ok": false, "error": format!("glyph ramp: {err}")}).to_string());
                                }
                            }
                        }
                        string_to_c(serde_json::json!({
                            "ok": true,
                            "rendered": true,
                            "sync_nle": updated_dither_layers > 0,
                            "updated_dither_layers": updated_dither_layers,
                            "glyph_applied": glyph_applied,
                            "width": w,
                            "height": h
                        }).to_string())
                    }
                    Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
                }
            }
            "apply_glyph_mosaic" => {
                let bank = crate::authoring::GlyphTileBank::block_ramp_4x4();
                let (buf, w, h) = if !e.src_rgba.is_empty() && e.src_w > 0 && e.src_h > 0 {
                    (&e.src_rgba, e.src_w, e.src_h)
                } else {
                    (&e.out_rgba, e.out_w, e.out_h)
                };
                e.out_rgba = bank.render_glyph_mosaic(buf, w, h, [242, 242, 248], [16, 18, 24]);
                e.out_w = w;
                e.out_h = h;
                string_to_c(serde_json::json!({"ok": true, "rendered": true, "glyphs": bank.glyphs.len()}).to_string())
            }
            "apply_causal_diffusion" => {
                let csv = v.get("csv").and_then(|x| x.as_str()).unwrap_or("1,0,7; -1,1,3; 0,1,5; 1,1,1");
                let serpentine = v.get("serpentine").and_then(|x| x.as_bool()).unwrap_or(true);
                match crate::authoring::CausalDiffusionAsset::from_taps_csv("lab_diff", "Custom Diffusion", csv, serpentine) {
                    Ok(asset) => {
                        let taps_len = asset.taps.len();
                        e.custom_diffusion_asset = Some(asset);
                        e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                        e.render_now();
                        string_to_c(serde_json::json!({"ok": true, "rendered": true, "taps": taps_len}).to_string())
                    }
                    Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
                }
            }
            "brush_add_stroke" => {
                let mode = match v.get("mode").and_then(|x| x.as_str()).unwrap_or("effect") {
                    "dither" | "dither_mask" => crate::authoring::BrushMode::DitherMask,
                    "density" => crate::authoring::BrushMode::Density,
                    "direction" => crate::authoring::BrushMode::Direction,
                    "erase" => crate::authoring::BrushMode::Erase,
                    _ => crate::authoring::BrushMode::EffectMask,
                };
                let radius = v.get("radius").and_then(|x| x.as_f64()).unwrap_or(32.0) as f32;
                let hardness = v.get("hardness").and_then(|x| x.as_f64()).unwrap_or(0.6) as f32;
                let opacity = v.get("opacity").and_then(|x| x.as_f64()).unwrap_or(1.0) as f32;
                let value = v.get("value").and_then(|x| x.as_f64()).unwrap_or(1.0) as f32;
                let pts: Vec<crate::authoring::BrushPoint> = v.get("points")
                    .and_then(|x| serde_json::from_value(x.clone()).ok())
                    .unwrap_or_default();
                if pts.is_empty() {
                    return string_to_c("{\"ok\":false,\"error\":\"empty brush stroke\"}".into());
                }
                let sid = e.brush_next_id;
                e.brush_next_id = e.brush_next_id.saturating_add(1);
                e.brush_layer.push_stroke(crate::authoring::BrushStroke {
                    id: sid,
                    mode,
                    radius_px: radius,
                    hardness,
                    opacity,
                    value,
                    points: pts,
                });
                e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                e.render_now();
                string_to_c(serde_json::json!({"ok": true, "rendered": true, "strokes": e.brush_layer.strokes.len()}).to_string())
            }
            "brush_undo" => {
                let changed = e.brush_layer.undo();
                if changed {
                    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                    e.render_now();
                }
                string_to_c(serde_json::json!({"ok": true, "changed": changed, "rendered": changed, "strokes": e.brush_layer.strokes.len()}).to_string())
            }
            "brush_redo" => {
                let changed = e.brush_layer.redo();
                if changed {
                    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                    e.render_now();
                }
                string_to_c(serde_json::json!({"ok": true, "changed": changed, "rendered": changed, "strokes": e.brush_layer.strokes.len()}).to_string())
            }
            "brush_clear" => {
                e.brush_layer.clear();
                e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                e.render_now();
                string_to_c(serde_json::json!({"ok": true, "rendered": true, "strokes": 0}).to_string())
            }
            "auto_record_toggle" => {
                let armed = v.get("armed").and_then(|x| x.as_bool()).unwrap_or(false);
                if armed {
                    let fx_id = v.get("effect_id").and_then(|x| x.as_u64()).unwrap_or_else(|| {
                        active_effects_snapshot(e).first().map(|f| f.id).unwrap_or(1)
                    });
                    let param = v.get("param").and_then(|x| x.as_str()).unwrap_or("intensity");
                    e.auto_recorder.start(fx_id, param);
                } else {
                    e.auto_recorder.cancel();
                }
                string_to_c(serde_json::json!({"ok": true, "armed": e.auto_recorder.armed}).to_string())
            }
            "auto_record_sample" => {
                let frame = v.get("frame").and_then(|x| x.as_f64()).unwrap_or(e.current_frame as f64);
                let val = v.get("value").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
                e.auto_recorder.record(frame, val);
                string_to_c(serde_json::json!({"ok": true, "samples": e.auto_recorder.samples.len()}).to_string())
            }
            "auto_bake" => {
                let tol = v.get("tolerance").and_then(|x| x.as_f64()).unwrap_or(0.015) as f32;
                let target_id = e.auto_recorder.target_effect_id;
                let target_path = e.auto_recorder.target_path.clone();
                let keys = e.auto_recorder.stop_and_bake(tol);
                let legacy = crate::live_io::curve_keys_to_legacy_keyframes(&keys);
                let baked_count = legacy.len();
                if baked_count > 0 {
                    for fx in active_effects_mut(e) {
                        if fx.id == target_id || target_id == 0 {
                            if let Some(tr) = fx.keyframes.iter_mut().find(|t| t.param == target_path) {
                                tr.keyframes = legacy.clone();
                            } else {
                                fx.keyframes.push(crate::keyframes::KeyframeTrack {
                                    param: target_path.clone(),
                                    keyframes: legacy.clone(),
                                });
                            }
                            break;
                        }
                    }
                    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                }
                string_to_c(serde_json::json!({"ok": true, "keyframes": baked_count, "param": target_path}).to_string())
            }
            "cue_capture" => {
                let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("Cue").trim();
                let morph = v.get("morph_sec").and_then(|x| x.as_f64()).unwrap_or(1.0) as f32;
                let fx = active_effects_snapshot(e);
                let id = format!("cue_{}", e.cue_runner.cues.len() + 1);
                let label = if name.is_empty() { id.clone() } else { name.to_string() };
                let snap = crate::graph::SceneBank::capture_snapshot(&id, &label, &fx);
                e.scene_bank.snapshots.push(snap.clone());
                e.cue_runner.add_cue(crate::live_io::CueEntry {
                    id: id.clone(),
                    name: label.clone(),
                    snapshot: snap,
                    transition_sec: morph.max(0.0),
                    auto_follow_sec: v.get("auto_follow_sec").and_then(|x| x.as_f64()).map(|f| f as f32),
                });
                let names: Vec<String> = e.cue_runner.cues.iter().map(|c| c.name.clone()).collect();
                string_to_c(serde_json::json!({"ok": true, "cues": names, "count": names.len()}).to_string())
            }
            "cue_go" | "cue_next" | "cue_prev" => {
                if let Some(ms) = v.get("morph_sec").and_then(|x| x.as_f64()) {
                    if let Some(idx) = v.get("index").and_then(|x| x.as_u64()) {
                        if let Some(c) = e.cue_runner.cues.get_mut(idx as usize) {
                            c.transition_sec = (ms as f32).max(0.0);
                        }
                    }
                }
                let ok = match cmd {
                    "cue_next" => e.cue_runner.next_cue(),
                    "cue_prev" => e.cue_runner.prev_cue(),
                    _ => {
                        let idx = v.get("index").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
                        e.cue_runner.go_cue(idx)
                    }
                };
                let mut rendered = false;
                if ok {
                    if let Some(params) = e.cue_runner.advance(0.0) {
                        if apply_params_to_active_effects(e, &params) > 0 {
                            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                            e.render_now();
                            rendered = true;
                        }
                    }
                }
                string_to_c(serde_json::json!({"ok": ok, "rendered": rendered, "active_idx": e.cue_runner.active_idx, "transitioning": e.cue_runner.is_transitioning()}).to_string())
            }
            "cue_tick" => {
                let dt = v.get("dt").and_then(|x| x.as_f64()).unwrap_or(1.0 / 30.0) as f32;
                let mut rendered = false;
                if let Some(params) = e.cue_runner.advance(dt) {
                    if apply_params_to_active_effects(e, &params) > 0 {
                        e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                        e.render_now();
                        rendered = true;
                    }
                }
                string_to_c(serde_json::json!({"ok": true, "rendered": rendered, "transitioning": e.cue_runner.is_transitioning()}).to_string())
            }
            "live_list_devices" => {
                let cap = crate::live_io::enumerate_capture_devices();
                let midi = crate::live_io::enumerate_midi_devices();
                string_to_c(serde_json::json!({"ok": true, "capture_devices": cap, "midi_devices": midi}).to_string())
            }
            "live_capture_toggle" => {
                let enabled = v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false);
                if !enabled {
                    e.live_capture.stop();
                    return string_to_c("{\"ok\":true,\"active\":false}".into());
                }
                let dev = v.get("device").and_then(|x| x.as_str()).unwrap_or("/dev/video0");
                let w = v.get("width").and_then(|x| x.as_u64()).unwrap_or(640) as u32;
                let h = v.get("height").and_then(|x| x.as_u64()).unwrap_or(360) as u32;
                let fps = v.get("fps").and_then(|x| x.as_f64()).unwrap_or(30.0) as f32;
                let rec = v.get("record_path").and_then(|x| x.as_str());
                match e.live_capture.start(dev, w, h, fps, rec) {
                    Ok(()) => {
                        e.last_capture_seq = 0;
                        string_to_c(serde_json::json!({"ok": true, "active": true, "device": dev}).to_string())
                    }
                    Err(err) => string_to_c(serde_json::json!({"ok": false, "active": false, "error": err}).to_string()),
                }
            }
            "live_capture_poll" => {
                let connected = e.live_capture.is_connected();
                let active = e.live_capture.is_active();
                if let Some((rgba, w, h, seq)) = e.live_capture.latest_frame() {
                    if seq > e.last_capture_seq {
                        e.last_capture_seq = seq;
                        e.clear_high_bitdepth_source();
                        e.src_rgba = rgba;
                        e.src_w = w;
                        e.src_h = h;
                        e.orig_rev = e.orig_rev.wrapping_add(1);
                        e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                        e.render_now();
                        return string_to_c(serde_json::json!({"ok": true, "rendered": true, "connected": connected, "active": active, "seq": seq, "width": w, "height": h}).to_string());
                    }
                }
                string_to_c(serde_json::json!({"ok": true, "rendered": false, "connected": connected, "active": active, "error": e.live_capture.last_error()}).to_string())
            }
            "shared_monitor_toggle" => {
                let enabled = v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false);
                if enabled {
                    let mut pub_mon = if let Some(p) = v.get("path").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
                        crate::live_io::SharedFramePublisher::new(PathBuf::from(p))
                    } else {
                        crate::live_io::SharedFramePublisher::with_default_path()
                    };
                    let path_str = pub_mon.path().to_string_lossy().to_string();
                    let _ = pub_mon.publish(&e.out_rgba, e.out_w, e.out_h);
                    e.shared_monitor = Some(pub_mon);
                    string_to_c(serde_json::json!({"ok": true, "enabled": true, "path": path_str}).to_string())
                } else {
                    if let Some(mon) = e.shared_monitor.take() {
                        mon.clear();
                    }
                    string_to_c("{\"ok\":true,\"enabled\":false}".into())
                }
            }
            "osc_toggle" => {
                let enabled = v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false);
                if !enabled {
                    e.live_controllers.stop_osc();
                    return string_to_c("{\"ok\":true,\"running\":false}".into());
                }
                let port = v.get("port").and_then(|x| x.as_u64()).unwrap_or(9000).clamp(1, 65535);
                let addr = format!("127.0.0.1:{port}");
                match e.live_controllers.start_osc(&addr) {
                    Ok(()) => string_to_c(serde_json::json!({"ok": true, "running": true, "addr": e.live_controllers.osc_local_addr()}).to_string()),
                    Err(err) => string_to_c(serde_json::json!({"ok": false, "running": false, "error": err}).to_string()),
                }
            }
            "osc_learn_toggle" => {
                let enabled = v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false);
                if enabled {
                    let fx_id = v.get("effect_id").and_then(|x| x.as_u64()).unwrap_or_else(|| {
                        active_effects_snapshot(e).first().map(|f| f.id).unwrap_or(1)
                    });
                    let param = v.get("param").and_then(|x| x.as_str()).unwrap_or("intensity");
                    let min_v = v.get("min").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
                    let max_v = v.get("max").and_then(|x| x.as_f64()).unwrap_or(1.0) as f32;
                    e.live_controllers.arm_learn(fx_id, param, min_v, max_v);
                } else {
                    e.live_controllers.cancel_learn();
                }
                string_to_c(serde_json::json!({"ok": true, "learn_active": e.live_controllers.learn_active}).to_string())
            }
            "midi_toggle" => {
                let enabled = v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false);
                if !enabled {
                    e.live_controllers.stop_midi();
                    return string_to_c("{\"ok\":true,\"running\":false}".into());
                }
                let dev = v.get("device").and_then(|x| x.as_str()).unwrap_or("");
                match e.live_controllers.start_midi(dev) {
                    Ok(()) => string_to_c(serde_json::json!({"ok": true, "running": true, "device": dev}).to_string()),
                    Err(err) => string_to_c(serde_json::json!({"ok": false, "running": false, "error": err}).to_string()),
                }
            }
            "osc_poll" => {
                let mut fx_list = active_effects_snapshot(e);
                let msgs = e.live_controllers.poll_and_apply(&mut e.scene_bank, &mut fx_list);
                let mut rendered = false;
                if !msgs.is_empty() {
                    let mut idx = 0usize;
                    for fx in active_effects_mut(e) {
                        if let Some(updated) = fx_list.get(idx) {
                            fx.params = updated.params.clone();
                            fx.opacity = updated.opacity;
                        }
                        idx += 1;
                    }
                    e.sync_active_comp_to_registry();
                    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                    e.render_now();
                    rendered = true;
                }
                string_to_c(serde_json::json!({"ok": true, "rendered": rendered, "sync_nle": rendered, "count": msgs.len(), "learn_active": e.live_controllers.learn_active}).to_string())
            }
            _ => string_to_c(serde_json::json!({"ok": false, "error": format!("unknown labs cmd: {cmd}")}).to_string()),
        }
    })
}

/// Authoritative Advanced Glitch & Signal Corruption FFI command dispatcher (`G-002`, `G-025..G-030`).
/// Supports: `catalog`, `upgrade_glitch_slice`, `apply_preset`, `bake_events`,
/// `validate_group`, `run_codec_lab`, `gpu_hash_test`.
#[no_mangle]
pub extern "C" fn ds_glitch_command_json(
    engine: *mut DitherEngine,
    cmd_json: *const c_char,
) -> *mut c_char {
    let Some(raw) = cstr_to_str(cmd_json) else {
        return string_to_c("{\"ok\":false,\"error\":\"null json\"}".into());
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return string_to_c("{\"ok\":false,\"error\":\"invalid command json\"}".into());
    };
    let op = val.get("op").and_then(|v| v.as_str()).unwrap_or("");

    match op {
        "catalog" => {
            #[derive(Serialize)]
            struct GlitchModuleCatalogEntry {
                id: &'static str,
                label: &'static str,
                domain: &'static str,
                is_stateful: bool,
                uses_history: bool,
                capabilities: Vec<crate::glitch::GlitchCapability>,
                default_params: HashMap<String, f32>,
                default_string_params: HashMap<String, String>,
                default_palette_srgb: Vec<String>,
            }
            #[derive(Serialize)]
            struct GlitchTransitionCatalogEntry {
                id: &'static str,
                label: &'static str,
            }
            let modules: Vec<GlitchModuleCatalogEntry> = crate::glitch::GlitchModuleKind::ALL
                .iter()
                .map(|&kind| {
                    let mut default_params = HashMap::new();
                    let mut default_string_params = HashMap::new();
                    let mut default_palette_srgb = Vec::new();
                    crate::glitch::populate_module_defaults(
                        kind,
                        &mut default_params,
                        &mut default_string_params,
                        &mut default_palette_srgb,
                    );
                    GlitchModuleCatalogEntry {
                        id: kind.id(),
                        label: kind.label(),
                        domain: kind.domain(),
                        is_stateful: kind.is_stateful(),
                        uses_history: kind.uses_history(),
                        capabilities: kind.capabilities(),
                        default_params,
                        default_string_params,
                        default_palette_srgb,
                    }
                })
                .collect();
            let presets = crate::glitch::presets::builtin_glitch_presets();
            let transitions: Vec<GlitchTransitionCatalogEntry> = TransitionKind::ALL
                .iter()
                .filter_map(|&k| {
                    k.glitch_transition_id()
                        .map(|id| GlitchTransitionCatalogEntry { id, label: k.label() })
                })
                .collect();
            let gpu = crate::glitch::gpu::glitch_gpu_status();
            return string_to_c(
                serde_json::json!({
                    "ok": true,
                    "modules": modules,
                    "presets": presets,
                    "transitions": transitions,
                    "gpu": gpu,
                })
                .to_string(),
            );
        }
        "validate_group" => {
            if let Some(gv) = val.get("glitch_group") {
                return match serde_json::from_value::<crate::glitch::GlitchGroup>(gv.clone()) {
                    Ok(group) => {
                        let rep = crate::glitch::validate_glitch_group(&group);
                        string_to_c(serde_json::to_string(&rep).unwrap_or_else(|_| "{\"ok\":false}".into()))
                    }
                    Err(err) => string_to_c(
                        serde_json::json!({
                            "ok": false,
                            "errors": [format!("parse glitch_group: {err}")],
                            "warnings": []
                        })
                        .to_string(),
                    ),
                };
            }
            let Some(e) = (unsafe { engine.as_mut() }) else {
                return string_to_c("{\"ok\":false,\"errors\":[\"null engine and missing glitch_group\"],\"warnings\":[]}".into());
            };
            let comp_id = val.get("comp_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
            let clip_id = val.get("clip_id").and_then(|v| v.as_u64()).filter(|&id| id > 0);
            let owner_id = val.get("owner_id").and_then(|v| v.as_u64()).unwrap_or(0);
            let effect_id = val.get("effect_id").and_then(|v| v.as_u64()).unwrap_or(0);
            let raw_scope = val.get("scope").and_then(|v| v.as_str()).unwrap_or("");
            let scope = if !raw_scope.is_empty() {
                raw_scope
            } else if clip_id.is_some() {
                "clip"
            } else if comp_id.is_some() {
                if owner_id > 0 { "comp_layer" } else { "comp_master" }
            } else if e.workspace_mode == 1 {
                "master"
            } else {
                "image_master"
            };
            let eff_owner = if owner_id > 0 { owner_id } else { clip_id.unwrap_or(0) };
            let fx = match resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id) {
                Ok(f) => f,
                Err(err) => {
                    return string_to_c(
                        serde_json::json!({"ok": false, "errors": [err], "warnings": []}).to_string(),
                    );
                }
            };
            let Some(ref group) = fx.glitch_group else {
                return string_to_c(
                    serde_json::json!({"ok": false, "errors": ["Effect has no glitch_group"], "warnings": []})
                        .to_string(),
                );
            };
            let rep = crate::glitch::validate_glitch_group(group);
            return string_to_c(serde_json::to_string(&rep).unwrap_or_else(|_| "{\"ok\":false}".into()));
        }
        "run_codec_lab" => {
            let source_path = val.get("source_path").and_then(|v| v.as_str()).unwrap_or("");
            let output_path = val.get("output_path").and_then(|v| v.as_str()).unwrap_or("");
            if source_path.is_empty() || output_path.is_empty() {
                return string_to_c("{\"ok\":false,\"error\":\"missing source_path or output_path\"}".into());
            }
            let codec = val.get("codec").and_then(|v| v.as_str()).unwrap_or("mpeg4");
            let corrupt_mode = val.get("corrupt_mode").and_then(|v| v.as_str()).unwrap_or("drop_p_frames");
            let corrupt_rate = val.get("corrupt_rate").and_then(|v| v.as_f64()).unwrap_or(0.15) as f32;
            let max_seconds = val.get("max_seconds").and_then(|v| v.as_f64()).unwrap_or(10.0) as f32;
            return match crate::glitch::codec_lab::run_offline_codec_experiment(
                std::path::Path::new(source_path),
                std::path::Path::new(output_path),
                codec,
                corrupt_mode,
                corrupt_rate,
                max_seconds,
            ) {
                Ok(rep) => string_to_c(serde_json::to_string(&rep).unwrap_or_else(|_| "{\"ok\":true}".into())),
                Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
            };
        }
        "gpu_hash_test" => {
            let inputs: Vec<u32> = val
                .get("inputs")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|x| x.as_u64().map(|n| n as u32)).collect())
                .filter(|v: &Vec<u32>| !v.is_empty())
                .unwrap_or_else(|| {
                    (0..256u32)
                        .map(|i| i.wrapping_mul(2_654_435_761) ^ 0xA5A5_1234)
                        .collect()
                });
            let cpu_expected: Vec<u32> = inputs.iter().map(|&x| crate::glitch::hash32(x)).collect();
            let gpu_st = crate::glitch::gpu::glitch_gpu_status();
            return match crate::glitch::gpu::gpu_hash32_golden_test(&inputs) {
                Ok(gpu_out) => {
                    let matched = gpu_out == cpu_expected;
                    string_to_c(
                        serde_json::json!({
                            "ok": matched,
                            "matched": matched,
                            "count": inputs.len(),
                            "gpu": gpu_st,
                        })
                        .to_string(),
                    )
                }
                Err(err) => string_to_c(
                    serde_json::json!({
                        "ok": false,
                        "matched": false,
                        "error": err,
                        "gpu": gpu_st,
                    })
                    .to_string(),
                ),
            };
        }
        _ => {}
    }

    // Mutating operations require a valid DitherEngine
    let Some(e) = (unsafe { engine.as_mut() }) else {
        return string_to_c("{\"ok\":false,\"error\":\"null engine\"}".into());
    };
    let comp_id = val.get("comp_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
    let clip_id = val.get("clip_id").and_then(|v| v.as_u64()).filter(|&id| id > 0);
    let owner_id = val.get("owner_id").and_then(|v| v.as_u64()).unwrap_or(0);
    let effect_id = val.get("effect_id").and_then(|v| v.as_u64()).unwrap_or(0);
    let raw_scope = val.get("scope").and_then(|v| v.as_str()).unwrap_or("");
    let scope = if !raw_scope.is_empty() {
        raw_scope
    } else if clip_id.is_some() {
        "clip"
    } else if comp_id.is_some() {
        if owner_id > 0 { "comp_layer" } else { "comp_master" }
    } else if e.workspace_mode == 1 {
        "master"
    } else {
        "image_master"
    };
    let eff_owner = if owner_id > 0 { owner_id } else { clip_id.unwrap_or(0) };

    match op {
        "upgrade_glitch_slice" => {
            let upgraded = {
                let fx = match resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id) {
                    Ok(f) => f,
                    Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
                };
                match crate::glitch::upgrade_legacy_glitch_slice(fx) {
                    Ok(u) => u,
                    Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
                }
            };
            e.undo_history.push_before_edit("Upgrade Glitch Slice", &e.config, &e.nle);
            let fx = resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id).unwrap();
            *fx = upgraded;
            e.sync_comp_bidirectional(comp_id);
            e.cached_nle_raw = None;
            e.temporal_history.clear();
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.render_now();
            string_to_c(
                serde_json::json!({
                    "ok": true,
                    "effect_id": effect_id,
                    "revision": e.nle_state_rev,
                })
                .to_string(),
            )
        }
        "apply_preset" => {
            let preset_id = val.get("preset_id").and_then(|v| v.as_str()).unwrap_or("");
            let Some(preset) = crate::glitch::presets::find_glitch_preset(preset_id) else {
                return string_to_c(
                    serde_json::json!({"ok": false, "error": format!("Unknown glitch preset '{preset_id}'")})
                        .to_string(),
                );
            };
            // Pre-validate target exists before pushing undo
            if let Err(err) = resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id) {
                return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string());
            }
            e.undo_history.push_before_edit(
                &format!("Apply Glitch Preset {}", preset.name),
                &e.config,
                &e.nle,
            );
            let continuous = val.get("continuous").and_then(|v| v.as_bool()).unwrap_or(false);
            let mut grp = preset.group;
            if continuous {
                crate::glitch::make_group_continuous(&mut grp);
            }
            let fx = resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id).unwrap();
            fx.kind = EffectKind::AdvancedGlitch;
            fx.params.insert("master_mix".into(), grp.master_mix);
            fx.params.insert("seed".into(), grp.seed as f32);
            fx.glitch_group = Some(grp);
            e.sync_comp_bidirectional(comp_id);
            e.cached_nle_raw = None;
            e.temporal_history.clear();
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.render_now();
            string_to_c(
                serde_json::json!({
                    "ok": true,
                    "preset_id": preset.id,
                    "effect_id": effect_id,
                    "revision": e.nle_state_rev,
                })
                .to_string(),
            )
        }
        "bake_events" => {
            let track_id = val.get("track_id").and_then(|v| v.as_str()).unwrap_or("");
            if track_id.is_empty() {
                return string_to_c("{\"ok\":false,\"error\":\"missing track_id\"}".into());
            }
            let start_frame = val.get("start_frame").and_then(|v| v.as_i64()).unwrap_or(0);
            let end_frame = val.get("end_frame").and_then(|v| v.as_i64()).unwrap_or(start_frame + 120);
            if end_frame < start_frame || (end_frame - start_frame) > 100_000 {
                return string_to_c(
                    serde_json::json!({
                        "ok": false,
                        "error": format!("Invalid bake range [{start_frame}, {end_frame}]")
                    })
                    .to_string(),
                );
            }
            let fps = if e.workspace_mode == 1 {
                e.nle.project_rate().to_f64()
            } else {
                e.active_comp_timing().1
            };
            let _ = ensure_audio_analysis_for_frame(e, end_frame.max(0) as u32);
            let marker_frames: Vec<i64> = e.nle.markers.iter().map(|m| m.frame as i64).collect();
            let audio_slice = e.cached_audio_analysis.as_ref().map(|(_, v)| v.as_slice());

            let baked = {
                let fx = match resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id) {
                    Ok(f) => f,
                    Err(err) => return string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
                };
                let Some(ref group) = fx.glitch_group else {
                    return string_to_c("{\"ok\":false,\"error\":\"Effect has no glitch_group\"}".into());
                };
                let Some(track) = group.event_tracks.iter().find(|t| t.id == track_id) else {
                    return string_to_c(
                        serde_json::json!({"ok": false, "error": format!("Event track '{track_id}' not found")})
                            .to_string(),
                    );
                };
                let evt_ctx = crate::glitch::EventEvalContext {
                    frame: start_frame,
                    fps: fps.max(1.0),
                    loop_period: group.loop_period_frames,
                    marker_frames: &marker_frames,
                    audio_timeline: audio_slice,
                    motion_energy: None,
                    transition_progress: None,
                    recorded_triggers: &[],
                };
                crate::glitch::bake_track_events(track, group.seed, start_frame, end_frame, &evt_ctx)
            };
            let baked_count = baked.len();
            e.undo_history.push_before_edit(
                &format!("Bake Glitch Events {}", track_id),
                &e.config,
                &e.nle,
            );
            let fx = resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id).unwrap();
            if let Some(ref mut group) = fx.glitch_group {
                if let Some(track) = group.event_tracks.iter_mut().find(|t| t.id == track_id) {
                    track.events = baked;
                    track.mode = crate::glitch::TriggerMode::Authored;
                }
            }
            e.sync_comp_bidirectional(comp_id);
            e.cached_nle_raw = None;
            e.temporal_history.clear();
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.render_now();
            string_to_c(
                serde_json::json!({
                    "ok": true,
                    "track_id": track_id,
                    "baked_count": baked_count,
                    "revision": e.nle_state_rev,
                })
                .to_string(),
            )
        }
        _ => string_to_c(serde_json::json!({"ok": false, "error": format!("Unknown glitch command '{op}'")}).to_string()),
    }
}

/// Procedural Electronic Material Synthesis FFI command dispatcher (EM-01..EM-24).
///
/// Operations:
/// - `list_presets`: list all 10 built-in Electronic Material presets & composition templates
/// - `create_composition`: create an independent assetless procedural composition (and optional Video clip), paused at `initial_preview_frame`
/// - `get_settings`: retrieve typed `ElectronicMaterialSettings` JSON for an effect
/// - `set_settings`: update typed `ElectronicMaterialSettings` (sanitized) & sync master params
/// - `apply_preset` / `reset_to_preset`: load a built-in preset into an existing effect
/// - `make_variation`: deterministically step seeds across all branches
/// - `freeze_frame`: lock or unfreeze `masters.freeze_frame`
/// - `get_telemetry`: return last render backend, per-pass ms timings & peak HDR radiance
/// - `benchmark`: time GPU vs CPU synthesis at `(width, height, frame)`
#[no_mangle]
pub extern "C" fn ds_em_command_json(
    engine: *mut DitherEngine,
    cmd_json: *const c_char,
) -> *mut c_char {
    if engine.is_null() || cmd_json.is_null() {
        return string_to_c("{\"ok\":false,\"error\":\"null pointer\"}".into());
    }
    let e = unsafe { &mut *engine };
    let cmd_str = unsafe { CStr::from_ptr(cmd_json) }.to_string_lossy();
    let val: serde_json::Value = match serde_json::from_str(&cmd_str) {
        Ok(v) => v,
        Err(err) => {
            return string_to_c(
                serde_json::json!({"ok": false, "error": format!("JSON parse error: {err}")}).to_string(),
            );
        }
    };
    let op = val.get("op").and_then(|v| v.as_str()).unwrap_or("");
    let scope = val.get("scope").and_then(|v| v.as_str()).unwrap_or("image");
    let owner_id = val.get("owner_id").and_then(|v| v.as_u64()).unwrap_or(0);
    let track_idx = val.get("track_idx").and_then(|v| v.as_u64()).unwrap_or(0);
    let effect_id = val.get("effect_id").and_then(|v| v.as_u64()).unwrap_or(0);
    let comp_id = val.get("comp_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
    let eff_owner = if scope == "track" { track_idx } else { owner_id };

    match op {
        "list_presets" => {
            let presets: Vec<serde_json::Value> = crate::electronic_material::builtin_electronic_material_presets()
                .into_iter()
                .map(|p| {
                    serde_json::json!({
                        "id": p.id,
                        "display_name": p.display_name,
                        "category": p.category,
                        "is_composition": p.is_composition,
                        "canvas_width": p.canvas_width,
                        "canvas_height": p.canvas_height,
                        "fps_num": p.fps_num,
                        "fps_den": p.fps_den,
                        "duration_frames": p.duration_frames,
                        "initial_preview_frame": p.initial_preview_frame,
                        "requires_assets": p.requires_assets,
                        "seamless_loop": p.seamless_loop,
                        "description": p.description,
                    })
                })
                .collect();
            string_to_c(serde_json::json!({"ok": true, "presets": presets}).to_string())
        }
        "create_composition" => {
            let preset_id = val
                .get("preset_id")
                .and_then(|v| v.as_str())
                .unwrap_or(crate::electronic_material::PRESET_SPECTRAL_ORB_ID);
            let open_in_video = val.get("open_in_video").and_then(|v| v.as_bool()).unwrap_or(true);
            let add_to_video = val.get("add_to_video").and_then(|v| v.as_bool()).unwrap_or(open_in_video);

            e.undo_history.push_before_edit(
                &format!("Create Electronic Material Composition ({preset_id})"),
                &e.config,
                &e.nle,
            );
            match crate::electronic_material::create_electronic_material_composition(
                &mut e.nle,
                preset_id,
                add_to_video,
            ) {
                Ok(mut info) => {
                    let w = info["width"].as_u64().unwrap_or(1080) as u32;
                    let h = info["height"].as_u64().unwrap_or(1920) as u32;
                    let init_f = info["initial_preview_frame"].as_u64().unwrap_or(165) as u32;
                    if e.src_rgba.is_empty() || e.src_w == 0 || e.src_h == 0 {
                        e.src_w = w;
                        e.src_h = h;
                        e.src_rgba = vec![0u8; (w as usize) * (h as usize) * 4];
                        for px in e.src_rgba.chunks_exact_mut(4) {
                            px[3] = 255;
                        }
                    }
                    e.has_user_media = true;
                    e.workspace_mode = if open_in_video { 1 } else { 0 };
                    e.is_video = open_in_video;
                    e.current_frame = init_f;
                    e.cached_nle_raw = None;
                    e.cached_track_prefix = None;
                    e.preview_cache.clear(0);
                    e.temporal_history.clear();
                    e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
                    e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
                    e.render_now();
                    info["revision"] = serde_json::json!(e.nle_state_rev);
                    info["workspace_mode"] = serde_json::json!(e.workspace_mode);
                    string_to_c(info.to_string())
                }
                Err(err) => string_to_c(serde_json::json!({"ok": false, "error": err}).to_string()),
            }
        }
        "get_settings" => {
            if let Ok(fx) = resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id) {
                let s = fx
                    .electronic_material
                    .clone()
                    .unwrap_or_else(crate::electronic_material::presets::build_spectral_orb_settings);
                string_to_c(serde_json::json!({"ok": true, "settings": s}).to_string())
            } else {
                string_to_c("{\"ok\":false,\"error\":\"effect not found\"}".into())
            }
        }
        "set_settings" => {
            let Some(settings_val) = val.get("settings") else {
                return string_to_c("{\"ok\":false,\"error\":\"missing settings\"}".into());
            };
            let mut parsed: crate::electronic_material::ElectronicMaterialSettings =
                match serde_json::from_value(settings_val.clone()) {
                    Ok(s) => s,
                    Err(err) => {
                        return string_to_c(
                            serde_json::json!({"ok": false, "error": format!("Invalid settings JSON: {err}")}).to_string(),
                        );
                    }
                };
            parsed.sanitize();
            let push_undo = val.get("undo").and_then(|v| v.as_bool()).unwrap_or(false);
            if resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id).is_err() {
                return string_to_c("{\"ok\":false,\"error\":\"effect not found\"}".into());
            }
            if push_undo {
                e.undo_history.push_before_edit("Edit Electronic Material", &e.config, &e.nle);
            }
            let fx = resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id).unwrap();
            fx.kind = EffectKind::ElectronicMaterial;
            parsed.sync_to_params_map(&mut fx.params);
            fx.string_params.insert("preset_id".into(), parsed.preset_id.clone());
            fx.electronic_material = Some(parsed);
            e.sync_comp_bidirectional(comp_id);
            e.cached_nle_raw = None;
            e.preview_cache.clear(0);
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.render_now();
            string_to_c(serde_json::json!({"ok": true, "revision": e.nle_state_rev}).to_string())
        }
        "apply_preset" | "reset_to_preset" => {
            let preset_id = val
                .get("preset_id")
                .and_then(|v| v.as_str())
                .unwrap_or(crate::electronic_material::PRESET_SPECTRAL_ORB_ID);
            let Some(spec) = crate::electronic_material::electronic_material_preset_by_id(preset_id) else {
                return string_to_c(serde_json::json!({"ok": false, "error": format!("Unknown preset '{preset_id}'")}).to_string());
            };
            if resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id).is_err() {
                return string_to_c("{\"ok\":false,\"error\":\"effect not found\"}".into());
            }
            e.undo_history.push_before_edit(&format!("Apply EM Preset {}", spec.display_name), &e.config, &e.nle);
            let fx = resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id).unwrap();
            fx.kind = EffectKind::ElectronicMaterial;
            fx.name = spec.display_name.clone();
            spec.settings.sync_to_params_map(&mut fx.params);
            fx.string_params.insert("preset_id".into(), spec.id.clone());
            fx.electronic_material = Some(spec.settings.clone());
            e.sync_comp_bidirectional(comp_id);
            e.cached_nle_raw = None;
            e.preview_cache.clear(0);
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.render_now();
            string_to_c(serde_json::json!({"ok": true, "preset_id": spec.id, "settings": spec.settings, "revision": e.nle_state_rev}).to_string())
        }
        "make_variation" => {
            if resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id).is_err() {
                return string_to_c("{\"ok\":false,\"error\":\"effect not found\"}".into());
            }
            e.undo_history.push_before_edit("Electronic Material Variation", &e.config, &e.nle);
            let fx = resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id).unwrap();
            let mut s = fx
                .electronic_material
                .clone()
                .unwrap_or_else(crate::electronic_material::presets::build_spectral_orb_settings);
            s.seed = s.seed.wrapping_add(7919);
            s.fg.seed = s.fg.seed.wrapping_add(104729);
            s.fg.warp_seed = s.fg.warp_seed.wrapping_add(65537);
            s.bg.seed = s.bg.seed.wrapping_add(1299709);
            s.bg.warp_seed = s.bg.warp_seed.wrapping_add(98317);
            s.weave.seed = s.weave.seed.wrapping_add(49157);
            s.deflection.seed = s.deflection.seed.wrapping_add(24593);
            s.rescan.seed = s.rescan.seed.wrapping_add(12289);
            s.sanitize();
            fx.electronic_material = Some(s.clone());
            e.sync_comp_bidirectional(comp_id);
            e.cached_nle_raw = None;
            e.preview_cache.clear(0);
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.render_now();
            string_to_c(serde_json::json!({"ok": true, "seed": s.seed, "settings": s, "revision": e.nle_state_rev}).to_string())
        }
        "freeze_frame" => {
            let freeze_to = val.get("frame").and_then(|v| v.as_i64()).unwrap_or(e.current_frame as i64) as i32;
            if resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id).is_err() {
                return string_to_c("{\"ok\":false,\"error\":\"effect not found\"}".into());
            }
            e.undo_history.push_before_edit("Freeze Electronic Material Frame", &e.config, &e.nle);
            let fx = resolve_effect_mut_in_comp(&mut e.nle, comp_id, scope, eff_owner, effect_id).unwrap();
            let mut s = fx
                .electronic_material
                .clone()
                .unwrap_or_else(crate::electronic_material::presets::build_spectral_orb_settings);
            s.masters.freeze_frame = freeze_to;
            fx.electronic_material = Some(s.clone());
            e.sync_comp_bidirectional(comp_id);
            e.cached_nle_raw = None;
            e.preview_cache.clear(0);
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
            e.nle_state_rev = e.nle_state_rev.wrapping_add(1);
            e.render_now();
            string_to_c(serde_json::json!({"ok": true, "freeze_frame": freeze_to, "settings": s}).to_string())
        }
        "get_telemetry" => {
            let tel = crate::electronic_material::render::get_last_telemetry();
            string_to_c(serde_json::json!({"ok": true, "telemetry": tel}).to_string())
        }
        "render_frame_png" => {
            let preset_id = val
                .get("preset_id")
                .and_then(|v| v.as_str())
                .unwrap_or(crate::electronic_material::PRESET_SPECTRAL_ORB_ID);
            let w = val.get("width").and_then(|v| v.as_u64()).unwrap_or(480) as u32;
            let h = val.get("height").and_then(|v| v.as_u64()).unwrap_or(854) as u32;
            let frame = val.get("frame").and_then(|v| v.as_f64()).unwrap_or(165.0);
            let fps = val.get("fps").and_then(|v| v.as_f64()).unwrap_or(30.0);
            let force_cpu = val.get("force_cpu").and_then(|v| v.as_bool()).unwrap_or(false);
            let is_export = val.get("is_export").and_then(|v| v.as_bool()).unwrap_or(true);
            let out_path = val.get("out_path").and_then(|v| v.as_str()).unwrap_or("");
            if out_path.is_empty() {
                return string_to_c("{\"ok\":false,\"error\":\"missing out_path\"}".into());
            }
            let mut s = if let Some(sv) = val.get("settings") {
                serde_json::from_value(sv.clone()).unwrap_or_else(|_| crate::electronic_material::presets::build_spectral_orb_settings())
            } else {
                crate::electronic_material::electronic_material_preset_by_id(preset_id)
                    .map(|p| p.settings)
                    .unwrap_or_else(crate::electronic_material::presets::build_spectral_orb_settings)
            };
            if let Some(probe_str) = val.get("probe").and_then(|v| v.as_str()) {
                if let Ok(p) = serde_json::from_value(serde_json::Value::String(probe_str.to_string())) {
                    s.probe = p;
                }
            }
            s.sanitize();
            crate::electronic_material::render::set_force_cpu_backend(force_cpu);
            let (rgba, tel) = crate::electronic_material::render_electronic_material_rgba8(
                None,
                w,
                h,
                frame,
                fps,
                &s,
                is_export,
                None,
            );
            crate::electronic_material::render::set_force_cpu_backend(false);
            match image::RgbaImage::from_raw(w, h, rgba) {
                Some(img) => match img.save(out_path) {
                    Ok(_) => string_to_c(serde_json::json!({"ok": true, "out_path": out_path, "telemetry": tel}).to_string()),
                    Err(err) => string_to_c(serde_json::json!({"ok": false, "error": format!("PNG save failed: {err}")}).to_string()),
                },
                None => string_to_c("{\"ok\":false,\"error\":\"image buffer size mismatch\"}".into()),
            }
        }
        "benchmark" => {
            let preset_id = val
                .get("preset_id")
                .and_then(|v| v.as_str())
                .unwrap_or(crate::electronic_material::PRESET_SPECTRAL_ORB_ID);
            let w = val.get("width").and_then(|v| v.as_u64()).unwrap_or(1080) as u32;
            let h = val.get("height").and_then(|v| v.as_u64()).unwrap_or(1920) as u32;
            let frame = val.get("frame").and_then(|v| v.as_f64()).unwrap_or(165.0);
            let s = crate::electronic_material::electronic_material_preset_by_id(preset_id)
                .map(|p| p.settings)
                .unwrap_or_else(crate::electronic_material::presets::build_spectral_orb_settings);
            // Warmup + measure GPU
            crate::electronic_material::render::set_force_cpu_backend(false);
            let _ = crate::electronic_material::render_electronic_material_rgba8(None, w, h, frame, 30.0, &s, true, None);
            let (_, tel_gpu) = crate::electronic_material::render_electronic_material_rgba8(None, w, h, frame, 30.0, &s, true, None);
            // Measure CPU
            crate::electronic_material::render::set_force_cpu_backend(true);
            let (_, tel_cpu) = crate::electronic_material::render_electronic_material_rgba8(None, w, h, frame, 30.0, &s, true, None);
            crate::electronic_material::render::set_force_cpu_backend(false);
            string_to_c(serde_json::json!({
                "ok": true,
                "gpu": tel_gpu,
                "cpu": tel_cpu,
            }).to_string())
        }
        _ => string_to_c(serde_json::json!({"ok": false, "error": format!("Unknown electronic_material command '{op}'")}).to_string()),
    }
}

/// Inspect an sRGB `(r, g, b)` color across all 33 color systems (NCS, Munsell, Ostwald, PCCS,
/// DIN 6164, OSA-UCS, RAL Classic, Spot Coated, RYB, OKLCH, CIELAB, CIELUV, JzAzBz, CAM16-UCS,
/// HSLuv, HPLuv, ICtCp, HWB, HSV, HSL, CMYK, YCbCr, YIQ, YUV, Display P3, Rec.2020, ACEScg).
#[no_mangle]
pub extern "C" fn ds_inspect_color_systems_json(r: u8, g: u8, b: u8) -> *mut c_char {
    let readings = crate::color_systems::inspect_all_color_systems(r, g, b);
    string_to_c(
        serde_json::json!({
            "ok": true,
            "rgb": [r, g, b],
            "hex": format!("#{:02X}{:02X}{:02X}", r, g, b),
            "systems": readings,
        })
        .to_string(),
    )
}

/// Control the automatic compiled-release updater (`check`, `status`, `install`, `dismiss`).
#[no_mangle]
pub unsafe extern "C" fn ds_updater_command_json(
    ptr: *mut DitherEngine,
    cmd_json: *const c_char,
) -> *mut c_char {
    if ptr.is_null() {
        return string_to_c(serde_json::json!({"ok": false, "error": "Null engine"}).to_string());
    }
    let eng = &mut *ptr;
    let raw = if cmd_json.is_null() {
        "{}".to_string()
    } else {
        CStr::from_ptr(cmd_json).to_string_lossy().into_owned()
    };
    let req: serde_json::Value = serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::json!({}));
    let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("status");
    match op {
        "status" => {
            let st = eng.updater.status();
            string_to_c(serde_json::json!({"ok": true, "status": st}).to_string())
        }
        "check" => {
            let silent = req.get("silent").and_then(|v| v.as_bool()).unwrap_or(false);
            let repo = req
                .get("repo")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&eng.prefs.general.update_repo)
                .to_string();
            let include_pre = req
                .get("include_prerelease")
                .and_then(|v| v.as_bool())
                .unwrap_or_else(|| eng.prefs.general.update_channel == "prerelease");
            eng.updater.spawn_check(&repo, include_pre, silent);
            let st = eng.updater.status();
            string_to_c(serde_json::json!({"ok": true, "status": st}).to_string())
        }
        "install" => match eng.updater.spawn_install() {
            Ok(()) => {
                let st = eng.updater.status();
                string_to_c(serde_json::json!({"ok": true, "status": st}).to_string())
            }
            Err(e) => {
                let st = eng.updater.status();
                string_to_c(serde_json::json!({"ok": false, "error": e, "status": st}).to_string())
            }
        },
        "dismiss" => {
            eng.updater.dismiss();
            let st = eng.updater.status();
            string_to_c(serde_json::json!({"ok": true, "status": st}).to_string())
        }
        _ => string_to_c(
            serde_json::json!({"ok": false, "error": format!("Unknown updater op '{op}'")}).to_string(),
        ),
    }
}

/// Control & inspect the programmable Modulation Studio engine (presets, carriers, diagnostics,
/// GroupPackage export/import, and GPU/CPU telemetry benchmarks).
#[no_mangle]
pub unsafe extern "C" fn ds_modulation_studio_command_json(
    ptr: *mut DitherEngine,
    cmd_json: *const c_char,
) -> *mut c_char {
    if ptr.is_null() {
        return string_to_c(serde_json::json!({"ok": false, "error": "Null engine"}).to_string());
    }
    let eng = &mut *ptr;
    let raw = if cmd_json.is_null() {
        "{}".to_string()
    } else {
        CStr::from_ptr(cmd_json).to_string_lossy().into_owned()
    };
    let req: serde_json::Value = serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::json!({}));
    let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("list_presets");
    match op {
        "list_presets" => {
            let list = crate::modulation_studio::modulation_studio_presets();
            string_to_c(serde_json::json!({"ok": true, "presets": list}).to_string())
        }
        "get_preset" => {
            let id = req
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("ms_emissive_lattice");
            let s = crate::modulation_studio::modulation_studio_preset_by_id(id);
            string_to_c(serde_json::json!({"ok": true, "settings": s}).to_string())
        }
        "apply_preset" => {
            let id = req
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("ms_emissive_lattice");
            let layer_id = req.get("layer_id").and_then(|v| v.as_u64()).unwrap_or(0);
            let s = crate::modulation_studio::modulation_studio_preset_by_id(id);
            let mut applied = false;
            if let Some(ref mut doc) = eng.nle.image_doc {
                for il in &mut doc.layers {
                    for fx in &mut il.effects {
                        if (layer_id == 0 && fx.kind == EffectKind::ModulationStudio)
                            || fx.id == layer_id
                        {
                            fx.kind = EffectKind::ModulationStudio;
                            fx.modulation_studio = Some(s.clone());
                            fx.params.insert("coarse_density".into(), 1.0);
                            fx.params.insert("fine_density".into(), 1.0);
                            fx.params.insert("carrier_angle_offset".into(), 0.0);
                            fx.params.insert("fm_depth".into(), 1.0);
                            fx.params.insert("phase_motion_speed".into(), 1.0);
                            fx.params.insert("tonal_band_spread".into(), 1.0);
                            fx.params.insert("grain_amount".into(), 1.0);
                            fx.params.insert("emission_boost".into(), 1.0);
                            fx.params.insert("glare_intensity".into(), 1.0);
                            fx.params.insert("palette_shift".into(), 0.0);
                            fx.params.insert("exposure".into(), 0.0);
                            fx.string_params.insert("preset".into(), id.to_string());
                            applied = true;
                            break;
                        }
                    }
                    if applied {
                        break;
                    }
                }
            }
            if !applied {
                for tr in &mut eng.nle.tracks {
                    for cl in &mut tr.clips {
                        for fx in &mut cl.effects {
                            if (layer_id == 0 && fx.kind == EffectKind::ModulationStudio)
                                || fx.id == layer_id
                            {
                                fx.kind = EffectKind::ModulationStudio;
                                fx.modulation_studio = Some(s.clone());
                                fx.string_params.insert("preset".into(), id.to_string());
                                applied = true;
                                break;
                            }
                        }
                        if applied { break; }
                    }
                    if applied { break; }
                }
            }
            if applied {
                eng.nle_state_rev = eng.nle_state_rev.wrapping_add(1);
                eng.render_now();
            }
            string_to_c(serde_json::json!({"ok": true, "applied": applied, "settings": s}).to_string())
        }
        "set_settings" => {
            let layer_id = req.get("layer_id").and_then(|v| v.as_u64()).unwrap_or(0);
            let mut s: crate::modulation_studio::ModulationStudioSettings = match req
                .get("settings")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
            {
                Some(v) => v,
                None => {
                    return string_to_c(
                        serde_json::json!({"ok": false, "error": "Invalid ModulationStudioSettings JSON"}).to_string(),
                    );
                }
            };
            s.sanitize();
            let mut applied = false;
            if let Some(ref mut doc) = eng.nle.image_doc {
                for il in &mut doc.layers {
                    for fx in &mut il.effects {
                        if (layer_id == 0 && fx.kind == EffectKind::ModulationStudio)
                            || fx.id == layer_id
                        {
                            fx.modulation_studio = Some(s.clone());
                            applied = true;
                            break;
                        }
                    }
                    if applied {
                        break;
                    }
                }
            }
            if !applied {
                for tr in &mut eng.nle.tracks {
                    for cl in &mut tr.clips {
                        for fx in &mut cl.effects {
                            if (layer_id == 0 && fx.kind == EffectKind::ModulationStudio)
                                || fx.id == layer_id
                            {
                                fx.modulation_studio = Some(s.clone());
                                applied = true;
                                break;
                            }
                        }
                        if applied { break; }
                    }
                    if applied { break; }
                }
            }
            if applied {
                eng.nle_state_rev = eng.nle_state_rev.wrapping_add(1);
                eng.render_now();
            }
            string_to_c(serde_json::json!({"ok": true, "applied": applied, "settings": s}).to_string())
        }
        "benchmark" => {
            let id = req.get("preset").and_then(|v| v.as_str()).unwrap_or("ms_emissive_lattice");
            let w = req.get("w").and_then(|v| v.as_u64()).unwrap_or(1080).clamp(32, 3840) as u32;
            let h = req.get("h").and_then(|v| v.as_u64()).unwrap_or(1440).clamp(32, 2160) as u32;
            let frame = req.get("frame").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let demo_mode = req.get("demo_silhouette").and_then(|v| v.as_bool()).unwrap_or(true);
            let mut s = crate::modulation_studio::modulation_studio_preset_by_id(id);
            if demo_mode {
                s.guide_source = crate::modulation_studio::GuideSourceKind::DemoSilhouette;
            }
            let src = crate::modulation_studio::generate_demo_silhouette_rgba(w, h);
            let mut ctx = crate::render_core::RenderContext::for_frame(frame, 30.0, w, h);
            ctx.loop_period_frames = Some(120);
            s.force_cpu = false;
            let (_, tel_gpu) = crate::modulation_studio::render_modulation_studio_rgba(&src, w, h, &s, &ctx);
            s.force_cpu = true;
            let (_, tel_cpu) = crate::modulation_studio::render_modulation_studio_rgba(&src, w, h, &s, &ctx);
            string_to_c(
                serde_json::json!({
                    "ok": true,
                    "w": w,
                    "h": h,
                    "preset": id,
                    "gpu": tel_gpu,
                    "cpu": tel_cpu,
                })
                .to_string(),
            )
        }
        "render_png" => {
            let id = req.get("preset").and_then(|v| v.as_str()).unwrap_or("ms_emissive_lattice");
            let out_path = req.get("path").and_then(|v| v.as_str()).unwrap_or("");
            if out_path.is_empty() {
                return string_to_c(serde_json::json!({"ok": false, "error": "Missing path"}).to_string());
            }
            let w = req.get("w").and_then(|v| v.as_u64()).unwrap_or(1080).clamp(32, 3840) as u32;
            let h = req.get("h").and_then(|v| v.as_u64()).unwrap_or(1440).clamp(32, 2160) as u32;
            let frame = req.get("frame").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let total_frames = req.get("total_frames").and_then(|v| v.as_u64()).unwrap_or(120).max(1) as u32;
            let demo_mode = req.get("demo_silhouette").and_then(|v| v.as_bool()).unwrap_or(true);
            let force_cpu = req.get("force_cpu").and_then(|v| v.as_bool()).unwrap_or(false);
            let mut s = if let Some(custom) = req.get("settings") {
                serde_json::from_value(custom.clone())
                    .unwrap_or_else(|_| crate::modulation_studio::modulation_studio_preset_by_id(id))
            } else {
                crate::modulation_studio::modulation_studio_preset_by_id(id)
            };
            if demo_mode {
                s.guide_source = crate::modulation_studio::GuideSourceKind::DemoSilhouette;
            }
            if let Some(diag) = req.get("diagnostic").and_then(|v| v.as_str()) {
                s.diagnostic = crate::modulation_studio::StudioDiagnosticPort::from_name(diag);
            }
            s.force_cpu = force_cpu;
            let src = if let Some(in_path) = req.get("input_path").and_then(|v| v.as_str()) {
                match image::open(in_path) {
                    Ok(im) => im.resize_exact(w, h, image::imageops::FilterType::Lanczos3).to_rgba8().into_raw(),
                    Err(_) => crate::modulation_studio::generate_demo_silhouette_rgba(w, h),
                }
            } else {
                crate::modulation_studio::generate_demo_silhouette_rgba(w, h)
            };
            let mut ctx = crate::render_core::RenderContext::for_frame(frame, 30.0, w, h);
            ctx.loop_period_frames = Some(total_frames);
            let (rgba, tel) = crate::modulation_studio::render_modulation_studio_rgba(&src, w, h, &s, &ctx);
            if let Some(img) = image::RgbaImage::from_raw(w, h, rgba) {
                match img.save(out_path) {
                    Ok(()) => string_to_c(serde_json::json!({"ok": true, "path": out_path, "telemetry": tel}).to_string()),
                    Err(e) => string_to_c(serde_json::json!({"ok": false, "error": format!("Save failed: {e}")}).to_string()),
                }
            } else {
                string_to_c(serde_json::json!({"ok": false, "error": "Invalid RGBA dimensions"}).to_string())
            }
        }
        _ => string_to_c(
            serde_json::json!({"ok": false, "error": format!("Unknown modulation_studio op '{op}'")}).to_string(),
        ),
    }
}

#[cfg(test)]
mod preview_cache_tests {
    use super::*;

    #[test]
    fn preview_cache_insert_ranges_invalidation_and_eviction() {
        let mut c = PreviewFrameCache::default();
        c.insert(1, 0, vec![1u8; 64], 4, 4);
        c.insert(1, 1, vec![2u8; 64], 4, 4);
        c.insert(1, 2, vec![3u8; 64], 4, 4);
        c.insert(1, 5, vec![4u8; 64], 4, 4);
        assert_eq!(c.entries.len(), 4);
        assert_eq!(c.total_bytes, 256);
        assert_eq!(c.merged_ranges(), vec![[0, 2], [5, 5]]);

        // Signature change automatically invalidates stale entries
        c.insert(2, 10, vec![9u8; 64], 4, 4);
        assert_eq!(c.entries.len(), 1);
        assert_eq!(c.merged_ranges(), vec![[10, 10]]);
        assert!(c.entries.contains_key(&10));
    }
}
