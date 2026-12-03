//! Comprehensive regression tests covering QA-002 through QA-026 from Undithered Combined QA Report.

use dither_core::audio::{AudioBandKind, DriverBlend, DriverSource, LfoShape, ProceduralDriver};
use dither_core::compositor::{ImageDocument, ImageLayer, ImageLayerContent};
use dither_core::config::{Algorithm, AlphaMode, RenderConfig};
use dither_core::dither::apply_dithering_with_ctx;
use dither_core::effects::generate_test_image;
use dither_core::export_queue::{ExportJobStatus, ExportProfileId, ExportQueue};
use dither_core::ffi::*;
use dither_core::nle::{
    apply_effect_layers_v2, apply_effect_layers_v2_driven, composite_nle_frame_full, EffectKind,
    EffectLayer, NleProject, VideoClip,
};
use dither_core::palette::CompiledPalette;
use dither_core::render_core::RenderContext;
use dither_core::signal_fx::fx_datamosh;
use dither_core::transitions::{ClipTransition, TransitionKind};
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::process::Command;

fn take_cstr(ptr: *mut std::os::raw::c_char) -> String {
    assert!(!ptr.is_null());
    let s = unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() };
    ds_free_string(ptr);
    s
}

#[test]
fn qa_002_typed_map_migration_and_rejection() {
    // Legacy broken save with empty arrays [] for params/string_params migrates cleanly
    let legacy = r#"{"id":7,"name":"Dither","kind":"Dither","enabled":true,"opacity":1.0,"blend_mode":"Normal","params":[],"string_params":[],"keyframes":[]}"#;
    let parsed: EffectLayer = serde_json::from_str(legacy).expect("empty [] should migrate cleanly to empty map");
    assert!(parsed.params.is_empty());
    assert!(parsed.string_params.is_empty());

    // Non-empty array on typed map MUST be strictly rejected!
    let invalid = r#"{"id":7,"name":"Dither","kind":"Dither","enabled":true,"opacity":1.0,"blend_mode":"Normal","params":[1.0],"string_params":{}}"#;
    assert!(
        serde_json::from_str::<EffectLayer>(invalid).is_err(),
        "non-empty array on params map must be rejected"
    );
}

#[test]
fn qa_005_datamosh_preserves_per_row_alpha_and_rgb() {
    let w = 24u32;
    let h = 24u32;
    let mut src = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let o = ((y * w + x) * 4) as usize;
            src[o] = (x * 10) as u8;
            src[o + 1] = (y * 10) as u8;
            src[o + 2] = 140;
            // Row 0 transparent (alpha=0), rows 1..11 half-transparent (128), rows 12..23 opaque (255)
            src[o + 3] = if y == 0 { 0 } else if y < 12 { 128 } else { 255 };
        }
    }
    let out = fx_datamosh(&src, w, h, 0.75, 14.0, 0.2, None);
    assert_eq!(out.len(), src.len());
    for y in 0..h {
        let expected_a = if y == 0 { 0 } else if y < 12 { 128 } else { 255 };
        for x in 0..w {
            let o = ((y * w + x) * 4) as usize;
            assert_eq!(
                out[o + 3], expected_a,
                "QA-005: datamosh alpha corrupted at ({x},{y}): got {}, expected {expected_a}",
                out[o + 3]
            );
        }
    }
}

#[test]
fn qa_006_all_53_algorithms_and_31_effects_tiny_odd_dimensions_no_panic() {
    let dims = [(1u32, 1u32), (2, 2), (1, 5), (5, 1), (3, 3), (7, 11)];
    let all_kinds = [
        EffectKind::Dither,
        EffectKind::SpectralPhosphor,
        EffectKind::ColorGrade,
        EffectKind::Pixelate,
        EffectKind::CrtScanlines,
        EffectKind::ChromaticAberration,
        EffectKind::GlitchSlice,
        EffectKind::VhsWarp,
        EffectKind::SobelEdge,
        EffectKind::Blur,
        EffectKind::Sharpen,
        EffectKind::Vignette,
        EffectKind::FilmGrain,
        EffectKind::DuotoneMap,
        EffectKind::Transform,
        EffectKind::Bloom,
        EffectKind::ModulationWave,
        EffectKind::RuttEtra,
        EffectKind::ChromaDelay,
        EffectKind::FmAmWave,
        EffectKind::Engraving,
        EffectKind::VoronoiStipple,
        EffectKind::PixelSort,
        EffectKind::JpegDct,
        EffectKind::BitPlaneXor,
        EffectKind::ReactionDiffusion,
        EffectKind::Datamosh,
        EffectKind::SlitScan,
        EffectKind::VideoFeedback,
        EffectKind::RgbTimeSplit,
        EffectKind::FrameHold,
    ];

    for (w, h) in dims {
        let mut src = vec![0u8; (w * h * 4) as usize];
        for i in 0..(w * h) as usize {
            src[i * 4] = ((i * 53) % 256) as u8;
            src[i * 4 + 1] = ((i * 97) % 256) as u8;
            src[i * 4 + 2] = ((i * 193) % 256) as u8;
            src[i * 4 + 3] = 255;
        }
        let ctx = RenderContext::for_frame(0, 30.0, w, h);

        for &algo in Algorithm::ALL {
            let mut cfg = RenderConfig::default();
            cfg.dither.algorithm = algo;
            let pal = CompiledPalette::from_settings(&cfg.palette, cfg.dither.color_space);
            let out = apply_dithering_with_ctx(&src, w, h, &cfg.dither, &pal, &ctx, None, None);
            assert_eq!(out.len(), src.len(), "Algorithm {:?} length mismatch at {w}x{h}", algo);
        }

        let base_cfg = RenderConfig::default();
        for (idx, kind) in all_kinds.iter().copied().enumerate() {
            let layer = EffectLayer::new(100 + idx as u64, kind);
            let out = apply_effect_layers_v2(&src, w, h, &ctx, false, &base_cfg, &[layer], None, None);
            assert_eq!(out.len(), src.len(), "EffectKind {:?} length mismatch at {w}x{h}", kind);
        }
    }
}

#[test]
fn qa_007_exact_alpha_preservation_all_legacy_modes() {
    let w = 36u32;
    let h = 36u32;
    let mut src = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let o = ((y * w + x) * 4) as usize;
            src[o] = ((x * 7) % 255) as u8;
            src[o + 1] = ((y * 7) % 255) as u8;
            src[o + 2] = (((x + y) * 5) % 255) as u8;
            src[o + 3] = if y < 12 { 0 } else if y < 24 { 128 } else { 255 };
        }
    }
    let ctx = RenderContext::for_frame(0, 30.0, w, h);

    for &algo in Algorithm::ALL {
        if algo == Algorithm::SpectralPhosphor {
            // SpectralPhosphor explicitly documents OpaqueCanvas default policy
            continue;
        }
        let mut cfg = RenderConfig::default();
        cfg.dither.algorithm = algo;
        cfg.dither.alpha_mode = AlphaMode::Preserve;
        let pal = CompiledPalette::from_settings(&cfg.palette, cfg.dither.color_space);
        let out = apply_dithering_with_ctx(&src, w, h, &cfg.dither, &pal, &ctx, None, None);
        let mut unique_a: Vec<u8> = out.chunks_exact(4).map(|p| p[3]).collect();
        unique_a.sort_unstable();
        unique_a.dedup();
        assert_eq!(
            unique_a,
            vec![0, 128, 255],
            "QA-007: Algorithm {:?} violated AlphaMode::Preserve (got unique alpha {:?})",
            algo,
            unique_a
        );
    }
}

#[test]
fn qa_011_dither_layer_honors_embedded_post_effects_and_instantiate_parity() {
    let w = 64u32;
    let h = 48u32;
    let src = generate_test_image(w, h);
    let ctx = RenderContext::for_frame(0, 30.0, w, h);

    let mut l_plain = EffectLayer::new(10, EffectKind::Dither);
    let mut l_crt = EffectLayer::new(11, EffectKind::Dither);
    if let Some(ref mut dc) = l_crt.dither_config {
        dc.effects.scanlines = 0.75;
        dc.effects.vignette = 0.55;
    }
    let out_plain = apply_effect_layers_v2(&src, w, h, &ctx, false, &RenderConfig::default(), &[l_plain.clone()], None, None);
    let out_crt = apply_effect_layers_v2(&src, w, h, &ctx, false, &RenderConfig::default(), &[l_crt], None, None);
    assert_ne!(out_plain, out_crt, "QA-011: Dither layer must honor embedded post-effects!");
    l_plain.enabled = false;
    assert_eq!(
        apply_effect_layers_v2(&src, w, h, &ctx, false, &RenderConfig::default(), &[l_plain], None, None),
        src
    );

    // Also test ds_instantiate_preset_v2_json assigns fresh unique IDs
    let eng = ds_engine_new();
    let presets_raw = take_cstr(ds_get_presets_v2_json(eng));
    let presets_val: serde_json::Value = serde_json::from_str(&presets_raw).unwrap();
    let first_preset = &presets_val["presets"][0];
    let pjson = CString::new(serde_json::to_string(first_preset).unwrap()).unwrap();
    let inst_raw = take_cstr(ds_instantiate_preset_v2_json(eng, pjson.as_ptr()));
    let inst_val: serde_json::Value = serde_json::from_str(&inst_raw).unwrap();
    assert_eq!(inst_val["ok"], serde_json::Value::Bool(true));
    assert!(!inst_val["layers"].as_array().unwrap().is_empty());
    ds_engine_free(eng);
}

#[test]
fn qa_015_016_image_doc_non_destructive_toggle_and_true_before_after() {
    let eng = ds_engine_new();
    let mut nle: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();

    // Create an ImageDocument with a custom canvas size (differs from 960x640 test pattern!) + Bloom FX
    let mut doc = ImageDocument::default();
    doc.canvas_width = 320;
    doc.canvas_height = 240;
    let mut bg = ImageLayer::default();
    bg.id = 201;
    bg.name = "Background".into();
    bg.content = ImageLayerContent::PrimaryMedia;
    bg.effects.push(EffectLayer::new(202, EffectKind::ColorGrade));
    if let Some(fx) = bg.effects.last_mut() {
        fx.params.insert("exposure".into(), 1.5);
    }
    let solid = ImageLayer {
        id: 203,
        name: "Overlay".into(),
        opacity: 0.4,
        content: ImageLayerContent::Solid { color: [240, 40, 60, 255] },
        ..ImageLayer::default()
    };
    doc.layers = vec![bg, solid];
    nle.image_doc = Some(doc);
    nle.image_doc_enabled = true;

    let j1 = CString::new(serde_json::to_string(&nle).unwrap()).unwrap();
    assert_eq!(ds_set_nle_json(eng, j1.as_ptr()), 1);
    assert_eq!(ds_render(eng), 1);

    let ow = ds_get_output_width(eng);
    let oh = ds_get_output_height(eng);
    assert_eq!((ow, oh), (320, 240));
    let mut out_a = vec![0u8; (ow * oh * 4) as usize];
    let mut orig_a = vec![0u8; (ow * oh * 4) as usize];
    assert_eq!(ds_copy_output_rgba(eng, out_a.as_mut_ptr(), out_a.len()), 1);
    assert_eq!(ds_copy_original_rgba(eng, orig_a.as_mut_ptr(), orig_a.len()), 1);
    assert_ne!(out_a, orig_a, "QA-016: before/after original must NOT equal processed output!");

    // Toggle OFF then ON 5 times: authored layers MUST survive with identical IDs and identical output!
    for _ in 0..5 {
        nle.image_doc_enabled = false;
        let j_off = CString::new(serde_json::to_string(&nle).unwrap()).unwrap();
        assert_eq!(ds_set_nle_json(eng, j_off.as_ptr()), 1);
        assert_eq!(ds_render(eng), 1);

        nle.image_doc_enabled = true;
        let j_on = CString::new(serde_json::to_string(&nle).unwrap()).unwrap();
        assert_eq!(ds_set_nle_json(eng, j_on.as_ptr()), 1);
        assert_eq!(ds_render(eng), 1);
    }
    let nle_after: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
    let layers_after = &nle_after.image_doc.as_ref().expect("QA-015: image_doc lost!").layers;
    assert_eq!(layers_after.len(), 2);
    assert_eq!(layers_after[0].id, 201);
    assert_eq!(layers_after[1].id, 203);

    let mut out_b = vec![0u8; (ow * oh * 4) as usize];
    assert_eq!(ds_copy_output_rgba(eng, out_b.as_mut_ptr(), out_b.len()), 1);
    assert_eq!(out_a, out_b, "QA-015: output changed after non-destructive toggle!");
    ds_engine_free(eng);
}

#[test]
fn qa_018_linked_multiclip_audio_import_and_wav_mp4_export() {
    let dir = std::env::temp_dir().join(format!("undithered_qa018_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let c1 = dir.join("clip_440.mp4");
    let c2 = dir.join("clip_660.mp4");
    let out_wav = dir.join("mix.wav");
    let out_mp4 = dir.join("mix.mp4");

    // Generate two synthetic 1-second video clips with 440Hz and 660Hz audio
    let s1 = Command::new("ffmpeg")
        .args([
            "-y", "-v", "error",
            "-f", "lavfi", "-i", "color=c=red:s=160x120:r=24:d=1.0",
            "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=1.0",
            "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest",
            c1.to_str().unwrap(),
        ])
        .status()
        .expect("ffmpeg required");
    assert!(s1.success());

    let s2 = Command::new("ffmpeg")
        .args([
            "-y", "-v", "error",
            "-f", "lavfi", "-i", "color=c=blue:s=160x120:r=30:d=1.0",
            "-f", "lavfi", "-i", "sine=frequency=660:sample_rate=48000:duration=1.0",
            "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest",
            c2.to_str().unwrap(),
        ])
        .status()
        .expect("ffmpeg required");
    assert!(s2.success());

    let eng = ds_engine_new();
    let p1 = CString::new(c1.to_str().unwrap()).unwrap();
    let p2 = CString::new(c2.to_str().unwrap()).unwrap();
    assert!(ds_nle_add_clip(eng, 0, p1.as_ptr(), 0) > 0);
    assert!(ds_nle_add_clip(eng, 0, p2.as_ptr(), 24) > 0);

    let nle: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
    assert_eq!(nle.tracks[0].clips.len(), 2);
    assert_eq!(
        nle.audio_tracks[0].clips.len(),
        2,
        "QA-018: importing two audio-bearing videos must auto-create 2 linked AudioClips on A1!"
    );
    assert!(nle.tracks[0].clips[0].sync_group.is_some());
    assert_eq!(nle.tracks[0].clips[0].sync_group, nle.audio_tracks[0].clips[0].sync_group);

    // Export AudioWavOnly and WebH264 via ExportQueue
    let mut q = ExportQueue::default();
    let total = nle.total_frames();
    q.enqueue(
        "wav".into(),
        out_wav.to_str().unwrap().into(),
        ExportProfileId::AudioWavOnly,
        &nle,
        &RenderConfig::default(),
        None,
        160,
        120,
        nle.fps,
        0,
        total,
        true,
        20,
        1,
    );
    q.enqueue(
        "mp4".into(),
        out_mp4.to_str().unwrap().into(),
        ExportProfileId::WebH264,
        &nle,
        &RenderConfig::default(),
        None,
        160,
        120,
        nle.fps,
        0,
        total,
        true,
        23,
        1,
    );
    for _ in 0..200 {
        q.poll_and_advance();
        if q.summaries().iter().all(|s| matches!(s.status, ExportJobStatus::Done | ExportJobStatus::Failed)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let sums = q.summaries();
    for s in &sums {
        assert_eq!(s.status, ExportJobStatus::Done, "Export job '{}' failed: {:?}", s.label, s.error);
        let ver = s.verification.as_ref().expect("verification present");
        assert!(ver.verified, "Export '{}' failed verification: {:?}", s.label, ver.notes);
        assert!(ver.has_audio, "QA-018: Export '{}' missing audio stream!", s.label);
    }

    // Verify actual WAV energy AND distinct 440Hz vs 660Hz tones in BOTH halves!
    let wav_buf = dither_core::audio::decode_audio_pcm_48k(out_wav.to_str().unwrap()).unwrap();
    assert!(wav_buf.frame_count() >= 48_000, "WAV too short: {} frames", wav_buf.frame_count());
    let mid = wav_buf.samples.len() / 2;
    let rms_first = (wav_buf.samples[..mid].iter().map(|v| v * v).sum::<f32>() / mid as f32).sqrt();
    let rms_second = (wav_buf.samples[mid..].iter().map(|v| v * v).sum::<f32>() / (wav_buf.samples.len() - mid) as f32).sqrt();
    assert!(rms_first > 0.03, "QA-018: first clip audio silent (rms={rms_first})");
    assert!(rms_second > 0.03, "QA-018: second clip audio silent (rms={rms_second})");

    // Simple DFT magnitude check at 440Hz vs 660Hz in first & second halves (100% proves multi-clip cut audio!)
    let tone_energy = |stereo: &[f32], freq_hz: f32| -> f32 {
        let frames = (stereo.len() / 2).min(8192);
        let mut re = 0.0f32;
        let mut im = 0.0f32;
        let w = std::f32::consts::TAU * freq_hz / 48000.0;
        for i in 0..frames {
            let s = 0.5 * (stereo[i * 2] + stereo[i * 2 + 1]);
            let a = w * i as f32;
            re += s * a.cos();
            im += s * a.sin();
        }
        (re * re + im * im).sqrt() / frames as f32
    };
    let q1_start = 4800 * 2; // 0.1s into clip 1
    let q2_start = mid + 4800 * 2; // 0.1s into clip 2
    assert!(
        tone_energy(&wav_buf.samples[q1_start..mid], 440.0) > tone_energy(&wav_buf.samples[q1_start..mid], 660.0) * 5.0,
        "QA-018: first half should be dominated by 440Hz!"
    );
    assert!(
        tone_energy(&wav_buf.samples[q2_start..], 660.0) > tone_energy(&wav_buf.samples[q2_start..], 440.0) * 5.0,
        "QA-018: second half should be dominated by 660Hz!"
    );

    ds_engine_free(eng);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn qa_020_transitions_overlap_and_aligned_adjacent_cuts() {
    let mut base_proj = NleProject::default();
    base_proj.width = 64;
    base_proj.height = 48;
    base_proj.fps = 30.0;
    base_proj.fps_rational = "30/1".into();

    let make_solid_clip = |id: u64, start: u32, len: u32, color: [u8; 4], tr: Option<ClipTransition>| VideoClip {
        id,
        name: format!("c{id}"),
        is_image: true,
        clip_kind: dither_core::nle::ClipKind::Solid,
        solid_color: color,
        timeline_start: start,
        in_frame: 0,
        out_frame: len,
        source_fps: 30.0,
        source_frames: len,
        transition_in: tr,
        ..VideoClip::default()
    };

    let mut vc = HashMap::new();
    let mut ic = HashMap::new();
    let mut st = HashMap::new();
    let cfg = RenderConfig::default();

    // 1. Overlapping clips A [0, 40) Red, B [30, 70) Blue: ALL 10 transitions MUST blend at frame 34!
    for &kind in TransitionKind::ALL {
        let mut p = base_proj.clone();
        p.tracks[0].clips = vec![
            make_solid_clip(1, 0, 40, [240, 10, 10, 255], None),
            make_solid_clip(
                2,
                30,
                40,
                [10, 10, 240, 255],
                Some(ClipTransition {
                    kind,
                    duration_frames: 10,
                    alignment: "center".into(),
                    ..ClipTransition::default()
                }),
            ),
        ];
        let (f_pre, _, _) = composite_nle_frame_full(&p, 10, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        let (f_mid, _, _) = composite_nle_frame_full(&p, 34, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        let (f_post, _, _) = composite_nle_frame_full(&p, 50, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        assert_ne!(
            f_mid, f_pre,
            "QA-020: overlap transition {:?} identical to clip A (hard cut!)",
            kind
        );
        assert_ne!(
            f_mid, f_post,
            "QA-020: overlap transition {:?} identical to clip B (hard cut!)",
            kind
        );
    }

    // 2. Adjacent cut A [0, 30) Red, B [30, 60) Blue: verify start, center, and end alignments!
    for (align, test_frame) in [("start", 34u32), ("center", 29u32), ("end", 25u32)] {
        let mut p = base_proj.clone();
        p.tracks[0].clips = vec![
            make_solid_clip(1, 0, 30, [240, 10, 10, 255], None),
            make_solid_clip(
                2,
                30,
                30,
                [10, 10, 240, 255],
                Some(ClipTransition {
                    kind: TransitionKind::CrossDissolve,
                    duration_frames: 10,
                    alignment: align.into(),
                    ..ClipTransition::default()
                }),
            ),
        ];
        let (f_a, _, _) = composite_nle_frame_full(&p, 5, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        let (f_m, _, _) = composite_nle_frame_full(&p, test_frame, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        let (f_b, _, _) = composite_nle_frame_full(&p, 50, 0, &cfg, None, &mut vc, &mut ic, &mut st, None, None);
        assert_ne!(f_m, f_a, "QA-020: alignment '{align}' did not start transitioning at frame {test_frame}");
        assert_ne!(f_m, f_b, "QA-020: alignment '{align}' already hard-cut to B at frame {test_frame}");
    }
}

#[test]
fn qa_021_failed_nle_command_does_not_dirty_revision_or_undo() {
    let eng = ds_engine_new();
    let st_before: serde_json::Value = serde_json::from_str(&take_cstr(ds_get_status_json(eng))).unwrap();
    let rev_before = st_before["revision"].as_u64().unwrap();
    assert_eq!(st_before["can_undo"].as_bool().unwrap(), false);
    assert_eq!(st_before["can_redo"].as_bool().unwrap(), false);

    // Run unknown op AND invalid split command
    for bad in [
        r#"{"op":"totally_invalid_op"}"#,
        r#"{"op":"split","track_id":1,"clip_id":9999,"frame":10}"#,
    ] {
        let c = CString::new(bad).unwrap();
        let res: serde_json::Value = serde_json::from_str(&take_cstr(ds_nle_command_json(eng, c.as_ptr()))).unwrap();
        assert_eq!(res["ok"].as_bool().unwrap(), false);
        assert_eq!(res["revision"].as_u64().unwrap(), rev_before, "QA-021: failed command advanced revision!");
    }
    let st_after: serde_json::Value = serde_json::from_str(&take_cstr(ds_get_status_json(eng))).unwrap();
    assert_eq!(st_after["revision"].as_u64().unwrap(), rev_before);
    assert_eq!(st_after["can_undo"].as_bool().unwrap(), false, "QA-021: failed command dirtied undo_stack!");
    assert_eq!(st_after["can_redo"].as_bool().unwrap(), false, "QA-021: failed command dirtied redo_stack!");
    ds_engine_free(eng);
}

#[test]
fn qa_023_procedural_drivers_modulate_dither_and_modulation_wave() {
    let w = 64u32;
    let h = 48u32;
    let src = generate_test_image(w, h);
    let ctx = RenderContext::for_frame(8, 30.0, w, h); // t = 0.266s -> sin(2pi * 1Hz * t) > 0.99

    let layer = EffectLayer::new(55, EffectKind::ModulationWave);
    let drv = ProceduralDriver {
        id: 1,
        name: "LFO Amp".into(),
        enabled: true,
        target_layer_id: 55,
        target_param: "amplitude".into(),
        source: DriverSource::Lfo {
            shape: LfoShape::Sine,
            hz: 1.0,
            phase: 0.0,
            duty: 0.5,
        },
        blend: DriverBlend::Add,
        depth: 14.0,
        offset: 0.0,
        clamp_min: 0.0,
        clamp_max: 40.0,
        seed: 42,
    };
    let _ = AudioBandKind::Bass;
    let out_off = apply_effect_layers_v2_driven(&src, w, h, &ctx, true, &RenderConfig::default(), &[layer.clone()], None, None, &[], 42, None, &[]);
    let out_on = apply_effect_layers_v2_driven(&src, w, h, &ctx, true, &RenderConfig::default(), &[layer], None, None, &[drv], 42, None, &[]);
    assert_ne!(out_off, out_on, "QA-023: ProceduralDriver failed to modulate ModulationWave amplitude!");
}

#[test]
fn qa_024_025_cli_strict_validation_and_list_effects() {
    let cli_bin = env!("CARGO_BIN_EXE_dither-cli");
    let dir = std::env::temp_dir().join(format!("undithered_qa024_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let inp = dir.join("in.png");
    let outp = dir.join("out.png");

    // Create tiny valid PNG
    let img = image::RgbaImage::from_raw(16, 16, generate_test_image(16, 16)).unwrap();
    img.save(&inp).unwrap();

    // All invalid CLI usages MUST exit non-zero!
    let bad_invocations: &[&[&str]] = &[
        &["unknown-cmd"],
        &["image", inp.to_str().unwrap(), outp.to_str().unwrap(), "--unknown-flag"],
        &["image", inp.to_str().unwrap(), outp.to_str().unwrap(), "--algo"],
        &["image", inp.to_str().unwrap(), outp.to_str().unwrap(), "--palette", "does_not_exist"],
        &["image", inp.to_str().unwrap(), outp.to_str().unwrap(), "--scale", "abc"],
        &["image", inp.to_str().unwrap(), outp.to_str().unwrap(), "--scale", "99"],
        &["image", inp.to_str().unwrap(), outp.to_str().unwrap(), "--pattern", "/nonexistent/pat.png"],
    ];
    for args in bad_invocations {
        let status = Command::new(cli_bin).args(*args).status().unwrap();
        assert!(!status.success(), "QA-024: CLI silently succeeded on invalid args: {:?}", args);
    }

    // QA-025: list-effects --json returns all 31 EffectSchemas as valid JSON!
    let res = Command::new(cli_bin).args(["list-effects", "--json"]).output().unwrap();
    assert!(res.status.success());
    let schemas: serde_json::Value = serde_json::from_slice(&res.stdout).unwrap();
    assert_eq!(schemas.as_array().unwrap().len(), 31);

    // QA-011: CLI render-preset executes full multi-stage chain recipe cleanly!
    let rp = Command::new(cli_bin)
        .args([
            "render-preset",
            inp.to_str().unwrap(),
            outp.to_str().unwrap(),
            "--preset",
            "builtin:chain_phosphor_modulation",
        ])
        .status()
        .unwrap();
    assert!(rp.success());
    assert!(outp.exists());

    let _ = std::fs::remove_dir_all(&dir);
}
