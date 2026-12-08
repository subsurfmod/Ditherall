//! Application Preferences Subsystem (Studio Redesign Part I §10, ST-10, Full 15-Category Suite).
//! Strictly separated from `.dith` project settings so changing user/device defaults
//! never mutates an open project's frame rate, color space, or pixels.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const PREFERENCES_SCHEMA_VERSION: u32 = 2;

pub fn xdg_config_dir() -> PathBuf {
    if let Ok(p) = std::env::var("XDG_CONFIG_HOME") {
        if !p.trim().is_empty() {
            return PathBuf::from(p).join("undithered");
        }
    }
    if let Ok(p) = std::env::var("APPDATA") {
        if !p.trim().is_empty() {
            return PathBuf::from(p).join("Undithered").join("config");
        }
    }
    if let Ok(h) = std::env::var("HOME") {
        if !h.trim().is_empty() {
            return PathBuf::from(h).join(".config").join("undithered");
        }
    }
    std::env::temp_dir().join("undithered_config")
}

pub fn xdg_state_dir() -> PathBuf {
    if let Ok(p) = std::env::var("XDG_STATE_HOME") {
        if !p.trim().is_empty() {
            return PathBuf::from(p).join("undithered");
        }
    }
    if let Ok(p) = std::env::var("LOCALAPPDATA") {
        if !p.trim().is_empty() {
            return PathBuf::from(p).join("Undithered").join("state");
        }
    }
    if let Ok(h) = std::env::var("HOME") {
        if !h.trim().is_empty() {
            return PathBuf::from(h).join(".local").join("state").join("undithered");
        }
    }
    std::env::temp_dir().join("undithered_state")
}

pub fn xdg_cache_dir() -> PathBuf {
    if let Ok(p) = std::env::var("XDG_CACHE_HOME") {
        if !p.trim().is_empty() {
            return PathBuf::from(p).join("undithered");
        }
    }
    if let Ok(p) = std::env::var("LOCALAPPDATA") {
        if !p.trim().is_empty() {
            return PathBuf::from(p).join("Undithered").join("cache");
        }
    }
    if let Ok(h) = std::env::var("HOME") {
        if !h.trim().is_empty() {
            return PathBuf::from(h).join(".cache").join("undithered");
        }
    }
    std::env::temp_dir().join("undithered_cache")
}

// =============================================================================
// 1. Audio Hardware & Monitoring
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioPrefs {
    /// "auto" | "pipewire" | "pulseaudio" | "alsa" | "jack" | "wasapi" | "coreaudio" | "disabled"
    pub backend: String,
    /// "default" or exact SDL2 output device name
    pub output_device: String,
    /// "default" or exact SDL2 input/capture device name
    pub input_device: String,
    /// 44100 | 48000 | 96000
    pub sample_rate: u32,
    /// 256 | 512 | 1024 | 2048 | 4096
    pub buffer_size: u32,
    /// Manual A/V sync latency compensation in ms (-500 .. +500)
    pub av_sync_offset_ms: i32,
    /// Master monitoring volume in dB (-60.0 .. +6.0)
    pub master_volume_db: f32,
    /// Dim attenuation in dB (-30.0 .. -6.0)
    pub dim_db: f32,
    pub dim_enabled: bool,
    pub mute_on_focus_lost: bool,
    /// "stereo" | "mono" | "swap_lr" | "left_only" | "right_only"
    pub channel_mode: String,
    /// "on" | "off" | "shift_only"
    pub scrub_mode: String,
    /// 20 .. 120 ms
    pub scrub_ms: u32,
    pub shuttle_audio: bool,
    pub shuttle_mute_above_2x: bool,
    pub maintain_pitch: bool,
    /// "dbfs" | "lufs"
    pub meter_scale: String,
    /// 0.5 .. 5.0 seconds (0.0 = infinite)
    pub meter_peak_hold_sec: f32,
    /// -3.0 .. 0.0 dBFS
    pub clip_warn_db: f32,
    /// Brickwall safety limiter at -0.3 dBFS
    pub safety_limiter: bool,
    /// Decoded PCM audio cache cap in MB (64 .. 1024)
    pub cache_max_mb: u32,
}

impl Default for AudioPrefs {
    fn default() -> Self {
        Self {
            backend: "auto".into(),
            output_device: "default".into(),
            input_device: "default".into(),
            sample_rate: 48_000,
            buffer_size: 1024,
            av_sync_offset_ms: 0,
            master_volume_db: 0.0,
            dim_db: -18.0,
            dim_enabled: false,
            mute_on_focus_lost: false,
            channel_mode: "stereo".into(),
            scrub_mode: "on".into(),
            scrub_ms: 55,
            shuttle_audio: true,
            shuttle_mute_above_2x: true,
            maintain_pitch: false,
            meter_scale: "dbfs".into(),
            meter_peak_hold_sec: 1.5,
            clip_warn_db: -0.5,
            safety_limiter: true,
            cache_max_mb: 128,
        }
    }
}

// =============================================================================
// 2. General & Startup
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralPrefs {
    /// "welcome" | "last_project" | "blank_image" | "blank_video"
    pub startup: String,
    pub recent_limit: usize,
    pub confirm_on_quit: bool,
    pub confirm_delete: bool,
    pub show_tips: bool,
    pub tooltip_delay: f32,
    pub toast_duration_sec: f32,
    pub default_project_dir: String,
    pub undo_max_steps: usize,
    pub undo_max_mb: u32,
    pub slider_coalesce_ms: u32,
    pub native_dialogs: bool,
    /// Silently check GitHub Releases for newer compiled builds on startup.
    pub auto_check_updates: bool,
    /// "stable" | "prerelease"
    pub update_channel: String,
    /// GitHub `owner/repo` slug for release checks (default "subsurfmod/Undithered")
    pub update_repo: String,
}

impl Default for GeneralPrefs {
    fn default() -> Self {
        Self {
            startup: "welcome".into(),
            recent_limit: 15,
            confirm_on_quit: true,
            confirm_delete: false,
            show_tips: true,
            tooltip_delay: 0.45,
            toast_duration_sec: 3.0,
            default_project_dir: String::new(),
            undo_max_steps: 100,
            undo_max_mb: 512,
            slider_coalesce_ms: 350,
            native_dialogs: true,
            auto_check_updates: true,
            update_channel: "stable".into(),
            update_repo: crate::updater::DEFAULT_UPDATE_REPO.into(),
        }
    }
}

// =============================================================================
// 3. Appearance, Theme & Workspace Layout
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearancePrefs {
    /// "dark" | "terminal" | "light"
    pub theme: String,
    /// "theme" | "emerald" | "cyan" | "amber" | "violet" | "rose" | "cobalt"
    pub accent_preset: String,
    /// Timeline lane background brightness multiplier (0.60 .. 1.40)
    pub timeline_brightness: f32,
    /// 0.75 .. 2.0 (1.0 default)
    pub ui_scale: f32,
    /// 0.85 .. 1.35 font scale multiplier
    pub font_scale: f32,
    pub compact_spacing: bool,
    pub high_contrast: bool,
    pub reduce_motion: bool,
    pub hidpi: bool,
    /// "on" | "adaptive" | "off"
    pub vsync_mode: String,
    /// 0 (unlimited) | 30 | 60 | 120
    pub ui_fps_cap: u32,
    /// Custom clip label RGB colors by clip kind ("video", "image", "audio", "adjustment", "text", "precomp", "null")
    pub clip_colors: HashMap<String, [u8; 3]>,
}

impl Default for AppearancePrefs {
    fn default() -> Self {
        Self {
            theme: "dark".into(),
            accent_preset: "theme".into(),
            timeline_brightness: 1.0,
            ui_scale: 1.0,
            font_scale: 1.0,
            compact_spacing: false,
            high_contrast: false,
            reduce_motion: false,
            hidpi: false,
            vsync_mode: "on".into(),
            ui_fps_cap: 0,
            clip_colors: HashMap::new(),
        }
    }
}

// =============================================================================
// 4. Video, GPU & Hardware Acceleration
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GpuPrefs {
    /// "auto" | "gpu" | "software"
    pub render_backend: String,
    /// "auto" or exact GPU adapter name
    pub gpu_adapter: String,
    /// "auto" | "hw" | "cpu"
    pub hw_decode: String,
    pub hw_decode_h264: bool,
    pub hw_decode_hevc: bool,
    pub hw_decode_vp9: bool,
    pub hw_decode_av1: bool,
    /// Max GPU texture/ring VRAM budget in MB (256 .. 8192)
    pub vram_budget_mb: u32,
    /// "8bit" | "16f" | "32f"
    pub compute_precision: String,
    /// "toast" | "silent"
    pub fallback_warn: String,
    /// 0 = auto, 1..64 Rayon worker threads
    pub thread_limit: usize,
    /// "normal" | "low"
    pub render_priority: String,
}

impl Default for GpuPrefs {
    fn default() -> Self {
        Self {
            render_backend: "auto".into(),
            gpu_adapter: "auto".into(),
            hw_decode: "auto".into(),
            hw_decode_h264: true,
            hw_decode_hevc: true,
            hw_decode_vp9: true,
            hw_decode_av1: true,
            vram_budget_mb: 1536,
            compute_precision: "8bit".into(),
            fallback_warn: "toast".into(),
            thread_limit: 0,
            render_priority: "normal".into(),
        }
    }
}

// =============================================================================
// 5. Memory, RAM Preview & Disk Cache
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CachePrefs {
    /// Preview RAM cache ceiling in MB (64 .. 4096, default 320)
    pub ram_cache_mb: u32,
    /// Minimum RAM reserved for OS/other apps in MB (512 .. 8192)
    pub os_ram_reserve_mb: u32,
    pub bg_cache_enabled: bool,
    /// Idle delay in ms before background RAM caching resumes after edits (100 .. 2000)
    pub bg_cache_idle_ms: u32,
    /// Max temporal FX preroll time on manual seek in ms (50 .. 2000)
    pub temporal_preroll_ms: u32,
    pub disk_cache_dir: String,
    pub disk_cache_max_gb: u32,
    pub waveform_cache_dir: String,
    pub proxy_cache_dir: String,
    pub export_temp_dir: String,
}

impl Default for CachePrefs {
    fn default() -> Self {
        Self {
            ram_cache_mb: 320,
            os_ram_reserve_mb: 1536,
            bg_cache_enabled: true,
            bg_cache_idle_ms: 450,
            temporal_preroll_ms: 350,
            disk_cache_dir: String::new(),
            disk_cache_max_gb: 8,
            waveform_cache_dir: String::new(),
            proxy_cache_dir: String::new(),
            export_temp_dir: String::new(),
        }
    }
}

// =============================================================================
// 6. Playback & Preview
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaybackPrefs {
    /// "full" | "half" | "quarter" | "auto"
    pub preview_quality: String,
    /// Interactive drag proxy max width in px (480 .. 1920)
    pub drag_proxy_max_w: u32,
    pub show_perf_hud: bool,
    pub hud_show_fps: bool,
    pub hud_show_frame_ms: bool,
    pub hud_show_backend: bool,
    pub hud_show_cache: bool,
    /// "realtime_drop" | "every_frame"
    pub frame_drop_policy: String,
    /// "work_area" | "sequence" | "stop_at_end"
    pub loop_mode: String,
    pub return_to_start_on_stop: bool,
    pub pause_on_focus_lost: bool,
    /// "isolated" | "main_context"
    pub precomp_playback_mode: String,
    /// "standard" (1x,2x,4x,8x) | "fine" (1x,1.5x,2x,4x)
    pub shuttle_curve: String,
    /// Shift+Left / Shift+Right frame step (5 .. 60)
    pub big_jump_frames: u32,
    /// "on" | "off_during_scrub" | "off"
    pub motion_blur_preview: String,
    /// 3 | 5 | 9
    pub motion_blur_samples: u32,
    // Legacy/synced mirrors kept for backward compatibility
    pub thread_limit: usize,
    pub render_backend: String,
    pub gpu_adapter: String,
}

impl Default for PlaybackPrefs {
    fn default() -> Self {
        Self {
            preview_quality: "auto".into(),
            drag_proxy_max_w: 960,
            show_perf_hud: false,
            hud_show_fps: true,
            hud_show_frame_ms: true,
            hud_show_backend: true,
            hud_show_cache: true,
            frame_drop_policy: "realtime_drop".into(),
            loop_mode: "work_area".into(),
            return_to_start_on_stop: false,
            pause_on_focus_lost: false,
            precomp_playback_mode: "isolated".into(),
            shuttle_curve: "standard".into(),
            big_jump_frames: 10,
            motion_blur_preview: "on".into(),
            motion_blur_samples: 5,
            thread_limit: 0,
            render_backend: "auto".into(),
            gpu_adapter: "auto".into(),
        }
    }
}

// =============================================================================
// 7. Timeline & Editing
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorPrefs {
    pub default_canvas_w: u32,
    pub default_canvas_h: u32,
    pub default_still_seconds: f64,
    pub default_fps_rational: String,
    pub link_audio_on_import: bool,
    pub snap_tolerance_px: u32,
    pub snap_playhead: bool,
    pub snap_clip_edges: bool,
    pub snap_markers: bool,
    pub snap_work_area: bool,
    pub snap_grid: bool,
    /// "smpte" | "drop_frame" | "frames" | "seconds"
    pub timecode_format: String,
    pub show_waveforms: bool,
    /// "symmetric" | "rectified"
    pub waveform_style: String,
    /// "nearest" | "bilinear" | "bicubic"
    pub default_sampling: String,
    pub default_transition_frames: u32,
    pub default_audio_fade_frames: u32,
    /// "compact" | "medium" | "tall"
    pub track_height_preset: String,
    /// "fit" | "fill" | "native" | "stretch"
    pub image_drop_fit: String,
    pub auto_select_pasted: bool,
    /// "off" | "page" | "smooth"
    pub auto_scroll_playhead: String,
    pub precomp_auto_open: bool,
    pub precomp_name_pattern: String,
    pub precomp_trim_to_selection: bool,
    /// "scroll_ctrl_zoom" | "zoom_shift_scroll"
    pub timeline_wheel_mode: String,
}

impl Default for EditorPrefs {
    fn default() -> Self {
        Self {
            default_canvas_w: 1920,
            default_canvas_h: 1080,
            default_still_seconds: 5.0,
            default_fps_rational: "30/1".into(),
            link_audio_on_import: true,
            snap_tolerance_px: 10,
            snap_playhead: true,
            snap_clip_edges: true,
            snap_markers: true,
            snap_work_area: true,
            snap_grid: false,
            timecode_format: "smpte".into(),
            show_waveforms: true,
            waveform_style: "symmetric".into(),
            default_sampling: "bilinear".into(),
            default_transition_frames: 12,
            default_audio_fade_frames: 6,
            track_height_preset: "medium".into(),
            image_drop_fit: "fit".into(),
            auto_select_pasted: true,
            auto_scroll_playhead: "page".into(),
            precomp_auto_open: false,
            precomp_name_pattern: "Pre-Comp {n}".into(),
            precomp_trim_to_selection: true,
            timeline_wheel_mode: "scroll_ctrl_zoom".into(),
        }
    }
}

// =============================================================================
// 8. Viewer, Canvas & Guides
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewerPrefs {
    /// "small" | "medium" | "large"
    pub checker_size: String,
    /// "dark" | "light" | "black"
    pub checker_style: String,
    pub show_title_safe: bool,
    pub show_action_safe: bool,
    pub show_crosshair: bool,
    pub show_thirds: bool,
    /// "none" | "2.39:1" | "16:9" | "9:16" | "4:5" | "1:1"
    pub aspect_guide: String,
    pub gizmo_handle_px: u32,
    pub show_anchor_point: bool,
    pub show_motion_path: bool,
    pub rotation_snap_deg: u32,
    pub show_pixel_coords: bool,
    pub zoom_to_cursor: bool,
    /// Zoom % threshold to show 1px grid (0 = off, 400..1600)
    pub pixel_grid_zoom_pct: u32,
    pub nearest_above_200_pct: bool,
}

impl Default for ViewerPrefs {
    fn default() -> Self {
        Self {
            checker_size: "medium".into(),
            checker_style: "dark".into(),
            show_title_safe: false,
            show_action_safe: false,
            show_crosshair: false,
            show_thirds: false,
            aspect_guide: "none".into(),
            gizmo_handle_px: 8,
            show_anchor_point: true,
            show_motion_path: true,
            rotation_snap_deg: 15,
            show_pixel_coords: true,
            zoom_to_cursor: true,
            pixel_grid_zoom_pct: 800,
            nearest_above_200_pct: true,
        }
    }
}

// =============================================================================
// 9. Animation, Keyframes & Curves
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AnimationPrefs {
    /// "Linear" | "EaseIn" | "EaseOut" | "EaseInOut" | "Step"
    pub default_easing: String,
    /// Easy Ease handle influence % (10 .. 90)
    pub easy_ease_influence: u32,
    /// "linear" | "auto_bezier"
    pub default_spatial_interp: String,
    pub auto_key_default: bool,
    pub loop_preview_default: bool,
    pub default_loop_seconds: f64,
    pub auto_frame_curves: bool,
    pub keyframe_size_px: u32,
    pub audio_driver_attack_ms: u32,
    pub audio_driver_release_ms: u32,
    /// "fixed_project" | "randomize_clip"
    pub seed_policy: String,
}

impl Default for AnimationPrefs {
    fn default() -> Self {
        Self {
            default_easing: "EaseInOut".into(),
            easy_ease_influence: 33,
            default_spatial_interp: "linear".into(),
            auto_key_default: false,
            loop_preview_default: true,
            default_loop_seconds: 5.0,
            auto_frame_curves: true,
            keyframe_size_px: 8,
            audio_driver_attack_ms: 25,
            audio_driver_release_ms: 140,
            seed_policy: "fixed_project".into(),
        }
    }
}

// =============================================================================
// 10. Effects, Dithering & Glitch Defaults
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectsPrefs {
    pub default_dither_algo: String,
    /// "linear" | "srgb" | "oklab"
    pub default_dither_colorspace: String,
    pub default_palette: String,
    pub dither_preserve_alpha: bool,
    /// "continuous" | "manual" | "preset_events"
    pub glitch_default_timing: String,
    /// "sequence" | "clip_local"
    pub glitch_default_clock: String,
    pub glitch_intensity_scale: f32,
    pub auto_expand_inspector: bool,
    /// "top" | "bottom"
    pub stack_insert_position: String,
    pub bypass_temporal_on_scrub: bool,
    pub flash_warn_threshold_hz: f32,
}

impl Default for EffectsPrefs {
    fn default() -> Self {
        Self {
            default_dither_algo: "floyd_steinberg".into(),
            default_dither_colorspace: "oklab".into(),
            default_palette: "bw_1bit".into(),
            dither_preserve_alpha: true,
            glitch_default_timing: "continuous".into(),
            glitch_default_clock: "sequence".into(),
            glitch_intensity_scale: 1.0,
            auto_expand_inspector: true,
            stack_insert_position: "bottom".into(),
            bypass_temporal_on_scrub: false,
            flash_warn_threshold_hz: 3.0,
        }
    }
}

// =============================================================================
// 11. Media, Proxies & Color Management
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaPrefs {
    pub auto_proxy_enabled: bool,
    /// Auto-generate proxies when height > threshold (720 | 1080 | 1440 | 2160)
    pub auto_proxy_threshold_h: u32,
    /// "540p" | "720p" | "1080p"
    pub proxy_resolution: String,
    /// "h264_fast" | "prores_proxy" | "mjpeg"
    pub proxy_codec: String,
    /// "prompt" | "auto_search" | "offline_slate"
    pub missing_media_policy: String,
    pub watch_external_files: bool,
    /// "srgb" | "linear_rec709" | "rec2020"
    pub working_color_space: String,
    pub monitor_lut_path: String,
    pub scope_brightness: f32,
    pub scope_skin_line: bool,
}

impl Default for MediaPrefs {
    fn default() -> Self {
        Self {
            auto_proxy_enabled: false,
            auto_proxy_threshold_h: 1080,
            proxy_resolution: "720p".into(),
            proxy_codec: "h264_fast".into(),
            missing_media_policy: "auto_search".into(),
            watch_external_files: true,
            working_color_space: "srgb".into(),
            monitor_lut_path: String::new(),
            scope_brightness: 1.0,
            scope_skin_line: true,
        }
    }
}

// =============================================================================
// 12. Saving, Autosave & Crash Recovery
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RecoveryPrefs {
    pub autosave_enabled: bool,
    pub interval_seconds: u32,
    pub idle_checkpoint_seconds: u32,
    pub retention_count: usize,
    pub max_quota_mb: u64,
    pub custom_recovery_dir: String,
    pub keep_bak_copy: bool,
    /// "relative" | "absolute"
    pub path_mode: String,
    pub autosave_before_export: bool,
}

impl Default for RecoveryPrefs {
    fn default() -> Self {
        Self {
            autosave_enabled: true,
            interval_seconds: 180,
            idle_checkpoint_seconds: 15,
            retention_count: 20,
            max_quota_mb: 1024,
            custom_recovery_dir: String::new(),
            keep_bak_copy: true,
            path_mode: "relative".into(),
            autosave_before_export: true,
        }
    }
}

// =============================================================================
// 13. Export & Render Queue Defaults
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportPrefs {
    pub default_video_profile: String,
    pub default_image_format: String,
    pub default_output_dir: String,
    /// "ask" | "unique" | "overwrite"
    pub overwrite_policy: String,
    /// "auto" | "cpu"
    pub hardware_encoder: String,
    pub default_crf: u32,
    pub default_image_quality: u32,
    pub png_compression: u32,
    pub precomp_batch_template: String,
    pub max_concurrent_jobs: u32,
    pub play_finish_chime: bool,
    pub desktop_notify: bool,
    pub auto_open_folder: bool,
    pub keep_completed_jobs: bool,
    /// "strict" | "quick" | "skip"
    pub verification_level: String,
}

impl Default for ExportPrefs {
    fn default() -> Self {
        Self {
            default_video_profile: "web_h264".into(),
            default_image_format: "png".into(),
            default_output_dir: String::new(),
            overwrite_policy: "ask".into(),
            hardware_encoder: "auto".into(),
            default_crf: 18,
            default_image_quality: 92,
            png_compression: 6,
            precomp_batch_template: "{precomp_name}".into(),
            max_concurrent_jobs: 1,
            play_finish_chime: true,
            desktop_notify: true,
            auto_open_folder: false,
            keep_completed_jobs: true,
            verification_level: "strict".into(),
        }
    }
}

// =============================================================================
// 14. Keyboard Shortcuts & Input Devices
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ShortcutPrefs {
    /// "default" | "kdenlive" | "after_effects" | "premiere" | "resolve"
    pub profile: String,
    pub custom_bindings: HashMap<String, String>,
    pub invert_scroll_v: bool,
    pub invert_scroll_h: bool,
    /// 0.25 .. 3.0 slider drag sensitivity
    pub slider_sensitivity: f32,
    /// 0.05 .. 0.50 Shift fine-drag multiplier
    pub fine_drag_multiplier: f32,
    /// "middle_or_space" | "middle_only" | "space_only"
    pub pan_button: String,
    /// "open_precomp_or_props" | "reveal_in_bin" | "open_source_monitor"
    pub double_click_clip_action: String,
}

impl Default for ShortcutPrefs {
    fn default() -> Self {
        Self {
            profile: "default".into(),
            custom_bindings: HashMap::new(),
            invert_scroll_v: false,
            invert_scroll_h: false,
            slider_sensitivity: 1.0,
            fine_drag_multiplier: 0.15,
            pan_button: "middle_or_space".into(),
            double_click_clip_action: "open_precomp_or_props".into(),
        }
    }
}

// =============================================================================
// 15. External Tools, Paths & Diagnostics
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolsPrefs {
    pub ffmpeg_path: String,
    pub ffprobe_path: String,
    pub luts_dir: String,
    pub presets_dir: String,
    pub fonts_dir: String,
    pub matrices_dir: String,
    /// "error" | "warn" | "info" | "debug"
    pub log_level: String,
}

impl Default for ToolsPrefs {
    fn default() -> Self {
        Self {
            ffmpeg_path: String::new(),
            ffprobe_path: String::new(),
            luts_dir: String::new(),
            presets_dir: String::new(),
            fonts_dir: String::new(),
            matrices_dir: String::new(),
            log_level: "warn".into(),
        }
    }
}

// =============================================================================
// Layout Geometry
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutPrefs {
    pub left_dock_w: u32,
    pub right_dock_w: u32,
    pub timeline_h_frac: f32,
    pub last_workspace: String,
    pub remember_window_geometry: bool,
    pub window_w: u32,
    pub window_h: u32,
    pub window_maximized: bool,
}

impl Default for LayoutPrefs {
    fn default() -> Self {
        Self {
            left_dock_w: 250,
            right_dock_w: 336,
            timeline_h_frac: 0.34,
            last_workspace: "image".into(),
            remember_window_geometry: true,
            window_w: 1440,
            window_h: 900,
            window_maximized: false,
        }
    }
}

// =============================================================================
// Top-Level AppPreferences
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppPreferences {
    pub schema_version: u32,
    pub audio: AudioPrefs,
    pub general: GeneralPrefs,
    pub appearance: AppearancePrefs,
    pub gpu: GpuPrefs,
    pub cache: CachePrefs,
    pub playback: PlaybackPrefs,
    pub editor: EditorPrefs,
    pub viewer: ViewerPrefs,
    pub animation: AnimationPrefs,
    pub effects: EffectsPrefs,
    pub media: MediaPrefs,
    pub recovery: RecoveryPrefs,
    pub export: ExportPrefs,
    pub shortcuts: ShortcutPrefs,
    pub tools: ToolsPrefs,
    pub layout: LayoutPrefs,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            schema_version: PREFERENCES_SCHEMA_VERSION,
            audio: AudioPrefs::default(),
            general: GeneralPrefs::default(),
            appearance: AppearancePrefs::default(),
            gpu: GpuPrefs::default(),
            cache: CachePrefs::default(),
            playback: PlaybackPrefs::default(),
            editor: EditorPrefs::default(),
            viewer: ViewerPrefs::default(),
            animation: AnimationPrefs::default(),
            effects: EffectsPrefs::default(),
            media: MediaPrefs::default(),
            recovery: RecoveryPrefs::default(),
            export: ExportPrefs::default(),
            shortcuts: ShortcutPrefs::default(),
            tools: ToolsPrefs::default(),
            layout: LayoutPrefs::default(),
        }
    }
}

/// Parse and normalize a positive rational frame rate string (e.g. `"30/1"`, `"24000/1001"`, `"60"`).
/// Rejects zero denominators, non-positive numerators, non-numeric input, and out-of-range rates (S04-015).
pub fn parse_and_validate_fps_rational(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("editor.default_fps_rational cannot be empty".into());
    }
    let (num, den): (u64, u64) = if let Some((a, b)) = s.split_once('/') {
        let n: i64 = a
            .trim()
            .parse()
            .map_err(|_| format!("Invalid FPS numerator in '{}'", s))?;
        let d: i64 = b
            .trim()
            .parse()
            .map_err(|_| format!("Invalid FPS denominator in '{}'", s))?;
        if n <= 0 || d <= 0 {
            return Err(format!(
                "Invalid FPS rational '{}': numerator and denominator must both be positive",
                s
            ));
        }
        (n as u64, d as u64)
    } else {
        let f: f64 = s
            .parse()
            .map_err(|_| format!("Invalid FPS value '{}': expected 'num/den' or positive number", s))?;
        if !f.is_finite() || f <= 0.0 {
            return Err(format!("Invalid FPS value '{}': must be positive and finite", s));
        }
        if (f - f.round()).abs() < 1e-6 {
            (f.round() as u64, 1)
        } else {
            ((f * 1000.0).round() as u64, 1000)
        }
    };
    let fps = (num as f64) / (den as f64);
    if !fps.is_finite() || !(1.0..=240.0).contains(&fps) {
        return Err(format!(
            "FPS '{}' ({:.3} fps) out of supported range [1.0, 240.0]",
            s, fps
        ));
    }
    Ok(format!("{num}/{den}"))
}

impl AppPreferences {
    /// Strictly validate fields that must be rejected on invalid input (S04-015 / PREF-02),
    /// then clamp numeric bounds cleanly.
    pub fn validate_and_normalize(&mut self) -> Result<Vec<String>, String> {
        self.editor.default_fps_rational =
            parse_and_validate_fps_rational(&self.editor.default_fps_rational)?;
        if !self.appearance.ui_scale.is_finite() {
            return Err("appearance.ui_scale must be finite".into());
        }
        if !self.editor.default_still_seconds.is_finite() {
            return Err("editor.default_still_seconds must be finite".into());
        }
        if !self.animation.default_loop_seconds.is_finite() {
            return Err("animation.default_loop_seconds must be finite".into());
        }
        if !self.layout.timeline_h_frac.is_finite() {
            return Err("layout.timeline_h_frac must be finite".into());
        }
        Ok(self.sanitize())
    }

    /// Clamp out-of-range fields cleanly without wiping valid preferences.
    pub fn sanitize(&mut self) -> Vec<String> {
        let mut warns = Vec::new();

        // 1. Audio
        if !matches!(
            self.audio.backend.as_str(),
            "auto" | "pipewire" | "pulseaudio" | "alsa" | "jack" | "wasapi" | "coreaudio" | "disabled"
        ) {
            self.audio.backend = "auto".into();
        }
        if self.audio.output_device.trim().is_empty() {
            self.audio.output_device = "default".into();
        }
        if self.audio.input_device.trim().is_empty() {
            self.audio.input_device = "default".into();
        }
        if !matches!(self.audio.sample_rate, 44_100 | 48_000 | 96_000) {
            self.audio.sample_rate = 48_000;
        }
        if !matches!(self.audio.buffer_size, 256 | 512 | 1024 | 2048 | 4096) {
            self.audio.buffer_size = 1024;
        }
        self.audio.av_sync_offset_ms = self.audio.av_sync_offset_ms.clamp(-500, 500);
        self.audio.master_volume_db = if self.audio.master_volume_db.is_finite() {
            self.audio.master_volume_db.clamp(-60.0, 6.0)
        } else {
            0.0
        };
        self.audio.dim_db = if self.audio.dim_db.is_finite() {
            self.audio.dim_db.clamp(-36.0, -6.0)
        } else {
            -18.0
        };
        if !matches!(
            self.audio.channel_mode.as_str(),
            "stereo" | "mono" | "swap_lr" | "left_only" | "right_only"
        ) {
            self.audio.channel_mode = "stereo".into();
        }
        if !matches!(self.audio.scrub_mode.as_str(), "on" | "off" | "shift_only") {
            self.audio.scrub_mode = "on".into();
        }
        self.audio.scrub_ms = self.audio.scrub_ms.clamp(20, 120);
        if !matches!(self.audio.meter_scale.as_str(), "dbfs" | "lufs") {
            self.audio.meter_scale = "dbfs".into();
        }
        self.audio.meter_peak_hold_sec = if self.audio.meter_peak_hold_sec.is_finite() {
            self.audio.meter_peak_hold_sec.clamp(0.0, 10.0)
        } else {
            1.5
        };
        self.audio.clip_warn_db = if self.audio.clip_warn_db.is_finite() {
            self.audio.clip_warn_db.clamp(-6.0, 0.0)
        } else {
            -0.5
        };
        self.audio.cache_max_mb = self.audio.cache_max_mb.clamp(32, 2048);

        // 2. General
        if !matches!(
            self.general.update_channel.as_str(),
            "stable" | "prerelease"
        ) {
            self.general.update_channel = "stable".into();
        }
        if self.general.update_repo.trim().is_empty() || !self.general.update_repo.contains('/') {
            self.general.update_repo = crate::updater::DEFAULT_UPDATE_REPO.into();
        }
        if !matches!(
            self.general.startup.as_str(),
            "welcome" | "last_project" | "blank_image" | "blank_video"
        ) {
            warns.push(format!("Invalid startup '{}', reset to welcome", self.general.startup));
            self.general.startup = "welcome".into();
        }
        self.general.recent_limit = self.general.recent_limit.clamp(1, 50);
        self.general.tooltip_delay = if self.general.tooltip_delay.is_finite() {
            self.general.tooltip_delay.clamp(0.0, 2.0)
        } else {
            0.45
        };
        self.general.toast_duration_sec = if self.general.toast_duration_sec.is_finite() {
            self.general.toast_duration_sec.clamp(1.0, 10.0)
        } else {
            3.0
        };
        self.general.undo_max_steps = self.general.undo_max_steps.clamp(10, 500);
        self.general.undo_max_mb = self.general.undo_max_mb.clamp(64, 4096);
        self.general.slider_coalesce_ms = self.general.slider_coalesce_ms.clamp(50, 1500);

        // 3. Appearance
        if !matches!(self.appearance.theme.as_str(), "dark" | "terminal" | "light") {
            warns.push(format!("Invalid theme '{}', reset to dark", self.appearance.theme));
            self.appearance.theme = "dark".into();
        }
        if !matches!(
            self.appearance.accent_preset.as_str(),
            "theme" | "emerald" | "cyan" | "amber" | "violet" | "rose" | "cobalt"
        ) {
            self.appearance.accent_preset = "theme".into();
        }
        self.appearance.timeline_brightness = if self.appearance.timeline_brightness.is_finite() {
            self.appearance.timeline_brightness.clamp(0.6, 1.4)
        } else {
            1.0
        };
        self.appearance.ui_scale = if self.appearance.ui_scale.is_finite() {
            self.appearance.ui_scale.clamp(0.75, 2.0)
        } else {
            1.0
        };
        self.appearance.font_scale = if self.appearance.font_scale.is_finite() {
            self.appearance.font_scale.clamp(0.85, 1.35)
        } else {
            1.0
        };
        if !matches!(self.appearance.vsync_mode.as_str(), "on" | "adaptive" | "off") {
            self.appearance.vsync_mode = "on".into();
        }
        if !matches!(self.appearance.ui_fps_cap, 0 | 30 | 60 | 120) {
            self.appearance.ui_fps_cap = 0;
        }

        // 4. GPU (sync with legacy playback mirrors cleanly)
        if !matches!(self.gpu.render_backend.as_str(), "auto" | "gpu" | "software") {
            self.gpu.render_backend = "auto".into();
        }
        if !matches!(self.playback.render_backend.as_str(), "auto" | "gpu" | "software") {
            self.playback.render_backend = "auto".into();
        }
        // If legacy playback field was changed by older UI/test while gpu stayed default, honor it
        if self.gpu.render_backend == "auto" && self.playback.render_backend != "auto" {
            self.gpu.render_backend = self.playback.render_backend.clone();
        } else {
            self.playback.render_backend = self.gpu.render_backend.clone();
        }
        if self.gpu.gpu_adapter.trim().is_empty() {
            self.gpu.gpu_adapter = "auto".into();
        }
        if self.playback.gpu_adapter.trim().is_empty() {
            self.playback.gpu_adapter = "auto".into();
        }
        if self.gpu.gpu_adapter == "auto" && self.playback.gpu_adapter != "auto" {
            self.gpu.gpu_adapter = self.playback.gpu_adapter.clone();
        } else {
            self.playback.gpu_adapter = self.gpu.gpu_adapter.clone();
        }
        if !matches!(self.gpu.hw_decode.as_str(), "auto" | "hw" | "cpu") {
            self.gpu.hw_decode = "auto".into();
        }
        self.gpu.vram_budget_mb = self.gpu.vram_budget_mb.clamp(256, 8192);
        if !matches!(self.gpu.compute_precision.as_str(), "8bit" | "16f" | "32f") {
            self.gpu.compute_precision = "8bit".into();
        }
        if !matches!(self.gpu.fallback_warn.as_str(), "toast" | "silent") {
            self.gpu.fallback_warn = "toast".into();
        }
        self.gpu.thread_limit = self.gpu.thread_limit.min(64);
        if self.gpu.thread_limit == 0 && self.playback.thread_limit > 0 {
            self.gpu.thread_limit = self.playback.thread_limit.min(64);
        } else {
            self.playback.thread_limit = self.gpu.thread_limit;
        }
        if !matches!(self.gpu.render_priority.as_str(), "normal" | "low") {
            self.gpu.render_priority = "normal".into();
        }

        // 5. Cache
        self.cache.ram_cache_mb = self.cache.ram_cache_mb.clamp(64, 4096);
        self.cache.os_ram_reserve_mb = self.cache.os_ram_reserve_mb.clamp(512, 8192);
        self.cache.bg_cache_idle_ms = self.cache.bg_cache_idle_ms.clamp(100, 2000);
        self.cache.temporal_preroll_ms = self.cache.temporal_preroll_ms.clamp(50, 2000);
        self.cache.disk_cache_max_gb = self.cache.disk_cache_max_gb.clamp(1, 200);

        // 6. Playback
        if !matches!(self.playback.preview_quality.as_str(), "auto" | "full" | "half" | "quarter") {
            self.playback.preview_quality = "auto".into();
        }
        self.playback.drag_proxy_max_w = self.playback.drag_proxy_max_w.clamp(480, 1920);
        if !matches!(self.playback.frame_drop_policy.as_str(), "realtime_drop" | "every_frame") {
            self.playback.frame_drop_policy = "realtime_drop".into();
        }
        if !matches!(self.playback.loop_mode.as_str(), "work_area" | "sequence" | "stop_at_end") {
            self.playback.loop_mode = "work_area".into();
        }
        if !matches!(self.playback.precomp_playback_mode.as_str(), "isolated" | "main_context") {
            self.playback.precomp_playback_mode = "isolated".into();
        }
        if !matches!(self.playback.shuttle_curve.as_str(), "standard" | "fine") {
            self.playback.shuttle_curve = "standard".into();
        }
        self.playback.big_jump_frames = self.playback.big_jump_frames.clamp(2, 60);
        if !matches!(self.playback.motion_blur_preview.as_str(), "on" | "off_during_scrub" | "off") {
            self.playback.motion_blur_preview = "on".into();
        }
        if !matches!(self.playback.motion_blur_samples, 3 | 5 | 9) {
            self.playback.motion_blur_samples = 5;
        }

        // 7. Editor
        self.editor.default_canvas_w = self.editor.default_canvas_w.clamp(64, 7680);
        self.editor.default_canvas_h = self.editor.default_canvas_h.clamp(64, 4320);
        self.editor.default_still_seconds = if self.editor.default_still_seconds.is_finite() {
            self.editor.default_still_seconds.clamp(0.1, 3600.0)
        } else {
            5.0
        };
        if let Ok(norm) = parse_and_validate_fps_rational(&self.editor.default_fps_rational) {
            self.editor.default_fps_rational = norm;
        } else {
            warns.push(format!(
                "Invalid default_fps_rational '{}', reset to 30/1",
                self.editor.default_fps_rational
            ));
            self.editor.default_fps_rational = "30/1".into();
        }
        if !matches!(self.editor.default_sampling.as_str(), "nearest" | "bilinear" | "bicubic") {
            self.editor.default_sampling = "bilinear".into();
        }
        self.editor.snap_tolerance_px = self.editor.snap_tolerance_px.clamp(0, 40);
        if !matches!(self.editor.timecode_format.as_str(), "smpte" | "drop_frame" | "frames" | "seconds") {
            self.editor.timecode_format = "smpte".into();
        }
        if !matches!(self.editor.waveform_style.as_str(), "symmetric" | "rectified") {
            self.editor.waveform_style = "symmetric".into();
        }
        self.editor.default_transition_frames = self.editor.default_transition_frames.clamp(2, 120);
        self.editor.default_audio_fade_frames = self.editor.default_audio_fade_frames.clamp(0, 120);
        if !matches!(self.editor.track_height_preset.as_str(), "compact" | "medium" | "tall") {
            self.editor.track_height_preset = "medium".into();
        }
        if !matches!(self.editor.image_drop_fit.as_str(), "fit" | "fill" | "native" | "stretch") {
            self.editor.image_drop_fit = "fit".into();
        }
        if !matches!(self.editor.auto_scroll_playhead.as_str(), "off" | "page" | "smooth") {
            self.editor.auto_scroll_playhead = "page".into();
        }
        if !matches!(self.editor.timeline_wheel_mode.as_str(), "scroll_ctrl_zoom" | "zoom_shift_scroll") {
            self.editor.timeline_wheel_mode = "scroll_ctrl_zoom".into();
        }

        // 8. Viewer
        if !matches!(self.viewer.checker_size.as_str(), "small" | "medium" | "large") {
            self.viewer.checker_size = "medium".into();
        }
        if !matches!(self.viewer.checker_style.as_str(), "dark" | "light" | "black") {
            self.viewer.checker_style = "dark".into();
        }
        if !matches!(self.viewer.aspect_guide.as_str(), "none" | "2.39:1" | "16:9" | "9:16" | "4:5" | "1:1") {
            self.viewer.aspect_guide = "none".into();
        }
        self.viewer.gizmo_handle_px = self.viewer.gizmo_handle_px.clamp(5, 16);
        self.viewer.rotation_snap_deg = self.viewer.rotation_snap_deg.clamp(1, 90);
        self.viewer.pixel_grid_zoom_pct = self.viewer.pixel_grid_zoom_pct.clamp(0, 3200);

        // 9. Animation
        self.animation.default_loop_seconds = if self.animation.default_loop_seconds.is_finite() {
            self.animation.default_loop_seconds.clamp(0.25, 300.0)
        } else {
            5.0
        };
        self.animation.easy_ease_influence = self.animation.easy_ease_influence.clamp(10, 90);
        if !matches!(self.animation.default_spatial_interp.as_str(), "linear" | "auto_bezier") {
            self.animation.default_spatial_interp = "linear".into();
        }
        self.animation.keyframe_size_px = self.animation.keyframe_size_px.clamp(5, 14);
        self.animation.audio_driver_attack_ms = self.animation.audio_driver_attack_ms.clamp(1, 500);
        self.animation.audio_driver_release_ms = self.animation.audio_driver_release_ms.clamp(10, 2000);
        if !matches!(self.animation.seed_policy.as_str(), "fixed_project" | "randomize_clip") {
            self.animation.seed_policy = "fixed_project".into();
        }

        // 10. Effects
        if !matches!(self.effects.default_dither_colorspace.as_str(), "linear" | "srgb" | "oklab") {
            self.effects.default_dither_colorspace = "oklab".into();
        }
        if !matches!(self.effects.glitch_default_timing.as_str(), "continuous" | "manual" | "preset_events") {
            self.effects.glitch_default_timing = "continuous".into();
        }
        if !matches!(self.effects.glitch_default_clock.as_str(), "sequence" | "clip_local") {
            self.effects.glitch_default_clock = "sequence".into();
        }
        self.effects.glitch_intensity_scale = if self.effects.glitch_intensity_scale.is_finite() {
            self.effects.glitch_intensity_scale.clamp(0.1, 2.0)
        } else {
            1.0
        };
        if !matches!(self.effects.stack_insert_position.as_str(), "top" | "bottom") {
            self.effects.stack_insert_position = "bottom".into();
        }
        self.effects.flash_warn_threshold_hz = if self.effects.flash_warn_threshold_hz.is_finite() {
            self.effects.flash_warn_threshold_hz.clamp(1.0, 10.0)
        } else {
            3.0
        };

        // 11. Media
        if !matches!(self.media.auto_proxy_threshold_h, 720 | 1080 | 1440 | 2160) {
            self.media.auto_proxy_threshold_h = 1080;
        }
        if !matches!(self.media.proxy_resolution.as_str(), "540p" | "720p" | "1080p") {
            self.media.proxy_resolution = "720p".into();
        }
        if !matches!(self.media.proxy_codec.as_str(), "h264_fast" | "prores_proxy" | "mjpeg") {
            self.media.proxy_codec = "h264_fast".into();
        }
        if !matches!(self.media.missing_media_policy.as_str(), "prompt" | "auto_search" | "offline_slate") {
            self.media.missing_media_policy = "auto_search".into();
        }
        if !matches!(self.media.working_color_space.as_str(), "srgb" | "linear_rec709" | "rec2020") {
            self.media.working_color_space = "srgb".into();
        }
        self.media.scope_brightness = if self.media.scope_brightness.is_finite() {
            self.media.scope_brightness.clamp(0.25, 2.5)
        } else {
            1.0
        };

        // 12. Recovery
        self.recovery.interval_seconds = self.recovery.interval_seconds.clamp(15, 3600);
        self.recovery.idle_checkpoint_seconds = self.recovery.idle_checkpoint_seconds.clamp(2, 600);
        self.recovery.retention_count = self.recovery.retention_count.clamp(1, 100);
        self.recovery.max_quota_mb = self.recovery.max_quota_mb.clamp(32, 32768);
        if !matches!(self.recovery.path_mode.as_str(), "relative" | "absolute") {
            self.recovery.path_mode = "relative".into();
        }

        // 13. Export
        if !matches!(self.export.hardware_encoder.as_str(), "auto" | "cpu") {
            self.export.hardware_encoder = "auto".into();
        }
        if !matches!(self.export.overwrite_policy.as_str(), "ask" | "unique" | "overwrite") {
            self.export.overwrite_policy = "ask".into();
        }
        self.export.default_crf = self.export.default_crf.clamp(8, 34);
        self.export.default_image_quality = self.export.default_image_quality.clamp(40, 100);
        self.export.png_compression = self.export.png_compression.clamp(0, 9);
        self.export.max_concurrent_jobs = self.export.max_concurrent_jobs.clamp(1, 4);
        if !matches!(self.export.verification_level.as_str(), "strict" | "quick" | "skip") {
            self.export.verification_level = "strict".into();
        }

        // 14. Shortcuts & Input
        if !matches!(
            self.shortcuts.profile.as_str(),
            "default" | "kdenlive" | "after_effects" | "premiere" | "resolve"
        ) {
            self.shortcuts.profile = "default".into();
        }
        self.shortcuts.slider_sensitivity = if self.shortcuts.slider_sensitivity.is_finite() {
            self.shortcuts.slider_sensitivity.clamp(0.25, 3.0)
        } else {
            1.0
        };
        self.shortcuts.fine_drag_multiplier = if self.shortcuts.fine_drag_multiplier.is_finite() {
            self.shortcuts.fine_drag_multiplier.clamp(0.05, 0.50)
        } else {
            0.15
        };
        if !matches!(self.shortcuts.pan_button.as_str(), "middle_or_space" | "middle_only" | "space_only") {
            self.shortcuts.pan_button = "middle_or_space".into();
        }
        if !matches!(
            self.shortcuts.double_click_clip_action.as_str(),
            "open_precomp_or_props" | "reveal_in_bin" | "open_source_monitor"
        ) {
            self.shortcuts.double_click_clip_action = "open_precomp_or_props".into();
        }

        // 15. Tools
        if !matches!(self.tools.log_level.as_str(), "error" | "warn" | "info" | "debug") {
            self.tools.log_level = "warn".into();
        }

        // Layout
        self.layout.left_dock_w = self.layout.left_dock_w.clamp(180, 480);
        self.layout.right_dock_w = self.layout.right_dock_w.clamp(240, 560);
        self.layout.timeline_h_frac = if self.layout.timeline_h_frac.is_finite() {
            self.layout.timeline_h_frac.clamp(0.20, 0.70)
        } else {
            0.34
        };
        self.layout.window_w = self.layout.window_w.clamp(1040, 7680);
        self.layout.window_h = self.layout.window_h.clamp(660, 4320);
        if self.layout.last_workspace == "motion" {
            self.layout.last_workspace = "video".into();
        }

        self.schema_version = PREFERENCES_SCHEMA_VERSION;
        warns
    }

    pub fn reset_category(&mut self, cat: &str) {
        match cat {
            "audio" => self.audio = AudioPrefs::default(),
            "general" => self.general = GeneralPrefs::default(),
            "appearance" => self.appearance = AppearancePrefs::default(),
            "gpu" => {
                self.gpu = GpuPrefs::default();
                self.playback.render_backend = self.gpu.render_backend.clone();
                self.playback.gpu_adapter = self.gpu.gpu_adapter.clone();
                self.playback.thread_limit = self.gpu.thread_limit;
            }
            "cache" | "memory" => self.cache = CachePrefs::default(),
            "playback" | "performance" => {
                let keep_be = self.gpu.render_backend.clone();
                let keep_ad = self.gpu.gpu_adapter.clone();
                let keep_th = self.gpu.thread_limit;
                self.playback = PlaybackPrefs::default();
                self.playback.render_backend = keep_be;
                self.playback.gpu_adapter = keep_ad;
                self.playback.thread_limit = keep_th;
            }
            "editor" | "image" | "video" | "timeline" => self.editor = EditorPrefs::default(),
            "viewer" | "guides" => self.viewer = ViewerPrefs::default(),
            "animation" => self.animation = AnimationPrefs::default(),
            "effects" | "dither" | "glitch" => self.effects = EffectsPrefs::default(),
            "media" | "color" => self.media = MediaPrefs::default(),
            "recovery" | "saving" => self.recovery = RecoveryPrefs::default(),
            "export" => self.export = ExportPrefs::default(),
            "shortcuts" | "keyboard" => self.shortcuts = ShortcutPrefs::default(),
            "tools" | "diagnostics" => self.tools = ToolsPrefs::default(),
            "layout" | "workspaces" => self.layout = LayoutPrefs::default(),
            "all" => *self = Self::default(),
            _ => {}
        }
    }
}

pub fn preferences_path_in(config_dir: &Path) -> PathBuf {
    config_dir.join("preferences.json")
}

pub fn load_preferences_from(config_dir: &Path) -> (AppPreferences, Vec<String>) {
    let path = preferences_path_in(config_dir);
    let mut warns = Vec::new();
    let raw = match std::fs::read_to_string(&path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (AppPreferences::default(), warns),
        Err(e) => {
            warns.push(format!("Could not read preferences file ({e}); loaded defaults safely"));
            return (AppPreferences::default(), warns);
        }
    };
    match serde_json::from_str::<AppPreferences>(&raw) {
        Ok(mut p) => {
            warns.extend(p.sanitize());
            (p, warns)
        }
        Err(err) => {
            warns.push(format!("Preferences file corrupt ({err}); loaded defaults safely"));
            (AppPreferences::default(), warns)
        }
    }
}

pub fn save_preferences_atomic(config_dir: &Path, prefs: &AppPreferences) -> Result<PathBuf, String> {
    std::fs::create_dir_all(config_dir).map_err(|e| format!("create config dir: {e}"))?;
    let mut clean = prefs.clone();
    let _ = clean.sanitize();
    let dest = preferences_path_in(config_dir);
    let bytes = serde_json::to_vec_pretty(&clean).map_err(|e| format!("serialize prefs: {e}"))?;
    crate::project_io::atomic_write_verified(&dest, &bytes)?;
    Ok(dest)
}
