use serde::{Deserialize, Serialize};

/// Exact rational frame rate (frames per second = num / den).
/// Example: NTSC 29.97 fps = Rate { num: 30000, den: 1001 }.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rate {
    pub num: i64,
    pub den: i64,
}

impl Default for Rate {
    fn default() -> Self {
        Self { num: 30, den: 1 }
    }
}

impl Rate {
    pub fn new(num: i64, den: i64) -> Self {
        if num <= 0 || den <= 0 {
            return Self::default();
        }
        let g = gcd_i64(num, den);
        Self {
            num: num / g,
            den: den / g,
        }
    }

    pub fn from_f64(fps: f64) -> Self {
        if !fps.is_finite() || fps <= 0.0 {
            return Self::default();
        }
        // Recognize exact broadcast NTSC fractional rates before generic rounding.
        if (fps - 23.976).abs() < 0.01 || (fps - 24000.0 / 1001.0).abs() < 0.005 {
            return Self { num: 24000, den: 1001 };
        }
        if (fps - 29.97).abs() < 0.01 || (fps - 30000.0 / 1001.0).abs() < 0.005 {
            return Self { num: 30000, den: 1001 };
        }
        if (fps - 59.94).abs() < 0.01 || (fps - 60000.0 / 1001.0).abs() < 0.005 {
            return Self { num: 60000, den: 1001 };
        }
        if (fps - fps.round()).abs() < 1e-4 {
            return Self::new(fps.round() as i64, 1);
        }
        let scaled = (fps * 1000.0).round() as i64;
        Self::new(scaled.max(1), 1000)
    }

    pub fn parse_rational(s: &str) -> Option<Self> {
        let t = s.trim();
        if let Some((a, b)) = t.split_once('/') {
            let num: i64 = a.trim().parse().ok()?;
            let den: i64 = b.trim().parse().ok()?;
            if num > 0 && den > 0 {
                return Some(Self::new(num, den));
            }
            return None;
        }
        let f: f64 = t.parse().ok()?;
        if f.is_finite() && f > 0.0 {
            Some(Self::from_f64(f))
        } else {
            None
        }
    }

    pub fn from_project(fps_rational: &str, fps: f64) -> Self {
        if let Some(r) = Self::parse_rational(fps_rational) {
            // Ensure fps_rational agrees with fps if user changed numeric fps alone
            if (r.to_f64() - fps).abs() < 0.02 {
                return r;
            }
        }
        Self::from_f64(fps)
    }

    pub fn to_f64(self) -> f64 {
        self.num as f64 / self.den.max(1) as f64
    }

    pub fn to_rational_string(self) -> String {
        format!("{}/{}", self.num, self.den)
    }

    pub fn is_drop_frame_compatible(self) -> bool {
        (self.num == 30000 && self.den == 1001) || (self.num == 60000 && self.den == 1001)
    }
}

fn gcd_i64(mut a: i64, mut b: i64) -> i64 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoundPolicy {
    Floor,
    Nearest,
    Ceil,
}

/// Rational timestamp: `seconds = ticks * base.den / base.num` (where `base` is ticks per second).
/// Uses `i128` intermediates to avoid overflow on multi-hour 48 kHz / 90 kHz clocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RationalTime {
    pub ticks: i64,
    pub rate: Rate,
}

impl RationalTime {
    pub fn from_frames(frame: i64, rate: Rate) -> Self {
        Self { ticks: frame, rate }
    }

    pub fn to_seconds(self) -> f64 {
        (self.ticks as f64) * (self.rate.den as f64) / (self.rate.num.max(1) as f64)
    }

    /// Rescale ticks from `self.rate` to `target_rate` with exact `i128` arithmetic.
    /// `new_ticks = ticks * (self.rate.den * target_rate.num) / (self.rate.num * target_rate.den)`
    pub fn rescale(self, target_rate: Rate, policy: RoundPolicy) -> RationalTime {
        let num = (self.ticks as i128)
            .saturating_mul(self.rate.den as i128)
            .saturating_mul(target_rate.num as i128);
        let den = (self.rate.num.max(1) as i128).saturating_mul(target_rate.den.max(1) as i128);
        let res = div_round_i128(num, den, policy);
        RationalTime {
            ticks: res.clamp(i64::MIN as i128, i64::MAX as i128) as i64,
            rate: target_rate,
        }
    }

    /// Exact audio sample index at the start of frame `self.ticks` for a given `sample_rate` (e.g. 48000).
    /// Example: frame 30000 at 30000/1001 fps & 48000 Hz => exactly 48,048,000 samples (1001.000000 s).
    pub fn to_audio_sample(self, sample_rate: i64, policy: RoundPolicy) -> i64 {
        self.rescale(Rate::new(sample_rate.max(1), 1), policy).ticks
    }
}

fn div_round_i128(num: i128, den: i128, policy: RoundPolicy) -> i128 {
    debug_assert!(den > 0);
    match policy {
        RoundPolicy::Floor => num.div_euclid(den),
        RoundPolicy::Ceil => {
            if num >= 0 {
                (num + den - 1) / den
            } else {
                -((-num) / den)
            }
        }
        RoundPolicy::Nearest => {
            if num >= 0 {
                (num + den / 2) / den
            } else {
                -(((-num) + den / 2) / den)
            }
        }
    }
}

/// Half-open timeline range `[start, start + duration)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeRange {
    pub start: i64,
    pub duration: i64,
}

impl TimeRange {
    pub fn new(start: i64, duration: i64) -> Self {
        Self {
            start: start.max(0),
            duration: duration.max(0),
        }
    }
    pub fn end(self) -> i64 {
        self.start + self.duration
    }
    pub fn overlaps(self, other: Self) -> bool {
        self.duration > 0 && other.duration > 0 && self.start < other.end() && other.start < self.end()
    }
    pub fn contains(self, frame: i64) -> bool {
        frame >= self.start && frame < self.end()
    }
}

/// Convert a source clip frame span `[in_frame, out_frame)` at `source_rate` with `speed`
/// into an exact project-timeline frame duration at `project_rate`.
/// If `is_image` is true, `out_frame - in_frame` is already expressed in project timeline frames.
pub fn clip_timeline_duration_rational(
    in_frame: u32,
    out_frame: u32,
    speed: f32,
    is_image: bool,
    source_rate: Rate,
    project_rate: Rate,
) -> u32 {
    let src_len = out_frame.saturating_sub(in_frame).max(1);
    let spd = (speed as f64).clamp(0.1, 16.0);
    if is_image {
        return ((src_len as f64) / spd).round().max(1.0) as u32;
    }
    // source_seconds = src_len * source_rate.den / source_rate.num
    // project_frames = source_seconds * project_rate.num / (project_rate.den * speed)
    let src_time = RationalTime::from_frames(src_len as i64, source_rate);
    let proj_at_1x = src_time.rescale(project_rate, RoundPolicy::Nearest).ticks.max(1);
    if (spd - 1.0).abs() < 1e-6 {
        proj_at_1x as u32
    } else {
        let exact = (src_time.to_seconds() / spd) * project_rate.to_f64();
        exact.round().max(1.0) as u32
    }
}

/// Map a project timeline frame `timeline_frame` to the source media frame index and source time (s),
/// supporting mixed CFR rates, VFR presentation timestamp tables (`pts_table`), nonzero `source_start_pts`,
/// speed multipliers, reverse playback, and explicit `freeze_frame`.
///
/// Returns `Some((source_frame_idx, source_time_sec, rel_frame, timeline_dur))`.
#[allow(clippy::too_many_arguments)]
pub fn map_timeline_to_source_frame(
    timeline_frame: u32,
    timeline_start: u32,
    in_frame: u32,
    out_frame: u32,
    source_frames: u32,
    speed: f32,
    reverse: bool,
    is_image: bool,
    freeze_frame: Option<u32>,
    source_rate: Rate,
    project_rate: Rate,
    source_start_pts: f64,
    pts_table: &[f64],
) -> Option<(u32, f64, u32, u32)> {
    let dur = clip_timeline_duration_rational(in_frame, out_frame, speed, is_image, source_rate, project_rate);
    if timeline_frame < timeline_start || timeline_frame >= timeline_start.saturating_add(dur) {
        return None;
    }
    let rel = timeline_frame - timeline_start;
    if is_image {
        let t_sec = RationalTime::from_frames(rel as i64, project_rate).to_seconds();
        return Some((0, t_sec, rel, dur));
    }
    if let Some(ff) = freeze_frame {
        let clamped = ff.min(source_frames.saturating_sub(1));
        let pts = pts_table
            .get(clamped as usize)
            .copied()
            .unwrap_or_else(|| source_start_pts + RationalTime::from_frames(clamped as i64, source_rate).to_seconds());
        return Some((clamped, pts, rel, dur));
    }

    let spd = (speed as f64).clamp(0.1, 16.0);
    let max_src = source_frames.saturating_sub(1);
    let eff_out = out_frame.min(source_frames).max(in_frame.saturating_add(1));

    // VFR path when an explicit sorted presentation-timestamp table is available.
    if !pts_table.is_empty() {
        let in_idx = (in_frame as usize).min(pts_table.len() - 1);
        let out_idx = (eff_out.saturating_sub(1) as usize).min(pts_table.len() - 1);
        let t_in = pts_table[in_idx];
        let t_out = pts_table[out_idx];
        let rel_sec = RationalTime::from_frames(rel as i64, project_rate).to_seconds() * spd;
        let target_pts = if reverse {
            (t_out - rel_sec).clamp(t_in, t_out)
        } else {
            (t_in + rel_sec).clamp(t_in, t_out)
        };
        // Find largest i where pts_table[i] <= target_pts + 1e-6 (interval [pts_i, pts_{i+1}))
        let pos = pts_table.partition_point(|&p| p <= target_pts + 1e-6);
        let idx = pos.saturating_sub(1).clamp(in_idx, out_idx);
        return Some((idx as u32, pts_table[idx], rel, dur));
    }

    // Exact rational CFR path: map project-relative frame -> source offset using i128 when speed == 1.0
    let max_off = eff_out.saturating_sub(in_frame).saturating_sub(1);
    let off = if (spd - 1.0).abs() < 1e-6 {
        let rel_rt = RationalTime::from_frames(rel as i64, project_rate);
        rel_rt.rescale(source_rate, RoundPolicy::Floor).ticks.max(0) as u32
    } else {
        let rel_sec = RationalTime::from_frames(rel as i64, project_rate).to_seconds() * spd;
        (rel_sec * source_rate.to_f64() + 1e-9).floor().max(0.0) as u32
    }
    .min(max_off);

    let src_f = if reverse {
        eff_out.saturating_sub(1).saturating_sub(off)
    } else {
        in_frame.saturating_add(off)
    }
    .min(max_src);

    let src_pts = source_start_pts + RationalTime::from_frames(src_f as i64, source_rate).to_seconds();
    Some((src_f, src_pts, rel, dur))
}

/// Format SMPTE timecode:
/// - Non-drop-frame: `HH:MM:SS:FF`
/// - Drop-frame (for 30000/1001 and 60000/1001): `HH:MM:SS;FF` (standard SMPTE 12M drop-frame label math;
///   drops frame labels 0..1 (or 0..3 at 59.94) at every minute except every 10th minute, never dropping frames).
pub fn format_smpte_timecode(frame: u64, rate: Rate, drop_frame: bool) -> String {
    let nominal_fps = rate.to_f64().round().max(1.0) as u64;
    if drop_frame && rate.is_drop_frame_compatible() {
        let drop_frames: u64 = if nominal_fps >= 50 { 4 } else { 2 };
        let frames_per_hour = nominal_fps * 3600 - drop_frames * 54;
        let frames_per_10min = nominal_fps * 600 - drop_frames * 9;
        let frames_per_min = nominal_fps * 60 - drop_frames;

        let mut f = frame;
        let hours = f / frames_per_hour;
        f %= frames_per_hour;
        let ten_mins = f / frames_per_10min;
        f %= frames_per_10min;

        let extra_mins = if f >= nominal_fps * 60 {
            let rem = f - nominal_fps * 60;
            1 + rem / frames_per_min
        } else {
            0
        };
        let total_dropped = drop_frames * (ten_mins * 9 + extra_mins);
        let display_frame = frame + total_dropped;
        let ff = display_frame % nominal_fps;
        let total_secs = display_frame / nominal_fps;
        let ss = total_secs % 60;
        let mm = (total_secs / 60) % 60;
        let hh = hours % 24;
        return format!("{hh:02}:{mm:02}:{ss:02};{ff:02}");
    }

    let ff = frame % nominal_fps;
    let total_secs = frame / nominal_fps;
    let ss = total_secs % 60;
    let mm = (total_secs / 60) % 60;
    let hh = total_secs / 3600;
    format!("{hh:02}:{mm:02}:{ss:02}:{ff:02}")
}

/// Parse `HH:MM:SS:FF`, `HH:MM:SS;FF`, `MM:SS:FF`, or plain integer frame number into frame index.
pub fn parse_smpte_timecode(input: &str, rate: Rate) -> Option<u64> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(raw_frame) = s.parse::<u64>() {
        return Some(raw_frame);
    }
    let drop_frame = s.contains(';') && rate.is_drop_frame_compatible();
    let parts: Vec<u64> = s
        .split([':', ';'])
        .map(|p| p.trim().parse::<u64>())
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let (hh, mm, ss, ff) = match parts.as_slice() {
        [m, sec, f] => (0, *m, *sec, *f),
        [h, m, sec, f] => (*h, *m, *sec, *f),
        _ => return None,
    };
    let nominal_fps = rate.to_f64().round().max(1.0) as u64;
    if mm >= 60 || ss >= 60 || ff >= nominal_fps {
        return None;
    }
    let total_minutes = hh * 60 + mm;
    if drop_frame {
        let drop_frames: u64 = if nominal_fps >= 50 { 4 } else { 2 };
        if mm % 10 != 0 && ss == 0 && ff < drop_frames {
            return None; // Invalid dropped label
        }
        let dropped = drop_frames * (total_minutes - total_minutes / 10);
        let display_frames = ((hh * 3600 + mm * 60 + ss) * nominal_fps) + ff;
        Some(display_frames.saturating_sub(dropped))
    } else {
        Some(((hh * 3600 + mm * 60 + ss) * nominal_fps) + ff)
    }
}
