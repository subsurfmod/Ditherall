//! Application Preferences Subsystem (Studio Redesign Part I §10, ST-10).
//! Strictly separated from `.dith` project settings so changing user/device defaults
//! never mutates an open project's frame rate, color space, or pixels.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const PREFERENCES_SCHEMA_VERSION: u32 = 1;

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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralPrefs {
    /// "welcome" | "last_project" | "blank_image"
    pub startup: String,
    pub recent_limit: usize,
    pub confirm_on_quit: bool,
    pub show_tips: bool,
    pub default_project_dir: String,
}

impl Default for GeneralPrefs {
    fn default() -> Self {
        Self {
            startup: "welcome".into(),
            recent_limit: 15,
            confirm_on_quit: true,
            show_tips: true,
            default_project_dir: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearancePrefs {
    /// "dark" | "terminal" | "light"
    pub theme: String,
    /// 0.75 .. 2.0 (1.0 default)
    pub ui_scale: f32,
    pub compact_spacing: bool,
    pub high_contrast: bool,
    pub reduce_motion: bool,
}

impl Default for AppearancePrefs {
    fn default() -> Self {
        Self {
            theme: "dark".into(),
            ui_scale: 1.0,
            compact_spacing: false,
            high_contrast: false,
            reduce_motion: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorPrefs {
    pub default_canvas_w: u32,
    pub default_canvas_h: u32,
    pub default_still_seconds: f64,
    pub default_fps_rational: String,
    pub link_audio_on_import: bool,
    pub snap_tolerance_px: u32,
    pub show_waveforms: bool,
    /// "nearest" | "bilinear" | "bicubic"
    pub default_sampling: String,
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
            show_waveforms: true,
            default_sampling: "bilinear".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AnimationPrefs {
    /// "Linear" | "EaseIn" | "EaseOut" | "EaseInOut" | "Step"
    pub default_easing: String,
    pub auto_key_default: bool,
    pub loop_preview_default: bool,
    pub default_loop_seconds: f64,
}

impl Default for AnimationPrefs {
    fn default() -> Self {
        Self {
            default_easing: "EaseInOut".into(),
            auto_key_default: false,
            loop_preview_default: true,
            default_loop_seconds: 5.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaybackPrefs {
    /// "full" | "half" | "quarter" | "auto"
    pub preview_quality: String,
    pub show_perf_hud: bool,
    pub thread_limit: usize,
    /// "auto" | "gpu" | "software"
    pub render_backend: String,
    /// "auto" or exact GPU adapter name (e.g. "NVIDIA GeForce RTX 3050 Laptop GPU")
    pub gpu_adapter: String,
}

impl Default for PlaybackPrefs {
    fn default() -> Self {
        Self {
            preview_quality: "auto".into(),
            show_perf_hud: false,
            thread_limit: 0,
            render_backend: "auto".into(),
            gpu_adapter: "auto".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RecoveryPrefs {
    pub autosave_enabled: bool,
    pub interval_seconds: u32,
    pub idle_checkpoint_seconds: u32,
    pub retention_count: usize,
    pub max_quota_mb: u64,
    pub custom_recovery_dir: String,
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
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportPrefs {
    pub default_video_profile: String,
    pub default_image_format: String,
    pub default_output_dir: String,
    pub overwrite_policy: String, // "ask" | "unique" | "overwrite"
    pub hardware_encoder: String, // "auto" | "cpu"
}

impl Default for ExportPrefs {
    fn default() -> Self {
        Self {
            default_video_profile: "web_h264".into(),
            default_image_format: "png".into(),
            default_output_dir: String::new(),
            overwrite_policy: "ask".into(),
            hardware_encoder: "auto".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ShortcutPrefs {
    /// "default" | "kdenlive" | "after_effects"
    pub profile: String,
    pub custom_bindings: std::collections::HashMap<String, String>,
}

impl Default for ShortcutPrefs {
    fn default() -> Self {
        Self {
            profile: "default".into(),
            custom_bindings: std::collections::HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutPrefs {
    pub left_dock_w: u32,
    pub right_dock_w: u32,
    pub timeline_h_frac: f32,
    pub last_workspace: String,
}

impl Default for LayoutPrefs {
    fn default() -> Self {
        Self {
            left_dock_w: 250,
            right_dock_w: 336,
            timeline_h_frac: 0.34,
            last_workspace: "image".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppPreferences {
    pub schema_version: u32,
    pub general: GeneralPrefs,
    pub appearance: AppearancePrefs,
    pub editor: EditorPrefs,
    pub animation: AnimationPrefs,
    pub playback: PlaybackPrefs,
    pub recovery: RecoveryPrefs,
    pub export: ExportPrefs,
    pub shortcuts: ShortcutPrefs,
    pub layout: LayoutPrefs,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            schema_version: PREFERENCES_SCHEMA_VERSION,
            general: GeneralPrefs::default(),
            appearance: AppearancePrefs::default(),
            editor: EditorPrefs::default(),
            animation: AnimationPrefs::default(),
            playback: PlaybackPrefs::default(),
            recovery: RecoveryPrefs::default(),
            export: ExportPrefs::default(),
            shortcuts: ShortcutPrefs::default(),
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
    // Preserve canonical broadcast rationals without reducing 24000/1001 or 30000/1001 awkwardly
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
        if !matches!(self.general.startup.as_str(), "welcome" | "last_project" | "blank_image") {
            warns.push(format!("Invalid startup '{}', reset to welcome", self.general.startup));
            self.general.startup = "welcome".into();
        }
        self.general.recent_limit = self.general.recent_limit.clamp(1, 50);
        if !matches!(self.appearance.theme.as_str(), "dark" | "terminal" | "light") {
            warns.push(format!("Invalid theme '{}', reset to dark", self.appearance.theme));
            self.appearance.theme = "dark".into();
        }
        self.appearance.ui_scale = if self.appearance.ui_scale.is_finite() {
            self.appearance.ui_scale.clamp(0.75, 2.0)
        } else {
            1.0
        };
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
        self.animation.default_loop_seconds = if self.animation.default_loop_seconds.is_finite() {
            self.animation.default_loop_seconds.clamp(0.25, 300.0)
        } else {
            4.0
        };
        if !matches!(self.playback.render_backend.as_str(), "auto" | "gpu" | "software") {
            self.playback.render_backend = "auto".into();
        }
        if self.playback.gpu_adapter.trim().is_empty() {
            self.playback.gpu_adapter = "auto".into();
        }
        if !matches!(self.export.hardware_encoder.as_str(), "auto" | "cpu") {
            self.export.hardware_encoder = "auto".into();
        }
        self.recovery.interval_seconds = self.recovery.interval_seconds.clamp(15, 3600);
        self.recovery.idle_checkpoint_seconds = self.recovery.idle_checkpoint_seconds.clamp(2, 600);
        self.recovery.retention_count = self.recovery.retention_count.clamp(1, 100);
        self.recovery.max_quota_mb = self.recovery.max_quota_mb.clamp(32, 32768);
        if !matches!(self.shortcuts.profile.as_str(), "default" | "kdenlive" | "after_effects") {
            self.shortcuts.profile = "default".into();
        }
        self.layout.left_dock_w = self.layout.left_dock_w.clamp(180, 480);
        self.layout.right_dock_w = self.layout.right_dock_w.clamp(240, 560);
        self.layout.timeline_h_frac = if self.layout.timeline_h_frac.is_finite() {
            self.layout.timeline_h_frac.clamp(0.20, 0.70)
        } else {
            0.34
        };
        if self.layout.last_workspace == "motion" {
            self.layout.last_workspace = "video".into();
        }
        self.schema_version = PREFERENCES_SCHEMA_VERSION;
        warns
    }

    pub fn reset_category(&mut self, cat: &str) {
        match cat {
            "general" => self.general = GeneralPrefs::default(),
            "appearance" => self.appearance = AppearancePrefs::default(),
            "editor" | "image" | "video" => self.editor = EditorPrefs::default(),
            "animation" => self.animation = AnimationPrefs::default(),
            "playback" | "performance" => self.playback = PlaybackPrefs::default(),
            "recovery" | "saving" => self.recovery = RecoveryPrefs::default(),
            "export" => self.export = ExportPrefs::default(),
            "shortcuts" | "keyboard" => self.shortcuts = ShortcutPrefs::default(),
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
