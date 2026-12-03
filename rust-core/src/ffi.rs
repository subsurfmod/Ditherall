//! C ABI FFI layer for Love2D (LuaJIT `ffi.load("dither_core")`).
//! Unifies Image Mode & Shotcut-inspired Multi-Track Video NLE Mode + Layered Effects Stack.

use crate::config::{builtin_style_presets, Algorithm, QuantizeMethod, RenderConfig};
use crate::effects::{compute_histogram_64, generate_test_image};
use crate::krita::CustomThresholdPattern;
use crate::nle::{apply_effect_layers, composite_nle_frame, NleProject};
use crate::palette::{builtin_palettes, extract_palette, format_gpl, parse_palette_file};
use crate::video::{
    decode_video_frame, probe_video, spawn_nle_video_render, spawn_video_render, PreviewStream,
    VideoExportOptions, VideoInfo, VideoRenderHandle,
};
use serde::Serialize;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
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
    pub temporal_history: crate::signal_fx::TemporalHistory,
    pub current_frame: u32,
    pub preview_max_width: u32,
    pub custom_pattern: Option<CustomThresholdPattern>,
    pub custom_pattern_path: String,
    pub render_job: Option<VideoRenderHandle>,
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
            temporal_history: crate::signal_fx::TemporalHistory::default(),
            current_frame: 0,
            preview_max_width: 960,
            custom_pattern: None,
            custom_pattern_path: String::new(),
            render_job: None,
        };
        engine.render_now();
        engine
    }

    fn render_now(&mut self) {
        let t0 = Instant::now();
        if self.workspace_mode == 1 {
            // Video Mode: always composite NLE canvas at project resolution (even with 0 clips),
            // then run Video-owned effect layers (Dither layers only apply when explicitly added!)
            let (raw, cw, ch) = match self.cached_nle_raw {
                Some((cf, rev, ref buf, w, h)) if cf == self.current_frame && rev == self.nle_tracks_rev => {
                    (buf.clone(), w, h)
                }
                _ => {
                    let (buf, w, h) = composite_nle_frame(
                        &self.nle,
                        self.current_frame,
                        self.preview_max_width,
                        &mut self.nle_video_cache,
                        &mut self.nle_image_cache,
                        &mut self.nle_streams,
                    );
                    self.cached_nle_raw = Some((self.current_frame, self.nle_tracks_rev, buf.clone(), w, h));
                    (buf, w, h)
                }
            };
            let final_rgba = apply_effect_layers(
                &raw,
                cw,
                ch,
                self.current_frame,
                true,
                &self.config,
                &self.nle.effect_layers,
                self.custom_pattern.as_ref(),
                Some(&mut self.temporal_history),
            );
            self.orig_matched_rgba = raw;
            self.out_rgba = final_rgba;
            self.out_w = cw;
            self.out_h = ch;
        } else if !self.nle.image_effect_layers.is_empty() {
            // Image Mode running a multi-pass preset chain (e.g., 1-Bit Retro Print, Broken Broadcast, Liquid Data)
            let final_rgba = apply_effect_layers(
                &self.src_rgba,
                self.src_w,
                self.src_h,
                0,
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
            // Image Mode: completely independent from Video timeline & Video effect layers!
            let pf = crate::pipeline::process_frame(
                &self.src_rgba,
                self.src_w,
                self.src_h,
                &self.config,
                0,
                self.custom_pattern.as_ref(),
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
            // Invalidate raw video composite cache if resolution, fps, or tracks/clips changed (not FX layers!)
            let canvas_changed = e.nle.width != proj.width
                || e.nle.height != proj.height
                || (e.nle.fps - proj.fps).abs() > 1e-4;
            let tracks_changed = canvas_changed
                || serde_json::to_string(&e.nle.tracks).ok()
                    != serde_json::to_string(&proj.tracks).ok();
            e.nle = proj;
            if tracks_changed {
                e.nle_tracks_rev = e.nle_tracks_rev.wrapping_add(1);
                e.cached_nle_raw = None;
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
}

#[no_mangle]
pub extern "C" fn ds_get_status_json(engine: *mut DitherEngine) -> *mut c_char {
    let Some(e) = (unsafe { engine.as_ref() }) else { return string_to_c("{}".into()); };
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
    struct Catalog {
        algorithms: Vec<crate::config::AlgorithmInfo>,
        palettes: Vec<crate::palette::PalettePresetInfo>,
        presets: Vec<crate::config::StylePreset>,
    }
    let cat = Catalog {
        algorithms: Algorithm::ALL.iter().map(|a| a.info()).collect(),
        palettes: builtin_palettes(),
        presets: builtin_style_presets(),
    };
    string_to_c(serde_json::to_string(&cat).unwrap_or_else(|_| "{}".into()))
}
