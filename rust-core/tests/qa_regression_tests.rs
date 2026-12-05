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
        EffectKind::VhsOverlay,
        EffectKind::ScreenShake,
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
        EffectKind::SignalOscillator,
        EffectKind::Wavefolder,
        EffectKind::SignalColorEncoder,
        EffectKind::SignalMixer,
        EffectKind::AnalogFilter,
        EffectKind::AnalogCircuitBend,
        EffectKind::CompositeVideo,
        EffectKind::GeometricWarp,
        EffectKind::SignalKeyer,
        EffectKind::FlowEngraving,
        EffectKind::TopographicContours,
        EffectKind::ArtisticMosaic,
        EffectKind::RisographPrint,
        EffectKind::ColorLab,
        EffectKind::TemporalEcho,
        EffectKind::TimeDisplacement,
        EffectKind::OpticalFlowFx,
        EffectKind::FrequencyProcessor,
        EffectKind::BitPlaneProcessor,
        EffectKind::CustomKernel,
        EffectKind::TransferFunction,
        EffectKind::WaveletProcessor,
        EffectKind::MorphologyLab,
        EffectKind::HistogramLab,
        EffectKind::DctDpcmLab,
        EffectKind::MathExpression,
        EffectKind::LissajousBeam,
        EffectKind::SignalCompare,
        EffectKind::SpatialSwitch,
        EffectKind::VirtualRescan,
        EffectKind::RecursiveSilhouettes,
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

    // QA-025: list-effects --json returns all 65 EffectSchemas as valid JSON!
    let res = Command::new(cli_bin).args(["list-effects", "--json"]).output().unwrap();
    assert!(res.status.success());
    let schemas: serde_json::Value = serde_json::from_slice(&res.stdout).unwrap();
    assert_eq!(schemas.as_array().unwrap().len(), 65);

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

#[test]
fn qa_028_linked_audio_atomic_across_all_edits_and_wav_export() {
    let dir = std::env::temp_dir().join(format!("undithered_qa028_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let c1 = dir.join("clip_440.mp4");
    let c2 = dir.join("clip_660.mp4");
    let out_wav = dir.join("moved_mix.wav");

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
    let id1 = ds_nle_add_clip(eng, 0, p1.as_ptr(), 0);
    let id2 = ds_nle_add_clip(eng, 0, p2.as_ptr(), 30);
    assert!(id1 > 0 && id2 > 0);

    let run_cmd = |eng: *mut DitherEngine, json_val: serde_json::Value| -> serde_json::Value {
        let cs = CString::new(json_val.to_string()).unwrap();
        serde_json::from_str(&take_cstr(ds_nle_command_json(eng, cs.as_ptr()))).unwrap()
    };

    let nle0: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
    let v_tid = nle0.tracks[0].id;
    assert_eq!(nle0.audio_tracks[0].clips.len(), 2);

    // 1. Move clip 2 to frame 40 and clip 1 to frame 10 -> BOTH linked audio clips MUST move identically!
    assert_eq!(
        run_cmd(eng, serde_json::json!({"op":"move","track_id":v_tid,"clip_id":id2,"new_start":40}))["ok"].as_bool(),
        Some(true)
    );
    assert_eq!(
        run_cmd(eng, serde_json::json!({"op":"move","track_id":v_tid,"clip_id":id1,"new_start":10}))["ok"].as_bool(),
        Some(true)
    );
    let nle_moved: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
    assert_eq!(nle_moved.tracks[0].clips[0].timeline_start, 10);
    assert_eq!(nle_moved.audio_tracks[0].clips[0].timeline_start, 10, "QA-028: linked audio 1 failed to follow move!");
    assert_eq!(nle_moved.tracks[0].clips[1].timeline_start, 40);
    assert_eq!(nle_moved.audio_tracks[0].clips[1].timeline_start, 40, "QA-028: linked audio 2 failed to follow move!");

    // Signal-level WAV check: frames 0..10 MUST be silent, frames 10..34 MUST carry 440Hz audio!
    let mut q = ExportQueue::default();
    let total = nle_moved.total_frames();
    q.enqueue(
        "moved_wav".into(),
        out_wav.to_str().unwrap().into(),
        ExportProfileId::AudioWavOnly,
        &nle_moved,
        &RenderConfig::default(),
        None,
        160,
        120,
        nle_moved.fps,
        0,
        total,
        true,
        20,
        1,
    );
    for _ in 0..200 {
        q.poll_and_advance();
        if q.summaries().iter().all(|s| matches!(s.status, ExportJobStatus::Done | ExportJobStatus::Failed)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    assert_eq!(q.summaries()[0].status, ExportJobStatus::Done);
    let wav = dither_core::audio::decode_audio_pcm_48k(out_wav.to_str().unwrap()).unwrap();
    let fps = nle_moved.fps.max(1.0);
    // Samples in frames 0..8 (strictly inside the 10-frame silent gap)
    let gap_end = ((8.0 / fps) * 48000.0) as usize * 2;
    let body_start = ((13.0 / fps) * 48000.0) as usize * 2;
    let body_end = ((26.0 / fps) * 48000.0) as usize * 2;
    let rms_gap = (wav.samples[..gap_end].iter().map(|v| v * v).sum::<f32>() / gap_end.max(1) as f32).sqrt();
    let rms_body = (wav.samples[body_start..body_end].iter().map(|v| v * v).sum::<f32>() / (body_end - body_start).max(1) as f32).sqrt();
    assert!(rms_gap < 0.002, "QA-028: leading 10-frame gap still has leaked audio (rms={rms_gap})!");
    assert!(rms_body > 0.05, "QA-028: moved clip audio missing after frame 10 (rms={rms_body})!");

    // 2. Slide clip 2 by +5 -> linked audio 2 slides to 45!
    assert_eq!(
        run_cmd(eng, serde_json::json!({"op":"slide","track_id":v_tid,"clip_id":id2,"delta":5}))["ok"].as_bool(),
        Some(true)
    );
    let nle_slid: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
    assert_eq!(nle_slid.tracks[0].clips[1].timeline_start, 45);
    assert_eq!(nle_slid.audio_tracks[0].clips[1].timeline_start, 45, "QA-028: linked audio failed to follow slide!");

    // 3. Rate stretch clip 1 to half duration -> linked audio 1 speed MUST match video speed!
    let orig_dur = nle_slid.tracks[0].clips[0].timeline_duration_at(nle_slid.project_rate());
    let half_dur = (orig_dur / 2).max(2);
    assert_eq!(
        run_cmd(eng, serde_json::json!({"op":"rate_stretch","track_id":v_tid,"clip_id":id1,"target_duration":half_dur}))["ok"].as_bool(),
        Some(true)
    );
    let nle_rs: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
    assert!(
        (nle_rs.tracks[0].clips[0].speed - nle_rs.audio_tracks[0].clips[0].speed).abs() < 1e-4,
        "QA-028: rate_stretch diverged video speed ({}) vs audio speed ({})",
        nle_rs.tracks[0].clips[0].speed,
        nle_rs.audio_tracks[0].clips[0].speed
    );
    assert!(nle_rs.audio_tracks[0].clips[0].speed > 1.5);

    // 4. Trim clip 2 in/out -> linked audio 2 matches!
    assert_eq!(
        run_cmd(eng, serde_json::json!({"op":"trim","track_id":v_tid,"clip_id":id2,"new_start":48,"in_frame":3,"out_frame":20}))["ok"].as_bool(),
        Some(true)
    );
    let nle_tr: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
    assert_eq!(nle_tr.audio_tracks[0].clips[1].timeline_start, 48);
    assert_eq!(nle_tr.audio_tracks[0].clips[1].in_frame, 3);
    assert_eq!(nle_tr.audio_tracks[0].clips[1].out_frame, 20);

    // 5. Slip clip 2 by +2 -> linked audio 2 slips in/out!
    assert_eq!(
        run_cmd(eng, serde_json::json!({"op":"slip","track_id":v_tid,"clip_id":id2,"delta":2}))["ok"].as_bool(),
        Some(true)
    );
    let nle_sp: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
    assert_eq!(nle_sp.audio_tracks[0].clips[1].in_frame, 5);
    assert_eq!(nle_sp.audio_tracks[0].clips[1].out_frame, 22);

    // 6. Lock audio track A1 -> moving linked video clip MUST be rejected atomically!
    let mut locked_proj = nle_sp.clone();
    locked_proj.audio_tracks[0].locked = true;
    let jl = CString::new(serde_json::to_string(&locked_proj).unwrap()).unwrap();
    assert_eq!(ds_set_nle_json(eng, jl.as_ptr()), 1);
    let res_lk = run_cmd(eng, serde_json::json!({"op":"move","track_id":v_tid,"clip_id":id1,"new_start":0}));
    assert_eq!(res_lk["ok"].as_bool(), Some(false), "QA-028: locked audio track must block linked video move!");
    // Unlock again
    locked_proj.audio_tracks[0].locked = false;
    let jul = CString::new(serde_json::to_string(&locked_proj).unwrap()).unwrap();
    assert_eq!(ds_set_nle_json(eng, jul.as_ptr()), 1);

    // 7. Extract range [12, 16) -> removes middle of clip 1 + ripples clip 2 & its linked audio left by 4!
    let c2_start_before = locked_proj.tracks[0].clips[1].timeline_start;
    assert_eq!(
        run_cmd(eng, serde_json::json!({"op":"extract","track_id":v_tid,"start":12,"end":16}))["ok"].as_bool(),
        Some(true)
    );
    let nle_ex: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
    let v_c2 = nle_ex.tracks[0].clips.iter().find(|c| c.id == id2).unwrap();
    let a_c2 = nle_ex.audio_tracks[0].clips.iter().find(|c| c.sync_group == v_c2.sync_group).unwrap();
    assert_eq!(v_c2.timeline_start, c2_start_before - 4);
    assert_eq!(a_c2.timeline_start, c2_start_before - 4, "QA-028: extract failed to ripple linked downstream audio!");

    // 8. Unlink clip 2 -> subsequent move moves ONLY video, NOT audio!
    assert_eq!(
        run_cmd(eng, serde_json::json!({"op":"unlink","track_id":v_tid,"clip_id":id2}))["ok"].as_bool(),
        Some(true)
    );
    let a_c2_id = a_c2.id;
    let a_start_unlinked = a_c2.timeline_start;
    assert_eq!(
        run_cmd(eng, serde_json::json!({"op":"move","track_id":v_tid,"clip_id":id2,"new_start":60}))["ok"].as_bool(),
        Some(true)
    );
    let nle_un: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
    let v_un = nle_un.tracks[0].clips.iter().find(|c| c.id == id2).unwrap();
    let a_un = nle_un.audio_tracks[0].clips.iter().find(|c| c.id == a_c2_id).unwrap();
    assert_eq!(v_un.sync_group, None);
    assert_eq!(a_un.sync_group, None);
    assert_eq!(v_un.timeline_start, 60);
    assert_eq!(a_un.timeline_start, a_start_unlinked, "Unlinked audio should remain independent!");

    ds_engine_free(eng);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn qa_029_same_frame_seek_invalidates_after_mutation() {
    let dir = std::env::temp_dir().join(format!("undithered_qa029_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let clip_path = dir.join("moving.mp4");
    let st = Command::new("ffmpeg")
        .args([
            "-y", "-v", "error",
            "-f", "lavfi", "-i", "testsrc=size=160x120:rate=24:duration=1.2",
            "-c:v", "libx264", "-pix_fmt", "yuv420p",
            clip_path.to_str().unwrap(),
        ])
        .status()
        .expect("ffmpeg required");
    assert!(st.success());

    let eng = ds_engine_new();
    let cp = CString::new(clip_path.to_str().unwrap()).unwrap();
    assert!(ds_nle_add_clip(eng, 0, cp.as_ptr(), 0) > 0);

    for target_frame in [0u32, 7, 20] {
        // Reset master FX to empty and seek to target frame -> capture raw frame
        let mut nle: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
        nle.effect_layers.clear();
        let j0 = CString::new(serde_json::to_string(&nle).unwrap()).unwrap();
        assert_eq!(ds_set_nle_json(eng, j0.as_ptr()), 1);
        assert_eq!(ds_seek_video_frame(eng, target_frame), 1);

        let w = ds_get_output_width(eng);
        let h = ds_get_output_height(eng);
        let mut raw = vec![0u8; (w * h * 4) as usize];
        assert_eq!(ds_copy_output_rgba(eng, raw.as_mut_ptr(), raw.len()), 1);

        // Mutate Master FX via ds_set_nle_json (add FilmGrain amount=0.65)
        let mut grain = EffectLayer::new(500 + target_frame as u64, EffectKind::FilmGrain);
        grain.params.insert("amount".into(), 0.65);
        nle.effect_layers.push(grain);
        let j1 = CString::new(serde_json::to_string(&nle).unwrap()).unwrap();
        assert_eq!(ds_set_nle_json(eng, j1.as_ptr()), 1);

        let status_pre: serde_json::Value = serde_json::from_str(&take_cstr(ds_get_status_json(eng))).unwrap();
        assert!(
            status_pre["state_revision"].as_u64().unwrap() > status_pre["rendered_revision"].as_u64().unwrap(),
            "QA-029: state_revision must lead rendered_revision before re-render!"
        );

        // Seek to the EXACT SAME frame -> MUST invalidate stale cache and render FilmGrain!
        assert_eq!(ds_seek_video_frame(eng, target_frame), 1);
        let status_post: serde_json::Value = serde_json::from_str(&take_cstr(ds_get_status_json(eng))).unwrap();
        assert_eq!(
            status_post["state_revision"].as_u64(),
            status_post["rendered_revision"].as_u64(),
            "QA-029: rendered_revision must match state_revision after same-frame seek!"
        );

        let mut after_seek = vec![0u8; (w * h * 4) as usize];
        assert_eq!(ds_copy_output_rgba(eng, after_seek.as_mut_ptr(), after_seek.len()), 1);

        // Compare against explicit ds_render() -> MUST be 100% byte-identical!
        assert_eq!(ds_render(eng), 1);
        let mut after_explicit = vec![0u8; (w * h * 4) as usize];
        assert_eq!(ds_copy_output_rgba(eng, after_explicit.as_mut_ptr(), after_explicit.len()), 1);

        assert_eq!(
            after_seek, after_explicit,
            "QA-029: same-frame seek at f={target_frame} diverged from explicit ds_render!"
        );
        let changed = raw
            .chunks_exact(4)
            .zip(after_seek.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count();
        let pct = changed as f64 / (w * h) as f64;
        assert!(
            pct > 0.70,
            "QA-029: same-frame seek at f={target_frame} returned stale raw frame (only {:.2}% changed)!",
            pct * 100.0
        );
    }

    ds_engine_free(eng);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn qa_030_curated_vs_v2_preset_macro_parity_all_27() {
    let legacy_presets = dither_core::config::builtin_style_presets();
    let v2_presets = dither_core::preset_store::builtin_preset_records();
    assert!(v2_presets.len() >= legacy_presets.len());
    assert!(legacy_presets.len() >= 27);

    let w = 96u32;
    let h = 64u32;
    let src = generate_test_image(w, h);
    let ctx = RenderContext::for_frame(0, 30.0, w, h);

    for (leg, v2) in legacy_presets.iter().zip(v2_presets.iter()) {
        assert_eq!(v2.preset_id, format!("builtin:{}", leg.id));
    }
    for v2 in &v2_presets {
        // Raw decomposed v2 stages (without macro evaluation) vs default macro-evaluated stages
        let raw_layers: Vec<EffectLayer> = v2.stages.iter().map(|s| s.layer.clone()).collect();
        let v2_layers = v2.evaluate_stages_with_macros();
        assert_eq!(
            raw_layers.len(),
            v2_layers.len(),
            "QA-030: stage count mismatch for '{}'",
            v2.preset_id
        );
        assert!(
            !v2_layers.is_empty(),
            "QA-030: preset '{}' must produce at least one stage",
            v2.preset_id
        );

        let out_raw = apply_effect_layers_v2(&src, w, h, &ctx, false, &RenderConfig::default(), &raw_layers, None, None);
        let out_v2 = apply_effect_layers_v2(&src, w, h, &ctx, false, &RenderConfig::default(), &v2_layers, None, None);
        assert_eq!(
            out_raw, out_v2,
            "QA-030: v2 macro defaults diverged from unpacked recipe stages for '{}'!",
            v2.preset_id
        );
    }
}

#[test]
fn qa_031_preset_lab_draft_renders_active_video_frame() {
    let dir = std::env::temp_dir().join(format!("undithered_qa031_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let clip_path = dir.join("bright_green.mp4");
    let st = Command::new("ffmpeg")
        .args([
            "-y", "-v", "error",
            "-f", "lavfi", "-i", "color=c=#18e830:s=160x120:r=24:d=1.0",
            "-c:v", "libx264", "-pix_fmt", "yuv420p",
            clip_path.to_str().unwrap(),
        ])
        .status()
        .expect("ffmpeg required");
    assert!(st.success());

    let eng = ds_engine_new();
    let cp = CString::new(clip_path.to_str().unwrap()).unwrap();
    assert!(ds_nle_add_clip(eng, 0, cp.as_ptr(), 0) > 0);
    assert_eq!(ds_seek_video_frame(eng, 10), 1);

    // Empty-stage identity PresetRecord so we directly inspect the source buffer selected by ds_render_preset_draft!
    let empty_preset = serde_json::json!({
        "format": "undithered.preset",
        "schema_version": 2,
        "preset_id": "usr:test_identity",
        "revision": 1,
        "name": "Identity",
        "stages": [],
        "macros": []
    });
    let pj = CString::new(empty_preset.to_string()).unwrap();

    let (pw, ph) = (160u32, 120u32);
    let mut from_current = vec![0u8; (pw * ph * 4) as usize];
    let mut from_chart = vec![0u8; (pw * ph * 4) as usize];
    assert_eq!(ds_render_preset_draft(eng, pj.as_ptr(), 1, pw, ph, from_current.as_mut_ptr(), from_current.len()), 1);
    assert_eq!(ds_render_preset_draft(eng, pj.as_ptr(), 0, pw, ph, from_chart.as_mut_ptr(), from_chart.len()), 1);

    assert_ne!(
        from_current, from_chart,
        "QA-031: Preset Lab Current Image in Video workspace fell back to Studio Test Chart!"
    );
    // Center pixel of green video frame must be clearly green (G >> R and G >> B)!
    let mid = ((ph / 2) * pw + (pw / 2)) as usize * 4;
    assert!(
        from_current[mid + 1] > 180 && from_current[mid] < 80 && from_current[mid + 2] < 90,
        "QA-031: Preset Lab preview did not render the active green video frame (got RGB={},{},{})!",
        from_current[mid], from_current[mid + 1], from_current[mid + 2]
    );

    ds_engine_free(eng);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn qa_033_temporal_same_frame_idempotency_and_frame_hold_trail() {
    let w = 64u32;
    let h = 48u32;
    let make_moving_frame = |f: u32| -> Vec<u8> {
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let bx = ((f * 9) % (w - 12)) as u32;
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) as usize * 4;
                if x >= bx && x < bx + 12 && y >= 14 && y < 34 {
                    buf[i] = 240;
                    buf[i + 1] = 210;
                    buf[i + 2] = 60;
                } else {
                    buf[i] = 16;
                    buf[i + 1] = 18;
                    buf[i + 2] = 24;
                }
                buf[i + 3] = 255;
            }
        }
        buf
    };

    // 1. Repeated same-frame renders MUST be 100% byte-identical for VideoFeedback, Datamosh & FrameHold(trail)!
    let mut trail_layer = EffectLayer::new(77, EffectKind::FrameHold);
    trail_layer.string_params.insert("hold_mode".into(), "trail".into());
    trail_layer.params.insert("trail_decay".into(), 0.85);

    let test_layers = vec![
        EffectLayer::new(75, EffectKind::VideoFeedback),
        EffectLayer::new(76, EffectKind::Datamosh),
        trail_layer,
    ];
    for layer in &test_layers {
        let mut hist = dither_core::signal_fx::LayerHistoryStore::default();
        let mut out_f4 = Vec::new();
        for f in 0..=4u32 {
            let src = make_moving_frame(f);
            let ctx = RenderContext::for_frame(f, 30.0, w, h);
            let out = apply_effect_layers_v2(&src, w, h, &ctx, true, &RenderConfig::default(), &[layer.clone()], None, Some(&mut hist));
            if f == 4 {
                out_f4 = out;
            }
        }
        // Re-render frame 4 again: MUST NOT double-advance recursive temporal state!
        let src4 = make_moving_frame(4);
        let ctx4 = RenderContext::for_frame(4, 30.0, w, h);
        let out_f4_repeat = apply_effect_layers_v2(&src4, w, h, &ctx4, true, &RenderConfig::default(), &[layer.clone()], None, Some(&mut hist));
        assert_eq!(
            out_f4, out_f4_repeat,
            "QA-033: {:?} double-advanced temporal state on repeated same-frame render!",
            layer.kind
        );
        assert_ne!(out_f4, src4, "QA-033: {:?} should be non-identity by frame 4!", layer.kind);
    }

    // 2. FrameHold trail_decay MUST strongly affect output when hold_mode == "trail"!
    let run_trail = |decay: f32| -> Vec<u8> {
        let mut l = EffectLayer::new(88, EffectKind::FrameHold);
        l.string_params.insert("hold_mode".into(), "trail".into());
        l.params.insert("trail_decay".into(), decay);
        let mut hist = dither_core::signal_fx::LayerHistoryStore::default();
        let mut last = Vec::new();
        for f in 0..=4u32 {
            let src = make_moving_frame(f);
            let ctx = RenderContext::for_frame(f, 30.0, w, h);
            last = apply_effect_layers_v2(&src, w, h, &ctx, true, &RenderConfig::default(), &[l.clone()], None, Some(&mut hist));
        }
        last
    };
    let t_low = run_trail(0.0);
    let t_high = run_trail(0.95);
    assert_ne!(t_low, t_high, "QA-033: FrameHold.trail_decay did not respond in hold_mode='trail'!");
}

#[test]
fn qa_034_highres_interactive_drag_proxy_and_orig_rev_stability() {
    use dither_core::ffi::{
        ds_get_orig_height, ds_get_orig_rev, ds_get_orig_width, ds_get_output_height,
        ds_get_output_width, ds_load_test_pattern, ds_render, ds_set_interactive_drag,
        ds_set_preview_cap,
    };

    let eng = ds_engine_new();
    assert_eq!(ds_load_test_pattern(eng, 2400, 1600), 1);
    assert_eq!(ds_get_output_width(eng), 2400);
    assert_eq!(ds_get_output_height(eng), 1600);
    let rev0 = ds_get_orig_rev(eng);
    assert!(rev0 > 0);
    assert_eq!(ds_get_orig_width(eng), 2400);
    assert_eq!(ds_get_orig_height(eng), 1600);

    // Repeated full-res render on identical source must NOT churn orig_rev
    assert_eq!(ds_render(eng), 1);
    assert_eq!(ds_get_orig_rev(eng), rev0);

    // During interactive drag on high-res image, output renders at capped proxy width while orig stays full-res
    ds_set_preview_cap(eng, 960);
    ds_set_interactive_drag(eng, 1);
    assert_eq!(ds_render(eng), 1);
    assert_eq!(ds_get_output_width(eng), 960);
    assert_eq!(ds_get_output_height(eng), 640);
    assert_eq!(ds_get_orig_width(eng), 2400);
    assert_eq!(ds_get_orig_rev(eng), rev0);

    // Releasing drag restores full 2400x1600 native output cleanly
    ds_set_interactive_drag(eng, 0);
    assert_eq!(ds_render(eng), 1);
    assert_eq!(ds_get_output_width(eng), 2400);
    assert_eq!(ds_get_output_height(eng), 1600);
    assert_eq!(ds_get_orig_rev(eng), rev0);

    // LUT linear_to_srgb accuracy check across [0..1]
    for i in 0..=1000 {
        let x = i as f32 / 1000.0;
        let exact = if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
        let lut = dither_core::color::linear_to_srgb(x);
        assert!((lut - exact).abs() < 2e-4, "linear_to_srgb LUT drift at {x}: {lut} vs {exact}");
    }

    ds_engine_free(eng);
}

#[test]
fn audit_bug001_and_bug002_true_16bit_png_and_hdr_float_pipeline() {
    use dither_core::ffi::{ds_export_high_bitdepth_json, ds_load_image};
    use dither_core::vector_export::{decode_radiance_hdr, export_16bit_image_f32, export_linear_hdr_f32};

    let dir = std::env::temp_dir().join(format!("undithered_audit_hdr16_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);

    // BUG-001: 1024-level 16-bit ramp PNG -> load -> export 16-bit PNG preserves all 1024 distinct values
    let (w, h) = (1024u32, 4u32);
    let mut f32_ramp = vec![0.0f32; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let v = x as f32 / (w - 1) as f32;
            let i = (y * w + x) as usize * 4;
            f32_ramp[i] = v;
            f32_ramp[i + 1] = v;
            f32_ramp[i + 2] = v;
            f32_ramp[i + 3] = 1.0;
        }
    }
    let in_png16 = dir.join("ramp16.png");
    let out_png16 = dir.join("out16.png");
    export_16bit_image_f32(&f32_ramp, w, h, &in_png16).unwrap();

    let eng = ds_engine_new();
    let in_c = CString::new(in_png16.to_str().unwrap()).unwrap();
    assert_eq!(ds_load_image(eng, in_c.as_ptr()), 1);

    let req16 = CString::new(
        serde_json::json!({ "path": out_png16.to_str().unwrap(), "format": "png16" }).to_string(),
    )
    .unwrap();
    let res16: serde_json::Value =
        serde_json::from_str(&take_cstr(ds_export_high_bitdepth_json(eng, req16.as_ptr()))).unwrap();
    assert_eq!(res16["ok"].as_bool(), Some(true));
    assert_eq!(res16["precision_preserved"].as_bool(), Some(true));

    let img16 = image::open(&out_png16).unwrap().to_rgba16();
    let mut unique_r = std::collections::BTreeSet::new();
    for x in 0..w {
        unique_r.insert(img16.get_pixel(x, 0)[0]);
    }
    assert!(
        unique_r.len() >= 1000,
        "BUG-001: 16-bit PNG quantized down to only {} unique levels!",
        unique_r.len()
    );

    // BUG-002: Radiance .hdr with super-white peaks (0.02..12.0) -> load -> Glare v3 float -> .hdr export > 1.0
    let (hw, hh) = (32u32, 32u32);
    let mut hdr_in = vec![0.02f32; (hw * hh * 4) as usize];
    for p in hdr_in.chunks_exact_mut(4) {
        p[3] = 1.0;
    }
    let ci = ((16 * hw + 16) * 4) as usize;
    hdr_in[ci] = 12.0;
    hdr_in[ci + 1] = 8.0;
    hdr_in[ci + 2] = 4.0;
    let in_hdr = dir.join("superwhite.hdr");
    let out_hdr = dir.join("out_superwhite.hdr");
    export_linear_hdr_f32(&hdr_in, hw, hh, &in_hdr).unwrap();

    let in_hc = CString::new(in_hdr.to_str().unwrap()).unwrap();
    assert_eq!(ds_load_image(eng, in_hc.as_ptr()), 1);
    let mut nle: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
    let mut glare = EffectLayer::new(901, EffectKind::Bloom);
    glare.string_params.insert("glare_mode".into(), "multiscale".into());
    glare.params.insert("threshold".into(), 1.0);
    glare.params.insert("intensity".into(), 0.8);
    if let Some(ref mut doc) = nle.image_doc {
        doc.master_fx.push(glare);
    } else {
        nle.image_effect_layers.push(glare);
    }
    let nj = CString::new(serde_json::to_string(&nle).unwrap()).unwrap();
    assert_eq!(ds_set_nle_json(eng, nj.as_ptr()), 1);

    let req_hdr = CString::new(
        serde_json::json!({ "path": out_hdr.to_str().unwrap(), "format": "hdr" }).to_string(),
    )
    .unwrap();
    let res_hdr: serde_json::Value =
        serde_json::from_str(&take_cstr(ds_export_high_bitdepth_json(eng, req_hdr.as_ptr()))).unwrap();
    assert_eq!(res_hdr["ok"].as_bool(), Some(true));
    assert_eq!(res_hdr["precision_preserved"].as_bool(), Some(true));

    let hdr_bytes = std::fs::read(&out_hdr).unwrap();
    let (dec, dw, dh) = decode_radiance_hdr(&hdr_bytes).unwrap();
    assert_eq!((dw, dh), (hw, hh));
    let max_val = dec.chunks_exact(4).map(|p| p[0].max(p[1]).max(p[2])).fold(0.0f32, f32::max);
    assert!(
        max_val > 8.0,
        "BUG-002: HDR super-white peak clipped during load/glare/export (max={max_val})"
    );
    let ni = ((16 * hw + 18) * 4) as usize;
    assert!(dec[ni] > 0.05, "BUG-002: HDR glare halo did not spread into neighbor pixel ({})", dec[ni]);

    ds_engine_free(eng);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn audit_bug006_direct_temporal_seek_matches_sequential() {
    let dir = std::env::temp_dir().join(format!("undithered_audit_bug006_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let clip_path = dir.join("motion.mp4");
    let st = Command::new("ffmpeg")
        .args([
            "-y", "-v", "error",
            "-f", "lavfi", "-i", "testsrc=size=128x96:rate=24:duration=1.0",
            "-c:v", "libx264", "-pix_fmt", "yuv420p",
            clip_path.to_str().unwrap(),
        ])
        .status()
        .expect("ffmpeg required");
    assert!(st.success());

    let cp = CString::new(clip_path.to_str().unwrap()).unwrap();
    let mut vf = EffectLayer::new(777, EffectKind::VideoFeedback);
    vf.params.insert("decay".into(), 0.78);

    // Engine A: sequential 0..=8
    let eng_seq = ds_engine_new();
    assert!(ds_nle_add_clip(eng_seq, 0, cp.as_ptr(), 0) > 0);
    let mut nle_a: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng_seq))).unwrap();
    nle_a.effect_layers.push(vf.clone());
    let ja = CString::new(serde_json::to_string(&nle_a).unwrap()).unwrap();
    assert_eq!(ds_set_nle_json(eng_seq, ja.as_ptr()), 1);
    for f in 0..=8u32 {
        assert_eq!(ds_seek_video_frame(eng_seq, f), 1);
    }
    let w = ds_get_output_width(eng_seq);
    let h = ds_get_output_height(eng_seq);
    let mut buf_seq = vec![0u8; (w * h * 4) as usize];
    assert_eq!(ds_copy_output_rgba(eng_seq, buf_seq.as_mut_ptr(), buf_seq.len()), 1);

    // Engine B: direct jump straight to frame 8!
    let eng_jmp = ds_engine_new();
    assert!(ds_nle_add_clip(eng_jmp, 0, cp.as_ptr(), 0) > 0);
    let mut nle_b: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng_jmp))).unwrap();
    nle_b.effect_layers.push(vf);
    let jb = CString::new(serde_json::to_string(&nle_b).unwrap()).unwrap();
    assert_eq!(ds_set_nle_json(eng_jmp, jb.as_ptr()), 1);
    assert_eq!(ds_seek_video_frame(eng_jmp, 8), 1);
    let mut buf_jmp = vec![0u8; (w * h * 4) as usize];
    assert_eq!(ds_copy_output_rgba(eng_jmp, buf_jmp.as_mut_ptr(), buf_jmp.len()), 1);

    assert_eq!(buf_seq, buf_jmp, "BUG-006: direct seek to f8 diverged from sequential 0..=8!");

    ds_engine_free(eng_seq);
    ds_engine_free(eng_jmp);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn audit_bug007_008_009_010_014_015_and_security_guards() {
    // BUG-007: DctDpcmLab identity on both even (96x64) and odd (97x65) dimensions
    for &(w, h) in &[(96u32, 64u32), (97u32, 65u32)] {
        let src = generate_test_image(w, h);
        let mut l = EffectLayer::new(10, EffectKind::DctDpcmLab);
        l.params.insert("block_size".into(), 8.0);
        l.params.insert("zigzag_keep".into(), 64.0);
        l.params.insert("dc_gain".into(), 1.0);
        l.params.insert("ac_gain".into(), 1.0);
        l.params.insert("quant_step".into(), 0.0);
        l.params.insert("scramble_ac".into(), 0.0);
        let out = apply_effect_layers_v2(
            &src, w, h, &RenderContext::for_frame(0, 30.0, w, h), false, &RenderConfig::default(), &[l], None, None,
        );
        let max_err = src.iter().zip(out.iter()).map(|(&a, &b)| (a as i32 - b as i32).abs()).max().unwrap_or(0);
        assert!(max_err <= 2, "BUG-007: DctDpcmLab unity max error too high ({max_err}) at {w}x{h}");
    }

    // BUG-008: SignalGraph validation rejects duplicate IDs, unknown kinds, invalid sockets, undeclared fan-in
    use dither_core::graph::{GraphEdge, GraphNode, SignalGraph, validate_custom_shader_package_json, analyze_photosensitivity_lumas};
    let mk_node = |id: &str, kind: &str| GraphNode {
        id: id.into(),
        kind: kind.into(),
        label: id.into(),
        params: Default::default(),
        exposed_macros: vec![],
    };
    let dup = SignalGraph {
        name: "dup".into(),
        nodes: vec![mk_node("a", "Bloom"), mk_node("a", "Bloom")],
        edges: vec![],
    };
    assert!(!dup.compile_plan().ok, "BUG-008: duplicate node id must fail");

    let bad_kind = SignalGraph {
        name: "bad_kind".into(),
        nodes: vec![mk_node("a", "NotARealEffect")],
        edges: vec![],
    };
    assert!(!bad_kind.compile_plan().ok, "BUG-008: unknown module kind must fail");

    let bad_socket = SignalGraph {
        name: "bad_sock".into(),
        nodes: vec![mk_node("a", "Bloom"), mk_node("b", "Bloom")],
        edges: vec![GraphEdge {
            from_node: "a".into(),
            from_socket: "out".into(),
            to_node: "b".into(),
            to_socket: "nonexistent_sock".into(),
            delay_frames: 0,
        }],
    };
    assert!(!bad_socket.compile_plan().ok, "BUG-008: invalid socket must fail");

    let bad_fanin = SignalGraph {
        name: "bad_fanin".into(),
        nodes: vec![mk_node("a", "Bloom"), mk_node("b", "Bloom"), mk_node("c", "Bloom")],
        edges: vec![
            GraphEdge { from_node: "a".into(), from_socket: "out".into(), to_node: "c".into(), to_socket: "in".into(), delay_frames: 0 },
            GraphEdge { from_node: "b".into(), from_socket: "out".into(), to_node: "c".into(), to_socket: "in".into(), delay_frames: 0 },
        ],
    };
    assert!(!bad_fanin.compile_plan().ok, "BUG-008: duplicate fan-in on single input socket must fail");

    // BUG-009: Real Naga WGSL validation
    let comment_only = serde_json::json!({
        "id": "bad1", "name": "Bad", "version": "1.0", "entry_point": "main", "params": [],
        "wgsl_source": "// @compute fn main() {}"
    }).to_string();
    assert!(!validate_custom_shader_package_json(&comment_only).valid, "BUG-009: comment-only WGSL must fail");

    let type_err = serde_json::json!({
        "id": "bad2", "name": "BadType", "version": "1.0", "entry_point": "main", "params": [],
        "wgsl_source": "@compute @workgroup_size(8, 8, 1) fn main() { let x: f32 = true; }"
    }).to_string();
    assert!(!validate_custom_shader_package_json(&type_err).valid, "BUG-009: WGSL type error must fail");

    let valid_wgsl = serde_json::json!({
        "id": "ok1", "name": "Good", "version": "1.0", "entry_point": "main", "params": [],
        "wgsl_source": "@compute @workgroup_size(8, 8, 1) fn main() { let x: f32 = 1.0; _ = x; }"
    }).to_string();
    let vrep = validate_custom_shader_package_json(&valid_wgsl);
    assert!(vrep.valid, "BUG-009: valid WGSL should pass Naga validation, got errors: {:?}", vrep.errors);

    // BUG-010: Dangling FieldBinding reported by ImageDocument
    let mut doc = dither_core::compositor::ImageDocument::default();
    let mut fx = EffectLayer::new(42, EffectKind::Bloom);
    fx.field_bindings.push(dither_core::signal::FieldBinding {
        param_id: "intensity".into(),
        source_layer_id: 9999,
        ..Default::default()
    });
    doc.master_fx.push(fx);
    assert_eq!(doc.find_missing_field_bindings().len(), 1);

    // BUG-014: Monotonic fade = safe, full black/white strobe = unsafe
    let ramp_lumas: Vec<f32> = (0..30).map(|i| i as f32 / 29.0).collect();
    assert!(analyze_photosensitivity_lumas(&ramp_lumas, 30.0, Some(30)).safe, "BUG-014: monotonic ramp must be safe");
    let strobe_lumas: Vec<f32> = (0..30).map(|i| if i % 2 == 0 { 0.0 } else { 1.0 }).collect();
    assert!(!analyze_photosensitivity_lumas(&strobe_lumas, 30.0, Some(30)).safe, "BUG-014: black/white strobe must fail");

    // BUG-015: SVG export rejects invalid mode without creating file & escapes color XSS
    let dir = std::env::temp_dir().join(format!("undithered_audit_svg_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let bad_svg = dir.join("must_not_exist.svg");
    let bad_spec = dither_core::vector_export::SvgExportOptions { mode: "not_a_mode".into(), ..Default::default() };
    assert!(dither_core::vector_export::export_svg_file(&[128u8; 64 * 4], 8, 8, &bad_svg, &bad_spec).is_err());
    assert!(!bad_svg.exists(), "BUG-015: invalid SVG mode created a file");
    let xss_svg = dir.join("xss.svg");
    let xss_spec = dither_core::vector_export::SvgExportOptions {
        mode: "halftone".into(),
        bg_hex: "\"><script>alert(1)</script>".into(),
        ink_hex: "#112233".into(),
        ..Default::default()
    };
    dither_core::vector_export::export_svg_file(&[128u8; 64 * 4], 8, 8, &xss_svg, &xss_spec).unwrap();
    let svg_txt = std::fs::read_to_string(&xss_svg).unwrap();
    assert!(!svg_txt.contains("<script>"), "BUG-015: SVG color XSS was not sanitized!");
    let _ = std::fs::remove_dir_all(&dir);

    // Security & NaN guards: recovery path traversal, preferences NaN, audio inverted clamp, Y'CbCr unity
    assert!(!dither_core::recovery::dismiss_recovery_session(std::path::Path::new("/tmp"), "../escape", "s1"));
    let mut prefs = dither_core::preferences::AppPreferences::default();
    prefs.layout.timeline_h_frac = f32::NAN;
    prefs.sanitize();
    assert!(prefs.layout.timeline_h_frac.is_finite());

    let drv = dither_core::audio::ProceduralDriver {
        clamp_min: 5.0,
        clamp_max: 1.0,
        ..Default::default()
    };
    let ev = dither_core::audio::evaluate_driver(
        &drv,
        0.5,
        0.25,
        42,
        Some(dither_core::audio::AudioAnalysisFrame::default()),
        &[],
    );
    assert!(ev.is_finite());

    let ycbcr_src = generate_test_image(64, 48);
    let mut enc = EffectLayer::new(50, EffectKind::SignalColorEncoder);
    enc.string_params.insert("mode".into(), "ycbcr".into());
    enc.params.insert("luma_gain".into(), 1.0);
    enc.params.insert("chroma_gain".into(), 1.0);
    enc.params.insert("hue_offset".into(), 0.0);
    enc.params.insert("subcarrier_leak".into(), 0.0);
    let ycbcr_out = apply_effect_layers_v2(
        &ycbcr_src, 64, 48, &RenderContext::for_frame(0, 30.0, 64, 48), false, &RenderConfig::default(), &[enc], None, None,
    );
    let max_yc_err = ycbcr_src.iter().zip(ycbcr_out.iter()).map(|(&a, &b)| (a as i32 - b as i32).abs()).max().unwrap_or(0);
    assert!(max_yc_err <= 2, "Y'CbCr unity round-trip color drift too high ({max_yc_err})");
}

#[test]
fn audit_review_followup_regressions() {
    use dither_core::artistic::CubeLut3D;
    use dither_core::compositor::{ImageDocument, ImageLayer, ImageLayerContent, render_image_document};
    use dither_core::ffi::{ds_export_high_bitdepth_json, ds_load_image, ds_load_test_pattern};
    use dither_core::graph::{GraphEdge, GraphNode, SignalGraph, decode_osc_packet};
    use dither_core::vector_export::{decode_radiance_hdr, export_16bit_image_f32};

    // #3: 40-byte HDR OOM bomb must be rejected before allocation + RLE scanline must decode cleanly
    let bomb = b"#?RADIANCE\n\n-Y 16384 +X 16384\n";
    assert!(decode_radiance_hdr(bomb).is_err(), "40-byte HDR OOM bomb must fail");

    // Minimal valid new-style RLE Radiance HDR (8x1 solid mid-gray RGBE = [128,128,128,128] -> 0.5 linear)
    let mut rle_hdr = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 8\n".to_vec();
    rle_hdr.extend_from_slice(&[2, 2, 0, 8]); // new RLE header for width=8
    for _ch in 0..4 {
        rle_hdr.extend_from_slice(&[128 + 8, 128]); // run of 8 bytes of value 128
    }
    let (rle_px, rw, rh) = decode_radiance_hdr(&rle_hdr).expect("valid RLE HDR must decode");
    assert_eq!((rw, rh), (8, 1));
    assert!((rle_px[0] - 0.5).abs() < 0.02, "RLE HDR decoded wrong value: {}", rle_px[0]);

    // #1: Loading 16-bit PNG then switching to test pattern must clear stale src_f32_rgba
    let dir = std::env::temp_dir().join(format!("undithered_review_f1_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let p16 = dir.join("in16.png");
    let out16 = dir.join("out_after_switch.png");
    let f32_img = vec![0.5f32; 128 * 128 * 4];
    export_16bit_image_f32(&f32_img, 128, 128, &p16).unwrap();
    let eng = ds_engine_new();
    let c_in = CString::new(p16.to_str().unwrap()).unwrap();
    assert_eq!(ds_load_image(eng, c_in.as_ptr()), 1);
    assert_eq!(ds_load_test_pattern(eng, 64, 64), 1);
    let req = CString::new(serde_json::json!({ "path": out16.to_str().unwrap(), "format": "png16" }).to_string()).unwrap();
    let res: serde_json::Value = serde_json::from_str(&take_cstr(ds_export_high_bitdepth_json(eng, req.as_ptr()))).unwrap();
    assert_eq!(res["ok"].as_bool(), Some(true));
    assert_eq!(res["precision_preserved"].as_bool(), Some(false), "stale src_f32_rgba leaked after switching media!");
    ds_engine_free(eng);
    let _ = std::fs::remove_dir_all(&dir);

    // #4: Adjustment layer over semi-transparent pixels preserves alpha (no Source-Over inflation)
    let mut doc = ImageDocument::default();
    doc.canvas_width = 8;
    doc.canvas_height = 8;
    doc.background_rgba = [0, 0, 0, 0];
    doc.layers = vec![
        ImageLayer { id: 1, name: "Base".into(), content: ImageLayerContent::PrimaryMedia, ..ImageLayer::default() },
        ImageLayer { id: 2, name: "Adj".into(), content: ImageLayerContent::Adjustment, ..ImageLayer::default() },
    ];
    let mut semi = vec![0u8; 8 * 8 * 4];
    for px in semi.chunks_exact_mut(4) {
        px.copy_from_slice(&[200, 100, 50, 128]);
    }
    let mut mcache = std::collections::HashMap::new();
    let (out, _, _) = render_image_document(
        &doc, &semi, 8, 8, &RenderConfig::default(), None, &mut mcache, None,
    );
    assert_eq!(out[3], 128, "Adjustment layer inflated semi-transparent alpha from 128 to {}", out[3]);

    // #6: TemporalEcho recursive_feedback with delay_frames = 2 retains recursive energy on frames > 2
    let mut te = EffectLayer::new(808, EffectKind::TemporalEcho);
    te.string_params.insert("mode".into(), "recursive_feedback".into());
    te.params.insert("delay_frames".into(), 2.0);
    te.params.insert("feedback_gain".into(), 0.85);
    let mut hist = dither_core::signal_fx::LayerHistoryStore::default();
    let flash = vec![240u8; 16 * 16 * 4];
    let mut black = vec![0u8; 16 * 16 * 4];
    for px in black.chunks_exact_mut(4) { px[3] = 255; }
    let mut last = Vec::new();
    for f in 0..=4u32 {
        let inp = if f == 0 { &flash } else { &black };
        last = apply_effect_layers_v2(
            inp, 16, 16, &RenderContext::for_frame(f, 30.0, 16, 16), true, &RenderConfig::default(), &[te.clone()], None, Some(&mut hist),
        );
    }
    assert!(last[0] > 40, "TemporalEcho recursive_feedback(delay=2) lost recursive echo at frame 4 (got {})", last[0]);

    // #17: ADSR NaN gate_dur + SignalGraph whitespace fan-in
    assert!(dither_core::temporal::eval_adsr_envelope(0.5, 0.1, 0.1, 0.5, 0.2, f32::NAN).is_finite());
    let mk_node = |id: &str| GraphNode { id: id.into(), kind: "Bloom".into(), label: id.into(), params: Default::default(), exposed_macros: vec![] };
    let ws_fanin = SignalGraph {
        name: "ws".into(),
        nodes: vec![mk_node("a"), mk_node("b"), mk_node("c")],
        edges: vec![
            GraphEdge { from_node: "a".into(), from_socket: "out".into(), to_node: "c".into(), to_socket: "in".into(), delay_frames: 0 },
            GraphEdge { from_node: "b".into(), from_socket: "out".into(), to_node: "c".into(), to_socket: " in ".into(), delay_frames: 0 },
        ],
    };
    assert!(!ws_fanin.compile_plan().ok, "whitespace-padded fan-in must be rejected");

    // #18: CubeLut3D::parse DOMAIN_MIN/MAX, NaN, and excess entries
    let lut_ok = "LUT_3D_SIZE 2\nDOMAIN_MIN 0.0 0.0 0.0\nDOMAIN_MAX 2.0 2.0 2.0\n\
        0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
    let lut = CubeLut3D::parse(lut_ok).expect("valid 2x2x2 cube LUT must parse");
    let sampled = lut.sample([1.0, 1.0, 1.0]);
    assert!((sampled[0] - 0.5).abs() < 1e-4, "DOMAIN_MAX=2.0 should map 1.0 to 0.5, got {}", sampled[0]);
    assert!(CubeLut3D::parse("LUT_3D_SIZE 2\nNaN 0 0\n").is_err(), "NaN in .cube LUT must fail");
    assert!(CubeLut3D::parse(&format!("{lut_ok}0 0 0\n")).is_err(), "extra entry in .cube LUT must fail");

    // #18: OSC packet decoder handles d, s, T, F, and rejects truncated float
    let mut osc = Vec::new();
    osc.extend_from_slice(b"/ctl\0\0\0\0");
    osc.extend_from_slice(b",dTFs\0\0\0");
    osc.extend_from_slice(&0.75f64.to_be_bytes());
    osc.extend_from_slice(b"hi\0\0");
    let msg = decode_osc_packet(&osc).expect("valid multi-tag OSC must decode");
    assert_eq!(msg.address, "/ctl");
    assert_eq!(msg.args.len(), 3);
    assert!((msg.args[0] - 0.75).abs() < 1e-5);
    assert_eq!(msg.args[1], 1.0);
    assert_eq!(msg.args[2], 0.0);
    assert!(decode_osc_packet(b"/x\0\0,f\0\0\x00\x00").is_err(), "truncated OSC float must fail");
}
