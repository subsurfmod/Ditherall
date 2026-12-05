use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::io::Write;
use std::path::Path;
use std::process::Stdio;

use serde::{Deserialize, Serialize};

use crate::timecode::{clip_timeline_duration_rational, Rate, RationalTime, RoundPolicy};

pub const PROJECT_SAMPLE_RATE: i64 = 48_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioClip {
    pub id: u64,
    pub name: String,
    pub path: String,
    /// Placement start on the project timeline (in project frames).
    pub timeline_start: u32,
    /// Source in/out boundaries in `source_fps` frames (mirrors VideoClip for synced A/V editing!).
    pub in_frame: u32,
    pub out_frame: u32,
    pub source_fps: f64,
    pub source_frames: u32,
    pub speed: f32,
    pub reverse: bool,
    pub gain_db: f32,
    pub fade_in_frames: u32,
    pub fade_out_frames: u32,
    /// Optional shared sync group ID linking this audio clip to a video clip.
    pub sync_group: Option<u64>,
    pub offline: bool,
}

impl Default for AudioClip {
    fn default() -> Self {
        Self {
            id: 1,
            name: "Audio".to_string(),
            path: String::new(),
            timeline_start: 0,
            in_frame: 0,
            out_frame: 150,
            source_fps: 30.0,
            source_frames: 150,
            speed: 1.0,
            reverse: false,
            gain_db: 0.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            sync_group: None,
            offline: false,
        }
    }
}

impl AudioClip {
    pub fn timeline_duration(&self, project_rate: Rate) -> u32 {
        clip_timeline_duration_rational(
            self.in_frame,
            self.out_frame,
            self.speed,
            false,
            Rate::from_f64(self.source_fps),
            project_rate,
        )
    }

    pub fn timeline_end(&self, project_rate: Rate) -> u32 {
        self.timeline_start.saturating_add(self.timeline_duration(project_rate))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioTrack {
    pub id: u64,
    pub name: String,
    pub muted: bool,
    pub solo: bool,
    pub locked: bool,
    pub targeted: bool,
    pub gain_db: f32,
    /// Stereo pan in `[-1.0, +1.0]` (equal-power cos/sin pan law).
    pub pan: f32,
    pub highpass_hz: f32,
    pub lowpass_hz: f32,
    pub clips: Vec<AudioClip>,
}

impl Default for AudioTrack {
    fn default() -> Self {
        Self {
            id: 100,
            name: "A1".to_string(),
            muted: false,
            solo: false,
            locked: false,
            targeted: true,
            gain_db: 0.0,
            pan: 0.0,
            highpass_hz: 0.0,
            lowpass_hz: 24_000.0,
            clips: Vec::new(),
        }
    }
}

/// Decoded stereo 48 kHz interleaved float32 audio buffer (`[L0, R0, L1, R1, ...]`).
#[derive(Debug, Clone)]
pub struct AudioBuffer {
    pub sample_rate: u32,
    pub samples: Vec<f32>,
    pub peaks: Vec<f32>, // 256 normalized peak bins for timeline waveform rendering
}

impl AudioBuffer {
    pub fn frame_count(&self) -> usize {
        self.samples.len() / 2
    }

    pub fn duration_seconds(&self) -> f64 {
        self.frame_count() as f64 / self.sample_rate.max(1) as f64
    }

    pub fn from_stereo_samples(samples: Vec<f32>, sample_rate: u32) -> Self {
        let peaks = compute_waveform_peaks(&samples, 256);
        Self {
            sample_rate,
            samples,
            peaks,
        }
    }

    /// Generate a deterministic sine tone for testing/verification (zero external files).
    pub fn test_sine(freq_hz: f32, duration_sec: f32, sample_rate: u32, amp: f32) -> Self {
        let n = ((duration_sec * sample_rate as f32).round() as usize).max(1);
        let mut samples = Vec::with_capacity(n * 2);
        for i in 0..n {
            let t = i as f32 / sample_rate as f32;
            let v = (TAU * freq_hz * t).sin() * amp;
            samples.push(v);
            samples.push(v);
        }
        Self::from_stereo_samples(samples, sample_rate)
    }
}

/// Probe real audio stream metadata (duration, sample rate, channels) via `ffprobe` (QA-019).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioProbeInfo {
    pub ok: bool,
    pub has_audio: bool,
    pub duration_sec: f64,
    pub sample_rate: u32,
    pub channels: u32,
    pub error: String,
}

pub fn probe_audio_info(path: &str) -> AudioProbeInfo {
    if path.is_empty() || !Path::new(path).exists() {
        return AudioProbeInfo {
            ok: false,
            has_audio: false,
            duration_sec: 0.0,
            sample_rate: 48_000,
            channels: 2,
            error: format!("Audio file not found: {path}"),
        };
    }
    let safe_path = match crate::video::safe_local_media_arg(path) {
        Ok(p) => p,
        Err(err) => {
            return AudioProbeInfo {
                ok: false,
                has_audio: false,
                duration_sec: 0.0,
                sample_rate: 48_000,
                channels: 0,
                error: err,
            };
        }
    };
    let out = crate::video::host_command("ffprobe")
        .args([
            "-v", "error",
            "-select_streams", "a:0",
            "-show_entries", "stream=sample_rate,channels,duration:format=duration",
            "-of", "json",
            "--",
            &safe_path,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();

    if let Ok(o) = out {
        if o.status.success() {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&o.stdout) {
                let streams = v.get("streams").and_then(|s| s.as_array());
                if let Some(st) = streams.and_then(|a| a.first()) {
                    let sr = st
                        .get("sample_rate")
                        .and_then(|x| x.as_str().and_then(|s| s.parse::<u32>().ok()).or_else(|| x.as_u64().map(|n| n as u32)))
                        .unwrap_or(48_000);
                    let ch = st
                        .get("channels")
                        .and_then(|x| x.as_u64().map(|n| n as u32))
                        .unwrap_or(2);
                    let stream_dur = st
                        .get("duration")
                        .and_then(|x| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64()));
                    let fmt_dur = v
                        .get("format")
                        .and_then(|f| f.get("duration"))
                        .and_then(|x| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64()));
                    let dur = stream_dur.or(fmt_dur).unwrap_or(0.0);
                    if dur > 0.0 {
                        return AudioProbeInfo {
                            ok: true,
                            has_audio: true,
                            duration_sec: dur,
                            sample_rate: sr,
                            channels: ch,
                            error: String::new(),
                        };
                    }
                } else {
                    return AudioProbeInfo {
                        ok: false,
                        has_audio: false,
                        duration_sec: 0.0,
                        sample_rate: 48_000,
                        channels: 0,
                        error: "No audio stream found in media".to_string(),
                    };
                }
            }
        }
    }

    // Fallback: decode PCM and measure exact sample length
    match decode_audio_pcm_48k(path) {
        Ok(buf) => AudioProbeInfo {
            ok: true,
            has_audio: true,
            duration_sec: buf.duration_seconds(),
            sample_rate: buf.sample_rate,
            channels: 2,
            error: String::new(),
        },
        Err(err) => AudioProbeInfo {
            ok: false,
            has_audio: false,
            duration_sec: 0.0,
            sample_rate: 48_000,
            channels: 0,
            error: err,
        },
    }
}

/// Decode any audio/video file's first audio stream to 48 kHz stereo f32le PCM via FFmpeg
/// (zero shell string concatenation — Doc 3 §7.4 / §9.2).
pub fn decode_audio_pcm_48k(path: &str) -> Result<AudioBuffer, String> {
    let safe_path = crate::video::safe_local_media_arg(path)?;
    let out = crate::video::host_command("ffmpeg")
        .args([
            "-v", "error",
            "-i", &safe_path,
            "-vn",
            "-ac", "2",
            "-ar", "48000",
            "-f", "f32le",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("ffmpeg audio decode failed: {e}"))?;

    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("ffmpeg audio decode error: {}", err.trim()));
    }
    if out.stdout.len() < 8 {
        return Err("No audio stream found in media".to_string());
    }
    let n_f32 = out.stdout.len() / 4;
    let mut samples = Vec::with_capacity(n_f32);
    for ch in out.stdout.chunks_exact(4) {
        samples.push(f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]));
    }
    Ok(AudioBuffer::from_stereo_samples(samples, PROJECT_SAMPLE_RATE as u32))
}

/// Min/max amplitude envelope peaks per bin (Doc 3 §9.1 — never 1 sample per pixel!).
pub fn compute_waveform_peaks(interleaved_stereo: &[f32], bins: usize) -> Vec<f32> {
    let n_frames = interleaved_stereo.len() / 2;
    let b = bins.max(1);
    if n_frames == 0 {
        return vec![0.0; b];
    }
    let mut peaks = vec![0.0f32; b];
    for (bi, peak_slot) in peaks.iter_mut().enumerate() {
        let s0 = (bi * n_frames) / b;
        let s1 = (((bi + 1) * n_frames) / b).max(s0 + 1).min(n_frames);
        let mut mx = 0.0f32;
        for f in s0..s1 {
            let l = interleaved_stereo[f * 2].abs();
            let r = interleaved_stereo[f * 2 + 1].abs();
            mx = mx.max(l).max(r);
        }
        *peak_slot = mx.clamp(0.0, 1.0);
    }
    peaks
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct AudioMeter {
    pub peak_l: f32,
    pub peak_r: f32,
    pub rms_l: f32,
    pub rms_r: f32,
    pub clipped: bool,
}

#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    if db <= -96.0 {
        0.0
    } else {
        10.0_f32.powf(db.clamp(-96.0, 24.0) / 20.0)
    }
}

/// Deterministic, sample-accurate stereo float32 mixer shared between preview and offline export (Doc 3 §9.2).
/// - Uses exact rational frame→sample conversion (`RationalTime::to_audio_sample`) so 30000/1001 never drifts!
/// - Returns exactly `sample_count * 2` interleaved stereo f32 samples (silence in gaps) + `AudioMeter`.
pub fn mix_audio_block(
    tracks: &[AudioTrack],
    project_rate: Rate,
    start_sample: i64,
    sample_count: usize,
    sample_rate: i64,
    cache: &HashMap<String, AudioBuffer>,
) -> (Vec<f32>, AudioMeter) {
    let mut out = vec![0.0f32; sample_count * 2];
    if sample_count == 0 || tracks.is_empty() {
        return (out, AudioMeter::default());
    }
    let any_solo = tracks.iter().any(|t| t.solo);
    let sr = sample_rate.max(1);
    let block_end = start_sample.saturating_add(sample_count as i64);

    for tr in tracks {
        if tr.muted || (any_solo && !tr.solo) {
            continue;
        }
        let tr_gain_db = if tr.gain_db.is_finite() { tr.gain_db } else { 0.0 };
        let tr_gain = db_to_linear(tr_gain_db);
        if tr_gain <= 1e-6 {
            continue;
        }
        // Equal-power pan law: pan = -1 => L=1, R=0; pan = 0 => L=R=0.7071; pan = +1 => L=0, R=1
        let pan_safe = if tr.pan.is_finite() { tr.pan.clamp(-1.0, 1.0) } else { 0.0 };
        let pan_angle = (pan_safe * 0.5 + 0.5) * FRAC_PI_2;
        let pan_l = pan_angle.cos();
        let pan_r = pan_angle.sin();

        for clip in &tr.clips {
            if clip.offline {
                continue;
            }
            let Some(buf) = cache.get(&clip.path) else {
                continue;
            };
            let src_frames = buf.frame_count();
            if src_frames == 0 {
                continue;
            }
            let dur_frames = clip.timeline_duration(project_rate);
            let clip_start_s = RationalTime::from_frames(clip.timeline_start as i64, project_rate)
                .to_audio_sample(sr, RoundPolicy::Nearest);
            let clip_end_s = RationalTime::from_frames(
                clip.timeline_start.saturating_add(dur_frames) as i64,
                project_rate,
            )
            .to_audio_sample(sr, RoundPolicy::Nearest);

            if clip_end_s <= start_sample || clip_start_s >= block_end {
                continue;
            }

            let clip_gain_db = if clip.gain_db.is_finite() { clip.gain_db } else { 0.0 };
            let clip_gain = tr_gain * db_to_linear(clip_gain_db);
            let src_rate = Rate::from_f64(clip.source_fps);
            let src_in_s = RationalTime::from_frames(clip.in_frame as i64, src_rate)
                .to_audio_sample(buf.sample_rate as i64, RoundPolicy::Nearest)
                .clamp(0, src_frames as i64) as f64;
            let src_out_s = RationalTime::from_frames(clip.out_frame as i64, src_rate)
                .to_audio_sample(buf.sample_rate as i64, RoundPolicy::Nearest)
                .clamp(0, src_frames as i64) as f64;
            let fade_in_s = RationalTime::from_frames(clip.fade_in_frames as i64, project_rate)
                .to_audio_sample(sr, RoundPolicy::Nearest)
                .max(0) as f32;
            let fade_out_s = RationalTime::from_frames(clip.fade_out_frames as i64, project_rate)
                .to_audio_sample(sr, RoundPolicy::Nearest)
                .max(0) as f32;

            let safe_speed = if clip.speed.is_finite() { clip.speed.clamp(0.1, 16.0) } else { 1.0 };
            let rate_ratio = (buf.sample_rate as f64 / sr as f64) * (safe_speed as f64);
            let ov_start = clip_start_s.max(start_sample);
            let ov_end = clip_end_s.min(block_end);
            let last_src_idx = (src_frames - 1) as f64;

            for s in ov_start..ov_end {
                let rel_s = (s - clip_start_s) as f64;
                let rem_s = (clip_end_s - 1 - s).max(0) as f32;
                let mut env = 1.0f32;
                if fade_in_s > 0.5 && (rel_s as f32) < fade_in_s {
                    // Equal-power fade-in
                    env *= ((rel_s as f32 / fade_in_s).clamp(0.0, 1.0) * FRAC_PI_2).sin();
                }
                if fade_out_s > 0.5 && rem_s < fade_out_s {
                    // Equal-power fade-out
                    env *= ((rem_s / fade_out_s).clamp(0.0, 1.0) * FRAC_PI_2).sin();
                }

                let src_pos = if clip.reverse {
                    (src_out_s - 1.0).max(0.0) - rel_s * rate_ratio
                } else {
                    src_in_s + rel_s * rate_ratio
                };
                if !src_pos.is_finite() || src_pos < 0.0 || src_pos > last_src_idx {
                    continue;
                }
                let i0 = src_pos.floor() as usize;
                let i1 = (i0 + 1).min(src_frames - 1);
                let frac = (src_pos - i0 as f64) as f32;
                let sl = buf.samples[i0 * 2] * (1.0 - frac) + buf.samples[i1 * 2] * frac;
                let sr_v = buf.samples[i0 * 2 + 1] * (1.0 - frac) + buf.samples[i1 * 2 + 1] * frac;

                let out_i = (s - start_sample) as usize * 2;
                let g = clip_gain * env;
                out[out_i] += sl * g * pan_l * std::f32::consts::SQRT_2;
                out[out_i + 1] += sr_v * g * pan_r * std::f32::consts::SQRT_2;
            }
        }
    }

    let mut meter = AudioMeter::default();
    let mut sum_sq_l = 0.0f64;
    let mut sum_sq_r = 0.0f64;
    for i in 0..sample_count {
        let l = out[i * 2];
        let r = out[i * 2 + 1];
        if l.abs() > 1.0 || r.abs() > 1.0 {
            meter.clipped = true;
        }
        meter.peak_l = meter.peak_l.max(l.abs());
        meter.peak_r = meter.peak_r.max(r.abs());
        sum_sq_l += (l as f64) * (l as f64);
        sum_sq_r += (r as f64) * (r as f64);
        // Gentle master safety soft clip above ±0.98
        out[i * 2] = l.clamp(-1.0, 1.0);
        out[i * 2 + 1] = r.clamp(-1.0, 1.0);
    }
    meter.rms_l = (sum_sq_l / sample_count.max(1) as f64).sqrt() as f32;
    meter.rms_r = (sum_sq_r / sample_count.max(1) as f64).sqrt() as f32;
    (out, meter)
}

/// Write an exact stereo 16-bit PCM WAV file atomically via streaming `BufWriter`.
pub fn write_wav_s16(path: &str, stereo_f32: &[f32], sample_rate: u32) -> Result<(), String> {
    let data_bytes_u64 = (stereo_f32.len() as u64).saturating_mul(2);
    if data_bytes_u64 > (u32::MAX as u64).saturating_sub(36) {
        return Err("Audio exceeds 4 GiB RIFF WAV container limit".into());
    }
    let data_bytes = data_bytes_u64 as u32;
    let riff_size = 36u32 + data_bytes;
    let byte_rate = sample_rate
        .checked_mul(4)
        .ok_or_else(|| format!("Invalid sample_rate {sample_rate}"))?;
    let block_align = 4u16;

    let dest = Path::new(path);
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create wav dir failed: {e}"))?;
        }
    }
    static WAV_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = WAV_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let fname = dest.file_name().and_then(|s| s.to_str()).unwrap_or("audio.wav");
    let tmp = dest.with_file_name(format!(".{fname}.tmp-{}-{seq}.wav", std::process::id()));

    let write_res = (|| -> Result<(), String> {
        let file = std::fs::File::create(&tmp).map_err(|e| format!("create wav failed: {e}"))?;
        let mut f = std::io::BufWriter::with_capacity(64 * 1024, file);
        f.write_all(b"RIFF").map_err(|e| e.to_string())?;
        f.write_all(&riff_size.to_le_bytes()).map_err(|e| e.to_string())?;
        f.write_all(b"WAVEfmt ").map_err(|e| e.to_string())?;
        f.write_all(&16u32.to_le_bytes()).map_err(|e| e.to_string())?;
        f.write_all(&1u16.to_le_bytes()).map_err(|e| e.to_string())?; // PCM
        f.write_all(&2u16.to_le_bytes()).map_err(|e| e.to_string())?; // stereo
        f.write_all(&sample_rate.to_le_bytes()).map_err(|e| e.to_string())?;
        f.write_all(&byte_rate.to_le_bytes()).map_err(|e| e.to_string())?;
        f.write_all(&block_align.to_le_bytes()).map_err(|e| e.to_string())?;
        f.write_all(&16u16.to_le_bytes()).map_err(|e| e.to_string())?;
        f.write_all(b"data").map_err(|e| e.to_string())?;
        f.write_all(&data_bytes.to_le_bytes()).map_err(|e| e.to_string())?;

        for &s in stereo_f32 {
            let safe = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
            let q = (safe * 32767.0).round() as i16;
            f.write_all(&q.to_le_bytes()).map_err(|e| e.to_string())?;
        }
        f.flush().map_err(|e| e.to_string())?;
        f.get_ref().sync_all().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, dest).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("commit wav failed: {e}")
    })?;
    Ok(())
}

// ===========================================================================
// Offline Audio Analysis Cache & Procedural Drivers (Doc 3 §§8, 9.3, V22)
// ===========================================================================

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct AudioAnalysisFrame {
    pub rms: f32,
    pub peak: f32,
    pub bass: f32, // 20–250 Hz
    pub mid: f32,  // 250–2500 Hz
    pub high: f32, // 2500–12000 Hz
    pub onset: f32,
}

/// Goertzel probe energy at target frequency `freq_hz` over a Hann-windowed mono frame.
fn goertzel_mag(mono: &[f32], sample_rate: f32, freq_hz: f32) -> f32 {
    let n = mono.len();
    if n == 0 {
        return 0.0;
    }
    let k = (n as f32 * freq_hz / sample_rate).round();
    let omega = TAU * k / n as f32;
    let coeff = 2.0 * omega.cos();
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    for (i, &x) in mono.iter().enumerate() {
        let hann = 0.5 * (1.0 - (TAU * i as f32 / (n.saturating_sub(1).max(1)) as f32).cos());
        let s0 = x * hann + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    let power = (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0);
    (power.sqrt() / (n as f32 * 0.25)).min(2.0)
}

/// Deterministic offline analysis cache across all timeline frames (exact parity between preview and export!).
pub fn analyze_audio_timeline(
    stereo_f32: &[f32],
    sample_rate: i64,
    project_rate: Rate,
    total_frames: u32,
) -> Vec<AudioAnalysisFrame> {
    let n_samples = stereo_f32.len() / 2;
    let mut out = Vec::with_capacity(total_frames as usize);
    let mut prev_rms = 0.0f32;
    let sr = sample_rate.max(1) as f32;
    let win = 512usize;
    let mut mono = vec![0.0f32; win];

    for f in 0..total_frames {
        let s0 = RationalTime::from_frames(f as i64, project_rate)
            .to_audio_sample(sample_rate, RoundPolicy::Floor)
            .max(0) as usize;
        let mut sum_sq = 0.0f32;
        let mut peak = 0.0f32;
        for i in 0..win {
            let idx = s0 + i;
            let v = if idx < n_samples {
                0.5 * (stereo_f32[idx * 2] + stereo_f32[idx * 2 + 1])
            } else {
                0.0
            };
            mono[i] = v;
            sum_sq += v * v;
            peak = peak.max(v.abs());
        }
        let rms = (sum_sq / win as f32).sqrt().min(1.0);
        let bass = (goertzel_mag(&mono, sr, 60.0)
            + goertzel_mag(&mono, sr, 110.0)
            + goertzel_mag(&mono, sr, 190.0))
            / 3.0;
        let mid = (goertzel_mag(&mono, sr, 440.0)
            + goertzel_mag(&mono, sr, 1000.0)
            + goertzel_mag(&mono, sr, 2000.0))
            / 3.0;
        let high = (goertzel_mag(&mono, sr, 4000.0)
            + goertzel_mag(&mono, sr, 7000.0)
            + goertzel_mag(&mono, sr, 10500.0))
            / 3.0;
        let onset = ((rms - prev_rms) * 4.0).clamp(0.0, 1.0);
        prev_rms = prev_rms * 0.7 + rms * 0.3;

        out.push(AudioAnalysisFrame {
            rms,
            peak: peak.min(1.0),
            bass: bass.min(1.0),
            mid: mid.min(1.0),
            high: high.min(1.0),
            onset,
        });
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LfoShape {
    #[default]
    Sine,
    Triangle,
    Saw,
    Pulse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioBandKind {
    #[default]
    Bass,
    Mid,
    High,
    Rms,
    Peak,
    Onset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DriverBlend {
    #[default]
    Add,
    Multiply,
    Replace,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DriverSource {
    Lfo {
        #[serde(default)]
        shape: LfoShape,
        #[serde(default = "default_lfo_hz")]
        hz: f32,
        #[serde(default)]
        phase: f32,
        #[serde(default = "default_duty")]
        duty: f32,
    },
    SeededNoise {
        #[serde(default = "default_noise_rate")]
        rate_hz: f32,
        #[serde(default)]
        stepped: bool,
    },
    AudioBand {
        #[serde(default)]
        band: AudioBandKind,
        #[serde(default = "default_one")]
        gain: f32,
    },
    MarkerPulse {
        #[serde(default = "default_decay_s")]
        decay_sec: f32,
    },
}

fn default_lfo_hz() -> f32 { 1.0 }
fn default_duty() -> f32 { 0.5 }
fn default_noise_rate() -> f32 { 4.0 }
fn default_one() -> f32 { 1.0 }
fn default_decay_s() -> f32 { 0.35 }

impl Default for DriverSource {
    fn default() -> Self {
        Self::Lfo {
            shape: LfoShape::Sine,
            hz: 1.0,
            phase: 0.0,
            duty: 0.5,
        }
    }
}

/// Procedural / Audio-Reactive parameter modulation driver (Doc 3 §8, V22).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProceduralDriver {
    pub id: u64,
    pub name: String,
    pub enabled: bool,
    pub target_layer_id: u64,
    pub target_param: String,
    pub source: DriverSource,
    pub blend: DriverBlend,
    pub depth: f32,
    pub offset: f32,
    pub clamp_min: f32,
    pub clamp_max: f32,
    pub seed: u64,
}

impl Default for ProceduralDriver {
    fn default() -> Self {
        Self {
            id: 1,
            name: "LFO Driver".to_string(),
            enabled: true,
            target_layer_id: 0,
            target_param: String::new(),
            source: DriverSource::default(),
            blend: DriverBlend::Add,
            depth: 0.5,
            offset: 0.0,
            clamp_min: -1e6,
            clamp_max: 1e6,
            seed: 42,
        }
    }
}

fn hash_1d_signed(n: i64, seed: u64) -> f32 {
    let mut h = seed ^ (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^= h >> 30;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= h >> 31;
    let u = ((h >> 40) as f32) / 16_777_216.0;
    u * 2.0 - 1.0
}

/// Evaluate a deterministic procedural/audio driver at `time_sec` and blend onto `base_val`.
pub fn evaluate_driver(
    drv: &ProceduralDriver,
    base_val: f32,
    time_sec: f64,
    project_seed: u64,
    audio_frame: Option<AudioAnalysisFrame>,
    marker_times_sec: &[f64],
) -> f32 {
    if !drv.enabled {
        return base_val;
    }
    let raw = match &drv.source {
        DriverSource::Lfo { shape, hz, phase, duty } => {
            let cyc = (time_sec * (*hz as f64) + (*phase as f64)).rem_euclid(1.0) as f32;
            match shape {
                LfoShape::Sine => (cyc * TAU).sin(),
                LfoShape::Triangle => {
                    if cyc < 0.25 {
                        cyc * 4.0
                    } else if cyc < 0.75 {
                        2.0 - cyc * 4.0
                    } else {
                        cyc * 4.0 - 4.0
                    }
                }
                LfoShape::Saw => cyc * 2.0 - 1.0,
                LfoShape::Pulse => if cyc < duty.clamp(0.05, 0.95) { 1.0 } else { -1.0 },
            }
        }
        DriverSource::SeededNoise { rate_hz, stepped } => {
            let safe_rate = if rate_hz.is_finite() { rate_hz.max(0.01) as f64 } else { 1.0 };
            let pos = if time_sec.is_finite() {
                (time_sec * safe_rate).clamp(-1e15, 1e15)
            } else {
                0.0
            };
            let i0 = pos.floor() as i64;
            let s = project_seed ^ drv.seed ^ drv.id.wrapping_mul(0x517C_C1B7_2722_0A95);
            if *stepped {
                hash_1d_signed(i0, s)
            } else {
                let f = (pos - i0 as f64) as f32;
                let u = f * f * (3.0 - 2.0 * f);
                let v0 = hash_1d_signed(i0, s);
                let v1 = hash_1d_signed(i0.saturating_add(1), s);
                v0 + (v1 - v0) * u
            }
        }
        DriverSource::AudioBand { band, gain } => {
            let af = audio_frame.unwrap_or_default();
            let v = match band {
                AudioBandKind::Bass => af.bass,
                AudioBandKind::Mid => af.mid,
                AudioBandKind::High => af.high,
                AudioBandKind::Rms => af.rms,
                AudioBandKind::Peak => af.peak,
                AudioBandKind::Onset => af.onset,
            };
            (v * *gain).clamp(0.0, 2.0)
        }
        DriverSource::MarkerPulse { decay_sec } => {
            let d = decay_sec.max(0.02) as f64;
            let mut best = 0.0f32;
            for &mt in marker_times_sec {
                if time_sec >= mt {
                    let dt = time_sec - mt;
                    let pulse = (-dt / d).exp() as f32;
                    best = best.max(pulse);
                }
            }
            best
        }
    };
    let signal = drv.offset + raw * drv.depth;
    let combined = match drv.blend {
        DriverBlend::Add => base_val + signal,
        DriverBlend::Multiply => base_val * (1.0 + signal),
        DriverBlend::Replace => signal,
    };
    let _ = PI; // silence unused if needed
    let lo = if drv.clamp_min.is_finite() { drv.clamp_min } else { -1e6 };
    let hi = if drv.clamp_max.is_finite() { drv.clamp_max } else { 1e6 };
    let (cmin, cmax) = if lo <= hi { (lo, hi) } else { (hi, lo) };
    let safe_combined = if combined.is_finite() { combined } else { base_val };
    safe_combined.clamp(cmin, cmax)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn mix_audio_block_reverses_pcm_samples_accurately() {
        let sr = 48_000u32;
        // Build a 30-frame (1.0s at 30fps = 48,000 stereo frames) linear ramp [0.0 .. 1.0]
        let n = 48_000usize;
        let mut samples = Vec::with_capacity(n * 2);
        for i in 0..n {
            let v = (i as f32) / ((n - 1) as f32);
            samples.push(v);
            samples.push(v);
        }
        let buf = AudioBuffer::from_stereo_samples(samples, sr);
        let mut cache = HashMap::new();
        cache.insert("ramp.wav".to_string(), buf);

        let proj_rate = Rate::new(30, 1);
        let mut track = AudioTrack::default(); // pan = 0.0 => unity gain (cos(pi/4) * sqrt(2) == 1.0)
        track.clips.push(AudioClip {
            id: 1,
            name: "Ramp".into(),
            path: "ramp.wav".into(),
            timeline_start: 0,
            in_frame: 0,
            out_frame: 30,
            source_fps: 30.0,
            source_frames: 30,
            speed: 1.0,
            reverse: true,
            ..AudioClip::default()
        });

        let (mixed, _meter) = mix_audio_block(&[track], proj_rate, 0, n, sr as i64, &cache);
        // Sample 0 of reversed output must read the final sample (~1.0), NOT drop to 0.0!
        assert!(
            (mixed[0] - 1.0).abs() < 1e-3,
            "First reversed sample must equal end of ramp (~1.0), got {}",
            mixed[0]
        );
        // Midpoint must be ~0.5 and final sample must approach 0.0
        assert!((mixed[n] - 0.5).abs() < 1e-2);
        assert!(mixed[(n - 1) * 2].abs() < 1e-3);
    }
}
