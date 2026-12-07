//! Authoritative NLE Editing Operations & Transactional Undo/Redo History (Doc 3 §§6.2, 7.2).
//! Enforces half-open `[start, end)` invariants, same-track nonoverlap, locked-track safety,
//! monotonic never-reused IDs, linked A/V sync groups, and keyframe boundary preservation.

use std::collections::VecDeque;
use serde::{Deserialize, Serialize};

use crate::audio::AudioClip;
use crate::config::RenderConfig;
use crate::nle::{ClipKind, EffectLayer, NleProject, VideoClip};
use crate::timecode::Rate;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditOutcome {
    pub ok: bool,
    pub message: String,
    pub revision: u64,
    pub created_ids: Vec<u64>,
    pub warnings: Vec<String>,
}

impl EditOutcome {
    pub fn success(msg: impl Into<String>, created_ids: Vec<u64>) -> Self {
        Self {
            ok: true,
            message: msg.into(),
            revision: 0,
            created_ids,
            warnings: Vec::new(),
        }
    }
    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: msg.into(),
            revision: 0,
            created_ids: Vec::new(),
            warnings: Vec::new(),
        }
    }
}

/// Allocate fresh monotonic IDs for a cloned EffectLayer (and its inner state) so duplicates
/// NEVER collide or share temporal history (Doc 3 §4.5, P06, V17).
pub fn clone_effect_fresh_id(project: &mut NleProject, src: &EffectLayer) -> EffectLayer {
    let mut copy = src.clone();
    copy.id = project.alloc_id();
    copy
}

pub fn clone_effects_fresh_ids(project: &mut NleProject, list: &[EffectLayer]) -> Vec<EffectLayer> {
    list.iter().map(|fx| clone_effect_fresh_id(project, fx)).collect()
}

/// Ensure all IDs in a project are strictly unique and `next_id` sits above every existing ID (P06).
pub fn sanitize_project_unique_ids(project: &mut NleProject) -> Vec<String> {
    use std::collections::HashSet;
    let mut seen: HashSet<u64> = HashSet::new();
    let mut max_id = project.next_id;
    let mut warnings = Vec::new();

    let mut register = |id: &mut u64, label: &str| {
        if *id == 0 || !seen.insert(*id) {
            max_id = max_id.saturating_add(1);
            let old = *id;
            *id = max_id;
            seen.insert(*id);
            warnings.push(format!("Reassigned colliding {label} id {old} -> {}", *id));
        } else if *id >= max_id {
            max_id = *id + 1;
        }
    };

    for tr in &mut project.tracks {
        register(&mut tr.id, "video_track");
        for fx in &mut tr.effects {
            register(&mut fx.id, "track_fx");
        }
        for c in &mut tr.clips {
            register(&mut c.id, "video_clip");
            for fx in &mut c.effects {
                register(&mut fx.id, "clip_fx");
            }
        }
    }
    for atr in &mut project.audio_tracks {
        register(&mut atr.id, "audio_track");
        for ac in &mut atr.clips {
            register(&mut ac.id, "audio_clip");
        }
    }
    for fx in &mut project.effect_layers {
        register(&mut fx.id, "video_master_fx");
    }
    for fx in &mut project.image_effect_layers {
        register(&mut fx.id, "image_fx");
    }
    if let Some(ref mut doc) = project.image_doc {
        for l in &mut doc.layers {
            register(&mut l.id, "image_layer");
            for fx in &mut l.effects {
                register(&mut fx.id, "image_layer_fx");
            }
        }
        for fx in &mut doc.master_fx {
            register(&mut fx.id, "image_master_fx");
        }
    }
    for m in &mut project.markers {
        register(&mut m.id, "marker");
    }
    for d in &mut project.procedural_drivers {
        register(&mut d.id, "driver");
    }
    drop(register);
    if let Some(ref mut doc) = project.image_doc {
        doc.next_id = doc.next_id.max(max_id + 1);
    }
    project.next_id = max_id.max(project.next_id);
    warnings
}

fn check_sync_locks(project: &NleProject, sync_group: Option<u64>) -> Result<(), String> {
    let Some(sg) = sync_group else { return Ok(()); };
    for tr in &project.tracks {
        if tr.locked && tr.clips.iter().any(|c| c.sync_group == Some(sg)) {
            return Err(format!("Cannot edit: linked video track '{}' is locked", tr.name));
        }
    }
    for atr in &project.audio_tracks {
        if atr.locked && atr.clips.iter().any(|c| c.sync_group == Some(sg)) {
            return Err(format!("Cannot edit: linked audio track '{}' is locked", atr.name));
        }
    }
    Ok(())
}

fn validate_incoming_clip(c: &VideoClip) -> Result<(), String> {
    if !c.speed.is_finite() || c.speed <= 0.0 {
        return Err("Clip speed must be a finite positive number".into());
    }
    if !c.source_fps.is_finite() || c.source_fps <= 0.0 {
        return Err("Clip source_fps must be a finite positive number".into());
    }
    if c.out_frame <= c.in_frame {
        return Err("Clip out_frame must be strictly greater than in_frame".into());
    }
    Ok(())
}

#[inline]
fn clip_is_still_like(c: &VideoClip) -> bool {
    c.is_image || !matches!(c.clip_kind, ClipKind::Media | ClipKind::Composition)
}

/// Mirror a video clip's timing/trim/speed/reverse fields onto all linked `AudioClip`s in its
/// `sync_group` atomically so A/V synchronization NEVER drifts (QA-028 / V1-010).
pub fn sync_linked_audio_from_video(project: &mut NleProject, vc: &VideoClip) {
    let Some(sg) = vc.sync_group else { return; };
    for atr in &mut project.audio_tracks {
        if atr.locked {
            continue;
        }
        let mut touched = false;
        for ac in &mut atr.clips {
            if ac.sync_group == Some(sg) {
                ac.timeline_start = vc.timeline_start;
                let (mapped_in, mapped_out) = if !clip_is_still_like(vc)
                    && (ac.source_fps - vc.source_fps).abs() >= 1e-4
                {
                    let ratio = ac.source_fps.max(1.0) / vc.source_fps.max(1.0);
                    let mi = ((vc.in_frame as f64) * ratio).round() as u32;
                    let mo = ((vc.out_frame as f64) * ratio)
                        .round()
                        .max((mi + 1) as f64) as u32;
                    (mi, mo)
                } else {
                    (vc.in_frame, vc.out_frame)
                };
                ac.in_frame = mapped_in.min(ac.source_frames.saturating_sub(1));
                let upper = ac.source_frames.max(ac.in_frame + 1);
                ac.out_frame = mapped_out.clamp(ac.in_frame + 1, upper);
                ac.speed = vc.speed;
                ac.reverse = vc.reverse;
                touched = true;
            }
        }
        if touched {
            atr.clips.sort_by_key(|c| c.timeline_start);
        }
    }
}

/// Split an unlinked audio clip at `split_frame` in place on `atr.clips[aci]`, returning the right fragment ID.
fn split_unlinked_audio_clip_at(
    project: &mut NleProject,
    ati: usize,
    aci: usize,
    split_frame: u32,
    proj_rate: Rate,
) -> Option<u64> {
    let ac = project.audio_tracks[ati].clips[aci].clone();
    let adur = ac.timeline_duration(proj_rate);
    if split_frame <= ac.timeline_start || split_frame >= ac.timeline_start + adur {
        return None;
    }
    let arel = split_frame - ac.timeline_start;
    let asrc_rate = Rate::from_f64(ac.source_fps).to_f64().max(1.0);
    let asrc_delta = ((arel as f64 / proj_rate.to_f64())
        * ac.speed.clamp(0.1, 16.0) as f64
        * asrc_rate)
        .round()
        .max(1.0) as u32;
    let mut al = ac.clone();
    let mut ar = ac.clone();
    ar.timeline_start = split_frame;
    if ac.out_frame.saturating_sub(ac.in_frame) >= 2 {
        if ac.reverse {
            let s_pt = ac
                .out_frame
                .saturating_sub(asrc_delta)
                .clamp(ac.in_frame + 1, ac.out_frame - 1);
            al.in_frame = s_pt;
            al.out_frame = ac.out_frame;
            ar.in_frame = ac.in_frame;
            ar.out_frame = s_pt;
        } else {
            let s_pt = ac
                .in_frame
                .saturating_add(asrc_delta)
                .clamp(ac.in_frame + 1, ac.out_frame - 1);
            al.out_frame = s_pt;
            ar.in_frame = s_pt;
        }
    }
    al.fade_out_frames = 0;
    ar.fade_in_frames = 0;
    let new_aid = project.alloc_id();
    ar.id = new_aid;
    project.audio_tracks[ati].clips[aci] = al;
    project.audio_tracks[ati].clips.insert(aci + 1, ar);
    Some(new_aid)
}

/// Authoritative playback speed transaction (`V1-010` / `ENG-T13`).
/// - Validates finite positive `new_speed` and clamps into `[0.1, 16.0]`.
/// - Atomically rejects locked tracks or locked linked sync groups BEFORE mutating anything.
/// - `preserve_timeline_dur == false`: preserves `[in_frame, out_frame)`, rescales clip-local FX keyframes,
///   syncs linked audio speed/duration, and cleanly trims/removes downstream track overlaps.
/// - `preserve_timeline_dur == true`: adjusts `out_frame` within `source_frames` bounds to preserve timeline
///   duration where handles permit, updating linked audio in lockstep.
pub fn set_clip_speed(
    proj: &mut NleProject,
    track_id: u64,
    clip_id: u64,
    new_speed: f32,
    preserve_timeline_dur: bool,
) -> EditOutcome {
    if !new_speed.is_finite() || new_speed <= 0.0 {
        return EditOutcome::err("Playback speed must be a finite positive number");
    }
    let clamped_speed = new_speed.clamp(0.1, 16.0);
    let proj_rate = proj.project_rate();

    let Some(t_idx) = proj.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Video track not found");
    };
    if proj.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    let Some(c_idx) = proj.tracks[t_idx].clips.iter().position(|c| c.id == clip_id) else {
        return EditOutcome::err("Clip not found");
    };
    let orig = proj.tracks[t_idx].clips[c_idx].clone();
    if let Err(e) = check_sync_locks(proj, orig.sync_group) {
        return EditOutcome::err(e);
    }

    let mut warnings = Vec::new();
    if (clamped_speed - new_speed).abs() > 1e-6 {
        warnings.push(format!(
            "Clamped playback speed from {new_speed} to {clamped_speed} ([0.1, 16.0])"
        ));
    }

    let old_dur = orig.timeline_duration_at(proj_rate);
    let mut updated = orig.clone();
    updated.speed = clamped_speed;

    if preserve_timeline_dur {
        let treat_as_still = clip_is_still_like(&updated);
        if treat_as_still {
            let needed = ((old_dur as f64) * (clamped_speed as f64)).round().max(1.0) as u32;
            updated.out_frame = updated.in_frame.saturating_add(needed);
        } else {
            let src_fps = Rate::from_f64(updated.source_fps).to_f64().max(1.0);
            let needed = ((old_dur as f64 / proj_rate.to_f64())
                * (clamped_speed as f64)
                * src_fps)
                .round()
                .max(1.0) as u32;
            let max_out = updated.source_frames.max(updated.in_frame + 1);
            let desired_out = updated.in_frame.saturating_add(needed);
            let actual_out = desired_out.clamp(updated.in_frame + 1, max_out);
            if actual_out < desired_out {
                warnings.push(format!(
                    "Preserved timeline duration clamped at source_frames={} (out_frame={} < {})",
                    updated.source_frames, actual_out, desired_out
                ));
            }
            updated.out_frame = actual_out;
        }
    }

    let new_dur = updated.timeline_duration_at(proj_rate);
    let span_start = updated.timeline_start;
    let span_end = span_start.saturating_add(new_dur);

    // Pre-check sync locks on any downstream clips that would be trimmed/overwritten when duration grows
    if !preserve_timeline_dur && span_end > orig.timeline_start.saturating_add(old_dur) {
        for other in &proj.tracks[t_idx].clips {
            if other.id == clip_id {
                continue;
            }
            let o_start = other.timeline_start;
            let o_end = other.timeline_end_at(proj_rate);
            if o_start < span_end && o_end > span_start && o_start >= span_start {
                if let Err(e) = check_sync_locks(proj, other.sync_group) {
                    return EditOutcome::err(e);
                }
            }
        }
    }

    if old_dur != new_dur {
        for fx in &mut updated.effects {
            for kf in &mut fx.keyframes {
                kf.rescale_duration(old_dur, new_dur);
            }
        }
    }

    proj.tracks[t_idx].clips[c_idx] = updated.clone();
    sync_linked_audio_from_video(proj, &updated);

    // Cleanly trim or remove downstream overlaps on `track_id` when clip expands
    if !preserve_timeline_dur && span_end > orig.timeline_start.saturating_add(old_dur) {
        let mut removed_sgs: Vec<u64> = Vec::new();
        let mut trimmed_snaps: Vec<VideoClip> = Vec::new();
        let mut kept_clips: Vec<VideoClip> = Vec::with_capacity(proj.tracks[t_idx].clips.len());

        for mut other in proj.tracks[t_idx].clips.drain(..) {
            if other.id == clip_id {
                kept_clips.push(other);
                continue;
            }
            let o_start = other.timeline_start;
            let o_end = other.timeline_end_at(proj_rate);
            if o_start >= span_start && o_end <= span_end {
                if let Some(sg) = other.sync_group {
                    removed_sgs.push(sg);
                }
                warnings.push(format!(
                    "Removed overlapped downstream clip '{}' (id {})",
                    other.name, other.id
                ));
                continue;
            }
            if o_start >= span_start && o_start < span_end && o_end > span_end {
                let trim_tl = span_end - o_start;
                other.timeline_start = span_end;
                let treat_still = clip_is_still_like(&other);
                if treat_still {
                    let sd = ((trim_tl as f64) * (other.speed.clamp(0.1, 16.0) as f64))
                        .round()
                        .max(1.0) as u32;
                    other.out_frame = other.out_frame.saturating_sub(sd).max(other.in_frame + 1);
                } else {
                    let s_fps = Rate::from_f64(other.source_fps).to_f64().max(1.0);
                    let sd = ((trim_tl as f64 / proj_rate.to_f64())
                        * (other.speed.clamp(0.1, 16.0) as f64)
                        * s_fps)
                        .round()
                        .max(1.0) as u32;
                    if other.reverse {
                        other.out_frame = other.out_frame.saturating_sub(sd).max(other.in_frame + 1);
                    } else {
                        other.in_frame = other
                            .in_frame
                            .saturating_add(sd)
                            .min(other.out_frame.saturating_sub(1));
                    }
                }
                other.fade_in = 0;
                trimmed_snaps.push(other.clone());
                warnings.push(format!(
                    "Trimmed overlapped downstream clip '{}' (id {}) to frame {}",
                    other.name, other.id, span_end
                ));
            }
            kept_clips.push(other);
        }
        kept_clips.sort_by_key(|c| c.timeline_start);
        proj.tracks[t_idx].clips = kept_clips;

        if !removed_sgs.is_empty() {
            for atr in &mut proj.audio_tracks {
                if !atr.locked {
                    atr.clips
                        .retain(|ac| !ac.sync_group.map(|sg| removed_sgs.contains(&sg)).unwrap_or(false));
                }
            }
        }
        for ts in &trimmed_snaps {
            sync_linked_audio_from_video(proj, ts);
        }
    }

    let mut out = EditOutcome::success(format!("Set clip speed to {clamped_speed:.3}x"), Vec::new());
    out.warnings = warnings;
    out
}

/// Authoritative reverse playback transaction (`V1-010` / `ENG-T13`).
/// - Validates track and linked A/V sync locks BEFORE mutating anything.
/// - Updates `clip.reverse` and syncs linked `AudioClip.reverse` in lockstep so `mix_audio_block`
///   renders reversed PCM samples identically to video frame reversal.
pub fn set_clip_reverse(
    proj: &mut NleProject,
    track_id: u64,
    clip_id: u64,
    reverse: bool,
) -> EditOutcome {
    let Some(t_idx) = proj.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Video track not found");
    };
    if proj.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    let Some(c_idx) = proj.tracks[t_idx].clips.iter().position(|c| c.id == clip_id) else {
        return EditOutcome::err("Clip not found");
    };
    let sg = proj.tracks[t_idx].clips[c_idx].sync_group;
    if let Err(e) = check_sync_locks(proj, sg) {
        return EditOutcome::err(e);
    }
    proj.tracks[t_idx].clips[c_idx].reverse = reverse;
    let snap = proj.tracks[t_idx].clips[c_idx].clone();
    sync_linked_audio_from_video(proj, &snap);
    EditOutcome::success(
        if reverse {
            "Enabled clip reverse playback"
        } else {
            "Disabled clip reverse playback"
        },
        Vec::new(),
    )
}

/// Non-ripple delete: removes `clip_id` and its linked `AudioClip`(s) atomically without shifting downstream clips (QA-028).
pub fn delete_clip_lift(project: &mut NleProject, track_id: u64, clip_id: u64) -> EditOutcome {
    let Some(t_idx) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Video track not found");
    };
    if project.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    let Some(c_idx) = project.tracks[t_idx].clips.iter().position(|c| c.id == clip_id) else {
        return EditOutcome::err("Clip not found");
    };
    let target = project.tracks[t_idx].clips[c_idx].clone();
    if let Err(e) = check_sync_locks(project, target.sync_group) {
        return EditOutcome::err(e);
    }
    project.tracks[t_idx].clips.remove(c_idx);
    if let Some(sg) = target.sync_group {
        for atr in &mut project.audio_tracks {
            if !atr.locked {
                atr.clips.retain(|ac| ac.sync_group != Some(sg));
            }
        }
    }
    EditOutcome::success("Deleted clip", Vec::new())
}

/// Split a video clip at project timeline frame `split_frame` (half-open `[start, end)` invariant, V03/V12).
/// - Preserves exact source mapping for forward, reverse, and speed-scaled clips.
/// - Splits & rebases clip-local FX keyframes with exact interpolated boundary values.
/// - Splits any linked audio clip in the same `sync_group` atomically (rejecting if locked!).
pub fn split_video_clip(
    project: &mut NleProject,
    track_id: u64,
    clip_id: u64,
    split_frame: u32,
) -> EditOutcome {
    let proj_rate = project.project_rate();
    let Some(t_idx) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Video track not found");
    };
    if project.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    let Some(c_idx) = project.tracks[t_idx].clips.iter().position(|c| c.id == clip_id) else {
        return EditOutcome::err("Clip not found");
    };
    let orig = project.tracks[t_idx].clips[c_idx].clone();
    if let Err(e) = check_sync_locks(project, orig.sync_group) {
        return EditOutcome::err(e);
    }

    let dur = orig.timeline_duration_at(proj_rate);
    if split_frame <= orig.timeline_start || split_frame >= orig.timeline_start + dur {
        return EditOutcome::err("Split frame must lie strictly inside clip interval");
    }
    let treat_still = clip_is_still_like(&orig);
    if !treat_still && orig.out_frame.saturating_sub(orig.in_frame) < 2 {
        return EditOutcome::err("Clip has insufficient source frames to split");
    }
    let rel = split_frame - orig.timeline_start;
    let right_dur = dur - rel;

    let mut left = orig.clone();
    let mut right = orig.clone();
    let right_id = project.alloc_id();
    right.id = right_id;
    right.name = format!("{} (2)", orig.name);
    right.timeline_start = split_frame;

    if treat_still {
        let spd = orig.speed.clamp(0.1, 16.0);
        let left_len = ((rel as f32) * spd).round().max(1.0) as u32;
        let right_len = ((right_dur as f32) * spd).round().max(1.0) as u32;
        left.in_frame = 0;
        left.out_frame = left_len;
        right.in_frame = 0;
        right.out_frame = right_len;
    } else {
        let src_rate = Rate::from_f64(orig.source_fps);
        let src_delta = ((rel as f64 / proj_rate.to_f64())
            * orig.speed.clamp(0.1, 16.0) as f64
            * src_rate.to_f64())
            .round()
            .max(1.0) as u32;
        if orig.reverse {
            let split_src = orig
                .out_frame
                .saturating_sub(src_delta)
                .clamp(orig.in_frame + 1, orig.out_frame - 1);
            left.in_frame = split_src;
            left.out_frame = orig.out_frame;
            right.in_frame = orig.in_frame;
            right.out_frame = split_src;
        } else {
            let split_src = orig
                .in_frame
                .saturating_add(src_delta)
                .clamp(orig.in_frame + 1, orig.out_frame - 1);
            left.in_frame = orig.in_frame;
            left.out_frame = split_src;
            right.in_frame = split_src;
            right.out_frame = orig.out_frame;
        }
    }

    // Split & rebase clip-local FX keyframes cleanly with fresh IDs on right clip (V12, V17)
    let mut left_fx = Vec::with_capacity(orig.effects.len());
    let mut right_fx = Vec::with_capacity(orig.effects.len());
    for fx in &orig.effects {
        let mut lfx = fx.clone();
        let mut rfx = clone_effect_fresh_id(project, fx);
        let mut l_kfs = Vec::new();
        let mut r_kfs = Vec::new();
        for tr in &fx.keyframes {
            let (lk, rk) = tr.split_at(rel, true);
            l_kfs.push(lk);
            r_kfs.push(rk);
        }
        lfx.keyframes = l_kfs;
        rfx.keyframes = r_kfs;
        left_fx.push(lfx);
        right_fx.push(rfx);
    }
    left.effects = left_fx;
    right.effects = right_fx;
    left.fade_out = 0;
    right.fade_in = 0;

    // Assign fresh sync group for right half if linked with audio
    let right_sync_group = orig.sync_group.map(|_| project.alloc_id());
    right.sync_group = right_sync_group;

    let mut created = vec![right_id];
    project.tracks[t_idx].clips[c_idx] = left;
    project.tracks[t_idx].clips.insert(c_idx + 1, right);

    // Split linked audio clips atomically (including reversed audio)!
    if let Some(orig_sg) = orig.sync_group {
        let mut new_audio_splits: Vec<(usize, usize, AudioClip, AudioClip)> = Vec::new();
        for (ati, atr) in project.audio_tracks.iter().enumerate() {
            for (aci, ac) in atr.clips.iter().enumerate() {
                if ac.sync_group == Some(orig_sg) {
                    let adur = ac.timeline_duration(proj_rate);
                    if split_frame > ac.timeline_start && split_frame < ac.timeline_start + adur {
                        let arel = split_frame - ac.timeline_start;
                        let asrc_fps = Rate::from_f64(ac.source_fps).to_f64().max(1.0);
                        let asrc_delta = ((arel as f64 / proj_rate.to_f64())
                            * ac.speed.clamp(0.1, 16.0) as f64
                            * asrc_fps)
                            .round()
                            .max(1.0) as u32;
                        let mut al = ac.clone();
                        let mut ar = ac.clone();
                        ar.timeline_start = split_frame;
                        ar.sync_group = right_sync_group;
                        if ac.out_frame.saturating_sub(ac.in_frame) >= 2 {
                            if ac.reverse {
                                let s_pt = ac
                                    .out_frame
                                    .saturating_sub(asrc_delta)
                                    .clamp(ac.in_frame + 1, ac.out_frame - 1);
                                al.in_frame = s_pt;
                                al.out_frame = ac.out_frame;
                                ar.in_frame = ac.in_frame;
                                ar.out_frame = s_pt;
                            } else {
                                let s_pt = ac
                                    .in_frame
                                    .saturating_add(asrc_delta)
                                    .clamp(ac.in_frame + 1, ac.out_frame - 1);
                                al.out_frame = s_pt;
                                ar.in_frame = s_pt;
                            }
                        }
                        al.fade_out_frames = 0;
                        ar.fade_in_frames = 0;
                        new_audio_splits.push((ati, aci, al, ar));
                    }
                }
            }
        }
        for (ati, aci, al, mut ar) in new_audio_splits.into_iter().rev() {
            let aid = project.alloc_id();
            ar.id = aid;
            created.push(aid);
            project.audio_tracks[ati].clips[aci] = al;
            project.audio_tracks[ati].clips.insert(aci + 1, ar);
        }
    }

    EditOutcome::success("Split clip", created)
}

/// Ripple delete a clip: removes clip + shifts downstream clips on targeted unlocked tracks & linked audio (V04).
/// Atomically rejects if ANY linked track or shifted downstream sync group is on a locked track!
pub fn ripple_delete_clip(project: &mut NleProject, track_id: u64, clip_id: u64) -> EditOutcome {
    let proj_rate = project.project_rate();
    let Some(t_idx) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Video track not found");
    };
    if project.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    let Some(c_idx) = project.tracks[t_idx].clips.iter().position(|c| c.id == clip_id) else {
        return EditOutcome::err("Clip not found");
    };
    let target = project.tracks[t_idx].clips[c_idx].clone();
    if let Err(e) = check_sync_locks(project, target.sync_group) {
        return EditOutcome::err(e);
    }
    let dur = target.timeline_duration_at(proj_rate);
    let end = target.timeline_start + dur;

    // Pre-check sync locks on ALL downstream video clips that will be shifted!
    for (ti, tr) in project.tracks.iter().enumerate() {
        if ti != t_idx && (tr.locked || !tr.targeted) {
            continue;
        }
        for c in &tr.clips {
            if c.id != clip_id && c.timeline_start >= end {
                if let Err(e) = check_sync_locks(project, c.sync_group) {
                    return EditOutcome::err(e);
                }
            }
        }
    }

    let mut shifted_sgs: Vec<u64> = Vec::new();

    // Remove target video clip and shift downstream clips on track
    project.tracks[t_idx].clips.remove(c_idx);
    for c in &mut project.tracks[t_idx].clips {
        if c.timeline_start >= end {
            c.timeline_start = c.timeline_start.saturating_sub(dur);
            if let Some(sg) = c.sync_group {
                shifted_sgs.push(sg);
            }
        }
    }
    // Shift downstream clips on other targeted unlocked tracks
    for (ti, tr) in project.tracks.iter_mut().enumerate() {
        if ti == t_idx || tr.locked || !tr.targeted {
            continue;
        }
        for c in &mut tr.clips {
            if c.timeline_start >= end {
                c.timeline_start = c.timeline_start.saturating_sub(dur);
                if let Some(sg) = c.sync_group {
                    shifted_sgs.push(sg);
                }
            }
        }
    }
    // Remove linked audio clip & shift downstream audio on targeted unlocked audio tracks or linked sync groups
    for atr in &mut project.audio_tracks {
        if atr.locked {
            continue;
        }
        if let Some(sg) = target.sync_group {
            atr.clips.retain(|ac| ac.sync_group != Some(sg));
        }
        for ac in &mut atr.clips {
            let is_shifted_linked = ac
                .sync_group
                .map(|sg| shifted_sgs.contains(&sg))
                .unwrap_or(false);
            let is_unlinked_targeted = ac.sync_group.is_none() && atr.targeted && ac.timeline_start >= end;
            if is_shifted_linked || is_unlinked_targeted {
                ac.timeline_start = ac.timeline_start.saturating_sub(dur);
            }
        }
        atr.clips.sort_by_key(|c| c.timeline_start);
    }

    EditOutcome::success("Ripple deleted clip", Vec::new())
}

/// Roll edit: move the boundary between two adjacent clips `[left][right]` by `delta_frames`
/// without changing combined span, clamped strictly to BOTH clips' available source handles (V05).
pub fn roll_edit(
    project: &mut NleProject,
    track_id: u64,
    left_clip_id: u64,
    right_clip_id: u64,
    delta_frames: i32,
) -> EditOutcome {
    if left_clip_id == right_clip_id {
        return EditOutcome::err("Roll edit requires two distinct clips");
    }
    let proj_rate = project.project_rate();
    let Some(t_idx) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Track not found");
    };
    if project.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    let Some(li) = project.tracks[t_idx].clips.iter().position(|c| c.id == left_clip_id) else {
        return EditOutcome::err("Left clip not found");
    };
    let Some(ri) = project.tracks[t_idx].clips.iter().position(|c| c.id == right_clip_id) else {
        return EditOutcome::err("Right clip not found");
    };
    let left = &project.tracks[t_idx].clips[li];
    let right = &project.tracks[t_idx].clips[ri];
    let left_sg = left.sync_group;
    let right_sg = right.sync_group;
    if let Err(e) = check_sync_locks(project, left_sg) {
        return EditOutcome::err(e);
    }
    if let Err(e) = check_sync_locks(project, right_sg) {
        return EditOutcome::err(e);
    }
    let left_dur = left.timeline_duration_at(proj_rate) as i32;
    let right_dur = right.timeline_duration_at(proj_rate) as i32;
    if left.timeline_start + left_dur as u32 != right.timeline_start {
        return EditOutcome::err("Roll edit requires adjacent clips");
    }

    let left_still = clip_is_still_like(left);
    let right_still = clip_is_still_like(right);

    // Compute handle-safe clamp for delta_frames
    let left_headroom_pos = if left_still {
        i32::MAX / 4
    } else {
        let src_rem = if left.reverse {
            left.in_frame
        } else {
            left.source_frames.saturating_sub(left.out_frame)
        };
        let l_fps = Rate::from_f64(left.source_fps).to_f64().max(1.0);
        ((src_rem as f64 / l_fps) * proj_rate.to_f64() / left.speed.max(0.1) as f64).floor() as i32
    };
    let right_headroom_neg = if right_still {
        i32::MAX / 4
    } else {
        let src_rem = if right.reverse {
            right.source_frames.saturating_sub(right.out_frame)
        } else {
            right.in_frame
        };
        let r_fps = Rate::from_f64(right.source_fps).to_f64().max(1.0);
        ((src_rem as f64 / r_fps) * proj_rate.to_f64() / right.speed.max(0.1) as f64).floor() as i32
    };

    let min_delta = -(left_dur - 1).min(right_headroom_neg);
    let max_delta = (right_dur - 1).min(left_headroom_pos);
    if min_delta > max_delta {
        return EditOutcome::err("Roll clamped at source handle limit");
    }
    let clamped = delta_frames.clamp(min_delta, max_delta);
    if clamped == 0 {
        return EditOutcome::err("Roll clamped at source handle limit");
    }

    let l_mut = &mut project.tracks[t_idx].clips[li];
    if left_still {
        l_mut.out_frame = (l_mut.out_frame as i32 + clamped).max(l_mut.in_frame as i32 + 1) as u32;
    } else {
        let l_fps = Rate::from_f64(l_mut.source_fps).to_f64().max(1.0);
        let l_src_d = ((clamped as f64 / proj_rate.to_f64()) * l_mut.speed.max(0.1) as f64 * l_fps).round() as i32;
        if l_mut.reverse {
            l_mut.in_frame = (l_mut.in_frame as i32 - l_src_d)
                .clamp(0, l_mut.out_frame as i32 - 1) as u32;
        } else {
            l_mut.out_frame = (l_mut.out_frame as i32 + l_src_d)
                .max(l_mut.in_frame as i32 + 1) as u32;
            l_mut.out_frame = l_mut.out_frame.min(l_mut.source_frames.max(l_mut.in_frame + 1));
        }
    }

    let r_mut = &mut project.tracks[t_idx].clips[ri];
    r_mut.timeline_start = (r_mut.timeline_start as i32 + clamped).max(0) as u32;
    if right_still {
        r_mut.out_frame = (r_mut.out_frame as i32 - clamped).max(r_mut.in_frame as i32 + 1) as u32;
    } else {
        let r_fps = Rate::from_f64(r_mut.source_fps).to_f64().max(1.0);
        let r_src_d = ((clamped as f64 / proj_rate.to_f64()) * r_mut.speed.max(0.1) as f64 * r_fps).round() as i32;
        if r_mut.reverse {
            r_mut.out_frame = (r_mut.out_frame as i32 - r_src_d)
                .max(r_mut.in_frame as i32 + 1) as u32;
            r_mut.out_frame = r_mut.out_frame.min(r_mut.source_frames.max(r_mut.in_frame + 1));
        } else {
            r_mut.in_frame = (r_mut.in_frame as i32 + r_src_d)
                .clamp(0, r_mut.out_frame as i32 - 1) as u32;
        }
    }

    // QA-028: keep linked audio clips synchronized across roll edits!
    let l_snap = project.tracks[t_idx].clips[li].clone();
    let r_snap = project.tracks[t_idx].clips[ri].clone();
    sync_linked_audio_from_video(project, &l_snap);
    sync_linked_audio_from_video(project, &r_snap);

    let mut out = EditOutcome::success("Roll edit applied", Vec::new());
    if clamped != delta_frames {
        out.warnings.push(format!(
            "Clamped roll delta from {delta_frames} to {clamped} frames due to source handle limit"
        ));
    }
    out
}

/// Slip edit: shifts clip's `in_frame` & `out_frame` by `delta_source_frames` within `[0, source_frames]`,
/// keeping timeline placement and duration 100% invariant (V05).
pub fn slip_clip(
    project: &mut NleProject,
    track_id: u64,
    clip_id: u64,
    delta_source_frames: i32,
) -> EditOutcome {
    let Some(t_idx) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Track not found");
    };
    if project.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    let Some(c_idx) = project.tracks[t_idx].clips.iter().position(|c| c.id == clip_id) else {
        return EditOutcome::err("Clip not found");
    };
    let sg = project.tracks[t_idx].clips[c_idx].sync_group;
    if let Err(e) = check_sync_locks(project, sg) {
        return EditOutcome::err(e);
    }
    let c = &project.tracks[t_idx].clips[c_idx];
    if clip_is_still_like(c) {
        return EditOutcome::err("Cannot slip still image or procedural clip");
    }
    let min_d = -(c.in_frame as i32);
    let max_d = c.source_frames.saturating_sub(c.out_frame) as i32;
    if min_d > max_d {
        return EditOutcome::err("Slip clamped at source handle limit");
    }
    let clamped = delta_source_frames.clamp(min_d, max_d);
    if delta_source_frames != 0 && clamped == 0 {
        return EditOutcome::err("Slip clamped at source handle limit");
    }
    let c_mut = &mut project.tracks[t_idx].clips[c_idx];
    c_mut.in_frame = (c_mut.in_frame as i32 + clamped) as u32;
    c_mut.out_frame = (c_mut.out_frame as i32 + clamped) as u32;
    let snap = c_mut.clone();
    sync_linked_audio_from_video(project, &snap);
    let mut out = EditOutcome::success("Slip edit applied", Vec::new());
    if clamped != delta_source_frames {
        out.warnings.push(format!(
            "Slip clamped from {delta_source_frames} to {clamped} frames at source boundary"
        ));
    }
    out
}

/// Slide edit: moves `clip_id` by `delta_frames` while trimming its adjacent left and right neighbors
/// so the combined 3-clip span remains invariant and source handles are respected (V05).
pub fn slide_clip(
    project: &mut NleProject,
    track_id: u64,
    clip_id: u64,
    delta_frames: i32,
) -> EditOutcome {
    let proj_rate = project.project_rate();
    let Some(t_idx) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Track not found");
    };
    if project.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    // Stage on sorted copy first so failed slide leaves `project` 100% untouched!
    let mut sorted_clips = project.tracks[t_idx].clips.clone();
    sorted_clips.sort_by_key(|c| c.timeline_start);
    let Some(ci) = sorted_clips.iter().position(|c| c.id == clip_id) else {
        return EditOutcome::err("Clip not found");
    };
    let cur = &sorted_clips[ci];
    let cur_start = cur.timeline_start as i32;
    let cur_end = cur.timeline_end_at(proj_rate) as i32;

    let mut min_d = -cur_start;
    let mut max_d = i32::MAX / 4;

    let has_left = ci > 0 && sorted_clips[ci - 1].timeline_end_at(proj_rate) as i32 == cur_start;
    let has_right = ci + 1 < sorted_clips.len()
        && sorted_clips[ci + 1].timeline_start as i32 == cur_end;

    // QA-028: validate linked audio locks for cur, left, and right before mutating!
    let cur_sg = cur.sync_group;
    let left_sg = if has_left { sorted_clips[ci - 1].sync_group } else { None };
    let right_sg = if has_right { sorted_clips[ci + 1].sync_group } else { None };
    if let Err(e) = check_sync_locks(project, cur_sg) { return EditOutcome::err(e); }
    if let Err(e) = check_sync_locks(project, left_sg) { return EditOutcome::err(e); }
    if let Err(e) = check_sync_locks(project, right_sg) { return EditOutcome::err(e); }

    if has_left {
        let l = &sorted_clips[ci - 1];
        let l_dur = l.timeline_duration_at(proj_rate) as i32;
        min_d = min_d.max(-(l_dur - 1));
        let l_still = clip_is_still_like(l);
        if !l_still {
            let rem = if l.reverse {
                l.in_frame
            } else {
                l.source_frames.saturating_sub(l.out_frame)
            };
            let l_fps = Rate::from_f64(l.source_fps).to_f64().max(1.0);
            let max_grow = ((rem as f64 / l_fps) * proj_rate.to_f64() / l.speed.max(0.1) as f64).floor() as i32;
            max_d = max_d.min(max_grow);
        }
    }
    if has_right {
        let r = &sorted_clips[ci + 1];
        let r_dur = r.timeline_duration_at(proj_rate) as i32;
        max_d = max_d.min(r_dur - 1);
        let r_still = clip_is_still_like(r);
        if !r_still {
            let rem = if r.reverse {
                r.source_frames.saturating_sub(r.out_frame)
            } else {
                r.in_frame
            };
            let r_fps = Rate::from_f64(r.source_fps).to_f64().max(1.0);
            let max_left = ((rem as f64 / r_fps) * proj_rate.to_f64() / r.speed.max(0.1) as f64).floor() as i32;
            min_d = min_d.max(-max_left);
        }
    }

    if min_d > max_d {
        return EditOutcome::err("Slide clamped at neighbor handle limit");
    }
    let clamped = delta_frames.clamp(min_d, max_d);
    if clamped == 0 {
        return EditOutcome::err("Slide clamped at neighbor handle limit");
    }

    sorted_clips[ci].timeline_start = (cur_start + clamped) as u32;
    if has_left {
        let l = &mut sorted_clips[ci - 1];
        let l_still = clip_is_still_like(l);
        if l_still {
            l.out_frame = (l.out_frame as i32 + clamped).max(l.in_frame as i32 + 1) as u32;
        } else {
            let l_fps = Rate::from_f64(l.source_fps).to_f64().max(1.0);
            let ld = ((clamped as f64 / proj_rate.to_f64()) * l.speed.max(0.1) as f64 * l_fps).round() as i32;
            if l.reverse {
                l.in_frame = (l.in_frame as i32 - ld).clamp(0, l.out_frame as i32 - 1) as u32;
            } else {
                l.out_frame = (l.out_frame as i32 + ld).max(l.in_frame as i32 + 1) as u32;
                l.out_frame = l.out_frame.min(l.source_frames.max(l.in_frame + 1));
            }
        }
    }
    if has_right {
        let r = &mut sorted_clips[ci + 1];
        r.timeline_start = (r.timeline_start as i32 + clamped).max(0) as u32;
        let r_still = clip_is_still_like(r);
        if r_still {
            r.out_frame = (r.out_frame as i32 - clamped).max(r.in_frame as i32 + 1) as u32;
        } else {
            let r_fps = Rate::from_f64(r.source_fps).to_f64().max(1.0);
            let rd = ((clamped as f64 / proj_rate.to_f64()) * r.speed.max(0.1) as f64 * r_fps).round() as i32;
            if r.reverse {
                r.out_frame = (r.out_frame as i32 - rd).max(r.in_frame as i32 + 1) as u32;
                r.out_frame = r.out_frame.min(r.source_frames.max(r.in_frame + 1));
            } else {
                r.in_frame = (r.in_frame as i32 + rd).clamp(0, r.out_frame as i32 - 1) as u32;
            }
        }
    }

    // Commit sorted clips and mirror slide edits onto linked audio clips!
    let cur_snap = sorted_clips[ci].clone();
    let left_snap = if has_left { Some(sorted_clips[ci - 1].clone()) } else { None };
    let right_snap = if has_right { Some(sorted_clips[ci + 1].clone()) } else { None };
    project.tracks[t_idx].clips = sorted_clips;
    sync_linked_audio_from_video(project, &cur_snap);
    if let Some(ls) = left_snap { sync_linked_audio_from_video(project, &ls); }
    if let Some(rs) = right_snap { sync_linked_audio_from_video(project, &rs); }
    let mut out = EditOutcome::success("Slide edit applied", Vec::new());
    if clamped != delta_frames {
        out.warnings.push(format!(
            "Clamped slide delta from {delta_frames} to {clamped} frames due to handle limit"
        ));
    }
    out
}

/// Insert a clip at `at_frame`: splits any clip spanning `at_frame` and ripples downstream clips
/// by the inserted rational timeline duration (`timeline_duration_at(proj.project_rate())`) so ZERO clips overlap (V06 / ENG-T14).
pub fn insert_clip(project: &mut NleProject, track_id: u64, mut new_clip: VideoClip, at_frame: u32) -> EditOutcome {
    if let Err(e) = validate_incoming_clip(&new_clip) {
        return EditOutcome::err(e);
    }
    let proj_rate = project.project_rate();
    let Some(t_idx) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Track not found");
    };
    if project.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    if let Err(e) = check_sync_locks(project, new_clip.sync_group) {
        return EditOutcome::err(e);
    }
    if !clip_is_still_like(&new_clip) && new_clip.source_frames < new_clip.out_frame {
        new_clip.source_frames = new_clip.out_frame;
    }

    // Pre-check sync locks on any spanning clip and all downstream clips that will ripple!
    for c in &project.tracks[t_idx].clips {
        let c_end = c.timeline_end_at(proj_rate);
        let spans = c.timeline_start < at_frame && c_end > at_frame;
        let downstream = c.timeline_start >= at_frame;
        if spans || downstream {
            if let Err(e) = check_sync_locks(project, c.sync_group) {
                return EditOutcome::err(e);
            }
        }
    }

    let mut staged = project.clone();
    let dur = new_clip.timeline_duration_at(proj_rate);

    // Split any clip strictly spanning `at_frame`
    let spanning = staged.tracks[t_idx]
        .clips
        .iter()
        .find(|c| c.timeline_start < at_frame && c.timeline_end_at(proj_rate) > at_frame)
        .map(|c| c.id);
    if let Some(cid) = spanning {
        let split_res = split_video_clip(&mut staged, track_id, cid, at_frame);
        if !split_res.ok {
            return split_res;
        }
    }

    // Split any unlinked audio clip spanning `at_frame` on targeted unlocked audio tracks
    for ati in 0..staged.audio_tracks.len() {
        if staged.audio_tracks[ati].locked || !staged.audio_tracks[ati].targeted {
            continue;
        }
        let span_aci = staged.audio_tracks[ati]
            .clips
            .iter()
            .position(|ac| {
                ac.sync_group.is_none()
                    && ac.timeline_start < at_frame
                    && ac.timeline_end(proj_rate) > at_frame
            });
        if let Some(aci) = span_aci {
            let _ = split_unlinked_audio_clip_at(&mut staged, ati, aci, at_frame, proj_rate);
        }
    }

    // Ripple downstream clips on this track (and their linked audio clips — QA-028!)
    let new_sg = new_clip.sync_group;
    let mut moved_sgs: Vec<u64> = Vec::new();
    for c in &mut staged.tracks[t_idx].clips {
        if c.timeline_start >= at_frame {
            c.timeline_start = c.timeline_start.saturating_add(dur);
            if let Some(sg) = c.sync_group {
                moved_sgs.push(sg);
            }
        }
    }
    for atr in &mut staged.audio_tracks {
        if atr.locked {
            continue;
        }
        for ac in &mut atr.clips {
            if new_sg.is_some() && ac.sync_group == new_sg {
                continue;
            }
            let is_moved_linked = ac.sync_group.map(|sg| moved_sgs.contains(&sg)).unwrap_or(false);
            let is_unlinked_targeted = ac.sync_group.is_none() && atr.targeted && ac.timeline_start >= at_frame;
            if is_moved_linked || is_unlinked_targeted {
                ac.timeline_start = ac.timeline_start.saturating_add(dur);
            }
        }
        atr.clips.sort_by_key(|c| c.timeline_start);
    }

    let id = staged.alloc_id();
    new_clip.id = id;
    new_clip.timeline_start = at_frame;
    let inserted_snap = new_clip.clone();
    staged.tracks[t_idx].clips.push(new_clip);
    staged.tracks[t_idx].clips.sort_by_key(|c| c.timeline_start);
    sync_linked_audio_from_video(&mut staged, &inserted_snap);

    *project = staged;
    EditOutcome::success("Inserted clip", vec![id])
}

/// Overwrite an interval `[at_frame, at_frame + dur)` on `track_id`: cleanly trims/splits/removes
/// covered fragments while preserving unaffected pieces — ZERO invisible overlaps (V06 / ENG-T14).
pub fn overwrite_clip(project: &mut NleProject, track_id: u64, mut new_clip: VideoClip, at_frame: u32) -> EditOutcome {
    if let Err(e) = validate_incoming_clip(&new_clip) {
        return EditOutcome::err(e);
    }
    let proj_rate = project.project_rate();
    let Some(t_idx) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Track not found");
    };
    if project.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    if let Err(e) = check_sync_locks(project, new_clip.sync_group) {
        return EditOutcome::err(e);
    }
    if !clip_is_still_like(&new_clip) && new_clip.source_frames < new_clip.out_frame {
        new_clip.source_frames = new_clip.out_frame;
    }

    let dur = new_clip.timeline_duration_at(proj_rate);
    let end = at_frame.saturating_add(dur);

    // Pre-check sync locks on ALL video clips overlapping `[at_frame, end)` BEFORE mutating!
    for c in &project.tracks[t_idx].clips {
        let overlaps = !(c.timeline_end_at(proj_rate) <= at_frame || c.timeline_start >= end);
        if overlaps {
            if let Err(e) = check_sync_locks(project, c.sync_group) {
                return EditOutcome::err(e);
            }
        }
    }

    let mut staged = project.clone();

    // Split any clip crossing `at_frame` or `end` so every existing clip is either wholly inside or wholly outside
    let cross_start = staged.tracks[t_idx]
        .clips
        .iter()
        .find(|c| c.timeline_start < at_frame && c.timeline_end_at(proj_rate) > at_frame)
        .map(|c| c.id);
    if let Some(cid) = cross_start {
        let split_res = split_video_clip(&mut staged, track_id, cid, at_frame);
        if !split_res.ok {
            return split_res;
        }
    }
    let cross_end = staged.tracks[t_idx]
        .clips
        .iter()
        .find(|c| c.timeline_start < end && c.timeline_end_at(proj_rate) > end)
        .map(|c| c.id);
    if let Some(cid) = cross_end {
        let split_res = split_video_clip(&mut staged, track_id, cid, end);
        if !split_res.ok {
            return split_res;
        }
    }

    // Split & remove any unlinked audio fragments inside `[at_frame, end)` on targeted unlocked audio tracks
    let new_sg = new_clip.sync_group;
    for ati in 0..staged.audio_tracks.len() {
        if staged.audio_tracks[ati].locked || !staged.audio_tracks[ati].targeted {
            continue;
        }
        if let Some(aci) = staged.audio_tracks[ati].clips.iter().position(|ac| {
            ac.sync_group.is_none()
                && ac.timeline_start < at_frame
                && ac.timeline_end(proj_rate) > at_frame
        }) {
            let _ = split_unlinked_audio_clip_at(&mut staged, ati, aci, at_frame, proj_rate);
        }
        if let Some(aci) = staged.audio_tracks[ati].clips.iter().position(|ac| {
            ac.sync_group.is_none()
                && ac.timeline_start < end
                && ac.timeline_end(proj_rate) > end
        }) {
            let _ = split_unlinked_audio_clip_at(&mut staged, ati, aci, end, proj_rate);
        }
        staged.audio_tracks[ati].clips.retain(|ac| {
            if ac.sync_group.is_some() {
                return true;
            }
            ac.timeline_end(proj_rate) <= at_frame || ac.timeline_start >= end
        });
    }

    // Remove all video fragments lying inside [at_frame, end) (and their linked audio fragments — QA-028!)
    let mut removed_sgs: Vec<u64> = Vec::new();
    staged.tracks[t_idx].clips.retain(|c| {
        let keep = c.timeline_end_at(proj_rate) <= at_frame || c.timeline_start >= end;
        if !keep {
            if let Some(sg) = c.sync_group {
                if Some(sg) != new_sg {
                    removed_sgs.push(sg);
                }
            }
        }
        keep
    });
    if !removed_sgs.is_empty() {
        for atr in &mut staged.audio_tracks {
            if !atr.locked {
                atr.clips.retain(|ac| {
                    !ac.sync_group
                        .map(|sg| removed_sgs.contains(&sg))
                        .unwrap_or(false)
                });
            }
        }
    }

    let id = staged.alloc_id();
    new_clip.id = id;
    new_clip.timeline_start = at_frame;
    let ov_snap = new_clip.clone();
    staged.tracks[t_idx].clips.push(new_clip);
    staged.tracks[t_idx].clips.sort_by_key(|c| c.timeline_start);
    sync_linked_audio_from_video(&mut staged, &ov_snap);

    *project = staged;
    EditOutcome::success("Overwrote clip", vec![id])
}

/// Lift (leaves gap) or Extract (ripples gap closed) a timeline interval `[range_start, range_end)` (Doc 3 §7.2).
pub fn lift_or_extract_range(
    project: &mut NleProject,
    track_id: u64,
    range_start: u32,
    range_end: u32,
    extract_ripple: bool,
) -> EditOutcome {
    if range_end <= range_start {
        return EditOutcome::err("Invalid range");
    }
    let proj_rate = project.project_rate();
    let Some(t_idx) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Track not found");
    };
    if project.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }

    // Pre-check sync locks BEFORE any split or mutation!
    for c in &project.tracks[t_idx].clips {
        let c_end = c.timeline_end_at(proj_rate);
        let overlaps = !(c_end <= range_start || c.timeline_start >= range_end);
        let downstream = extract_ripple && c_end > range_end;
        if overlaps || downstream {
            if let Err(e) = check_sync_locks(project, c.sync_group) {
                return EditOutcome::err(e);
            }
        }
    }

    let mut staged = project.clone();

    let cross_s = staged.tracks[t_idx]
        .clips
        .iter()
        .find(|c| c.timeline_start < range_start && c.timeline_end_at(proj_rate) > range_start)
        .map(|c| c.id);
    if let Some(cid) = cross_s {
        let res = split_video_clip(&mut staged, track_id, cid, range_start);
        if !res.ok {
            return res;
        }
    }
    let cross_e = staged.tracks[t_idx]
        .clips
        .iter()
        .find(|c| c.timeline_start < range_end && c.timeline_end_at(proj_rate) > range_end)
        .map(|c| c.id);
    if let Some(cid) = cross_e {
        let res = split_video_clip(&mut staged, track_id, cid, range_end);
        if !res.ok {
            return res;
        }
    }

    // Split any unlinked audio clips crossing `range_start` or `range_end` on targeted unlocked audio tracks
    for ati in 0..staged.audio_tracks.len() {
        if staged.audio_tracks[ati].locked || !staged.audio_tracks[ati].targeted {
            continue;
        }
        if let Some(aci) = staged.audio_tracks[ati].clips.iter().position(|ac| {
            ac.sync_group.is_none()
                && ac.timeline_start < range_start
                && ac.timeline_end(proj_rate) > range_start
        }) {
            let _ = split_unlinked_audio_clip_at(&mut staged, ati, aci, range_start, proj_rate);
        }
        if let Some(aci) = staged.audio_tracks[ati].clips.iter().position(|ac| {
            ac.sync_group.is_none()
                && ac.timeline_start < range_end
                && ac.timeline_end(proj_rate) > range_end
        }) {
            let _ = split_unlinked_audio_clip_at(&mut staged, ati, aci, range_end, proj_rate);
        }
    }

    let mut removed_sgs: Vec<u64> = Vec::new();
    for c in &staged.tracks[t_idx].clips {
        let in_range = !(c.timeline_end_at(proj_rate) <= range_start || c.timeline_start >= range_end);
        if in_range {
            if let Some(sg) = c.sync_group {
                removed_sgs.push(sg);
            }
        }
    }

    // Remove video fragments in [range_start, range_end)
    staged.tracks[t_idx]
        .clips
        .retain(|c| c.timeline_end_at(proj_rate) <= range_start || c.timeline_start >= range_end);

    // Remove matching linked & targeted unlinked audio fragments in [range_start, range_end)
    for atr in &mut staged.audio_tracks {
        if atr.locked {
            continue;
        }
        atr.clips.retain(|ac| {
            let linked_removed = ac.sync_group.map(|sg| removed_sgs.contains(&sg)).unwrap_or(false);
            if linked_removed {
                return false;
            }
            if ac.sync_group.is_none()
                && atr.targeted
                && ac.timeline_start >= range_start
                && ac.timeline_end(proj_rate) <= range_end
            {
                return false;
            }
            true
        });
    }

    if extract_ripple {
        let gap = range_end - range_start;
        let mut shifted_sgs: Vec<u64> = Vec::new();
        for c in &mut staged.tracks[t_idx].clips {
            if c.timeline_start >= range_end {
                c.timeline_start = c.timeline_start.saturating_sub(gap);
                if let Some(sg) = c.sync_group {
                    shifted_sgs.push(sg);
                }
            }
        }
        // Ripple linked & targeted unlinked downstream audio clips atomically by exact `gap`!
        for atr in &mut staged.audio_tracks {
            if atr.locked {
                continue;
            }
            for ac in &mut atr.clips {
                let is_linked_shifted = ac.sync_group.map(|sg| shifted_sgs.contains(&sg)).unwrap_or(false);
                let is_unlinked_targeted = ac.sync_group.is_none() && atr.targeted && ac.timeline_start >= range_end;
                if is_linked_shifted || is_unlinked_targeted {
                    ac.timeline_start = ac.timeline_start.saturating_sub(gap);
                }
            }
            atr.clips.sort_by_key(|c| c.timeline_start);
        }
    }

    *project = staged;
    EditOutcome::success(if extract_ripple { "Extracted range" } else { "Lifted range" }, Vec::new())
}

/// Rate stretch clip to match `target_duration` frames, updating speed & rescaling clip-local keyframes (V07/V12).
pub fn rate_stretch_clip(
    project: &mut NleProject,
    track_id: u64,
    clip_id: u64,
    target_duration: u32,
) -> EditOutcome {
    if target_duration == 0 {
        return EditOutcome::err("Target duration must be >= 1 frame");
    }
    let proj_rate = project.project_rate();
    let Some(t_idx) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Track not found");
    };
    if project.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    let Some(c_idx) = project.tracks[t_idx].clips.iter().position(|c| c.id == clip_id) else {
        return EditOutcome::err("Clip not found");
    };
    let sg = project.tracks[t_idx].clips[c_idx].sync_group;
    if let Err(e) = check_sync_locks(project, sg) {
        return EditOutcome::err(e);
    }
    let c = &mut project.tracks[t_idx].clips[c_idx];
    let old_dur = c.timeline_duration_at(proj_rate);
    let treat_still = clip_is_still_like(c);
    let base_1x = crate::timecode::clip_timeline_duration_rational(
        c.in_frame,
        c.out_frame,
        1.0,
        treat_still,
        Rate::from_f64(c.source_fps),
        proj_rate,
    ) as f32;
    c.speed = (base_1x / target_duration as f32).clamp(0.1, 16.0);
    let new_dur = c.timeline_duration_at(proj_rate);
    for fx in &mut c.effects {
        for kf in &mut fx.keyframes {
            kf.rescale_duration(old_dur, new_dur);
        }
    }
    let snap = c.clone();
    sync_linked_audio_from_video(project, &snap);
    EditOutcome::success("Rate stretched clip", Vec::new())
}

/// Move a video clip (and its linked audio clip(s) atomically) to `new_start` (QA-028).
pub fn move_clip(
    project: &mut NleProject,
    track_id: u64,
    clip_id: u64,
    new_start: u32,
    target_track_id: Option<u64>,
) -> EditOutcome {
    let Some(src_ti) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Track not found");
    };
    if project.tracks[src_ti].locked {
        return EditOutcome::err("Track is locked");
    }
    let dst_ti = match target_track_id {
        Some(tid) => match project.tracks.iter().position(|t| t.id == tid) {
            Some(i) => i,
            None => return EditOutcome::err("Target track not found"),
        },
        None => src_ti,
    };
    if project.tracks[dst_ti].locked {
        return EditOutcome::err("Target track is locked");
    }
    let Some(c_idx) = project.tracks[src_ti].clips.iter().position(|c| c.id == clip_id) else {
        return EditOutcome::err("Clip not found");
    };
    let sg = project.tracks[src_ti].clips[c_idx].sync_group;
    if let Err(e) = check_sync_locks(project, sg) {
        return EditOutcome::err(e);
    }
    let mut moved = project.tracks[src_ti].clips.remove(c_idx);
    moved.timeline_start = new_start;
    let snap = moved.clone();
    project.tracks[dst_ti].clips.push(moved);
    project.tracks[dst_ti].clips.sort_by_key(|c| c.timeline_start);
    sync_linked_audio_from_video(project, &snap);
    EditOutcome::success(format!("Moved clip to frame {new_start}"), Vec::new())
}

/// Trim a video clip's timeline start / source in / source out (and its linked audio atomically — QA-028).
pub fn trim_clip(
    project: &mut NleProject,
    track_id: u64,
    clip_id: u64,
    new_start: u32,
    new_in: u32,
    new_out: u32,
) -> EditOutcome {
    if new_out <= new_in {
        return EditOutcome::err("Trim out_frame must be strictly greater than in_frame");
    }
    let Some(t_idx) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Track not found");
    };
    if project.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    let Some(c_idx) = project.tracks[t_idx].clips.iter().position(|c| c.id == clip_id) else {
        return EditOutcome::err("Clip not found");
    };
    let sg = project.tracks[t_idx].clips[c_idx].sync_group;
    if let Err(e) = check_sync_locks(project, sg) {
        return EditOutcome::err(e);
    }
    let c = &mut project.tracks[t_idx].clips[c_idx];
    let treat_still = clip_is_still_like(c);
    let max_out = if treat_still { 10_000_000 } else { c.source_frames.max(2) };
    let clamped_in = new_in.min(max_out.saturating_sub(1));
    let clamped_out = new_out.clamp(clamped_in + 1, max_out.max(clamped_in + 1));
    c.timeline_start = new_start;
    c.in_frame = clamped_in;
    c.out_frame = clamped_out;
    let snap = c.clone();
    project.tracks[t_idx].clips.sort_by_key(|x| x.timeline_start);
    sync_linked_audio_from_video(project, &snap);
    EditOutcome::success("Trimmed clip", Vec::new())
}

/// Explicitly unlink a video clip from its linked audio clip(s) so A/V can be edited independently (QA-028).
pub fn unlink_clip(project: &mut NleProject, track_id: u64, clip_id: u64) -> EditOutcome {
    let Some(t_idx) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Track not found");
    };
    if project.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    let Some(c_idx) = project.tracks[t_idx].clips.iter().position(|c| c.id == clip_id) else {
        return EditOutcome::err("Clip not found");
    };
    let sg_opt = project.tracks[t_idx].clips[c_idx].sync_group;
    let Some(sg) = sg_opt else {
        return EditOutcome::err("Clip is not linked to audio");
    };
    if let Err(e) = check_sync_locks(project, Some(sg)) {
        return EditOutcome::err(e);
    }
    project.tracks[t_idx].clips[c_idx].sync_group = None;
    for atr in &mut project.audio_tracks {
        for ac in &mut atr.clips {
            if ac.sync_group == Some(sg) {
                ac.sync_group = None;
            }
        }
    }
    EditOutcome::success("Unlinked audio from clip", Vec::new())
}

/// Freeze-frame hold on a clip at `timeline_frame` (V07).
pub fn freeze_clip_at(
    project: &mut NleProject,
    track_id: u64,
    clip_id: u64,
    timeline_frame: u32,
) -> EditOutcome {
    let proj_rate = project.project_rate();
    let Some(t_idx) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Track not found");
    };
    if project.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    let Some(c_idx) = project.tracks[t_idx].clips.iter().position(|c| c.id == clip_id) else {
        return EditOutcome::err("Clip not found");
    };
    let sg = project.tracks[t_idx].clips[c_idx].sync_group;
    if let Err(e) = check_sync_locks(project, sg) {
        return EditOutcome::err(e);
    }
    let c = &mut project.tracks[t_idx].clips[c_idx];
    if let Some((src_f, _, _, _)) = c.source_frame_at_rate(timeline_frame, proj_rate) {
        c.freeze_frame = Some(src_f);
        EditOutcome::success(format!("Frozen at source frame {src_f}"), Vec::new())
    } else {
        EditOutcome::err("Playhead is outside clip")
    }
}

/// Transactional Undo/Redo manager storing immutable snapshots of `(RenderConfig, NleProject)`
/// with monotonic document revision counter for stale-render cancellation (Doc 3 §§6.2, 11.2, V13, V23).
#[derive(Debug, Clone)]
pub struct DocumentSnapshot {
    pub label: String,
    pub revision: u64,
    pub config: RenderConfig,
    pub nle: NleProject,
}

pub struct UndoHistory {
    undo_stack: VecDeque<DocumentSnapshot>,
    redo_stack: Vec<DocumentSnapshot>,
    pub revision: u64,
    max_depth: usize,
}

impl Default for UndoHistory {
    fn default() -> Self {
        Self::new(64)
    }
}

impl UndoHistory {
    pub fn new(max_depth: usize) -> Self {
        Self {
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            revision: 1,
            max_depth: max_depth.max(4),
        }
    }

    pub fn set_max_depth(&mut self, max_depth: usize) {
        self.max_depth = max_depth.clamp(10, 500);
        while self.undo_stack.len() > self.max_depth {
            self.undo_stack.pop_front();
        }
    }

    pub fn push_before_edit(&mut self, label: impl Into<String>, config: &RenderConfig, nle: &NleProject) -> u64 {
        while self.undo_stack.len() >= self.max_depth {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(DocumentSnapshot {
            label: label.into(),
            revision: self.revision,
            config: config.clone(),
            nle: nle.clone(),
        });
        self.redo_stack.clear();
        self.revision += 1;
        self.revision
    }

    pub fn undo(&mut self, cur_cfg: &mut RenderConfig, cur_nle: &mut NleProject) -> Option<String> {
        let prev = self.undo_stack.pop_back()?;
        let label = prev.label.clone();
        self.redo_stack.push(DocumentSnapshot {
            label: label.clone(),
            revision: self.revision,
            config: cur_cfg.clone(),
            nle: cur_nle.clone(),
        });
        *cur_cfg = prev.config;
        *cur_nle = prev.nle;
        self.revision += 1;
        Some(label)
    }

    pub fn redo(&mut self, cur_cfg: &mut RenderConfig, cur_nle: &mut NleProject) -> Option<String> {
        let next = self.redo_stack.pop()?;
        let label = next.label.clone();
        self.undo_stack.push_back(DocumentSnapshot {
            label: label.clone(),
            revision: self.revision,
            config: cur_cfg.clone(),
            nle: cur_nle.clone(),
        });
        *cur_cfg = next.config;
        *cur_nle = next.nle;
        self.revision += 1;
        Some(label)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo_stack.back().map(|s| s.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo_stack.last().map(|s| s.label.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_linked_project_mixed_fps() -> NleProject {
        let mut proj = NleProject::default();
        proj.fps = 30.0;
        proj.fps_rational = "30/1".into();
        // V1 clip 1: 24fps source, in=12..36 (24 src frames = 1.0s = 30 timeline frames at 30fps)
        proj.tracks[0].clips.push(VideoClip {
            id: 10,
            name: "Shot24A".into(),
            source_fps: 24.0,
            source_frames: 120,
            timeline_start: 0,
            in_frame: 12,
            out_frame: 36,
            speed: 1.0,
            sync_group: Some(500),
            ..VideoClip::default()
        });
        proj.audio_tracks[0].clips.push(AudioClip {
            id: 20,
            name: "Audio24A".into(),
            source_fps: 24.0,
            source_frames: 120,
            timeline_start: 0,
            in_frame: 12,
            out_frame: 36,
            speed: 1.0,
            sync_group: Some(500),
            ..AudioClip::default()
        });
        // V1 clip 2: adjacent at frame 30..60 (24fps source, in=24..48)
        proj.tracks[0].clips.push(VideoClip {
            id: 11,
            name: "Shot24B".into(),
            source_fps: 24.0,
            source_frames: 120,
            timeline_start: 30,
            in_frame: 24,
            out_frame: 48,
            speed: 1.0,
            sync_group: Some(501),
            ..VideoClip::default()
        });
        proj.audio_tracks[0].clips.push(AudioClip {
            id: 21,
            name: "Audio24B".into(),
            source_fps: 24.0,
            source_frames: 120,
            timeline_start: 30,
            in_frame: 24,
            out_frame: 48,
            speed: 1.0,
            sync_group: Some(501),
            ..AudioClip::default()
        });
        proj.next_id = 600;
        proj
    }

    #[test]
    fn set_clip_speed_and_reverse_sync_linked_audio_and_reject_locked_atomically() {
        let mut proj = make_linked_project_mixed_fps();
        let tid = proj.tracks[0].id;
        let rate = proj.project_rate();

        // 1. Reject non-finite / non-positive speed with zero mutation
        let snap_json = serde_json::to_string(&proj).unwrap();
        assert!(!set_clip_speed(&mut proj, tid, 10, f32::NAN, false).ok);
        assert!(!set_clip_speed(&mut proj, tid, 10, 0.0, false).ok);
        assert!(!set_clip_speed(&mut proj, tid, 10, -2.0, false).ok);
        assert_eq!(serde_json::to_string(&proj).unwrap(), snap_json);

        // 2. Reject locked linked audio track with zero mutation for both speed and reverse!
        proj.audio_tracks[0].locked = true;
        let locked_json = serde_json::to_string(&proj).unwrap();
        assert!(!set_clip_speed(&mut proj, tid, 10, 2.0, false).ok);
        assert!(!set_clip_reverse(&mut proj, tid, 10, true).ok);
        assert!(!unlink_clip(&mut proj, tid, 10).ok);
        assert_eq!(serde_json::to_string(&proj).unwrap(), locked_json);
        proj.audio_tracks[0].locked = false;

        // 3. preserve_timeline_dur == true: 2.0x speed doubles source span (12..60 = 48 frames @ 24fps = 30 frames @ 30fps)
        let r_pres = set_clip_speed(&mut proj, tid, 10, 2.0, true);
        assert!(r_pres.ok, "preserve_timeline_dur speed failed: {}", r_pres.message);
        let vc = &proj.tracks[0].clips[0];
        let ac = &proj.audio_tracks[0].clips[0];
        assert_eq!(vc.speed, 2.0);
        assert_eq!(ac.speed, 2.0);
        assert_eq!(vc.out_frame, 60);
        assert_eq!(ac.out_frame, 60);
        assert_eq!(vc.timeline_duration_at(rate), 30);
        assert_eq!(ac.timeline_duration(rate), 30);

        // 4. preserve_timeline_dur == false: slowing clip 10 to 0.5x expands [0, 30) -> [0, 120),
        // removing/trimming overlapped clip 11 and its linked audio cleanly!
        let r_slow = set_clip_speed(&mut proj, tid, 10, 0.5, false);
        assert!(r_slow.ok);
        assert_eq!(proj.tracks[0].clips.len(), 1);
        assert_eq!(proj.audio_tracks[0].clips.len(), 1);
        assert_eq!(proj.tracks[0].clips[0].timeline_duration_at(rate), 120);
        assert_eq!(proj.audio_tracks[0].clips[0].timeline_duration(rate), 120);

        // 5. set_clip_reverse syncs AudioClip.reverse in lockstep
        let r_rev = set_clip_reverse(&mut proj, tid, 10, true);
        assert!(r_rev.ok);
        assert!(proj.tracks[0].clips[0].reverse);
        assert!(proj.audio_tracks[0].clips[0].reverse);
    }

    #[test]
    fn mixed_fps_insert_overwrite_roll_slip_slide_lift_extract_sync_linked_audio() {
        let mut proj = make_linked_project_mixed_fps();
        let tid = proj.tracks[0].id;
        let rate = proj.project_rate();

        // Add 3rd clip at [60, 90) so we can test slide too
        proj.tracks[0].clips.push(VideoClip {
            id: 12,
            name: "Shot24C".into(),
            source_fps: 24.0,
            source_frames: 120,
            timeline_start: 60,
            in_frame: 24,
            out_frame: 48,
            speed: 1.0,
            sync_group: Some(502),
            ..VideoClip::default()
        });
        proj.audio_tracks[0].clips.push(AudioClip {
            id: 22,
            name: "Audio24C".into(),
            source_fps: 24.0,
            source_frames: 120,
            timeline_start: 60,
            in_frame: 24,
            out_frame: 48,
            speed: 1.0,
            sync_group: Some(502),
            ..AudioClip::default()
        });

        // 1. Roll boundary between clip 10 and 11 by +5 timeline frames (at 30fps => +4 source frames at 24fps!)
        assert!(roll_edit(&mut proj, tid, 10, 11, 5).ok);
        assert_eq!(proj.tracks[0].clips[0].out_frame, 40);
        assert_eq!(proj.audio_tracks[0].clips[0].out_frame, 40);
        assert_eq!(proj.tracks[0].clips[1].timeline_start, 35);
        assert_eq!(proj.audio_tracks[0].clips[1].timeline_start, 35);
        assert_eq!(proj.tracks[0].clips[1].in_frame, 28);
        assert_eq!(proj.audio_tracks[0].clips[1].in_frame, 28);

        // 2. Slip clip 11 by -6 source frames -> in=22, out=42, timeline [35, 60) unchanged
        assert!(slip_clip(&mut proj, tid, 11, -6).ok);
        assert_eq!(proj.tracks[0].clips[1].in_frame, 22);
        assert_eq!(proj.audio_tracks[0].clips[1].in_frame, 22);
        assert_eq!(proj.tracks[0].clips[1].timeline_start, 35);

        // 3. Slide clip 11 by -5 timeline frames -> back to [30, 55), left shrinks to 30, right grows to [55, 90)
        assert!(slide_clip(&mut proj, tid, 11, -5).ok);
        assert_eq!(proj.tracks[0].clips[1].timeline_start, 30);
        assert_eq!(proj.audio_tracks[0].clips[1].timeline_start, 30);
        assert_eq!(proj.tracks[0].clips[2].timeline_start, 55);
        assert_eq!(proj.audio_tracks[0].clips[2].timeline_start, 55);
        assert_eq!(proj.tracks[0].clips[2].timeline_end_at(rate), 90);

        // 4. Insert a 24fps clip with in=0..12 (0.5s = 15 timeline frames at 30fps!) at frame 15 (mid-clip!)
        let ins_vc = VideoClip {
            name: "Ins24".into(),
            source_fps: 24.0,
            source_frames: 48,
            in_frame: 0,
            out_frame: 12,
            speed: 1.0,
            ..VideoClip::default()
        };
        let ins_out = insert_clip(&mut proj, tid, ins_vc, 15);
        assert!(ins_out.ok);
        // Total end was 90 -> must now be 105 (rippled by exact 15 timeline frames, NOT 12!)
        assert_eq!(proj.tracks[0].clips.last().unwrap().timeline_end_at(rate), 105);
        assert_eq!(proj.audio_tracks[0].clips.last().unwrap().timeline_end(rate), 105);

        // 5. Overwrite at frame 20 with a 60fps clip in=0..30 (0.5s = 15 timeline frames at 30fps -> [20, 35))
        let ov_vc = VideoClip {
            name: "Ov60".into(),
            source_fps: 60.0,
            source_frames: 120,
            in_frame: 0,
            out_frame: 30,
            speed: 1.0,
            ..VideoClip::default()
        };
        assert!(overwrite_clip(&mut proj, tid, ov_vc, 20).ok);
        for pair in proj.tracks[0].clips.windows(2) {
            assert!(pair[0].timeline_end_at(rate) <= pair[1].timeline_start);
        }

        // 6. Lift [10, 20) leaves a 10-frame silent/empty gap; Extract [40, 50) closes 10 frames across V1 + A1
        let end_before_lift = proj.tracks[0].clips.last().unwrap().timeline_end_at(rate);
        assert!(lift_or_extract_range(&mut proj, tid, 10, 20, false).ok);
        assert_eq!(proj.tracks[0].clips.last().unwrap().timeline_end_at(rate), end_before_lift);
        assert!(proj.tracks[0]
            .clips
            .iter()
            .all(|c| c.timeline_end_at(rate) <= 10 || c.timeline_start >= 20));
        assert!(proj.audio_tracks[0]
            .clips
            .iter()
            .all(|ac| ac.timeline_end(rate) <= 10 || ac.timeline_start >= 20));

        assert!(lift_or_extract_range(&mut proj, tid, 40, 50, true).ok);
        assert_eq!(
            proj.tracks[0].clips.last().unwrap().timeline_end_at(rate),
            end_before_lift - 10
        );
        assert_eq!(
            proj.audio_tracks[0].clips.last().unwrap().timeline_end(rate),
            end_before_lift - 10
        );
    }
}
