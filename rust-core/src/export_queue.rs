//! Snapshot-Based Export Queue, Delivery Profiles & FFprobe Output Verification (Doc 3 §11.3, V15/V16/V19/V20/V21).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::audio::{decode_audio_pcm_48k, mix_audio_block, write_wav_s16, AudioBuffer, PROJECT_SAMPLE_RATE};
use crate::config::RenderConfig;
use crate::krita::CustomThresholdPattern;
use crate::nle::NleProject;
use crate::timecode::{RationalTime, RoundPolicy};
use crate::video::{spawn_nle_video_render, VideoExportOptions, VideoRenderHandle};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExportProfileId {
    #[default]
    WebH264,
    High444H264,
    PixelPerfectMasterFfv1,
    Ffv1AlphaMkv,
    WebmVp9Alpha,
    Prores4444Alpha,
    PngSequence,
    GifLoop,
    WebpLoop,
    AudioWavOnly,
}

impl ExportProfileId {
    pub fn default_extension(self) -> &'static str {
        match self {
            ExportProfileId::WebH264 | ExportProfileId::High444H264 => "mp4",
            ExportProfileId::PixelPerfectMasterFfv1 | ExportProfileId::Ffv1AlphaMkv => "mkv",
            ExportProfileId::WebmVp9Alpha => "webm",
            ExportProfileId::Prores4444Alpha => "mov",
            ExportProfileId::PngSequence => "png",
            ExportProfileId::GifLoop => "gif",
            ExportProfileId::WebpLoop => "webp",
            ExportProfileId::AudioWavOnly => "wav",
        }
    }

    pub fn is_video_profile(self) -> bool {
        !matches!(self, ExportProfileId::AudioWavOnly)
    }

    pub fn supports_alpha(self) -> bool {
        matches!(
            self,
            ExportProfileId::WebmVp9Alpha
                | ExportProfileId::Prores4444Alpha
                | ExportProfileId::Ffv1AlphaMkv
                | ExportProfileId::PngSequence
                | ExportProfileId::WebpLoop
                | ExportProfileId::GifLoop
        )
    }

    pub fn is_alpha_dedicated(self) -> bool {
        matches!(
            self,
            ExportProfileId::WebmVp9Alpha
                | ExportProfileId::Prores4444Alpha
                | ExportProfileId::Ffv1AlphaMkv
        )
    }

    pub fn is_frame_exact(self) -> bool {
        matches!(
            self,
            ExportProfileId::WebH264
                | ExportProfileId::High444H264
                | ExportProfileId::PixelPerfectMasterFfv1
                | ExportProfileId::Ffv1AlphaMkv
                | ExportProfileId::WebmVp9Alpha
                | ExportProfileId::Prores4444Alpha
                | ExportProfileId::PngSequence
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportProfileSpec {
    pub id: ExportProfileId,
    pub label: String,
    pub description: String,
    pub extension: String,
    pub pix_fmt: String,
    pub lossless: bool,
}

pub fn builtin_export_profiles() -> Vec<ExportProfileSpec> {
    vec![
        ExportProfileSpec {
            id: ExportProfileId::WebH264,
            label: "Web Delivery (MP4 H.264 4:2:0)".into(),
            description: "Universal MP4 H.264 (NVENC/x264) + 48 kHz AAC stereo".into(),
            extension: "mp4".into(),
            pix_fmt: "yuv420p".into(),
            lossless: false,
        },
        ExportProfileSpec {
            id: ExportProfileId::High444H264,
            label: "Sharp Lines (MP4 H.264 4:4:4)".into(),
            description: "Full chroma resolution for crisp 1px spectral/dither lines".into(),
            extension: "mp4".into(),
            pix_fmt: "yuv444p".into(),
            lossless: false,
        },
        ExportProfileSpec {
            id: ExportProfileId::PixelPerfectMasterFfv1,
            label: "Pixel-Perfect Master (MKV FFV1)".into(),
            description: "Bit-exact lossless RGB master archive + PCM audio".into(),
            extension: "mkv".into(),
            pix_fmt: "bgr0".into(),
            lossless: true,
        },
        ExportProfileSpec {
            id: ExportProfileId::WebmVp9Alpha,
            label: "WebM VP9 + Alpha (Transparent)".into(),
            description: "Web-ready transparent video (VP9 yuva420p) + Opus audio".into(),
            extension: "webm".into(),
            pix_fmt: "yuva420p".into(),
            lossless: false,
        },
        ExportProfileSpec {
            id: ExportProfileId::Prores4444Alpha,
            label: "ProRes 4444 + Alpha (.mov)".into(),
            description: "Broadcast 10-bit editing master with full straight alpha + PCM audio".into(),
            extension: "mov".into(),
            pix_fmt: "yuva444p10le".into(),
            lossless: false,
        },
        ExportProfileSpec {
            id: ExportProfileId::Ffv1AlphaMkv,
            label: "FFV1 Lossless + Alpha (.mkv)".into(),
            description: "Bit-exact lossless RGBA archive preserving full alpha + PCM audio".into(),
            extension: "mkv".into(),
            pix_fmt: "bgra".into(),
            lossless: true,
        },
        ExportProfileSpec {
            id: ExportProfileId::PngSequence,
            label: "PNG Image Sequence (RGBA)".into(),
            description: "Lossless numbered PNG frames preserving full alpha channel".into(),
            extension: "png".into(),
            pix_fmt: "rgba".into(),
            lossless: true,
        },
        ExportProfileSpec {
            id: ExportProfileId::GifLoop,
            label: "Animated GIF Loop".into(),
            description: "Palette-aware animated GIF loop for social sharing".into(),
            extension: "gif".into(),
            pix_fmt: "pal8".into(),
            lossless: false,
        },
        ExportProfileSpec {
            id: ExportProfileId::WebpLoop,
            label: "Animated WebP Loop".into(),
            description: "High-color lossless/lossy animated WebP loop".into(),
            extension: "webp".into(),
            pix_fmt: "yuva420p".into(),
            lossless: false,
        },
        ExportProfileSpec {
            id: ExportProfileId::AudioWavOnly,
            label: "Audio Master (48 kHz WAV)".into(),
            description: "Sample-accurate stereo 48 kHz multi-track audio mixdown".into(),
            extension: "wav".into(),
            pix_fmt: "pcm_s16le".into(),
            lossless: true,
        },
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportVerification {
    pub verified: bool,
    pub codec: String,
    pub pix_fmt: String,
    pub width: u32,
    pub height: u32,
    pub duration_sec: f64,
    pub has_audio: bool,
    #[serde(default)]
    pub frame_count: u32,
    #[serde(default)]
    pub loop_count: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frame_durations_ms: Vec<u32>,
    #[serde(default)]
    pub status: String, // "verified" | "partial_verification" | "verification_unavailable" | "failed"
    pub notes: Vec<String>,
}

/// Fast decoded frame-count fallback (`ENG-05` / `ENG-T20`) for containers like MKV (`FFV1`) and WebM
/// that omit `stream.nb_frames` in container stream headers.
fn probe_decoded_frame_count(path: &str) -> Option<u32> {
    let out = crate::video::host_command("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-count_frames",
            "-show_entries",
            "stream=nb_read_frames",
            "-of",
            "default=nokey=1:noprint_wrappers=1",
            "--",
            path,
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if let Ok(n) = line.trim().parse::<u32>() {
            if n > 0 {
                return Some(n);
            }
        }
    }
    None
}

fn path_expects_video_stream(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    !matches!(
        ext.as_str(),
        "wav" | "flac" | "ogg" | "mp3" | "m4a" | "aac" | "opus"
    )
}

/// Build a job-scoped sibling temporary output path (`<stem>.part-job<id>.<ext>`) for single-file
/// exports (`mp4`, `mkv`, `gif`, `webp`, `wav`) so in-flight failure or cancellation NEVER corrupts
/// or deletes a pre-existing user file at `output_path` (`ENG-T27`).
pub fn build_job_temp_output_path(
    output_path: &str,
    job_id: u64,
    profile: ExportProfileId,
) -> Option<String> {
    if profile == ExportProfileId::PngSequence || output_path.trim().is_empty() {
        return None;
    }
    let p = Path::new(output_path);
    let parent = p
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("export");
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| profile.default_extension());
    Some(
        parent
            .join(format!("{stem}.part-job{job_id}-p{}.{ext}", std::process::id()))
            .display()
            .to_string(),
    )
}

/// Independent pure-Rust WebP RIFF `VP8X`/`ANIM`/`ANMF` parser (S04-016) so animated WebP
/// verification NEVER reports `verified:true` with `0×0 / 0.0s` when ffprobe lacks WebP timing.
pub fn verify_webp_riff(path: &str) -> ExportVerification {
    let fail = |msg: String| ExportVerification {
        verified: false,
        codec: "webp".into(),
        pix_fmt: String::new(),
        width: 0,
        height: 0,
        duration_sec: 0.0,
        has_audio: false,
        frame_count: 0,
        loop_count: 0,
        frame_durations_ms: Vec::new(),
        status: "verification_unavailable".into(),
        notes: vec![msg],
    };
    let Ok(bytes) = std::fs::read(path) else {
        return fail("Failed to read WebP output file".into());
    };
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return fail("Not a valid RIFF WEBP container".into());
    };
    let mut width = 0u32;
    let mut height = 0u32;
    let mut has_alpha = false;
    let mut loop_count = 0u16;
    let mut frame_durations_ms = Vec::new();
    let mut off = 12usize;
    while off + 8 <= bytes.len() {
        let fourcc = &bytes[off..off + 4];
        let clen = u32::from_le_bytes([bytes[off + 4], bytes[off + 5], bytes[off + 6], bytes[off + 7]]) as usize;
        let payload_start = off + 8;
        let payload_end = (payload_start + clen).min(bytes.len());
        let payload = &bytes[payload_start..payload_end];
        if fourcc == b"VP8X" && payload.len() >= 10 {
            has_alpha = (payload[0] & 0x10) != 0;
            width = 1 + (payload[4] as u32 | ((payload[5] as u32) << 8) | ((payload[6] as u32) << 16));
            height = 1 + (payload[7] as u32 | ((payload[8] as u32) << 8) | ((payload[9] as u32) << 16));
        } else if fourcc == b"ANIM" && payload.len() >= 6 {
            loop_count = u16::from_le_bytes([payload[4], payload[5]]);
        } else if fourcc == b"ANMF" && payload.len() >= 16 {
            let dur_ms = payload[12] as u32 | ((payload[13] as u32) << 8) | ((payload[14] as u32) << 16);
            frame_durations_ms.push(dur_ms);
        }
        off = payload_start + clen + (clen & 1);
    }
    if width == 0 || height == 0 {
        if let Ok((w, h)) = image::image_dimensions(path) {
            width = w;
            height = h;
        }
    }
    let frame_count = frame_durations_ms.len() as u32;
    let total_ms: u64 = frame_durations_ms.iter().map(|&d| d as u64).sum();
    let duration_sec = (total_ms as f64) / 1000.0;
    let pix_fmt = if has_alpha { "yuva420p" } else { "yuv420p" }.to_string();
    let mut notes = Vec::new();
    let ok = width > 0 && height > 0 && frame_count > 0 && total_ms > 0;
    if ok {
        notes.push(format!(
            "RIFF WebP verified: {}x{}, {} ANMF frames, {} ms total (loop_count={})",
            width, height, frame_count, total_ms, loop_count
        ));
    } else {
        notes.push("WebP container lacks verifiable animation metadata (VP8X/ANMF)".into());
    }
    ExportVerification {
        verified: ok,
        codec: "webp".into(),
        pix_fmt,
        width,
        height,
        duration_sec,
        has_audio: false,
        frame_count,
        loop_count,
        frame_durations_ms,
        status: if ok { "verified" } else { "verification_unavailable" }.into(),
        notes,
    }
}

/// Independent PNG sequence verifier (S04-016): checks count, range, dimensions, alpha, and real decode.
pub fn verify_png_sequence(dir_path: &str, expected_frames: u32, fps: f64) -> ExportVerification {
    let dir = Path::new(dir_path);
    let mut pngs: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .ok()
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .and_then(|s| s.to_str())
                        .map(|e| e.eq_ignore_ascii_case("png"))
                        .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default();
    pngs.sort();
    let count = pngs.len() as u32;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut pix_fmt = "rgba".to_string();
    let mut notes = Vec::new();
    let mut decoded_ok = false;
    if let Some(first) = pngs.first() {
        match image::open(first) {
            Ok(im) => {
                width = im.width();
                height = im.height();
                pix_fmt = if im.color().has_alpha() { "rgba" } else { "rgb24" }.into();
                decoded_ok = width > 0 && height > 0;
            }
            Err(e) => notes.push(format!("First PNG frame decode failed: {e}")),
        }
    }
    if decoded_ok {
        if let Some(last) = pngs.last() {
            if let Ok(im) = image::open(last) {
                if im.width() != width || im.height() != height {
                    decoded_ok = false;
                    notes.push(format!(
                        "PNG dimension mismatch: first {}x{}, last {}x{}",
                        width, height, im.width(), im.height()
                    ));
                }
            } else {
                decoded_ok = false;
                notes.push("Last PNG frame decode failed".into());
            }
        }
    }
    if expected_frames > 0 && count != expected_frames {
        notes.push(format!("Expected {expected_frames} PNG frames, found {count}"));
    }
    let ok = decoded_ok && count > 0 && (expected_frames == 0 || count == expected_frames);
    if ok {
        notes.push(format!("Verified {count} PNG frames ({width}x{height} {pix_fmt})"));
    }
    ExportVerification {
        verified: ok,
        codec: "png".into(),
        pix_fmt,
        width,
        height,
        duration_sec: count as f64 / fps.max(1.0),
        has_audio: false,
        frame_count: count,
        loop_count: 0,
        frame_durations_ms: Vec::new(),
        status: if ok { "verified" } else { "failed" }.into(),
        notes,
    }
}

/// Inspect a finished export file with `ffprobe` to verify actual streams, dimensions, pix_fmt,
/// decoded frame count (including FFV1 MKV fallback), and expected audio (`ENG-05` / `ENG-T20`).
pub fn verify_export_with_ffprobe_expected(path: &str, expect_audio: bool) -> ExportVerification {
    if !Path::new(path).exists() {
        return ExportVerification {
            verified: false,
            codec: String::new(),
            pix_fmt: String::new(),
            width: 0,
            height: 0,
            duration_sec: 0.0,
            has_audio: false,
            frame_count: 0,
            loop_count: 0,
            frame_durations_ms: Vec::new(),
            status: "failed".into(),
            notes: vec!["Output file does not exist".into()],
        };
    }
    if path.to_ascii_lowercase().ends_with(".webp") {
        return verify_webp_riff(path);
    }
    let expects_video = path_expects_video_stream(path);
    let out = crate::video::host_command("ffprobe")
        .args(["-v", "error", "-show_streams", "-show_format", "-of", "json", "--", path])
        .output();
    let Ok(out) = out else {
        return ExportVerification {
            verified: false,
            codec: String::new(),
            pix_fmt: String::new(),
            width: 0,
            height: 0,
            duration_sec: 0.0,
            has_audio: false,
            frame_count: 0,
            loop_count: 0,
            frame_durations_ms: Vec::new(),
            status: "partial_verification".into(),
            notes: vec!["ffprobe unavailable for full stream inspection".into()],
        };
    };
    if !out.status.success() {
        return ExportVerification {
            verified: false,
            codec: String::new(),
            pix_fmt: String::new(),
            width: 0,
            height: 0,
            duration_sec: 0.0,
            has_audio: false,
            frame_count: 0,
            loop_count: 0,
            frame_durations_ms: Vec::new(),
            status: "failed".into(),
            notes: vec![format!("ffprobe error: {}", String::from_utf8_lossy(&out.stderr).trim())],
        };
    }
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return ExportVerification {
            verified: false,
            codec: String::new(),
            pix_fmt: String::new(),
            width: 0,
            height: 0,
            duration_sec: 0.0,
            has_audio: false,
            frame_count: 0,
            loop_count: 0,
            frame_durations_ms: Vec::new(),
            status: "failed".into(),
            notes: vec!["Failed to parse ffprobe JSON".into()],
        };
    };
    let mut video_codec = String::new();
    let mut audio_codec = String::new();
    let mut pix_fmt = String::new();
    let mut width = 0u32;
    let mut height = 0u32;
    let mut has_video = false;
    let mut has_audio = false;
    let mut frame_count = 0u32;
    if let Some(streams) = json.get("streams").and_then(|s| s.as_array()) {
        for s in streams {
            let stype = s.get("codec_type").and_then(|v| v.as_str()).unwrap_or("");
            if stype == "video" && video_codec.is_empty() {
                has_video = true;
                video_codec = s.get("codec_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                pix_fmt = s.get("pix_fmt").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let alpha_tag = s
                    .get("tags")
                    .and_then(|t| t.get("alpha_mode"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if alpha_tag == "1" && pix_fmt == "yuv420p" {
                    pix_fmt = "yuva420p".to_string();
                }
                width = s.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                height = s.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                frame_count = s
                    .get("nb_frames")
                    .and_then(|v| v.as_str().and_then(|n| n.parse::<u32>().ok()).or_else(|| v.as_u64().map(|n| n as u32)))
                    .unwrap_or(0);
            } else if stype == "audio" {
                has_audio = true;
                if audio_codec.is_empty() {
                    audio_codec = s.get("codec_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                }
            }
        }
    }

    // ENG-05: Fallback to `ffprobe -count_frames` (`nb_read_frames`) when container omits `nb_frames` (e.g. FFV1 MKV)!
    if has_video && frame_count == 0 {
        if let Some(decoded_count) = probe_decoded_frame_count(path) {
            frame_count = decoded_count;
        }
    }

    let duration_sec = json
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|d| d.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| d.as_f64()))
        .unwrap_or(0.0);

    let mut notes = Vec::new();
    if pix_fmt == "yuv420p" {
        notes.push(
            "4:2:0 chroma subsampling active (1px saturated lines may soften; use 4:4:4 or FFV1 for pixel-exact archive)"
                .into(),
        );
    }

    let codec = if expects_video || has_video {
        video_codec.clone()
    } else {
        audio_codec.clone()
    };

    let mut verified = if expects_video {
        has_video && !video_codec.is_empty() && width > 0 && height > 0 && frame_count > 0
    } else {
        has_audio && !audio_codec.is_empty()
    };

    if expects_video && (!has_video || video_codec.is_empty()) {
        verified = false;
        notes.push("Expected video stream is missing in exported output".into());
    } else if has_video && (width == 0 || height == 0) {
        verified = false;
        notes.push("Video stream metadata missing width/height".into());
    } else if expects_video && frame_count == 0 {
        verified = false;
        notes.push("Decoded video frame count is 0 or unavailable".into());
    }

    if expect_audio && !has_audio {
        verified = false;
        notes.push("Expected audio stream is missing in exported output".into());
    }

    let status = if verified {
        "verified"
    } else if has_video && width > 0 && height > 0 && frame_count == 0 {
        "partial_verification"
    } else {
        "failed"
    }
    .into();

    ExportVerification {
        verified,
        codec,
        pix_fmt,
        width,
        height,
        duration_sec,
        has_audio,
        frame_count,
        loop_count: 0,
        frame_durations_ms: Vec::new(),
        status,
        notes,
    }
}

pub fn verify_export_with_ffprobe(path: &str) -> ExportVerification {
    verify_export_with_ffprobe_expected(path, false)
}

/// Full specification-aware export verifier (`ENG-05` / `ENG-T20`).
/// Validates stream presence, exact dimensions, expected audio, and decoded `frame_count == expected_frames`
/// on frame-exact profiles (`FFV1`, `PNG Sequence`, `H.264`), distinguishing `"verified"`,
/// `"partial_verification"`, and `"failed"`.
pub fn verify_export_against_spec(
    path: &str,
    profile: ExportProfileId,
    expected_w: u32,
    expected_h: u32,
    expected_frames: u32,
    expect_audio: bool,
) -> ExportVerification {
    if profile == ExportProfileId::PngSequence {
        let mut ver = verify_png_sequence(path, expected_frames, 30.0);
        if ver.verified && expected_w > 0 && expected_h > 0 && (ver.width != expected_w || ver.height != expected_h) {
            ver.verified = false;
            ver.status = "failed".into();
            ver.notes.push(format!(
                "Expected PNG dimensions {}x{}, got {}x{}",
                expected_w, expected_h, ver.width, ver.height
            ));
        }
        return ver;
    }

    if profile == ExportProfileId::AudioWavOnly {
        let mut ver = verify_export_with_ffprobe_expected(path, true);
        if !ver.has_audio || ver.codec.is_empty() {
            if ver.status != "partial_verification" {
                ver.verified = false;
                ver.status = "failed".into();
            }
        }
        return ver;
    }

    // Video / animation profiles MUST have a valid video/animation stream (never audio-only!)
    let mut ver = if profile == ExportProfileId::WebpLoop {
        verify_webp_riff(path)
    } else {
        verify_export_with_ffprobe_expected(path, expect_audio)
    };

    if ver.status == "partial_verification" || ver.status == "verification_unavailable" {
        if !Path::new(path).exists() {
            ver.verified = false;
            ver.status = "failed".into();
            return ver;
        }
        if profile == ExportProfileId::WebpLoop {
            ver.verified = false;
            ver.status = "failed".into();
            return ver;
        }
        ver.verified = false;
        ver.status = "partial_verification".into();
        return ver;
    }

    if ver.codec.is_empty() || ver.width == 0 || ver.height == 0 {
        ver.verified = false;
        ver.status = "failed".into();
        if ver.notes.is_empty() {
            ver.notes.push("Missing video stream or dimensions in video export".into());
        }
        return ver;
    }

    if (expected_w > 0 && ver.width != expected_w) || (expected_h > 0 && ver.height != expected_h) {
        ver.verified = false;
        ver.status = "failed".into();
        ver.notes.push(format!(
            "Dimension mismatch: expected {}x{}, got {}x{}",
            expected_w, expected_h, ver.width, ver.height
        ));
        return ver;
    }

    if expect_audio && !ver.has_audio {
        ver.verified = false;
        ver.status = "failed".into();
        return ver;
    }

    if expected_frames > 0 {
        if ver.frame_count == 0 {
            ver.verified = false;
            ver.status = "partial_verification".into();
            ver.notes.push("Decoded frame count unavailable".into());
            return ver;
        }
        if profile.is_frame_exact() {
            if ver.frame_count != expected_frames {
                ver.verified = false;
                ver.status = "failed".into();
                ver.notes.push(format!(
                    "Frame count mismatch: expected {}, decoded {}",
                    expected_frames, ver.frame_count
                ));
                return ver;
            }
        } else if ver.frame_count > expected_frames {
            ver.verified = false;
            ver.status = "failed".into();
            ver.notes.push(format!(
                "Decoded frame count {} exceeds expected {}",
                ver.frame_count, expected_frames
            ));
            return ver;
        } else if ver.frame_count < expected_frames {
            ver.verified = true;
            ver.status = "partial_verification".into();
            ver.notes.push(format!(
                "Animated loop encoder coalesced identical frames ({} chunks for {} timeline frames)",
                ver.frame_count, expected_frames
            ));
            return ver;
        }
    }

    ver.verified = true;
    ver.status = "verified".into();
    ver
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportJobStatus {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

/// Immutable snapshot of a render job so editing the live project while exporting NEVER affects it (V16!).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportJobSummary {
    pub job_id: u64,
    pub label: String,
    pub output_path: String,
    pub profile: ExportProfileId,
    #[serde(default = "default_source_mode_eq")]
    pub source_mode: String,
    #[serde(default)]
    pub precomp_clip_id: Option<u64>,
    pub status: ExportJobStatus,
    pub phase: String,
    pub progress: f32,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    #[serde(default = "default_fit_mode_eq")]
    pub fit_mode: String,
    #[serde(default = "default_sampling_eq")]
    pub sampling: String,
    pub start_frame: u32,
    pub end_frame: u32,
    pub project_revision: u64,
    pub elapsed_sec: f32,
    pub error: Option<String>,
    pub verification: Option<ExportVerification>,
    #[serde(default)]
    pub transparent_background: bool,
}

fn default_fit_mode_eq() -> String {
    "fit".into()
}
fn default_sampling_eq() -> String {
    "smooth".into()
}
fn default_source_mode_eq() -> String {
    "sequence".into()
}

struct QueuedJob {
    summary: ExportJobSummary,
    nle_snapshot: NleProject,
    cfg_snapshot: RenderConfig,
    pattern_snapshot: Option<CustomThresholdPattern>,
    keep_audio: bool,
    crf: u32,
    hardware_encoder: String,
    handle: Option<VideoRenderHandle>,
    started_at: Option<Instant>,
    cancel_flag: Arc<AtomicBool>,
    temp_output_path: Option<String>,
    temp_cleaned: bool,
}

impl QueuedJob {
    fn release_heavy_snapshots(&mut self) {
        self.handle = None;
        self.nle_snapshot = NleProject::default();
        self.pattern_snapshot = None;
    }
}

/// Manages immutable queued export jobs cleanly across preview edits.
pub struct ExportQueue {
    next_job_id: u64,
    jobs: Vec<QueuedJob>,
    audio_cache: Arc<Mutex<HashMap<String, AudioBuffer>>>,
    /// "auto" (NVENC -> x264 fallback) | "cpu" (force software x264)
    pub hardware_encoder: String,
}

impl Default for ExportQueue {
    fn default() -> Self {
        Self {
            next_job_id: 1,
            jobs: Vec::new(),
            audio_cache: Arc::new(Mutex::new(HashMap::new())),
            hardware_encoder: "auto".into(),
        }
    }
}

impl Drop for ExportQueue {
    fn drop(&mut self) {
        for job in &mut self.jobs {
            if !job.temp_cleaned {
                job.cancel_flag.store(true, Ordering::Relaxed);
                if let Some(ref h) = job.handle {
                    h.cancel_flag.store(true, Ordering::Relaxed);
                    for _ in 0..40 {
                        if h.status().done {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                if let Some(ref tp) = job.temp_output_path {
                    let _ = std::fs::remove_file(tp);
                }
                job.temp_cleaned = true;
            }
        }
    }
}

impl ExportQueue {
    pub fn set_hardware_encoder(&mut self, policy: &str) {
        self.hardware_encoder = match policy.to_ascii_lowercase().as_str() {
            "cpu" | "software" => "cpu".into(),
            _ => "auto".into(),
        };
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enqueue(
        &mut self,
        label: String,
        output_path: String,
        profile: ExportProfileId,
        nle: &NleProject,
        cfg: &RenderConfig,
        pattern: Option<&CustomThresholdPattern>,
        width: u32,
        height: u32,
        fps: f64,
        start_frame: u32,
        end_frame: u32,
        keep_audio: bool,
        crf: u32,
        project_revision: u64,
    ) -> u64 {
        self.enqueue_with_framing(
            label,
            output_path,
            profile,
            nle,
            cfg,
            pattern,
            width,
            height,
            fps,
            "fit".into(),
            "smooth".into(),
            start_frame,
            end_frame,
            keep_audio,
            crf,
            project_revision,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_with_framing(
        &mut self,
        label: String,
        output_path: String,
        profile: ExportProfileId,
        nle: &NleProject,
        cfg: &RenderConfig,
        pattern: Option<&CustomThresholdPattern>,
        width: u32,
        height: u32,
        fps: f64,
        fit_mode: String,
        sampling: String,
        start_frame: u32,
        end_frame: u32,
        keep_audio: bool,
        crf: u32,
        project_revision: u64,
        hardware_encoder_override: Option<&str>,
    ) -> u64 {
        let id = self.next_job_id;
        self.next_job_id += 1;
        let fit_mode = if fit_mode.trim().is_empty() { "fit".into() } else { fit_mode.trim().to_ascii_lowercase() };
        let sampling = if sampling.trim().is_empty() { "smooth".into() } else { sampling.trim().to_ascii_lowercase() };
        let hw_enc = match hardware_encoder_override.map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("cpu" | "software") => "cpu".to_string(),
            Some("auto" | "gpu" | "nvenc") => "auto".to_string(),
            _ => self.hardware_encoder.clone(),
        };
        let summary = ExportJobSummary {
            job_id: id,
            label,
            output_path,
            profile,
            source_mode: "sequence".into(),
            precomp_clip_id: None,
            status: ExportJobStatus::Queued,
            phase: "queued".into(),
            progress: 0.0,
            width,
            height,
            fps,
            fit_mode,
            sampling,
            start_frame,
            end_frame,
            project_revision,
            elapsed_sec: 0.0,
            error: None,
            verification: None,
            transparent_background: profile.is_alpha_dedicated()
                || (profile.supports_alpha() && nle.transparent_stage),
        };
        self.jobs.push(QueuedJob {
            summary,
            nle_snapshot: nle.clone(),
            cfg_snapshot: cfg.clone(),
            pattern_snapshot: pattern.cloned(),
            keep_audio,
            crf,
            hardware_encoder: hw_enc,
            handle: None,
            started_at: None,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            temp_output_path: None,
            temp_cleaned: true,
        });
        self.poll_and_advance();
        id
    }

    pub fn cancel_job(&mut self, job_id: u64) -> bool {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.summary.job_id == job_id) {
            job.cancel_flag.store(true, Ordering::Relaxed);
            if let Some(ref h) = job.handle {
                h.cancel_flag.store(true, Ordering::Relaxed);
                // Wait briefly for worker thread to terminate FFmpeg and release the `.part-job<id>` handle
                for _ in 0..200 {
                    if h.status().done {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                if h.status().done {
                    if !job.temp_cleaned {
                        if let Some(ref tp) = job.temp_output_path {
                            let _ = std::fs::remove_file(tp);
                        }
                        job.temp_cleaned = true;
                    }
                    job.handle = None;
                }
            } else if !job.temp_cleaned {
                if let Some(ref tp) = job.temp_output_path {
                    let _ = std::fs::remove_file(tp);
                }
                job.temp_cleaned = true;
            }
            if job.summary.status == ExportJobStatus::Queued || job.summary.status == ExportJobStatus::Running {
                job.summary.status = ExportJobStatus::Cancelled;
                job.summary.phase = "cancelled".into();
            }
            return true;
        }
        false
    }

    pub fn poll_and_advance(&mut self) {
        let mut any_running = false;
        for job in &mut self.jobs {
            // Sweep deferred temp cleanup on any cancelled/failed job whose background thread just exited
            if matches!(job.summary.status, ExportJobStatus::Cancelled | ExportJobStatus::Failed) {
                let handle_done = job.handle.as_ref().map(|h| h.status().done).unwrap_or(true);
                if !handle_done {
                    // Don't start another queued job concurrently while a cancelled worker is still finishing
                    any_running = true;
                } else {
                    if !job.temp_cleaned {
                        if let Some(ref tp) = job.temp_output_path {
                            let _ = std::fs::remove_file(tp);
                        }
                        job.temp_cleaned = true;
                    }
                    job.handle = None;
                }
            }

            if job.summary.status == ExportJobStatus::Running {
                if let Some(t0) = job.started_at {
                    job.summary.elapsed_sec = t0.elapsed().as_secs_f32();
                }
                if let Some(ref h) = job.handle {
                    let st = h.status();
                    job.summary.progress = if st.total_frames > 0 {
                        (st.current_frame as f32 / st.total_frames as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    if st.done {
                        if st.cancelled || job.cancel_flag.load(Ordering::Relaxed) {
                            if let Some(ref tp) = job.temp_output_path {
                                let _ = std::fs::remove_file(tp);
                            }
                            job.temp_cleaned = true;
                            job.summary.status = ExportJobStatus::Cancelled;
                            job.summary.phase = "cancelled".into();
                        } else if !st.error.is_empty() {
                            if let Some(ref tp) = job.temp_output_path {
                                let _ = std::fs::remove_file(tp);
                            }
                            job.temp_cleaned = true;
                            job.summary.status = ExportJobStatus::Failed;
                            job.summary.phase = "failed".into();
                            job.summary.error = Some(st.error);
                        } else {
                            let total_proj = job.nle_snapshot.total_frames().max(1);
                            let start_f = job.summary.start_frame.min(total_proj.saturating_sub(1));
                            let end_f = if job.summary.end_frame == 0 || job.summary.end_frame > total_proj {
                                total_proj
                            } else {
                                job.summary.end_frame.max(start_f + 1)
                            };
                            let proj_fps = job.nle_snapshot.fps.max(1.0);
                            let use_custom_fps = job.summary.fps >= 1.0 && (job.summary.fps - proj_fps).abs() > 0.01;
                            let out_fps = if use_custom_fps {
                                job.summary.fps.clamp(1.0, 120.0)
                            } else {
                                proj_fps
                            };
                            let proj_span = end_f.saturating_sub(start_f).max(1);
                            let expected_frames = if use_custom_fps {
                                ((proj_span as f64) * out_fps / proj_fps).round().max(1.0) as u32
                            } else {
                                proj_span
                            };
                            // Match video.rs:867 width/height rule (both >= 16 required for explicit override)
                            let (exp_w, exp_h) = if job.summary.width >= 16 && job.summary.height >= 16 {
                                ((job.summary.width / 2).max(1) * 2, (job.summary.height / 2).max(1) * 2)
                            } else {
                                (0, 0)
                            };

                            let expects_audio = job.keep_audio
                                && matches!(
                                    job.summary.profile,
                                    ExportProfileId::WebH264
                                        | ExportProfileId::High444H264
                                        | ExportProfileId::PixelPerfectMasterFfv1
                                        | ExportProfileId::Ffv1AlphaMkv
                                        | ExportProfileId::WebmVp9Alpha
                                        | ExportProfileId::Prores4444Alpha
                                )
                                && !job.nle_snapshot.effective_audio_tracks().is_empty()
                                && job.nle_snapshot.effective_audio_tracks().iter().any(|t| {
                                    t.clips.iter().any(|c| {
                                        !c.path.is_empty() && crate::audio::probe_audio_info(&c.path).has_audio
                                    })
                                });

                            // Verify temp file BEFORE replacing pre-existing user output_path!
                            let verify_target = job
                                .temp_output_path
                                .as_deref()
                                .unwrap_or(job.summary.output_path.as_str());
                            let ver = verify_export_against_spec(
                                verify_target,
                                job.summary.profile,
                                exp_w,
                                exp_h,
                                expected_frames,
                                expects_audio,
                            );
                            if !ver.verified {
                                if let Some(ref tp) = job.temp_output_path {
                                    let _ = std::fs::remove_file(tp);
                                }
                                job.temp_cleaned = true;
                                job.summary.status = ExportJobStatus::Failed;
                                job.summary.phase = "verification_failed".into();
                                job.summary.error = ver.notes.last().cloned();
                                job.summary.verification = Some(ver);
                                job.release_heavy_snapshots();
                                continue;
                            }

                            if let Some(ref tp) = job.temp_output_path {
                                if let Ok(f) = std::fs::File::open(tp) {
                                    let _ = f.sync_all();
                                }
                                #[cfg(windows)]
                                if Path::new(&job.summary.output_path).exists() {
                                    let _ = std::fs::remove_file(&job.summary.output_path);
                                }
                                if let Err(re) = std::fs::rename(tp, &job.summary.output_path) {
                                    let _ = std::fs::remove_file(tp);
                                    job.temp_cleaned = true;
                                    job.summary.status = ExportJobStatus::Failed;
                                    job.summary.phase = "failed".into();
                                    job.summary.error = Some(format!(
                                        "Failed finalizing export '{}': {re}",
                                        job.summary.output_path
                                    ));
                                    job.release_heavy_snapshots();
                                    continue;
                                }
                                if let Some(parent) = Path::new(&job.summary.output_path).parent() {
                                    let _ = std::fs::File::open(parent).and_then(|d| d.sync_all());
                                }
                            }
                            job.temp_cleaned = true;
                            job.summary.status = ExportJobStatus::Done;
                            job.summary.phase = "verified".into();
                            job.summary.progress = 1.0;
                            job.summary.verification = Some(ver);
                        }
                        job.release_heavy_snapshots();
                    } else {
                        job.summary.phase = if st.total_frames > 0 && st.current_frame >= st.total_frames {
                            "finalizing".into()
                        } else {
                            "rendering".into()
                        };
                        any_running = true;
                    }
                }
            }
        }

        if any_running {
            return;
        }

        // Start next queued job
        if let Some(job) = self.jobs.iter_mut().find(|j| j.summary.status == ExportJobStatus::Queued) {
            if job.summary.output_path.trim().is_empty() {
                job.summary.status = ExportJobStatus::Failed;
                job.summary.phase = "failed".into();
                job.summary.error = Some("Output path must not be empty".into());
                return;
            }
            if job.summary.profile != ExportProfileId::PngSequence {
                if let Some(parent) = Path::new(&job.summary.output_path)
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                {
                    if let Err(e) = std::fs::create_dir_all(parent) {
                        job.summary.status = ExportJobStatus::Failed;
                        job.summary.phase = "failed".into();
                        job.summary.error = Some(format!(
                            "Cannot create destination directory '{}': {e}",
                            parent.display()
                        ));
                        return;
                    }
                }
            }

            job.summary.status = ExportJobStatus::Running;
            job.summary.phase = "preparing".into();
            job.started_at = Some(Instant::now());

            let tmp_opt = build_job_temp_output_path(
                &job.summary.output_path,
                job.summary.job_id,
                job.summary.profile,
            );
            job.temp_output_path = tmp_opt.clone();
            job.temp_cleaned = tmp_opt.is_none();
            let encode_dest = tmp_opt
                .as_deref()
                .unwrap_or(job.summary.output_path.as_str())
                .to_string();

            if job.summary.profile == ExportProfileId::AudioWavOnly {
                let rate = job.nle_snapshot.project_rate();
                let total_proj = job.nle_snapshot.total_frames().max(1);
                let start_f = job.summary.start_frame.min(total_proj.saturating_sub(1));
                let end_f = if job.summary.end_frame == 0 || job.summary.end_frame > total_proj {
                    total_proj
                } else {
                    job.summary.end_frame.max(start_f + 1)
                };
                let s0 = RationalTime::from_frames(start_f as i64, rate)
                    .to_audio_sample(PROJECT_SAMPLE_RATE, RoundPolicy::Floor);
                let s1 = RationalTime::from_frames(end_f as i64, rate)
                    .to_audio_sample(PROJECT_SAMPLE_RATE, RoundPolicy::Ceil);
                let count = (s1 - s0).max(0) as usize;
                let eff_tracks = job.nle_snapshot.effective_audio_tracks();
                let mut cache = self.audio_cache.lock().unwrap_or_else(|p| p.into_inner());
                // Cap cached PCM buffers to 128 MB so long sessions don't leak RAM
                let total_pcm_bytes: usize = cache.values().map(|b| b.samples.len() * 4).sum();
                if total_pcm_bytes > 128 * 1024 * 1024 {
                    cache.clear();
                }
                let mut decode_err: Option<String> = None;
                for atr in &eff_tracks {
                    for ac in &atr.clips {
                        if !ac.path.is_empty() && !cache.contains_key(&ac.path) {
                            match decode_audio_pcm_48k(&ac.path) {
                                Ok(buf) => {
                                    cache.insert(ac.path.clone(), buf);
                                }
                                Err(e) => {
                                    decode_err = Some(format!("Audio decode failed for '{}': {e}", ac.path));
                                    break;
                                }
                            }
                        }
                    }
                    if decode_err.is_some() {
                        break;
                    }
                }
                if let Some(err_msg) = decode_err {
                    if let Some(ref tp) = job.temp_output_path {
                        let _ = std::fs::remove_file(tp);
                    }
                    job.temp_cleaned = true;
                    job.summary.status = ExportJobStatus::Failed;
                    job.summary.phase = "failed".into();
                    job.summary.error = Some(err_msg);
                    job.release_heavy_snapshots();
                    return;
                }
                let (pcm, _meter) = mix_audio_block(
                    &eff_tracks,
                    rate,
                    s0,
                    count,
                    PROJECT_SAMPLE_RATE,
                    &cache,
                );
                if job.cancel_flag.load(Ordering::Relaxed) {
                    if let Some(ref tp) = job.temp_output_path {
                        let _ = std::fs::remove_file(tp);
                    }
                    job.temp_cleaned = true;
                    job.summary.status = ExportJobStatus::Cancelled;
                    job.summary.phase = "cancelled".into();
                    job.release_heavy_snapshots();
                    return;
                }
                match write_wav_s16(&encode_dest, &pcm, PROJECT_SAMPLE_RATE as u32) {
                    Ok(()) => {
                        let ver = verify_export_against_spec(
                            &encode_dest,
                            ExportProfileId::AudioWavOnly,
                            0,
                            0,
                            0,
                            true,
                        );
                        if !ver.verified {
                            if let Some(ref tp) = job.temp_output_path {
                                let _ = std::fs::remove_file(tp);
                            }
                            job.temp_cleaned = true;
                            job.summary.status = ExportJobStatus::Failed;
                            job.summary.phase = "verification_failed".into();
                            job.summary.error = ver.notes.last().cloned();
                            job.summary.verification = Some(ver);
                            job.release_heavy_snapshots();
                            return;
                        }
                        if let Some(ref tp) = job.temp_output_path {
                            #[cfg(windows)]
                            if Path::new(&job.summary.output_path).exists() {
                                let _ = std::fs::remove_file(&job.summary.output_path);
                            }
                            if let Err(re) = std::fs::rename(tp, &job.summary.output_path) {
                                let _ = std::fs::remove_file(tp);
                                job.temp_cleaned = true;
                                job.summary.status = ExportJobStatus::Failed;
                                job.summary.phase = "failed".into();
                                job.summary.error = Some(format!("WAV atomic rename failed: {re}"));
                                job.release_heavy_snapshots();
                                return;
                            }
                        }
                        job.temp_cleaned = true;
                        job.summary.status = ExportJobStatus::Done;
                        job.summary.phase = "verified".into();
                        job.summary.progress = 1.0;
                        job.summary.verification = Some(ver);
                    }
                    Err(e) => {
                        if let Some(ref tp) = job.temp_output_path {
                            let _ = std::fs::remove_file(tp);
                        }
                        job.temp_cleaned = true;
                        job.summary.status = ExportJobStatus::Failed;
                        job.summary.phase = "failed".into();
                        job.summary.error = Some(e);
                    }
                }
                job.release_heavy_snapshots();
                return;
            }

            let fmt = match job.summary.profile {
                ExportProfileId::PngSequence => "png_seq",
                ExportProfileId::GifLoop => "gif",
                ExportProfileId::WebpLoop => "webp",
                ExportProfileId::WebmVp9Alpha => "webm_vp9_alpha",
                ExportProfileId::Prores4444Alpha => "mov_prores_4444",
                ExportProfileId::Ffv1AlphaMkv => "mkv_ffv1_alpha",
                ExportProfileId::High444H264 => "mp4_x264_444",
                ExportProfileId::PixelPerfectMasterFfv1 => "mkv_ffv1",
                _ => {
                    if job.hardware_encoder == "cpu" {
                        "mp4_x264"
                    } else {
                        "mp4_nvenc"
                    }
                }
            };
            let transparent_bg = job.summary.profile.is_alpha_dedicated()
                || (job.summary.transparent_background && job.summary.profile.supports_alpha());
            let opts = VideoExportOptions {
                output_path: encode_dest,
                format: fmt.to_string(),
                crf: job.crf,
                start_frame: job.summary.start_frame,
                end_frame: job.summary.end_frame,
                keep_audio: job.keep_audio,
                scale_width: 0,
                export_width: job.summary.width,
                export_height: job.summary.height,
                export_fps: job.summary.fps,
                fit_mode: job.summary.fit_mode.clone(),
                sampling: job.summary.sampling.clone(),
                transparent_background: transparent_bg,
            };
            let handle = spawn_nle_video_render(
                job.nle_snapshot.clone(),
                job.cfg_snapshot.clone(),
                opts,
                job.pattern_snapshot.clone(),
            );
            job.handle = Some(handle);
        }
    }

    pub fn set_job_source_mode(&mut self, job_id: u64, mode: &str) {
        if let Some(j) = self.jobs.iter_mut().find(|j| j.summary.job_id == job_id) {
            j.summary.source_mode = match mode {
                "loop" => "loop".into(),
                "precomp" => "precomp".into(),
                _ => "sequence".into(),
            };
        }
    }

    pub fn set_job_transparent_background(&mut self, job_id: u64, enabled: bool) {
        if let Some(j) = self.jobs.iter_mut().find(|j| j.summary.job_id == job_id) {
            j.summary.transparent_background = enabled || j.summary.profile.is_alpha_dedicated();
        }
    }

    pub fn set_job_precomp_clip_id(&mut self, job_id: u64, clip_id: Option<u64>) {
        if let Some(j) = self.jobs.iter_mut().find(|j| j.summary.job_id == job_id) {
            j.summary.precomp_clip_id = clip_id;
        }
    }

    pub fn summaries(&self) -> Vec<ExportJobSummary> {
        self.jobs.iter().map(|j| j.summary.clone()).collect()
    }

    pub fn clear_finished(&mut self) {
        // Keep cancelled/failed jobs whose temp file hasn't been swept yet so `.part-job*` files don't leak
        self.jobs.retain(|j| {
            matches!(j.summary.status, ExportJobStatus::Queued | ExportJobStatus::Running)
                || !j.temp_cleaned
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compositor::GeneratorKind;
    use crate::nle::{ClipKind, VideoClip};
    use crate::video::render_nle_video_sync;
    use std::sync::atomic::AtomicU32;

    #[test]
    fn ffv1_exact_decoded_frame_count_and_audio_only_video_rejection() {
        let dir = std::env::temp_dir().join(format!("undithered_expq_ffv1_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let mut proj = NleProject::default();
        proj.width = 64;
        proj.height = 48;
        proj.fps = 24.0;
        proj.fps_rational = "24/1".into();
        proj.tracks[0].clips.push(VideoClip {
            id: 10,
            clip_kind: ClipKind::Generator,
            generator_kind: GeneratorKind::ColorBars,
            is_image: true,
            timeline_start: 0,
            in_frame: 0,
            out_frame: 9,
            ..VideoClip::default()
        });

        let mkv_path = dir.join("ffv1_9frames.mkv");
        let opts = VideoExportOptions {
            output_path: mkv_path.display().to_string(),
            format: "mkv_ffv1".into(),
            crf: 0,
            start_frame: 0,
            end_frame: 9,
            keep_audio: false,
            export_width: 64,
            export_height: 48,
            export_fps: 24.0,
            ..VideoExportOptions::default()
        };
        render_nle_video_sync(
            &proj,
            &RenderConfig::default(),
            &opts,
            None,
            &AtomicBool::new(false),
            &AtomicU32::new(0),
            &AtomicU32::new(0),
        )
        .expect("FFV1 render");

        let ver = verify_export_against_spec(
            mkv_path.to_str().unwrap(),
            ExportProfileId::PixelPerfectMasterFfv1,
            64,
            48,
            9,
            false,
        );
        assert!(ver.verified, "FFV1 spec verification failed: {:?}", ver.notes);
        assert_eq!(ver.status, "verified");
        assert_eq!(ver.frame_count, 9, "ENG-05: FFV1 MKV must decode exact nb_read_frames == 9!");

        // Mismatched expected_frames MUST fail verification
        let ver_mismatch = verify_export_against_spec(
            mkv_path.to_str().unwrap(),
            ExportProfileId::PixelPerfectMasterFfv1,
            64,
            48,
            10,
            false,
        );
        assert!(!ver_mismatch.verified);
        assert_eq!(ver_mismatch.status, "failed");

        // Audio-only file disguised as `.mkv` MUST NEVER pass video verification!
        let fake_mkv = dir.join("audio_only.mkv");
        let tone = AudioBuffer::test_sine(440.0, 0.25, 48_000, 0.5);
        write_wav_s16(fake_mkv.to_str().unwrap(), &tone.samples, 48_000).unwrap();
        let ver_fake = verify_export_against_spec(
            fake_mkv.to_str().unwrap(),
            ExportProfileId::PixelPerfectMasterFfv1,
            64,
            48,
            9,
            true,
        );
        assert!(!ver_fake.verified, "Audio-only stream must never verify as a video profile!");
        assert_eq!(ver_fake.status, "failed");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_cancel_and_failure_preserve_preexisting_user_output_file() {
        let dir = std::env::temp_dir().join(format!("undithered_expq_atomic_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let target_mkv = dir.join("precious_master.mkv");
        let precious_bytes = b"PRECIOUS_EXISTING_USER_MASTER_BYTES_DO_NOT_TOUCH".to_vec();
        std::fs::write(&target_mkv, &precious_bytes).unwrap();

        // Build a slow/long 240-frame project so we can cancel mid-flight
        let mut proj = NleProject::default();
        proj.width = 128;
        proj.height = 96;
        proj.tracks[0].clips.push(VideoClip {
            id: 10,
            clip_kind: ClipKind::Generator,
            generator_kind: GeneratorKind::Noise,
            is_image: true,
            timeline_start: 0,
            in_frame: 0,
            out_frame: 240,
            ..VideoClip::default()
        });

        let mut queue = ExportQueue::default();
        let jid = queue.enqueue(
            "Cancel Test".into(),
            target_mkv.display().to_string(),
            ExportProfileId::PixelPerfectMasterFfv1,
            &proj,
            &RenderConfig::default(),
            None,
            128,
            96,
            30.0,
            0,
            240,
            false,
            18,
            1,
        );
        assert!(queue.cancel_job(jid));
        queue.poll_and_advance();

        // Pre-existing user file at `target_mkv` MUST remain 100% intact and `.part-job*` cleaned up!
        assert_eq!(std::fs::read(&target_mkv).unwrap(), precious_bytes);
        let part_leftovers = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".part-job"))
            .count();
        assert_eq!(part_leftovers, 0, "ENG-T27: cancelled job must remove its .part-job temp file");

        // Also test encoder failure (when target path is a directory, rename or open fails cleanly without touching unrelated files)
        let bad_parent = target_mkv.join("impossible_child.mp4");
        let jid_fail = queue.enqueue(
            "Invalid Dest".into(),
            bad_parent.display().to_string(),
            ExportProfileId::WebH264,
            &proj,
            &RenderConfig::default(),
            None,
            64,
            48,
            30.0,
            0,
            5,
            false,
            18,
            1,
        );
        queue.poll_and_advance();
        let fail_sum = queue.summaries().into_iter().find(|s| s.job_id == jid_fail).unwrap();
        assert_eq!(fail_sum.status, ExportJobStatus::Failed);
        assert_eq!(std::fs::read(&target_mkv).unwrap(), precious_bytes);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transparent_image_auto_enables_alpha_stage_and_exports_true_alpha() {
        let dir = std::env::temp_dir().join(format!("undithered_alpha_exp_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Create a 64x64 RGBA PNG: transparent corners [0,0,0,0], opaque crimson square in center [220,40,60,255]
        let src_png = dir.join("subject_no_bg.png");
        let mut im = image::RgbaImage::from_pixel(64, 64, image::Rgba([0, 0, 0, 0]));
        for y in 16..48 {
            for x in 16..48 {
                im.put_pixel(x, y, image::Rgba([220, 40, 60, 255]));
            }
        }
        im.save(&src_png).unwrap();

        // Adding a transparent PNG to an empty timeline must auto-enable `transparent_stage`!
        let mut proj = NleProject::default();
        let mut vc = HashMap::new();
        let mut ic = HashMap::new();
        proj.add_clip_from_path(0, src_png.to_str().unwrap(), 0, &mut vc, &mut ic).unwrap();
        assert!(proj.transparent_stage, "Transparent PNG must auto-enable transparent_stage");

        // 1. PNG Sequence RGBA must preserve exact alpha=0 corners & alpha=255 center
        let png_dir = dir.join("seq_rgba");
        let opts_png = VideoExportOptions {
            output_path: png_dir.display().to_string(),
            format: "png_seq".into(),
            start_frame: 0,
            end_frame: 3,
            keep_audio: false,
            export_width: 64,
            export_height: 64,
            export_fps: 30.0,
            transparent_background: true,
            ..VideoExportOptions::default()
        };
        crate::video::render_nle_video_sync(
            &proj, &RenderConfig::default(), &opts_png, None,
            &AtomicBool::new(false), &std::sync::atomic::AtomicU32::new(0), &std::sync::atomic::AtomicU32::new(0),
        ).unwrap();
        let decoded = image::open(png_dir.join("frame_000000.png")).unwrap().to_rgba8();
        assert_eq!(decoded.get_pixel(2, 2).0[3], 0, "Exported PNG corner must be transparent (alpha=0)");
        assert_eq!(decoded.get_pixel(32, 32).0[3], 255, "Exported PNG subject center must be opaque");

        // 2. WebM VP9 + Alpha (`yuva420p`)
        let webm_path = dir.join("alpha_vp9.webm");
        let opts_webm = VideoExportOptions {
            output_path: webm_path.display().to_string(),
            format: "webm_vp9_alpha".into(),
            crf: 28,
            start_frame: 0,
            end_frame: 3,
            keep_audio: false,
            export_width: 64,
            export_height: 64,
            export_fps: 30.0,
            transparent_background: true,
            ..VideoExportOptions::default()
        };
        crate::video::render_nle_video_sync(
            &proj, &RenderConfig::default(), &opts_webm, None,
            &AtomicBool::new(false), &std::sync::atomic::AtomicU32::new(0), &std::sync::atomic::AtomicU32::new(0),
        ).unwrap();
        let ver_webm = verify_export_against_spec(webm_path.to_str().unwrap(), ExportProfileId::WebmVp9Alpha, 64, 64, 3, false);
        assert!(ver_webm.verified, "WebM VP9 Alpha verification failed: {:?}", ver_webm);
        assert_eq!(ver_webm.pix_fmt, "yuva420p");

        // 3. ProRes 4444 + Alpha (`yuva444p10le`)
        let mov_path = dir.join("alpha_prores4444.mov");
        let opts_mov = VideoExportOptions {
            output_path: mov_path.display().to_string(),
            format: "mov_prores_4444".into(),
            start_frame: 0,
            end_frame: 3,
            keep_audio: false,
            export_width: 64,
            export_height: 64,
            export_fps: 30.0,
            transparent_background: true,
            ..VideoExportOptions::default()
        };
        crate::video::render_nle_video_sync(
            &proj, &RenderConfig::default(), &opts_mov, None,
            &AtomicBool::new(false), &std::sync::atomic::AtomicU32::new(0), &std::sync::atomic::AtomicU32::new(0),
        ).unwrap();
        let ver_mov = verify_export_against_spec(mov_path.to_str().unwrap(), ExportProfileId::Prores4444Alpha, 64, 64, 3, false);
        assert!(ver_mov.verified, "ProRes 4444 Alpha verification failed: {:?}", ver_mov);
        assert!(ver_mov.pix_fmt.starts_with("yuva444p"), "Expected yuva444p* ProRes 4444 alpha, got {}", ver_mov.pix_fmt);

        // 4. FFV1 Lossless + Alpha (`bgra`)
        let mkv_path = dir.join("alpha_ffv1.mkv");
        let opts_mkv = VideoExportOptions {
            output_path: mkv_path.display().to_string(),
            format: "mkv_ffv1_alpha".into(),
            start_frame: 0,
            end_frame: 3,
            keep_audio: false,
            export_width: 64,
            export_height: 64,
            export_fps: 30.0,
            transparent_background: true,
            ..VideoExportOptions::default()
        };
        crate::video::render_nle_video_sync(
            &proj, &RenderConfig::default(), &opts_mkv, None,
            &AtomicBool::new(false), &std::sync::atomic::AtomicU32::new(0), &std::sync::atomic::AtomicU32::new(0),
        ).unwrap();
        let ver_mkv = verify_export_against_spec(mkv_path.to_str().unwrap(), ExportProfileId::Ffv1AlphaMkv, 64, 64, 3, false);
        assert!(ver_mkv.verified, "FFV1 Alpha verification failed: {:?}", ver_mkv);
        assert_eq!(ver_mkv.pix_fmt, "bgra");

        // 5. Animated WebP with Alpha (VP8X alpha flag)
        let webp_path = dir.join("alpha_loop.webp");
        let opts_webp = VideoExportOptions {
            output_path: webp_path.display().to_string(),
            format: "webp".into(),
            start_frame: 0,
            end_frame: 3,
            keep_audio: false,
            export_width: 64,
            export_height: 64,
            export_fps: 30.0,
            transparent_background: true,
            ..VideoExportOptions::default()
        };
        crate::video::render_nle_video_sync(
            &proj, &RenderConfig::default(), &opts_webp, None,
            &AtomicBool::new(false), &std::sync::atomic::AtomicU32::new(0), &std::sync::atomic::AtomicU32::new(0),
        ).unwrap();
        let ver_webp = verify_export_against_spec(webp_path.to_str().unwrap(), ExportProfileId::WebpLoop, 64, 64, 3, false);
        assert!(ver_webp.verified, "WebP Alpha verification failed: {:?}", ver_webp);
        assert_eq!(ver_webp.pix_fmt, "yuva420p");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
