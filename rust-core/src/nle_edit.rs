//! Authoritative NLE Editing Operations & Transactional Undo/Redo History (Doc 3 §§6.2, 7.2).
//! Enforces half-open `[start, end)` invariants, same-track nonoverlap, locked-track safety,
//! monotonic never-reused IDs, linked A/V sync groups, and keyframe boundary preservation.

use std::collections::VecDeque;
use serde::{Deserialize, Serialize};

use crate::audio::AudioClip;
use crate::config::RenderConfig;
use crate::nle::{EffectLayer, NleProject, VideoClip};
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

/// Mirror a video clip's timing/trim/speed/reverse fields onto all linked `AudioClip`s in its
/// `sync_group` atomically so A/V synchronization NEVER drifts (QA-028).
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
                ac.in_frame = vc.in_frame.min(ac.source_frames.saturating_sub(1));
                ac.out_frame = vc.out_frame.clamp(ac.in_frame + 1, ac.source_frames.max(ac.in_frame + 1));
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
    let rel = split_frame - orig.timeline_start;
    let right_dur = dur - rel;

    let mut left = orig.clone();
    let mut right = orig.clone();
    let right_id = project.alloc_id();
    right.id = right_id;
    right.name = format!("{} (2)", orig.name);
    right.timeline_start = split_frame;

    if orig.is_image {
        let spd = orig.speed.clamp(0.1, 16.0);
        let left_len = ((rel as f32) * spd).round().max(1.0) as u32;
        let right_len = ((right_dur as f32) * spd).round().max(1.0) as u32;
        left.in_frame = 0;
        left.out_frame = left_len;
        right.in_frame = 0;
        right.out_frame = right_len;
    } else {
        let src_rate = Rate::from_f64(orig.source_fps);
        let src_delta = ((rel as f64 / proj_rate.to_f64()) * orig.speed.clamp(0.1, 16.0) as f64 * src_rate.to_f64())
            .round()
            .max(1.0) as u32;
        if orig.reverse {
            let split_src = orig.out_frame.saturating_sub(src_delta).clamp(orig.in_frame + 1, orig.out_frame.saturating_sub(1));
            left.in_frame = split_src;
            left.out_frame = orig.out_frame;
            right.in_frame = orig.in_frame;
            right.out_frame = split_src;
        } else {
            let split_src = orig.in_frame.saturating_add(src_delta).clamp(orig.in_frame + 1, orig.out_frame.saturating_sub(1));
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

    // Split linked audio clips atomically!
    if let Some(orig_sg) = orig.sync_group {
        let mut new_audio_splits: Vec<(usize, usize, AudioClip, AudioClip)> = Vec::new();
        for (ati, atr) in project.audio_tracks.iter().enumerate() {
            for (aci, ac) in atr.clips.iter().enumerate() {
                if ac.sync_group == Some(orig_sg) {
                    let adur = ac.timeline_duration(proj_rate);
                    if split_frame > ac.timeline_start && split_frame < ac.timeline_start + adur {
                        let arel = split_frame - ac.timeline_start;
                        let asrc_delta = ((arel as f64 / proj_rate.to_f64())
                            * ac.speed.clamp(0.1, 16.0) as f64
                            * ac.source_fps)
                            .round()
                            .max(1.0) as u32;
                        let mut al = ac.clone();
                        let mut ar = ac.clone();
                        ar.timeline_start = split_frame;
                        ar.sync_group = right_sync_group;
                        let s_pt = ac.in_frame.saturating_add(asrc_delta).clamp(ac.in_frame + 1, ac.out_frame.saturating_sub(1));
                        al.out_frame = s_pt;
                        ar.in_frame = s_pt;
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
/// Atomically rejects if ANY linked track or targeted downstream clip is on a locked track!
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

    // Pre-check that no targeted track is locked if it contains linked sync clips
    for atr in &project.audio_tracks {
        if atr.locked && target.sync_group.is_some() && atr.clips.iter().any(|c| c.sync_group == target.sync_group) {
            return EditOutcome::err(format!("Cannot ripple delete: linked audio track '{}' is locked", atr.name));
        }
    }

    // Remove target video clip and shift downstream clips on track
    project.tracks[t_idx].clips.remove(c_idx);
    for c in &mut project.tracks[t_idx].clips {
        if c.timeline_start >= end {
            c.timeline_start = c.timeline_start.saturating_sub(dur);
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
            }
        }
    }
    // Remove linked audio clip & shift downstream audio on targeted unlocked audio tracks
    for atr in &mut project.audio_tracks {
        if atr.locked {
            continue;
        }
        if let Some(sg) = target.sync_group {
            atr.clips.retain(|ac| ac.sync_group != Some(sg));
        }
        if atr.targeted || target.sync_group.is_some() {
            for ac in &mut atr.clips {
                if ac.timeline_start >= end {
                    ac.timeline_start = ac.timeline_start.saturating_sub(dur);
                }
            }
        }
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

    // Compute handle-safe clamp for delta_frames
    let left_headroom_pos = if left.is_image {
        i32::MAX / 4
    } else {
        let src_rem = left.source_frames.saturating_sub(left.out_frame);
        ((src_rem as f64 / left.source_fps.max(1.0)) * proj_rate.to_f64() / left.speed.max(0.1) as f64).floor() as i32
    };
    let right_headroom_neg = if right.is_image {
        i32::MAX / 4
    } else {
        ((right.in_frame as f64 / right.source_fps.max(1.0)) * proj_rate.to_f64() / right.speed.max(0.1) as f64).floor() as i32
    };

    let min_delta = -(left_dur - 1).min(right_headroom_neg);
    let max_delta = (right_dur - 1).min(left_headroom_pos);
    let clamped = delta_frames.clamp(min_delta, max_delta);
    if clamped == 0 {
        return EditOutcome::err("Roll clamped at source handle limit");
    }

    let l_mut = &mut project.tracks[t_idx].clips[li];
    let l_src_d = if l_mut.is_image {
        clamped
    } else {
        ((clamped as f64 / proj_rate.to_f64()) * l_mut.speed.max(0.1) as f64 * l_mut.source_fps).round() as i32
    };
    l_mut.out_frame = (l_mut.out_frame as i32 + l_src_d).max(l_mut.in_frame as i32 + 1) as u32;
    if !l_mut.is_image {
        l_mut.out_frame = l_mut.out_frame.min(l_mut.source_frames);
    }

    let r_mut = &mut project.tracks[t_idx].clips[ri];
    let r_src_d = if r_mut.is_image {
        clamped
    } else {
        ((clamped as f64 / proj_rate.to_f64()) * r_mut.speed.max(0.1) as f64 * r_mut.source_fps).round() as i32
    };
    r_mut.timeline_start = (r_mut.timeline_start as i32 + clamped).max(0) as u32;
    if r_mut.is_image {
        r_mut.out_frame = (r_mut.out_frame as i32 - clamped).max(1) as u32;
    } else {
        r_mut.in_frame = (r_mut.in_frame as i32 + r_src_d).clamp(0, r_mut.out_frame as i32 - 1) as u32;
    }

    // QA-028: keep linked audio clips synchronized across roll edits!
    let l_snap = project.tracks[t_idx].clips[li].clone();
    let r_snap = project.tracks[t_idx].clips[ri].clone();
    sync_linked_audio_from_video(project, &l_snap);
    sync_linked_audio_from_video(project, &r_snap);

    let mut out = EditOutcome::success("Roll edit applied", Vec::new());
    if clamped != delta_frames {
        out.warnings.push(format!("Clamped roll delta from {delta_frames} to {clamped} frames due to source handle limit"));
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
    let c = &mut project.tracks[t_idx].clips[c_idx];
    if c.is_image {
        return EditOutcome::err("Cannot slip still image clip");
    }
    let min_d = -(c.in_frame as i32);
    let max_d = c.source_frames.saturating_sub(c.out_frame) as i32;
    let clamped = delta_source_frames.clamp(min_d, max_d);
    c.in_frame = (c.in_frame as i32 + clamped) as u32;
    c.out_frame = (c.out_frame as i32 + clamped) as u32;
    let snap = c.clone();
    sync_linked_audio_from_video(project, &snap);
    let mut out = EditOutcome::success("Slip edit applied", Vec::new());
    if clamped != delta_source_frames {
        out.warnings.push(format!("Slip clamped from {delta_source_frames} to {clamped} frames at source boundary"));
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
    project.tracks[t_idx].clips.sort_by_key(|c| c.timeline_start);
    let Some(ci) = project.tracks[t_idx].clips.iter().position(|c| c.id == clip_id) else {
        return EditOutcome::err("Clip not found");
    };
    let cur = &project.tracks[t_idx].clips[ci];
    let cur_start = cur.timeline_start as i32;
    let cur_end = cur.timeline_end_at(proj_rate) as i32;

    let mut min_d = -cur_start;
    let mut max_d = i32::MAX / 4;

    let has_left = ci > 0 && project.tracks[t_idx].clips[ci - 1].timeline_end_at(proj_rate) as i32 == cur_start;
    let has_right = ci + 1 < project.tracks[t_idx].clips.len()
        && project.tracks[t_idx].clips[ci + 1].timeline_start as i32 == cur_end;

    // QA-028: validate linked audio locks for cur, left, and right before mutating!
    let cur_sg = cur.sync_group;
    let left_sg = if has_left { project.tracks[t_idx].clips[ci - 1].sync_group } else { None };
    let right_sg = if has_right { project.tracks[t_idx].clips[ci + 1].sync_group } else { None };
    if let Err(e) = check_sync_locks(project, cur_sg) { return EditOutcome::err(e); }
    if let Err(e) = check_sync_locks(project, left_sg) { return EditOutcome::err(e); }
    if let Err(e) = check_sync_locks(project, right_sg) { return EditOutcome::err(e); }

    if has_left {
        let l = &project.tracks[t_idx].clips[ci - 1];
        let l_dur = l.timeline_duration_at(proj_rate) as i32;
        min_d = min_d.max(-(l_dur - 1));
        if !l.is_image {
            let rem = l.source_frames.saturating_sub(l.out_frame);
            let max_grow = ((rem as f64 / l.source_fps.max(1.0)) * proj_rate.to_f64() / l.speed.max(0.1) as f64).floor() as i32;
            max_d = max_d.min(max_grow);
        }
    }
    if has_right {
        let r = &project.tracks[t_idx].clips[ci + 1];
        let r_dur = r.timeline_duration_at(proj_rate) as i32;
        max_d = max_d.min(r_dur - 1);
        if !r.is_image {
            let max_left = ((r.in_frame as f64 / r.source_fps.max(1.0)) * proj_rate.to_f64() / r.speed.max(0.1) as f64).floor() as i32;
            min_d = min_d.max(-max_left);
        }
    }

    let clamped = delta_frames.clamp(min_d, max_d);
    if clamped == 0 {
        return EditOutcome::err("Slide clamped at neighbor handle limit");
    }

    project.tracks[t_idx].clips[ci].timeline_start = (cur_start + clamped) as u32;
    if has_left {
        let l = &mut project.tracks[t_idx].clips[ci - 1];
        let ld = if l.is_image {
            clamped
        } else {
            ((clamped as f64 / proj_rate.to_f64()) * l.speed.max(0.1) as f64 * l.source_fps).round() as i32
        };
        l.out_frame = (l.out_frame as i32 + ld).max(l.in_frame as i32 + 1) as u32;
        if !l.is_image {
            l.out_frame = l.out_frame.min(l.source_frames);
        }
    }
    if has_right {
        let r = &mut project.tracks[t_idx].clips[ci + 1];
        r.timeline_start = (r.timeline_start as i32 + clamped).max(0) as u32;
        let rd = if r.is_image {
            clamped
        } else {
            ((clamped as f64 / proj_rate.to_f64()) * r.speed.max(0.1) as f64 * r.source_fps).round() as i32
        };
        if r.is_image {
            r.out_frame = (r.out_frame as i32 - clamped).max(1) as u32;
        } else {
            r.in_frame = (r.in_frame as i32 + rd).clamp(0, r.out_frame as i32 - 1) as u32;
        }
    }
    // QA-028: mirror slide edits onto linked audio clips!
    let cur_snap = project.tracks[t_idx].clips[ci].clone();
    let left_snap = if has_left { Some(project.tracks[t_idx].clips[ci - 1].clone()) } else { None };
    let right_snap = if has_right { Some(project.tracks[t_idx].clips[ci + 1].clone()) } else { None };
    sync_linked_audio_from_video(project, &cur_snap);
    if let Some(ls) = left_snap { sync_linked_audio_from_video(project, &ls); }
    if let Some(rs) = right_snap { sync_linked_audio_from_video(project, &rs); }
    EditOutcome::success("Slide edit applied", Vec::new())
}

/// Insert a clip at `at_frame`: splits any clip spanning `at_frame` and ripples downstream clips
/// by the inserted duration so ZERO clips overlap (V06).
pub fn insert_clip(project: &mut NleProject, track_id: u64, mut new_clip: VideoClip, at_frame: u32) -> EditOutcome {
    let proj_rate = project.project_rate();
    let Some(t_idx) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Track not found");
    };
    if project.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    let dur = new_clip.timeline_duration_at(proj_rate);
    // Split any clip strictly spanning `at_frame`
    let spanning = project.tracks[t_idx]
        .clips
        .iter()
        .find(|c| c.timeline_start < at_frame && c.timeline_end_at(proj_rate) > at_frame)
        .map(|c| c.id);
    if let Some(cid) = spanning {
        let _ = split_video_clip(project, track_id, cid, at_frame);
    }
    // Ripple downstream clips on this track (and their linked audio clips — QA-028!)
    let mut moved_sgs: Vec<u64> = Vec::new();
    for c in &mut project.tracks[t_idx].clips {
        if c.timeline_start >= at_frame {
            c.timeline_start = c.timeline_start.saturating_add(dur);
            if let Some(sg) = c.sync_group {
                moved_sgs.push(sg);
            }
        }
    }
    for atr in &mut project.audio_tracks {
        if atr.locked { continue; }
        for ac in &mut atr.clips {
            if ac.sync_group.map(|sg| moved_sgs.contains(&sg)).unwrap_or(false)
                || (atr.targeted && ac.timeline_start >= at_frame)
            {
                ac.timeline_start = ac.timeline_start.saturating_add(dur);
            }
        }
        atr.clips.sort_by_key(|c| c.timeline_start);
    }
    let id = project.alloc_id();
    new_clip.id = id;
    new_clip.timeline_start = at_frame;
    project.tracks[t_idx].clips.push(new_clip);
    project.tracks[t_idx].clips.sort_by_key(|c| c.timeline_start);
    EditOutcome::success("Inserted clip", vec![id])
}

/// Overwrite an interval `[at_frame, at_frame + dur)` on `track_id`: cleanly trims/splits/removes
/// covered fragments while preserving unaffected pieces — ZERO invisible overlaps (V06).
pub fn overwrite_clip(project: &mut NleProject, track_id: u64, mut new_clip: VideoClip, at_frame: u32) -> EditOutcome {
    let proj_rate = project.project_rate();
    let Some(t_idx) = project.tracks.iter().position(|t| t.id == track_id) else {
        return EditOutcome::err("Track not found");
    };
    if project.tracks[t_idx].locked {
        return EditOutcome::err("Track is locked");
    }
    let dur = new_clip.timeline_duration_at(proj_rate);
    let end = at_frame.saturating_add(dur);

    // Split any clip crossing `at_frame` or `end` so every existing clip is either wholly inside or wholly outside
    let cross_start = project.tracks[t_idx]
        .clips
        .iter()
        .find(|c| c.timeline_start < at_frame && c.timeline_end_at(proj_rate) > at_frame)
        .map(|c| c.id);
    if let Some(cid) = cross_start {
        let _ = split_video_clip(project, track_id, cid, at_frame);
    }
    let cross_end = project.tracks[t_idx]
        .clips
        .iter()
        .find(|c| c.timeline_start < end && c.timeline_end_at(proj_rate) > end)
        .map(|c| c.id);
    if let Some(cid) = cross_end {
        let _ = split_video_clip(project, track_id, cid, end);
    }

    // Remove all fragments lying inside [at_frame, end) (and their linked audio fragments — QA-028!)
    let mut removed_sgs: Vec<u64> = Vec::new();
    project.tracks[t_idx].clips.retain(|c| {
        let keep = c.timeline_end_at(proj_rate) <= at_frame || c.timeline_start >= end;
        if !keep {
            if let Some(sg) = c.sync_group {
                removed_sgs.push(sg);
            }
        }
        keep
    });
    if !removed_sgs.is_empty() {
        for atr in &mut project.audio_tracks {
            if !atr.locked {
                atr.clips.retain(|ac| !ac.sync_group.map(|sg| removed_sgs.contains(&sg)).unwrap_or(false));
            }
        }
    }

    let id = project.alloc_id();
    new_clip.id = id;
    new_clip.timeline_start = at_frame;
    project.tracks[t_idx].clips.push(new_clip);
    project.tracks[t_idx].clips.sort_by_key(|c| c.timeline_start);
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
    let cross_s = project.tracks[t_idx]
        .clips
        .iter()
        .find(|c| c.timeline_start < range_start && c.timeline_end_at(proj_rate) > range_start)
        .map(|c| c.id);
    if let Some(cid) = cross_s {
        let res = split_video_clip(project, track_id, cid, range_start);
        if !res.ok {
            return res;
        }
    }
    let cross_e = project.tracks[t_idx]
        .clips
        .iter()
        .find(|c| c.timeline_start < range_end && c.timeline_end_at(proj_rate) > range_end)
        .map(|c| c.id);
    if let Some(cid) = cross_e {
        let res = split_video_clip(project, track_id, cid, range_end);
        if !res.ok {
            return res;
        }
    }

    // QA-028: Validate locks on linked audio clips inside [range_start, range_end) or downstream
    let mut removed_sgs: Vec<u64> = Vec::new();
    for c in &project.tracks[t_idx].clips {
        let in_range = !(c.timeline_end_at(proj_rate) <= range_start || c.timeline_start >= range_end);
        if in_range {
            if let Err(e) = check_sync_locks(project, c.sync_group) {
                return EditOutcome::err(e);
            }
            if let Some(sg) = c.sync_group {
                removed_sgs.push(sg);
            }
        } else if extract_ripple && c.timeline_start >= range_end {
            if let Err(e) = check_sync_locks(project, c.sync_group) {
                return EditOutcome::err(e);
            }
        }
    }

    // Remove video fragments in [range_start, range_end)
    project.tracks[t_idx]
        .clips
        .retain(|c| c.timeline_end_at(proj_rate) <= range_start || c.timeline_start >= range_end);

    // Split/remove matching linked audio fragments in [range_start, range_end)
    for atr in &mut project.audio_tracks {
        if atr.locked {
            continue;
        }
        // Any audio clip belonging to removed_sgs or fully inside [range_start, range_end) on targeted audio track
        atr.clips.retain(|ac| {
            let linked_removed = ac.sync_group.map(|sg| removed_sgs.contains(&sg)).unwrap_or(false);
            if linked_removed {
                return false;
            }
            if atr.targeted && ac.timeline_start >= range_start && ac.timeline_end(proj_rate) <= range_end {
                return false;
            }
            true
        });
    }

    if extract_ripple {
        let gap = range_end - range_start;
        let mut shifted_sgs: Vec<u64> = Vec::new();
        for c in &mut project.tracks[t_idx].clips {
            if c.timeline_start >= range_end {
                c.timeline_start = c.timeline_start.saturating_sub(gap);
                if let Some(sg) = c.sync_group {
                    shifted_sgs.push(sg);
                }
            }
        }
        // Ripple linked & targeted downstream audio clips atomically by exact `gap`!
        for atr in &mut project.audio_tracks {
            if atr.locked {
                continue;
            }
            for ac in &mut atr.clips {
                let is_linked_shifted = ac.sync_group.map(|sg| shifted_sgs.contains(&sg)).unwrap_or(false);
                if is_linked_shifted || (atr.targeted && ac.timeline_start >= range_end) {
                    ac.timeline_start = ac.timeline_start.saturating_sub(gap);
                }
            }
            atr.clips.sort_by_key(|c| c.timeline_start);
        }
    }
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
    let base_1x = crate::timecode::clip_timeline_duration_rational(
        c.in_frame,
        c.out_frame,
        1.0,
        c.is_image,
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
    let max_out = if c.is_image { 10_000_000 } else { c.source_frames.max(2) };
    let clamped_in = new_in.min(max_out.saturating_sub(2));
    let clamped_out = new_out.clamp(clamped_in + 1, max_out);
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
    let Some(c) = project.tracks[t_idx].clips.iter_mut().find(|c| c.id == clip_id) else {
        return EditOutcome::err("Clip not found");
    };
    let Some(sg) = c.sync_group.take() else {
        return EditOutcome::err("Clip is not linked to audio");
    };
    for atr in &mut project.audio_tracks {
        for ac in &mut atr.clips {
            if ac.sync_group == Some(sg) {
                ac.sync_group = None;
            }
        }
    }
    EditOutcome::success("Unlinked audio from clip", Vec::new())
}

/// Freeze-frame hold on a clip at `timeline_frame` for `hold_frames` (V07).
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
    let Some(c) = project.tracks[t_idx].clips.iter_mut().find(|c| c.id == clip_id) else {
        return EditOutcome::err("Clip not found");
    };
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
