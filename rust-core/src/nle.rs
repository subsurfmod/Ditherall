//! Multi-Track Non-Linear Video Editor (NLE) & Layered Effects Stack
//! Modeled after Shotcut's `MultitrackModel`, `AttachedFiltersModel`, and `KeyframesModel`.
//! Supports multi-layer video/image compositing, clip splitting/trimming/cuts/speed/crop,
//! 14 reorderable blendable Effect Layers with per-layer keyframe tracks, and
//! full multi-threaded Rayon frame rendering for live Love2D preview & NVENC export.

use crate::adjust::{downsample_box, is_adjust_identity, preprocess_image_only, separable_box_blur, upscale_nearest};
use crate::color::luma_rec709;
use crate::config::{AdjustSettings, EffectsSettings, RenderConfig};
use crate::dither::apply_dithering;
use crate::effects::apply_post_effects;
use crate::keyframes::{apply_crop, evaluate_config_at_frame, Easing, Keyframe, KeyframeTrack, VideoEditSettings};
use crate::krita::{krita_noise_2d, CustomThresholdPattern};
use crate::palette::CompiledPalette;
use crate::video::{decode_video_frame, probe_video, PreviewStream, VideoInfo};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlendMode {
    Normal,
    Screen,
    Add,
    Multiply,
    Overlay,
    Difference,
}

impl Default for BlendMode {
    fn default() -> Self {
        BlendMode::Normal
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffectKind {
    Dither,
    ColorGrade,
    Pixelate,
    CrtScanlines,
    ChromaticAberration,
    GlitchSlice,
    VhsWarp,
    SobelEdge,
    Blur,
    Sharpen,
    Vignette,
    FilmGrain,
    DuotoneMap,
    Transform,
    Bloom,
    ModulationWave,
    RuttEtra,
    ChromaDelay,
    FmAmWave,
    Engraving,
    VoronoiStipple,
    PixelSort,
    JpegDct,
    BitPlaneXor,
    ReactionDiffusion,
    Datamosh,
    SlitScan,
}

impl EffectKind {
    pub fn label(&self) -> &'static str {
        use EffectKind::*;
        match self {
            Dither => "Dither Engine",
            ColorGrade => "Color Grade",
            Pixelate => "Pixelate",
            CrtScanlines => "CRT & Scanlines",
            ChromaticAberration => "Chromatic Shift",
            GlitchSlice => "Glitch Slice",
            VhsWarp => "VHS Analog Warp",
            SobelEdge => "Sobel Ink Edge",
            Blur => "Blur",
            Sharpen => "Sharpen",
            Vignette => "Vignette",
            FilmGrain => "Film Grain",
            DuotoneMap => "Duotone Remap",
            Transform => "Transform & Crop",
            Bloom => "Bloom Glow",
            ModulationWave => "Modulation Wave",
            RuttEtra => "Rutt/Etra 3D",
            ChromaDelay => "Chroma Delay",
            FmAmWave => "FM / AM Wave",
            Engraving => "Line Engraving",
            VoronoiStipple => "Voronoi Stipple",
            PixelSort => "Pixel Sorting",
            JpegDct => "JPEG / DCT 8x8",
            BitPlaneXor => "Bit-Plane XOR",
            ReactionDiffusion => "Turing Diffusion",
            Datamosh => "Datamosh Smear",
            SlitScan => "Slit-Scan Time",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectLayer {
    pub id: u64,
    pub name: String,
    pub kind: EffectKind,
    pub enabled: bool,
    pub opacity: f32,
    pub blend_mode: BlendMode,
    /// Frame range on video timeline (0..0 means always active on all frames / image mode)
    pub start_frame: u32,
    pub end_frame: u32,
    /// Numeric layer parameters (all keyframeable!)
    pub params: HashMap<String, f32>,
    /// Per-layer keyframe tracks (keyed by param name, plus "opacity")
    pub keyframes: Vec<KeyframeTrack>,
    /// Optional 2-color endpoints for DuotoneMap
    pub color_a: [u8; 3],
    pub color_b: [u8; 3],
    /// Independent dither/palette/adjust config owned by this Dither layer (decoupled from Image mode)
    pub dither_config: Option<RenderConfig>,
}

impl Default for EffectLayer {
    fn default() -> Self {
        Self::new(1, EffectKind::Dither)
    }
}

impl EffectLayer {
    pub fn new(id: u64, kind: EffectKind) -> Self {
        let mut params = HashMap::new();
        match kind {
            EffectKind::Dither => {
                // Uses active RenderConfig dither + palette, plus optional layer-level strength override
                params.insert("spread_mul".into(), 1.0);
                params.insert("bias_add".into(), 0.0);
            }
            EffectKind::ColorGrade => {
                params.insert("exposure".into(), 0.0);
                params.insert("brightness".into(), 0.0);
                params.insert("contrast".into(), 0.15);
                params.insert("gamma".into(), 1.0);
                params.insert("saturation".into(), 0.0);
                params.insert("hue_shift".into(), 0.0);
                params.insert("temperature".into(), 0.0);
            }
            EffectKind::Pixelate => {
                params.insert("scale".into(), 4.0);
            }
            EffectKind::CrtScanlines => {
                params.insert("scanlines".into(), 0.45);
                params.insert("pitch".into(), 3.0);
                params.insert("curvature".into(), 0.12);
                params.insert("bloom".into(), 0.35);
            }
            EffectKind::ChromaticAberration => {
                params.insert("amount".into(), 4.0);
            }
            EffectKind::GlitchSlice => {
                params.insert("intensity".into(), 0.45);
                params.insert("slices".into(), 18.0);
                params.insert("rgb_split".into(), 6.0);
            }
            EffectKind::VhsWarp => {
                params.insert("wave_amp".into(), 6.0);
                params.insert("wave_freq".into(), 0.04);
                params.insert("tracking".into(), 0.35);
                params.insert("chroma_bleed".into(), 4.0);
            }
            EffectKind::SobelEdge => {
                params.insert("strength".into(), 0.65);
            }
            EffectKind::Blur => {
                params.insert("radius".into(), 2.0);
            }
            EffectKind::Sharpen => {
                params.insert("amount".into(), 0.8);
            }
            EffectKind::Vignette => {
                params.insert("strength".into(), 0.45);
            }
            EffectKind::FilmGrain => {
                params.insert("amount".into(), 0.18);
            }
            EffectKind::DuotoneMap => {
                params.insert("contrast".into(), 0.20);
            }
            EffectKind::Transform => {
                params.insert("scale".into(), 1.0);
                params.insert("pan_x".into(), 0.0);
                params.insert("pan_y".into(), 0.0);
                params.insert("crop_l".into(), 0.0);
                params.insert("crop_r".into(), 0.0);
                params.insert("crop_t".into(), 0.0);
                params.insert("crop_b".into(), 0.0);
            }
            EffectKind::Bloom => {
                params.insert("threshold".into(), 0.55);
                params.insert("intensity".into(), 0.85);
                params.insert("radius".into(), 5.0);
            }
            EffectKind::ModulationWave => {
                params.insert("frequency".into(), 0.45);
                params.insert("amplitude".into(), 9.0);
                params.insert("threshold".into(), 0.50);
                params.insert("warp".into(), 0.0);
            }
            EffectKind::RuttEtra => {
                params.insert("line_spacing".into(), 5.0);
                params.insert("elevation".into(), 0.95);
                params.insert("thickness".into(), 1.5);
                params.insert("glow".into(), 0.65);
            }
            EffectKind::ChromaDelay => {
                params.insert("shift".into(), 8.0);
                params.insert("blur".into(), 8.0);
                params.insert("chroma_gain".into(), 1.25);
            }
            EffectKind::FmAmWave => {
                params.insert("frequency".into(), 0.35);
                params.insert("phase_mod".into(), 2.8);
                params.insert("pwm_mix".into(), 0.65);
                params.insert("vertical".into(), 1.0);
            }
            EffectKind::Engraving => {
                params.insert("line_count".into(), 96.0);
                params.insert("angle".into(), 0.0);
                params.insert("concentric".into(), 0.0);
            }
            EffectKind::VoronoiStipple => {
                params.insert("cell_size".into(), 8.0);
                params.insert("stipple".into(), 1.0);
            }
            EffectKind::PixelSort => {
                params.insert("low_thresh".into(), 0.25);
                params.insert("high_thresh".into(), 0.78);
                params.insert("vertical".into(), 0.0);
                params.insert("reverse".into(), 0.0);
            }
            EffectKind::JpegDct => {
                params.insert("quant".into(), 3.2);
                params.insert("chroma_sub".into(), 2.5);
            }
            EffectKind::BitPlaneXor => {
                params.insert("bit_plane".into(), 5.0);
                params.insert("xor_scale".into(), 1.0);
                params.insert("mode".into(), 1.0);
            }
            EffectKind::ReactionDiffusion => {
                params.insert("iterations".into(), 16.0);
                params.insert("feed".into(), 0.036);
                params.insert("kill".into(), 0.062);
                params.insert("edge_guide".into(), 1.0);
            }
            EffectKind::Datamosh => {
                params.insert("smear".into(), 0.78);
                params.insert("flow_scale".into(), 16.0);
                params.insert("decay".into(), 0.20);
            }
            EffectKind::SlitScan => {
                params.insert("depth".into(), 24.0);
                params.insert("map_mode".into(), 1.0);
                params.insert("freq".into(), 2.0);
            }
        }
        Self {
            id,
            name: kind.label().to_string(),
            kind,
            enabled: true,
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            start_frame: 0,
            end_frame: 0,
            params,
            keyframes: Vec::new(),
            color_a: [14, 24, 96],
            color_b: [236, 36, 56],
            dither_config: if kind == EffectKind::Dither {
                Some(RenderConfig::default())
            } else {
                None
            },
        }
    }

    pub fn eval_param(&self, key: &str, frame: u32, default_v: f32) -> f32 {
        for tr in &self.keyframes {
            if tr.param == key {
                if let Some(v) = tr.evaluate(frame) {
                    return v;
                }
            }
        }
        self.params.get(key).copied().unwrap_or(default_v)
    }

    pub fn eval_opacity(&self, frame: u32) -> f32 {
        for tr in &self.keyframes {
            if tr.param == "opacity" {
                if let Some(v) = tr.evaluate(frame) {
                    return v.clamp(0.0, 1.0);
                }
            }
        }
        self.opacity.clamp(0.0, 1.0)
    }

    pub fn is_active_at(&self, frame: u32, is_video: bool) -> bool {
        if !self.enabled {
            return false;
        }
        if !is_video || (self.start_frame == 0 && self.end_frame == 0) {
            return true;
        }
        let end_ok = self.end_frame == 0 || frame < self.end_frame;
        frame >= self.start_frame && end_ok
    }

    pub fn set_keyframe(&mut self, param: &str, frame: u32, value: f32, easing: Easing) {
        if let Some(tr) = self.keyframes.iter_mut().find(|t| t.param == param) {
            if let Some(k) = tr.keyframes.iter_mut().find(|k| k.frame == frame) {
                k.value = value;
                k.easing = easing;
            } else {
                tr.keyframes.push(Keyframe { frame, value, easing });
                tr.keyframes.sort_by_key(|k| k.frame);
            }
        } else {
            self.keyframes.push(KeyframeTrack {
                param: param.to_string(),
                keyframes: vec![Keyframe { frame, value, easing }],
            });
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoClip {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub is_image: bool,
    pub source_width: u32,
    pub source_height: u32,
    pub source_fps: f64,
    pub source_frames: u32,
    /// Placement on master timeline (frames)
    pub timeline_start: u32,
    /// Source trim in/out frames (inclusive..exclusive)
    pub in_frame: u32,
    pub out_frame: u32,
    pub speed: f32,
    pub reverse: bool,
    pub opacity: f32,
    pub blend_mode: BlendMode,
    pub crop_left: f32,
    pub crop_right: f32,
    pub crop_top: f32,
    pub crop_bottom: f32,
    pub scale: f32,
    pub pos_x: f32,
    pub pos_y: f32,
    pub fade_in: u32,
    pub fade_out: u32,
}

impl Default for VideoClip {
    fn default() -> Self {
        Self {
            id: 1,
            name: "Clip".into(),
            path: String::new(),
            is_image: false,
            source_width: 720,
            source_height: 480,
            source_fps: 30.0,
            source_frames: 150,
            timeline_start: 0,
            in_frame: 0,
            out_frame: 150,
            speed: 1.0,
            reverse: false,
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            crop_left: 0.0,
            crop_right: 0.0,
            crop_top: 0.0,
            crop_bottom: 0.0,
            scale: 1.0,
            pos_x: 0.0,
            pos_y: 0.0,
            fade_in: 0,
            fade_out: 0,
        }
    }
}

impl VideoClip {
    /// Duration on the master timeline in frames (respecting speed multiplier).
    pub fn timeline_duration(&self) -> u32 {
        let src_len = self.out_frame.saturating_sub(self.in_frame).max(1) as f32;
        (src_len / self.speed.clamp(0.25, 4.0)).round().max(1.0) as u32
    }

    pub fn timeline_end(&self) -> u32 {
        self.timeline_start + self.timeline_duration()
    }

    /// Map master timeline frame -> source media frame index if clip covers this frame.
    pub fn source_frame_at(&self, timeline_frame: u32) -> Option<(u32, u32, u32)> {
        let dur = self.timeline_duration();
        if timeline_frame < self.timeline_start || timeline_frame >= self.timeline_start + dur {
            return None;
        }
        let rel = timeline_frame - self.timeline_start;
        if self.is_image {
            return Some((0, rel, dur));
        }
        let scaled = ((rel as f32) * self.speed.clamp(0.25, 4.0)).floor() as u32;
        let max_off = self.out_frame.saturating_sub(self.in_frame).saturating_sub(1);
        let off = scaled.min(max_off);
        let src_f = if self.reverse {
            self.out_frame.saturating_sub(1).saturating_sub(off)
        } else {
            self.in_frame + off
        };
        Some((src_f.min(self.source_frames.saturating_sub(1)), rel, dur))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoTrack {
    pub id: u64,
    pub name: String,
    pub visible: bool,
    pub locked: bool,
    pub opacity: f32,
    pub blend_mode: BlendMode,
    pub clips: Vec<VideoClip>,
}

impl Default for VideoTrack {
    fn default() -> Self {
        Self {
            id: 1,
            name: "V1".into(),
            visible: true,
            locked: false,
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            clips: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NleProject {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub fps_rational: String,
    /// When true, adding the first clip preserves the chosen project resolution/FPS
    pub lock_canvas: bool,
    pub next_id: u64,
    /// Tracks bottom-to-top: tracks[0] = V1 (base), tracks[1] = V2 (overlay), ...
    pub tracks: Vec<VideoTrack>,
    /// Ordered layered effects stack (Dither layers are added explicitly onto the video timeline)
    pub effect_layers: Vec<EffectLayer>,
    /// Optional multi-pass preset chain used in Image Mode (completely decoupled from Video timeline)
    pub image_effect_layers: Vec<EffectLayer>,
}

impl Default for NleProject {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 30.0,
            fps_rational: "30/1".to_string(),
            lock_canvas: false,
            next_id: 10,
            tracks: vec![VideoTrack {
                id: 1,
                name: "V1".into(),
                visible: true,
                locked: false,
                opacity: 1.0,
                blend_mode: BlendMode::Normal,
                clips: Vec::new(),
            }],
            effect_layers: Vec::new(),
            image_effect_layers: Vec::new(),
        }
    }
}

impl NleProject {
    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn total_frames(&self) -> u32 {
        let mut max_f = 0u32;
        for tr in &self.tracks {
            for c in &tr.clips {
                max_f = max_f.max(c.timeline_end());
            }
        }
        max_f.max(1)
    }

    pub fn has_clips(&self) -> bool {
        self.tracks.iter().any(|t| !t.clips.is_empty())
    }

    pub fn add_video_track(&mut self) -> u64 {
        let id = self.alloc_id();
        let num = self.tracks.len() + 1;
        self.tracks.push(VideoTrack {
            id,
            name: format!("V{}", num),
            visible: true,
            locked: false,
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            clips: Vec::new(),
        });
        id
    }

    /// Delete a video track (always keeps at least V1) and renumber remaining tracks cleanly.
    pub fn delete_track(&mut self, track_idx: usize) -> bool {
        if self.tracks.len() <= 1 || track_idx >= self.tracks.len() {
            return false;
        }
        self.tracks.remove(track_idx);
        for (i, tr) in self.tracks.iter_mut().enumerate() {
            tr.name = format!("V{}", i + 1);
        }
        true
    }

    pub fn add_effect_layer(&mut self, kind: EffectKind) -> u64 {
        let id = self.alloc_id();
        let layer = EffectLayer::new(id, kind);
        self.effect_layers.push(layer);
        id
    }

    pub fn add_clip_from_path(
        &mut self,
        track_idx: usize,
        path: &str,
        timeline_start: u32,
        video_cache: &mut HashMap<String, VideoInfo>,
        image_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
    ) -> Result<u64, String> {
        while self.tracks.len() <= track_idx {
            self.add_video_track();
        }
        let lower = path.to_lowercase();
        let is_img = lower.ends_with(".png")
            || lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".webp")
            || lower.ends_with(".bmp");

        let name = std::path::Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("clip")
            .to_string();

        let id = self.alloc_id();
        let was_empty = !self.has_clips();

        let clip = if is_img {
            let (rgba, w, h) = if let Some(cached) = image_cache.get(path) {
                cached.clone()
            } else {
                let im = image::open(path)
                    .map_err(|e| format!("Failed to open image clip '{}': {}", path, e))?
                    .to_rgba8();
                let tup = (im.as_raw().clone(), im.width(), im.height());
                image_cache.insert(path.to_string(), tup.clone());
                tup
            };
            let _ = rgba;
            if was_empty && !self.lock_canvas {
                self.width = (w / 2).max(1) * 2;
                self.height = (h / 2).max(1) * 2;
            }
            let default_dur = (self.fps.round() as u32).max(1) * 5; // 5 seconds default for still image layer
            VideoClip {
                id,
                name,
                path: path.to_string(),
                is_image: true,
                source_width: w,
                source_height: h,
                source_fps: self.fps,
                source_frames: 10_000_000, // Unlimited duration for still image clips
                timeline_start,
                in_frame: 0,
                out_frame: default_dur,
                ..VideoClip::default()
            }
        } else {
            let info = if let Some(cached) = video_cache.get(path) {
                cached.clone()
            } else {
                let probed = probe_video(path)?;
                video_cache.insert(path.to_string(), probed.clone());
                probed
            };
            if was_empty && !self.lock_canvas {
                self.width = info.width;
                self.height = info.height;
                self.fps = info.fps;
                self.fps_rational = info.fps_rational.clone();
            }
            VideoClip {
                id,
                name,
                path: path.to_string(),
                is_image: false,
                source_width: info.width,
                source_height: info.height,
                source_fps: info.fps,
                source_frames: info.total_frames,
                timeline_start,
                in_frame: 0,
                out_frame: info.total_frames,
                ..VideoClip::default()
            }
        };

        self.tracks[track_idx].clips.push(clip);
        self.tracks[track_idx].clips.sort_by_key(|c| c.timeline_start);
        Ok(id)
    }

    /// Shotcut-style Split at Playhead: cuts clip covering `playhead` into left & right clips!
    pub fn split_clip_at(&mut self, track_idx: usize, clip_id: u64, playhead: u32) -> Option<u64> {
        let tr = self.tracks.get_mut(track_idx)?;
        let pos = tr.clips.iter().position(|c| c.id == clip_id)?;
        let orig = tr.clips[pos].clone();
        let dur = orig.timeline_duration();
        if playhead <= orig.timeline_start || playhead >= orig.timeline_start + dur {
            return None;
        }
        let rel = playhead - orig.timeline_start;
        let speed = orig.speed.clamp(0.25, 4.0);
        let src_delta = ((rel as f32) * speed).round().max(1.0) as u32;

        let mut left = orig.clone();
        let mut right = orig.clone();
        let new_id = self.alloc_id();
        right.id = new_id;
        right.timeline_start = playhead;

        if orig.is_image {
            left.out_frame = left.in_frame + rel;
            right.in_frame = 0;
            right.out_frame = dur.saturating_sub(rel).max(1);
        } else if orig.reverse {
            let split_src = orig.out_frame.saturating_sub(src_delta).clamp(orig.in_frame + 1, orig.out_frame.saturating_sub(1));
            left.in_frame = split_src;
            right.out_frame = split_src;
        } else {
            let split_src = (orig.in_frame + src_delta).clamp(orig.in_frame + 1, orig.out_frame.saturating_sub(1));
            left.out_frame = split_src;
            right.in_frame = split_src;
        }

        let tr = self.tracks.get_mut(track_idx)?;
        tr.clips[pos] = left;
        tr.clips.insert(pos + 1, right);
        Some(new_id)
    }

    /// Delete (lift or ripple-delete) a clip from a track.
    pub fn delete_clip(&mut self, track_idx: usize, clip_id: u64, ripple: bool) -> bool {
        let Some(tr) = self.tracks.get_mut(track_idx) else { return false; };
        let Some(pos) = tr.clips.iter().position(|c| c.id == clip_id) else { return false; };
        let removed = tr.clips.remove(pos);
        if ripple {
            let shift = removed.timeline_duration();
            for c in tr.clips.iter_mut() {
                if c.timeline_start >= removed.timeline_end() {
                    c.timeline_start = c.timeline_start.saturating_sub(shift);
                }
            }
        }
        true
    }
}

// ---------------------------------------------------------------------------
// Fast Blend & Multi-Layer Compositing
// ---------------------------------------------------------------------------

#[inline]
fn blend_channel(dst: f32, src: f32, mode: BlendMode) -> f32 {
    match mode {
        BlendMode::Normal => src,
        BlendMode::Screen => 1.0 - (1.0 - dst) * (1.0 - src),
        BlendMode::Add => (dst + src).min(1.0),
        BlendMode::Multiply => dst * src,
        BlendMode::Overlay => {
            if dst < 0.5 {
                2.0 * dst * src
            } else {
                1.0 - 2.0 * (1.0 - dst) * (1.0 - src)
            }
        }
        BlendMode::Difference => (dst - src).abs(),
    }
}

pub fn blend_buffers(dst: &mut [u8], src: &[u8], opacity: f32, mode: BlendMode) {
    let op = opacity.clamp(0.0, 1.0);
    if op <= 0.001 || dst.len() != src.len() {
        return;
    }
    if op >= 0.999 && mode == BlendMode::Normal {
        dst.copy_from_slice(src);
        return;
    }
    dst.par_chunks_exact_mut(4)
        .zip(src.par_chunks_exact(4))
        .for_each(|(d, s)| {
            let sa = (s[3] as f32 / 255.0) * op;
            if sa <= 0.001 {
                return;
            }
            for ch in 0..3 {
                let df = d[ch] as f32 / 255.0;
                let sf = s[ch] as f32 / 255.0;
                let bf = blend_channel(df, sf, mode);
                let out = df * (1.0 - sa) + bf * sa;
                d[ch] = (out.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
            d[3] = ((d[3] as f32 + (255.0 - d[3] as f32) * sa).round().clamp(0.0, 255.0)) as u8;
        });
}

/// Composite a single VideoClip (with crop, scale, pos_x/y, fade-in/out, opacity, blend mode)
/// onto the master NLE RGBA canvas.
pub fn composite_clip(
    canvas: &mut [u8],
    cw: u32,
    ch: u32,
    src_rgba: &[u8],
    sw: u32,
    sh: u32,
    clip: &VideoClip,
    rel_frame: u32,
    clip_dur: u32,
    track: &VideoTrack,
) {
    // 1. Apply clip crop
    let edit_crop = VideoEditSettings {
        crop_left: clip.crop_left,
        crop_right: clip.crop_right,
        crop_top: clip.crop_top,
        crop_bottom: clip.crop_bottom,
        ..VideoEditSettings::default()
    };
    let (cropped, crw, crh) = apply_crop(src_rgba, sw, sh, &edit_crop);

    // 2. Compute effective opacity with clip fade-in/out & track opacity
    let mut fade = 1.0f32;
    if clip.fade_in > 0 && rel_frame < clip.fade_in {
        fade = fade.min(rel_frame as f32 / clip.fade_in as f32);
    }
    if clip.fade_out > 0 && clip_dur > 0 {
        let rem = clip_dur.saturating_sub(1).saturating_sub(rel_frame);
        if rem < clip.fade_out {
            fade = fade.min(rem as f32 / clip.fade_out as f32);
        }
    }
    let eff_op = (clip.opacity * track.opacity * fade).clamp(0.0, 1.0);
    if eff_op <= 0.001 {
        return;
    }

    let mode = if clip.blend_mode != BlendMode::Normal {
        clip.blend_mode
    } else {
        track.blend_mode
    };

    // Fit cropped clip cleanly into canvas preserving aspect ratio, then apply scale & pan
    let fit_s = (cw as f32 / crw.max(1) as f32).min(ch as f32 / crh.max(1) as f32);
    let draw_scale = (fit_s * clip.scale.clamp(0.05, 8.0)).max(0.01);
    let draw_w = crw as f32 * draw_scale;
    let draw_h = crh as f32 * draw_scale;
    let ox = (cw as f32 - draw_w) * 0.5 + clip.pos_x * cw as f32;
    let oy = (ch as f32 - draw_h) * 0.5 + clip.pos_y * ch as f32;
    let inv_scale = 1.0 / draw_scale;
    let row_bytes = (cw as usize) * 4;

    canvas
        .par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let sy_f = (y as f32 - oy) * inv_scale;
            if sy_f < 0.0 || sy_f >= crh as f32 {
                return;
            }
            let sy = (sy_f as u32).min(crh - 1) as usize;
            let src_row_off = sy * (crw as usize) * 4;
            for x in 0..cw as usize {
                let sx_f = (x as f32 - ox) * inv_scale;
                if sx_f < 0.0 || sx_f >= crw as f32 {
                    continue;
                }
                let sx = (sx_f as u32).min(crw - 1) as usize;
                let so = src_row_off + sx * 4;
                let sa = (cropped[so + 3] as f32 / 255.0) * eff_op;
                if sa <= 0.001 {
                    continue;
                }
                let doff = x * 4;
                for ch_i in 0..3 {
                    let df = dst_row[doff + ch_i] as f32 / 255.0;
                    let sf = cropped[so + ch_i] as f32 / 255.0;
                    let bf = blend_channel(df, sf, mode);
                    let out = df * (1.0 - sa) + bf * sa;
                    dst_row[doff + ch_i] = (out.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
                dst_row[doff + 3] = 255;
            }
        });
}

// ---------------------------------------------------------------------------
// Video-Specific FX Implementations (GlitchSlice, VhsWarp, DuotoneMap, Transform)
// ---------------------------------------------------------------------------

fn fx_glitch_slice(src: &[u8], w: u32, h: u32, intensity: f32, slices: f32, rgb_split: f32, frame: u32) -> Vec<u8> {
    let mut out = src.to_vec();
    let wi = w as i32;
    let hi = h as i32;
    let row_bytes = (w as usize) * 4;
    let num_bands = slices.round().clamp(2.0, 96.0) as i32;
    let band_h = (hi / num_bands).max(1);
    let max_shift = (w as f32 * 0.22 * intensity.clamp(0.0, 1.5)) as i32;
    let rsplit = (rgb_split * intensity.clamp(0.0, 1.5)).round() as i32;
    let seed = 0xD17A_1337u64 ^ (frame as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let band = (y as i32) / band_h;
            let rnd = krita_noise_2d(band, frame as i32, seed);
            let active = rnd > (1.0 - intensity.clamp(0.0, 1.0) * 0.65);
            let shift = if active {
                ((krita_noise_2d(band + 13, frame as i32 * 3, seed ^ 0x55AA) - 0.5) * 2.0 * max_shift as f32) as i32
            } else {
                0
            };
            let srow = &src[y * row_bytes..(y + 1) * row_bytes];
            if shift == 0 && !active {
                dst_row.copy_from_slice(srow);
                return;
            }
            for x in 0..wi {
                let bx = (x + shift).rem_euclid(wi);
                let rx = (bx - rsplit).clamp(0, wi - 1) as usize;
                let gx = bx.clamp(0, wi - 1) as usize;
                let bxx = (bx + rsplit).clamp(0, wi - 1) as usize;
                let o = (x as usize) * 4;
                dst_row[o] = srow[rx * 4];
                dst_row[o + 1] = srow[gx * 4 + 1];
                dst_row[o + 2] = srow[bxx * 4 + 2];
                dst_row[o + 3] = srow[gx * 4 + 3];
            }
        });
    out
}

fn fx_vhs_warp(src: &[u8], w: u32, h: u32, wave_amp: f32, wave_freq: f32, tracking: f32, chroma_bleed: f32, frame: u32) -> Vec<u8> {
    let mut out = vec![0u8; src.len()];
    let wi = w as i32;
    let hi = h as i32;
    let row_bytes = (w as usize) * 4;
    let phase = (frame as f32) * 0.22;
    let track_y = ((frame as f32 * 3.7) % (h.max(1) as f32)) as i32;
    let bleed = chroma_bleed.round().clamp(0.0, 24.0) as i32;
    let seed = 0x5648_5321u64 ^ (frame as u64).wrapping_mul(0xBF58_476D);

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let yi = y as i32;
            let mut dx = ((yi as f32 * wave_freq + phase).sin() * wave_amp).round() as i32;
            let dist_track = (yi - track_y).abs();
            let in_track = tracking > 0.02 && dist_track < (12.0 * tracking) as i32;
            if in_track {
                dx += ((krita_noise_2d(yi, frame as i32, seed) - 0.5) * 34.0 * tracking) as i32;
            }
            let sy = yi.clamp(0, hi - 1) as usize;
            let srow = &src[sy * row_bytes..(sy + 1) * row_bytes];
            for x in 0..wi {
                let sx = (x + dx).clamp(0, wi - 1) as usize;
                let cx = (x + dx + bleed).clamp(0, wi - 1) as usize;
                let o = (x as usize) * 4;
                // Keep luma sharp at sx, bleed color from cx + optional white static line in tracking band
                let l_r = srow[sx * 4] as f32;
                let l_g = srow[sx * 4 + 1] as f32;
                let l_b = srow[sx * 4 + 2] as f32;
                let c_r = srow[cx * 4] as f32;
                let c_b = srow[cx * 4 + 2] as f32;
                let mut r = l_r * 0.65 + c_r * 0.35;
                let mut g = l_g;
                let mut b = l_b * 0.65 + c_b * 0.35;
                if in_track && krita_noise_2d(x, yi, seed) > (0.94 - tracking * 0.25) {
                    r = 245.0; g = 245.0; b = 240.0;
                }
                dst_row[o] = r.clamp(0.0, 255.0) as u8;
                dst_row[o + 1] = g.clamp(0.0, 255.0) as u8;
                dst_row[o + 2] = b.clamp(0.0, 255.0) as u8;
                dst_row[o + 3] = srow[sx * 4 + 3];
            }
        });
    out
}

fn fx_duotone_map(src: &[u8], col_a: [u8; 3], col_b: [u8; 3], contrast: f32) -> Vec<u8> {
    let mut out = src.to_vec();
    let cm = (1.0 + contrast).max(0.1);
    out.par_chunks_exact_mut(4).for_each(|px| {
        let l = luma_rec709(px[0] as f32 / 255.0, px[1] as f32 / 255.0, px[2] as f32 / 255.0);
        let t = ((l - 0.5) * cm + 0.5).clamp(0.0, 1.0);
        px[0] = (col_a[0] as f32 * (1.0 - t) + col_b[0] as f32 * t).round() as u8;
        px[1] = (col_a[1] as f32 * (1.0 - t) + col_b[1] as f32 * t).round() as u8;
        px[2] = (col_a[2] as f32 * (1.0 - t) + col_b[2] as f32 * t).round() as u8;
    });
    out
}

fn fx_transform_crop(src: &[u8], w: u32, h: u32, scale: f32, pan_x: f32, pan_y: f32, cl: f32, cr: f32, ct: f32, cb: f32) -> Vec<u8> {
    let mut out = vec![0u8; src.len()];
    let fw = w.max(1) as f32;
    let fh = h.max(1) as f32;
    let inv_s = 1.0 / scale.clamp(0.1, 8.0);
    let row_bytes = (w as usize) * 4;
    let x_min = (fw * cl.clamp(0.0, 0.45)) as usize;
    let x_max = (fw * (1.0 - cr.clamp(0.0, 0.45))) as usize;
    let y_min = (fh * ct.clamp(0.0, 0.45)) as usize;
    let y_max = (fh * (1.0 - cb.clamp(0.0, 0.45))) as usize;

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            if y < y_min || y >= y_max {
                for x in 0..w as usize {
                    dst_row[x * 4 + 3] = 255;
                }
                return;
            }
            let sy_f = ((y as f32 - fh * 0.5) * inv_s) + fh * 0.5 - pan_y * fh;
            let sy_ok = sy_f >= 0.0 && sy_f < fh;
            let sy = sy_f.clamp(0.0, fh - 1.0) as usize;
            for x in 0..w as usize {
                let o = x * 4;
                if x < x_min || x >= x_max || !sy_ok {
                    dst_row[o + 3] = 255;
                    continue;
                }
                let sx_f = ((x as f32 - fw * 0.5) * inv_s) + fw * 0.5 - pan_x * fw;
                if sx_f < 0.0 || sx_f >= fw {
                    dst_row[o + 3] = 255;
                    continue;
                }
                let sx = sx_f as usize;
                let so = (sy * w as usize + sx) * 4;
                dst_row[o..o + 4].copy_from_slice(&src[so..so + 4]);
            }
        });
    out
}

/// Evaluate the full ordered **Effect Layers Stack** on an RGBA frame (shared between Image & Video!).
pub fn apply_effect_layers(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    frame_idx: u32,
    is_video: bool,
    base_cfg: &RenderConfig,
    layers: &[EffectLayer],
    custom_pattern: Option<&CustomThresholdPattern>,
    mut temporal: Option<&mut crate::signal_fx::TemporalHistory>,
) -> Vec<u8> {
    let mut buf = src_rgba.to_vec();
    let eval_base = evaluate_config_at_frame(base_cfg, frame_idx);

    if let Some(ref mut th) = temporal {
        let needs_ring = layers.iter().any(|l| l.enabled && matches!(l.kind, EffectKind::SlitScan | EffectKind::Datamosh));
        if needs_ring {
            th.push_frame(frame_idx, src_rgba, w, h);
        }
    }

    for layer in layers {
        if !layer.is_active_at(frame_idx, is_video) {
            continue;
        }
        let op = layer.eval_opacity(frame_idx);
        if op <= 0.001 {
            continue;
        }

        let processed: Vec<u8> = match layer.kind {
            EffectKind::Dither => {
                // Each Dither layer owns its own independent RenderConfig (decoupled from Image mode)
                let layer_cfg = match layer.dither_config {
                    Some(ref lc) => evaluate_config_at_frame(lc, frame_idx),
                    None => eval_base.clone(),
                };
                let mut d_cfg = layer_cfg.dither.clone();
                d_cfg.spread *= layer.eval_param("spread_mul", frame_idx, 1.0);
                d_cfg.threshold_bias += layer.eval_param("bias_add", frame_idx, 0.0);
                let pal = CompiledPalette::from_settings(&layer_cfg.palette, d_cfg.color_space);
                if is_adjust_identity(&layer_cfg.adjust) {
                    apply_dithering(&buf, w, h, &d_cfg, &pal, frame_idx, custom_pattern)
                } else {
                    let (pre_rgba, pw, ph) = preprocess_image_only(&buf, w, h, &layer_cfg.adjust);
                    let dith = apply_dithering(&pre_rgba, pw, ph, &d_cfg, &pal, frame_idx, custom_pattern);
                    if pw != w || ph != h {
                        upscale_nearest(&dith, pw, ph, w, h)
                    } else {
                        dith
                    }
                }
            }
            EffectKind::ColorGrade => {
                let adj = AdjustSettings {
                    exposure: layer.eval_param("exposure", frame_idx, 0.0),
                    brightness: layer.eval_param("brightness", frame_idx, 0.0),
                    contrast: layer.eval_param("contrast", frame_idx, 0.0),
                    gamma: layer.eval_param("gamma", frame_idx, 1.0),
                    saturation: layer.eval_param("saturation", frame_idx, 0.0),
                    hue_shift: layer.eval_param("hue_shift", frame_idx, 0.0),
                    temperature: layer.eval_param("temperature", frame_idx, 0.0),
                    ..AdjustSettings::default()
                };
                preprocess_image_only(&buf, w, h, &adj).0
            }
            EffectKind::Pixelate => {
                let s = layer.eval_param("scale", frame_idx, 4.0).round().clamp(1.0, 24.0) as u32;
                if s > 1 {
                    let (small, sw, sh) = downsample_box(&buf, w, h, s);
                    upscale_nearest(&small, sw, sh, w, h)
                } else {
                    buf.clone()
                }
            }
            EffectKind::CrtScanlines => {
                let fx = EffectsSettings {
                    scanlines: layer.eval_param("scanlines", frame_idx, 0.45),
                    scanline_spacing: layer.eval_param("pitch", frame_idx, 3.0).round().clamp(2.0, 10.0) as u32,
                    crt_curvature: layer.eval_param("curvature", frame_idx, 0.12),
                    bloom: layer.eval_param("bloom", frame_idx, 0.35),
                    ..EffectsSettings::default()
                };
                apply_post_effects(&buf, &buf, w, h, 2, &fx, frame_idx)
            }
            EffectKind::ChromaticAberration => {
                let fx = EffectsSettings {
                    chromatic_aberration: layer.eval_param("amount", frame_idx, 4.0),
                    ..EffectsSettings::default()
                };
                apply_post_effects(&buf, &buf, w, h, 1, &fx, frame_idx)
            }
            EffectKind::GlitchSlice => fx_glitch_slice(
                &buf,
                w,
                h,
                layer.eval_param("intensity", frame_idx, 0.45),
                layer.eval_param("slices", frame_idx, 18.0),
                layer.eval_param("rgb_split", frame_idx, 6.0),
                frame_idx,
            ),
            EffectKind::VhsWarp => fx_vhs_warp(
                &buf,
                w,
                h,
                layer.eval_param("wave_amp", frame_idx, 6.0),
                layer.eval_param("wave_freq", frame_idx, 0.04),
                layer.eval_param("tracking", frame_idx, 0.35),
                layer.eval_param("chroma_bleed", frame_idx, 4.0),
                frame_idx,
            ),
            EffectKind::SobelEdge => {
                let adj = AdjustSettings {
                    sobel_edge_mix: layer.eval_param("strength", frame_idx, 0.65),
                    ..AdjustSettings::default()
                };
                preprocess_image_only(&buf, w, h, &adj).0
            }
            EffectKind::Blur => {
                let r = layer.eval_param("radius", frame_idx, 2.0).round().clamp(0.0, 12.0) as i32;
                if r >= 1 { separable_box_blur(&buf, w, h, r) } else { buf.clone() }
            }
            EffectKind::Sharpen => {
                let adj = AdjustSettings {
                    sharpen: layer.eval_param("amount", frame_idx, 0.8),
                    ..AdjustSettings::default()
                };
                preprocess_image_only(&buf, w, h, &adj).0
            }
            EffectKind::Vignette => {
                let fx = EffectsSettings {
                    vignette: layer.eval_param("strength", frame_idx, 0.45),
                    ..EffectsSettings::default()
                };
                apply_post_effects(&buf, &buf, w, h, 1, &fx, frame_idx)
            }
            EffectKind::FilmGrain => {
                let fx = EffectsSettings {
                    film_grain: layer.eval_param("amount", frame_idx, 0.18),
                    ..EffectsSettings::default()
                };
                apply_post_effects(&buf, &buf, w, h, 1, &fx, frame_idx)
            }
            EffectKind::DuotoneMap => fx_duotone_map(
                &buf,
                layer.color_a,
                layer.color_b,
                layer.eval_param("contrast", frame_idx, 0.20),
            ),
            EffectKind::Transform => fx_transform_crop(
                &buf,
                w,
                h,
                layer.eval_param("scale", frame_idx, 1.0),
                layer.eval_param("pan_x", frame_idx, 0.0),
                layer.eval_param("pan_y", frame_idx, 0.0),
                layer.eval_param("crop_l", frame_idx, 0.0),
                layer.eval_param("crop_r", frame_idx, 0.0),
                layer.eval_param("crop_t", frame_idx, 0.0),
                layer.eval_param("crop_b", frame_idx, 0.0),
            ),
            EffectKind::Bloom => crate::signal_fx::fx_bloom(
                &buf,
                w,
                h,
                layer.eval_param("threshold", frame_idx, 0.55),
                layer.eval_param("intensity", frame_idx, 0.85),
                layer.eval_param("radius", frame_idx, 5.0).round() as i32,
            ),
            EffectKind::ModulationWave => crate::signal_fx::fx_modulation_wave(
                &buf,
                w,
                h,
                layer.eval_param("frequency", frame_idx, 0.45),
                layer.eval_param("amplitude", frame_idx, 9.0),
                layer.eval_param("threshold", frame_idx, 0.50),
                layer.eval_param("warp", frame_idx, 0.0),
                frame_idx,
                None,
            ),
            EffectKind::RuttEtra => crate::signal_fx::fx_rutt_etra(
                &buf,
                w,
                h,
                layer.eval_param("line_spacing", frame_idx, 5.0),
                layer.eval_param("elevation", frame_idx, 0.95),
                layer.eval_param("thickness", frame_idx, 1.5),
                layer.eval_param("glow", frame_idx, 0.65),
                None,
            ),
            EffectKind::ChromaDelay => crate::signal_fx::fx_chroma_delay(
                &buf,
                w,
                h,
                layer.eval_param("shift", frame_idx, 8.0),
                layer.eval_param("blur", frame_idx, 8.0),
                layer.eval_param("chroma_gain", frame_idx, 1.25),
            ),
            EffectKind::FmAmWave => crate::signal_fx::fx_fm_am_wave(
                &buf,
                w,
                h,
                layer.eval_param("frequency", frame_idx, 0.35),
                layer.eval_param("phase_mod", frame_idx, 2.8),
                layer.eval_param("pwm_mix", frame_idx, 0.65),
                layer.eval_param("vertical", frame_idx, 1.0) >= 0.5,
                frame_idx,
                None,
            ),
            EffectKind::Engraving => crate::signal_fx::fx_line_engraving(
                &buf,
                w,
                h,
                layer.eval_param("line_count", frame_idx, 96.0),
                layer.eval_param("angle", frame_idx, 0.0),
                layer.eval_param("concentric", frame_idx, 0.0) >= 0.5,
                None,
            ),
            EffectKind::VoronoiStipple => crate::signal_fx::fx_voronoi_stipple(
                &buf,
                w,
                h,
                layer.eval_param("cell_size", frame_idx, 8.0),
                layer.eval_param("stipple", frame_idx, 1.0) >= 0.5,
                None,
            ),
            EffectKind::PixelSort => crate::signal_fx::fx_pixel_sort(
                &buf,
                w,
                h,
                layer.eval_param("low_thresh", frame_idx, 0.25),
                layer.eval_param("high_thresh", frame_idx, 0.78),
                layer.eval_param("vertical", frame_idx, 0.0) >= 0.5,
                layer.eval_param("reverse", frame_idx, 0.0) >= 0.5,
            ),
            EffectKind::JpegDct => crate::signal_fx::fx_jpeg_dct(
                &buf,
                w,
                h,
                layer.eval_param("quant", frame_idx, 3.2),
                layer.eval_param("chroma_sub", frame_idx, 2.5),
            ),
            EffectKind::BitPlaneXor => crate::signal_fx::fx_bitplane_xor(
                &buf,
                w,
                h,
                layer.eval_param("bit_plane", frame_idx, 5.0).round().clamp(0.0, 7.0) as u8,
                layer.eval_param("xor_scale", frame_idx, 1.0),
                layer.eval_param("mode", frame_idx, 1.0).round().clamp(0.0, 2.0) as u8,
                frame_idx,
            ),
            EffectKind::ReactionDiffusion => crate::signal_fx::fx_reaction_diffusion(
                &buf,
                w,
                h,
                layer.eval_param("iterations", frame_idx, 16.0).round() as u32,
                layer.eval_param("feed", frame_idx, 0.036),
                layer.eval_param("kill", frame_idx, 0.062),
                layer.eval_param("edge_guide", frame_idx, 1.0),
                None,
            ),
            EffectKind::Datamosh => crate::signal_fx::fx_datamosh(
                &buf,
                w,
                h,
                layer.eval_param("smear", frame_idx, 0.78),
                layer.eval_param("flow_scale", frame_idx, 16.0),
                layer.eval_param("decay", frame_idx, 0.20),
                temporal.as_deref_mut(),
            ),
            EffectKind::SlitScan => crate::signal_fx::fx_slit_scan(
                &buf,
                w,
                h,
                layer.eval_param("depth", frame_idx, 24.0),
                layer.eval_param("map_mode", frame_idx, 1.0).round().clamp(0.0, 2.0) as u8,
                layer.eval_param("freq", frame_idx, 2.0),
                temporal.as_deref(),
            ),
        };

        blend_buffers(&mut buf, &processed, op, layer.blend_mode);
    }

    // Global Post-FX only applies in non-video fallback; Video NLE uses explicit FX layers
    if !is_video {
        let fx = &eval_base.effects;
        let has_global_fx = fx.scanlines > 0.005
            || fx.crt_curvature > 0.005
            || fx.bloom > 0.005
            || fx.chromatic_aberration > 0.2
            || fx.pixel_grid > 0.005
            || fx.vignette > 0.005
            || fx.film_grain > 0.005
            || (fx.effect_mix - 1.0).abs() > 0.005;
        if has_global_fx {
            buf = apply_post_effects(&buf, src_rgba, w, h, eval_base.adjust.pixel_scale.max(1), fx, frame_idx);
        }
    }

    buf
}

/// Composite all active VideoTracks at `timeline_frame` into a single raw RGBA canvas,
/// reusing per-clip streaming decoders for smooth sequential playback!
pub fn composite_nle_frame(
    project: &NleProject,
    timeline_frame: u32,
    max_preview_w: u32,
    video_cache: &mut HashMap<String, VideoInfo>,
    image_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
    streams: &mut HashMap<u64, PreviewStream>,
) -> (Vec<u8>, u32, u32) {
    let (cw, ch) = if max_preview_w > 0 && project.width > max_preview_w {
        let nw = (max_preview_w / 2).max(1) * 2;
        let nh = (((project.height as f64 * nw as f64 / project.width.max(1) as f64).round() as u32) / 2).max(1) * 2;
        (nw, nh)
    } else {
        (project.width.max(2), project.height.max(2))
    };

    let mut canvas = vec![0u8; (cw as usize) * (ch as usize) * 4];
    // Fill opaque dark canvas background
    for px in canvas.chunks_exact_mut(4) {
        px[0] = 10;
        px[1] = 10;
        px[2] = 12;
        px[3] = 255;
    }

    // Bottom-to-top track compositing (V1 -> V2 -> V3...)
    for track in &project.tracks {
        if !track.visible || track.opacity <= 0.001 {
            continue;
        }
        for clip in &track.clips {
            let Some((src_f, rel_f, dur)) = clip.source_frame_at(timeline_frame) else {
                continue;
            };
            if clip.is_image {
                let img_entry = if let Some(c) = image_cache.get(&clip.path) {
                    Some(c.clone())
                } else if let Ok(im) = image::open(&clip.path) {
                    let rgba = im.to_rgba8();
                    let tup = (rgba.as_raw().clone(), rgba.width(), rgba.height());
                    image_cache.insert(clip.path.clone(), tup.clone());
                    Some(tup)
                } else {
                    None
                };
                if let Some((rgba, sw, sh)) = img_entry {
                    composite_clip(&mut canvas, cw, ch, &rgba, sw, sh, clip, rel_f, dur, track);
                }
            } else {
                let info_opt = if let Some(i) = video_cache.get(&clip.path) {
                    Some(i.clone())
                } else if let Ok(probed) = probe_video(&clip.path) {
                    video_cache.insert(clip.path.clone(), probed.clone());
                    Some(probed)
                } else {
                    None
                };
                let Some(info) = info_opt else { continue };

                // Fast stream path: reuse open pipe for sequential or small forward skips (<=16 frames, ~2ms vs 145ms respawn)
                let decoded = if let Some(st) = streams.get_mut(&clip.id) {
                    if src_f >= st.next_frame_idx && src_f <= st.next_frame_idx.saturating_add(16) {
                        let mut got = None;
                        while st.next_frame_idx <= src_f {
                            match st.read_next() {
                                Ok(Some(bytes)) => {
                                    if st.next_frame_idx - 1 == src_f {
                                        got = Some((bytes, st.width, st.height));
                                        break;
                                    }
                                }
                                _ => {
                                    got = None;
                                    break;
                                }
                            }
                        }
                        if got.is_some() {
                            got
                        } else {
                            streams.remove(&clip.id);
                            decode_video_frame(&info, src_f, max_preview_w).ok()
                        }
                    } else {
                        streams.remove(&clip.id);
                        if let Ok(mut ns) = PreviewStream::open(&info, src_f, max_preview_w) {
                            if let Ok(Some(bytes)) = ns.read_next() {
                                let (sw, sh) = (ns.width, ns.height);
                                streams.insert(clip.id, ns);
                                Some((bytes, sw, sh))
                            } else {
                                decode_video_frame(&info, src_f, max_preview_w).ok()
                            }
                        } else {
                            decode_video_frame(&info, src_f, max_preview_w).ok()
                        }
                    }
                } else if let Ok(mut ns) = PreviewStream::open(&info, src_f, max_preview_w) {
                    if let Ok(Some(bytes)) = ns.read_next() {
                        let (sw, sh) = (ns.width, ns.height);
                        streams.insert(clip.id, ns);
                        Some((bytes, sw, sh))
                    } else {
                        decode_video_frame(&info, src_f, max_preview_w).ok()
                    }
                } else {
                    decode_video_frame(&info, src_f, max_preview_w).ok()
                };

                if let Some((rgba, sw, sh)) = decoded {
                    composite_clip(&mut canvas, cw, ch, &rgba, sw, sh, clip, rel_f, dur, track);
                }
            }
        }
    }

    (canvas, cw, ch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ColorSpace, PaletteSettings, PaletteSource};

    #[test]
    fn track_add_delete_and_renumber() {
        let mut p = NleProject::default();
        assert_eq!(p.tracks.len(), 1);
        assert!(!p.delete_track(0), "cannot delete the only remaining track");

        p.add_video_track();
        p.add_video_track();
        assert_eq!(p.tracks.len(), 3);
        assert_eq!(p.tracks[2].name, "V3");

        assert!(p.delete_track(1), "should delete middle track V2");
        assert_eq!(p.tracks.len(), 2);
        assert_eq!(p.tracks[0].name, "V1");
        assert_eq!(p.tracks[1].name, "V2");
        assert!(!p.delete_track(99), "out-of-bounds delete returns false");
    }

    #[test]
    fn clip_split_and_ripple_delete() {
        let mut p = NleProject::default();
        p.tracks[0].clips.push(VideoClip {
            id: 10,
            name: "test".into(),
            source_frames: 100,
            timeline_start: 0,
            in_frame: 0,
            out_frame: 100,
            ..VideoClip::default()
        });
        let right_id = p.split_clip_at(0, 10, 40).expect("split should succeed");
        assert_eq!(p.tracks[0].clips.len(), 2);
        assert_eq!(p.tracks[0].clips[0].out_frame, 40);
        assert_eq!(p.tracks[0].clips[1].id, right_id);
        assert_eq!(p.tracks[0].clips[1].timeline_start, 40);

        assert!(p.delete_clip(0, 10, true));
        assert_eq!(p.tracks[0].clips.len(), 1);
        assert_eq!(p.tracks[0].clips[0].timeline_start, 0);
    }

    #[test]
    fn effect_layer_keyframes_interpolate() {
        let mut layer = EffectLayer::new(1, EffectKind::GlitchSlice);
        layer.keyframes.push(KeyframeTrack {
            param: "intensity".into(),
            keyframes: vec![
                Keyframe { frame: 0, value: 0.0, easing: Easing::Linear },
                Keyframe { frame: 10, value: 1.0, easing: Easing::Linear },
            ],
        });
        assert!((layer.eval_param("intensity", 5, 0.0) - 0.5).abs() < 1e-4);
    }

    #[test]
    fn palette_lut_matches_exact_endpoints() {
        let mut ps = PaletteSettings::default();
        ps.source = PaletteSource::Custom;
        ps.custom_colors = vec![[18, 42, 168], [236, 30, 50]];
        let pal = CompiledPalette::from_settings(&ps, ColorSpace::OkLab);
        assert_eq!(pal.nearest_index([18.0 / 255.0, 42.0 / 255.0, 168.0 / 255.0]), 0);
        assert_eq!(pal.nearest_index([236.0 / 255.0, 30.0 / 255.0, 50.0 / 255.0]), 1);
    }

    #[test]
    fn image_clip_extends_arbitrarily_and_nle_starts_clean() {
        let proj = NleProject::default();
        assert!(proj.effect_layers.is_empty(), "video project starts clean with no dither layer");

        let img_clip = VideoClip {
            id: 5,
            is_image: true,
            source_frames: 10_000_000,
            timeline_start: 0,
            in_frame: 0,
            out_frame: 12000,
            ..VideoClip::default()
        };
        assert_eq!(img_clip.timeline_duration(), 12000);
        assert_eq!(img_clip.source_frame_at(11999), Some((0, 11999, 12000)));
        assert_eq!(img_clip.source_frame_at(12000), None);
    }

    #[test]
    fn dither_layer_uses_own_config_not_image_config() {
        let src = vec![128u8, 128, 128, 255, 128, 128, 128, 255];
        let mut image_cfg = RenderConfig::default();
        image_cfg.palette.source = PaletteSource::Custom;
        image_cfg.palette.custom_colors = vec![[0, 255, 0], [0, 200, 0]]; // green in Image mode

        let mut layer = EffectLayer::new(1, EffectKind::Dither);
        let mut lcfg = RenderConfig::default();
        lcfg.palette.source = PaletteSource::Custom;
        lcfg.palette.custom_colors = vec![[255, 0, 0], [200, 0, 0]]; // red in Video Dither layer
        layer.dither_config = Some(lcfg);

        let out = apply_effect_layers(&src, 2, 1, 0, true, &image_cfg, &[layer], None, None);
        assert!(out[0] >= 200 && out[1] == 0, "video dither layer must use its own red palette, not image green");
    }

    #[test]
    fn signal_fx_and_bloom_and_temporal_ring_work() {
        let mut frame = vec![0u8; 32 * 32 * 4];
        for y in 0..32usize {
            for x in 0..32usize {
                let o = (y * 32 + x) * 4;
                frame[o] = (x * 8) as u8;
                frame[o + 1] = (y * 8) as u8;
                frame[o + 2] = 180;
                frame[o + 3] = 255;
            }
        }
        let bloom = crate::signal_fx::fx_bloom(&frame, 32, 32, 0.4, 1.0, 3);
        assert_eq!(bloom.len(), frame.len());
        let rutt = crate::signal_fx::fx_rutt_etra(&frame, 32, 32, 4.0, 1.0, 1.5, 0.5, None);
        assert_eq!(rutt.len(), frame.len());
        let dct = crate::signal_fx::fx_jpeg_dct(&frame, 32, 32, 3.0, 2.0);
        assert_eq!(dct.len(), frame.len());
        let rd = crate::signal_fx::fx_reaction_diffusion(&frame, 32, 32, 8, 0.036, 0.062, 1.0, None);
        assert_eq!(rd.len(), frame.len());

        let mut hist = crate::signal_fx::TemporalHistory::default();
        hist.push_frame(0, &frame, 32, 32);
        hist.push_frame(1, &frame, 32, 32);
        let slit = crate::signal_fx::fx_slit_scan(&frame, 32, 32, 12.0, 1, 2.0, Some(&hist));
        assert_eq!(slit.len(), frame.len());
        let mosh = crate::signal_fx::fx_datamosh(&frame, 32, 32, 0.7, 12.0, 0.2, Some(&mut hist));
        assert_eq!(mosh.len(), frame.len());
    }
}
