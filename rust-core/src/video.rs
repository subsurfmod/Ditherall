use crate::config::RenderConfig;
use crate::keyframes::{apply_fade, build_edit_frame_schedule};
use crate::krita::CustomThresholdPattern;
use crate::pipeline::{process_frame_with_ctx, stabilize_temporal};
use crate::render_core::RenderContext;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoInfo {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub fps_rational: String,
    pub duration_sec: f64,
    pub total_frames: u32,
    pub has_audio: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoExportOptions {
    pub output_path: String,
    /// "mp4_nvenc", "mp4_x264", "gif", "webp", "png_seq"
    pub format: String,
    pub crf: u32,
    pub start_frame: u32,
    pub end_frame: u32, // 0 = until end
    pub keep_audio: bool,
    pub scale_width: u32,   // 0 = source/project width
    pub export_width: u32,  // 0 = match project width
    pub export_height: u32, // 0 = match project height
    pub export_fps: f64,    // 0.0 = match project fps
    /// Framing mode when target resolution differs: "fit" | "fill" | "crop" | "stretch"
    pub fit_mode: String,
    /// Resampling filter when scaling: "smooth" | "nearest"
    pub sampling: String,
    /// When true, empty canvas areas stay transparent `[0, 0, 0, 0]` for alpha-capable codecs/sequences
    pub transparent_background: bool,
}

impl Default for VideoExportOptions {
    fn default() -> Self {
        Self {
            output_path: "output_dithered.mp4".to_string(),
            format: "mp4_nvenc".to_string(),
            crf: 18,
            start_frame: 0,
            end_frame: 0,
            keep_audio: true,
            scale_width: 0,
            export_width: 0,
            export_height: 0,
            export_fps: 0.0,
            fit_mode: "fit".to_string(),
            sampling: "smooth".to_string(),
            transparent_background: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RenderJobStatus {
    pub active: bool,
    pub done: bool,
    pub cancelled: bool,
    pub current_frame: u32,
    pub total_frames: u32,
    pub fps: f32,
    pub output_path: String,
    pub error: String,
}

pub struct VideoRenderHandle {
    pub cancel_flag: Arc<AtomicBool>,
    pub current_frame: Arc<AtomicU32>,
    pub total_frames: Arc<AtomicU32>,
    pub done_flag: Arc<AtomicBool>,
    pub error_msg: Arc<Mutex<String>>,
    pub start_time: std::time::Instant,
    pub output_path: String,
}

impl VideoRenderHandle {
    pub fn status(&self) -> RenderJobStatus {
        let cur = self.current_frame.load(Ordering::Relaxed);
        let tot = self.total_frames.load(Ordering::Relaxed);
        let done = self.done_flag.load(Ordering::Relaxed);
        let cancelled = self.cancel_flag.load(Ordering::Relaxed);
        let elapsed = self.start_time.elapsed().as_secs_f32().max(0.01);
        let err = self.error_msg.lock().map(|g| g.clone()).unwrap_or_default();
        RenderJobStatus {
            active: !done,
            done,
            cancelled,
            current_frame: cur,
            total_frames: tot,
            fps: cur as f32 / elapsed,
            output_path: self.output_path.clone(),
            error: err,
        }
    }
}

/// Spawn a host system tool (`ffmpeg`/`ffprobe`) with AppImage's bundled `LD_LIBRARY_PATH`
/// stripped so bundled distro libraries (e.g. Debian 13 `libmpg123`) never break host binaries!
static CUSTOM_TOOL_PATHS: std::sync::OnceLock<std::sync::RwLock<(String, String)>> =
    std::sync::OnceLock::new();

pub fn set_custom_tool_paths(ffmpeg_path: &str, ffprobe_path: &str) {
    let lock = CUSTOM_TOOL_PATHS.get_or_init(|| std::sync::RwLock::new((String::new(), String::new())));
    if let Ok(mut guard) = lock.write() {
        guard.0 = ffmpeg_path.trim().to_string();
        guard.1 = ffprobe_path.trim().to_string();
    }
}

pub fn resolve_tool_binary(program: &str) -> String {
    if let Some(lock) = CUSTOM_TOOL_PATHS.get() {
        if let Ok(guard) = lock.read() {
            if program == "ffmpeg" && !guard.0.is_empty() {
                return guard.0.clone();
            }
            if program == "ffprobe" && !guard.1.is_empty() {
                return guard.1.clone();
            }
        }
    }
    program.to_string()
}

pub fn probe_ffmpeg_info() -> (String, Vec<String>) {
    let ver = host_command("ffmpeg")
        .arg("-version")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
        .unwrap_or_else(|| "ffmpeg not found".into());
    let encs_raw = host_command("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();
    let mut found = Vec::new();
    for cand in ["h264_nvenc", "hevc_nvenc", "h264_vaapi", "h264_videotoolbox", "libx264", "ffv1", "libwebp_anim"] {
        if encs_raw.contains(cand) {
            found.push(cand.to_string());
        }
    }
    (ver, found)
}

pub fn host_command(program: &str) -> Command {
    let resolved = resolve_tool_binary(program);
    let mut cmd = Command::new(resolved);
    if let Ok(orig) = std::env::var("UNDITHERED_ORIG_LD_LIBRARY_PATH") {
        if orig.is_empty() {
            cmd.env_remove("LD_LIBRARY_PATH");
        } else {
            cmd.env("LD_LIBRARY_PATH", orig);
        }
    } else if let Ok(appdir) = std::env::var("APPDIR") {
        if let Ok(cur) = std::env::var("LD_LIBRARY_PATH") {
            let kept: Vec<&str> = cur
                .split(':')
                .filter(|p| !p.is_empty() && !p.starts_with(&appdir))
                .collect();
            if kept.is_empty() {
                cmd.env_remove("LD_LIBRARY_PATH");
            } else {
                cmd.env("LD_LIBRARY_PATH", kept.join(":"));
            }
        }
    }
    cmd
}

/// Probe a video file using `ffprobe` to extract resolution, FPS, frame count, and audio presence.
/// Validate that a media path refers to a real local file (prevents FFmpeg URL/protocol SSRF & flag injection).
pub(crate) fn safe_local_media_arg(path: &str) -> Result<String, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || !Path::new(trimmed).exists() {
        return Err(format!("Media file not found: '{trimmed}'"));
    }
    if trimmed.starts_with('-') {
        Ok(format!("./{trimmed}"))
    } else {
        Ok(trimmed.to_string())
    }
}

fn safe_output_arg(path: &str) -> String {
    if path.starts_with('-') {
        format!("./{path}")
    } else {
        path.to_string()
    }
}

struct ChildGuard(Option<std::process::Child>);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

struct TempFileGuard(Option<String>);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Drain a child's piped stderr on a tiny background thread so >64 KB logs can never deadlock stdin writes.
fn spawn_stderr_drain(stderr: Option<std::process::ChildStderr>) -> Option<std::thread::JoinHandle<String>> {
    stderr.map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        })
    })
}

fn is_gif_path(path: &str) -> bool {
    path.trim().to_ascii_lowercase().ends_with(".gif")
}

fn build_video_vf(info: &VideoInfo, pw: u32, ph: u32) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    // Variable-delay GIFs have r_frame_rate=100/1; lock rawvideo decode to probed avg fps so
    // FFmpeg doesn't duplicate every frame 8x into a frozen 100fps stream!
    if is_gif_path(&info.path) {
        let rate = if !info.fps_rational.is_empty() && info.fps_rational != "0/0" {
            info.fps_rational.clone()
        } else {
            format!("{:.6}", info.fps.clamp(1.0, 60.0))
        };
        parts.push(format!("fps={rate}"));
    }
    if pw != info.width || ph != info.height {
        parts.push(format!("scale={}:{}", pw, ph));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(","))
    }
}

/// Minimal 93-byte valid 1-frame 256x256 H.264 Main Profile (yuv420p) Annex-B IDR bitstream.
/// Used once per process to verify hardware decode backends end-to-end (`-hwaccel <be>` -> `rawvideo rgba`)
/// without requiring any encoder to be compiled into FFmpeg or writing temporary files.
const PROBE_H264_256X256: &[u8] = &[
    0x00, 0x00, 0x00, 0x01, 0x67, 0x4d, 0x40, 0x1f, 0xda, 0x04, 0x02, 0x1b, 0x01, 0x10, 0x00, 0x00,
    0x03, 0x00, 0x10, 0x00, 0x00, 0x03, 0x03, 0x28, 0xf1, 0x83, 0x2a, 0x00, 0x00, 0x00, 0x01, 0x68,
    0xef, 0x0f, 0x2c, 0x80, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x0a, 0xff, 0xfe, 0xf6, 0x73, 0x7c,
    0x0a, 0x6b, 0x6d, 0xb0, 0x95, 0x2e, 0x05, 0x76, 0xf7, 0x66, 0xa3, 0xe5, 0xd0, 0x92, 0xe5, 0xfb,
    0x10, 0x60, 0xfa, 0xe2, 0x76, 0x0f, 0x47, 0xfd, 0x8f, 0xb7, 0x65, 0x59, 0x98, 0x6e, 0x80, 0x00,
    0x01, 0x46, 0x02, 0x83, 0x88, 0x18, 0x0a, 0xe7, 0x24, 0x4d, 0xfa, 0xfc, 0x95,
];

#[derive(Clone)]
struct CachedStreamCodec {
    codec_name: String,
    pix_fmt: String,
    sw_only: bool,
}

fn stream_codec_cache() -> &'static Mutex<HashMap<String, CachedStreamCodec>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedStreamCodec>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn record_stream_codec(path: &str, codec_name: &str, pix_fmt: &str) {
    if let Ok(mut map) = stream_codec_cache().lock() {
        if map.len() > 512 {
            map.clear();
        }
        let sw_only = map.get(path).map(|e| e.sw_only).unwrap_or(false);
        map.insert(
            path.to_string(),
            CachedStreamCodec {
                codec_name: codec_name.to_ascii_lowercase(),
                pix_fmt: pix_fmt.to_ascii_lowercase(),
                sw_only,
            },
        );
    }
}

fn mark_hwdec_unsupported(path: &str) {
    if let Ok(mut map) = stream_codec_cache().lock() {
        if map.len() > 512 {
            map.clear();
        }
        let entry = map.entry(path.to_string()).or_insert_with(|| CachedStreamCodec {
            codec_name: String::new(),
            pix_fmt: String::new(),
            sw_only: true,
        });
        entry.sw_only = true;
    }
}

/// Probe and cache the best working cross-vendor FFmpeg hardware video decode backend
/// for this host OS/GPU (`videotoolbox` on macOS; `d3d11va`/`cuda`/`qsv` on Windows;
/// `cuda`/`vaapi`/`vulkan` on Linux). Verifies the exact decode-to-raw-RGBA path so
/// missing/broken drivers fall through cleanly to the next backend or CPU software decode.
pub fn detect_hwaccel_decode() -> Option<&'static str> {
    static HW_DEC_CACHED: OnceLock<Option<&'static str>> = OnceLock::new();
    *HW_DEC_CACHED.get_or_init(|| {
        if std::env::var("UNDITHERED_DISABLE_HWDEC")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        {
            return None;
        }

        #[cfg(target_os = "macos")]
        const CANDIDATES: &[&str] = &["videotoolbox"];
        #[cfg(target_os = "windows")]
        const CANDIDATES: &[&str] = &["d3d11va", "cuda", "qsv"];
        #[cfg(target_os = "linux")]
        const CANDIDATES: &[&str] = &["cuda", "vaapi", "vulkan"];
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        const CANDIDATES: &[&str] = &[];

        if CANDIDATES.is_empty() {
            return None;
        }

        let listed_out = host_command("ffmpeg")
            .args(["-v", "error", "-hwaccels"])
            .output()
            .ok()?;
        if !listed_out.status.success() {
            return None;
        }
        let listed: HashSet<String> = String::from_utf8_lossy(&listed_out.stdout)
            .lines()
            .map(|l| l.trim().to_ascii_lowercase())
            .filter(|l| !l.is_empty())
            .collect();

        let expected_rgba = 256usize * 256 * 4;
        for &cand in CANDIDATES {
            if !listed.contains(cand) {
                continue;
            }
            let Ok(mut child) = host_command("ffmpeg")
                .args([
                    "-v", "error",
                    "-hwaccel", cand,
                    "-f", "h264",
                    "-i", "pipe:0",
                    "-frames:v", "1",
                    "-f", "rawvideo",
                    "-pix_fmt", "rgba",
                    "pipe:1",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
            else {
                continue;
            };
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(PROBE_H264_256X256);
            }
            let Ok(out) = child.wait_with_output() else {
                continue;
            };
            // Require clean exit, full RGBA frame, and empty error stderr so silent
            // hwaccel-to-SW fallback (e.g. missing VAAPI/Vulkan codec support) is rejected.
            if out.status.success()
                && out.stdout.len() == expected_rgba
                && out.stderr.iter().all(|b| b.is_ascii_whitespace())
            {
                return Some(cand);
            }
        }
        None
    })
}

/// Alias for `detect_hwaccel_decode()` returning the cached hardware decoder backend if available.
pub fn probe_hw_decoder() -> Option<&'static str> {
    detect_hwaccel_decode()
}

fn is_hwdec_container(path: &str) -> bool {
    let Some(ext) = Path::new(path.trim()).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mp4" | "mkv" | "mov" | "webm" | "m4v" | "ts" | "avi"
    )
}

fn hw_decoder_for_video(info: &VideoInfo) -> Option<&'static str> {
    // NEVER enable hardware decode on GIFs, still images, or image sequences.
    if is_gif_path(&info.path) || !is_hwdec_container(&info.path) {
        return None;
    }
    if let Ok(map) = stream_codec_cache().lock() {
        if let Some(entry) = map.get(&info.path) {
            if entry.sw_only {
                return None;
            }
            if !entry.codec_name.is_empty() {
                let supported_codec = matches!(
                    entry.codec_name.as_str(),
                    "h264" | "hevc" | "vp9" | "av1" | "mpeg2video" | "mpeg2"
                );
                if !supported_codec {
                    return None;
                }
            }
            if !entry.pix_fmt.is_empty() {
                let pf = entry.pix_fmt.as_str();
                if entry.codec_name == "h264" {
                    // Most hardware H.264 decoders only support 8-bit 4:2:0 (yuv420p/nv12).
                    if !matches!(pf, "yuv420p" | "yuvj420p" | "nv12") {
                        return None;
                    }
                } else if pf.starts_with("rgb")
                    || pf.starts_with("bgr")
                    || pf.starts_with("gbr")
                    || pf.contains("yuva")
                    || pf.starts_with("pal")
                    || pf.starts_with("gray")
                    || pf.starts_with("yuv444")
                {
                    return None;
                }
            }
        }
    }
    detect_hwaccel_decode()
}

pub fn probe_video(path: &str) -> Result<VideoInfo, String> {
    let safe_path = safe_local_media_arg(path)?;
    let is_gif = is_gif_path(path);
    let out = host_command("ffprobe")
        .args([
            "-v", "error",
            "-print_format", "json",
            "-show_format",
            "-show_streams",
            "--",
            &safe_path,
        ])
        .output()
        .map_err(|e| format!("Failed to run ffprobe: {e}"))?;

    if !out.status.success() {
        return Err(format!(
            "ffprobe failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }

    let val: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("Invalid ffprobe JSON: {e}"))?;

    let streams = val["streams"]
        .as_array()
        .ok_or_else(|| "No streams found in media file".to_string())?;

    let mut width = 0u32;
    let mut height = 0u32;
    let mut fps = if is_gif { 10.0f64 } else { 30.0f64 };
    let mut fps_rational = if is_gif { "10/1".to_string() } else { "30/1".to_string() };
    let mut has_explicit_fps = false;
    let mut video_duration_sec = 0.0f64;
    let mut nb_frames = 0u32;
    let mut has_audio = false;
    let mut found_video = false;
    let mut codec_name = String::new();
    let mut pix_fmt = String::new();

    for s in streams {
        let codec_type = s["codec_type"].as_str().unwrap_or("");
        if codec_type == "video" && !found_video {
            found_video = true;
            width = s["width"].as_u64().unwrap_or(0) as u32;
            height = s["height"].as_u64().unwrap_or(0) as u32;
            if let Some(cn) = s["codec_name"].as_str() {
                codec_name = cn.to_string();
            }
            if let Some(pf) = s["pix_fmt"].as_str() {
                pix_fmt = pf.to_string();
            }
            let avg_rate = s["avg_frame_rate"]
                .as_str()
                .filter(|r| !r.is_empty() && *r != "0/0");
            let r_rate = s["r_frame_rate"]
                .as_str()
                .filter(|r| !r.is_empty() && *r != "0/0");
            // On GIFs, `r_frame_rate` is often the 100/1 centisecond timebase, not real playback FPS.
            let rate_cand = avg_rate.or_else(|| {
                if is_gif && r_rate == Some("100/1") {
                    None
                } else {
                    r_rate
                }
            });
            if let Some(rate_str) = rate_cand {
                if let Some(parsed) = parse_fraction(rate_str) {
                    if parsed.is_finite() && parsed > 0.1 && parsed <= 240.0 {
                        fps = parsed;
                        fps_rational = rate_str.to_string();
                        has_explicit_fps = true;
                    }
                }
            }
            if let Some(vd) = s["duration"].as_str().and_then(|x| x.parse::<f64>().ok()) {
                if vd.is_finite() && vd > 0.0 && vd < 86_400.0 * 30.0 {
                    video_duration_sec = vd;
                }
            }
            if let Some(nf) = s["nb_frames"].as_str().and_then(|x| x.parse::<u32>().ok()) {
                nb_frames = nf;
            }
        } else if codec_type == "audio" {
            has_audio = true;
        }
    }

    if !found_video || width == 0 || height == 0 {
        return Err("No valid video stream found".to_string());
    }

    let format_duration_sec = val["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|d| d.is_finite() && *d > 0.0 && *d < 86_400.0 * 30.0)
        .unwrap_or(0.0);
    // Prefer exact video stream duration so audio tail doesn't overshoot total video frames
    let mut duration_sec = if video_duration_sec > 0.0 {
        video_duration_sec
    } else {
        format_duration_sec
    };

    // Fallback packet count for headerless GIF/WebM streams where ffprobe omits nb_frames & duration
    if nb_frames == 0 && duration_sec <= 0.0 {
        if let Ok(cnt_out) = host_command("ffprobe")
            .args([
                "-v", "error",
                "-select_streams", "v:0",
                "-count_packets",
                "-show_entries", "stream=nb_read_packets,duration",
                "-print_format", "json",
                "--",
                &safe_path,
            ])
            .output()
        {
            if cnt_out.status.success() {
                if let Ok(cv) = serde_json::from_slice::<serde_json::Value>(&cnt_out.stdout) {
                    if let Some(s0) = cv["streams"].as_array().and_then(|a| a.first()) {
                        if let Some(np) = s0["nb_read_packets"].as_str().and_then(|x| x.parse::<u32>().ok()) {
                            nb_frames = np;
                        }
                        if duration_sec <= 0.0 {
                            if let Some(d) = s0["duration"].as_str().and_then(|x| x.parse::<f64>().ok()) {
                                if d.is_finite() && d > 0.0 {
                                    duration_sec = d;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if is_gif && !has_explicit_fps && nb_frames > 1 && duration_sec > 0.0 {
        fps = (nb_frames as f64 / duration_sec).clamp(1.0, 60.0);
        let num = (fps * 100.0).round().max(100.0) as u32;
        fps_rational = format!("{num}/100");
    }

    if nb_frames == 0 && duration_sec > 0.0 {
        nb_frames = (duration_sec * fps).round().max(1.0) as u32;
    }
    if nb_frames == 0 {
        nb_frames = 1;
    }
    if duration_sec <= 0.0 {
        duration_sec = nb_frames as f64 / fps.max(1.0);
    }

    if !codec_name.is_empty() {
        record_stream_codec(path, &codec_name, &pix_fmt);
    }

    Ok(VideoInfo {
        path: path.to_string(),
        width,
        height,
        fps,
        fps_rational,
        duration_sec,
        total_frames: nb_frames,
        has_audio,
    })
}

fn parse_fraction(s: &str) -> Option<f64> {
    if let Some((num, den)) = s.split_once('/') {
        let n = num.parse::<f64>().ok()?;
        let d = den.parse::<f64>().ok()?;
        if d > 0.0 { Some(n / d) } else { None }
    } else {
        s.parse::<f64>().ok()
    }
}

struct PreviewRingSlot {
    frame_idx: Option<u32>,
    data: Vec<u8>,
}

struct HwFallbackSpec {
    info: VideoInfo,
    start_frame: u32,
    max_preview_width: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadFrameStatus {
    Complete,
    CleanEof,
    PartialEof,
}

/// Persistent FFmpeg rawvideo stream for ultra-fast (<1 ms/frame) sequential live playback
/// and exact frame-by-frame stepping in Love2D.
/// Uses bounded ring-slot buffer reuse (zero per-frame scratch alloc/free churn) and optional
/// cross-vendor hardware decoding with seamless frame-0 CPU software fallback.
pub struct PreviewStream {
    child: Option<std::process::Child>,
    stdout: Option<std::process::ChildStdout>,
    pub width: u32,
    pub height: u32,
    pub next_frame_idx: u32,
    ring: Vec<PreviewRingSlot>,
    ring_cap: usize,
    ring_cursor: usize,
    hw_fallback: Option<HwFallbackSpec>,
}

impl PreviewStream {
    pub fn open(info: &VideoInfo, start_frame: u32, max_preview_width: u32) -> Result<Self, String> {
        let hw = hw_decoder_for_video(info);
        match Self::open_internal(info, start_frame, max_preview_width, hw) {
            Ok(s) => Ok(s),
            Err(_) if hw.is_some() => {
                mark_hwdec_unsupported(&info.path);
                Self::open_internal(info, start_frame, max_preview_width, None)
            }
            Err(e) => Err(e),
        }
    }

    fn open_internal(
        info: &VideoInfo,
        start_frame: u32,
        max_preview_width: u32,
        hwaccel: Option<&str>,
    ) -> Result<Self, String> {
        let (pw, ph) = preview_dims(info, max_preview_width);
        let ts = (start_frame as f64) / info.fps.max(1.0);
        let safe_path = safe_local_media_arg(&info.path)?;
        let is_gif = is_gif_path(&info.path);
        let mut args = vec!["-v".to_string(), "error".to_string()];
        if is_gif {
            // Decode GIF from frame 0 before seeking so delta/transparent disposal frames stay intact
            args.push("-i".to_string());
            args.push(safe_path);
            if start_frame > 0 {
                args.push("-ss".to_string());
                args.push(format!("{:.6}", ts));
            }
        } else {
            if let Some(hw) = hwaccel {
                args.push("-hwaccel".to_string());
                args.push(hw.to_string());
            }
            args.push("-ss".to_string());
            args.push(format!("{:.6}", ts));
            args.push("-i".to_string());
            args.push(safe_path);
        }
        if let Some(vf) = build_video_vf(info, pw, ph) {
            args.push("-vf".to_string());
            args.push(vf);
        }
        args.extend([
            "-f".to_string(),
            "rawvideo".to_string(),
            "-pix_fmt".to_string(),
            "rgba".to_string(),
            "pipe:1".to_string(),
        ]);
        let mut child = host_command("ffmpeg")
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to spawn preview stream: {e}"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Failed to capture preview stdout".to_string())?;
        // Bounded ring cache: 4 frames for <=4 MiB frames (GIF/preview), 2 for 1080p, 1 for 4K+.
        let frame_bytes = (pw as usize).saturating_mul(ph as usize).saturating_mul(4);
        let ring_cap = if frame_bytes <= 4 * 1024 * 1024 {
            4
        } else if frame_bytes <= 10 * 1024 * 1024 {
            2
        } else {
            1
        };
        Ok(Self {
            child: Some(child),
            stdout: Some(stdout),
            width: pw,
            height: ph,
            next_frame_idx: start_frame,
            ring: Vec::with_capacity(ring_cap),
            ring_cap,
            ring_cursor: 0,
            hw_fallback: if hwaccel.is_some() && !is_gif {
                Some(HwFallbackSpec {
                    info: info.clone(),
                    start_frame,
                    max_preview_width,
                })
            } else {
                None
            },
        })
    }

    pub fn cached_frame(&self, frame_idx: u32) -> Option<(Vec<u8>, u32, u32)> {
        self.ring
            .iter()
            .find(|slot| slot.frame_idx == Some(frame_idx))
            .map(|slot| (slot.data.clone(), self.width, self.height))
    }

    fn acquire_ring_slot(&mut self, len: usize) -> usize {
        if let Some(empty_idx) = self.ring.iter().position(|s| s.frame_idx.is_none()) {
            if self.ring[empty_idx].data.len() != len {
                self.ring[empty_idx].data.resize(len, 0);
            }
            return empty_idx;
        }
        if self.ring.len() < self.ring_cap {
            let idx = self.ring.len();
            self.ring.push(PreviewRingSlot {
                frame_idx: None,
                data: vec![0u8; len],
            });
            idx
        } else {
            let idx = self.ring_cursor;
            if self.ring[idx].data.len() != len {
                self.ring[idx].data.resize(len, 0);
            }
            idx
        }
    }

    fn commit_ring_slot(&mut self, slot_idx: usize) -> Vec<u8> {
        let fidx = self.next_frame_idx;
        self.next_frame_idx += 1;
        self.ring[slot_idx].frame_idx = Some(fidx);
        if self.ring.len() == self.ring_cap {
            self.ring_cursor = (slot_idx + 1) % self.ring_cap;
        }
        self.ring[slot_idx].data.clone()
    }

    fn kill_and_reap_child(&mut self) -> Option<std::process::ExitStatus> {
        drop(self.stdout.take());
        if let Some(mut c) = self.child.take() {
            if let Ok(Some(st)) = c.try_wait() {
                return Some(st);
            }
            let _ = c.kill();
            return c.wait().ok();
        }
        None
    }

    pub fn read_next(&mut self) -> Result<Option<Vec<u8>>, String> {
        if self.width == 0 || self.height == 0 {
            return Err("Invalid zero-dimension preview stream".into());
        }
        let len = (self.width as usize) * (self.height as usize) * 4;
        let slot_idx = self.acquire_ring_slot(len);

        let first_res = {
            let stdout = self
                .stdout
                .as_mut()
                .ok_or_else(|| "Preview stream stdout already closed".to_string())?;
            read_frame_exact(stdout, &mut self.ring[slot_idx].data)
        };

        match first_res {
            Ok(ReadFrameStatus::Complete) => {
                // Frame 0 succeeded: drop any fallback metadata immediately.
                self.hw_fallback = None;
                Ok(Some(self.commit_ring_slot(slot_idx)))
            }
            Ok(ReadFrameStatus::CleanEof) => {
                // 0 bytes written into slot -> preserve any previously cached frame in this slot.
                if let Some(spec) = self.hw_fallback.take() {
                    return self.retry_frame0_software(spec, slot_idx);
                }
                Ok(None)
            }
            Ok(ReadFrameStatus::PartialEof) => {
                self.ring[slot_idx].frame_idx = None;
                if let Some(spec) = self.hw_fallback.take() {
                    return self.retry_frame0_software(spec, slot_idx);
                }
                Ok(None)
            }
            Err(e) => {
                self.ring[slot_idx].frame_idx = None;
                if let Some(spec) = self.hw_fallback.take() {
                    return self.retry_frame0_software(spec, slot_idx);
                }
                Err(e)
            }
        }
    }

    fn retry_frame0_software(
        &mut self,
        spec: HwFallbackSpec,
        slot_idx: usize,
    ) -> Result<Option<Vec<u8>>, String> {
        let _old_status = self.kill_and_reap_child();
        let mut sw = Self::open_internal(&spec.info, spec.start_frame, spec.max_preview_width, None)?;
        self.child = sw.child.take();
        self.stdout = sw.stdout.take();
        let res = {
            let stdout = self
                .stdout
                .as_mut()
                .ok_or_else(|| "Software fallback stdout missing".to_string())?;
            read_frame_exact(stdout, &mut self.ring[slot_idx].data)
        };
        match res {
            Ok(ReadFrameStatus::Complete) => {
                // Software succeeded where hwaccel yielded 0 frames -> blacklist file from hwaccel.
                mark_hwdec_unsupported(&spec.info.path);
                Ok(Some(self.commit_ring_slot(slot_idx)))
            }
            Ok(ReadFrameStatus::CleanEof) => Ok(None),
            Ok(ReadFrameStatus::PartialEof) => {
                self.ring[slot_idx].frame_idx = None;
                Ok(None)
            }
            Err(e) => {
                self.ring[slot_idx].frame_idx = None;
                Err(e)
            }
        }
    }
}

impl Drop for PreviewStream {
    fn drop(&mut self) {
        let _ = self.kill_and_reap_child();
    }
}

fn preview_dims(info: &VideoInfo, max_preview_width: u32) -> (u32, u32) {
    if max_preview_width > 0 && info.width > max_preview_width {
        let nw = (max_preview_width / 2).max(1) * 2;
        let nh = (((info.height as f64 * nw as f64 / info.width as f64).round() as u32) / 2).max(1) * 2;
        (nw, nh)
    } else {
        (info.width, info.height)
    }
}

/// Fast single-frame decode at `frame_idx` for responsive interactive scrubbing in Love2D.
/// Automatically falls back to `-sseof -0.15` if seeking right at the final frame returns EOF.
pub fn decode_video_frame(
    info: &VideoInfo,
    frame_idx: u32,
    max_preview_width: u32,
) -> Result<(Vec<u8>, u32, u32), String> {
    if info.width == 0 || info.height == 0 {
        return Err("Cannot decode frame from zero-dimension video".into());
    }
    let safe_path = safe_local_media_arg(&info.path)?;
    let clamped = frame_idx.min(info.total_frames.saturating_sub(1));
    let ts = (clamped as f64) / info.fps.max(1.0);
    let (pw, ph) = preview_dims(info, max_preview_width);
    let expected = (pw as usize) * (ph as usize) * 4;
    if expected == 0 {
        return Err("Invalid zero-byte preview dimensions".into());
    }

    let is_gif = is_gif_path(&info.path);
    let run_decode = |seek_flag: &str, seek_val: String| -> Result<Vec<u8>, String> {
        let mut args = vec!["-v".to_string(), "error".to_string()];
        if is_gif && seek_flag == "-ss" {
            args.push("-i".to_string());
            args.push(safe_path.clone());
            if clamped > 0 {
                args.push("-ss".to_string());
                args.push(seek_val);
            }
        } else {
            args.push(seek_flag.to_string());
            args.push(seek_val);
            args.push("-i".to_string());
            args.push(safe_path.clone());
        }
        args.push("-frames:v".to_string());
        args.push("1".to_string());
        if let Some(vf) = build_video_vf(info, pw, ph) {
            args.push("-vf".to_string());
            args.push(vf);
        }
        args.extend([
            "-f".to_string(),
            "rawvideo".to_string(),
            "-pix_fmt".to_string(),
            "rgba".to_string(),
            "pipe:1".to_string(),
        ]);
        let out = host_command("ffmpeg")
            .args(&args)
            .output()
            .map_err(|e| format!("ffmpeg decode failed: {e}"))?;
        if !out.status.success() && out.stdout.len() < expected {
            return Err(format!(
                "ffmpeg decode failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(out.stdout)
    };

    let bytes = run_decode("-ss", format!("{:.6}", ts))?;
    if bytes.len() >= expected {
        return Ok((bytes[..expected].to_vec(), pw, ph));
    }

    // Fallback for final-frame overshoot on containers with shorter video stream than duration
    let tail_bytes = run_decode("-sseof", "-0.15".to_string())?;
    if tail_bytes.len() >= expected {
        return Ok((tail_bytes[..expected].to_vec(), pw, ph));
    }

    Err(format!(
        "ffmpeg returned {} bytes at frame {}, expected {}",
        bytes.len(),
        clamped,
        expected
    ))
}

/// Probe whether NVIDIA NVENC `h264_nvenc` is working on this machine (cached once per process).
pub fn nvenc_available() -> bool {
    static NVENC_CACHED: OnceLock<bool> = OnceLock::new();
    *NVENC_CACHED.get_or_init(|| {
        let status = host_command("ffmpeg")
            .args([
                "-v", "error",
                "-f", "lavfi",
                "-i", "color=c=black:s=256x256:d=0.1:r=30",
                "-c:v", "h264_nvenc",
                "-f", "null",
                "-",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        matches!(status, Ok(s) if s.success())
    })
}

fn probe_vaapi_h264_device() -> Option<&'static str> {
    static VAAPI_DEVICE_CACHED: OnceLock<Option<&'static str>> = OnceLock::new();
    *VAAPI_DEVICE_CACHED.get_or_init(|| {
        for dev in ["/dev/dri/renderD128", "/dev/dri/renderD129"] {
            if !Path::new(dev).exists() {
                continue;
            }
            let status = host_command("ffmpeg")
                .args([
                    "-v", "error",
                    "-vaapi_device", dev,
                    "-f", "lavfi",
                    "-i", "color=c=black:s=256x256:d=0.1:r=30",
                    "-vf", "format=nv12,hwupload",
                    "-c:v", "h264_vaapi",
                    "-qp", "18",
                    "-f", "null",
                    "-",
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if matches!(status, Ok(s) if s.success()) {
                return Some(dev);
            }
        }
        None
    })
}

/// Probe and cache the best working cross-vendor hardware H.264 encoder for this host OS/GPU
/// (`h264_videotoolbox` on macOS; `h264_nvenc`/`h264_amf`/`h264_qsv` on Windows;
/// `h264_nvenc`/`h264_vaapi`/`h264_qsv`/`h264_amf` on Linux), returning `None` to fall back to `libx264`.
pub fn detect_hw_h264_encoder() -> Option<&'static str> {
    static HW_ENC_CACHED: OnceLock<Option<&'static str>> = OnceLock::new();
    *HW_ENC_CACHED.get_or_init(|| {
        if std::env::var("UNDITHERED_DISABLE_HWENC")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        {
            return None;
        }

        #[cfg(target_os = "macos")]
        const CANDIDATES: &[&str] = &["h264_videotoolbox"];
        #[cfg(target_os = "windows")]
        const CANDIDATES: &[&str] = &["h264_nvenc", "h264_amf", "h264_qsv"];
        #[cfg(target_os = "linux")]
        const CANDIDATES: &[&str] = &["h264_nvenc", "h264_vaapi", "h264_qsv", "h264_amf"];
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        const CANDIDATES: &[&str] = &[];

        if CANDIDATES.is_empty() {
            return None;
        }

        let mut compiled = HashSet::new();
        if let Ok(out) = host_command("ffmpeg")
            .args(["-v", "error", "-encoders"])
            .output()
        {
            if out.status.success() {
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    if let Some(name) = line.split_whitespace().nth(1) {
                        compiled.insert(name.to_ascii_lowercase());
                    }
                }
            }
        }

        for &cand in CANDIDATES {
            if !compiled.is_empty() && !compiled.contains(cand) {
                continue;
            }
            let works = match cand {
                "h264_nvenc" => nvenc_available(),
                "h264_vaapi" => probe_vaapi_h264_device().is_some(),
                "h264_videotoolbox" => matches!(
                    host_command("ffmpeg")
                        .args([
                            "-v", "error",
                            "-f", "lavfi",
                            "-i", "color=c=black:s=256x256:d=0.1:r=30",
                            "-c:v", "h264_videotoolbox",
                            "-q:v", "65",
                            "-pix_fmt", "yuv420p",
                            "-f", "null",
                            "-",
                        ])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status(),
                    Ok(s) if s.success()
                ),
                "h264_amf" => matches!(
                    host_command("ffmpeg")
                        .args([
                            "-v", "error",
                            "-f", "lavfi",
                            "-i", "color=c=black:s=256x256:d=0.1:r=30",
                            "-c:v", "h264_amf",
                            "-rc", "cqp",
                            "-qp_i", "18",
                            "-qp_p", "18",
                            "-pix_fmt", "yuv420p",
                            "-f", "null",
                            "-",
                        ])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status(),
                    Ok(s) if s.success()
                ),
                "h264_qsv" => matches!(
                    host_command("ffmpeg")
                        .args([
                            "-v", "error",
                            "-f", "lavfi",
                            "-i", "color=c=black:s=256x256:d=0.1:r=30",
                            "-c:v", "h264_qsv",
                            "-global_quality", "18",
                            "-pix_fmt", "nv12",
                            "-f", "null",
                            "-",
                        ])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status(),
                    Ok(s) if s.success()
                ),
                _ => false,
            };
            if works {
                return Some(cand);
            }
        }
        None
    })
}

fn prepend_hw_h264_input_args(enc_args: &mut Vec<String>, hw_enc: Option<&str>) {
    if hw_enc == Some("h264_vaapi") {
        if let Some(dev) = probe_vaapi_h264_device() {
            enc_args.push("-vaapi_device".to_string());
            enc_args.push(dev.to_string());
        }
    }
}

fn append_h264_encoder_args(
    enc_args: &mut Vec<String>,
    hw_enc: Option<&str>,
    out_w: u32,
    out_h: u32,
    enc_w: u32,
    enc_h: u32,
    crf: u32,
) {
    let q = crf.clamp(10, 40);
    let needs_scale = enc_w != out_w || enc_h != out_h;
    match hw_enc {
        Some("h264_vaapi") => {
            let vf = if needs_scale {
                format!("scale={}:{}:flags=neighbor,format=nv12,hwupload", enc_w, enc_h)
            } else {
                "format=nv12,hwupload".to_string()
            };
            enc_args.extend([
                "-vf".to_string(),
                vf,
                "-c:v".to_string(),
                "h264_vaapi".to_string(),
                "-qp".to_string(),
                q.to_string(),
            ]);
        }
        Some("h264_nvenc") => {
            if needs_scale {
                enc_args.push("-vf".to_string());
                enc_args.push(format!("scale={}:{}:flags=neighbor", enc_w, enc_h));
            }
            enc_args.extend([
                "-c:v".to_string(),
                "h264_nvenc".to_string(),
                "-preset".to_string(),
                "p4".to_string(),
                "-cq".to_string(),
                q.to_string(),
                "-pix_fmt".to_string(),
                "yuv420p".to_string(),
            ]);
        }
        Some("h264_videotoolbox") => {
            if needs_scale {
                enc_args.push("-vf".to_string());
                enc_args.push(format!("scale={}:{}:flags=neighbor", enc_w, enc_h));
            }
            let vt_q = ((100.0 - (q as f32) * 1.65).round() as u32).clamp(35, 90);
            enc_args.extend([
                "-c:v".to_string(),
                "h264_videotoolbox".to_string(),
                "-q:v".to_string(),
                vt_q.to_string(),
                "-pix_fmt".to_string(),
                "yuv420p".to_string(),
            ]);
        }
        Some("h264_amf") => {
            if needs_scale {
                enc_args.push("-vf".to_string());
                enc_args.push(format!("scale={}:{}:flags=neighbor", enc_w, enc_h));
            }
            enc_args.extend([
                "-c:v".to_string(),
                "h264_amf".to_string(),
                "-quality".to_string(),
                "balanced".to_string(),
                "-rc".to_string(),
                "cqp".to_string(),
                "-qp_i".to_string(),
                q.to_string(),
                "-qp_p".to_string(),
                q.to_string(),
                "-pix_fmt".to_string(),
                "yuv420p".to_string(),
            ]);
        }
        Some("h264_qsv") => {
            if needs_scale {
                enc_args.push("-vf".to_string());
                enc_args.push(format!("scale={}:{}:flags=neighbor", enc_w, enc_h));
            }
            enc_args.extend([
                "-c:v".to_string(),
                "h264_qsv".to_string(),
                "-preset".to_string(),
                "medium".to_string(),
                "-global_quality".to_string(),
                q.to_string(),
                "-pix_fmt".to_string(),
                "nv12".to_string(),
            ]);
        }
        _ => {
            if needs_scale {
                enc_args.push("-vf".to_string());
                enc_args.push(format!("scale={}:{}:flags=neighbor", enc_w, enc_h));
            }
            enc_args.extend([
                "-c:v".to_string(),
                "libx264".to_string(),
                "-preset".to_string(),
                "fast".to_string(),
                "-crf".to_string(),
                q.to_string(),
                "-pix_fmt".to_string(),
                "yuv420p".to_string(),
            ]);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_linear_video_decoder(
    info: &VideoInfo,
    safe_in_path: &str,
    start_f: u32,
    start_ts: f64,
    src_span_frames: u32,
    dec_w: u32,
    dec_h: u32,
    hwaccel: Option<&str>,
) -> Result<(ChildGuard, std::process::ChildStdout), String> {
    let mut dec_args = vec!["-v".to_string(), "error".to_string()];
    if is_gif_path(&info.path) {
        dec_args.push("-i".to_string());
        dec_args.push(safe_in_path.to_string());
        if start_f > 0 {
            dec_args.push("-ss".to_string());
            dec_args.push(format!("{:.6}", start_ts));
        }
    } else {
        if let Some(hw) = hwaccel {
            dec_args.push("-hwaccel".to_string());
            dec_args.push(hw.to_string());
        }
        dec_args.push("-ss".to_string());
        dec_args.push(format!("{:.6}", start_ts));
        dec_args.push("-i".to_string());
        dec_args.push(safe_in_path.to_string());
    }
    dec_args.push("-frames:v".to_string());
    dec_args.push(src_span_frames.to_string());
    if let Some(vf) = build_video_vf(info, dec_w, dec_h) {
        dec_args.push("-vf".to_string());
        dec_args.push(vf);
    }
    dec_args.extend([
        "-f".to_string(),
        "rawvideo".to_string(),
        "-pix_fmt".to_string(),
        "rgba".to_string(),
        "pipe:1".to_string(),
    ]);

    let mut decoder = host_command("ffmpeg")
        .args(&dec_args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to start ffmpeg decoder: {e}"))?;
    let stdout = decoder
        .stdout
        .take()
        .ok_or_else(|| "Failed to capture decoder stdout".to_string())?;
    Ok((ChildGuard(Some(decoder)), stdout))
}

/// Render an entire video (or trimmed range) through the Rust dithering + effects pipeline
/// using batched multi-threaded Rayon frame processing and FFmpeg NVENC/x264/GIF/WebP/PNG-seq output!
pub fn render_video_sync(
    info: &VideoInfo,
    cfg: &RenderConfig,
    opts: &VideoExportOptions,
    custom_pattern: Option<&CustomThresholdPattern>,
    cancel_flag: &AtomicBool,
    progress_frame: &AtomicU32,
    total_frames_out: &AtomicU32,
) -> Result<(), String> {
    let start_f = opts.start_frame.min(info.total_frames.saturating_sub(1));
    if info.width < 2 || info.height < 2 {
        return Err(format!("Video dimensions {}x{} too small to export", info.width, info.height));
    }
    let safe_in_path = safe_local_media_arg(&info.path)?;
    let end_f = if opts.end_frame == 0 || opts.end_frame > info.total_frames {
        info.total_frames
    } else {
        opts.end_frame.max(start_f.saturating_add(1))
    };
    let edit = &cfg.timeline.edit;
    let schedule = build_edit_frame_schedule(start_f, end_f, edit);
    let total_out_frames = schedule.len() as u32;
    let src_span_frames = end_f.saturating_sub(start_f).max(1);
    total_frames_out.store(total_out_frames, Ordering::Relaxed);

    let (dec_w, dec_h) = if opts.scale_width > 0 && opts.scale_width < info.width {
        let nw = (opts.scale_width / 2).max(1) * 2;
        let nh = (((info.height as f64 * nw as f64 / info.width as f64).round() as u32) / 2).max(1) * 2;
        (nw, nh)
    } else {
        (info.width, info.height)
    };

    // Account for crop, rotation, and optional non-upscaled pixel_scale
    let cl = edit.crop_left.clamp(0.0, 0.45);
    let cr = edit.crop_right.clamp(0.0, 0.45);
    let ct = edit.crop_top.clamp(0.0, 0.45);
    let cb = edit.crop_bottom.clamp(0.0, 0.45);
    let x0 = ((dec_w as f32 * cl).round() as u32).min(dec_w.saturating_sub(2));
    let x1 = (dec_w as f32 * (1.0 - cr)).round().clamp((x0 + 2) as f32, dec_w as f32) as u32;
    let y0 = ((dec_h as f32 * ct).round() as u32).min(dec_h.saturating_sub(2));
    let y1 = (dec_h as f32 * (1.0 - cb)).round().clamp((y0 + 2) as f32, dec_h as f32) as u32;
    let crop_w = (x1 - x0).max(2);
    let crop_h = (y1 - y0).max(2);

    let rot = cfg.adjust.rotate_90 & 3;
    let (geo_w, geo_h) = if rot == 1 || rot == 3 {
        (crop_h, crop_w)
    } else {
        (crop_w, crop_h)
    };
    let has_pixel_scale_kf = cfg.timeline.tracks.iter().any(|t| t.param == "adjust.pixel_scale");
    let (out_w, out_h) = if cfg.adjust.upscale_output || cfg.adjust.pixel_scale <= 1 || has_pixel_scale_kf {
        (geo_w, geo_h)
    } else {
        let s = cfg.adjust.pixel_scale.clamp(1, 16);
        ((geo_w / s).max(1), (geo_h / s).max(1))
    };
    // H.264 requires even dimensions
    let enc_w = if opts.format.starts_with("mp4") { (out_w / 2).max(1) * 2 } else { out_w };
    let enc_h = if opts.format.starts_with("mp4") { (out_h / 2).max(1) * 2 } else { out_h };

    let linear_timing = !edit.reverse && edit.cuts.is_empty() && (edit.speed - 1.0).abs() < 1e-3;

    // Only spawn linear FFmpeg decoder when not reversing (avoids orphaned blocked child in reverse mode)
    let start_ts = start_f as f64 / info.fps.max(1.0);
    let mut decoder_guard = ChildGuard(None);
    let mut dec_stdout_opt: Option<std::process::ChildStdout> = None;
    let mut dec_hw: Option<&'static str> = None;
    if !edit.reverse {
        let cand_hw = hw_decoder_for_video(info);
        match spawn_linear_video_decoder(
            info,
            &safe_in_path,
            start_f,
            start_ts,
            src_span_frames,
            dec_w,
            dec_h,
            cand_hw,
        ) {
            Ok((g, s)) => {
                decoder_guard = g;
                dec_stdout_opt = Some(s);
                dec_hw = cand_hw;
            }
            Err(_) if cand_hw.is_some() => {
                mark_hwdec_unsupported(&info.path);
                let (g, s) = spawn_linear_video_decoder(
                    info,
                    &safe_in_path,
                    start_f,
                    start_ts,
                    src_span_frames,
                    dec_w,
                    dec_h,
                    None,
                )?;
                decoder_guard = g;
                dec_stdout_opt = Some(s);
            }
            Err(e) => return Err(e),
        }
    }

    // PNG sequence mode writes directly without encoder process
    let is_png_seq = opts.format == "png_seq";
    let mut encoder_guard = ChildGuard(None);
    let mut enc_stdin_opt = None;
    let mut enc_stderr_handle: Option<std::thread::JoinHandle<String>> = None;

    if is_png_seq {
        let dir = Path::new(&opts.output_path);
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("Failed to create PNG sequence directory: {e}"))?;
    } else {
        let hw_enc = if opts.format == "mp4_nvenc" && enc_w >= 160 && enc_h >= 64 {
            detect_hw_h264_encoder()
        } else {
            None
        };
        let fps_str = if !info.fps_rational.is_empty() && info.fps_rational != "0/0" {
            info.fps_rational.clone()
        } else {
            format!("{:.6}", info.fps)
        };
        let size_str = format!("{}x{}", out_w, out_h);

        let mut enc_args = vec!["-y".to_string(), "-v".to_string(), "error".to_string()];
        prepend_hw_h264_input_args(&mut enc_args, hw_enc);
        enc_args.extend([
            "-f".to_string(),
            "rawvideo".to_string(),
            "-pix_fmt".to_string(),
            "rgba".to_string(),
            "-s".to_string(),
            size_str,
            "-r".to_string(),
            fps_str,
            "-i".to_string(),
            "pipe:0".to_string(),
        ]);

        // Audio passthrough when timing is 1:1 (no reverse/cuts/speed warp)
        let attach_audio = opts.keep_audio && info.has_audio && opts.format.starts_with("mp4") && linear_timing;
        if attach_audio {
            enc_args.extend([
                "-ss".to_string(),
                format!("{:.6}", start_ts),
                "-t".to_string(),
                format!("{:.6}", total_out_frames as f64 / info.fps.max(1.0)),
                "-i".to_string(),
                safe_in_path.clone(),
                "-map".to_string(),
                "0:v:0".to_string(),
                "-map".to_string(),
                "1:a:0?".to_string(),
            ]);
        }

        match opts.format.as_str() {
            "gif" => {
                enc_args.extend([
                    "-vf".to_string(),
                    "split[s0][s1];[s0]scale='min(iw,480)':-1:flags=fast_bilinear,palettegen=max_colors=256:stats_mode=diff:reserve_transparent=0[p];[s1][p]paletteuse=dither=none:diff_mode=rectangle".to_string(),
                ]);
            }
            "webp" => {
                // Note: FFmpeg's `libwebp_anim` strips alpha on multi-frame streams; `libwebp` with
                // `-pix_fmt yuva420p` + `-loop 0` writes valid animated WebP (`VP8X = 0x12`) with full alpha!
                enc_args.extend([
                    "-c:v".to_string(),
                    if opts.transparent_background { "libwebp" } else { "libwebp_anim" }.to_string(),
                    "-pix_fmt".to_string(),
                    if opts.transparent_background { "yuva420p" } else { "yuv420p" }.to_string(),
                    "-lossless".to_string(),
                    "0".to_string(),
                    "-quality".to_string(),
                    "85".to_string(),
                    "-loop".to_string(),
                    "0".to_string(),
                ]);
            }
            _ => {
                append_h264_encoder_args(&mut enc_args, hw_enc, out_w, out_h, enc_w, enc_h, opts.crf);
                if attach_audio {
                    enc_args.extend(["-c:a".to_string(), "aac".to_string(), "-b:a".to_string(), "192k".to_string()]);
                }
                enc_args.extend(["-movflags".to_string(), "+faststart".to_string()]);
            }
        }

        enc_args.push(safe_output_arg(&opts.output_path));

        if cancel_flag.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut enc = host_command("ffmpeg")
            .args(&enc_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to start ffmpeg encoder: {e}"))?;
        let stdin = enc
            .stdin
            .take()
            .ok_or_else(|| "Failed to capture encoder stdin".to_string())?;
        enc_stderr_handle = spawn_stderr_drain(enc.stderr.take());
        encoder_guard = ChildGuard(Some(enc));
        enc_stdin_opt = Some(stdin);
    }

    let frame_bytes = (dec_w as usize) * (dec_h as usize) * 4;
    let batch_size = 8usize;
    let mut processed_count = 0u32;
    let mut prev_stabilized: Option<Vec<u8>> = None;
    let use_stability = cfg.dither.temporal_stability > 0.005;

    // Force upscale_output=true when pixel_scale is keyframed so encoder dimensions remain constant
    let mut eff_cfg = cfg.clone();
    if has_pixel_scale_kf {
        eff_cfg.adjust.upscale_output = true;
    }

    if edit.reverse {
        // For reverse playback, decode frames via seek or buffered batches from end to start
        let mut cursor = 0usize;
        while cursor < schedule.len() {
            if cancel_flag.load(Ordering::Relaxed) {
                break;
            }
            let end_b = (cursor + batch_size).min(schedule.len());
            let mut batch: Vec<(u32, u32, Vec<u8>)> = Vec::with_capacity(end_b - cursor);
            for (offset, &src_f) in schedule[cursor..end_b].iter().enumerate() {
                let (mut raw, rw, rh) = decode_video_frame(
                    info,
                    src_f,
                    if opts.scale_width > 0 { opts.scale_width } else { 0 },
                )?;
                if rw != dec_w || rh != dec_h {
                    return Err(format!(
                        "Decoded frame {src_f} size {rw}x{rh} does not match expected {dec_w}x{dec_h}"
                    ));
                }
                if use_stability {
                    if let Some(ref prev) = prev_stabilized {
                        stabilize_temporal(&mut raw, prev, cfg.dither.temporal_stability);
                    }
                    prev_stabilized = Some(raw.clone());
                }
                batch.push((src_f, (cursor + offset) as u32, raw));
            }
            let results: Vec<(u32, Vec<u8>, u32, u32)> = batch
                .into_par_iter()
                .map(|(src_f, out_idx, raw)| {
                    let ctx = RenderContext::for_frame(src_f, info.fps, dec_w, dec_h);
                    let mut pf = process_frame_with_ctx(&raw, dec_w, dec_h, &eff_cfg, &ctx, custom_pattern, None);
                    apply_fade(&mut pf.rgba, out_idx, total_out_frames, edit.fade_in_frames, edit.fade_out_frames);
                    (out_idx, pf.rgba, pf.width, pf.height)
                })
                .collect();
            for (out_idx, rgba, rw, rh) in results {
                if is_png_seq {
                    let p = Path::new(&opts.output_path).join(format!("frame_{:06}.png", out_idx));
                    let img = image::RgbaImage::from_raw(rw, rh, rgba)
                        .ok_or_else(|| "Buffer mismatch while saving PNG frame".to_string())?;
                    img.save(&p).map_err(|e| format!("Failed to save {}: {e}", p.display()))?;
                } else if let Some(ref mut stdin) = enc_stdin_opt {
                    stdin.write_all(&rgba).map_err(|e| format!("FFmpeg encoder pipe write error: {e}"))?;
                }
                processed_count += 1;
                progress_frame.store(processed_count, Ordering::Relaxed);
            }
            cursor = end_b;
        }
    } else {
        // Forward streaming path: handles 1x, slow-mo (duplicate), timelapse (skip), and cuts in a single linear decode pass!
        let mut sched_pos = 0usize;
        let mut cur_src_frame: Option<u32> = None;
        let mut cur_raw: Vec<u8> = vec![0u8; frame_bytes];
        let mut next_dec_frame = start_f;
        let mut decoder_eof = false;

        while sched_pos < schedule.len() && !decoder_eof {
            if cancel_flag.load(Ordering::Relaxed) {
                break;
            }
            let mut batch: Vec<(u32, u32, Vec<u8>)> = Vec::with_capacity(batch_size);
            while batch.len() < batch_size && sched_pos < schedule.len() {
                let target_src = schedule[sched_pos];
                // Advance decoder linearly until cur_src_frame == target_src, reusing cur_raw across reads
                while cur_src_frame.map(|c| c < target_src).unwrap_or(true) {
                    let read_res = {
                        let dec_stdout = dec_stdout_opt
                            .as_mut()
                            .ok_or_else(|| "Missing decoder stdout".to_string())?;
                        read_frame_exact(dec_stdout, &mut cur_raw)
                    };
                    let got_frame = match read_res {
                        Ok(ReadFrameStatus::Complete) => {
                            dec_hw = None;
                            true
                        }
                        Ok(ReadFrameStatus::CleanEof | ReadFrameStatus::PartialEof) | Err(_)
                            if cur_src_frame.is_none() && dec_hw.is_some() =>
                        {
                            // Immediate software CPU fallback if hwaccel failed/exited early on frame 0
                            dec_hw = None;
                            drop(dec_stdout_opt.take());
                            drop(decoder_guard.0.take());
                            let (sw_guard, mut sw_stdout) = spawn_linear_video_decoder(
                                info,
                                &safe_in_path,
                                start_f,
                                start_ts,
                                src_span_frames,
                                dec_w,
                                dec_h,
                                None,
                            )?;
                            let ok = matches!(
                                read_frame_exact(&mut sw_stdout, &mut cur_raw)?,
                                ReadFrameStatus::Complete
                            );
                            if ok {
                                mark_hwdec_unsupported(&info.path);
                            }
                            decoder_guard = sw_guard;
                            dec_stdout_opt = Some(sw_stdout);
                            ok
                        }
                        Ok(ReadFrameStatus::CleanEof | ReadFrameStatus::PartialEof) => false,
                        Err(e) => return Err(e),
                    };
                    if got_frame {
                        cur_src_frame = Some(next_dec_frame);
                        next_dec_frame += 1;
                    } else {
                        decoder_eof = true;
                        break;
                    }
                }
                if decoder_eof {
                    break;
                }
                let mut frame_raw = cur_raw.clone();
                if use_stability {
                    if let Some(ref prev) = prev_stabilized {
                        stabilize_temporal(&mut frame_raw, prev, cfg.dither.temporal_stability);
                    }
                    prev_stabilized = Some(frame_raw.clone());
                }
                batch.push((target_src, sched_pos as u32, frame_raw));
                sched_pos += 1;
            }
            if batch.is_empty() {
                break;
            }

            let results: Vec<(u32, Vec<u8>, u32, u32)> = batch
                .into_par_iter()
                .map(|(src_f, out_idx, raw)| {
                    let ctx = RenderContext::for_frame(src_f, info.fps, dec_w, dec_h);
                    let mut pf = process_frame_with_ctx(&raw, dec_w, dec_h, &eff_cfg, &ctx, custom_pattern, None);
                    apply_fade(&mut pf.rgba, out_idx, total_out_frames, edit.fade_in_frames, edit.fade_out_frames);
                    (out_idx, pf.rgba, pf.width, pf.height)
                })
                .collect();

            for (out_idx, rgba, rw, rh) in results {
                if is_png_seq {
                    let p = Path::new(&opts.output_path).join(format!("frame_{:06}.png", out_idx));
                    let img = image::RgbaImage::from_raw(rw, rh, rgba)
                        .ok_or_else(|| "Buffer mismatch while saving PNG frame".to_string())?;
                    img.save(&p).map_err(|e| format!("Failed to save {}: {e}", p.display()))?;
                } else if let Some(ref mut stdin) = enc_stdin_opt {
                    stdin
                        .write_all(&rgba)
                        .map_err(|e| format!("FFmpeg encoder pipe write error: {e}"))?;
                }
                processed_count += 1;
                progress_frame.store(processed_count, Ordering::Relaxed);
            }
        }
    }

    drop(enc_stdin_opt);
    drop(decoder_guard);

    if let Some(mut enc) = encoder_guard.0.take() {
        let status = enc
            .wait()
            .map_err(|e| format!("Failed waiting for ffmpeg encoder: {e}"))?;
        let stderr_txt = enc_stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        if !cancel_flag.load(Ordering::Relaxed) && !status.success() {
            return Err(format!("FFmpeg encoder error: {}", stderr_txt.trim()));
        }
    }
    if !cancel_flag.load(Ordering::Relaxed) && processed_count == 0 {
        return Err("FFmpeg decoded 0 frames from source video".into());
    }

    Ok(())
}

fn read_frame_exact<R: Read>(r: &mut R, buf: &mut [u8]) -> Result<ReadFrameStatus, String> {
    let mut off = 0usize;
    while off < buf.len() {
        match r.read(&mut buf[off..]) {
            Ok(0) => {
                return Ok(if off == 0 {
                    ReadFrameStatus::CleanEof
                } else {
                    ReadFrameStatus::PartialEof
                });
            }
            Ok(n) => off += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Decoder read error: {e}")),
        }
    }
    Ok(ReadFrameStatus::Complete)
}

/// Spawn video render in a background thread so the Love2D UI stays 60fps responsive!
pub fn spawn_video_render(
    info: VideoInfo,
    cfg: RenderConfig,
    opts: VideoExportOptions,
    custom_pattern: Option<CustomThresholdPattern>,
) -> VideoRenderHandle {
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let current_frame = Arc::new(AtomicU32::new(0));
    let total_frames = Arc::new(AtomicU32::new(info.total_frames));
    let done_flag = Arc::new(AtomicBool::new(false));
    let error_msg = Arc::new(Mutex::new(String::new()));

    let cf = cancel_flag.clone();
    let cur = current_frame.clone();
    let tot = total_frames.clone();
    let done = done_flag.clone();
    let err = error_msg.clone();
    let out_path = opts.output_path.clone();

    std::thread::spawn(move || {
        let res = render_video_sync(
            &info,
            &cfg,
            &opts,
            custom_pattern.as_ref(),
            &cf,
            &cur,
            &tot,
        );
        if let Err(e) = res {
            if let Ok(mut g) = err.lock() {
                *g = e;
            }
        }
        done.store(true, Ordering::Relaxed);
    });

    VideoRenderHandle {
        cancel_flag,
        current_frame,
        total_frames,
        done_flag,
        error_msg,
        start_time: std::time::Instant::now(),
        output_path: out_path,
    }
}

/// Render an entire multi-track Shotcut-style `NleProject` (multiple video/image tracks,
/// split/trimmed clips, blend modes, crop, fades, and ordered keyframed Effect Layers)
/// using FFmpeg hardware NVENC / x264 / GIF / WebP / PNG-sequence!
pub fn render_nle_video_sync(
    project: &crate::nle::NleProject,
    cfg: &RenderConfig,
    opts: &VideoExportOptions,
    custom_pattern: Option<&CustomThresholdPattern>,
    cancel_flag: &AtomicBool,
    progress_frame: &AtomicU32,
    total_frames_out: &AtomicU32,
) -> Result<(), String> {
    let total_proj = project.total_frames().max(1);
    let start_f = opts.start_frame.min(total_proj.saturating_sub(1));
    let end_f = if opts.end_frame == 0 || opts.end_frame > total_proj {
        total_proj
    } else {
        opts.end_frame.max(start_f + 1)
    };
    let proj_fps = project.fps.max(1.0);
    let use_custom_fps = opts.export_fps >= 1.0 && (opts.export_fps - proj_fps).abs() > 0.01;
    let out_fps = if use_custom_fps { opts.export_fps.clamp(1.0, 120.0) } else { proj_fps };
    let proj_span = end_f.saturating_sub(start_f).max(1);
    let num_frames = if use_custom_fps {
        ((proj_span as f64) * out_fps / proj_fps).round().max(1.0) as u32
    } else {
        proj_span
    };
    total_frames_out.store(num_frames, Ordering::Relaxed);

    // Resolve target output resolution & framing strategy ("fit" | "fill" | "crop" | "stretch" x "smooth" | "nearest")
    let mut render_proj = project.clone();
    let src_w = render_proj.width.max(2);
    let src_h = render_proj.height.max(2);
    let (out_w, out_h) = if opts.export_width >= 16 && opts.export_height >= 16 {
        ((opts.export_width / 2).max(1) * 2, (opts.export_height / 2).max(1) * 2)
    } else if opts.scale_width >= 16 && src_w > opts.scale_width {
        let nw = (opts.scale_width / 2).max(1) * 2;
        let nh = (((src_h as f64 * nw as f64 / src_w as f64).round() as u32) / 2).max(1) * 2;
        (nw, nh)
    } else {
        (src_w, src_h)
    };
    let enc_w = if opts.format.starts_with("mp4") { (out_w / 2).max(1) * 2 } else { out_w };
    let enc_h = if opts.format.starts_with("mp4") { (out_h / 2).max(1) * 2 } else { out_h };

    let fit_mode = if opts.fit_mode.trim().is_empty() { "fit" } else { opts.fit_mode.trim() };
    let sampling = if opts.sampling.trim().is_empty() { "smooth" } else { opts.sampling.trim() };
    let same_size = enc_w == src_w && enc_h == src_h;
    let same_aspect = ((enc_w as f64 / enc_h.max(1) as f64) - (src_w as f64 / src_h.max(1) as f64)).abs() < 0.015;
    let is_fit = fit_mode.eq_ignore_ascii_case("fit");
    let is_crop = fit_mode.eq_ignore_ascii_case("crop");
    let is_nearest = sampling.eq_ignore_ascii_case("nearest");

    let needs_reframe = if same_size || (is_fit && same_aspect && !is_nearest) {
        // Fast direct-resolution render (e.g. 1920x1080 -> 1280x720 Fit Smooth renders directly at 720p!)
        render_proj.width = enc_w;
        render_proj.height = enc_h;
        false
    } else {
        // Keep source aspect for accurate Fill/Crop/Stretch/Letterbox/Pixel-Upscale reframing.
        // Cap ultra-high-res (>2560px) compositions to <= 2x target when NOT doing 1:1 pixel crop.
        let max_work = enc_w.max(enc_h).max(1280).saturating_mul(2);
        if !is_crop && (src_w > 2560 || src_h > 2560) && src_w.max(src_h) > max_work {
            let s = max_work as f64 / src_w.max(src_h) as f64;
            render_proj.width = (((src_w as f64 * s).round() as u32) / 2).max(1) * 2;
            render_proj.height = (((src_h as f64 * s).round() as u32) / 2).max(1) * 2;
        }
        true
    };
    let max_w = 0u32;

    let is_png_seq = opts.format == "png_seq";
    let mut encoder_guard = ChildGuard(None);
    let mut enc_stdin_opt = None;
    let mut enc_stderr_handle: Option<std::thread::JoinHandle<String>> = None;
    let proj_rate = render_proj.project_rate();

    // Pre-decode & mix multi-track audio (using explicit audio_tracks or auto-synthesized video-clip audio — QA-018!)
    let mut mixed_wav_guard = TempFileGuard(None);
    let mut audio_analysis: Vec<crate::audio::AudioAnalysisFrame> = Vec::new();
    let eff_audio_tracks = render_proj.effective_audio_tracks();
    let has_audio_clips = eff_audio_tracks.iter().any(|t| !t.clips.is_empty());
    if has_audio_clips {
        let mut audio_cache = std::collections::HashMap::new();
        for atr in &eff_audio_tracks {
            for ac in &atr.clips {
                if !ac.path.is_empty() && !audio_cache.contains_key(&ac.path) {
                    if let Ok(buf) = crate::audio::decode_audio_pcm_48k(&ac.path) {
                        audio_cache.insert(ac.path.clone(), buf);
                    }
                }
            }
        }
        if !audio_cache.is_empty() {
            let s0 = crate::timecode::RationalTime::from_frames(start_f as i64, proj_rate)
                .to_audio_sample(crate::audio::PROJECT_SAMPLE_RATE, crate::timecode::RoundPolicy::Floor);
            let s1 = crate::timecode::RationalTime::from_frames(end_f as i64, proj_rate)
                .to_audio_sample(crate::audio::PROJECT_SAMPLE_RATE, crate::timecode::RoundPolicy::Ceil);
            let n_samples = (s1 - s0).max(0) as usize;
            let (pcm, _meter) = crate::audio::mix_audio_block(
                &eff_audio_tracks,
                proj_rate,
                s0,
                n_samples,
                crate::audio::PROJECT_SAMPLE_RATE,
                &audio_cache,
            );
            if crate::signal_fx::nle_has_audio_drivers(&render_proj) {
                audio_analysis = crate::audio::analyze_audio_timeline(
                    &pcm,
                    crate::audio::PROJECT_SAMPLE_RATE,
                    proj_rate,
                    proj_span,
                );
            }
            if opts.keep_audio && (opts.format.starts_with("mp4") || opts.format == "mkv_ffv1") && n_samples > 0 {
                static MIX_WAV_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                let seq = MIX_WAV_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let tmp_wav = format!("{}.undithered_mix_{}_{seq}.wav", opts.output_path, std::process::id());
                crate::audio::write_wav_s16(&tmp_wav, &pcm, crate::audio::PROJECT_SAMPLE_RATE as u32)
                    .map_err(|e| format!("Failed writing mixed audio WAV: {e}"))?;
                mixed_wav_guard = TempFileGuard(Some(tmp_wav));
            }
        }
    }

    // Fallback single-clip audio passthrough when no dedicated audio_tracks clips are present
    let primary_audio_src: Option<(String, f64)> = if mixed_wav_guard.0.is_none()
        && opts.keep_audio
        && (opts.format.starts_with("mp4") || opts.format == "mkv_ffv1")
    {
        render_proj.tracks.first().and_then(|t| {
            if t.clips.len() == 1 {
                let c = &t.clips[0];
                if !c.is_image
                    && !c.path.trim().is_empty()
                    && Path::new(&c.path).exists()
                    && !c.reverse
                    && (c.speed - 1.0).abs() < 1e-3
                    && c.timeline_start == 0
                {
                    let audio_ss = (c.in_frame + start_f) as f64 / c.source_fps.max(1.0);
                    Some((c.path.clone(), audio_ss))
                } else {
                    None
                }
            } else {
                None
            }
        })
    } else {
        None
    };

    let has_any_audio_mux = mixed_wav_guard.0.is_some() || primary_audio_src.is_some();

    if is_png_seq {
        std::fs::create_dir_all(Path::new(&opts.output_path))
            .map_err(|e| format!("Failed to create PNG sequence dir: {e}"))?;
    } else {
        let hw_enc = if opts.format == "mp4_nvenc" && enc_w >= 160 && enc_h >= 64 {
            detect_hw_h264_encoder()
        } else {
            None
        };
        let fps_str = if !use_custom_fps && !render_proj.fps_rational.is_empty() && render_proj.fps_rational != "0/0" {
            render_proj.fps_rational.clone()
        } else if (out_fps - 29.97).abs() < 0.02 {
            "30000/1001".to_string()
        } else if (out_fps - 23.976).abs() < 0.02 {
            "24000/1001".to_string()
        } else {
            format!("{:.6}", out_fps)
        };
        let mut enc_args = vec!["-y".to_string(), "-v".to_string(), "error".to_string()];
        prepend_hw_h264_input_args(&mut enc_args, hw_enc);
        enc_args.extend([
            "-f".to_string(),
            "rawvideo".to_string(),
            "-pix_fmt".to_string(),
            "rgba".to_string(),
            "-s".to_string(),
            // Must match the exact `enc_w x enc_h` RGBA frame size written to pipe:0 (fixes odd-dim MP4 shear!)
            format!("{}x{}", enc_w, enc_h),
            "-r".to_string(),
            fps_str,
            "-i".to_string(),
            "pipe:0".to_string(),
        ]);

        if let Some(ref wav_path) = mixed_wav_guard.0 {
            enc_args.extend([
                "-i".to_string(),
                safe_output_arg(wav_path),
                "-map".to_string(),
                "0:v:0".to_string(),
                "-map".to_string(),
                "1:a:0".to_string(),
            ]);
        } else if let Some((ref apath, audio_ss)) = primary_audio_src {
            enc_args.extend([
                "-ss".to_string(),
                format!("{:.6}", audio_ss),
                "-t".to_string(),
                format!("{:.6}", num_frames as f64 / out_fps.max(1.0)),
                "-i".to_string(),
                safe_output_arg(apath),
                "-map".to_string(),
                "0:v:0".to_string(),
                "-map".to_string(),
                "1:a:0?".to_string(),
            ]);
        }

        match opts.format.as_str() {
            "gif" => {
                let gif_vf = if opts.transparent_background {
                    "split[s0][s1];[s0]scale='min(iw,480)':-1:flags=fast_bilinear,palettegen=max_colors=255:stats_mode=diff:reserve_transparent=1:transparency_color=ffffff[p];[s1][p]paletteuse=dither=none:alpha_threshold=128:diff_mode=rectangle"
                } else {
                    "split[s0][s1];[s0]scale='min(iw,480)':-1:flags=fast_bilinear,palettegen=max_colors=256:stats_mode=diff:reserve_transparent=0[p];[s1][p]paletteuse=dither=none:diff_mode=rectangle"
                };
                enc_args.extend(["-vf".to_string(), gif_vf.to_string()]);
            }
            "webp" => {
                // Note: FFmpeg's `libwebp_anim` strips alpha on multi-frame streams; `libwebp` with
                // `-pix_fmt yuva420p` + `-loop 0` writes valid animated WebP (`VP8X = 0x12`) with full alpha!
                enc_args.extend([
                    "-c:v".to_string(),
                    if opts.transparent_background { "libwebp" } else { "libwebp_anim" }.to_string(),
                    "-pix_fmt".to_string(),
                    if opts.transparent_background { "yuva420p" } else { "yuv420p" }.to_string(),
                    "-lossless".to_string(),
                    "0".to_string(),
                    "-quality".to_string(),
                    "85".to_string(),
                    "-loop".to_string(),
                    "0".to_string(),
                ]);
            }
            "webm_vp9_alpha" => {
                // WebM VP9 with full straight alpha (`yuva420p`, `-auto-alt-ref 0` required for alpha!)
                enc_args.extend([
                    "-c:v".to_string(),
                    "libvpx-vp9".to_string(),
                    "-pix_fmt".to_string(),
                    "yuva420p".to_string(),
                    "-auto-alt-ref".to_string(),
                    "0".to_string(),
                    "-crf".to_string(),
                    opts.crf.clamp(4, 48).to_string(),
                    "-b:v".to_string(),
                    "0".to_string(),
                    "-deadline".to_string(),
                    "good".to_string(),
                    "-cpu-used".to_string(),
                    "2".to_string(),
                ]);
                if has_any_audio_mux {
                    enc_args.extend([
                        "-c:a".to_string(),
                        "libopus".to_string(),
                        "-b:a".to_string(),
                        "160k".to_string(),
                        "-shortest".to_string(),
                    ]);
                }
            }
            "mov_prores_4444" => {
                // Apple ProRes 4444 (.mov) with 10-bit alpha channel (`yuva444p10le`)
                enc_args.extend([
                    "-c:v".to_string(),
                    "prores_ks".to_string(),
                    "-profile:v".to_string(),
                    "4".to_string(),
                    "-vendor".to_string(),
                    "apl0".to_string(),
                    "-bits_per_mb".to_string(),
                    "8000".to_string(),
                    "-pix_fmt".to_string(),
                    "yuva444p10le".to_string(),
                ]);
                if has_any_audio_mux {
                    enc_args.extend([
                        "-c:a".to_string(),
                        "pcm_s16le".to_string(),
                        "-shortest".to_string(),
                    ]);
                }
            }
            "mkv_ffv1_alpha" => {
                // Bit-exact lossless RGBA master archive (`ffv1 -pix_fmt bgra`)
                enc_args.extend([
                    "-c:v".to_string(),
                    "ffv1".to_string(),
                    "-level".to_string(),
                    "3".to_string(),
                    "-pix_fmt".to_string(),
                    "bgra".to_string(),
                ]);
                if has_any_audio_mux {
                    enc_args.extend(["-c:a".to_string(), "pcm_s16le".to_string(), "-shortest".to_string()]);
                }
            }
            "mkv_ffv1" => {
                // Bit-exact lossless RGB master archive (Doc 3 §11.3, V20!)
                let pix = if opts.transparent_background { "bgra" } else { "bgr0" };
                enc_args.extend([
                    "-c:v".to_string(),
                    "ffv1".to_string(),
                    "-level".to_string(),
                    "3".to_string(),
                    "-pix_fmt".to_string(),
                    pix.to_string(),
                ]);
                if has_any_audio_mux {
                    enc_args.extend(["-c:a".to_string(), "pcm_s16le".to_string(), "-shortest".to_string()]);
                }
            }
            "mp4_x264_444" => {
                if enc_w != out_w || enc_h != out_h {
                    enc_args.push("-vf".to_string());
                    enc_args.push(format!("scale={}:{}:flags=neighbor", enc_w, enc_h));
                }
                enc_args.extend([
                    "-c:v".to_string(),
                    "libx264".to_string(),
                    "-preset".to_string(),
                    "fast".to_string(),
                    "-crf".to_string(),
                    opts.crf.clamp(0, 32).to_string(),
                    "-pix_fmt".to_string(),
                    "yuv444p".to_string(),
                ]);
                if has_any_audio_mux {
                    enc_args.extend([
                        "-c:a".to_string(), "aac".to_string(),
                        "-b:a".to_string(), "192k".to_string(),
                        "-shortest".to_string(),
                    ]);
                }
                enc_args.extend(["-movflags".to_string(), "+faststart".to_string()]);
            }
            _ => {
                // pipe:0 already receives exact `enc_w x enc_h` RGBA frames from the export pipeline
                append_h264_encoder_args(&mut enc_args, hw_enc, enc_w, enc_h, enc_w, enc_h, opts.crf);
                if has_any_audio_mux {
                    enc_args.extend([
                        "-c:a".to_string(), "aac".to_string(),
                        "-b:a".to_string(), "192k".to_string(),
                        "-shortest".to_string(),
                    ]);
                }
                enc_args.extend(["-movflags".to_string(), "+faststart".to_string()]);
            }
        }
        enc_args.push(safe_output_arg(&opts.output_path));

        if cancel_flag.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut enc = host_command("ffmpeg")
            .args(&enc_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to spawn NLE ffmpeg encoder: {e}"))?;
        enc_stdin_opt = enc.stdin.take();
        enc_stderr_handle = spawn_stderr_drain(enc.stderr.take());
        encoder_guard = ChildGuard(Some(enc));
    }

    let layer_is_temporal = |l: &crate::nle::EffectLayer| -> bool {
        crate::signal_fx::effect_layer_is_temporal(l, cfg)
    };
    let has_temporal_fx = render_proj.effect_layers.iter().any(&layer_is_temporal)
        || render_proj.tracks.iter().any(|t| {
            t.effects.iter().any(&layer_is_temporal)
                || t.clips.iter().any(|c| c.has_temporal_fx(cfg))
        })
        || render_proj.compositions.iter().any(|c| {
            c.master_fx.iter().any(&layer_is_temporal)
                || c.layers.iter().any(|l| l.effects.iter().any(&layer_is_temporal))
        });

    let marker_times: Vec<f64> = render_proj
        .markers
        .iter()
        .map(|m| crate::timecode::RationalTime::from_frames(m.frame as i64, proj_rate).to_seconds())
        .collect();

    let opaque_bg = !opts.transparent_background;
    // Temporal preroll when exporting a mid-sequence range `[start_f, end_f)` (Doc 3 §10.2, V15!)
    let mut temporal_caches = if has_temporal_fx {
        let mut video_cache: HashMap<String, VideoInfo> = HashMap::new();
        let mut image_cache: HashMap<String, (Vec<u8>, u32, u32)> = HashMap::new();
        let mut streams: HashMap<u64, PreviewStream> = HashMap::new();
        let mut temporal = crate::signal_fx::LayerHistoryStore::default();
        if start_f > 0 {
            for pf in 0..start_f {
                if cancel_flag.load(Ordering::Relaxed) {
                    break;
                }
                let (raw, cw, ch) = crate::nle::composite_nle_frame_ex(
                    &render_proj,
                    pf,
                    max_w,
                    cfg,
                    custom_pattern,
                    &mut video_cache,
                    &mut image_cache,
                    &mut streams,
                    Some(&mut temporal),
                    None,
                    opaque_bg,
                );
                let ctx = RenderContext::for_frame(pf, proj_fps, cw, ch);
                let _ = crate::nle::apply_effect_layers_v2_driven(
                    &raw,
                    cw,
                    ch,
                    &ctx,
                    true,
                    cfg,
                    &render_proj.effect_layers,
                    custom_pattern,
                    Some(&mut temporal),
                    &render_proj.procedural_drivers,
                    render_proj.project_seed,
                    None,
                    &marker_times,
                );
            }
        }
        Some((video_cache, image_cache, streams, temporal))
    } else {
        None
    };

    let has_master_fx = !render_proj.effect_layers.is_empty();
    let gpu_on = crate::gpu::is_gpu_active();
    let mut pipe_err: Option<String> = None;
    let mut loop_err: Option<String> = None;
    let stop_producer = AtomicBool::new(false);

    std::thread::scope(|scope| {
        // Stage 3: Dedicated async FFmpeg pipe writer thread (bounded 4 frames) so
        // Stage 1 (decode/composite) + Stage 2 (Master FX) + Stage 3 (HW/SW encode) overlap 100%!
        let mut writer_tx: Option<std::sync::mpsc::SyncSender<Vec<u8>>> = None;
        let mut writer_handle = None;
        if let Some(mut stdin) = enc_stdin_opt.take() {
            let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(4);
            let h = scope.spawn(move || -> Result<(), String> {
                while let Ok(frame_bytes) = rx.recv() {
                    if cancel_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    stdin
                        .write_all(&frame_bytes)
                        .map_err(|e| format!("NLE encoder pipe error: {e}"))?;
                }
                Ok(())
            });
            writer_tx = Some(tx);
            writer_handle = Some(h);
        }

        let mut done_count = 0u32;
        let mut emit_frame = |fidx: u32, mut rgba: Vec<u8>, mut cw: u32, mut ch: u32| -> Result<bool, String> {
            if cancel_flag.load(Ordering::Relaxed) {
                return Ok(false);
            }
            if needs_reframe || cw != enc_w || ch != enc_h {
                let pad_bg = if opts.transparent_background {
                    [0, 0, 0, 0]
                } else {
                    [0, 0, 0, 255]
                };
                rgba = crate::compositor::rescale_frame_rgba(
                    &rgba,
                    cw,
                    ch,
                    enc_w,
                    enc_h,
                    fit_mode,
                    sampling,
                    pad_bg,
                );
                cw = enc_w;
                ch = enc_h;
            }
            if is_png_seq {
                let p = Path::new(&opts.output_path).join(format!("frame_{:06}.png", fidx));
                let img = image::RgbaImage::from_raw(cw, ch, rgba)
                    .ok_or_else(|| "Buffer mismatch saving PNG".to_string())?;
                img.save(&p).map_err(|e| format!("Failed saving {}: {e}", p.display()))?;
            } else if let Some(ref tx) = writer_tx {
                if tx.send(rgba).is_err() {
                    return Ok(false);
                }
            }
            done_count += 1;
            progress_frame.store(done_count, Ordering::Relaxed);
            Ok(true)
        };

        if !has_temporal_fx {
            // Overlapped 3-Stage Async Producer-Consumer Pipeline:
            //   Stage 1 (Producer thread): FFmpeg HW/CPU decode + clip composite -> bounded sync_channel(3)
            //   Stage 2 (Main thread):     Master FX (GPU or CPU Rayon) + fade + reframe -> bounded sync_channel(4)
            //   Stage 3 (Writer thread):   FFmpeg HW/SW encode pipe
            // Peak queued frames <= 7 (3 + 4), bounded cleanly for low-RAM laptops and workstations alike.
            type ComposedFrame = (
                u32,
                u32,
                Vec<u8>,
                u32,
                u32,
                Option<crate::audio::AudioAnalysisFrame>,
            );
            let (prod_tx, prod_rx) = std::sync::mpsc::sync_channel::<ComposedFrame>(3);

            let proj_ref = &render_proj;
            let audio_ref = &audio_analysis;
            let stop_ref = &stop_producer;

            let prod_handle = scope.spawn(move || {
                let mut p_video_cache: HashMap<String, VideoInfo> = HashMap::new();
                let mut p_image_cache: HashMap<String, (Vec<u8>, u32, u32)> = HashMap::new();
                let mut p_streams: HashMap<u64, PreviewStream> = HashMap::new();
                for out_idx in 0..num_frames {
                    if cancel_flag.load(Ordering::Relaxed) || stop_ref.load(Ordering::Relaxed) {
                        break;
                    }
                    let timeline_f = if use_custom_fps {
                        let off = ((out_idx as f64) * proj_fps / out_fps).floor() as u32;
                        (start_f + off).min(end_f.saturating_sub(1))
                    } else {
                        start_f + out_idx
                    };
                    let af = audio_ref
                        .get((timeline_f.saturating_sub(start_f)) as usize)
                        .copied();
                    let (raw, cw, ch) = crate::nle::composite_nle_frame_ex(
                        proj_ref,
                        timeline_f,
                        max_w,
                        cfg,
                        custom_pattern,
                        &mut p_video_cache,
                        &mut p_image_cache,
                        &mut p_streams,
                        None,
                        af,
                        opaque_bg,
                    );
                    if cancel_flag.load(Ordering::Relaxed) || stop_ref.load(Ordering::Relaxed) {
                        break;
                    }
                    if prod_tx.send((out_idx, timeline_f, raw, cw, ch, af)).is_err() {
                        break;
                    }
                }
                drop(p_streams);
                drop(prod_tx);
            });

            // When GPU is active with Master FX at <=1080p, micro-batch up to 4 frames through the
            // 2-slot pipelined GPU ring (`run_gpu_batches_pipelined`) so Frame N+1 executes on GPU
            // while Frame N reads back over PCIe (universal across Vulkan/DX12/Metal GPUs).
            // For pure CPU Master FX on <=1080p frames, mini-batch up to 3 frames across Rayon.
            let under_1080p = (enc_w as u64 * enc_h as u64) <= 1920 * 1080;
            if !has_master_fx || !under_1080p {
                while let Ok((oi, tf, raw, cw, ch, af)) = prod_rx.recv() {
                    if cancel_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let mut out = if !has_master_fx {
                        raw
                    } else {
                        let ctx = RenderContext::for_frame(tf, proj_fps, cw, ch);
                        crate::nle::apply_effect_layers_v2_driven(
                            &raw,
                            cw,
                            ch,
                            &ctx,
                            true,
                            cfg,
                            &render_proj.effect_layers,
                            custom_pattern,
                            None,
                            &render_proj.procedural_drivers,
                            render_proj.project_seed,
                            af,
                            &marker_times,
                        )
                    };
                    apply_fade(
                        &mut out,
                        oi,
                        num_frames,
                        cfg.timeline.edit.fade_in_frames,
                        cfg.timeline.edit.fade_out_frames,
                    );
                    match emit_frame(oi, out, cw, ch) {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(e) => {
                            loop_err = Some(e);
                            break;
                        }
                    }
                }
            } else if gpu_on {
                'gpu_pipe_loop: loop {
                    if cancel_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let first = match prod_rx.recv() {
                        Ok(item) => item,
                        Err(_) => break,
                    };
                    let mut batch: Vec<ComposedFrame> = Vec::with_capacity(4);
                    let mut ops_batch: Vec<Option<Vec<crate::gpu::GpuOp>>> = Vec::with_capacity(4);
                    let first_ctx = RenderContext::for_frame(first.1, proj_fps, first.3, first.4);
                    let first_ops = crate::nle::try_build_full_gpu_ops_driven(
                        &first_ctx,
                        true,
                        cfg,
                        &render_proj.effect_layers,
                        &render_proj.procedural_drivers,
                        render_proj.project_seed,
                        first.5,
                        &marker_times,
                    );
                    let first_is_gpu = first_ops.is_some();
                    batch.push(first);
                    ops_batch.push(first_ops);

                    if first_is_gpu {
                        for _ in 1..4 {
                            if cancel_flag.load(Ordering::Relaxed) {
                                break;
                            }
                            match prod_rx.recv() {
                                Ok(item) => {
                                    let ctx = RenderContext::for_frame(item.1, proj_fps, item.3, item.4);
                                    let ops = crate::nle::try_build_full_gpu_ops_driven(
                                        &ctx,
                                        true,
                                        cfg,
                                        &render_proj.effect_layers,
                                        &render_proj.procedural_drivers,
                                        render_proj.project_seed,
                                        item.5,
                                        &marker_times,
                                    );
                                    batch.push(item);
                                    ops_batch.push(ops);
                                }
                                Err(_) => break,
                            }
                        }
                    }
                    if cancel_flag.load(Ordering::Relaxed) {
                        break;
                    }

                    let all_gpu = batch.len() >= 2 && ops_batch.iter().all(|o| o.is_some());
                    if all_gpu {
                        let jobs: Vec<(Vec<u8>, u32, u32, Vec<crate::gpu::GpuOp>)> = batch
                            .iter()
                            .zip(ops_batch.into_iter())
                            .map(|((_, _, raw, cw, ch, _), ops)| {
                                (raw.clone(), *cw, *ch, ops.unwrap())
                            })
                            .collect();
                        let gpu_outs = crate::gpu::run_gpu_batches_pipelined(jobs);
                        for ((oi, tf, raw, cw, ch, af), gpu_res) in batch.into_iter().zip(gpu_outs.into_iter()) {
                            let mut out = match gpu_res {
                                Some(bytes) => bytes,
                                None => {
                                    let ctx = RenderContext::for_frame(tf, proj_fps, cw, ch);
                                    crate::nle::apply_effect_layers_v2_driven(
                                        &raw,
                                        cw,
                                        ch,
                                        &ctx,
                                        true,
                                        cfg,
                                        &render_proj.effect_layers,
                                        custom_pattern,
                                        None,
                                        &render_proj.procedural_drivers,
                                        render_proj.project_seed,
                                        af,
                                        &marker_times,
                                    )
                                }
                            };
                            apply_fade(
                                &mut out,
                                oi,
                                num_frames,
                                cfg.timeline.edit.fade_in_frames,
                                cfg.timeline.edit.fade_out_frames,
                            );
                            match emit_frame(oi, out, cw, ch) {
                                Ok(true) => {}
                                Ok(false) => break 'gpu_pipe_loop,
                                Err(e) => {
                                    loop_err = Some(e);
                                    break 'gpu_pipe_loop;
                                }
                            }
                        }
                    } else {
                        for (oi, tf, raw, cw, ch, af) in batch {
                            if cancel_flag.load(Ordering::Relaxed) {
                                break 'gpu_pipe_loop;
                            }
                            let ctx = RenderContext::for_frame(tf, proj_fps, cw, ch);
                            let mut out = crate::nle::apply_effect_layers_v2_driven(
                                &raw,
                                cw,
                                ch,
                                &ctx,
                                true,
                                cfg,
                                &render_proj.effect_layers,
                                custom_pattern,
                                None,
                                &render_proj.procedural_drivers,
                                render_proj.project_seed,
                                af,
                                &marker_times,
                            );
                            apply_fade(
                                &mut out,
                                oi,
                                num_frames,
                                cfg.timeline.edit.fade_in_frames,
                                cfg.timeline.edit.fade_out_frames,
                            );
                            match emit_frame(oi, out, cw, ch) {
                                Ok(true) => {}
                                Ok(false) => break 'gpu_pipe_loop,
                                Err(e) => {
                                    loop_err = Some(e);
                                    break 'gpu_pipe_loop;
                                }
                            }
                        }
                    }
                }
            } else {
                let cpu_batch = 3usize;
                'batch_loop: loop {
                    if cancel_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let mut batch: Vec<ComposedFrame> = Vec::with_capacity(cpu_batch);
                    for _ in 0..cpu_batch {
                        if cancel_flag.load(Ordering::Relaxed) {
                            break;
                        }
                        match prod_rx.recv() {
                            Ok(item) => batch.push(item),
                            Err(_) => break,
                        }
                    }
                    if batch.is_empty() || cancel_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let processed: Vec<(u32, Vec<u8>, u32, u32)> = batch
                        .into_par_iter()
                        .map(|(oi, tf, raw, cw, ch, af)| {
                            let ctx = RenderContext::for_frame(tf, proj_fps, cw, ch);
                            let mut out = crate::nle::apply_effect_layers_v2_driven(
                                &raw,
                                cw,
                                ch,
                                &ctx,
                                true,
                                cfg,
                                &render_proj.effect_layers,
                                custom_pattern,
                                None,
                                &render_proj.procedural_drivers,
                                render_proj.project_seed,
                                af,
                                &marker_times,
                            );
                            apply_fade(
                                &mut out,
                                oi,
                                num_frames,
                                cfg.timeline.edit.fade_in_frames,
                                cfg.timeline.edit.fade_out_frames,
                            );
                            (oi, out, cw, ch)
                        })
                        .collect();
                    for (oi, out, cw, ch) in processed {
                        match emit_frame(oi, out, cw, ch) {
                            Ok(true) => {}
                            Ok(false) => break 'batch_loop,
                            Err(e) => {
                                loop_err = Some(e);
                                break 'batch_loop;
                            }
                        }
                    }
                }
            }

            // Unblock Stage 1 immediately before joining (prevents any deadlock on cancel/error)
            stop_producer.store(true, Ordering::Relaxed);
            drop(prod_rx);
            let _ = prod_handle.join();
        } else if let Some((mut video_cache, mut image_cache, mut streams, mut temporal)) =
            temporal_caches.take()
        {
            // Temporal FX path: sequential frame-to-frame LayerHistoryStore state, overlapped with Stage 3
            for out_idx in 0..num_frames {
                if cancel_flag.load(Ordering::Relaxed) {
                    break;
                }
                let timeline_f = if use_custom_fps {
                    let off = ((out_idx as f64) * proj_fps / out_fps).floor() as u32;
                    (start_f + off).min(end_f.saturating_sub(1))
                } else {
                    start_f + out_idx
                };
                let af = audio_analysis
                    .get((timeline_f.saturating_sub(start_f)) as usize)
                    .copied();
                let (raw, cw, ch) = crate::nle::composite_nle_frame_ex(
                    &render_proj,
                    timeline_f,
                    max_w,
                    cfg,
                    custom_pattern,
                    &mut video_cache,
                    &mut image_cache,
                    &mut streams,
                    Some(&mut temporal),
                    af,
                    opaque_bg,
                );
                let mut out = if !has_master_fx {
                    raw
                } else {
                    let ctx = RenderContext::for_frame(timeline_f, proj_fps, cw, ch);
                    crate::nle::apply_effect_layers_v2_driven(
                        &raw,
                        cw,
                        ch,
                        &ctx,
                        true,
                        cfg,
                        &render_proj.effect_layers,
                        custom_pattern,
                        Some(&mut temporal),
                        &render_proj.procedural_drivers,
                        render_proj.project_seed,
                        af,
                        &marker_times,
                    )
                };
                apply_fade(
                    &mut out,
                    out_idx,
                    num_frames,
                    cfg.timeline.edit.fade_in_frames,
                    cfg.timeline.edit.fade_out_frames,
                );
                match emit_frame(out_idx, out, cw, ch) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(e) => {
                        loop_err = Some(e);
                        break;
                    }
                }
            }
            drop(streams);
        }

        // Release emit_frame borrow of writer_tx before closing encoder stdin pipe
        drop(emit_frame);
        drop(writer_tx);
        // On cancel, kill FFmpeg BEFORE joining writer_handle so a blocked stdin write unwinds immediately
        if cancel_flag.load(Ordering::Relaxed) {
            if let Some(ref mut enc) = encoder_guard.0 {
                let _ = enc.kill();
            }
        }
        pipe_err = writer_handle
            .and_then(|h| h.join().ok())
            .and_then(|r| r.err());
    });

    if let Some(e) = loop_err {
        return Err(e);
    }
    drop(enc_stdin_opt);

    if let Some(mut enc) = encoder_guard.0.take() {
        if cancel_flag.load(Ordering::Relaxed) {
            let _ = enc.kill();
            let _ = enc.wait();
            if let Some(h) = enc_stderr_handle {
                let _ = h.join();
            }
            return Ok(());
        }
        let status = enc
            .wait()
            .map_err(|e| format!("Failed waiting for NLE encoder: {e}"))?;
        let stderr_txt = enc_stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        if !status.success() {
            return Err(format!(
                "FFmpeg NLE encoder error: {}",
                if stderr_txt.trim().is_empty() {
                    pipe_err.unwrap_or_else(|| format!("exit status {status}"))
                } else {
                    stderr_txt.trim().to_string()
                }
            ));
        }
    }
    if !cancel_flag.load(Ordering::Relaxed) {
        if let Some(e) = pipe_err {
            return Err(e);
        }
    }

    Ok(())
}

pub fn spawn_nle_video_render(
    project: crate::nle::NleProject,
    cfg: RenderConfig,
    opts: VideoExportOptions,
    custom_pattern: Option<CustomThresholdPattern>,
) -> VideoRenderHandle {
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let current_frame = Arc::new(AtomicU32::new(0));
    let total_frames = Arc::new(AtomicU32::new(project.total_frames()));
    let done_flag = Arc::new(AtomicBool::new(false));
    let error_msg = Arc::new(Mutex::new(String::new()));

    let cf = cancel_flag.clone();
    let cur = current_frame.clone();
    let tot = total_frames.clone();
    let done = done_flag.clone();
    let err = error_msg.clone();
    let out_path = opts.output_path.clone();

    std::thread::spawn(move || {
        let res = render_nle_video_sync(
            &project,
            &cfg,
            &opts,
            custom_pattern.as_ref(),
            &cf,
            &cur,
            &tot,
        );
        if let Err(e) = res {
            if let Ok(mut g) = err.lock() {
                *g = e;
            }
        }
        done.store(true, Ordering::Relaxed);
    });

    VideoRenderHandle {
        cancel_flag,
        current_frame,
        total_frames,
        done_flag,
        error_msg,
        start_time: std::time::Instant::now(),
        output_path: out_path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animated_gif_probe_stream_and_cached_frame_match_exact_frame_count() {
        let dir = std::env::temp_dir().join(format!("undithered_gif_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let gif_path = dir.join("anim.gif");
        let gif_str = gif_path.to_string_lossy().to_string();

        let status = host_command("ffmpeg")
            .args([
                "-y", "-v", "error",
                "-f", "lavfi", "-i", "testsrc2=s=160x120:d=1.2:r=10",
                "-vf", "split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse=diff_mode=rectangle",
                &gif_str,
            ])
            .status();
        let Ok(st) = status else {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };
        assert!(st.success(), "ffmpeg failed to synthesize test GIF");

        let info = probe_video(&gif_str).expect("probe_video must succeed on animated GIF");
        assert_eq!(info.width, 160);
        assert_eq!(info.height, 120);
        assert!(info.total_frames >= 10, "expected >=10 GIF frames, got {}", info.total_frames);
        assert!(info.fps > 1.0 && info.fps <= 60.0, "unexpected GIF fps: {}", info.fps);

        let mut stream = PreviewStream::open(&info, 0, 960).expect("PreviewStream::open on GIF");
        let mut count = 0u32;
        let mut first = Vec::new();
        let mut mid = Vec::new();
        while let Ok(Some(frame)) = stream.read_next() {
            if count == 0 {
                first = frame.clone();
                // Verify repeated-frame cache hits without spawning ffmpeg again!
                let hit = stream.cached_frame(0).expect("frame 0 must be cached");
                assert_eq!(hit.0, frame);
            } else if count == 6 {
                mid = frame;
            }
            count += 1;
            if count > 40 {
                break;
            }
        }
        assert!(
            count >= 10 && count <= 15,
            "PreviewStream must yield ~{} frames at avg fps (not 100fps blowup), got {}",
            info.total_frames,
            count
        );
        assert_ne!(first, mid, "GIF frames must actually advance during playback");

        let (dec_mid, dw, dh) = decode_video_frame(&info, 6, 960).expect("decode_video_frame(6) on GIF");
        assert_eq!((dw, dh), (160, 120));
        assert_ne!(dec_mid, first, "decode_video_frame at frame 6 must differ from frame 0");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn video_export_keeps_tail_frames_when_audio_ends_early() {
        let dir = std::env::temp_dir().join(format!("undithered_short_audio_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let input = dir.join("input.mp4");
        let output = dir.join("output.mp4");
        let input_s = input.to_string_lossy().to_string();
        let output_s = output.to_string_lossy().to_string();

        let status = host_command("ffmpeg")
            .args([
                "-y", "-v", "error",
                "-f", "lavfi", "-i", "testsrc2=s=160x120:d=1:r=10",
                "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.4",
                "-map", "0:v:0", "-map", "1:a:0", "-c:v", "libx264", "-pix_fmt", "yuv420p",
                "-c:a", "aac", "-t", "1", &input_s,
            ])
            .status();
        let Ok(status) = status else {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };
        if !status.success() {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }

        let info = probe_video(&input_s).expect("probe short-audio input");
        assert!(info.has_audio);
        assert_eq!(info.total_frames, 10);
        let opts = VideoExportOptions {
            output_path: output_s.clone(),
            format: "mp4_x264".into(),
            ..VideoExportOptions::default()
        };
        render_video_sync(
            &info,
            &RenderConfig::default(),
            &opts,
            None,
            &AtomicBool::new(false),
            &AtomicU32::new(0),
            &AtomicU32::new(0),
        )
        .expect("render with short audio must preserve video tail");
        let out_info = probe_video(&output_s).expect("probe rendered output");
        assert_eq!(out_info.total_frames, 10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hw_decoder_excludes_gifs_images_and_unsupported_codecs() {
        let mk_info = |path: &str| VideoInfo {
            path: path.to_string(),
            width: 320,
            height: 240,
            fps: 30.0,
            fps_rational: "30/1".to_string(),
            duration_sec: 1.0,
            total_frames: 30,
            has_audio: false,
        };
        assert_eq!(hw_decoder_for_video(&mk_info("/tmp/sample.gif")), None);
        assert_eq!(hw_decoder_for_video(&mk_info("/tmp/SAMPLE.GIF")), None);
        assert_eq!(hw_decoder_for_video(&mk_info("/tmp/frame_0001.png")), None);
        assert_eq!(hw_decoder_for_video(&mk_info("/tmp/photo.webp")), None);

        let ffv1_path = format!("/tmp/undithered_ffv1_test_{}.mkv", std::process::id());
        record_stream_codec(&ffv1_path, "ffv1", "bgr0");
        assert_eq!(hw_decoder_for_video(&mk_info(&ffv1_path)), None);

        let h264_444_path = format!("/tmp/undithered_444_test_{}.mp4", std::process::id());
        record_stream_codec(&h264_444_path, "h264", "yuv444p");
        assert_eq!(hw_decoder_for_video(&mk_info(&h264_444_path)), None);

        let blacklisted_path = format!("/tmp/undithered_bl_test_{}.mp4", std::process::id());
        record_stream_codec(&blacklisted_path, "h264", "yuv420p");
        mark_hwdec_unsupported(&blacklisted_path);
        assert_eq!(hw_decoder_for_video(&mk_info(&blacklisted_path)), None);
    }

    #[test]
    fn preview_stream_ring_cache_preserves_recent_frames_across_eof() {
        let dir = std::env::temp_dir().join(format!("undithered_ring_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mp4_path = dir.join("clip.mp4");
        let mp4_str = mp4_path.to_string_lossy().to_string();

        let status = host_command("ffmpeg")
            .args([
                "-y", "-v", "error",
                "-f", "lavfi", "-i", "testsrc2=s=256x192:d=0.4:r=15",
                "-c:v", "libx264", "-pix_fmt", "yuv420p",
                &mp4_str,
            ])
            .status();
        let Ok(st) = status else {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };
        if !st.success() {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }

        let info = probe_video(&mp4_str).expect("probe_video on synthetic mp4");
        let mut stream = PreviewStream::open(&info, 0, 960).expect("PreviewStream::open on mp4");
        let mut frames = Vec::new();
        while let Ok(Some(f)) = stream.read_next() {
            frames.push(f);
            if frames.len() > 20 {
                break;
            }
        }
        assert!(frames.len() >= 5, "expected >=5 decoded frames, got {}", frames.len());
        let last_idx = (frames.len() - 1) as u32;
        // Ring cache must retain the last frame (and recent frames) even after CleanEof!
        let last_hit = stream.cached_frame(last_idx).expect("last frame must remain cached after EOF");
        assert_eq!(last_hit.0, frames[last_idx as usize]);
        let prev_hit = stream.cached_frame(last_idx - 1).expect("previous frame must hit ring cache");
        assert_eq!(prev_hit.0, frames[(last_idx - 1) as usize]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_nle_video_sync_3stage_pipeline_and_cancel_exit_cleanly() {
        let dir = std::env::temp_dir().join(format!("undithered_nle_pipe_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);

        let mut proj = crate::nle::NleProject::default();
        proj.width = 160;
        proj.height = 120;
        let cfg = RenderConfig::default();

        // 1. Normal non-temporal PNG sequence export through the 3-stage pipeline
        let out_dir = dir.join("seq_ok");
        let opts = VideoExportOptions {
            output_path: out_dir.to_string_lossy().to_string(),
            format: "png_seq".to_string(),
            keep_audio: false,
            ..VideoExportOptions::default()
        };
        let cancel = AtomicBool::new(false);
        let prog = AtomicU32::new(0);
        let tot = AtomicU32::new(0);
        render_nle_video_sync(&proj, &cfg, &opts, None, &cancel, &prog, &tot)
            .expect("render_nle_video_sync png_seq must succeed");
        assert_eq!(prog.load(Ordering::Relaxed), 1);
        assert!(out_dir.join("frame_000000.png").exists());

        // 2. Pre-cancelled export must unwind immediately without hanging
        let cancel_dir = dir.join("seq_cancel");
        let cancel_opts = VideoExportOptions {
            output_path: cancel_dir.to_string_lossy().to_string(),
            format: "png_seq".to_string(),
            keep_audio: false,
            ..VideoExportOptions::default()
        };
        cancel.store(true, Ordering::Relaxed);
        prog.store(0, Ordering::Relaxed);
        render_nle_video_sync(&proj, &cfg, &cancel_opts, None, &cancel, &prog, &tot)
            .expect("cancelled render_nle_video_sync must return Ok(())");
        assert_eq!(prog.load(Ordering::Relaxed), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
