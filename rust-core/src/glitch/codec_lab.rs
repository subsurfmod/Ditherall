// SPDX-License-Identifier: GPL-3.0-or-later
//! Optional Codec Lab Offline Experiments (`G-030`, §13.4, `GLT-084`).
//!
//! Operates strictly on bounded temporary copies under `std::env::temp_dir()`:
//! - NEVER modifies or overwrites the original source media (`src_path != out_path` enforced
//!   on both raw and canonical paths).
//! - Restricts codecs to the audited allowlist (`mpeg4`, `mjpeg`, `mpeg2video`).
//! - Caps duration (`<= 30.0 s`) and file size (`<= 128 MiB`).
//! - Verifies every decoded result via `ffprobe` and returns `Err(...)` whenever decode fails
//!   or produces zero decodable frames (NEVER false success! `GLT-084`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::{hash32, mix_hash, unit_f32, GlitchFrame, GlitchModuleInstance};

const MAX_CODEC_LAB_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB safety cap
const MAX_CODEC_LAB_SECONDS: f32 = 30.0;

static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

/// Result report returned by an offline Codec Lab experiment (`G-030`, `GLT-084`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CodecExperimentReport {
    pub ok: bool,
    pub output_path: String,
    pub codec: String,
    pub bytes_corrupted: usize,
    pub frames_decoded: u32,
    pub warnings: Vec<String>,
}

/// RAII cleanup guard ensuring temporary Codec Lab directories are always removed on exit.
struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create() -> Result<Self, String> {
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "undithered_codec_lab_{}_{}_{}",
            std::process::id(),
            seq,
            nanos
        ));
        fs::create_dir_all(&dir)
            .map_err(|e| format!("Failed to create Codec Lab temp directory '{}': {e}", dir.display()))?;
        Ok(Self { path: dir })
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Resolve canonical identity even when `out_path` does not exist yet so source immutability
/// cannot be bypassed via relative paths or symlinks (`GLT-084`).
fn paths_refer_to_same_file(src: &Path, dst: &Path) -> bool {
    if src == dst {
        return true;
    }
    let Ok(canon_src) = fs::canonicalize(src) else {
        return false;
    };
    if let Ok(canon_dst) = fs::canonicalize(dst) {
        return canon_src == canon_dst;
    }
    if let Some(fname) = dst.file_name() {
        let parent_canon = match dst.parent() {
            Some(p) if !p.as_os_str().is_empty() => fs::canonicalize(p).ok(),
            _ => std::env::current_dir().ok().and_then(|d| fs::canonicalize(d).ok()),
        };
        if let Some(pc) = parent_canon {
            return canon_src == pc.join(fname);
        }
    }
    false
}

/// Deterministically corrupt interior bitstream payload bytes while preserving container headers.
fn corrupt_payload_bytes(bytes: &mut [u8], codec: &str, mode: &str, rate: f32) -> usize {
    let len = bytes.len();
    if len < 256 || rate <= 1e-6 {
        return 0;
    }

    // Preserve container header & trailing index so demuxer can still parse the bitstream
    let header_skip = (len / 8).clamp(512.min(len / 4), 32768.min(len / 2));
    let tail_keep = (len / 16).min(16384).min(len.saturating_sub(header_skip + 64));
    let end = len.saturating_sub(tail_keep);
    if header_skip >= end {
        return 0;
    }

    let seed = mix_hash(&[
        len as u32,
        codec.bytes().fold(0x434F_4445u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32)),
        mode.bytes().fold(0x4D4F_4445u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32)),
    ]);

    let mut corrupted = 0usize;

    match mode {
        "drop_p_frames" => {
            // Locate interior coded frame payloads (MPEG-4 P-VOP `00 00 01 B6`, MPEG-2 picture
            // `00 00 01 00`, or AVI `00dc` chunks) and corrupt interior slices after keyframe.
            let mut i = header_skip;
            let mut hit_idx = 0u32;
            while i + 16 < end {
                let is_mpeg4_pvop = bytes[i] == 0x00
                    && bytes[i + 1] == 0x00
                    && bytes[i + 2] == 0x01
                    && bytes[i + 3] == 0xB6
                    && ((bytes[i + 4] >> 6) == 1);
                let is_mpeg2_pic = bytes[i] == 0x00
                    && bytes[i + 1] == 0x00
                    && bytes[i + 2] == 0x01
                    && bytes[i + 3] == 0x00;
                let is_avi_chunk = &bytes[i..i + 4] == b"00dc";

                if is_mpeg4_pvop || is_mpeg2_pic || is_avi_chunk {
                    hit_idx = hit_idx.wrapping_add(1);
                    if hit_idx > 1
                        && unit_f32(mix_hash(&[seed, hit_idx, 0x4450_4652])) < rate
                    {
                        let pay_start = (i + 12).min(end);
                        let pay_end = (pay_start + 64).min(end);
                        for slot in &mut bytes[pay_start..pay_end] {
                            *slot = 0;
                            corrupted += 1;
                        }
                        i = pay_end;
                        continue;
                    }
                }
                i += 1;
            }
            // Fallback when container/short clip has no matching start codes in interior window
            if corrupted == 0 {
                let stride = 512usize;
                let mut pos = header_skip;
                let mut blk = 0u32;
                while pos + 24 < end {
                    if unit_f32(mix_hash(&[seed, blk, 0x4450_4642])) < (rate * 0.35).min(0.85) {
                        for slot in &mut bytes[pos..pos + 16] {
                            *slot = 0;
                            corrupted += 1;
                        }
                    }
                    pos += stride;
                    blk = blk.wrapping_add(1);
                }
            }
        }
        "packet_zero" => {
            let pkt = 188usize;
            let mut pos = header_skip;
            let mut idx = 0u32;
            while pos + 32 < end {
                if unit_f32(mix_hash(&[seed, idx, 0x504B_5A52])) < (rate * 0.25).min(0.85) {
                    let span = (16 + (hash32(mix_hash(&[seed, idx, 7])) as usize % 33))
                        .min(end - pos);
                    for slot in &mut bytes[pos..pos + span] {
                        *slot = 0;
                        corrupted += 1;
                    }
                }
                pos += pkt;
                idx = idx.wrapping_add(1);
            }
        }
        // "bit_flip_payload"
        _ => {
            let stride = 64usize;
            let mut pos = header_skip;
            let mut idx = 0u32;
            while pos + 4 < end {
                // Skip start-code prefixes `00 00 01` so decoder stays synchronized
                let near_start_code = bytes[pos] == 0x00 && bytes[pos + 1] == 0x00 && bytes[pos + 2] == 0x01;
                if !near_start_code
                    && unit_f32(mix_hash(&[seed, idx, 0x4246_4C50])) < (rate * 0.25).min(0.85)
                {
                    let mask = ((hash32(mix_hash(&[seed, idx, 19])) & 0xFF) as u8).max(1);
                    bytes[pos] ^= mask;
                    corrupted += 1;
                }
                pos += stride;
                idx = idx.wrapping_add(1);
            }
        }
    }

    corrupted
}

fn probe_decoded_frame_count(path: &Path) -> Result<u32, String> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-count_frames",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=nb_read_frames,nb_frames",
            "-of",
            "default=noprint_wrappers=1:nokey=0",
        ])
        .arg(path)
        .output()
        .map_err(|e| format!("Failed to invoke ffprobe to verify Codec Lab output: {e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("ffprobe verification failed: {stderr}"));
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut nb_read: Option<u32> = None;
    let mut nb_frames: Option<u32> = None;
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(v) = trimmed.strip_prefix("nb_read_frames=") {
            if let Ok(n) = v.trim().parse::<u32>() {
                nb_read = Some(n);
            }
        } else if let Some(v) = trimmed.strip_prefix("nb_frames=") {
            if let Ok(n) = v.trim().parse::<u32>() {
                nb_frames = Some(n);
            }
        }
    }

    let count = nb_read.or(nb_frames).unwrap_or(0);
    if count == 0 {
        return Err("ffprobe verified 0 decodable video frames in Codec Lab output".into());
    }
    Ok(count)
}

/// Run an explicit, bounded offline Codec Lab experiment on a temporary copy (`G-030`, `GLT-084`).
pub fn run_offline_codec_experiment(
    src_path: &Path,
    out_path: &Path,
    codec: &str,
    corrupt_mode: &str,
    corrupt_rate: f32,
    max_seconds: f32,
) -> Result<CodecExperimentReport, String> {
    // 1. Validate allowlists & numeric parameters strictly before spawning any subprocess
    if !matches!(codec, "mpeg4" | "mjpeg" | "mpeg2video") {
        return Err(format!(
            "Unsupported Codec Lab codec '{codec}'; allowed codecs: mpeg4, mjpeg, mpeg2video"
        ));
    }
    if !matches!(
        corrupt_mode,
        "drop_p_frames" | "bit_flip_payload" | "packet_zero"
    ) {
        return Err(format!(
            "Unsupported Codec Lab corrupt_mode '{corrupt_mode}'; allowed modes: drop_p_frames, bit_flip_payload, packet_zero"
        ));
    }
    if !corrupt_rate.is_finite() || !(0.0..=1.0).contains(&corrupt_rate) {
        return Err(format!(
            "Invalid corrupt_rate {corrupt_rate}; must be finite within [0.0, 1.0]"
        ));
    }
    if !max_seconds.is_finite() || max_seconds <= 0.0 {
        return Err(format!(
            "Invalid max_seconds {max_seconds}; must be finite and > 0.0"
        ));
    }

    let mut warnings = Vec::new();
    let capped_seconds = if max_seconds > MAX_CODEC_LAB_SECONDS {
        warnings.push(format!(
            "max_seconds ({max_seconds:.2}s) capped to safety limit {MAX_CODEC_LAB_SECONDS:.1}s"
        ));
        MAX_CODEC_LAB_SECONDS
    } else {
        max_seconds
    };

    // 2. Validate source existence, file-size cap (<= 128 MiB), and STRICT immutability guard
    if !src_path.exists() || !src_path.is_file() {
        return Err(format!(
            "Codec Lab source file does not exist or is not a regular file: '{}'",
            src_path.display()
        ));
    }
    if paths_refer_to_same_file(src_path, out_path) {
        return Err(format!(
            "Refusing to overwrite original source media: output '{}' matches source '{}'",
            out_path.display(),
            src_path.display()
        ));
    }
    let meta = fs::metadata(src_path)
        .map_err(|e| format!("Failed to read source metadata '{}': {e}", src_path.display()))?;
    if meta.len() == 0 {
        return Err(format!("Source file '{}' is empty", src_path.display()));
    }
    if meta.len() > MAX_CODEC_LAB_BYTES {
        return Err(format!(
            "Source file size ({} bytes) exceeds 128 MiB Codec Lab safety limit",
            meta.len()
        ));
    }

    // 3. Work strictly inside an isolated RAII-cleaned temp directory under std::env::temp_dir()
    let temp = TempDirGuard::create()?;
    let (enc_ext, extra_enc_args): (&str, &[&str]) = match codec {
        "mjpeg" => ("avi", &["-q:v", "5"]),
        "mpeg2video" => ("mpg", &["-q:v", "4", "-g", "15", "-bf", "0"]),
        _ => ("avi", &["-q:v", "4", "-g", "30", "-bf", "0"]), // mpeg4
    };
    let temp_encoded = temp.path.join(format!("encoded.{enc_ext}"));
    let temp_corrupt = temp.path.join(format!("corrupted.{enc_ext}"));

    let out_ext = out_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .filter(|e| matches!(e.as_str(), "mp4" | "mov" | "mkv" | "avi"))
        .unwrap_or_else(|| "mp4".into());
    let temp_decoded = temp.path.join(format!("decoded.{out_ext}"));

    // 4. Encode bounded temporary working copy from immutable source
    let dur_str = format!("{capped_seconds:.3}");
    let enc_out = Command::new("ffmpeg")
        .args(["-y", "-v", "error", "-i"])
        .arg(src_path)
        .args(["-t", &dur_str, "-an", "-c:v", codec])
        .args(extra_enc_args)
        .arg(&temp_encoded)
        .output()
        .map_err(|e| format!("Failed to invoke ffmpeg for Codec Lab encode: {e}"))?;

    if !enc_out.status.success() {
        let stderr = String::from_utf8_lossy(&enc_out.stderr).trim().to_string();
        return Err(format!(
            "Codec Lab encode failed for codec '{codec}': {stderr}"
        ));
    }

    let enc_meta = fs::metadata(&temp_encoded)
        .map_err(|e| format!("Codec Lab encoded temp file missing: {e}"))?;
    if enc_meta.len() == 0 || enc_meta.len() > MAX_CODEC_LAB_BYTES {
        return Err(format!(
            "Codec Lab encoded temp copy size ({} bytes) out of bounds",
            enc_meta.len()
        ));
    }

    // 5. Deterministically corrupt interior payload bytes on temp copy
    let mut payload = fs::read(&temp_encoded)
        .map_err(|e| format!("Failed to read temp encoded bitstream: {e}"))?;
    let bytes_corrupted = corrupt_payload_bytes(&mut payload, codec, corrupt_mode, corrupt_rate);
    fs::write(&temp_corrupt, &payload)
        .map_err(|e| format!("Failed to write temp corrupted bitstream: {e}"))?;

    // 6. Decode/remux corrupted temp file via ffmpeg (strictly require valid decoded video output!)
    let mut dec_cmd = Command::new("ffmpeg");
    dec_cmd
        .args(["-y", "-v", "error", "-err_detect", "ignore_err", "-i"])
        .arg(&temp_corrupt)
        .args(["-an", "-c:v", "libx264", "-pix_fmt", "yuv420p"]);
    if out_ext == "mp4" || out_ext == "mov" {
        dec_cmd.args(["-movflags", "+faststart"]);
    }
    dec_cmd.arg(&temp_decoded);

    let mut dec_out = dec_cmd
        .output()
        .map_err(|e| format!("Failed to invoke ffmpeg for Codec Lab decode: {e}"))?;

    // Fallback to mpeg4 re-encode only if libx264 encoder is absent on host
    if !dec_out.status.success() {
        let stderr1 = String::from_utf8_lossy(&dec_out.stderr).to_string();
        if stderr1.contains("Unknown encoder") || stderr1.contains("libx264") {
            warnings.push("libx264 unavailable; falling back to mpeg4 output encode".into());
            dec_out = Command::new("ffmpeg")
                .args(["-y", "-v", "error", "-err_detect", "ignore_err", "-i"])
                .arg(&temp_corrupt)
                .args(["-an", "-c:v", "mpeg4", "-q:v", "4", "-pix_fmt", "yuv420p"])
                .arg(&temp_decoded)
                .output()
                .map_err(|e| format!("Failed to invoke ffmpeg fallback decode: {e}"))?;
        }
    }

    if !dec_out.status.success() {
        let stderr = String::from_utf8_lossy(&dec_out.stderr).trim().to_string();
        return Err(format!(
            "Corrupted bitstream failed to decode cleanly: {stderr}"
        ));
    }

    let dec_meta = fs::metadata(&temp_decoded)
        .map_err(|_| "Codec Lab decode produced no output file".to_string())?;
    if dec_meta.len() == 0 {
        return Err("Codec Lab decode produced an empty output file".into());
    }

    // 7. Verify decoded output via ffprobe before publishing to `out_path` (`GLT-084`)
    let frames_decoded = probe_decoded_frame_count(&temp_decoded)?;

    // Publish verified output file (original source remains 100% untouched!)
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "Failed to create output directory '{}': {e}",
                    parent.display()
                )
            })?;
        }
    }
    fs::copy(&temp_decoded, out_path).map_err(|e| {
        format!(
            "Failed to write verified Codec Lab output to '{}': {e}",
            out_path.display()
        )
    })?;

    Ok(CodecExperimentReport {
        ok: true,
        output_path: out_path.to_string_lossy().into_owned(),
        codec: codec.to_string(),
        bytes_corrupted,
        frames_decoded,
        warnings,
    })
}

/// Safe non-destructive live preview hook for `GlitchModuleKind::CodecExperiment` (`G-030`).
///
/// Never mutates original media on disk or runs external `ffmpeg` processes during live frame
/// evaluation; instead leaves `frame` cleanly intact and emits a diagnostic note.
pub fn apply_codec_experiment_module(
    _frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    warnings: &mut Vec<String>,
) {
    let codec = module.str_param("codec", "mpeg4");
    let mode = module.str_param("corrupt_mode", "drop_p_frames");
    warnings.push(format!(
        "Codec Lab module '{}' (codec='{codec}', mode='{mode}') is an explicit offline temp-copy experiment and never modifies original media on disk during live preview.",
        module.id
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glitch::settings::GlitchModuleKind;

    #[test]
    fn glt_084_validation_immutability_and_corrupt_input_safety() {
        let temp = TempDirGuard::create().unwrap();
        let src = temp.path.join("dummy_src.bin");
        let out = temp.path.join("out.mp4");
        let orig_bytes = b"not a valid video file payload 1234567890".to_vec();
        fs::write(&src, &orig_bytes).unwrap();

        // 1. Unsupported codec rejected
        assert!(run_offline_codec_experiment(&src, &out, "h265_fake", "drop_p_frames", 0.2, 2.0).is_err());

        // 2. Unsupported corrupt_mode rejected
        assert!(run_offline_codec_experiment(&src, &out, "mpeg4", "evil_mode", 0.2, 2.0).is_err());

        // 3. Strict immutability: refusing to overwrite source path
        assert!(run_offline_codec_experiment(&src, &src, "mpeg4", "drop_p_frames", 0.2, 2.0).is_err());

        // 4. Corrupt / non-video input MUST fail safely (NEVER false success!)
        let res = run_offline_codec_experiment(&src, &out, "mpeg4", "bit_flip_payload", 0.2, 2.0);
        assert!(res.is_err(), "Malformed input must never produce false success");
        assert!(!out.exists(), "Failed experiment must not leave bogus output file");

        // 5. Original source file remains 100% byte-for-byte unchanged
        assert_eq!(fs::read(&src).unwrap(), orig_bytes);

        // 6. Live preview module hook is non-destructive and logs clear note
        let mut frame = GlitchFrame::with_rgba(4, 4, vec![[0.2, 0.4, 0.6, 1.0]; 16]);
        let before = frame.rgba.clone();
        let m = GlitchModuleInstance::new("clab", GlitchModuleKind::CodecExperiment);
        let mut warnings = Vec::new();
        apply_codec_experiment_module(&mut frame, &m, &mut warnings);
        assert_eq!(frame.rgba, before);
        assert!(!warnings.is_empty());
    }

    #[test]
    fn glt_084_offline_ffmpeg_roundtrip_preserves_original_when_available() {
        let temp = TempDirGuard::create().unwrap();
        let src_vid = temp.path.join("synthetic_src.mp4");
        let gen = Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=1:size=96x64:rate=12",
                "-c:v",
                "mpeg4",
                "-q:v",
                "4",
            ])
            .arg(&src_vid)
            .output();
        let Ok(gen_out) = gen else {
            return; // ffmpeg unavailable in environment
        };
        if !gen_out.status.success() || !src_vid.exists() {
            return;
        }
        let orig_bytes = fs::read(&src_vid).unwrap();
        let out_vid = temp.path.join("corrupted_out.mp4");
        let rep = run_offline_codec_experiment(
            &src_vid,
            &out_vid,
            "mpeg4",
            "bit_flip_payload",
            0.08,
            1.0,
        )
        .expect("Valid synthetic clip should complete offline Codec Lab experiment");
        assert!(rep.ok);
        assert!(rep.frames_decoded > 0);
        assert!(out_vid.exists());
        assert_eq!(
            fs::read(&src_vid).unwrap(),
            orig_bytes,
            "Original source video MUST remain 100% byte-for-byte immutable"
        );
    }
}
