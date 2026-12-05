// SPDX-License-Identifier: GPL-3.0-or-later
//! Pure deterministic event engine, discrete envelopes, procedural triggers,
//! failure/recovery stage sequencing, audio/beat/MIDI/OSC bindings, and baking (`G-003`, `G-011`, `G-027`, §4).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::settings::{FailureStage, GlitchGroup, TimingMode};
use super::{euclid_mod, floor_div, hash32, mix_hash, unit_f32};
use crate::audio::AudioAnalysisFrame;

pub const MAX_CANDIDATE_SLOTS: i64 = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerMode {
    Authored,
    OneShot,
    Periodic,
    Random,
    Cluster,
    Markers,
    BpmBeat,
    AudioTransient,
    ThresholdMotion,
    Transition,
    MidiOsc,
}

impl Default for TriggerMode {
    fn default() -> Self {
        Self::Authored
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvelopeEasing {
    Linear,
    Smoothstep,
    ExpIn,
    ExpOut,
    Stepped,
    EndpointZero,
}

impl Default for EnvelopeEasing {
    fn default() -> Self {
        Self::Linear
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlapMode {
    Max,
    Add,
    Multiply,
    Priority,
    WeightedBlend,
}

impl Default for OverlapMode {
    fn default() -> Self {
        Self::Max
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventOutputField {
    Energy,
    Coverage,
    Progress,
    SourceVisibility,
    ResidualGain,
    StateIndex,
}

impl Default for EventOutputField {
    fn default() -> Self {
        Self::Energy
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingCombine {
    Multiply,
    Add,
    Replace,
    Max,
}

impl Default for BindingCombine {
    fn default() -> Self {
        Self::Multiply
    }
}

/// Immutable authored or generated event record with half-open interval `[start_frame, start_frame + duration)` (§4.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlitchEvent {
    pub id: String,
    pub name: String,
    pub start_frame: i64,
    pub duration: u32,
    pub attack: u32,
    pub release: u32,
    pub peak: f32,
    pub easing: EnvelopeEasing,
    pub seed: u32,
    pub muted: bool,
    pub color: [u8; 3],
    /// Optional per-event payload values (e.g. stepped band center_y or coverage override).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub overrides: HashMap<String, f32>,
}

impl Default for GlitchEvent {
    fn default() -> Self {
        Self {
            id: "evt_01".into(),
            name: "Burst".into(),
            start_frame: 0,
            duration: 6,
            attack: 1,
            release: 2,
            peak: 1.0,
            easing: EnvelopeEasing::Linear,
            seed: 1,
            muted: false,
            color: [36, 221, 235],
            overrides: HashMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EventBinding {
    pub module_id: String,
    pub property: String,
    pub source: EventOutputField,
    pub combine: BindingCombine,
    pub out_min: f32,
    pub out_max: f32,
    pub weight: f32,
    /// Inactive value when no event is active (`1.0` for SourceGate visibility, `0.0` for corruption!).
    pub inactive_value: f32,
}

impl Default for EventBinding {
    fn default() -> Self {
        Self {
            module_id: String::new(),
            property: "amount".into(),
            source: EventOutputField::Energy,
            combine: BindingCombine::Multiply,
            out_min: 0.0,
            out_max: 1.0,
            weight: 1.0,
            inactive_value: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EventTrack {
    pub id: String,
    pub name: String,
    pub mode: TriggerMode,
    pub enabled: bool,
    pub solo: bool,
    pub muted: bool,
    pub overlap: OverlapMode,
    pub add_cap: f32,
    pub seed: u32,
    /// Procedural generator parameters
    pub interval_frames: u32,
    pub phase_frames: i64,
    pub probability: f32,
    pub min_duration: u32,
    pub max_duration: u32,
    pub default_attack: u32,
    pub default_release: u32,
    pub default_peak: f32,
    pub easing: EnvelopeEasing,
    pub cluster_children: u32,
    pub cluster_spread_frames: u32,
    /// BPM / Beat trigger parameters
    pub bpm: f64,
    pub beats_per_trigger: f64,
    /// Audio transient / motion threshold parameters
    pub threshold: f32,
    pub hysteresis: f32,
    pub cooldown_frames: u32,
    /// Authored or baked events
    pub events: Vec<GlitchEvent>,
    /// Parameter bindings driven by this track
    pub bindings: Vec<EventBinding>,
}

impl Default for EventTrack {
    fn default() -> Self {
        Self {
            id: "track_01".into(),
            name: "Main Events".into(),
            mode: TriggerMode::Authored,
            enabled: true,
            solo: false,
            muted: false,
            overlap: OverlapMode::Max,
            add_cap: 1.0,
            seed: 101,
            interval_frames: 24,
            phase_frames: 0,
            probability: 0.35,
            min_duration: 1,
            max_duration: 6,
            default_attack: 1,
            default_release: 2,
            default_peak: 1.0,
            easing: EnvelopeEasing::Linear,
            cluster_children: 3,
            cluster_spread_frames: 8,
            bpm: 120.0,
            beats_per_trigger: 1.0,
            threshold: 0.45,
            hysteresis: 0.12,
            cooldown_frames: 4,
            events: Vec::new(),
            bindings: Vec::new(),
        }
    }
}

/// Active event evaluation result for a single track at a single frame.
#[derive(Clone, Debug, Default)]
pub struct TrackEval {
    pub active: bool,
    pub energy: f32,
    pub coverage: f32,
    pub progress: f32,
    pub source_visibility: f32,
    pub residual_gain: f32,
    pub state_index: u32,
    pub active_event_id: u32,
    pub active_event_seed: u32,
    pub active_count: usize,
    pub overrides: HashMap<String, f32>,
}

/// Evaluated macro state from a `FailureSequence` at a given frame (§4.4).
#[derive(Clone, Debug)]
pub struct FailureSequenceEval {
    pub active: bool,
    pub stage_index: usize,
    pub stage_name: String,
    pub stage_progress: f32,
    pub source_visibility: f32,
    pub injected_gain: f32,
    pub coverage: f32,
    pub stream_collapse: f32,
    pub dropout: f32,
    pub residual_gain: f32,
    pub hud_visibility: f32,
    pub glare_gain: f32,
    pub reset_temporal: bool,
}

impl Default for FailureSequenceEval {
    fn default() -> Self {
        Self {
            active: false,
            stage_index: 0,
            stage_name: "Stable".into(),
            stage_progress: 0.0,
            source_visibility: 1.0,
            injected_gain: 0.0,
            coverage: 0.0,
            stream_collapse: 0.0,
            dropout: 0.0,
            residual_gain: 0.0,
            hud_visibility: 1.0,
            glare_gain: 0.0,
            reset_temporal: false,
        }
    }
}

/// Complete frame-level event & sequence evaluation output.
#[derive(Clone, Debug, Default)]
pub struct GroupEventEval {
    pub tracks: HashMap<String, TrackEval>,
    pub sequence: FailureSequenceEval,
    pub any_event_active: bool,
    pub max_energy: f32,
}

/// External context passed to the pure event evaluator (markers, FPS, audio timeline, recorded MIDI/OSC).
#[derive(Clone, Debug)]
pub struct EventEvalContext<'a> {
    pub frame: i64,
    pub fps: f64,
    pub loop_period: u32,
    pub marker_frames: &'a [i64],
    pub audio_timeline: Option<&'a [AudioAnalysisFrame]>,
    pub motion_energy: Option<&'a [f32]>,
    pub transition_progress: Option<f32>,
    pub recorded_triggers: &'a [(i64, f32)],
}

impl<'a> Default for EventEvalContext<'a> {
    fn default() -> Self {
        Self {
            frame: 0,
            fps: 30.0,
            loop_period: 0,
            marker_frames: &[],
            audio_timeline: None,
            motion_energy: None,
            transition_progress: None,
            recorded_triggers: &[],
        }
    }
}

#[inline]
fn apply_easing(t: f32, easing: EnvelopeEasing) -> f32 {
    let u = t.clamp(0.0, 1.0);
    match easing {
        EnvelopeEasing::Linear | EnvelopeEasing::EndpointZero => u,
        EnvelopeEasing::Smoothstep => u * u * (3.0 - 2.0 * u),
        EnvelopeEasing::ExpIn => {
            if u <= 0.0 {
                0.0
            } else if u >= 1.0 {
                1.0
            } else {
                ((2.0_f32.powf(6.0 * (u - 1.0)) - 2.0_f32.powf(-6.0))
                    / (1.0 - 2.0_f32.powf(-6.0)))
                    .clamp(0.0, 1.0)
            }
        }
        EnvelopeEasing::ExpOut => {
            if u <= 0.0 {
                0.0
            } else if u >= 1.0 {
                1.0
            } else {
                ((1.0 - 2.0_f32.powf(-6.0 * u)) / (1.0 - 2.0_f32.powf(-6.0))).clamp(0.0, 1.0)
            }
        }
        EnvelopeEasing::Stepped => {
            if u > 0.0 {
                1.0
            } else {
                0.0
            }
        }
    }
}

/// Discrete half-open frame envelope on `[0, D)` (§4.2, `GLT-045`, `GLT-046`).
/// - Outside `0 <= k < D`: `0.0`.
/// - `D == 1, k == 0`: exact `peak` (guaranteed visible peak on 1-frame event!).
/// - If `A + R > D - 1`, proportionally reduces `A` and `R` so the peak is still reached.
pub fn eval_discrete_envelope(
    k: i64,
    duration: u32,
    attack: u32,
    release: u32,
    peak: f32,
    easing: EnvelopeEasing,
) -> f32 {
    if duration == 0 || k < 0 || k >= duration as i64 {
        return 0.0;
    }
    if duration == 1 {
        return peak;
    }
    let d = duration as f32;
    let kf = k as f32;
    if easing == EnvelopeEasing::EndpointZero && duration >= 3 {
        let mut a = attack as f32;
        let mut r = release as f32;
        if a + r > d - 1.0 {
            let scale = (d - 1.0) / (a + r).max(1.0);
            a *= scale;
            r *= scale;
        }
        let att = if a <= 0.0 { 1.0 } else { (kf / a).min(1.0) };
        let rel = if r <= 0.0 {
            1.0
        } else {
            ((d - 1.0 - kf) / r).min(1.0)
        };
        return peak * att.min(rel).max(0.0);
    }

    let mut a = attack as f32;
    let mut r = release as f32;
    let max_ar = (duration - 1) as f32;
    if a + r > max_ar && (a + r) > 0.0 {
        let scale = max_ar / (a + r);
        a *= scale;
        r *= scale;
    }
    let att_raw = if a <= 0.0 {
        1.0
    } else {
        ((kf + 1.0) / a).min(1.0)
    };
    let rel_raw = if r <= 0.0 {
        1.0
    } else {
        ((d - kf) / r).min(1.0)
    };
    let att = apply_easing(att_raw, easing);
    let rel = apply_easing(rel_raw, easing);
    peak * att.min(rel)
}

/// Deterministic event ID hash from string identifier.
pub fn event_id_hash(id: &str) -> u32 {
    let mut h = 0x811C_9DC5u32;
    for b in id.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    hash32(h)
}

/// Generate the deterministic candidate events overlapping `frame` for a procedural track (§4.1, `GLT-048`, `GLT-049`).
pub fn resolve_track_events_at_frame(
    track: &EventTrack,
    group_seed: u32,
    ctx: &EventEvalContext<'_>,
) -> Vec<GlitchEvent> {
    let frame = ctx.frame;
    let loop_p = ctx.loop_period as i64;
    let mut out = Vec::new();
    let track_h = mix_hash(&[group_seed, track.seed, event_id_hash(&track.id)]);

    match track.mode {
        TriggerMode::Authored | TriggerMode::OneShot => {
            for ev in &track.events {
                if ev.muted || ev.duration == 0 {
                    continue;
                }
                if loop_p > 0 {
                    // Handle loop-boundary straddling cleanly (`GLT-049`)
                    let wrapped = euclid_mod(frame, loop_p);
                    let start_w = euclid_mod(ev.start_frame, loop_p);
                    let end_w = start_w + ev.duration as i64;
                    if (wrapped >= start_w && wrapped < end_w)
                        || (end_w > loop_p && wrapped < (end_w - loop_p))
                    {
                        let mut c = ev.clone();
                        c.start_frame = if wrapped >= start_w {
                            frame - (wrapped - start_w)
                        } else {
                            frame - (wrapped + loop_p - start_w)
                        };
                        out.push(c);
                    }
                } else if frame >= ev.start_frame && frame < ev.start_frame + ev.duration as i64 {
                    out.push(ev.clone());
                }
            }
        }
        TriggerMode::Periodic => {
            let period = track.interval_frames.max(1) as i64;
            let dur = track.min_duration.max(1).min(period as u32);
            let shifted = frame - track.phase_frames;
            let occ = floor_div(shifted, period);
            let start = occ * period + track.phase_frames;
            if frame >= start && frame < start + dur as i64 {
                out.push(GlitchEvent {
                    id: format!("{}_p_{}", track.id, occ),
                    name: format!("Periodic #{}", occ),
                    start_frame: start,
                    duration: dur,
                    attack: track.default_attack,
                    release: track.default_release,
                    peak: track.default_peak,
                    easing: track.easing,
                    seed: mix_hash(&[track_h, occ as u32, 0x5045_5244]),
                    ..GlitchEvent::default()
                });
            }
        }
        TriggerMode::Random | TriggerMode::Cluster => {
            let interval = track.interval_frames.max(1) as i64;
            let min_d = track.min_duration.max(1);
            let max_d = track.max_duration.max(min_d);
            let max_span = max_d as i64
                + if track.mode == TriggerMode::Cluster {
                    track.cluster_spread_frames as i64
                } else {
                    0
                };
            // Evaluate ONLY bounded candidate slots that can possibly overlap `frame` (`GLT-048`, `GLT-064`).
            let target_f = if loop_p > 0 {
                euclid_mod(frame, loop_p)
            } else {
                frame
            };
            let slot_hi = floor_div(target_f - track.phase_frames, interval);
            let lookback_slots = ((max_span + interval) / interval).min(MAX_CANDIDATE_SLOTS);
            let slot_lo = slot_hi - lookback_slots;

            let total_loop_slots = if loop_p > 0 {
                (loop_p / interval).max(1)
            } else {
                0
            };

            for raw_slot in slot_lo..=slot_hi {
                let slot_key = if total_loop_slots > 0 {
                    euclid_mod(raw_slot, total_loop_slots) as u32
                } else {
                    raw_slot as u32
                };
                let sh = mix_hash(&[track_h, slot_key, 0x5241_4E44]);
                // Integer threshold comparison for exact cross-platform reproducibility (§3.4)
                let thresh = (track.probability.clamp(0.0, 1.0) * 16_777_216.0) as u32;
                if (hash32(sh) >> 8) >= thresh {
                    continue;
                }
                let jitter_max = (interval - 1).max(0) as u32;
                let jitter = if jitter_max > 0 {
                    (hash32(mix_hash(&[sh, 1])) % (jitter_max + 1)) as i64
                } else {
                    0
                };
                let dur_span = (max_d - min_d) + 1;
                let dur = min_d + (hash32(mix_hash(&[sh, 2])) % dur_span);
                let start = raw_slot * interval + track.phase_frames + jitter;

                // Parent event
                if target_f >= start && target_f < start + dur as i64 {
                    out.push(GlitchEvent {
                        id: format!("{}_r_{}", track.id, slot_key),
                        name: format!("Rand #{}", slot_key),
                        start_frame: frame - (target_f - start),
                        duration: dur,
                        attack: track.default_attack,
                        release: track.default_release,
                        peak: track.default_peak,
                        easing: track.easing,
                        seed: mix_hash(&[sh, 3]),
                        ..GlitchEvent::default()
                    });
                }

                // Deterministic cluster child bursts (§4.1)
                if track.mode == TriggerMode::Cluster {
                    let n_children = track.cluster_children.min(16);
                    let spread = track.cluster_spread_frames.max(1);
                    for ci in 0..n_children {
                        let ch = mix_hash(&[sh, 100 + ci]);
                        let off = (hash32(mix_hash(&[ch, 1])) % spread) as i64;
                        let cdur = min_d + (hash32(mix_hash(&[ch, 2])) % dur_span);
                        let cgain = track.default_peak * (0.45 + 0.55 * unit_f32(mix_hash(&[ch, 3])));
                        let cstart = start + off;
                        if target_f >= cstart && target_f < cstart + cdur as i64 {
                            out.push(GlitchEvent {
                                id: format!("{}_c_{}_{}", track.id, slot_key, ci),
                                name: format!("Cluster #{}.{}", slot_key, ci),
                                start_frame: frame - (target_f - cstart),
                                duration: cdur,
                                attack: track.default_attack.min(cdur.saturating_sub(1)),
                                release: track.default_release.min(cdur.saturating_sub(1)),
                                peak: cgain,
                                easing: track.easing,
                                seed: mix_hash(&[ch, 4]),
                                ..GlitchEvent::default()
                            });
                        }
                    }
                }
            }
        }
        TriggerMode::Markers => {
            let dur = track.min_duration.max(1);
            for (idx, &mf) in ctx.marker_frames.iter().enumerate() {
                if frame >= mf && frame < mf + dur as i64 {
                    out.push(GlitchEvent {
                        id: format!("{}_m_{}", track.id, idx),
                        name: format!("Marker #{}", idx),
                        start_frame: mf,
                        duration: dur,
                        attack: track.default_attack,
                        release: track.default_release,
                        peak: track.default_peak,
                        easing: track.easing,
                        seed: mix_hash(&[track_h, idx as u32, 0x4D52_4B52]),
                        ..GlitchEvent::default()
                    });
                }
            }
        }
        TriggerMode::BpmBeat => {
            let bpm = track.bpm.clamp(20.0, 300.0);
            let bpt = track.beats_per_trigger.clamp(0.125, 32.0);
            let frames_per_trigger = ((60.0 / bpm) * bpt * ctx.fps.max(1.0)).max(1.0);
            let shifted = (frame - track.phase_frames) as f64;
            let occ = (shifted / frames_per_trigger).floor() as i64;
            let start = (occ as f64 * frames_per_trigger).round() as i64 + track.phase_frames;
            let dur = track.min_duration.max(1);
            if frame >= start && frame < start + dur as i64 {
                out.push(GlitchEvent {
                    id: format!("{}_beat_{}", track.id, occ),
                    name: format!("Beat #{}", occ),
                    start_frame: start,
                    duration: dur,
                    attack: track.default_attack,
                    release: track.default_release,
                    peak: track.default_peak,
                    easing: track.easing,
                    seed: mix_hash(&[track_h, occ as u32, 0x4245_4154]),
                    ..GlitchEvent::default()
                });
            }
        }
        TriggerMode::AudioTransient => {
            // Deterministic sample-aligned event list derived from offline AudioAnalysisFrame timeline (`GLT-057`)
            if let Some(timeline) = ctx.audio_timeline {
                let events = detect_transient_events(
                    timeline.iter().map(|a| a.onset.max(a.peak)),
                    track,
                    track_h,
                );
                for ev in events {
                    if frame >= ev.start_frame && frame < ev.start_frame + ev.duration as i64 {
                        out.push(ev);
                    }
                }
            } else {
                // Fall back to baked events if cached offline
                for ev in &track.events {
                    if !ev.muted && frame >= ev.start_frame && frame < ev.start_frame + ev.duration as i64 {
                        out.push(ev.clone());
                    }
                }
            }
        }
        TriggerMode::ThresholdMotion => {
            if let Some(motion) = ctx.motion_energy {
                let events = detect_transient_events(motion.iter().copied(), track, track_h);
                for ev in events {
                    if frame >= ev.start_frame && frame < ev.start_frame + ev.duration as i64 {
                        out.push(ev);
                    }
                }
            }
        }
        TriggerMode::Transition => {
            if let Some(p) = ctx.transition_progress {
                let dur = track.min_duration.max(2);
                let k = (p.clamp(0.0, 1.0) * (dur - 1) as f32).round() as i64;
                if p > 0.0 && p < 1.0 {
                    out.push(GlitchEvent {
                        id: format!("{}_tr", track.id),
                        name: "Transition".into(),
                        start_frame: frame - k,
                        duration: dur,
                        attack: track.default_attack.max(1),
                        release: track.default_release.max(1),
                        peak: track.default_peak,
                        easing: EnvelopeEasing::Smoothstep,
                        seed: mix_hash(&[track_h, 0x5452_414E]),
                        ..GlitchEvent::default()
                    });
                }
            }
        }
        TriggerMode::MidiOsc => {
            // Recorded timestamped MIDI/OSC events (or baked events in `track.events`, `GLT-058`)
            let dur = track.min_duration.max(1);
            for (idx, &(tf, vel)) in ctx.recorded_triggers.iter().enumerate() {
                if frame >= tf && frame < tf + dur as i64 {
                    out.push(GlitchEvent {
                        id: format!("{}_live_{}", track.id, idx),
                        name: format!("Live #{}", idx),
                        start_frame: tf,
                        duration: dur,
                        attack: track.default_attack,
                        release: track.default_release,
                        peak: track.default_peak * vel.clamp(0.0, 2.0),
                        easing: track.easing,
                        seed: mix_hash(&[track_h, idx as u32, 0x4D49_4449]),
                        ..GlitchEvent::default()
                    });
                }
            }
            for ev in &track.events {
                if !ev.muted && frame >= ev.start_frame && frame < ev.start_frame + ev.duration as i64 {
                    out.push(ev.clone());
                }
            }
        }
    }
    out
}

/// Deterministic hysteresis edge detector for AudioTransient and ThresholdMotion tracks (`GLT-057`).
pub fn detect_transient_events<I: Iterator<Item = f32>>(
    signal: I,
    track: &EventTrack,
    track_h: u32,
) -> Vec<GlitchEvent> {
    let hi = track.threshold.clamp(0.01, 10.0);
    let lo = (hi - track.hysteresis.max(0.0)).max(0.0);
    let cooldown = track.cooldown_frames.max(1) as i64;
    let dur = track.min_duration.max(1);
    let mut armed = true;
    let mut last_trig = -10_000i64;
    let mut events = Vec::new();
    for (idx, val) in signal.enumerate() {
        let f = idx as i64;
        if val <= lo {
            armed = true;
        }
        if armed && val >= hi && (f - last_trig) >= cooldown {
            armed = false;
            last_trig = f;
            events.push(GlitchEvent {
                id: format!("{}_tr_{}", track.id, idx),
                name: format!("Transient @f{}", idx),
                start_frame: f,
                duration: dur,
                attack: track.default_attack,
                release: track.default_release,
                peak: track.default_peak * (val / hi).clamp(0.5, 2.0),
                easing: track.easing,
                seed: mix_hash(&[track_h, idx as u32, 0x5452_4947]),
                ..GlitchEvent::default()
            });
        }
    }
    events
}

/// Bake procedural/audio/beat/recorded triggers into an explicit authored `EventTrack` (`GLT-073`, `GLT-058`).
pub fn bake_track_events(
    track: &EventTrack,
    group_seed: u32,
    start_frame: i64,
    end_frame: i64,
    base_ctx: &EventEvalContext<'_>,
) -> Vec<GlitchEvent> {
    let mut seen = HashMap::<String, GlitchEvent>::new();
    let mut ordered = Vec::new();
    for f in start_frame..=end_frame {
        let mut c = base_ctx.clone();
        c.frame = f;
        for ev in resolve_track_events_at_frame(track, group_seed, &c) {
            if !seen.contains_key(&ev.id) {
                seen.insert(ev.id.clone(), ev.clone());
                ordered.push(ev);
            }
        }
    }
    ordered.sort_by_key(|e| (e.start_frame, e.id.clone()));
    ordered
}

/// Evaluate a single track at `ctx.frame` with explicit overlap semantics (§4.2, `GLT-047`).
pub fn evaluate_event_track(
    track: &EventTrack,
    group_seed: u32,
    ctx: &EventEvalContext<'_>,
) -> TrackEval {
    if !track.enabled || track.muted {
        return TrackEval {
            source_visibility: 1.0,
            ..TrackEval::default()
        };
    }
    let active_events = resolve_track_events_at_frame(track, group_seed, ctx);
    if active_events.is_empty() {
        return TrackEval {
            source_visibility: 1.0,
            ..TrackEval::default()
        };
    }

    let mut energy = match track.overlap {
        OverlapMode::Multiply => 1.0,
        _ => 0.0,
    };
    let mut weight_sum = 0.0f32;
    let mut best_priority_e = -1.0f32;
    let mut prog_out = 0.0f32;
    let mut active_id = 0u32;
    let mut active_seed = track.seed;
    let mut overrides = HashMap::new();
    let mut vis = 1.0f32;
    let mut res_g = 0.0f32;
    let mut cov = 0.0f32;

    for (idx, ev) in active_events.iter().enumerate() {
        let k = ctx.frame - ev.start_frame;
        let e = eval_discrete_envelope(k, ev.duration, ev.attack, ev.release, ev.peak, ev.easing);
        let p = if ev.duration <= 1 {
            1.0
        } else {
            (k as f32 / (ev.duration - 1) as f32).clamp(0.0, 1.0)
        };
        match track.overlap {
            OverlapMode::Max => {
                if e > energy {
                    energy = e;
                    prog_out = p;
                }
            }
            OverlapMode::Add => {
                energy = (energy + e).min(track.add_cap.max(ev.peak));
                prog_out = prog_out.max(p);
            }
            OverlapMode::Multiply => {
                energy *= e;
                prog_out = prog_out.max(p);
            }
            OverlapMode::Priority => {
                // Last-defined active event wins for priority/discrete states
                energy = e;
                prog_out = p;
            }
            OverlapMode::WeightedBlend => {
                let w = ev.peak.abs().max(1e-4);
                energy += e * w;
                weight_sum += w;
                prog_out = prog_out.max(p);
            }
        }
        if e >= best_priority_e || track.overlap == OverlapMode::Priority || idx == 0 {
            best_priority_e = e;
            active_id = event_id_hash(&ev.id);
            active_seed = ev.seed;
            for (ok, &ov) in &ev.overrides {
                overrides.insert(ok.clone(), ov);
            }
        }
        if let Some(&sv) = ev.overrides.get("source_visibility") {
            vis = vis.min(sv.clamp(0.0, 1.0));
        }
        if let Some(&rg) = ev.overrides.get("residual_gain") {
            res_g = res_g.max(rg.max(0.0));
        }
        if let Some(&cv) = ev.overrides.get("coverage") {
            cov = cov.max(cv.clamp(0.0, 1.0));
        }
    }

    if track.overlap == OverlapMode::WeightedBlend && weight_sum > 0.0 {
        energy /= weight_sum;
    }
    if cov <= 0.0 {
        cov = energy.clamp(0.0, 1.0);
    }

    TrackEval {
        active: energy > 0.0 || !overrides.is_empty(),
        energy,
        coverage: cov,
        progress: prog_out,
        source_visibility: vis,
        residual_gain: res_g,
        state_index: active_events.len() as u32,
        active_event_id: active_id,
        active_event_seed: active_seed,
        active_count: active_events.len(),
        overrides,
    }
}

/// Evaluate an authored `FailureStage` sequence at `frame` (§4.4).
pub fn evaluate_failure_sequence(
    stages: &[FailureStage],
    frame: i64,
    start_frame: i64,
    time_scale: f32,
    reverse: bool,
) -> FailureSequenceEval {
    if stages.is_empty() {
        return FailureSequenceEval::default();
    }
    let total_dur: i64 = stages.iter().map(|s| s.duration_frames.max(1) as i64).sum();
    if total_dur <= 0 {
        return FailureSequenceEval::default();
    }
    let scale = time_scale.clamp(0.05, 16.0);
    let mut local_f = ((frame - start_frame) as f32 * scale).floor() as i64;
    if local_f < 0 {
        return FailureSequenceEval::default();
    }
    if reverse {
        local_f = (total_dur - 1) - local_f;
        if local_f < 0 {
            return FailureSequenceEval::default();
        }
    }
    if local_f >= total_dur {
        // Hold final stage endpoints after sequence ends (e.g. Blackout in Preset C stays black, Recovery stays clean)
        let last = stages.last().unwrap();
        return FailureSequenceEval {
            active: true,
            stage_index: stages.len() - 1,
            stage_name: last.name.clone(),
            stage_progress: 1.0,
            source_visibility: last.source_visibility_end,
            injected_gain: last.injected_gain_end,
            coverage: last.coverage_end,
            stream_collapse: last.stream_collapse_end,
            dropout: last.dropout_end,
            residual_gain: last.residual_gain_end,
            hud_visibility: last.hud_visibility,
            glare_gain: last.glare_gain,
            reset_temporal: last.reset_temporal,
        };
    }

    let mut cursor = 0i64;
    for (idx, st) in stages.iter().enumerate() {
        let d = st.duration_frames.max(1) as i64;
        if local_f < cursor + d {
            let k = local_f - cursor;
            let raw_t = if d <= 1 {
                0.0
            } else {
                (k as f32 / (d - 1) as f32).clamp(0.0, 1.0)
            };
            let t = match st.curve.as_str() {
                "smoothstep" => raw_t * raw_t * (3.0 - 2.0 * raw_t),
                "step" => 0.0,
                "exp_in" => raw_t * raw_t,
                "exp_out" => 1.0 - (1.0 - raw_t) * (1.0 - raw_t),
                _ => raw_t,
            };
            let lerp = |a: f32, b: f32| a + (b - a) * t;
            return FailureSequenceEval {
                active: true,
                stage_index: idx,
                stage_name: st.name.clone(),
                stage_progress: raw_t,
                source_visibility: lerp(st.source_visibility_start, st.source_visibility_end),
                injected_gain: lerp(st.injected_gain_start, st.injected_gain_end),
                coverage: lerp(st.coverage_start, st.coverage_end),
                stream_collapse: lerp(st.stream_collapse_start, st.stream_collapse_end),
                dropout: lerp(st.dropout_start, st.dropout_end),
                residual_gain: lerp(st.residual_gain_start, st.residual_gain_end),
                hud_visibility: st.hud_visibility,
                glare_gain: st.glare_gain,
                reset_temporal: st.reset_temporal && k == 0,
            };
        }
        cursor += d;
    }
    FailureSequenceEval::default()
}

/// Evaluate all event tracks and failure sequence for a `GlitchGroup` at `ctx.frame`.
pub fn evaluate_group_events(group: &GlitchGroup, ctx: &EventEvalContext<'_>) -> GroupEventEval {
    let mut out = GroupEventEval::default();
    let any_solo = group.event_tracks.iter().any(|t| t.solo);
    for tr in &group.event_tracks {
        if any_solo && !tr.solo {
            out.tracks.insert(
                tr.id.clone(),
                TrackEval {
                    source_visibility: 1.0,
                    ..TrackEval::default()
                },
            );
            continue;
        }
        let ev = evaluate_event_track(tr, group.seed, ctx);
        if ev.active {
            out.any_event_active = true;
            out.max_energy = out.max_energy.max(ev.energy);
        }
        out.tracks.insert(tr.id.clone(), ev);
    }
    if group.timing_mode == TimingMode::Sequence || !group.failure_stages.is_empty() {
        out.sequence = evaluate_failure_sequence(
            &group.failure_stages,
            ctx.frame,
            group.sequence_start_frame,
            group.sequence_time_scale,
            group.sequence_reverse,
        );
        if out.sequence.active {
            let seq_energy = out
                .sequence
                .injected_gain
                .max(out.sequence.coverage)
                .max(out.sequence.stream_collapse)
                .max(out.sequence.residual_gain)
                .max(1.0 - out.sequence.source_visibility);
            if seq_energy > 1e-5 {
                out.any_event_active = true;
                out.max_energy = out.max_energy.max(seq_energy);
            }
        }
    }
    out
}

/// Apply an `EventBinding` to a module's base scalar parameter (§4.3).
pub fn apply_event_binding(base_val: f32, binding: &EventBinding, track_eval: &TrackEval) -> f32 {
    if !track_eval.active {
        return match binding.combine {
            BindingCombine::Replace => binding.inactive_value,
            BindingCombine::Multiply => base_val * binding.inactive_value,
            BindingCombine::Add => base_val + binding.inactive_value,
            BindingCombine::Max => base_val.max(binding.inactive_value),
        };
    }
    let raw = match binding.source {
        EventOutputField::Energy => track_eval.energy,
        EventOutputField::Coverage => track_eval.coverage,
        EventOutputField::Progress => track_eval.progress,
        EventOutputField::SourceVisibility => track_eval.source_visibility,
        EventOutputField::ResidualGain => track_eval.residual_gain,
        EventOutputField::StateIndex => track_eval.state_index as f32,
    };
    let mapped = binding.out_min + (binding.out_max - binding.out_min) * raw * binding.weight;
    match binding.combine {
        BindingCombine::Multiply => base_val * mapped,
        BindingCombine::Add => base_val + mapped,
        BindingCombine::Replace => mapped,
        BindingCombine::Max => base_val.max(mapped),
    }
}
