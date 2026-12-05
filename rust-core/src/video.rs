use crate::config::RenderConfig;
use crate::keyframes::{apply_fade, build_edit_frame_schedule};
use crate::krita::CustomThresholdPattern;
use crate::pipeline::{process_frame_with_ctx, stabilize_temporal};
use crate::render_core::RenderContext;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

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
pub fn host_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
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

pub fn probe_video(path: &str) -> Result<VideoInfo, String> {
    let safe_path = safe_local_media_arg(path)?;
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
    let mut fps = 30.0f64;
    let mut fps_rational = "30/1".to_string();
    let mut video_duration_sec = 0.0f64;
    let mut nb_frames = 0u32;
    let mut has_audio = false;
    let mut found_video = false;

    for s in streams {
        let codec_type = s["codec_type"].as_str().unwrap_or("");
        if codec_type == "video" && !found_video {
            found_video = true;
            width = s["width"].as_u64().unwrap_or(0) as u32;
            height = s["height"].as_u64().unwrap_or(0) as u32;
            let rate_cand = s["avg_frame_rate"]
                .as_str()
                .filter(|r| !r.is_empty() && *r != "0/0")
                .or_else(|| s["r_frame_rate"].as_str().filter(|r| !r.is_empty() && *r != "0/0"));
            if let Some(rate_str) = rate_cand {
                if let Some(parsed) = parse_fraction(rate_str) {
                    if parsed.is_finite() && parsed > 0.1 && parsed <= 240.0 {
                        fps = parsed;
                        fps_rational = rate_str.to_string();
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
    let duration_sec = if video_duration_sec > 0.0 {
        video_duration_sec
    } else {
        format_duration_sec
    };

    if nb_frames == 0 && duration_sec > 0.0 {
        nb_frames = (duration_sec * fps).floor().max(1.0) as u32;
    }
    if nb_frames == 0 {
        nb_frames = 1;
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

/// Persistent FFmpeg rawvideo stream for ultra-fast (<1 ms/frame) sequential live playback
/// and exact frame-by-frame stepping in Love2D.
pub struct PreviewStream {
    child: std::process::Child,
    stdout: std::process::ChildStdout,
    pub width: u32,
    pub height: u32,
    pub next_frame_idx: u32,
}

impl PreviewStream {
    pub fn open(info: &VideoInfo, start_frame: u32, max_preview_width: u32) -> Result<Self, String> {
        let (pw, ph) = preview_dims(info, max_preview_width);
        let ts = (start_frame as f64) / info.fps.max(1.0);
        let safe_path = safe_local_media_arg(&info.path)?;
        let mut args = vec![
            "-v".to_string(),
            "error".to_string(),
            "-ss".to_string(),
            format!("{:.6}", ts),
            "-i".to_string(),
            safe_path,
        ];
        if pw != info.width || ph != info.height {
            args.push("-vf".to_string());
            args.push(format!("scale={}:{}", pw, ph));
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
        Ok(Self {
            child,
            stdout,
            width: pw,
            height: ph,
            next_frame_idx: start_frame,
        })
    }

    pub fn read_next(&mut self) -> Result<Option<Vec<u8>>, String> {
        if self.width == 0 || self.height == 0 {
            return Err("Invalid zero-dimension preview stream".into());
        }
        let len = (self.width as usize) * (self.height as usize) * 4;
        let mut buf = vec![0u8; len];
        if read_exact_or_eof(&mut self.stdout, &mut buf)? {
            self.next_frame_idx += 1;
            Ok(Some(buf))
        } else {
            Ok(None)
        }
    }
}

impl Drop for PreviewStream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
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

    let run_decode = |seek_flag: &str, seek_val: String| -> Result<Vec<u8>, String> {
        let mut args = vec![
            "-v".to_string(),
            "error".to_string(),
            seek_flag.to_string(),
            seek_val,
            "-i".to_string(),
            safe_path.clone(),
            "-frames:v".to_string(),
            "1".to_string(),
        ];
        if pw != info.width || ph != info.height {
            args.push("-vf".to_string());
            args.push(format!("scale={}:{}", pw, ph));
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

/// Probe whether RTX NVENC `h264_nvenc` is working on this machine (cached once per process).
pub fn nvenc_available() -> bool {
    static NVENC_CACHED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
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
    if !edit.reverse {
        let mut dec_args = vec![
            "-v".to_string(),
            "error".to_string(),
            "-ss".to_string(),
            format!("{:.6}", start_ts),
            "-i".to_string(),
            safe_in_path.clone(),
            "-frames:v".to_string(),
            src_span_frames.to_string(),
        ];
        if dec_w != info.width || dec_h != info.height {
            dec_args.push("-vf".to_string());
            dec_args.push(format!("scale={}:{}", dec_w, dec_h));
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
        dec_stdout_opt = Some(
            decoder
                .stdout
                .take()
                .ok_or_else(|| "Failed to capture decoder stdout".to_string())?,
        );
        decoder_guard = ChildGuard(Some(decoder));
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
        let use_nvenc = opts.format == "mp4_nvenc" && nvenc_available() && enc_w >= 160 && enc_h >= 64;
        let fps_str = if !info.fps_rational.is_empty() && info.fps_rational != "0/0" {
            info.fps_rational.clone()
        } else {
            format!("{:.6}", info.fps)
        };
        let size_str = format!("{}x{}", out_w, out_h);

        let mut enc_args = vec![
            "-y".to_string(),
            "-v".to_string(),
            "error".to_string(),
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
        ];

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
                enc_args.extend([
                    "-c:v".to_string(),
                    "libwebp_anim".to_string(),
                    "-lossless".to_string(),
                    "0".to_string(),
                    "-quality".to_string(),
                    "85".to_string(),
                    "-loop".to_string(),
                    "0".to_string(),
                ]);
            }
            _ => {
                if enc_w != out_w || enc_h != out_h {
                    enc_args.push("-vf".to_string());
                    enc_args.push(format!("scale={}:{}:flags=neighbor", enc_w, enc_h));
                }
                if use_nvenc {
                    enc_args.extend([
                        "-c:v".to_string(),
                        "h264_nvenc".to_string(),
                        "-preset".to_string(),
                        "p4".to_string(),
                        "-cq".to_string(),
                        opts.crf.clamp(10, 40).to_string(),
                        "-pix_fmt".to_string(),
                        "yuv420p".to_string(),
                    ]);
                } else {
                    enc_args.extend([
                        "-c:v".to_string(),
                        "libx264".to_string(),
                        "-preset".to_string(),
                        "fast".to_string(),
                        "-crf".to_string(),
                        opts.crf.clamp(10, 40).to_string(),
                        "-pix_fmt".to_string(),
                        "yuv420p".to_string(),
                    ]);
                }
                if attach_audio {
                    enc_args.extend(["-c:a".to_string(), "aac".to_string(), "-b:a".to_string(), "192k".to_string(), "-shortest".to_string()]);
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
        let mut cur_raw: Vec<u8> = Vec::new();
        let mut next_dec_frame = start_f;
        let mut decoder_eof = false;

        let dec_stdout = dec_stdout_opt
            .as_mut()
            .ok_or_else(|| "Missing decoder stdout".to_string())?;
        while sched_pos < schedule.len() && !decoder_eof {
            if cancel_flag.load(Ordering::Relaxed) {
                break;
            }
            let mut batch: Vec<(u32, u32, Vec<u8>)> = Vec::with_capacity(batch_size);
            while batch.len() < batch_size && sched_pos < schedule.len() {
                let target_src = schedule[sched_pos];
                // Advance decoder linearly until cur_src_frame == target_src
                while cur_src_frame.map(|c| c < target_src).unwrap_or(true) {
                    let mut tmp = vec![0u8; frame_bytes];
                    if read_exact_or_eof(dec_stdout, &mut tmp)? {
                        cur_src_frame = Some(next_dec_frame);
                        next_dec_frame += 1;
                        cur_raw = tmp;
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

fn read_exact_or_eof<R: Read>(r: &mut R, buf: &mut [u8]) -> Result<bool, String> {
    let mut off = 0usize;
    while off < buf.len() {
        match r.read(&mut buf[off..]) {
            Ok(0) => return Ok(false),
            Ok(n) => off += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Decoder read error: {e}")),
        }
    }
    Ok(true)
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
        let use_nvenc = opts.format == "mp4_nvenc" && nvenc_available() && enc_w >= 160 && enc_h >= 64;
        let fps_str = if !use_custom_fps && !render_proj.fps_rational.is_empty() && render_proj.fps_rational != "0/0" {
            render_proj.fps_rational.clone()
        } else if (out_fps - 29.97).abs() < 0.02 {
            "30000/1001".to_string()
        } else if (out_fps - 23.976).abs() < 0.02 {
            "24000/1001".to_string()
        } else {
            format!("{:.6}", out_fps)
        };
        let mut enc_args = vec![
            "-y".to_string(),
            "-v".to_string(),
            "error".to_string(),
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
        ];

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
                enc_args.extend([
                    "-vf".to_string(),
                    "split[s0][s1];[s0]scale='min(iw,480)':-1:flags=fast_bilinear,palettegen=max_colors=256:stats_mode=diff:reserve_transparent=0[p];[s1][p]paletteuse=dither=none:diff_mode=rectangle".to_string(),
                ]);
            }
            "webp" => {
                enc_args.extend([
                    "-c:v".to_string(),
                    "libwebp_anim".to_string(),
                    "-lossless".to_string(),
                    "0".to_string(),
                    "-quality".to_string(),
                    "85".to_string(),
                    "-loop".to_string(),
                    "0".to_string(),
                ]);
            }
            "mkv_ffv1" => {
                // Bit-exact lossless RGB master archive (Doc 3 §11.3, V20!)
                enc_args.extend([
                    "-c:v".to_string(),
                    "ffv1".to_string(),
                    "-level".to_string(),
                    "3".to_string(),
                    "-pix_fmt".to_string(),
                    "bgr0".to_string(),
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
                if enc_w != out_w || enc_h != out_h {
                    enc_args.push("-vf".to_string());
                    enc_args.push(format!("scale={}:{}:flags=neighbor", enc_w, enc_h));
                }
                if use_nvenc {
                    enc_args.extend([
                        "-c:v".to_string(),
                        "h264_nvenc".to_string(),
                        "-preset".to_string(),
                        "p4".to_string(),
                        "-cq".to_string(),
                        opts.crf.clamp(10, 40).to_string(),
                        "-pix_fmt".to_string(),
                        "yuv420p".to_string(),
                    ]);
                } else {
                    enc_args.extend([
                        "-c:v".to_string(),
                        "libx264".to_string(),
                        "-preset".to_string(),
                        "fast".to_string(),
                        "-crf".to_string(),
                        opts.crf.clamp(10, 40).to_string(),
                        "-pix_fmt".to_string(),
                        "yuv420p".to_string(),
                    ]);
                }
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

    let mut video_cache = std::collections::HashMap::new();
    let mut image_cache = std::collections::HashMap::new();
    let mut streams = std::collections::HashMap::new();
    let mut temporal = crate::signal_fx::LayerHistoryStore::default();
    let layer_is_temporal = |l: &crate::nle::EffectLayer| -> bool {
        crate::signal_fx::effect_layer_is_temporal(l, cfg)
    };
    let has_temporal_fx = render_proj.effect_layers.iter().any(&layer_is_temporal)
        || render_proj.tracks.iter().any(|t| {
            t.effects.iter().any(&layer_is_temporal)
                || t.clips.iter().any(|c| c.effects.iter().any(&layer_is_temporal))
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

    // Temporal preroll when exporting a mid-sequence range `[start_f, end_f)` (Doc 3 §10.2, V15!)
    if has_temporal_fx && start_f > 0 {
        for pf in 0..start_f {
            if cancel_flag.load(Ordering::Relaxed) {
                break;
            }
            let (raw, cw, ch) = crate::nle::composite_nle_frame_full(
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

    // Dedicated async FFmpeg pipe writer thread so GPU/CPU rendering overlaps 100% with NVENC/x264 encoding!
    let mut writer_tx: Option<std::sync::mpsc::SyncSender<Vec<u8>>> = None;
    let mut writer_handle: Option<std::thread::JoinHandle<Result<(), String>>> = None;
    if let Some(mut stdin) = enc_stdin_opt.take() {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(4);
        let h = std::thread::spawn(move || -> Result<(), String> {
            while let Ok(frame_bytes) = rx.recv() {
                stdin
                    .write_all(&frame_bytes)
                    .map_err(|e| format!("NLE encoder pipe error: {e}"))?;
            }
            Ok(())
        });
        writer_tx = Some(tx);
        writer_handle = Some(h);
    }

    let has_master_fx = !render_proj.effect_layers.is_empty();
    let gpu_on = crate::gpu::is_gpu_active();
    // Stream 1-by-1 into the bounded writer channel when GPU is active or no parallel CPU master FX exist,
    // so Frame 0 hits NVENC immediately and GPU render + NVENC encode run concurrently!
    let batch_size = if has_temporal_fx || !has_master_fx || gpu_on { 1usize } else { 6usize };
    let mut out_idx = 0u32;
    let mut done_count = 0u32;

    while out_idx < num_frames {
        if cancel_flag.load(Ordering::Relaxed) {
            break;
        }
        let mut batch: Vec<(u32, u32, Vec<u8>, u32, u32)> = Vec::with_capacity(batch_size);
        for _ in 0..batch_size {
            if out_idx >= num_frames {
                break;
            }
            let timeline_f = if use_custom_fps {
                let off = ((out_idx as f64) * proj_fps / out_fps).floor() as u32;
                (start_f + off).min(end_f.saturating_sub(1))
            } else {
                start_f + out_idx
            };
            let af = audio_analysis.get((timeline_f.saturating_sub(start_f)) as usize).copied();
            let (raw, cw, ch) = crate::nle::composite_nle_frame_full(
                &render_proj,
                timeline_f,
                max_w,
                cfg,
                custom_pattern,
                &mut video_cache,
                &mut image_cache,
                &mut streams,
                if has_temporal_fx { Some(&mut temporal) } else { None },
                af,
            );
            batch.push((out_idx, timeline_f, raw, cw, ch));
            out_idx += 1;
        }
        if batch.is_empty() {
            break;
        }

        // Apply master effect layers (skip zero-work clones when effect_layers is empty!)
        let processed: Vec<(u32, Vec<u8>, u32, u32)> = if !has_master_fx {
            batch
                .into_iter()
                .map(|(oi, _tf, mut raw, cw, ch)| {
                    apply_fade(
                        &mut raw,
                        oi,
                        num_frames,
                        cfg.timeline.edit.fade_in_frames,
                        cfg.timeline.edit.fade_out_frames,
                    );
                    (oi, raw, cw, ch)
                })
                .collect()
        } else if has_temporal_fx || batch_size == 1 {
            batch
                .into_iter()
                .map(|(oi, tf, raw, cw, ch)| {
                    let af = audio_analysis.get((tf.saturating_sub(start_f)) as usize).copied();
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
                        if has_temporal_fx { Some(&mut temporal) } else { None },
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
                .collect()
        } else {
            batch
                .into_par_iter()
                .map(|(oi, tf, raw, cw, ch)| {
                    let af = audio_analysis.get((tf.saturating_sub(start_f)) as usize).copied();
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
                .collect()
        };

        for (fidx, mut rgba, mut cw, mut ch) in processed {
            if cancel_flag.load(Ordering::Relaxed) {
                break;
            }
            if needs_reframe || cw != enc_w || ch != enc_h {
                rgba = crate::compositor::rescale_frame_rgba(
                    &rgba,
                    cw,
                    ch,
                    enc_w,
                    enc_h,
                    fit_mode,
                    sampling,
                    [0, 0, 0, 255],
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
                    break;
                }
            }
            done_count += 1;
            progress_frame.store(done_count, Ordering::Relaxed);
        }
    }

    drop(streams);
    drop(writer_tx);
    // On cancel, kill FFmpeg BEFORE joining writer_handle so a blocked stdin write unwinds immediately
    if cancel_flag.load(Ordering::Relaxed) {
        if let Some(ref mut enc) = encoder_guard.0 {
            let _ = enc.kill();
        }
    }
    let pipe_err = writer_handle
        .and_then(|h| h.join().ok())
        .and_then(|r| r.err());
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
