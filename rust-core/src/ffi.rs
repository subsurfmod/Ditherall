//! C ABI FFI layer for Love2D (LuaJIT `ffi.load("dither_core")`).
//! Unifies Image Mode & Shotcut-inspired Multi-Track Video NLE Mode + Layered Effects Stack.

use crate::audio::{
    analyze_audio_timeline, decode_audio_pcm_48k, mix_audio_block, probe_audio_info,
    AudioAnalysisFrame, AudioBuffer, PROJECT_SAMPLE_RATE,
};
use crate::compositor::{render_image_document, ImageStackMode};
use crate::config::{builtin_style_presets, Algorithm, QuantizeMethod, RenderConfig};
use crate::effects::{compute_histogram_64, generate_test_image};
use crate::export_queue::{builtin_export_profiles, ExportProfileId, ExportProfileSpec, ExportQueue};
use crate::krita::CustomThresholdPattern;
use crate::modulation::SpectralSettings;
use crate::nle::{
    apply_effect_layers_v2, apply_effect_layers_v2_driven, collect_stack_warnings,
    composite_nle_frame_full, NleProject,
};
use crate::nle_edit::{
    freeze_clip_at, insert_clip, lift_or_extract_range, overwrite_clip, rate_stretch_clip,
    ripple_delete_clip, roll_edit, sanitize_project_unique_ids, slide_clip, slip_clip,
    split_video_clip, EditOutcome, UndoHistory,
};
use crate::palette::{builtin_palettes, extract_palette, format_gpl, parse_palette_file};
use crate::preset_store::{
    default_user_preset_dir, delete_user_preset_from_dir, load_all_presets, parse_preset_json,
    save_user_preset_to_dir, PresetRecord,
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

pub struct DitherEngine {
    pub workspace_mode: u32, // 0 = Image, 1 = Video (Multi-Track NLE)
    pub config: RenderConfig,
    pub nle: NleProject,
    pub src_rgba: Vec<u8>,
    pub src_w: u32,
    pub src_h: u32,
    pub out_rgba: Vec<u8>,
    pub orig_matched_rgba: Vec<u8>,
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
    pub cached_nle_raw: Option<(u32, u64, Vec<u8>, u32, u32)>,
    pub temporal_history: LayerHistoryStore,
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
}

impl DitherEngine {
    fn new() -> Self {
        let w = 960;
        let h = 640;
        let test_img = generate_test_image(w, h);
        let mut engine = Self {
            workspace_mode: 0,
            config: RenderConfig::default(),
            nle: NleProject::default(),
            src_rgba: test_img,
            src_w: w,
            src_h: h,
            out_rgba: Vec::new(),
            orig_matched_rgba: Vec::new(),
            out_w: w,
            out_h: h,
            last_render_ms: 0.0,
            last_error: String::new(),
            source_path: "<Procedural Studio Test Pattern>".to_string(),
            is_video: false,
            video_info: None,
            preview_stream: None,
            nle_video_cache: HashMap::new(),
            nle_image_cache: HashMap::new(),
            nle_streams: HashMap::new(),
            nle_tracks_rev: 1,
            cached_nle_raw: None,
            temporal_history: LayerHistoryStore::default(),
            current_frame: 0,
            preview_max_width: 960,
            custom_pattern: None,
            custom_pattern_path: String::new(),
            render_job: None,
            undo_history: UndoHistory::default(),
            export_queue: ExportQueue::default(),
            audio_cache: HashMap::new(),
            audio_tracks_rev: 1,
            cached_audio_analysis: None,
            user_preset_dir: default_user_preset_dir(),
        };
        engine.render_now();
        engine
    }

    fn render_now(&mut self) {
        let t0 = Instant::now();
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

            // Lazily compute & cache timeline audio analysis when procedural drivers exist so preview matches export (QA-023!)
            let audio_frame_opt: Option<AudioAnalysisFrame> = if !self.nle.procedural_drivers.is_empty() {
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

            let has_clip_or_track_fx = self.nle.tracks.iter().any(|t| {
                !t.effects.is_empty()
                    || t.clips.iter().any(|c| !c.effects.is_empty() || c.transition_in.is_some())
            });

            let (raw, cw, ch) = match self.cached_nle_raw {
                Some((cf, rev, ref buf, w, h))
                    if !has_clip_or_track_fx && cf == self.current_frame && rev == self.nle_tracks_rev =>
                {
                    (buf.clone(), w, h)
                }
                _ => {
                    let (buf, w, h) = composite_nle_frame_full(
                        &self.nle,
                        self.current_frame,
                        self.preview_max_width,
                        &self.config,
                        self.custom_pattern.as_ref(),
                        &mut self.nle_video_cache,
                        &mut self.nle_image_cache,
                        &mut self.nle_streams,
                        Some(&mut self.temporal_history),
                        audio_frame_opt,
                    );
                    if !has_clip_or_track_fx {
                        self.cached_nle_raw = Some((self.current_frame, self.nle_tracks_rev, buf.clone(), w, h));
                    }
                    (buf, w, h)
                }
            };
            let ctx = RenderContext::for_frame(self.current_frame, proj_fps, cw, ch);
            let final_rgba = apply_effect_layers_v2_driven(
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
            self.out_rgba = final_rgba;
            self.out_w = cw;
            self.out_h = ch;
        } else if self.nle.image_doc_enabled && self.nle.image_doc.is_some() {
            // Non-destructive Multi-Layer Image Composition (Doc 3 §§5.1–5.3, P14, QA-015/016!)
            let img_doc = self.nle.image_doc.as_ref().unwrap();
            let (final_rgba, cw, ch) = render_image_document(
                img_doc,
                &self.src_rgba,
                self.src_w,
                self.src_h,
                &self.config,
                self.custom_pattern.as_ref(),
                &mut self.nle_image_cache,
                None,
            );
            // QA-016: Before/After compare MUST compare against true unprocessed primary media fitted to canvas!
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
            self.out_rgba = final_rgba;
            self.out_w = cw;
            self.out_h = ch;
        } else if self.nle.image_stack_mode == ImageStackMode::ExplicitStack {
            // Explicit Image Stack: empty stack == exact identity (NO hidden automatic dithering! Doc 3 §3.2, P11!)
            let ctx = RenderContext::for_frame(0, 30.0, self.src_w, self.src_h);
            let final_rgba = if self.nle.image_effect_layers.is_empty() {
                self.src_rgba.clone()
            } else {
                apply_effect_layers_v2(
                    &self.src_rgba,
                    self.src_w,
                    self.src_h,
                    &ctx,
                    false,
                    &self.config,
                    &self.nle.image_effect_layers,
                    self.custom_pattern.as_ref(),
                    None,
                )
            };
            self.orig_matched_rgba = self.src_rgba.clone();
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
            self.orig_matched_rgba = self.src_rgba.clone();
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
            self.out_rgba = pf.rgba;
            self.out_w = pf.width;
            self.out_h = pf.height;
        }
        self.last_render_ms = t0.elapsed().as_secs_f32() * 1000.0;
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
    e.workspace_mode = if mode != 0 { 1 } else { 0 };
    e.render_now();
    1
}

#[no_mangle]
pub extern "C" fn ds_load_test_pattern(engine: *mut DitherEngine, w: u32, h: u32) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let w = w.clamp(64, 4096);
    let h = h.clamp(64, 4096);
    e.src_rgba = generate_test_image(w, h);
    e.src_w = w;
    e.src_h = h;
    e.is_video = false;
    e.video_info = None;
    e.preview_stream = None;
    e.current_frame = 0;
    e.source_path = format!("<Studio Test Pattern {}x{}>", w, h);
    e.last_error.clear();
    e.render_now();
    1
}

#[no_mangle]
pub extern "C" fn ds_load_image(engine: *mut DitherEngine, path: *const c_char) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let Some(p) = cstr_to_str(path) else {
        e.last_error = "Invalid path string".into();
        return 0;
    };
    match image::open(p) {
        Ok(img) => {
            let rgba = img.to_rgba8();
            e.src_w = rgba.width();
            e.src_h = rgba.height();
            e.src_rgba = rgba.into_raw();
            e.is_video = false;
            e.video_info = None;
            e.preview_stream = None;
            e.current_frame = 0;
            e.source_path = p.to_string();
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
                e.src_rgba = rgba;
                e.src_w = w;
                e.src_h = h;
                e.is_video = true;
                e.video_info = Some(info.clone());
                e.preview_stream = None;
                e.current_frame = 0;
                e.source_path = p.to_string();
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
                }
                e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
                e.cached_nle_raw = None;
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
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    if e.workspace_mode == 1 {
        let total = if e.nle.has_clips() { e.nle.total_frames().max(1) } else { 150 };
        let clamped = frame_idx.min(total.saturating_sub(1));
        if clamped == e.current_frame && e.cached_nle_raw.is_some() {
            return 1;
        }
        e.current_frame = clamped;
        e.last_error.clear();
        e.render_now();
        return 1;
    }
    let Some(ref info) = e.video_info else { return 0; };
    let clamped = frame_idx.min(info.total_frames.saturating_sub(1));

    let is_sequential = clamped == e.current_frame.saturating_add(1) && clamped > 0;
    if is_sequential {
        if e.preview_stream.is_none() || e.preview_stream.as_ref().map(|s| s.next_frame_idx) != Some(clamped) {
            e.preview_stream = PreviewStream::open(info, clamped, e.preview_max_width).ok();
        }
        if let Some(ref mut stream) = e.preview_stream {
            if let Ok(Some(rgba)) = stream.read_next() {
                e.src_rgba = rgba;
                e.src_w = stream.width;
                e.src_h = stream.height;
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
    e.nle_streams.clear();
    e.cached_nle_raw = None;
    e.temporal_history.clear();
    e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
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

#[no_mangle]
pub extern "C" fn ds_set_nle_json(engine: *mut DitherEngine, json_str: *const c_char) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let Some(j) = cstr_to_str(json_str) else { return 0; };
    match serde_json::from_str::<NleProject>(j) {
        Ok(proj) => {
            // Invalidate raw composite, temporal history, and audio analysis on relevant edits (QA-022 / QA-023)
            let canvas_changed = e.nle.width != proj.width
                || e.nle.height != proj.height
                || (e.nle.fps - proj.fps).abs() > 1e-4
                || e.nle.fps_rational != proj.fps_rational;
            let tracks_changed = canvas_changed
                || serde_json::to_string(&e.nle.tracks).ok()
                    != serde_json::to_string(&proj.tracks).ok();
            let fx_changed = serde_json::to_string(&e.nle.effect_layers).ok()
                != serde_json::to_string(&proj.effect_layers).ok()
                || serde_json::to_string(&e.nle.image_effect_layers).ok()
                    != serde_json::to_string(&proj.image_effect_layers).ok();
            let audio_changed = canvas_changed
                || serde_json::to_string(&e.nle.audio_tracks).ok()
                    != serde_json::to_string(&proj.audio_tracks).ok();
            e.nle = proj;
            if tracks_changed {
                e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
                e.cached_nle_raw = None;
            }
            if tracks_changed || fx_changed {
                e.temporal_history.clear();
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
    e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
    e.nle.add_video_track()
}

#[no_mangle]
pub extern "C" fn ds_nle_delete_track(engine: *mut DitherEngine, track_idx: u32) -> c_int {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    if e.nle.delete_track(track_idx as usize) {
        e.nle_streams.clear();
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
            e.source_path = p.to_string();
            e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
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
        e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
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
        e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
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
    let opts: VideoExportOptions = match serde_json::from_str(j) {
        Ok(o) => o,
        Err(err) => {
            e.last_error = format!("Export options error: {}", err);
            return 0;
        }
    };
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
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    e.render_now();
    1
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
    let opts: VideoExportOptions = match serde_json::from_str(j) {
        Ok(o) => o,
        Err(err) => {
            e.last_error = format!("Export options JSON error: {}", err);
            return 0;
        }
    };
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
    revision: u64,
    can_undo: bool,
    can_redo: bool,
    undo_label: String,
    redo_label: String,
    smpte_tc: String,
}

#[no_mangle]
pub extern "C" fn ds_get_status_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else { return string_to_c("{}".into()); };
    let active_layers = if e.workspace_mode == 1 {
        &e.nle.effect_layers
    } else {
        &e.nle.image_effect_layers
    };
    let warnings = collect_stack_warnings(active_layers, &e.config, e.custom_pattern.is_some());
    let rate = e.nle.project_rate();
    let smpte_tc = format_smpte_timecode(e.current_frame as u64, rate, e.nle.drop_frame_tc);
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
        nle_total_frames: if e.nle.has_clips() { e.nle.total_frames().max(1) } else { 150 },
        nle_fps: e.nle.fps,
        video_info: e.video_info.clone(),
        custom_pattern_path: e.custom_pattern_path.clone(),
        warnings,
        history_bytes: e.temporal_history.total_bytes(),
        revision: e.undo_history.revision,
        can_undo: e.undo_history.can_undo(),
        can_redo: e.undo_history.can_redo(),
        undo_label: e.undo_history.undo_label().unwrap_or("").to_string(),
        redo_label: e.undo_history.redo_label().unwrap_or("").to_string(),
        smpte_tc,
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
        algorithms: Vec<crate::config::AlgorithmInfo>,
        palettes: Vec<crate::palette::PalettePresetInfo>,
        presets: Vec<crate::config::StylePreset>,
        effect_schemas: Vec<EffectSchema>,
        transitions: Vec<TransitionInfo>,
        export_profiles: Vec<ExportProfileSpec>,
    }
    let cat = Catalog {
        schema_version: CATALOG_SCHEMA_VERSION,
        algorithms: Algorithm::ALL.iter().map(|a| a.info()).collect(),
        palettes: builtin_palettes(),
        presets: builtin_style_presets(),
        effect_schemas: build_effect_schemas(),
        transitions: TransitionKind::ALL
            .iter()
            .map(|&id| TransitionInfo { id, label: id.label() })
            .collect(),
        export_profiles: builtin_export_profiles(),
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
        e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
        e.cached_nle_raw = None;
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
        e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
        e.cached_nle_raw = None;
        e.temporal_history.clear();
        e.render_now();
        return string_to_c(lbl);
    }
    string_to_c("".into())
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
    let mut outcome = match op {
        "split" => split_video_clip(&mut candidate, u64_f("track_id"), u64_f("clip_id"), u32_f("frame")),
        "ripple_delete" => ripple_delete_clip(&mut candidate, u64_f("track_id"), u64_f("clip_id")),
        "roll" => roll_edit(&mut candidate, u64_f("track_id"), u64_f("left_clip_id"), u64_f("right_clip_id"), i32_f("delta")),
        "slip" => slip_clip(&mut candidate, u64_f("track_id"), u64_f("clip_id"), i32_f("delta")),
        "slide" => slide_clip(&mut candidate, u64_f("track_id"), u64_f("clip_id"), i32_f("delta")),
        "lift" => lift_or_extract_range(&mut candidate, u64_f("track_id"), u32_f("start"), u32_f("end"), false),
        "extract" => lift_or_extract_range(&mut candidate, u64_f("track_id"), u32_f("start"), u32_f("end"), true),
        "rate_stretch" => rate_stretch_clip(&mut candidate, u64_f("track_id"), u64_f("clip_id"), u32_f("target_duration")),
        "freeze" => freeze_clip_at(&mut candidate, u64_f("track_id"), u64_f("clip_id"), u32_f("frame")),
        "insert" => {
            match serde_json::from_value::<crate::nle::VideoClip>(val.get("clip").cloned().unwrap_or_default()) {
                Ok(clip) => insert_clip(&mut candidate, u64_f("track_id"), clip, u32_f("frame")),
                Err(err) => EditOutcome::err(format!("invalid clip: {err}")),
            }
        }
        "overwrite" => {
            match serde_json::from_value::<crate::nle::VideoClip>(val.get("clip").cloned().unwrap_or_default()) {
                Ok(clip) => overwrite_clip(&mut candidate, u64_f("track_id"), clip, u32_f("frame")),
                Err(err) => EditOutcome::err(format!("invalid clip: {err}")),
            }
        }
        "sanitize_ids" => {
            let warns = sanitize_project_unique_ids(&mut candidate);
            let mut o = EditOutcome::success("Sanitized project IDs", Vec::new());
            o.warnings = warns;
            o
        }
        _ => EditOutcome::err(format!("Unknown NLE command '{op}'")),
    };

    if outcome.ok {
        e.undo_history.push_before_edit(op, &e.config, &e.nle);
        e.nle = candidate;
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
    let mut layers = preset.evaluate_stages_with_macros();
    for l in &mut layers {
        l.id = e.nle.alloc_id();
    }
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

    let src = if use_current_image != 0 && !e.src_rgba.is_empty() && e.src_w > 0 && e.src_h > 0 {
        crate::compositor::transform_rgba_to_canvas(
            &e.src_rgba,
            e.src_w,
            e.src_h,
            pw,
            ph,
            &crate::compositor::Transform2D::default(),
        )
    } else {
        generate_test_image(pw, ph)
    };

    let layers = preset.evaluate_stages_with_macros();
    let ctx = RenderContext::for_frame(0, 30.0, pw, ph);
    let rendered = if layers.is_empty() {
        src
    } else {
        apply_effect_layers_v2(
            &src,
            pw,
            ph,
            &ctx,
            false,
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
}
fn default_true_ffi() -> bool { true }
fn default_crf_ffi() -> u32 { 18 }

#[no_mangle]
pub extern "C" fn ds_enqueue_export_json(engine: *mut DitherEngine, req_ptr: *const c_char) -> u64 {
    let Some(e) = (unsafe { engine.as_mut() }) else { return 0; };
    let Some(raw) = cstr_to_str(req_ptr) else { return 0; };
    let Ok(req) = serde_json::from_str::<EnqueueExportReq>(raw) else { return 0; };
    let w = if req.width >= 16 { req.width } else { e.nle.width };
    let h = if req.height >= 16 { req.height } else { e.nle.height };
    let fps = if req.fps >= 1.0 { req.fps } else { e.nle.fps };
    let end_f = if req.end_frame > req.start_frame {
        req.end_frame
    } else {
        e.nle.total_frames()
    };
    let lbl = req.label.unwrap_or_else(|| {
        std::path::Path::new(&req.output_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Export Job")
            .to_string()
    });
    e.export_queue.enqueue(
        lbl,
        req.output_path,
        req.profile,
        &e.nle,
        &e.config,
        e.custom_pattern.as_ref(),
        w,
        h,
        fps,
        req.start_frame,
        end_f,
        req.keep_audio,
        req.crf,
        e.undo_history.revision,
    )
}

#[no_mangle]
pub extern "C" fn ds_get_export_queue_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_mut() }) else { return string_to_c("[]".into()); };
    e.export_queue.poll_and_advance();
    string_to_c(serde_json::to_string(&e.export_queue.summaries()).unwrap_or_else(|_| "[]".into()))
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
