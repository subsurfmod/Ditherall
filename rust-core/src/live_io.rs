//! Live I/O, Performance Control, Shared Monitor Transport, Cue Show Runner & Automation Capture
//! (Tickets SYN-040 / IO-02, IO-03, IO-05, CT-03, SYN-039 / CT-05, Safety Gates A57 & A58).
//!
//! **SAFETY GATE (`A58`)**:
//! - Live camera capture, UDP OSC sockets, and raw Linux MIDI readers NEVER auto-activate on
//!   construction or startup. Every hardware/network transport requires an explicit `start(...)`
//!   opt-in call, cleans up deterministically on `stop()` and `Drop`, recovers gracefully from
//!   device disconnects, and never panics when no camera or MIDI hardware is attached.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::animation::{CurveKey, KeyInterp};
use crate::graph::{
    decode_osc_packet, morph_snapshots, OscMessage, OscParamMapping, SceneBank, SceneSnapshot,
};
use crate::keyframes::{Easing, Keyframe};
use crate::nle::EffectLayer;
use crate::video::host_command;

// ============================================================================
// 1. Live Capture Discovery, Opt-In Grabber & Recording (SYN-040 / IO-02 / A58)
// ============================================================================

/// Discovered live video capture device descriptor (`IO-02`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureDeviceInfo {
    pub id: String,
    pub name: String,
    pub backend: String,
}

/// Discover available live video capture devices without opening any camera streams (`A58`).
///
/// On Linux, scans `/dev/video*` and reads `/sys/class/video4linux/videoN/name` when readable.
/// Returns an empty `Vec` cleanly if no capture devices exist or permissions deny inspection.
pub fn enumerate_capture_devices() -> Vec<CaptureDeviceInfo> {
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = fs::read_dir("/dev") else {
            return Vec::new();
        };
        let mut found: Vec<(u32, String, CaptureDeviceInfo)> = Vec::new();
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let Some(name_str) = fname.to_str() else {
                continue;
            };
            let Some(suffix) = name_str.strip_prefix("video") else {
                continue;
            };
            if suffix.is_empty() || !suffix.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let sort_num = suffix.parse::<u32>().unwrap_or(u32::MAX);
            let sys_name_path = format!("/sys/class/video4linux/{name_str}/name");
            let friendly = fs::read_to_string(&sys_name_path)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Video Capture ({name_str})"));
            found.push((
                sort_num,
                name_str.to_string(),
                CaptureDeviceInfo {
                    id: format!("/dev/{name_str}"),
                    name: friendly,
                    backend: "v4l2".to_string(),
                },
            ));
        }
        found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        found.into_iter().map(|(_, _, info)| info).collect()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
    }
}

/// RAII child-process guard that guarantees FFmpeg capture subprocesses are terminated and reaped.
struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn kill_and_wait(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill_and_wait();
    }
}

fn validate_capture_device_id(device_id: &str) -> Result<String, String> {
    let trimmed = device_id.trim();
    if trimmed.is_empty() {
        return Err("Capture device id cannot be empty".to_string());
    }
    if trimmed.starts_with('-') {
        return Err(format!("Invalid capture device path (starts with '-'): '{trimmed}'"));
    }
    if trimmed.contains('\0') || trimmed.contains("://") {
        return Err(format!("Unsupported capture device path: '{trimmed}'"));
    }
    #[cfg(target_os = "linux")]
    {
        if !Path::new(trimmed).exists() {
            return Err(format!("Capture device not found: '{trimmed}'"));
        }
    }
    Ok(trimmed.to_string())
}

fn validate_record_path(record_path: &str) -> Result<String, String> {
    let trimmed = record_path.trim();
    if trimmed.is_empty() {
        return Err("Capture recording path cannot be empty".to_string());
    }
    if trimmed.starts_with('-') {
        return Err(format!("Invalid recording path (starts with '-'): '{trimmed}'"));
    }
    if trimmed.contains('\0') || trimmed.contains("://") {
        return Err(format!("Unsupported recording path: '{trimmed}'"));
    }
    Ok(trimmed.to_string())
}

/// Active opt-in FFmpeg rawvideo capture session (`SYN-040` / `IO-02` / `A58`).
pub struct LiveCaptureSession {
    pub device_id: String,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    pub record_path: Option<String>,
    stop_flag: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
    latest: Arc<Mutex<Option<(Vec<u8>, u32, u32, u64)>>>,
    last_err: Arc<Mutex<String>>,
    child_guard: Arc<Mutex<ChildGuard>>,
    worker: Option<JoinHandle<()>>,
    stderr_worker: Option<JoinHandle<()>>,
}

impl LiveCaptureSession {
    /// Explicitly start live camera/capture ingestion via host `ffmpeg` rawvideo pipe.
    /// Never called automatically on startup (`A58`).
    pub fn start(
        device_id: &str,
        width: u32,
        height: u32,
        fps: f32,
        record_path: Option<&str>,
    ) -> Result<Self, String> {
        let dev = validate_capture_device_id(device_id)?;
        if width == 0 || height == 0 || width > 7680 || height > 4320 {
            return Err(format!("Invalid capture dimensions: {width}x{height}"));
        }
        if !fps.is_finite() || fps <= 0.0 {
            return Err(format!("Invalid capture FPS: {fps}"));
        }
        let safe_fps = fps.clamp(1.0, 120.0);
        let frame_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "Capture frame byte size overflow".to_string())?;

        let validated_record = match record_path {
            Some(rp) => Some(validate_record_path(rp)?),
            None => None,
        };

        let mut cmd = host_command("ffmpeg");
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);

        #[cfg(target_os = "linux")]
        {
            cmd.args([
                "-f",
                "v4l2",
                "-framerate",
                &format!("{safe_fps:.3}"),
                "-video_size",
                &format!("{width}x{height}"),
                "-i",
                &dev,
            ]);
        }
        #[cfg(target_os = "macos")]
        {
            cmd.args([
                "-f",
                "avfoundation",
                "-framerate",
                &format!("{safe_fps:.3}"),
                "-video_size",
                &format!("{width}x{height}"),
                "-i",
                &dev,
            ]);
        }
        #[cfg(target_os = "windows")]
        {
            cmd.args([
                "-f",
                "dshow",
                "-framerate",
                &format!("{safe_fps:.3}"),
                "-video_size",
                &format!("{width}x{height}"),
                "-i",
                &format!("video={dev}"),
            ]);
        }

        // Primary output: raw RGBA8 frames to stdout for zero-latency studio ingestion.
        cmd.args([
            "-vf",
            &format!("scale={width}:{height}:flags=bilinear"),
            "-pix_fmt",
            "rgba",
            "-f",
            "rawvideo",
            "pipe:1",
        ]);

        // Optional secondary simultaneous recording output (no tee bitstream filter hazards).
        if let Some(ref rec) = validated_record {
            cmd.args([
                "-map",
                "0:v",
                "-vf",
                &format!("scale={width}:{height}:flags=bilinear"),
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "20",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+frag_keyframe+empty_moov",
                "-y",
                rec,
            ]);
        }

        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn ffmpeg live capture for '{dev}': {e}"))?;

        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Failed to attach stdout pipe for live capture".to_string())?;
        let stderr = child.stderr.take();

        let stop_flag = Arc::new(AtomicBool::new(false));
        let connected = Arc::new(AtomicBool::new(true));
        let latest = Arc::new(Mutex::new(None));
        let last_err = Arc::new(Mutex::new(String::new()));
        let child_guard = Arc::new(Mutex::new(ChildGuard(Some(child))));

        let stderr_err = Arc::clone(&last_err);
        let stderr_stop = Arc::clone(&stop_flag);
        let stderr_worker = stderr.map(|mut err_pipe| {
            thread::spawn(move || {
                let mut acc = Vec::new();
                let mut chunk = [0u8; 512];
                while let Ok(n) = err_pipe.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    let room = 4096usize.saturating_sub(acc.len());
                    if room > 0 {
                        acc.extend_from_slice(&chunk[..n.min(room)]);
                    }
                    if stderr_stop.load(Ordering::Acquire) {
                        break;
                    }
                }
                if !acc.is_empty() {
                    let msg = String::from_utf8_lossy(&acc).trim().to_string();
                    if !msg.is_empty() {
                        if let Ok(mut g) = stderr_err.lock() {
                            *g = msg;
                        }
                    }
                }
            })
        });

        let w_stop = Arc::clone(&stop_flag);
        let w_conn = Arc::clone(&connected);
        let w_latest = Arc::clone(&latest);
        let w_err = Arc::clone(&last_err);
        let w_child = Arc::clone(&child_guard);

        let worker = thread::spawn(move || {
            let mut frame_buf = vec![0u8; frame_bytes];
            let mut seq = 0u64;
            while !w_stop.load(Ordering::Acquire) {
                match stdout.read_exact(&mut frame_buf) {
                    Ok(()) => {
                        seq = seq.saturating_add(1);
                        w_conn.store(true, Ordering::Release);
                        if let Ok(mut slot) = w_latest.lock() {
                            *slot = Some((frame_buf.clone(), width, height, seq));
                        }
                    }
                    Err(e) => {
                        w_conn.store(false, Ordering::Release);
                        if !w_stop.load(Ordering::Acquire) {
                            if let Ok(mut g) = w_err.lock() {
                                if g.is_empty() {
                                    *g = format!("Live capture disconnected: {e}");
                                }
                            }
                        }
                        break;
                    }
                }
            }
            w_conn.store(false, Ordering::Release);
            if let Ok(mut cg) = w_child.lock() {
                cg.kill_and_wait();
            }
        });

        Ok(Self {
            device_id: dev,
            width,
            height,
            fps: safe_fps,
            record_path: validated_record,
            stop_flag,
            connected,
            latest,
            last_err,
            child_guard,
            worker: Some(worker),
            stderr_worker,
        })
    }

    /// Return the most recently captured RGBA8 frame `(rgba, width, height, seq)`.
    pub fn latest_frame(&self) -> Option<(Vec<u8>, u32, u32, u64)> {
        self.latest.lock().ok().and_then(|g| g.clone())
    }

    /// True while the capture stream is connected and delivering frames.
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    /// Return the last recorded capture error (empty string if healthy).
    pub fn last_error(&self) -> String {
        self.last_err
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Deterministically stop capture, kill & reap FFmpeg, and join background threads.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        self.connected.store(false, Ordering::Release);
        if let Ok(mut cg) = self.child_guard.lock() {
            cg.kill_and_wait();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for LiveCaptureSession {
    fn drop(&mut self) {
        self.stop();
    }
}

/// High-level opt-in manager owning at most one active `LiveCaptureSession` (`SYN-040` / `A58`).
/// Starts idle (`session: None`) and never opens devices until `start(...)` is explicitly called.
#[derive(Default)]
pub struct LiveCaptureManager {
    session: Option<LiveCaptureSession>,
}

impl LiveCaptureManager {
    pub fn new() -> Self {
        Self { session: None }
    }

    pub fn enumerate_devices(&self) -> Vec<CaptureDeviceInfo> {
        enumerate_capture_devices()
    }

    pub fn start(
        &mut self,
        device_id: &str,
        width: u32,
        height: u32,
        fps: f32,
        record_path: Option<&str>,
    ) -> Result<(), String> {
        self.stop();
        let sess = LiveCaptureSession::start(device_id, width, height, fps, record_path)?;
        self.session = Some(sess);
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(mut sess) = self.session.take() {
            sess.stop();
        }
    }

    pub fn is_active(&self) -> bool {
        self.session.is_some()
    }

    pub fn is_connected(&self) -> bool {
        self.session
            .as_ref()
            .map(|s| s.is_connected())
            .unwrap_or(false)
    }

    pub fn latest_frame(&self) -> Option<(Vec<u8>, u32, u32, u64)> {
        self.session.as_ref().and_then(|s| s.latest_frame())
    }

    pub fn last_error(&self) -> String {
        self.session
            .as_ref()
            .map(|s| s.last_error())
            .unwrap_or_default()
    }
}

impl Drop for LiveCaptureManager {
    fn drop(&mut self) {
        self.stop();
    }
}

// ============================================================================
// 2. Shared Frame Output & Detached Monitor Transport (IO-03)
// ============================================================================

pub const SHARED_FRAME_MAGIC: [u8; 4] = *b"UNDM";
pub const SHARED_FRAME_VERSION: u32 = 1;
pub const SHARED_FRAME_HEADER_LEN: usize = 24;

/// Default shared-memory transport path for the detached clean monitor output (`IO-03`).
pub fn default_shared_frame_path() -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        if Path::new("/dev/shm").is_dir() {
            return PathBuf::from("/dev/shm/undithered_monitor.rgba");
        }
    }
    std::env::temp_dir().join("undithered_monitor.rgba")
}

/// Tear-free atomic RGBA8 frame publisher for detached clean monitor windows and external tools (`IO-03`).
///
/// Binary layout (little-endian):
/// - `0..4`:   magic `b"UNDM"`
/// - `4..8`:   `version: u32 = 1`
/// - `8..16`:  `seq: u64`
/// - `16..20`: `width: u32`
/// - `20..24`: `height: u32`
/// - `24..`:   raw RGBA8 pixels (`width * height * 4` bytes)
#[derive(Debug, Clone)]
pub struct SharedFramePublisher {
    pub path: PathBuf,
    seq: u64,
}

impl Default for SharedFramePublisher {
    fn default() -> Self {
        Self::with_default_path()
    }
}

impl SharedFramePublisher {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            seq: 0,
        }
    }

    pub fn with_default_path() -> Self {
        Self::new(default_shared_frame_path())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn sequence(&self) -> u64 {
        self.seq
    }

    /// Publish an RGBA8 frame atomically via temp-file write + rename in the same directory.
    pub fn publish(&mut self, rgba: &[u8], width: u32, height: u32) -> Result<u64, String> {
        if width == 0 || height == 0 || width > 16384 || height > 16384 {
            return Err(format!("Invalid shared frame dimensions: {width}x{height}"));
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "Shared frame byte size overflow".to_string())?;
        if rgba.len() != expected {
            return Err(format!(
                "Shared frame RGBA buffer size mismatch: got {} bytes, expected {} for {}x{}",
                rgba.len(),
                expected,
                width,
                height
            ));
        }

        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create shared frame directory: {e}"))?;
            }
        }

        let next_seq = self.seq.saturating_add(1);
        let mut header = [0u8; SHARED_FRAME_HEADER_LEN];
        header[0..4].copy_from_slice(&SHARED_FRAME_MAGIC);
        header[4..8].copy_from_slice(&SHARED_FRAME_VERSION.to_le_bytes());
        header[8..16].copy_from_slice(&next_seq.to_le_bytes());
        header[16..20].copy_from_slice(&width.to_le_bytes());
        header[20..24].copy_from_slice(&height.to_le_bytes());

        let fname = self
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("undithered_monitor.rgba");
        let tmp_name = format!(".{fname}.tmp.{}.{next_seq}", std::process::id());
        let tmp_path = match self.path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
            _ => PathBuf::from(tmp_name),
        };

        let write_result = (|| -> std::io::Result<()> {
            let mut file = File::create(&tmp_path)?;
            file.write_all(&header)?;
            file.write_all(rgba)?;
            file.flush()?;
            Ok(())
        })();

        if let Err(e) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("Failed to write shared frame temp file: {e}"));
        }

        if let Err(e) = fs::rename(&tmp_path, &self.path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("Failed to atomically rename shared frame: {e}"));
        }

        self.seq = next_seq;
        Ok(next_seq)
    }

    /// Remove the published shared frame file if present.
    pub fn clear(&self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl Drop for SharedFramePublisher {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Read and validate an atomically published shared RGBA8 monitor frame (`IO-03`).
/// Returns `(seq, width, height, rgba_bytes)`.
pub fn read_shared_frame(path: &Path) -> Result<(u64, u32, u32, Vec<u8>), String> {
    let data = fs::read(path)
        .map_err(|e| format!("Failed to read shared frame '{}': {e}", path.display()))?;
    if data.len() < SHARED_FRAME_HEADER_LEN {
        return Err(format!(
            "Shared frame file truncated: {} bytes (expected >= {})",
            data.len(),
            SHARED_FRAME_HEADER_LEN
        ));
    }
    if data[0..4] != SHARED_FRAME_MAGIC {
        return Err("Invalid shared frame magic (expected 'UNDM')".to_string());
    }
    let version = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    if version != SHARED_FRAME_VERSION {
        return Err(format!(
            "Unsupported shared frame version {version} (expected {SHARED_FRAME_VERSION})"
        ));
    }
    let seq = u64::from_le_bytes([
        data[8], data[9], data[10], data[11], data[12], data[13], data[14], data[15],
    ]);
    let width = u32::from_le_bytes([data[16], data[17], data[18], data[19]]);
    let height = u32::from_le_bytes([data[20], data[21], data[22], data[23]]);
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err(format!("Invalid shared frame header dimensions: {width}x{height}"));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "Shared frame payload size overflow".to_string())?;
    let payload_len = data.len() - SHARED_FRAME_HEADER_LEN;
    if payload_len != expected {
        return Err(format!(
            "Shared frame payload length mismatch: got {payload_len} bytes, expected {expected} for {width}x{height}"
        ));
    }
    Ok((seq, width, height, data[SHARED_FRAME_HEADER_LEN..].to_vec()))
}

// ============================================================================
// 3. Live Cue / Setlist Show Runner with Smooth Transitions (IO-05 / A57)
// ============================================================================

/// Single cue entry inside a live performance setlist (`IO-05`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CueEntry {
    pub id: String,
    pub name: String,
    pub snapshot: SceneSnapshot,
    #[serde(default)]
    pub transition_sec: f32,
    #[serde(default)]
    pub auto_follow_sec: Option<f32>,
}

/// Live cue/setlist show runner supporting smoothstep-eased morphs and timed auto-follow (`IO-05` / `A57`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CueShowRunner {
    pub cues: Vec<CueEntry>,
    pub active_idx: Option<usize>,
    pub prev_snapshot: Option<SceneSnapshot>,
    pub transition_elapsed: f32,
    pub transition_dur: f32,
    pub hold_elapsed: f32,
}

#[inline]
fn smoothstep01(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

impl CueShowRunner {
    pub fn new(cues: Vec<CueEntry>) -> Self {
        Self {
            cues,
            active_idx: None,
            prev_snapshot: None,
            transition_elapsed: 0.0,
            transition_dur: 0.0,
            hold_elapsed: 0.0,
        }
    }

    pub fn add_cue(&mut self, cue: CueEntry) {
        self.cues.push(cue);
    }

    pub fn active_cue(&self) -> Option<&CueEntry> {
        self.active_idx.and_then(|idx| self.cues.get(idx))
    }

    pub fn is_transitioning(&self) -> bool {
        self.prev_snapshot.is_some()
            && self.transition_dur > 0.0
            && self.transition_elapsed < self.transition_dur
    }

    /// Evaluate the current live parameter state as a `SceneSnapshot` (used for seamless mid-transition re-cueing).
    fn evaluated_current_snapshot(&self) -> Option<SceneSnapshot> {
        let idx = self.active_idx?;
        let cur = self.cues.get(idx)?;
        if let Some(ref prev) = self.prev_snapshot {
            if self.transition_dur > 0.0 && self.transition_elapsed < self.transition_dur {
                let eased = smoothstep01(self.transition_elapsed / self.transition_dur);
                let params = morph_snapshots(prev, &cur.snapshot, eased);
                return Some(SceneSnapshot {
                    id: cur.snapshot.id.clone(),
                    name: cur.snapshot.name.clone(),
                    params,
                });
            }
        }
        Some(cur.snapshot.clone())
    }

    /// Jump or smoothly transition to cue `idx`. Returns `false` if `idx` is out of range.
    pub fn go_cue(&mut self, idx: usize) -> bool {
        if idx >= self.cues.len() {
            return false;
        }
        let prior = self.evaluated_current_snapshot();
        let dur = self.cues[idx].transition_sec;
        let safe_dur = if dur.is_finite() && dur > 0.0 { dur } else { 0.0 };

        self.active_idx = Some(idx);
        self.prev_snapshot = if safe_dur > 0.0 { prior } else { None };
        self.transition_dur = if self.prev_snapshot.is_some() {
            safe_dur
        } else {
            0.0
        };
        self.transition_elapsed = 0.0;
        self.hold_elapsed = 0.0;
        true
    }

    /// Advance to the next cue (or cue `0` if none is active). Returns `false` at the end of the list.
    pub fn next_cue(&mut self) -> bool {
        if self.cues.is_empty() {
            return false;
        }
        match self.active_idx {
            None => self.go_cue(0),
            Some(i) if i + 1 < self.cues.len() => self.go_cue(i + 1),
            _ => false,
        }
    }

    /// Step back to the previous cue. Returns `false` if at cue `0` or inactive.
    pub fn prev_cue(&mut self) -> bool {
        if self.cues.is_empty() {
            return false;
        }
        match self.active_idx {
            Some(i) if i > 0 => self.go_cue(i - 1),
            _ => false,
        }
    }

    /// Advance show time by `dt_sec`, returning the evaluated parameter map for the current instant.
    /// Applies smoothstep easing during transitions via `morph_snapshots` and triggers `auto_follow_sec`
    /// automatically once hold time reaches the cue's configured auto-follow threshold.
    pub fn advance(&mut self, dt_sec: f32) -> Option<HashMap<String, f32>> {
        let mut rem_dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec
        } else {
            0.0
        };

        let max_hops = self.cues.len().max(1);
        for _ in 0..max_hops {
            let cur_idx = self.active_idx?;
            if cur_idx >= self.cues.len() {
                return None;
            }

            // 1. Transition phase (if morphing from a prior cue)
            if self.prev_snapshot.is_some() && self.transition_dur > 0.0 {
                let left = (self.transition_dur - self.transition_elapsed).max(0.0);
                if rem_dt < left {
                    self.transition_elapsed += rem_dt;
                    let eased = smoothstep01(self.transition_elapsed / self.transition_dur);
                    let prev = self.prev_snapshot.as_ref().unwrap();
                    return Some(morph_snapshots(prev, &self.cues[cur_idx].snapshot, eased));
                }
                rem_dt -= left;
                self.transition_elapsed = self.transition_dur;
                self.prev_snapshot = None;
            }

            // 2. Hold phase + optional auto-follow trigger
            self.hold_elapsed += rem_dt;

            if let Some(af) = self.cues[cur_idx].auto_follow_sec {
                if af.is_finite()
                    && af >= 0.0
                    && self.hold_elapsed >= af
                    && cur_idx + 1 < self.cues.len()
                {
                    let overflow = (self.hold_elapsed - af).max(0.0);
                    self.go_cue(cur_idx + 1);
                    if overflow > 0.0 {
                        rem_dt = overflow;
                        continue;
                    }
                    // Exactly hit the auto-follow boundary: emit initial state of next cue.
                    let next_idx = self.active_idx?;
                    if let Some(ref prev) = self.prev_snapshot {
                        if self.transition_dur > 0.0 {
                            return Some(morph_snapshots(
                                prev,
                                &self.cues[next_idx].snapshot,
                                0.0,
                            ));
                        }
                    }
                    return Some(self.cues[next_idx].snapshot.params.clone());
                }
            }

            return Some(self.cues[cur_idx].snapshot.params.clone());
        }

        let cur_idx = self.active_idx?;
        self.cues.get(cur_idx).map(|c| c.snapshot.params.clone())
    }
}

// ============================================================================
// 4. Real-Time Automation Capture & Keyframe Simplification (CT-03 / A57)
// ============================================================================

/// Single recorded automation sample in composition/timeline frame space (`CT-03`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AutomationSample {
    pub frame: f64,
    pub value: f32,
}

/// Real-time parameter automation recorder with Ramer-Douglas-Peucker simplification (`CT-03` / `A57`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AutomationRecorder {
    pub armed: bool,
    pub target_effect_id: u64,
    pub target_path: String,
    pub samples: Vec<AutomationSample>,
}

impl AutomationRecorder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Arm recording for a specific `(effect_id, path)` target and clear any previous buffer.
    pub fn start(&mut self, effect_id: u64, path: impl Into<String>) {
        self.armed = true;
        self.target_effect_id = effect_id;
        self.target_path = path.into();
        self.samples.clear();
    }

    /// Record a live `(frame, value)` sample while armed.
    /// Ignores non-finite inputs and replaces any existing sample at the same frame.
    pub fn record(&mut self, frame: f64, value: f32) {
        if !self.armed || !frame.is_finite() || !value.is_finite() {
            return;
        }
        // Fast path for sequential playback/scrubbing: check last sample first.
        if let Some(last) = self.samples.last_mut() {
            if (last.frame - frame).abs() < 1e-6 {
                last.frame = frame;
                last.value = value;
                return;
            }
        }
        if let Some(existing) = self
            .samples
            .iter_mut()
            .find(|s| (s.frame - frame).abs() < 1e-6)
        {
            existing.frame = frame;
            existing.value = value;
            return;
        }
        self.samples.push(AutomationSample { frame, value });
    }

    /// Disarm recording and discard buffered samples without baking.
    pub fn cancel(&mut self) {
        self.armed = false;
        self.samples.clear();
    }

    /// Stop recording and bake samples into simplified `crate::animation::CurveKey` keyframes
    /// using iterative Ramer-Douglas-Peucker simplification within vertical error `tolerance`.
    ///
    /// Guarantees that start/end points and every salient inflection point are preserved so the
    /// baked `KeyInterp::Linear` curve deviates by at most `tolerance` at every recorded sample.
    pub fn stop_and_bake(&mut self, tolerance: f32) -> Vec<CurveKey> {
        self.armed = false;
        let mut pts = std::mem::take(&mut self.samples);
        if pts.is_empty() {
            return Vec::new();
        }

        // Stable sort by frame ascending and deduplicate any near-identical frames (keeping latest).
        pts.sort_by(|a, b| {
            a.frame
                .partial_cmp(&b.frame)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut deduped: Vec<AutomationSample> = Vec::with_capacity(pts.len());
        for s in pts {
            if let Some(last) = deduped.last_mut() {
                if (last.frame - s.frame).abs() < 1e-6 {
                    *last = s;
                    continue;
                }
            }
            deduped.push(s);
        }

        let eps = if tolerance.is_finite() && tolerance >= 0.0 {
            tolerance as f64
        } else {
            0.0
        };

        let n = deduped.len();
        if n <= 2 || eps == 0.0 {
            return deduped
                .into_iter()
                .map(|s| CurveKey {
                    frame: s.frame,
                    value: s.value as f64,
                    interp: KeyInterp::Linear,
                    ..CurveKey::default()
                })
                .collect();
        }

        // Iterative Ramer-Douglas-Peucker (stack-safe for long recordings).
        // Vertical interpolation error measures exact max deviation of the resulting Linear curve.
        let mut keep = vec![false; n];
        keep[0] = true;
        keep[n - 1] = true;

        let mut stack: Vec<(usize, usize)> = vec![(0, n - 1)];
        while let Some((start, end)) = stack.pop() {
            if end <= start + 1 {
                continue;
            }
            let f0 = deduped[start].frame;
            let v0 = deduped[start].value as f64;
            let f1 = deduped[end].frame;
            let v1 = deduped[end].value as f64;
            let df = f1 - f0;

            let mut max_err = -1.0f64;
            let mut max_idx = start;
            for (idx, sample) in deduped.iter().enumerate().take(end).skip(start + 1) {
                let t = if df.abs() > 1e-12 {
                    (sample.frame - f0) / df
                } else {
                    0.0
                };
                let interp_v = v0 + (v1 - v0) * t;
                let err = ((sample.value as f64) - interp_v).abs();
                if err > max_err {
                    max_err = err;
                    max_idx = idx;
                }
            }

            if max_err > eps && max_idx > start && max_idx < end {
                keep[max_idx] = true;
                stack.push((start, max_idx));
                stack.push((max_idx, end));
            }
        }

        deduped
            .into_iter()
            .enumerate()
            .filter_map(|(i, s)| {
                if keep[i] {
                    Some(CurveKey {
                        frame: s.frame,
                        value: s.value as f64,
                        interp: KeyInterp::Linear,
                        ..CurveKey::default()
                    })
                } else {
                    None
                }
            })
            .collect()
    }
}

/// Convert baked `CurveKey`s to legacy integer-frame `crate::keyframes::Keyframe` structs if needed.
pub fn curve_keys_to_legacy_keyframes(keys: &[CurveKey]) -> Vec<Keyframe> {
    keys.iter()
        .map(|k| Keyframe {
            frame: k.frame.max(0.0).round() as u32,
            value: k.value as f32,
            easing: match k.interp {
                KeyInterp::Hold => Easing::Step,
                KeyInterp::Linear => Easing::Linear,
                KeyInterp::EaseIn => Easing::EaseIn,
                KeyInterp::EaseOut => Easing::EaseOut,
                KeyInterp::EaseInOut => Easing::EaseInOut,
                KeyInterp::Bezier => Easing::Bezier,
            },
            bezier: [
                k.out_tx as f32,
                k.out_ty as f32,
                k.in_tx as f32,
                k.in_ty as f32,
            ],
        })
        .collect()
}

// ============================================================================
// 5. Opt-In Live UDP OSC Listener, Raw Linux MIDI Parser & Learn Mode
//    (SYN-039 / CT-05 / A58)
// ============================================================================

/// Maximum buffered incoming OSC/MIDI messages retained before evicting oldest entries.
pub const CONTROLLER_QUEUE_CAP: usize = 256;

/// Armed MIDI/OSC learn binding target (`CT-05`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearnTarget {
    pub effect_id: u64,
    pub param_id: String,
    pub out_min: f32,
    pub out_max: f32,
}

/// Pure-Rust MIDI 3-byte message parser converting CC (`0xB0..=0xBF`) and NoteOn (`0x90..=0x9F`)
/// messages into unified `OscMessage` events (`SYN-039` / `CT-05`).
///
/// - CC (`0xB0..=0xBF`): `/midi/ch{ch}/cc/{cc}` with `[val / 127.0]` (`ch` in `1..=16`)
/// - NoteOn (`0x90..=0x9F`): `/midi/ch{ch}/note/{note}` with `[vel / 127.0]` (`ch` in `1..=16`)
///
/// Handles MIDI running status, interspersed System Real-Time bytes (`0xF8..=0xFF`), SysEx blocks
/// (`0xF0..=0xF7`), 1-byte and 2-byte status messages, and truncated input without ever panicking.
pub fn parse_midi_bytes(bytes: &[u8]) -> Vec<OscMessage> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut running_status: u8 = 0;
    let mut in_sysex = false;

    while i < bytes.len() {
        let b = bytes[i];

        // System Real-Time (0xF8..=0xFF) are 1-byte messages that do not disturb running status or SysEx.
        if b >= 0xF8 {
            i += 1;
            continue;
        }

        if in_sysex {
            if b == 0xF7 {
                in_sysex = false;
                i += 1;
            } else if (b & 0x80) != 0 {
                // Any non-realtime status byte aborts SysEx; re-evaluate on next iteration.
                in_sysex = false;
            } else {
                i += 1;
            }
            continue;
        }

        let status = if (b & 0x80) != 0 {
            i += 1;
            if b == 0xF0 {
                in_sysex = true;
                running_status = 0;
                continue;
            }
            if b >= 0xF0 {
                running_status = 0;
                match b {
                    0xF1 | 0xF3 => {
                        if i < bytes.len() && (bytes[i] & 0x80) == 0 {
                            i += 1;
                        }
                    }
                    0xF2 => {
                        for _ in 0..2 {
                            if i < bytes.len() && (bytes[i] & 0x80) == 0 {
                                i += 1;
                            }
                        }
                    }
                    _ => {}
                }
                continue;
            }
            running_status = b;
            b
        } else if running_status != 0 {
            running_status
        } else {
            // Stray data byte before any status byte.
            i += 1;
            continue;
        };

        let msg_type = status & 0xF0;
        let expected_data = match msg_type {
            0xC0 | 0xD0 => 1usize,
            0x80 | 0x90 | 0xA0 | 0xB0 | 0xE0 => 2usize,
            _ => 0usize,
        };

        if expected_data == 1 {
            if i < bytes.len() && (bytes[i] & 0x80) == 0 {
                i += 1;
            } else if i >= bytes.len() {
                break;
            }
        } else if expected_data == 2 {
            let mut data = [0u8; 2];
            let mut got = 0usize;
            while i < bytes.len() && got < 2 {
                let db = bytes[i];
                if db >= 0xF8 {
                    i += 1;
                    continue;
                }
                if (db & 0x80) != 0 {
                    break;
                }
                data[got] = db & 0x7F;
                got += 1;
                i += 1;
            }
            if got < 2 {
                if i >= bytes.len() {
                    break;
                }
                continue;
            }
            let ch = (status & 0x0F) + 1;
            match msg_type {
                0xB0 => {
                    let cc = data[0];
                    let val = (data[1] as f32) / 127.0;
                    out.push(OscMessage {
                        address: format!("/midi/ch{ch}/cc/{cc}"),
                        args: vec![val],
                    });
                }
                0x90 => {
                    let note = data[0];
                    let vel = (data[1] as f32) / 127.0;
                    out.push(OscMessage {
                        address: format!("/midi/ch{ch}/note/{note}"),
                        args: vec![vel],
                    });
                }
                _ => {}
            }
        }
    }

    out
}

/// Safely discover raw MIDI character devices on Linux (`/dev/snd/midi*` and `/dev/midi*`).
/// Returns an empty `Vec` cleanly if none exist; never panics (`A58`).
pub fn enumerate_midi_devices() -> Vec<String> {
    #[cfg(target_os = "linux")]
    {
        let mut devices = Vec::new();
        for (dir, prefix) in [("/dev/snd", "midi"), ("/dev", "midi")] {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let fname = entry.file_name();
                    if let Some(name) = fname.to_str() {
                        if name.starts_with(prefix) {
                            devices.push(format!("{dir}/{name}"));
                        }
                    }
                }
            }
        }
        devices.sort();
        devices.dedup();
        devices
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
    }
}

fn push_bounded(queue: &Arc<Mutex<VecDeque<OscMessage>>>, msg: OscMessage) {
    if let Ok(mut q) = queue.lock() {
        while q.len() >= CONTROLLER_QUEUE_CAP {
            q.pop_front();
        }
        q.push_back(msg);
    }
}

/// Opt-in live controller hub combining UDP OSC listener, raw Linux MIDI reader, and learn mode
/// (`SYN-039` / `CT-05` / `A58`).
///
/// Starts completely inactive — no sockets or device files are opened until `start_osc(...)` or
/// `start_midi(...)` is explicitly invoked.
pub struct LiveControllerHub {
    pub learn_active: bool,
    pub learn_target: Option<LearnTarget>,
    queue: Arc<Mutex<VecDeque<OscMessage>>>,
    osc_stop: Arc<AtomicBool>,
    osc_running: Arc<AtomicBool>,
    osc_worker: Option<JoinHandle<()>>,
    osc_bound_addr: Option<String>,
    midi_stop: Arc<AtomicBool>,
    midi_running: Arc<AtomicBool>,
    midi_worker: Option<JoinHandle<()>>,
    last_err: Arc<Mutex<String>>,
}

impl Default for LiveControllerHub {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveControllerHub {
    /// Construct an idle `LiveControllerHub` with zero open sockets or device handles (`A58`).
    pub fn new() -> Self {
        Self {
            learn_active: false,
            learn_target: None,
            queue: Arc::new(Mutex::new(VecDeque::with_capacity(64))),
            osc_stop: Arc::new(AtomicBool::new(false)),
            osc_running: Arc::new(AtomicBool::new(false)),
            osc_worker: None,
            osc_bound_addr: None,
            midi_stop: Arc::new(AtomicBool::new(false)),
            midi_running: Arc::new(AtomicBool::new(false)),
            midi_worker: None,
            last_err: Arc::new(Mutex::new(String::new())),
        }
    }

    /// Explicitly opt in to listening for incoming UDP OSC 1.0 packets on `bind_addr` (e.g. `"127.0.0.1:9000"`).
    pub fn start_osc(&mut self, bind_addr: &str) -> Result<(), String> {
        let addr = bind_addr.trim();
        if addr.is_empty() {
            return Err("OSC bind address cannot be empty".to_string());
        }
        self.stop_osc();

        let socket = UdpSocket::bind(addr)
            .map_err(|e| format!("Failed to bind UDP OSC socket on '{addr}': {e}"))?;
        socket
            .set_read_timeout(Some(Duration::from_millis(25)))
            .map_err(|e| format!("Failed to configure OSC socket timeout: {e}"))?;
        let local_addr = socket
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| addr.to_string());

        self.osc_stop.store(false, Ordering::Release);
        self.osc_running.store(true, Ordering::Release);
        self.osc_bound_addr = Some(local_addr);

        let stop = Arc::clone(&self.osc_stop);
        let running = Arc::clone(&self.osc_running);
        let queue = Arc::clone(&self.queue);
        let err_slot = Arc::clone(&self.last_err);

        let handle = thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while !stop.load(Ordering::Acquire) {
                match socket.recv_from(&mut buf) {
                    Ok((n, _peer)) => {
                        if n > 0 {
                            if let Ok(msg) = decode_osc_packet(&buf[..n]) {
                                push_bounded(&queue, msg);
                            }
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                        ) =>
                    {
                        continue;
                    }
                    Err(e) => {
                        if !stop.load(Ordering::Acquire) {
                            if let Ok(mut g) = err_slot.lock() {
                                *g = format!("OSC listener error: {e}");
                            }
                        }
                        break;
                    }
                }
            }
            running.store(false, Ordering::Release);
        });

        self.osc_worker = Some(handle);
        Ok(())
    }

    /// Stop the background UDP OSC listener thread and close the socket cleanly.
    pub fn stop_osc(&mut self) {
        self.osc_stop.store(true, Ordering::Release);
        if let Some(handle) = self.osc_worker.take() {
            let _ = handle.join();
        }
        self.osc_running.store(false, Ordering::Release);
        self.osc_bound_addr = None;
    }

    pub fn is_osc_running(&self) -> bool {
        self.osc_running.load(Ordering::Acquire)
    }

    pub fn osc_local_addr(&self) -> Option<&str> {
        self.osc_bound_addr.as_deref()
    }

    /// Explicitly opt in to reading raw MIDI bytes from a Linux MIDI character device (e.g. `/dev/snd/midiC1D0`).
    pub fn start_midi(&mut self, device_path: &str) -> Result<(), String> {
        let path = device_path.trim();
        if path.is_empty() || path.starts_with('-') || path.contains('\0') {
            return Err(format!("Invalid MIDI device path: '{path}'"));
        }
        if !Path::new(path).exists() {
            return Err(format!("MIDI device not found: '{path}'"));
        }
        self.stop_midi();

        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(all(
            target_os = "linux",
            any(
                target_arch = "x86_64",
                target_arch = "aarch64",
                target_arch = "x86",
                target_arch = "arm",
                target_arch = "riscv64"
            )
        ))]
        {
            use std::os::unix::fs::OpenOptionsExt;
            const LINUX_O_NONBLOCK: i32 = 0o4000;
            opts.custom_flags(LINUX_O_NONBLOCK);
        }

        let mut file = opts
            .open(path)
            .map_err(|e| format!("Failed to open MIDI device '{path}': {e}"))?;

        self.midi_stop.store(false, Ordering::Release);
        self.midi_running.store(true, Ordering::Release);

        let stop = Arc::clone(&self.midi_stop);
        let running = Arc::clone(&self.midi_running);
        let queue = Arc::clone(&self.queue);
        let err_slot = Arc::clone(&self.last_err);

        let handle = thread::spawn(move || {
            let mut buf = [0u8; 256];
            // Persistent stateful MIDI stream decoder so 3-byte messages split across O_NONBLOCK read()s are never lost.
            let mut running_status: u8 = 0;
            let mut in_sysex = false;
            let mut data_buf = [0u8; 2];
            let mut data_len: usize = 0;
            let mut need_len: usize = 0;
            while !stop.load(Ordering::Acquire) {
                match file.read(&mut buf) {
                    Ok(0) => {
                        // Device disconnected / EOF
                        break;
                    }
                    Ok(n) => {
                        for &b in &buf[..n] {
                            if b >= 0xF8 {
                                // Single-byte System Real-Time messages can interleave anywhere without disturbing running status.
                                continue;
                            }
                            if b == 0xF0 {
                                in_sysex = true;
                                running_status = 0;
                                data_len = 0;
                                need_len = 0;
                                continue;
                            }
                            if b == 0xF7 {
                                in_sysex = false;
                                continue;
                            }
                            if in_sysex {
                                if b >= 0x80 {
                                    in_sysex = false;
                                } else {
                                    continue;
                                }
                            }
                            if b >= 0x80 {
                                data_len = 0;
                                if b >= 0xF0 {
                                    running_status = 0;
                                    need_len = match b {
                                        0xF1 | 0xF3 => 1,
                                        0xF2 => 2,
                                        _ => 0,
                                    };
                                } else {
                                    running_status = b;
                                    need_len = match b & 0xF0 {
                                        0xC0 | 0xD0 => 1,
                                        _ => 2,
                                    };
                                }
                                continue;
                            }
                            if need_len == 0 {
                                continue;
                            }
                            data_buf[data_len] = b & 0x7F;
                            data_len += 1;
                            if data_len >= need_len {
                                if running_status != 0 && need_len == 2 {
                                    let frame = [running_status, data_buf[0], data_buf[1]];
                                    for msg in parse_midi_bytes(&frame) {
                                        push_bounded(&queue, msg);
                                    }
                                }
                                data_len = 0;
                                if running_status == 0 {
                                    need_len = 0;
                                }
                            }
                        }
                    }
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                        thread::sleep(Duration::from_millis(8));
                    }
                    Err(e) => {
                        if !stop.load(Ordering::Acquire) {
                            if let Ok(mut g) = err_slot.lock() {
                                *g = format!("MIDI device disconnected: {e}");
                            }
                        }
                        break;
                    }
                }
            }
            running.store(false, Ordering::Release);
        });

        self.midi_worker = Some(handle);
        Ok(())
    }

    /// Stop the background raw MIDI listener thread and close the device handle cleanly.
    pub fn stop_midi(&mut self) {
        self.midi_stop.store(true, Ordering::Release);
        if let Some(handle) = self.midi_worker.take() {
            let _ = handle.join();
        }
        self.midi_running.store(false, Ordering::Release);
    }

    pub fn is_midi_running(&self) -> bool {
        self.midi_running.load(Ordering::Acquire)
    }

    pub fn last_error(&self) -> String {
        self.last_err
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Arm controller learn mode so the next incoming OSC or MIDI message auto-binds to
    /// `(effect_id, param_id)` scaled across `[out_min, out_max]`.
    pub fn arm_learn(
        &mut self,
        effect_id: u64,
        param_id: impl Into<String>,
        out_min: f32,
        out_max: f32,
    ) {
        self.learn_active = true;
        self.learn_target = Some(LearnTarget {
            effect_id,
            param_id: param_id.into(),
            out_min: if out_min.is_finite() { out_min } else { 0.0 },
            out_max: if out_max.is_finite() { out_max } else { 1.0 },
        });
    }

    /// Disarm controller learn mode without modifying mappings.
    pub fn cancel_learn(&mut self) {
        self.learn_active = false;
        self.learn_target = None;
    }

    /// Push a synthetic or externally decoded OSC/MIDI message into the bounded queue (cap 256).
    pub fn push_message(&self, msg: OscMessage) {
        push_bounded(&self.queue, msg);
    }

    /// Drain all queued OSC/MIDI messages, auto-bind the first message if `learn_active` is armed,
    /// and apply every mapped message onto `effects` via `SceneBank::apply_osc`.
    pub fn poll_and_apply(
        &mut self,
        bank: &mut SceneBank,
        effects: &mut [EffectLayer],
    ) -> Vec<OscMessage> {
        let drained: Vec<OscMessage> = match self.queue.lock() {
            Ok(mut q) => q.drain(..).collect(),
            Err(_) => Vec::new(),
        };

        for msg in &drained {
            if self.learn_active {
                if let Some(target) = self.learn_target.take() {
                    // Replace any prior binding on the same (effect_id, param_id) cleanly.
                    bank.osc_mappings.retain(|m| {
                        !(m.effect_id == target.effect_id && m.param_id == target.param_id)
                    });
                    bank.osc_mappings.push(OscParamMapping {
                        address: msg.address.clone(),
                        arg_index: 0,
                        effect_id: target.effect_id,
                        param_id: target.param_id,
                        out_min: target.out_min,
                        out_max: target.out_max,
                    });
                    self.learn_active = false;
                }
            }
            let _ = bank.apply_osc(msg, effects);
        }

        drained
    }
}

impl Drop for LiveControllerHub {
    fn drop(&mut self) {
        self.stop_osc();
        self.stop_midi();
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nle::EffectKind;

    #[test]
    fn a58_enumeration_and_capture_validation_never_panic() {
        let _cams = enumerate_capture_devices();
        let _midis = enumerate_midi_devices();

        // Capture manager and controller hub start completely idle (A58).
        let mgr = LiveCaptureManager::new();
        assert!(!mgr.is_active());
        assert!(!mgr.is_connected());

        let hub = LiveControllerHub::new();
        assert!(!hub.is_osc_running());
        assert!(!hub.is_midi_running());
        assert!(!hub.learn_active);

        // Reject flag-injection and invalid capture device inputs cleanly.
        assert!(LiveCaptureSession::start("-i", 640, 480, 30.0, None).is_err());
        assert!(LiveCaptureSession::start("", 640, 480, 30.0, None).is_err());
        assert!(LiveCaptureSession::start("/dev/video_nonexistent_9999", 640, 480, 30.0, None).is_err());
        assert!(LiveCaptureSession::start("http://example.com/stream", 640, 480, 30.0, None).is_err());
    }

    #[test]
    fn io03_shared_frame_atomic_roundtrip_and_validation() {
        let test_path = std::env::temp_dir().join(format!(
            "undithered_test_monitor_{}.rgba",
            std::process::id()
        ));
        let mut pub_io = SharedFramePublisher::new(&test_path);

        let rgba = vec![10u8, 20, 30, 255, 40, 50, 60, 128, 70, 80, 90, 255, 1, 2, 3, 4];
        let seq1 = pub_io.publish(&rgba, 2, 2).expect("publish 2x2 frame");
        assert_eq!(seq1, 1);

        let (seq, w, h, pixels) = read_shared_frame(&test_path).expect("read shared frame");
        assert_eq!(seq, 1);
        assert_eq!((w, h), (2, 2));
        assert_eq!(pixels, rgba);

        // Dimension mismatch must fail cleanly.
        assert!(pub_io.publish(&rgba, 4, 4).is_err());

        // Second publish increments seq atomically.
        let seq2 = pub_io.publish(&rgba, 2, 2).expect("publish second frame");
        assert_eq!(seq2, 2);
        let (rseq, _, _, _) = read_shared_frame(&test_path).expect("read second frame");
        assert_eq!(rseq, 2);

        pub_io.clear();
        assert!(!test_path.exists());
    }

    #[test]
    fn io05_cue_show_runner_smoothstep_morph_and_auto_follow() {
        let mut p0 = HashMap::new();
        p0.insert("1.gain".to_string(), 0.0);
        let mut p1 = HashMap::new();
        p1.insert("1.gain".to_string(), 10.0);
        let mut p2 = HashMap::new();
        p2.insert("1.gain".to_string(), 20.0);

        let mut runner = CueShowRunner::new(vec![
            CueEntry {
                id: "c0".into(),
                name: "Intro".into(),
                snapshot: SceneSnapshot { id: "s0".into(), name: "S0".into(), params: p0 },
                transition_sec: 0.0,
                auto_follow_sec: Some(1.0),
            },
            CueEntry {
                id: "c1".into(),
                name: "Drop".into(),
                snapshot: SceneSnapshot { id: "s1".into(), name: "S1".into(), params: p1 },
                transition_sec: 2.0,
                auto_follow_sec: None,
            },
            CueEntry {
                id: "c2".into(),
                name: "Outro".into(),
                snapshot: SceneSnapshot { id: "s2".into(), name: "S2".into(), params: p2 },
                transition_sec: 1.0,
                auto_follow_sec: None,
            },
        ]);

        assert!(runner.next_cue());
        assert_eq!(runner.active_idx, Some(0));

        // Hold 0.5s inside cue 0 (< 1.0s auto-follow).
        let out = runner.advance(0.5).unwrap();
        assert!((out["1.gain"] - 0.0).abs() < 1e-5);
        assert_eq!(runner.active_idx, Some(0));

        // Advance another 1.0s -> 0.5s finishes cue 0 hold, 0.5s enters cue 1 (2.0s transition => raw t = 0.25).
        // smoothstep(0.25) = 0.25^2 * (3 - 0.5) = 0.15625 => gain = 1.5625.
        let out = runner.advance(1.0).unwrap();
        assert_eq!(runner.active_idx, Some(1));
        assert!((out["1.gain"] - 1.5625).abs() < 1e-4);

        // Advance 0.5s more => raw t = 0.5 => smoothstep(0.5) = 0.5 => gain = 5.0.
        let out = runner.advance(0.5).unwrap();
        assert!((out["1.gain"] - 5.0).abs() < 1e-4);

        // Prev cue steps back to 0 cleanly.
        assert!(runner.prev_cue());
        assert_eq!(runner.active_idx, Some(0));
    }

    #[test]
    fn ct03_automation_recorder_rdp_simplification() {
        let mut rec = AutomationRecorder::new();
        rec.start(7, "gain");

        // Linear ramp up from frame 0..=10 (0.0 -> 1.0), then ramp down 10..=20 (1.0 -> 0.0).
        for f in 0..=10 {
            rec.record(f as f64, (f as f32) * 0.1);
        }
        // Duplicate frame overwrite + non-finite guards.
        rec.record(10.0, 1.0);
        rec.record(f64::NAN, 0.5);
        rec.record(12.0, f32::INFINITY);
        for f in 11..=20 {
            rec.record(f as f64, ((20 - f) as f32) * 0.1);
        }

        let keys = rec.stop_and_bake(0.01);
        assert!(!rec.armed);
        // Must collapse collinear points down to exact 3 salient vertices: (0, 0), (10, 1), (20, 0).
        assert_eq!(keys.len(), 3);
        assert!((keys[0].frame - 0.0).abs() < 1e-6 && (keys[0].value - 0.0).abs() < 1e-5);
        assert!((keys[1].frame - 10.0).abs() < 1e-6 && (keys[1].value - 1.0).abs() < 1e-5);
        assert!((keys[2].frame - 20.0).abs() < 1e-6 && (keys[2].value - 0.0).abs() < 1e-5);
        assert_eq!(keys[1].interp, KeyInterp::Linear);
    }

    #[test]
    fn ct05_midi_parser_and_udp_osc_learn_mode() {
        // CC ch1 cc=74 val=127, running status cc=1 val=0, realtime 0xF8, NoteOn ch3 note=60 vel=64, truncated tail.
        let raw = [
            0xB0, 74, 127, 1, 0, 0xF8, 0xF0, 0x7E, 0x01, 0xF7, 0x92, 60, 64, 0xB0, 10,
        ];
        let msgs = parse_midi_bytes(&raw);
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0].address, "/midi/ch1/cc/74");
        assert!((msgs[0].args[0] - 1.0).abs() < 1e-5);
        assert_eq!(msgs[1].address, "/midi/ch1/cc/1");
        assert!((msgs[1].args[0] - 0.0).abs() < 1e-5);
        assert_eq!(msgs[2].address, "/midi/ch3/note/60");
        assert!((msgs[2].args[0] - (64.0 / 127.0)).abs() < 1e-5);

        // Real localhost UDP OSC + learn mode test.
        let mut hub = LiveControllerHub::new();
        hub.start_osc("127.0.0.1:0").expect("bind ephemeral UDP OSC");
        assert!(hub.is_osc_running());
        let addr = hub.osc_local_addr().unwrap().to_string();

        let mut bank = SceneBank::default();
        let mut effects = vec![EffectLayer::new(42, EffectKind::ColorGrade)];
        hub.arm_learn(42, "exposure", -2.0, 2.0);

        let sender = UdpSocket::bind("127.0.0.1:0").expect("bind sender");
        let mut pkt = b"/fader/1\0\0\0\0,f\0\0".to_vec();
        pkt.extend_from_slice(&0.75f32.to_be_bytes());
        sender.send_to(&pkt, &addr).expect("send OSC packet");

        let mut drained = Vec::new();
        for _ in 0..20 {
            drained.extend(hub.poll_and_apply(&mut bank, &mut effects));
            if !drained.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        assert_eq!(drained.len(), 1);
        assert!(!hub.learn_active);
        assert_eq!(bank.osc_mappings.len(), 1);
        assert_eq!(bank.osc_mappings[0].address, "/fader/1");
        // -2.0 + 4.0 * 0.75 = +1.0
        assert!((effects[0].params["exposure"] - 1.0).abs() < 1e-4);

        hub.stop_osc();
        assert!(!hub.is_osc_running());
    }
}
