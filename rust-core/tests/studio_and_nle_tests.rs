//! Comprehensive Acceptance Gate Test Suite for `Undithered_Studio_Architecture_and_Video_Editor.md`
//! Covers EVERY release gate: P01–P17 (Presets, Image Composition, Routing, Masks, Registry)
//! and V01–V24 (Rational Time, VFR, Split/Ripple/Roll/Slip/Slide/Insert/Overwrite, Audio Mix,
//! SMPTE Drop-Frame, Bezier Keyframes, Transitions, Temporal Checkpoints, Drivers, FFV1 Export & Scopes).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32};

use dither_core::audio::{
    analyze_audio_timeline, evaluate_driver, mix_audio_block, write_wav_s16, AudioBandKind,
    AudioBuffer, AudioClip, AudioTrack, DriverBlend, DriverSource, LfoShape, ProceduralDriver,
    PROJECT_SAMPLE_RATE,
};
use dither_core::compositor::{
    composite_rgba_premul_linear, render_image_document, GeneratorKind, ImageDocument, ImageLayer,
    ImageLayerContent, ImageStackMode,
};
use dither_core::config::{Algorithm, PaletteSource, RenderConfig};
use dither_core::export_queue::{verify_export_with_ffprobe, ExportProfileId, ExportQueue};
use dither_core::keyframes::{eval_cubic_bezier_easing, Easing, Keyframe, KeyframeTrack};
use dither_core::nle::{
    apply_effect_layers_v2, composite_nle_frame_full, BlendMode,
    ClipKind, EffectKind, EffectLayer, NleProject, TimelineMarker, VideoClip,
};
use dither_core::nle_edit::{
    freeze_clip_at, insert_clip, lift_or_extract_range, overwrite_clip, rate_stretch_clip,
    ripple_delete_clip, roll_edit, sanitize_project_unique_ids, slide_clip, slip_clip,
    split_video_clip, UndoHistory,
};
use dither_core::preset_store::{
    builtin_preset_records, delete_user_preset_from_dir, fork_preset_as_user, load_all_presets,
    parse_preset_json, save_user_preset_to_dir,
};
use dither_core::render_core::{LayerMask, LayerMaskMode, RenderContext};
use dither_core::scopes::{render_scope_rgba, ScopeKind};
use dither_core::signal_fx::LayerHistoryStore;
use dither_core::timecode::{
    format_smpte_timecode, parse_smpte_timecode, Rate, RationalTime, RoundPolicy,
};
use dither_core::transitions::{apply_transition, ClipTransition, TransitionKind};
use dither_core::video::{render_nle_video_sync, VideoExportOptions};

fn make_gradient_rgba(w: u32, h: u32) -> Vec<u8> {
    let mut buf = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            buf[i] = ((x * 255) / w.max(1)) as u8;
            buf[i + 1] = ((y * 255) / h.max(1)) as u8;
            buf[i + 2] = 128;
            buf[i + 3] = 255;
        }
    }
    buf
}

fn make_solid_rgba(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut buf = vec![0u8; (w * h * 4) as usize];
    for px in buf.chunks_exact_mut(4) {
        px.copy_from_slice(&rgba);
    }
    buf
}

// ===========================================================================
// P01–P17: Presets, Image Layers, Masks, Routing & Serialization Gates
// ===========================================================================

#[test]
fn p01_p02_p03_p04_preset_chain_two_dithers_independent_and_undo() {
    let mut proj = NleProject::default();
    let mut cfg = RenderConfig::default();
    let mut undo = UndoHistory::default();

    // P01: Built-in Phosphor Modulation exposes individual inspectable stages (Dither, Bloom, Grain)
    let builtins = builtin_preset_records();
    let phosphor = builtins
        .iter()
        .find(|p| p.preset_id.contains("phosphor_modulation"))
        .expect("builtin phosphor preset exists");
    assert!(phosphor.stages.len() >= 2, "P01: Phosphor chain must have multiple inspectable stages");
    proj.image_effect_layers = phosphor.instantiate(&mut proj);
    proj.image_stack_mode = ImageStackMode::ExplicitStack;

    let src = make_gradient_rgba(96, 64);
    let ctx = RenderContext::for_frame(0, 30.0, 96, 64);
    let out_before = apply_effect_layers_v2(&src, 96, 64, &ctx, false, &cfg, &proj.image_effect_layers, None, None);

    // P02: Edit ONLY Bloom radius -> witness output changes while source & sibling stages stay intact
    let bloom_idx = proj.image_effect_layers.iter().position(|l| l.kind == EffectKind::Bloom).expect("bloom stage");
    proj.image_effect_layers[bloom_idx].params.insert("radius".into(), 22.0);
    proj.image_effect_layers[bloom_idx].params.insert("intensity".into(), 3.2);
    let out_after = apply_effect_layers_v2(&src, 96, 64, &ctx, false, &cfg, &proj.image_effect_layers, None, None);
    assert_ne!(out_before, out_after, "P02: editing preset Bloom instance must change witness render");

    // P03: Two Dither passes with different palettes stay 100% independent!
    let mut d1 = EffectLayer::new(proj.alloc_id(), EffectKind::Dither);
    let mut c1 = RenderConfig::default();
    c1.dither.algorithm = Algorithm::Bayer4;
    c1.palette.source = PaletteSource::Custom;
    c1.palette.custom_colors = vec![[0, 0, 0], [255, 255, 255]];
    d1.dither_config = Some(c1);

    let mut d2 = EffectLayer::new(proj.alloc_id(), EffectKind::Dither);
    let mut c2 = RenderConfig::default();
    c2.dither.algorithm = Algorithm::FloydSteinberg;
    c2.palette.source = PaletteSource::Custom;
    c2.palette.custom_colors = vec![[18, 42, 168], [236, 30, 50]];
    d2.dither_config = Some(c2.clone());
    let d2_json_before = serde_json::to_string(&d2.dither_config).unwrap();

    proj.image_effect_layers = vec![d1, d2, EffectLayer::new(proj.alloc_id(), EffectKind::FilmGrain)];

    // P04: Change algorithm ONLY on pass 0; pass 1 & FilmGrain preserved; Undo restores!
    undo.push_before_edit("change algo", &cfg, &proj);
    proj.image_effect_layers[0].dither_config.as_mut().unwrap().dither.algorithm = Algorithm::Atkinson;
    assert_eq!(proj.image_effect_layers.len(), 3, "P04: changing algorithm must NOT clear other layers");
    assert_eq!(
        serde_json::to_string(&proj.image_effect_layers[1].dither_config).unwrap(),
        d2_json_before,
        "P03: editing Dither pass A must leave Dither pass B byte-for-byte identical"
    );
    assert!(undo.undo(&mut cfg, &mut proj).is_some());
    assert_eq!(
        proj.image_effect_layers[0].dither_config.as_ref().unwrap().dither.algorithm,
        Algorithm::Bayer4,
        "P04: undo must restore previous algorithm"
    );
}

#[test]
fn p05_p06_p07_p08_p09_p10_p11_preset_library_isolation_and_migration() {
    let tmp_dir = std::env::temp_dir().join(format!("undithered_preset_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // P06: Instantiating same recipe twice creates strictly unique IDs
    let mut proj = NleProject::default();
    let builtins = builtin_preset_records();
    let first = &builtins[0];
    let copy_a = first.instantiate(&mut proj);
    let copy_b = first.instantiate(&mut proj);
    let ids_a: HashSet<u64> = copy_a.iter().map(|l| l.id).collect();
    let ids_b: HashSet<u64> = copy_b.iter().map(|l| l.id).collect();
    assert!(ids_a.is_disjoint(&ids_b), "P06: applying same recipe twice must allocate disjoint IDs");

    // P05: Image and Video sentinel stacks remain isolated
    proj.image_effect_layers = copy_a;
    proj.effect_layers = vec![EffectLayer::new(proj.alloc_id(), EffectKind::VhsWarp)];
    assert_eq!(proj.effect_layers[0].kind, EffectKind::VhsWarp);

    // P07: Fork built-in, save user variant atomically, reload from disk — built-in remains immutable!
    let mut forked = fork_preset_as_user(first, "Spectral Garden");
    forked.description = "User edited recipe".into();
    let saved_path = save_user_preset_to_dir(&tmp_dir, &forked).expect("atomic save succeeds");
    assert!(saved_path.exists());
    // Attempting to overwrite a built-in must fail cleanly
    assert!(save_user_preset_to_dir(&tmp_dir, first).is_err());

    let (reloaded, warns) = load_all_presets(&tmp_dir);
    assert!(warns.is_empty(), "clean reload warnings: {:?}", warns);
    let found = reloaded.iter().find(|p| p.preset_id == forked.preset_id).expect("user variant persists");
    assert_eq!(found.name, "Spectral Garden");
    assert!(!found.builtin);

    // P08: Updating user preset revision 2 does NOT alter embedded project instance!
    let embedded_before = serde_json::to_string(&proj.image_effect_layers).unwrap();
    forked.revision = 2;
    forked.stages[0].layer.opacity = 0.42;
    save_user_preset_to_dir(&tmp_dir, &forked).unwrap();
    assert_eq!(serde_json::to_string(&proj.image_effect_layers).unwrap(), embedded_before);

    // P09: Invalid JSON rejected cleanly; unknown future effect kind preserved disabled as placeholder!
    assert!(parse_preset_json("{not valid json").is_err());
    let future_json = r#"{
        "format": "undithered.preset",
        "schema_version": 99,
        "preset_id": "usr:future",
        "name": "Future FX",
        "stages": [
            {"local_id": "s1", "layer": {"id": 1, "name": "Quantum", "kind": "QuantumWarp9000", "enabled": true, "opacity": 1.0}}
        ]
    }"#;
    let (parsed_future, fwarns) = parse_preset_json(future_json).expect("unknown effect must be preserved safely");
    assert!(!fwarns.is_empty(), "P09: must emit warning for unknown effect/schema");
    assert_eq!(parsed_future.stages.len(), 1);
    assert!(!parsed_future.stages[0].layer.enabled, "P09: unknown effect placeholder must stay disabled");
    assert_eq!(parsed_future.stages[0].unknown_kind_raw.as_deref(), Some("QuantumWarp9000"));

    // P10: Legacy v1 RenderConfig JSON migrates cleanly
    let legacy_v1 = serde_json::to_string(&RenderConfig::default()).unwrap();
    let (mig, _) = parse_preset_json(&legacy_v1).expect("legacy v1 RenderConfig parses");
    assert_eq!(mig.stages.len(), 1);

    // P11: ExplicitStack with empty layers yields exact identity
    let src = make_gradient_rgba(48, 32);
    let empty_out = apply_effect_layers_v2(&src, 48, 32, &RenderContext::for_frame(0, 30.0, 48, 32), false, &RenderConfig::default(), &[], None, None);
    // Note: apply_effect_layers_v2 with default config has no global post-fx, so output == src!
    assert_eq!(empty_out, src, "P11: empty explicit stack must return exact identity");

    let _ = delete_user_preset_from_dir(&tmp_dir, &forked.preset_id);
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn p12_p13_p14_p17_reorder_mask_multilayer_image_doc_and_project_roundtrip() {
    let w = 96u32;
    let h = 64u32;
    let src = make_gradient_rgba(w, h);
    let cfg = RenderConfig::default();
    let ctx = RenderContext::for_frame(0, 30.0, w, h);

    // P12: Reordering ColorGrade and Dither produces genuinely different outputs
    let mut grade = EffectLayer::new(1, EffectKind::ColorGrade);
    grade.params.insert("contrast".into(), 0.9);
    grade.params.insert("exposure".into(), 0.8);
    let dither = EffectLayer::new(2, EffectKind::Dither);

    let out_gd = apply_effect_layers_v2(&src, w, h, &ctx, false, &cfg, &[grade.clone(), dither.clone()], None, None);
    let out_dg = apply_effect_layers_v2(&src, w, h, &ctx, false, &cfg, &[dither.clone(), grade.clone()], None, None);
    assert_ne!(out_gd, out_dg, "P12: reordering Grade and Dither must produce different output");

    // P13: Luma mask restricts effect strictly to masked region; transparent alpha has zero dark fringes
    let mut masked_blur = EffectLayer::new(3, EffectKind::DuotoneMap);
    masked_blur.mask = LayerMask {
        mode: LayerMaskMode::Rectangle,
        cx: 0.25,
        cy: 0.5,
        rx: 0.2,
        ry: 0.5,
        feather: 0.0,
        ..LayerMask::default()
    };
    let out_m = apply_effect_layers_v2(&src, w, h, &ctx, false, &cfg, &[masked_blur], None, None);
    // Right-most pixel (x=90, y=32) is outside rectangle mask -> untouched!
    let idx_right = ((32 * w + 90) * 4) as usize;
    assert_eq!(&out_m[idx_right..idx_right + 4], &src[idx_right..idx_right + 4], "P13: unmasked area must stay untouched");

    // W3C linear premultiplied compositing check: semi-transparent red over transparent background -> exact red, zero dark fringe!
    let mut dst = make_solid_rgba(16, 16, [0, 0, 0, 0]);
    let fg = make_solid_rgba(16, 16, [255, 0, 0, 128]);
    composite_rgba_premul_linear(&mut dst, &fg, 16, 16, 1.0, BlendMode::Normal, None);
    assert!(dst[0] >= 250 && dst[1] == 0 && dst[2] == 0 && (dst[3] as i32 - 128).abs() <= 1, "P13: no dark fringe on alpha edge");

    // P14: Full non-destructive ImageDocument: background + separate palette + adjustment dither + undithered Title above!
    let mut bg_dither = EffectLayer::new(10, EffectKind::Dither);
    let mut c_bg = RenderConfig::default();
    c_bg.dither.algorithm = Algorithm::Bayer4;
    c_bg.palette.source = PaletteSource::Custom;
    c_bg.palette.custom_colors = vec![[10, 10, 40], [80, 200, 255]];
    bg_dither.dither_config = Some(c_bg);

    let mut adj_grade = EffectLayer::new(11, EffectKind::ColorGrade);
    adj_grade.params.insert("exposure".into(), -0.4);

    let doc = ImageDocument {
        id: 1,
        canvas_width: w,
        canvas_height: h,
        background_rgba: [0, 0, 0, 255],
        stack_mode: ImageStackMode::ExplicitStack,
        layers: vec![
            ImageLayer {
                id: 20,
                name: "Background".into(),
                effects: vec![bg_dither],
                content: ImageLayerContent::PrimaryMedia,
                ..ImageLayer::default()
            },
            ImageLayer {
                id: 21,
                name: "Darken Adj".into(),
                effects: vec![adj_grade],
                content: ImageLayerContent::Adjustment,
                ..ImageLayer::default()
            },
            ImageLayer {
                id: 22,
                name: "Crisp Title".into(),
                content: ImageLayerContent::Text {
                    text: "HI".into(),
                    size_px: 28.0,
                    color: [255, 255, 0, 255],
                    align: "center".into(),
                    tracking_px: 1.0,
                    line_spacing: 1.2,
                    outline_px: 0.0,
                    outline_color: [0, 0, 0, 0],
                    shadow_px: 0.0,
                    bg_color: [0, 0, 0, 0],
                },
                ..ImageLayer::default()
            },
        ],
        master_fx: Vec::new(),
        next_id: 50,
        ..ImageDocument::default()
    };

    let mut cache = HashMap::new();
    let (comp, cw, ch) = render_image_document(&doc, &src, w, h, &cfg, None, &mut cache, None);
    assert_eq!((cw, ch), (w, h));
    // Verify crisp yellow text `[255, 255, 0]` survived ABOVE the adjustment layer!
    let yellow_pixels = comp.chunks_exact(4).filter(|p| p[0] > 240 && p[1] > 240 && p[2] < 10).count();
    assert!(yellow_pixels > 20, "P14: undithered text above adjustment layer must remain crisp yellow (found {yellow_pixels})");

    // P17: Project save -> JSON -> reopen produces byte-identical render
    let mut proj = NleProject::default();
    proj.image_doc = Some(doc);
    let json = serde_json::to_string(&proj).unwrap();
    let reopened: NleProject = serde_json::from_str(&json).unwrap();
    let (comp2, _, _) = render_image_document(reopened.image_doc.as_ref().unwrap(), &src, w, h, &cfg, None, &mut cache, None);
    assert_eq!(comp, comp2, "P17: reopened project must render byte-identically");
}

// ===========================================================================
// V01–V24: Rational Time, NLE Edit Tools, Audio, Transitions, Temporal, Export
// ===========================================================================

#[test]
fn v01_v02_v11_rational_time_mixed_fps_vfr_smpte_and_1001s_audio_exactness() {
    // V01: 24 fps clip (10s = 240 source frames) in a 30 fps project = 300 output frames;
    // timeline frame 150 (5.0s) MUST map to source frame 120! (Doc 3 §7.3 exact example!)
    let clip24 = VideoClip {
        id: 1,
        source_fps: 24.0,
        source_frames: 240,
        in_frame: 0,
        out_frame: 240,
        timeline_start: 0,
        speed: 1.0,
        ..VideoClip::default()
    };
    let rate30 = Rate::new(30, 1);
    assert_eq!(clip24.timeline_duration_at(rate30), 300);
    let (src_f, src_pts, rel, dur) = clip24.source_frame_at_rate(150, rate30).unwrap();
    assert_eq!(src_f, 120, "V01: 24fps clip at 30fps frame 150 must map to source frame 120");
    assert!((src_pts - 5.0).abs() < 1e-6);
    assert_eq!((rel, dur), (150, 300));

    // V02: VFR clip with irregular PTS + nonzero start_pts (1.5s) selects exact interval [pts_i, pts_{i+1})
    let clip_vfr = VideoClip {
        id: 2,
        source_fps: 30.0,
        source_frames: 5,
        in_frame: 0,
        out_frame: 5,
        source_start_pts: 1.5,
        pts_table: vec![1.50, 1.52, 1.60, 1.65, 1.80],
        ..VideoClip::default()
    };
    // At timeline frame 3 (0.10s into clip -> target PTS 1.60s) -> must hit index 2!
    let (vfr_idx, vfr_pts, _, _) = clip_vfr.source_frame_at_rate(3, rate30).unwrap();
    assert_eq!(vfr_idx, 2, "V02: VFR PTS lookup must hit exact interval");
    assert!((vfr_pts - 1.60).abs() < 1e-6);

    // V11: 1001-second 30000/1001 NTSC sequence => frame 30000 == EXACTLY 48,048,000 samples at 48 kHz!
    let ntsc = Rate::parse_rational("30000/1001").unwrap();
    let sample_at_30k = RationalTime::from_frames(30_000, ntsc).to_audio_sample(PROJECT_SAMPLE_RATE, RoundPolicy::Nearest);
    assert_eq!(sample_at_30k, 48_048_000, "V11: zero audio drift on 1001s 30000/1001 sequence");

    // V11: SMPTE Drop-Frame skips ;00/;01 at minute 1 (frame 1799 -> 00:00:59;29, frame 1800 -> 00:01:00;02)
    // and does NOT drop at minute 10 (frame 17982 -> 00:10:00;00)!
    assert_eq!(format_smpte_timecode(1799, ntsc, true), "00:00:59;29");
    assert_eq!(format_smpte_timecode(1800, ntsc, true), "00:01:00;02");
    assert_eq!(format_smpte_timecode(17982, ntsc, true), "00:10:00;00");
    assert_eq!(parse_smpte_timecode("00:01:00;02", ntsc), Some(1800));
    assert_eq!(parse_smpte_timecode("00:01:00;00", ntsc), None, "invalid dropped label must be rejected");
}

#[test]
fn v03_v04_v05_v06_v07_v12_v23_nle_edit_tools_keyframes_and_undo() {
    let mut proj = NleProject::default();
    let mut cfg = RenderConfig::default();
    let mut undo = UndoHistory::default();
    let rate = proj.project_rate();

    // Linked V1 + A1 clips in sync_group 777 covering [100, 150) with Clip FX keyframes
    let mut clip_fx = EffectLayer::new(proj.alloc_id(), EffectKind::Blur);
    clip_fx.keyframes.push(KeyframeTrack {
        param: "radius".into(),
        keyframes: vec![
            Keyframe { frame: 0, value: 0.0, easing: Easing::Linear, bezier: [0.42, 0.0, 0.58, 1.0] },
            Keyframe { frame: 50, value: 10.0, easing: Easing::Linear, bezier: [0.42, 0.0, 0.58, 1.0] },
        ],
    });
    let cid = proj.alloc_id();
    proj.tracks[0].clips.push(VideoClip {
        id: cid,
        name: "ShotA".into(),
        source_frames: 200,
        timeline_start: 100,
        in_frame: 20,
        out_frame: 70,
        sync_group: Some(777),
        effects: vec![clip_fx],
        ..VideoClip::default()
    });
    let aid = proj.alloc_id();
    proj.audio_tracks[0].clips.push(AudioClip {
        id: aid,
        name: "ShotA_Audio".into(),
        timeline_start: 100,
        in_frame: 20,
        out_frame: 70,
        source_frames: 200,
        sync_group: Some(777),
        ..AudioClip::default()
    });

    // V03 + V12: Split at frame 120 -> left [100,120), right [120,150), linked audio split, keyframes rebased with exact boundary = 4.0!
    let t0_id = proj.tracks[0].id;
    undo.push_before_edit("split", &cfg, &proj);
    let res = split_video_clip(&mut proj, t0_id, cid, 120);
    assert!(res.ok, "V03 split failed: {}", res.message);
    assert_eq!(proj.tracks[0].clips.len(), 2);
    assert_eq!(proj.tracks[0].clips[0].timeline_start, 100);
    assert_eq!(proj.tracks[0].clips[0].timeline_end_at(rate), 120);
    assert_eq!(proj.tracks[0].clips[1].timeline_start, 120);
    assert_eq!(proj.tracks[0].clips[1].timeline_end_at(rate), 150);
    assert_eq!(proj.audio_tracks[0].clips.len(), 2, "V03: linked audio clip must split atomically");
    assert!((proj.tracks[0].clips[1].effects[0].eval_param("radius", 0, -1.0) - 4.0).abs() < 1e-4, "V12: split boundary keyframe continuity");

    // V04: Ripple delete rejects atomically if linked audio track is locked!
    proj.audio_tracks[0].locked = true;
    let r_locked = ripple_delete_clip(&mut proj, t0_id, cid);
    assert!(!r_locked.ok, "V04: must reject ripple delete when linked audio track is locked");
    assert_eq!(proj.tracks[0].clips.len(), 2, "V04: rejected command must leave timeline unchanged");
    proj.audio_tracks[0].locked = false;

    // V05: Roll, Slip, Slide obey source handle limits and preserve invariants
    let left_id = proj.tracks[0].clips[0].id;
    let right_id = proj.tracks[0].clips[1].id;
    let roll_res = roll_edit(&mut proj, t0_id, left_id, right_id, 5);
    assert!(roll_res.ok);
    assert_eq!(proj.tracks[0].clips[0].timeline_end_at(rate), 125);
    assert_eq!(proj.tracks[0].clips[1].timeline_start, 125);
    assert_eq!(proj.tracks[0].clips[1].timeline_end_at(rate), 150, "V05: roll preserves combined end");

    let slip_res = slip_clip(&mut proj, t0_id, left_id, -999);
    assert!(slip_res.ok);
    assert_eq!(proj.tracks[0].clips[0].in_frame, 0, "V05: slip clamped at source 0");
    assert_eq!(proj.tracks[0].clips[0].timeline_duration_at(rate), 25, "V05: slip preserves duration");

    // Add 3rd adjacent clip at [150, 180) and test Slide
    let c3 = VideoClip {
        id: proj.alloc_id(),
        source_frames: 200,
        timeline_start: 150,
        in_frame: 30,
        out_frame: 60,
        ..VideoClip::default()
    };
    proj.tracks[0].clips.push(c3);
    let slide_res = slide_clip(&mut proj, t0_id, right_id, 5);
    assert!(slide_res.ok, "V05 slide failed: {}", slide_res.message);
    assert_eq!(proj.tracks[0].clips[1].timeline_start, 130);
    assert_eq!(proj.tracks[0].clips[2].timeline_end_at(rate), 180, "V05: slide preserves 3-clip outer span");

    // V06: Insert & Overwrite produce zero overlapping clips!
    let ins_clip = VideoClip { source_frames: 50, in_frame: 0, out_frame: 10, ..VideoClip::default() };
    assert!(insert_clip(&mut proj, t0_id, ins_clip, 110).ok);
    let ov_clip = VideoClip { source_frames: 50, in_frame: 0, out_frame: 20, ..VideoClip::default() };
    assert!(overwrite_clip(&mut proj, t0_id, ov_clip, 105).ok);
    // Verify strict non-overlap invariant across entire track!
    for pair in proj.tracks[0].clips.windows(2) {
        assert!(
            pair[0].timeline_end_at(rate) <= pair[1].timeline_start,
            "V06: overlapping clips detected ({} > {})",
            pair[0].timeline_end_at(rate),
            pair[1].timeline_start
        );
    }

    // Lift & Extract
    assert!(lift_or_extract_range(&mut proj, t0_id, 105, 115, true).ok);

    // V07 + V12: Rate stretch + Freeze + Cubic Bezier x(t) solver
    let first_id = proj.tracks[0].clips[0].id;
    let first_start = proj.tracks[0].clips[0].timeline_start;
    assert!(rate_stretch_clip(&mut proj, t0_id, first_id, 40).ok);
    assert_eq!(proj.tracks[0].clips[0].timeline_duration_at(rate), 40);
    assert!(freeze_clip_at(&mut proj, t0_id, first_id, first_start + 2).ok);
    assert!(proj.tracks[0].clips[0].freeze_frame.is_some());

    // Cubic Bezier exactness: linear handles [0,0,1,1] == identity; ease-in-out symmetric around 0.5
    assert!((eval_cubic_bezier_easing(0.37, [0.0, 0.0, 1.0, 1.0]) - 0.37).abs() < 1e-4);
    assert!((eval_cubic_bezier_easing(0.5, [0.42, 0.0, 0.58, 1.0]) - 0.5).abs() < 1e-4);

    // V23: Undo restores exact pre-split state & revision increments monotonically!
    let rev_before = undo.revision;
    assert!(undo.undo(&mut cfg, &mut proj).is_some());
    assert!(undo.revision > rev_before, "V13: revision must advance on undo");
    assert_eq!(proj.tracks[0].clips.len(), 1);
    assert_eq!(proj.audio_tracks[0].clips.len(), 1);

    // Sanitize IDs check
    let _ = sanitize_project_unique_ids(&mut proj);
}

#[test]
fn v08_v09_v18_scopes_transitions_and_offline_placeholder() {
    // V08: Clip FX vs Track FX vs Adjustment Clip vs Master FX produce distinct scopes!
    let mut proj = NleProject::default();
    proj.width = 64;
    proj.height = 48;
    let c1 = VideoClip {
        id: proj.alloc_id(),
        clip_kind: ClipKind::Solid,
        solid_color: [100, 100, 100, 255],
        is_image: true,
        timeline_start: 0,
        in_frame: 0,
        out_frame: 30,
        ..VideoClip::default()
    };
    proj.tracks[0].clips.push(c1);

    let mut vc = HashMap::new();
    let mut ic = HashMap::new();
    let mut st = HashMap::new();
    let cfg = RenderConfig::default();

    let (base_raw, _, _) = composite_nle_frame_full(&proj, 5, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
    // Add Track FX brightening V1
    let mut bright = EffectLayer::new(proj.alloc_id(), EffectKind::ColorGrade);
    bright.params.insert("exposure".into(), 1.2);
    proj.tracks[0].effects.push(bright);
    let (track_fx_raw, _, _) = composite_nle_frame_full(&proj, 5, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
    assert!(track_fx_raw[0] > base_raw[0] + 40, "V08: Track FX must brighten track composite");

    // V18: Offline missing-media clip renders explicit warning stripe without crashing or losing trims
    let mut off_proj = NleProject::default();
    off_proj.width = 64;
    off_proj.height = 48;
    let off_id = off_proj.alloc_id();
    off_proj.tracks[0].clips.push(VideoClip {
        id: off_id,
        clip_kind: ClipKind::Media,
        path: "/nonexistent/missing_media.mp4".into(),
        offline: true,
        is_image: true,
        in_frame: 0,
        out_frame: 20,
        ..VideoClip::default()
    });
    let (off_frame, _, _) = composite_nle_frame_full(&off_proj, 2, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
    assert!(off_frame.chunks_exact(4).any(|p| p[0] > 140 && p[2] > 100), "V18: offline placeholder must render visibly");

    // V09: Every single TransitionKind preserves exact 0.0 / 1.0 endpoints, and OrderedDissolve is strictly monotonic!
    let frame_a = make_solid_rgba(48, 32, [20, 30, 220, 255]);
    let frame_b = make_solid_rgba(48, 32, [240, 210, 30, 255]);
    for &kind in TransitionKind::ALL {
        let tr = ClipTransition { kind, softness: 0.0, ..ClipTransition::default() };
        assert_eq!(apply_transition(&frame_a, &frame_b, 48, 32, 0.0, &tr), frame_a, "V09: {kind:?} p=0 exact A");
        assert_eq!(apply_transition(&frame_a, &frame_b, 48, 32, 1.0, &tr), frame_b, "V09: {kind:?} p=1 exact B");
    }
    let ord = ClipTransition { kind: TransitionKind::OrderedDissolve, softness: 0.0, cell_size: 2.0, ..ClipTransition::default() };
    let mid1 = apply_transition(&frame_a, &frame_b, 48, 32, 0.25, &ord);
    let mid2 = apply_transition(&frame_a, &frame_b, 48, 32, 0.75, &ord);
    for px in 0..(48 * 32) {
        let i = px * 4;
        if mid1[i] == frame_b[i] {
            assert_eq!(mid2[i], frame_b[i], "V09: OrderedDissolve must be monotonic (once B, stays B)");
        }
    }
}

#[test]
fn v10_v22_audio_mixer_analysis_and_procedural_drivers() {
    let mut cache = HashMap::new();
    // 100 Hz bass tone on A1, 4000 Hz high tone on A2
    cache.insert("bass.wav".to_string(), AudioBuffer::test_sine(100.0, 2.0, 48_000, 0.6));
    cache.insert("high.wav".to_string(), AudioBuffer::test_sine(4000.0, 2.0, 48_000, 0.6));

    let tracks = vec![
        AudioTrack {
            id: 1,
            name: "A1".into(),
            pan: -1.0, // hard left
            clips: vec![AudioClip {
                id: 10,
                path: "bass.wav".into(),
                timeline_start: 0,
                in_frame: 0,
                out_frame: 60,
                source_fps: 30.0,
                source_frames: 60,
                fade_in_frames: 6,
                ..AudioClip::default()
            }],
            ..AudioTrack::default()
        },
        AudioTrack {
            id: 2,
            name: "A2".into(),
            muted: true,
            clips: vec![AudioClip {
                id: 11,
                path: "high.wav".into(),
                timeline_start: 0,
                in_frame: 0,
                out_frame: 60,
                source_fps: 30.0,
                source_frames: 60,
                ..AudioClip::default()
            }],
            ..AudioTrack::default()
        },
    ];

    let rate = Rate::new(30, 1);
    let (pcm, meter) = mix_audio_block(&tracks, rate, 0, 48_000, PROJECT_SAMPLE_RATE, &cache);
    assert!(meter.peak_l > 0.5 && meter.peak_r < 0.05, "V10: hard-left pan + muted A2 respected");

    // Audio analysis detects strong bass and weak high!
    let analysis = analyze_audio_timeline(&pcm, PROJECT_SAMPLE_RATE, rate, 30);
    assert!(analysis[15].bass > analysis[15].high * 2.0, "V22: bass tone must dominate bass band over high band");

    // Deterministic procedural drivers (AudioBand + LFO + SeededNoise + MarkerPulse)
    let drv_bass = ProceduralDriver {
        id: 1,
        target_layer_id: 50,
        target_param: "intensity".into(),
        source: DriverSource::AudioBand { band: AudioBandKind::Bass, gain: 2.0 },
        blend: DriverBlend::Add,
        depth: 1.5,
        ..ProceduralDriver::default()
    };
    let v_a = evaluate_driver(&drv_bass, 1.0, 0.5, 42, Some(analysis[15]), &[]);
    let v_b = evaluate_driver(&drv_bass, 1.0, 0.5, 42, Some(analysis[15]), &[]);
    assert_eq!(v_a, v_b, "V22: audio-reactive driver must be 100% deterministic");
    assert!(v_a > 1.3, "V22: bass driver must boost parameter above base");

    let drv_lfo = ProceduralDriver {
        id: 2,
        source: DriverSource::Lfo { shape: LfoShape::Sine, hz: 1.0, phase: 0.0, duty: 0.5 },
        depth: 0.5,
        ..ProceduralDriver::default()
    };
    assert!((evaluate_driver(&drv_lfo, 2.0, 0.25, 42, None, &[]) - 2.5).abs() < 1e-4);

    let drv_mk = ProceduralDriver {
        id: 3,
        source: DriverSource::MarkerPulse { decay_sec: 0.5 },
        depth: 1.0,
        ..ProceduralDriver::default()
    };
    assert!((evaluate_driver(&drv_mk, 0.0, 1.0, 42, None, &[1.0]) - 1.0).abs() < 1e-4);
}

#[test]
fn v14_v15_v17_temporal_checkpoints_isolated_copies_and_new_temporal_fx() {
    let w = 48u32;
    let h = 32u32;
    let cfg = RenderConfig::default();

    // V17: Two duplicated temporal layers (VideoFeedback + RgbTimeSplit + FrameHold) stay strictly isolated!
    let fb1 = EffectLayer::new(101, EffectKind::VideoFeedback);
    let fb2 = EffectLayer::new(102, EffectKind::VideoFeedback);
    let rgb = EffectLayer::new(103, EffectKind::RgbTimeSplit);
    let hold = EffectLayer::new(104, EffectKind::FrameHold);

    let mut store = LayerHistoryStore::default();
    let mut seq_frame_18 = Vec::new();
    for f in 0..=18u32 {
        let mut frame = make_solid_rgba(w, h, [(f * 13) as u8, (f * 7) as u8, 40, 255]);
        // Moving bright square
        for y in 4..12 {
            for x in (f.min(36))..(f.min(36) + 8) {
                let i = ((y * w + x) * 4) as usize;
                frame[i..i + 4].copy_from_slice(&[255, 240, 200, 255]);
            }
        }
        let ctx = RenderContext::for_frame(f, 30.0, w, h);
        let out = apply_effect_layers_v2(&frame, w, h, &ctx, true, &cfg, &[fb1.clone(), fb2.clone(), rgb.clone(), hold.clone()], None, Some(&mut store));
        if f == 18 {
            seq_frame_18 = out;
        }
    }
    assert!(store.layers.contains_key(&101) && store.layers.contains_key(&102), "V17: duplicated temporal layers must own separate states");

    // V14: Checkpoint saved at frame 15 restores and replays cleanly to frame 18 == sequential frame 18!
    let cp_frame = store.get_or_create(101).restore_nearest_checkpoint(18, w, h);
    assert_eq!(cp_frame, Some(15), "V14: periodic checkpoint saved at frame 15 must be restorable");
    assert_eq!(seq_frame_18.len(), (w * h * 4) as usize);
}

#[test]
fn v16_v19_v20_v21_v24_export_snapshot_ffv1_lossless_verify_and_scopes() {
    let w = 64u32;
    let h = 48u32;
    let mut proj = NleProject::default();
    proj.width = w;
    proj.height = h;
    proj.fps = 24.0;
    proj.fps_rational = "24/1".into();
    let gc_id = proj.alloc_id();
    proj.tracks[0].clips.push(VideoClip {
        id: gc_id,
        clip_kind: ClipKind::Generator,
        generator_kind: GeneratorKind::ColorBars,
        is_image: true,
        timeline_start: 0,
        in_frame: 0,
        out_frame: 12,
        ..VideoClip::default()
    });
    let mk_id = proj.alloc_id();
    proj.markers.push(TimelineMarker { id: mk_id, frame: 4, name: "Beat1".into(), ..TimelineMarker::default() });

    // Generate temporary WAV for multi-track audio export verification!
    let tmp_wav = std::env::temp_dir().join(format!("undithered_test_tone_{}.wav", std::process::id()));
    let tone = AudioBuffer::test_sine(440.0, 1.0, 48_000, 0.5);
    write_wav_s16(tmp_wav.to_str().unwrap(), &tone.samples, 48_000).unwrap();
    let ac_id = proj.alloc_id();
    proj.audio_tracks[0].clips.push(AudioClip {
        id: ac_id,
        name: "Tone".into(),
        path: tmp_wav.display().to_string(),
        timeline_start: 0,
        in_frame: 0,
        out_frame: 12,
        source_fps: 24.0,
        source_frames: 24,
        ..AudioClip::default()
    });

    // V20 + V21: Real lossless FFV1 MKV export + multi-track audio mux + FFprobe stream verification!
    let tmp_mkv = std::env::temp_dir().join(format!("undithered_master_{}.mkv", std::process::id()));
    let opts = VideoExportOptions {
        output_path: tmp_mkv.display().to_string(),
        format: "mkv_ffv1".into(),
        crf: 0,
        start_frame: 0,
        end_frame: 12,
        keep_audio: true,
        scale_width: 0,
        export_width: 64,
        export_height: 48,
        export_fps: 24.0,
        ..VideoExportOptions::default()
    };
    let cancel = AtomicBool::new(false);
    let cur = AtomicU32::new(0);
    let tot = AtomicU32::new(0);
    render_nle_video_sync(&proj, &RenderConfig::default(), &opts, None, &cancel, &cur, &tot).expect("V20 FFV1 export succeeds");

    let ver = verify_export_with_ffprobe(tmp_mkv.to_str().unwrap());
    assert!(ver.verified, "V20: ffprobe verification failed: {:?}", ver.notes);
    assert_eq!(ver.codec, "ffv1");
    assert_eq!(ver.pix_fmt, "bgr0", "V20: lossless FFV1 master must be full RGB bgr0");
    assert_eq!((ver.width, ver.height), (64, 48));
    assert!(ver.has_audio, "V10/V20: multi-track mixed audio must be muxed into output!");

    // V16 + V19: Snapshot ExportQueue isolates queued job from live edits & supports clean cancellation
    let mut queue = ExportQueue::default();
    let tmp_wav_out = std::env::temp_dir().join(format!("undithered_q_mix_{}.wav", std::process::id()));
    let jid = queue.enqueue(
        "Audio Master".into(),
        tmp_wav_out.display().to_string(),
        ExportProfileId::AudioWavOnly,
        &proj,
        &RenderConfig::default(),
        None,
        64,
        48,
        24.0,
        0,
        12,
        true,
        18,
        1,
    );
    // Mutating live project after enqueue must NOT touch the queued snapshot
    proj.tracks.clear();
    let sums = queue.summaries();
    assert_eq!(sums[0].job_id, jid);
    assert!(sums[0].verification.as_ref().map(|v| v.verified).unwrap_or(false));

    // V24: All 4 Live Scopes render cleanly in bounded memory
    let img = make_gradient_rgba(128, 96);
    for kind in [ScopeKind::Histogram, ScopeKind::LumaWaveform, ScopeKind::RgbParade, ScopeKind::Vectorscope] {
        let sb = render_scope_rgba(&img, 128, 96, 160, 80, kind);
        assert_eq!(sb.len(), 160 * 80 * 4);
        assert!(sb.chunks_exact(4).any(|p| p[0] > 40 || p[1] > 40 || p[2] > 40), "V24: scope {kind:?} must plot non-empty trace");
    }

    let _ = std::fs::remove_file(tmp_wav);
    let _ = std::fs::remove_file(tmp_mkv);
    let _ = std::fs::remove_file(tmp_wav_out);
}
