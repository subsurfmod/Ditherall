// SPDX-License-Identifier: GPL-3.0-or-later
//! Complete Release Acceptance Test Suite for Undithered's Advanced Glitch & Signal Corruption
//! engine (`Ticket G-029`, Specification §19):
//! - All 11 original deterministic synthetic fixtures (§19.1)
//! - All 44 numerical, module & validation tests (`GLT-001` .. `GLT-044`, §19.2)
//! - All 22 timing, persistence & integration tests (`GLT-045` .. `GLT-066`, §19.3)
//! - Hardware RTX 3050 Vulkan GPU vs CPU benchmark (`GLT-080`, §19.4)
//! - Optional Codec Lab immutability & error-handling verification (`GLT-084`, §19.4)

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use dither_core::animation::{AnimatedChannel, CurveKey, KeyInterp};
use dither_core::audio::{analyze_audio_timeline, AudioAnalysisFrame};
use dither_core::config::RenderConfig;
use dither_core::exr_io::{decode_exr_rgba_f32, encode_exr_rgba_f32};
use dither_core::ffi::{
    ds_engine_free, ds_engine_new, ds_free_string, ds_glitch_command_json,
    ds_render_preset_draft_at_frame, ds_undo,
};
use dither_core::glitch::channels::{apply_channel_desync, apply_overload};
use dither_core::glitch::codec_lab::run_offline_codec_experiment;
use dither_core::glitch::disintegrate::{apply_disintegrate, apply_residual, apply_source_gate};
use dither_core::glitch::events::{
    bake_track_events, eval_discrete_envelope, evaluate_event_track, evaluate_group_events,
    BindingCombine, EnvelopeEasing, EventBinding, EventEvalContext, EventOutputField, EventTrack,
    GlitchEvent, OverlapMode, TriggerMode,
};
use dither_core::glitch::fragment::{apply_block_damage, apply_fragment};
use dither_core::glitch::glyphs::{
    apply_diagnostics, apply_fragment_reveal, apply_glyph_damage, scramble_text_clusters,
};
use dither_core::glitch::gpu::{
    glitch_gpu_status, gpu_hash32_golden_test, try_execute_module_gpu, validate_glitch_wgsl,
};
use dither_core::glitch::inject::apply_signal_inject;
use dither_core::glitch::math_damage::{
    apply_bit_damage, apply_compression, apply_spectral_damage,
};
use dither_core::glitch::motion::{apply_motion_damage, estimate_block_flow};
use dither_core::glitch::presets::{build_glitch_preset_v2_records, find_glitch_preset};
use dither_core::glitch::raster::apply_raster_damage;
use dither_core::glitch::region::{
    build_region_map, partition_axis, RegionLayoutKind, RegionLayoutParams, INVALID_REGION_ID,
};
use dither_core::glitch::settings::{
    make_glitch_effect_layer, upgrade_legacy_glitch_slice, validate_glitch_group, EdgePolicy,
    EventClock, FailureStage, GlitchGroup, GlitchMacro, GlitchMacroTarget, GlitchModuleInstance,
    GlitchModuleKind, OutputView, SampleFilter, TimingMode, MAX_GLITCH_EVENTS_PER_TRACK,
    MAX_GLITCH_EVENT_TRACKS, MAX_GLITCH_MODULES, MAX_GLITCH_REGIONS, MAX_HISTORY_DELAY_FRAMES,
};
use dither_core::glitch::static_fx::apply_static;
use dither_core::glitch::stream::{apply_pixel_sort, apply_pixel_stream};
use dither_core::glitch::temporal::{
    apply_packet_loss, check_packet_loss_loop_convergence, simulate_packet_loss_to_frame,
    step_packet_loss_ping_pong, BlockLossState, PacketLossGrid,
};
use dither_core::glitch::transitions::{apply_glitch_transition_f32, resolve_handle_frame};
use dither_core::glitch::{
    execute_glitch_group_f32, execute_glitch_group_u8, hash32, luma709, module_namespace_seed,
    sample_rgba_f32, GlitchExecContext, GlitchFrame,
};
use dither_core::graph::{
    analyze_photosensitivity_lumas, validate_custom_shader_package_json, GraphEdge, GraphNode,
    SignalGraph,
};
use dither_core::live_io::AutomationRecorder;
use dither_core::nle::{
    apply_effect_layers_v2, ClipKind, EffectKind, EffectLayer, NleProject, VideoClip,
};
use dither_core::nle_edit::{
    clone_effect_fresh_id, set_clip_reverse, set_clip_speed, split_video_clip,
};
use dither_core::project_io::{
    load_project_staged, parse_project_str_staged, save_dith_atomic, DithProjectFile,
};
use dither_core::render_core::RenderContext;
use dither_core::signal::{
    apply_effect_layer_f32, AlphaPolicy, FieldAddress, FieldBinding, FieldChannel, FieldCombine,
    ImageSurface, SurfacePrecision, TransferFunctionKind,
};
use dither_core::signal_fx::{LayerHistoryStore, LayerTemporalState};
use dither_core::timecode::Rate;
use dither_core::transitions::{apply_transition, ClipTransition, TransitionKind};

fn make_event_track(id: &str) -> EventTrack {
    EventTrack {
        id: id.into(),
        name: id.into(),
        ..Default::default()
    }
}

// ============================================================================
// §19.1 All 11 Original Deterministic Synthetic Fixtures
// ============================================================================

/// Fixture 1a: `black_opaque` (64x48 and odd sizes, `[0, 0, 0, 1]`).
fn fixture_black_opaque(w: u32, h: u32) -> GlitchFrame {
    GlitchFrame::with_rgba(w, h, vec![[0.0, 0.0, 0.0, 1.0]; (w * h) as usize])
}

/// Fixture 1b: `black_transparent` (64x48 and odd sizes, `[0, 0, 0, 0]`).
fn fixture_black_transparent(w: u32, h: u32) -> GlitchFrame {
    GlitchFrame::with_rgba(w, h, vec![[0.0, 0.0, 0.0, 0.0]; (w * h) as usize])
}

/// Fixture 2: `coordinate_ramp` — exact pixel `(x, y)` encoded in `(R, G)` and linear index in `B`.
fn fixture_coordinate_ramp(w: u32, h: u32) -> GlitchFrame {
    let mut rgba = Vec::with_capacity((w * h) as usize);
    let total = (w * h).max(1) as f32;
    for y in 0..h {
        for x in 0..w {
            rgba.push([x as f32, y as f32, (y * w + x) as f32 / total, 1.0]);
        }
    }
    GlitchFrame::with_rgba(w, h, rgba)
}

/// Normalized `[0, 1]` coordinate ramp for tests expecting unit-range linear RGB.
fn fixture_coordinate_ramp_unit(w: u32, h: u32) -> GlitchFrame {
    let mut rgba = Vec::with_capacity((w * h) as usize);
    let mx = (w.saturating_sub(1)).max(1) as f32;
    let my = (h.saturating_sub(1)).max(1) as f32;
    let total = (w * h).max(1) as f32;
    for y in 0..h {
        for x in 0..w {
            rgba.push([
                x as f32 / mx,
                y as f32 / my,
                (y * w + x) as f32 / total,
                1.0,
            ]);
        }
    }
    GlitchFrame::with_rgba(w, h, rgba)
}

/// Fixture 3: `row_column_labels` — distinct code per row (R), per column (G), parity checksum (B).
fn fixture_row_column_labels(w: u32, h: u32) -> GlitchFrame {
    let mut rgba = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let parity = if (y & 1) == 0 { 0.25 } else { 0.75 };
            rgba.push([y as f32, x as f32, parity, 1.0]);
        }
    }
    GlitchFrame::with_rgba(w, h, rgba)
}

/// Fixture 4: `hdr_patch` — linear float patches `[0.0, 0.02, 0.18, 1.0, 4.0, 12.0]` with
/// separate emission and varying alpha (opaque top, 0.5 mid, transparent bottom strip).
/// Never quantized to 8-bit!
fn fixture_hdr_patch(w: u32, h: u32) -> GlitchFrame {
    const LEVELS: [f32; 6] = [0.0, 0.02, 0.18, 1.0, 4.0, 12.0];
    let mut rgba = Vec::with_capacity((w * h) as usize);
    let mut emission = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let alpha = if y < (h * 2) / 3 {
            1.0
        } else if y < (h * 5) / 6 {
            0.5
        } else {
            0.0
        };
        for x in 0..w {
            let band = (((x as usize) * LEVELS.len()) / (w as usize).max(1)).min(LEVELS.len() - 1);
            let lv = LEVELS[band];
            let premul_v = lv * alpha;
            rgba.push([premul_v, premul_v * 0.85, premul_v * 0.65, alpha]);
            if lv > 1.0 && alpha > 0.0 {
                emission.push([0.0, (lv - 1.0) * 0.25 * alpha, (lv - 1.0) * 0.4 * alpha]);
            } else {
                emission.push([0.0, 0.0, 0.0]);
            }
        }
    }
    let mut frame = GlitchFrame::with_rgba(w, h, rgba);
    frame.emission = emission;
    frame
}

/// Fixture 5: `alpha_logo` — antialiased geometric diamond logo with a zero-alpha hidden
/// bright-magenta RGB sentinel (`[255, 0, 255, 0]` in straight u8 AND `[10.0, 0.0, 10.0, 0.0]`
/// in dirty raw linear float) to verify zero RGB contamination across alpha edges (`GLT-027`).
fn fixture_alpha_logo_u8(w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (w * h * 4) as usize];
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let rad = (w.min(h) as f32) * 0.32;
    for y in 0..h {
        for x in 0..w {
            let dx = (x as f32 + 0.5 - cx).abs();
            let dy = (y as f32 + 0.5 - cy).abs();
            let d = dx + dy; // diamond SDF
            let cov = ((rad - d) * 0.75 + 0.5).clamp(0.0, 1.0);
            let o = ((y * w + x) * 4) as usize;
            if cov <= 0.001 {
                // Hidden bright-magenta sentinel inside alpha == 0 pixels!
                out[o] = 255;
                out[o + 1] = 0;
                out[o + 2] = 255;
                out[o + 3] = 0;
            } else {
                // Clean teal-gold geometric emblem (zero magenta!)
                out[o] = 40;
                out[o + 1] = 210;
                out[o + 2] = 190;
                out[o + 3] = (cov * 255.0).round().clamp(1.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Dirty linear f32 version of `alpha_logo` where zero-alpha pixels intentionally carry
/// un-zeroed magenta sentinel `[10.0, 0.0, 10.0, 0.0]` to test module sanitization directly.
fn fixture_alpha_logo_dirty_f32(w: u32, h: u32) -> GlitchFrame {
    let mut rgba = Vec::with_capacity((w * h) as usize);
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let rad = (w.min(h) as f32) * 0.32;
    for y in 0..h {
        for x in 0..w {
            let dx = (x as f32 + 0.5 - cx).abs();
            let dy = (y as f32 + 0.5 - cy).abs();
            let d = dx + dy;
            let cov = ((rad - d) * 0.75 + 0.5).clamp(0.0, 1.0);
            if cov <= 0.001 {
                rgba.push([10.0, 0.0, 10.0, 0.0]);
            } else {
                rgba.push([0.05 * cov, 0.65 * cov, 0.55 * cov, cov]);
            }
        }
    }
    GlitchFrame::with_rgba(w, h, rgba)
}

/// Fixture 6: `text_clusters` — Latin combining acute/diaeresis, Hebrew RTL, Arabic RTL, Emoji ZWJ.
fn fixture_text_clusters() -> [&'static str; 5] {
    [
        "Cafe\u{0301} na\u{0308}ive",
        "שָׁלוֹם",
        "مَرْحَبًا",
        "SYS👨\u{200D}💻OK",
        "e\u{0301} שָׁלוֹם مَرْحَبًا 👩\u{200D}🔬",
    ]
}

/// Fixture 7: `odd_blocks` — dimensions not divisible by 8/16/workgroup sizes plus 1x1 extremes.
fn fixture_odd_blocks() -> [(u32, u32); 4] {
    [(97, 65), (1, 1), (1, 17), (17, 1)]
}

/// Fixture 8: `motion_translate` — high-contrast textured square translating exact `+8 px/frame`
/// across X with an occluding vertical column bar and flat dark background.
fn fixture_motion_translate(w: u32, h: u32, frame_idx: i64) -> GlitchFrame {
    let mut rgba = vec![[0.04, 0.05, 0.07, 1.0]; (w * h) as usize];
    let sq_sz = 32i32;
    let sq_x0 = 8 + (frame_idx as i32) * 8;
    let sq_y0 = ((h as i32) - sq_sz) / 2;

    // Occluding stationary bar on the right half so disoccluded/occluded edges exist
    let occ_x0 = (w as i32 * 3) / 4;
    let occ_x1 = occ_x0 + 12;

    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let idx = (y as u32 * w + x as u32) as usize;
            if x >= sq_x0 && x < sq_x0 + sq_sz && y >= sq_y0 && y < sq_y0 + sq_sz {
                let lx = (x - sq_x0) as u32;
                let ly = (y - sq_y0) as u32;
                // Distinct non-periodic high-contrast local texture (unambiguous SAD minimum!)
                let chk = if ((lx / 4) ^ (ly / 4)) & 1 == 0 {
                    0.85
                } else {
                    0.18
                };
                let gx = lx as f32 / sq_sz as f32;
                let gy = ly as f32 / sq_sz as f32;
                rgba[idx] = [
                    (chk * 0.7 + gx * 0.3).clamp(0.0, 1.0),
                    (0.15 + gy * 0.75 * chk).clamp(0.0, 1.0),
                    (0.90 - gx * 0.55) * (0.4 + 0.6 * chk),
                    1.0,
                ];
            }
            if x >= occ_x0 && x < occ_x1 {
                // Flat stationary occluder bar (low texture variance)
                rgba[idx] = [0.22, 0.22, 0.24, 1.0];
            }
        }
    }
    GlitchFrame::with_rgba(w, h, rgba)
}

/// Fixture 9: `time_index` — unique lossless RGB per frame across `num_frames >= 30`
/// PLUS a sample-aligned synthetic 48 kHz stereo PCM audio click track analyzed offline.
fn fixture_time_index(
    w: u32,
    h: u32,
    num_frames: usize,
    click_frames: &[usize],
) -> (HashMap<i64, Vec<[f32; 4]>>, Vec<AudioAnalysisFrame>) {
    let n = (w * h) as usize;
    let mut frames = HashMap::with_capacity(num_frames);
    for f in 0..num_frames {
        let r = (f as f32 + 1.0) / (num_frames as f32 + 2.0);
        let g = (((f * 7 + 3) % 251) as f32 + 1.0) / 255.0;
        let b = (((f * 13 + 11) % 251) as f32 + 1.0) / 255.0;
        frames.insert(f as i64, vec![[r, g, b, 1.0]; n]);
    }

    // Synthesize 48 kHz stereo PCM at 30 fps with loud broadband burst clicks at `click_frames`
    let sr = 48_000i64;
    let samples_per_frame = 1600usize; // 48000 / 30
    let total_samples = num_frames * samples_per_frame + 1024;
    let mut stereo = vec![0.0f32; total_samples * 2];
    for &cf in click_frames {
        if cf < num_frames {
            let start = cf * samples_per_frame;
            for k in 0..512usize {
                let s = start + k;
                if s < total_samples {
                    // Sharp high-amplitude 1 kHz click burst
                    let env = 1.0 - (k as f32 / 512.0);
                    let v = (std::f32::consts::TAU * 1000.0 * k as f32 / sr as f32).sin() * env * 0.95;
                    stereo[s * 2] = v;
                    stereo[s * 2 + 1] = v;
                }
            }
        }
    }
    let audio = analyze_audio_timeline(&stereo, sr, Rate::new(30, 1), num_frames as u32);
    (frames, audio)
}

/// Fixture 10: `two_sources` — distinct colors/geometry/alpha, different dimensions & rates, plus handles.
struct TwoSourcesFixture {
    a_same: GlitchFrame,
    b_same: GlitchFrame,
    b_diff_size: GlitchFrame,
    a_handles: (i64, i64),
    b_handles: (i64, i64),
}

fn fixture_two_sources() -> TwoSourcesFixture {
    let (wa, ha) = (64u32, 48u32);
    let mut ra = Vec::with_capacity((wa * ha) as usize);
    let mut rb_same = Vec::with_capacity((wa * ha) as usize);
    for y in 0..ha {
        for x in 0..wa {
            let stripe = if (x / 8) % 2 == 0 { 0.85 } else { 0.35 };
            let alpha_a = if x < 4 { 0.5 } else { 1.0 };
            ra.push([stripe * alpha_a, 0.22 * alpha_a, 0.08 * alpha_a, alpha_a]);

            let chk = if ((x / 6) + (y / 6)) % 2 == 0 { 0.88 } else { 0.20 };
            let alpha_b = if y < 4 { 0.6 } else { 1.0 };
            rb_same.push([0.08 * alpha_b, 0.45 * chk * alpha_b, chk * alpha_b, alpha_b]);
        }
    }
    let (wb, hb) = (80u32, 50u32);
    let mut rb_diff = Vec::with_capacity((wb * hb) as usize);
    for y in 0..hb {
        for x in 0..wb {
            let chk = if ((x / 5) + (y / 5)) % 2 == 0 { 0.90 } else { 0.15 };
            rb_diff.push([0.06, 0.52 * chk, 0.95 * chk, 1.0]);
        }
    }
    TwoSourcesFixture {
        a_same: GlitchFrame::with_rgba(wa, ha, ra),
        b_same: GlitchFrame::with_rgba(wa, ha, rb_same),
        b_diff_size: GlitchFrame::with_rgba(wb, hb, rb_diff),
        a_handles: (0, 59),
        b_handles: (10, 49),
    }
}

/// Fixture 11: `reference_style` — dark atmospheric generated scene + original red procedural HUD
/// + anonymous original geometric logo (zero copyrighted assets).
fn fixture_reference_style(w: u32, h: u32) -> GlitchFrame {
    let mut rgba = Vec::with_capacity((w * h) as usize);
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let logo_r = (w.min(h) as f32) * 0.18;
    for y in 0..h {
        let ny = y as f32 / h.max(1) as f32;
        for x in 0..w {
            let nx = x as f32 / w.max(1) as f32;
            // Dark atmospheric backdrop
            let vig = 1.0 - ((nx - 0.5).hypot(ny - 0.5) * 0.9).clamp(0.0, 0.75);
            let mut r = 0.03 * vig;
            let mut g = 0.04 * vig;
            let mut b = 0.07 * vig;
            // Anonymous geometric hexagon emblem in center
            let dx = (x as f32 - cx).abs();
            let dy = (y as f32 - cy).abs();
            let hex_d = (dx * 0.866_025 + dy * 0.5).max(dy);
            if (hex_d - logo_r).abs() < 2.5 || (hex_d < logo_r * 0.45 && dy < logo_r * 0.3) {
                r = 0.78;
                g = 0.84;
                b = 0.92;
            }
            rgba.push([r, g, b, 1.0]);
        }
    }
    let mut frame = GlitchFrame::with_rgba(w, h, rgba);
    // Original red procedural HUD via Diagnostics
    let mut hud = GlitchModuleInstance::new("ref_hud", GlitchModuleKind::Diagnostics);
    hud.string_params.insert("component".into(), "hud_bundle".into());
    hud.palette_srgb = vec!["#FF2E44".into(), "#FF6878".into()];
    hud.params.insert("emission_gain".into(), 0.4);
    apply_diagnostics(&mut frame, &hud, 1337, 0, 0, h.max(64));
    frame
}

fn unique_temp_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "undithered_glt_{}_{}_{}_{}",
        tag,
        std::process::id(),
        n,
        nanos
    ));
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

unsafe fn take_ffi_json(ptr: *mut std::os::raw::c_char) -> serde_json::Value {
    assert!(!ptr.is_null(), "FFI returned null string pointer");
    let s = CStr::from_ptr(ptr).to_string_lossy().into_owned();
    ds_free_string(ptr);
    serde_json::from_str(&s).unwrap_or_else(|e| panic!("Invalid JSON from FFI ({e}): {s}"))
}

// ============================================================================
// §19.2 Numerical, Module & Validation Tests (GLT-001 .. GLT-044)
// ============================================================================

#[test]
fn glt_001_group_master_zero_exact_identity_and_no_history_side_effects() {
    let hdr = fixture_hdr_patch(65, 49);
    let mut group = GlitchGroup {
        master_mix: 0.0,
        timing_mode: TimingMode::Manual,
        shared_glare_enabled: true,
        modules: vec![
            GlitchModuleInstance::new("m_frag", GlitchModuleKind::Fragment),
            GlitchModuleInstance::new("m_inj", GlitchModuleKind::SignalInject),
            GlitchModuleInstance::new("m_pkt", GlitchModuleKind::PacketLoss),
            GlitchModuleInstance::new("m_cd", GlitchModuleKind::ChannelDesync),
        ],
        ..GlitchGroup::default()
    };

    let mut ts = LayerTemporalState::default();
    let mut ctx = GlitchExecContext {
        source_frame: 5,
        prefer_gpu: true,
        temporal_state: Some(&mut ts),
        ..GlitchExecContext::default()
    };

    let (out, diag) = execute_glitch_group_f32(&hdr, &group, &mut ctx);
    assert!(diag.bypassed, "master_mix=0 must set diag.bypassed=true");
    assert_eq!(out.rgba, hdr.rgba, "master_mix=0 must return bit-identical float RGBA & alpha");
    assert_eq!(out.emission, hdr.emission, "master_mix=0 must preserve exact emission");
    assert!(ts.last_frame_idx.is_none(), "master_mix=0 must not mutate temporal_state.last_frame_idx");
    assert!(ts.ring.is_empty(), "master_mix=0 must not push into temporal_state.ring");

    // Also verify u8 entry point returns bit-identical bytes
    let src_u8 = fixture_alpha_logo_u8(64, 48);
    group.master_mix = 0.0;
    let (out_u8, diag_u8) = execute_glitch_group_u8(&src_u8, 64, 48, &group, &mut GlitchExecContext::default());
    assert!(diag_u8.bypassed);
    assert_eq!(out_u8, src_u8);
}

#[test]
fn glt_002_module_bypass_exact_passthrough_and_next_stage_input() {
    let src = fixture_reference_style(64, 48);

    let mut m_frag = GlitchModuleInstance::new("m_frag", GlitchModuleKind::Fragment);
    m_frag.params.insert("dx".into(), 12.0);
    m_frag.params.insert("coverage".into(), 0.5);

    let mut m_inj_off = GlitchModuleInstance::new("m_inj", GlitchModuleKind::SignalInject);
    m_inj_off.enabled = false;
    m_inj_off.params.insert("emission_gain".into(), 5.0);

    let mut m_cd = GlitchModuleInstance::new("m_cd", GlitchModuleKind::ChannelDesync);
    m_cd.params.insert("r_dx".into(), -3.0);
    m_cd.params.insert("b_dx".into(), 3.0);

    let g_with_bypass = GlitchGroup {
        timing_mode: TimingMode::Manual,
        modules: vec![m_frag.clone(), m_inj_off, m_cd.clone()],
        ..GlitchGroup::default()
    };
    let g_without = GlitchGroup {
        timing_mode: TimingMode::Manual,
        modules: vec![m_frag, m_cd],
        ..GlitchGroup::default()
    };

    let mut ctx_a = GlitchExecContext { prefer_gpu: false, ..GlitchExecContext::default() };
    let mut ctx_b = GlitchExecContext { prefer_gpu: false, ..GlitchExecContext::default() };
    let (out_a, diag_a) = execute_glitch_group_f32(&src, &g_with_bypass, &mut ctx_a);
    let (out_b, _) = execute_glitch_group_f32(&src, &g_without, &mut ctx_b);

    assert_eq!(out_a.rgba, out_b.rgba, "Bypassed module must pass exact resource to next stage");
    assert_eq!(out_a.emission, out_b.emission);
    let inj_rec = diag_a.modules.iter().find(|r| r.module_id == "m_inj").unwrap();
    assert_eq!(inj_rec.backend, "bypass");

    // All modules disabled => exact identity
    let mut g_all_off = g_without;
    for m in &mut g_all_off.modules {
        m.enabled = false;
    }
    let (out_off, diag_off) = execute_glitch_group_f32(&src, &g_all_off, &mut GlitchExecContext::default());
    assert!(diag_off.bypassed);
    assert_eq!(out_off.rgba, src.rgba);
}

#[test]
fn glt_003_no_active_event_neutral_and_source_gate_visible() {
    let src = fixture_reference_style(64, 48);

    let mut m_inj = GlitchModuleInstance::new("m_inj", GlitchModuleKind::SignalInject);
    m_inj.event_binding = Some("tr_burst".into());

    let mut m_gate = GlitchModuleInstance::new("m_gate", GlitchModuleKind::SourceGate);
    m_gate.params.insert("visibility".into(), 1.0);

    let track = EventTrack {
        id: "tr_burst".into(),
        mode: TriggerMode::Authored,
        events: vec![GlitchEvent {
            id: "ev1".into(),
            start_frame: 20,
            duration: 4,
            attack: 0,
            release: 0,
            peak: 1.0,
            ..GlitchEvent::default()
        }],
        bindings: vec![EventBinding {
            module_id: "m_gate".into(),
            property: "visibility".into(),
            source: EventOutputField::Energy,
            combine: BindingCombine::Replace,
            out_min: 1.0,
            out_max: 0.0,
            weight: 1.0,
            inactive_value: 1.0,
        }],
        ..EventTrack::default()
    };

    let group = GlitchGroup {
        timing_mode: TimingMode::Events,
        modules: vec![m_inj, m_gate],
        event_tracks: vec![track],
        ..GlitchGroup::default()
    };

    // Frame 5 is strictly outside event [20, 24) => exact identity, SourceGate stays visible!
    let mut ctx_idle = GlitchExecContext {
        source_frame: 5,
        prefer_gpu: false,
        ..GlitchExecContext::default()
    };
    let (out_idle, diag_idle) = execute_glitch_group_f32(&src, &group, &mut ctx_idle);
    assert_eq!(diag_idle.active_events, 0);
    assert!(diag_idle.bypassed, "Idle event-bound group must bypass cleanly");
    assert_eq!(out_idle.rgba, src.rgba, "Inactive SourceGate must keep source visible");
    assert_eq!(out_idle.emission, src.emission);

    // Frame 21 is inside event [20, 24) => active blackout + signal injection!
    let mut ctx_act = GlitchExecContext {
        source_frame: 21,
        prefer_gpu: false,
        ..GlitchExecContext::default()
    };
    let (out_act, diag_act) = execute_glitch_group_f32(&src, &group, &mut ctx_act);
    assert_eq!(diag_act.active_events, 1);
    assert!(!diag_act.bypassed);
    assert_ne!(out_act.rgba, src.rgba);
}

#[test]
fn glt_004_same_seed_frame_repeat_and_module_reorder_stability() {
    let src = fixture_coordinate_ramp_unit(64, 48);
    let m1 = GlitchModuleInstance::new("stable_frag_id", GlitchModuleKind::Fragment);
    let m2 = GlitchModuleInstance::new("stable_inj_id", GlitchModuleKind::SignalInject);

    // Verify namespace seed depends strictly on module.id (NEVER list index)
    let seed_m1_a = module_namespace_seed(4287, &m1);
    let seed_m2_a = module_namespace_seed(4287, &m2);

    let track = EventTrack {
        id: "tr_rand".into(),
        mode: TriggerMode::Random,
        probability: 0.5,
        interval_frames: 8,
        min_duration: 2,
        max_duration: 5,
        ..EventTrack::default()
    };

    let g1 = GlitchGroup {
        seed: 4287,
        modules: vec![m1.clone(), m2.clone()],
        event_tracks: vec![track.clone()],
        ..GlitchGroup::default()
    };
    let g2 = GlitchGroup {
        seed: 4287,
        modules: vec![m2.clone(), m1.clone()], // Reordered!
        event_tracks: vec![track],
        ..GlitchGroup::default()
    };

    let ect = EventEvalContext { frame: 17, fps: 30.0, ..EventEvalContext::default() };
    let ev_a = evaluate_group_events(&g1, &ect);
    let ev_b = evaluate_group_events(&g2, &ect);
    assert_eq!(ev_a.tracks["tr_rand"].active_event_id, ev_b.tracks["tr_rand"].active_event_id);
    assert_eq!(ev_a.tracks["tr_rand"].active_event_seed, ev_b.tracks["tr_rand"].active_event_seed);
    assert_eq!(ev_a.tracks["tr_rand"].energy, ev_b.tracks["tr_rand"].energy);

    // Repeat identical execution produces bit-exact output & region_ids
    let (r1, _) = execute_glitch_group_f32(&src, &g1, &mut GlitchExecContext { source_frame: 17, prefer_gpu: false, ..Default::default() });
    let (r2, _) = execute_glitch_group_f32(&src, &g1, &mut GlitchExecContext { source_frame: 17, prefer_gpu: false, ..Default::default() });
    assert_eq!(r1.rgba, r2.rgba);
    assert_eq!(r1.region_ids, r2.region_ids);

    // Reordering modules preserves module namespace seeds and per-module region IDs!
    assert_eq!(module_namespace_seed(4287, &g2.modules[1]), seed_m1_a);
    assert_eq!(module_namespace_seed(4287, &g2.modules[0]), seed_m2_a);

    let rmap_a = build_region_map(64, 48, &RegionLayoutParams { seed: seed_m1_a, ..Default::default() }, None, None);
    let rmap_b = build_region_map(64, 48, &RegionLayoutParams { seed: module_namespace_seed(4287, &g2.modules[1]), ..Default::default() }, None, None);
    assert_eq!(rmap_a.ids, rmap_b.ids);
}

#[test]
fn glt_005_independent_seed_isolation() {
    let m_a1 = GlitchModuleInstance::new("mod_alpha", GlitchModuleKind::Fragment);
    let mut m_a2 = m_a1.clone();
    m_a2.seed_offset = 999;

    let m_b = GlitchModuleInstance::new("mod_beta", GlitchModuleKind::Fragment);

    let seed_a1 = module_namespace_seed(1234, &m_a1);
    let seed_a2 = module_namespace_seed(1234, &m_a2);
    let seed_b1 = module_namespace_seed(1234, &m_b);
    assert_ne!(seed_a1, seed_a2);
    assert_ne!(seed_a1, seed_b1);

    let r_a1 = build_region_map(64, 48, &RegionLayoutParams { seed: seed_a1, coverage: 0.35, ..Default::default() }, None, None);
    let r_a2 = build_region_map(64, 48, &RegionLayoutParams { seed: seed_a2, coverage: 0.35, ..Default::default() }, None, None);
    let sel_a1: Vec<bool> = r_a1.regions.iter().map(|r| r.selected).collect();
    let sel_a2: Vec<bool> = r_a2.regions.iter().map(|r| r.selected).collect();
    assert_ne!(sel_a1, sel_a2, "Changing mod_alpha seed_offset must alter its selected regions");

    // Unrelated module mod_beta remains bit-for-bit identical
    let src = fixture_coordinate_ramp_unit(64, 48);
    let mut fb1 = src.clone();
    let mut fb2 = src.clone();
    apply_fragment(&mut fb1, &m_b, seed_b1, 0, 1080, None);
    apply_fragment(&mut fb2, &m_b, module_namespace_seed(1234, &m_b), 0, 1080, None);
    assert_eq!(fb1.rgba, fb2.rgba);
    assert_eq!(fb1.region_ids, fb2.region_ids);
}

#[test]
fn glt_006_cpu_gpu_hash32_bit_exact_on_rtx3050_vulkan() {
    let st = glitch_gpu_status();
    println!(
        "[GLT-006] GPU status: available={}, adapter='{}', backend='{}', f32_storage={}",
        st.available, st.adapter_name, st.backend, st.supports_f32_storage
    );
    assert!(
        st.available,
        "GLT-006 requires real hardware Vulkan GPU (RTX 3050); GPU unavailable: {:?}",
        st
    );

    let mut inputs: Vec<u32> = vec![
        0, 1, 2, 3, 7, 42, 255, 256, 65535, 0x7FFF_FFFF, 0x8000_0000, u32::MAX - 1, u32::MAX,
        0xDEAD_BEEF, 0x7FEB_352D, 0x846C_A68B, 0x9E37_79B9, 0xCAFE_BABE,
    ];
    for i in 0..2048u32 {
        inputs.push(i.wrapping_mul(2_654_435_761) ^ (i.rotate_left(11)));
    }

    let gpu_out = gpu_hash32_golden_test(&inputs).expect("RTX 3050 GPU hash32 golden test failed");
    assert_eq!(gpu_out.len(), inputs.len());
    for (idx, (&inp, &got)) in inputs.iter().zip(gpu_out.iter()).enumerate() {
        let cpu = hash32(inp);
        assert_eq!(
            got, cpu,
            "CPU/GPU hash32 bit mismatch at idx={idx} input={inp:#010x}: gpu={got:#010x} cpu={cpu:#010x}"
        );
    }
    println!("[GLT-006] Verified {} CPU vs GPU hash32 golden outputs bit-exact on {}", inputs.len(), st.adapter_name);
}

#[test]
fn glt_007_odd_and_tiny_dimensions_all_modules_no_oob_or_nan() {
    let all_kinds = [
        GlitchModuleKind::Fragment,
        GlitchModuleKind::BlockDamage,
        GlitchModuleKind::SignalInject,
        GlitchModuleKind::ChannelDesync,
        GlitchModuleKind::PixelStream,
        GlitchModuleKind::Static,
        GlitchModuleKind::Overload,
        GlitchModuleKind::SourceGate,
        GlitchModuleKind::Disintegrate,
        GlitchModuleKind::Residual,
        GlitchModuleKind::PixelSort,
        GlitchModuleKind::TimeFragments,
        GlitchModuleKind::PacketLoss,
        GlitchModuleKind::MotionDamage,
        GlitchModuleKind::Compression,
        GlitchModuleKind::BitDamage,
        GlitchModuleKind::SpectralDamage,
        GlitchModuleKind::RasterDamage,
        GlitchModuleKind::DisplayFailure,
        GlitchModuleKind::GlyphDamage,
        GlitchModuleKind::Diagnostics,
        GlitchModuleKind::FragmentReveal,
        GlitchModuleKind::Transition,
    ];

    for (w, h) in fixture_odd_blocks() {
        let src = fixture_coordinate_ramp_unit(w, h);
        let sec = fixture_black_opaque(w, h);
        let mut hist = HashMap::new();
        hist.insert(0i64, src.rgba.clone());
        hist.insert(1i64, src.rgba.clone());

        for kind in all_kinds {
            let mut m = GlitchModuleInstance::new(format!("odd_{}", kind.id()), kind);
            if kind == GlitchModuleKind::SourceGate {
                m.params.insert("visibility".into(), 0.5);
            } else if kind == GlitchModuleKind::Disintegrate {
                m.params.insert("progress".into(), 0.5);
            } else if kind == GlitchModuleKind::Residual {
                m.string_params.insert("quiet_mode".into(), "false".into());
            }
            let group = GlitchGroup {
                timing_mode: TimingMode::Manual,
                modules: vec![m],
                ..GlitchGroup::default()
            };
            let mut ts = LayerTemporalState::default();
            let mut ctx = GlitchExecContext {
                source_frame: 2,
                prefer_gpu: w >= 16 && h >= 16,
                secondary_b: Some(&sec),
                transition_progress: Some(0.5),
                temporal_state: Some(&mut ts),
                history_frames: Some(&hist),
                source_text: Some("ODD"),
                ..GlitchExecContext::default()
            };
            let (out, _diag) = execute_glitch_group_f32(&src, &group, &mut ctx);
            assert_eq!(out.rgba.len(), (w * h) as usize, "length mismatch for {:?} at {}x{}", kind, w, h);
            for (pi, px) in out.rgba.iter().enumerate() {
                assert!(
                    px.iter().all(|v| v.is_finite()),
                    "non-finite rgba pixel {pi} for {:?} at {}x{}: {:?}",
                    kind, w, h, px
                );
            }
            for (pi, em) in out.emission.iter().enumerate() {
                assert!(
                    em.iter().all(|v| v.is_finite()),
                    "non-finite emission pixel {pi} for {:?} at {}x{}: {:?}",
                    kind, w, h, em
                );
            }
        }
    }
}

#[test]
fn glt_008_invalid_enum_size_nan_rejection_and_safe_clamping() {
    // 1. NaN / Inf master_mix rejected
    let mut g_nan = GlitchGroup::default();
    g_nan.master_mix = f32::NAN;
    let r = validate_glitch_group(&g_nan);
    assert!(!r.ok && r.errors.iter().any(|e| e.contains("master_mix")));

    // 2. Zero reference_extent rejected
    let mut g_zero = GlitchGroup::default();
    g_zero.reference_extent = [0, 1080];
    assert!(!validate_glitch_group(&g_zero).ok);

    // 3. NaN module param rejected and execute_glitch_group_f32 refuses to corrupt pixels
    let mut g_mp = GlitchGroup::default();
    g_mp.modules[0].params.insert("dx".into(), f32::NAN);
    assert!(!validate_glitch_group(&g_mp).ok);
    let src = fixture_coordinate_ramp_unit(16, 16);
    let (out, diag) = execute_glitch_group_f32(&src, &g_mp, &mut GlitchExecContext::default());
    assert!(diag.bypassed, "Invalid NaN group must bypass safely, never produce false success");
    assert_eq!(out.rgba, src.rgba);
    assert!(!diag.warnings.is_empty());

    // 4. Inverted min_thickness > max_thickness rejected
    let mut g_thk = GlitchGroup::default();
    g_thk.modules[0].params.insert("min_thickness".into(), 40.0);
    g_thk.modules[0].params.insert("max_thickness".into(), 10.0);
    assert!(!validate_glitch_group(&g_thk).ok);

    // 5. Out-of-range block_w = 0 and block_w = 9999 rejected
    let mut g_blk = GlitchGroup::default();
    g_blk.modules[0].params.insert("block_w".into(), 0.0);
    assert!(!validate_glitch_group(&g_blk).ok);
    g_blk.modules[0].params.insert("block_w".into(), 9999.0);
    assert!(!validate_glitch_group(&g_blk).ok);

    // 6. Negative ttl_min and zero event duration rejected
    let mut m_pkt = GlitchModuleInstance::new("p1", GlitchModuleKind::PacketLoss);
    m_pkt.params.insert("ttl_min".into(), -5.0);
    let mut g_pkt = GlitchGroup { modules: vec![m_pkt], ..GlitchGroup::default() };
    assert!(!validate_glitch_group(&g_pkt).ok);
    g_pkt.modules[0].params.insert("ttl_min".into(), 2.0);
    g_pkt.event_tracks.push(EventTrack {
        id: "t0".into(),
        events: vec![GlitchEvent { id: "e0".into(), duration: 0, ..Default::default() }],
        ..Default::default()
    });
    assert!(!validate_glitch_group(&g_pkt).ok);

    // 7. Unknown string enum values clamp/fallback safely without panic or NaN
    let mut f = fixture_coordinate_ramp_unit(32, 24);
    let mut m_bad_enum = GlitchModuleInstance::new("be", GlitchModuleKind::Fragment);
    m_bad_enum.string_params.insert("layout".into(), "nonsense_layout_xyz".into());
    m_bad_enum.string_params.insert("edge_mode".into(), "unknown_edge_xyz".into());
    apply_fragment(&mut f, &m_bad_enum, 7, 0, 1080, None);
    assert!(f.rgba.iter().all(|p| p.iter().all(|v| v.is_finite())));
}

#[test]
fn glt_009_band_partition_exact_coverage_positive_lengths_and_stable_boundaries() {
    for &(extent, count, lo, hi) in &[
        (1080u32, 20u32, 8u32, 120u32),
        (97, 13, 3, 22),
        (65, 1, 1, 100),
        (17, 30, 1, 5), // requested > extent -> clamped to extent
        (1, 5, 1, 10),
    ] {
        let spans = partition_axis(extent, count, lo, hi, 4287);
        assert!(!spans.is_empty());
        let mut cursor = 0u32;
        for &(pos, len) in &spans {
            assert_eq!(pos, cursor, "Non-contiguous band boundary at extent={extent}");
            assert!(len >= 1, "Band length must be strictly positive");
            cursor += len;
        }
        assert_eq!(cursor, extent, "Partition lengths must sum exactly to extent={extent}");
    }

    // Build Horizontal RegionMap at 540p vs 1080p with ref_height=1080 -> stable band count & normalized boundaries!
    let p = RegionLayoutParams {
        kind: RegionLayoutKind::Horizontal,
        count: 12,
        min_thickness: 30,
        max_thickness: 140,
        coverage: 0.5,
        seed: 777,
        epoch: 1,
        ref_height: 1080,
        ..Default::default()
    };
    let r_540 = build_region_map(960, 540, &p, None, None);
    let r_1080 = build_region_map(1920, 1080, &p, None, None);
    assert_eq!(r_540.regions.len(), r_1080.regions.len());
    assert!(r_540.ids.iter().all(|&id| id != INVALID_REGION_ID));
    assert!(r_1080.ids.iter().all(|&id| id != INVALID_REGION_ID));
    for (a, b) in r_540.regions.iter().zip(r_1080.regions.iter()) {
        assert_eq!(a.selected, b.selected, "Selection identity must match across preview resize");
        let y0_a = a.y0 as f32 / 540.0;
        let y0_b = b.y0 as f32 / 1080.0;
        assert!((y0_a - y0_b).abs() < 0.005, "Boundary drift across scale: {y0_a} vs {y0_b}");
    }
}

#[test]
fn glt_010_diagonal_and_radial_seam_wrapping() {
    // Diagonal at 30, 45, -60 degrees: full valid coverage, positive edge distances, no seam holes
    for &angle in &[30.0f32, 45.0, -60.0] {
        let rm = build_region_map(
            97,
            65,
            &RegionLayoutParams {
                kind: RegionLayoutKind::Diagonal,
                count: 16,
                max_thickness: 16,
                angle_deg: angle,
                coverage: 0.5,
                seed: 55,
                ref_height: 65,
                ..Default::default()
            },
            None,
            None,
        );
        assert!(rm.ids.iter().all(|&id| id < rm.regions.len() as u32));
        assert!(rm.edge_dist.iter().all(|d| d.is_finite() && *d >= 0.0));
    }

    // Radial across [-pi, pi] seam (left horizontal ray y = cy, x < cx) and center singularity
    let rm_rad = build_region_map(
        65,
        65,
        &RegionLayoutParams {
            kind: RegionLayoutKind::Radial,
            count: 8,
            block_h: 8, // 1 ring so only angular sectors exist
            angle_deg: 22.5, // rotate so sector boundary does NOT sit right on -pi seam!
            center_x: 0.5,
            center_y: 0.5,
            coverage: 0.5,
            seed: 99,
            ref_height: 65,
            ..Default::default()
        },
        None,
        None,
    );
    assert!(rm_rad.ids.iter().all(|&id| id < rm_rad.regions.len() as u32));
    assert!(rm_rad.edge_dist.iter().all(|d| d.is_finite() && *d >= 0.0));

    // At x = 8 (left of center cx=32.5), rows y=31 (angle slightly > -pi) and y=33 (slightly < +pi)
    // must belong to the SAME sector because sector boundaries are offset by 22.5 deg (no unwanted seam break!)
    let rid_above_seam = rm_rad.ids[(31 * 65 + 8) as usize];
    let rid_below_seam = rm_rad.ids[(33 * 65 + 8) as usize];
    assert_eq!(
        rid_above_seam, rid_below_seam,
        "Radial wrap seam at ±pi must not introduce an artificial discontinuity"
    );
}

#[test]
fn glt_011_fragment_transform_coordinate_ramp_oracle() {
    let w = 64u32;
    let h = 48u32;
    let ramp = fixture_coordinate_ramp(w, h);

    // 1. Exact pure translation (dx = +5, dy = -3) with single full-frame region & variation = 0
    let mut f_off = ramp.clone();
    let mut m = GlitchModuleInstance::new("frag_oracle", GlitchModuleKind::Fragment);
    m.string_params.insert("layout".into(), "horizontal".into());
    m.string_params.insert("size_units".into(), "absolute_px".into());
    m.string_params.insert("sampling".into(), "nearest".into());
    m.string_params.insert("edge_mode".into(), "clamp".into());
    m.params.insert("count".into(), 1.0);
    m.params.insert("coverage".into(), 1.0);
    m.params.insert("variation".into(), 0.0);
    m.params.insert("severity".into(), 1.0);
    m.params.insert("dx".into(), 5.0);
    m.params.insert("dy".into(), -3.0);
    apply_fragment(&mut f_off, &m, 10, 0, h, None);

    // Inverse gather: q = p - delta => at p=(20, 20), reads (15, 23)
    let px = f_off.rgba[(20 * w + 20) as usize];
    assert!((px[0] - 15.0).abs() < 1e-4 && (px[1] - 23.0).abs() < 1e-4, "Offset oracle failed: {:?}", px);

    // 2. Exact 90-degree rotation around region pivot (cx=31.5, cy=23.5)
    let mut f_rot = ramp.clone();
    m.params.insert("dx".into(), 0.0);
    m.params.insert("dy".into(), 0.0);
    m.params.insert("rotation_deg".into(), 90.0);
    apply_fragment(&mut f_rot, &m, 10, 0, h, None);
    // Forward R(+90): (rx, ry) -> (-ry, rx); inverse R(-90): (rx, ry) -> (ry, -rx)
    // At p=(35, 25): rx=3.5, ry=1.5 => q = (31.5 + 1.5, 23.5 - 3.5) = (33.0, 20.0)
    let prot = f_rot.rgba[(25 * w + 35) as usize];
    assert!(
        (prot[0] - 33.0).abs() < 1e-4 && (prot[1] - 20.0).abs() < 1e-4,
        "Rotation 90° pivot oracle failed: got ({}, {}), expected (33, 20)",
        prot[0], prot[1]
    );

    // 3. Exact scale_x=2.0, scale_y=2.0 around pivot (31.5, 23.5)
    let mut f_sc = ramp.clone();
    m.params.insert("rotation_deg".into(), 0.0);
    m.params.insert("scale_x".into(), 2.0);
    m.params.insert("scale_y".into(), 2.0);
    apply_fragment(&mut f_sc, &m, 10, 0, h, None);
    // At p=(41, 31): rx=9.5, ry=7.5 => q = (31.5 + 4.75, 23.5 + 3.75) = (36.25, 27.25) -> nearest (36, 27)
    let psc = f_sc.rgba[(31 * w + 41) as usize];
    assert!(
        (psc[0] - 36.0).abs() < 1e-4 && (psc[1] - 27.0).abs() < 1e-4,
        "Scale 2x pivot oracle failed: got ({}, {}), expected (36, 27)",
        psc[0], psc[1]
    );
}

#[test]
fn glt_012_address_modes_clamp_wrap_mirror_transparent() {
    let w = 16u32;
    let h = 8u32;
    let ramp = fixture_coordinate_ramp(w, h);

    // Sample out-of-bounds left at x = -3.0, y = 2.0
    let c_clamp = sample_rgba_f32(&ramp.rgba, w, h, -3.0, 2.0, SampleFilter::Nearest, EdgePolicy::Clamp);
    assert_eq!(c_clamp[0], 0.0);
    assert_eq!(c_clamp[1], 2.0);

    let c_wrap = sample_rgba_f32(&ramp.rgba, w, h, -3.0, 2.0, SampleFilter::Nearest, EdgePolicy::Wrap);
    assert_eq!(c_wrap[0], 13.0); // (-3).rem_euclid(16) == 13

    let c_mirror = sample_rgba_f32(&ramp.rgba, w, h, -3.0, 2.0, SampleFilter::Nearest, EdgePolicy::Mirror);
    assert_eq!(c_mirror[0], 3.0);

    let c_trans = sample_rgba_f32(&ramp.rgba, w, h, -3.0, 2.0, SampleFilter::Nearest, EdgePolicy::Transparent);
    assert_eq!(c_trans, [0.0, 0.0, 0.0, 0.0]);

    // End-to-end check through apply_fragment with dx = +6 on x=2 (samples x=-4)
    for (edge_s, exp_x, exp_a) in [
        ("clamp", 0.0f32, 1.0f32),
        ("wrap", 12.0, 1.0),
        ("mirror", 4.0, 1.0),
        ("transparent", 0.0, 0.0),
    ] {
        let mut f = ramp.clone();
        let mut m = GlitchModuleInstance::new("edge_t", GlitchModuleKind::Fragment);
        m.string_params.insert("size_units".into(), "absolute_px".into());
        m.string_params.insert("sampling".into(), "nearest".into());
        m.string_params.insert("edge_mode".into(), edge_s.into());
        m.params.insert("count".into(), 1.0);
        m.params.insert("coverage".into(), 1.0);
        m.params.insert("variation".into(), 0.0);
        m.params.insert("dx".into(), 6.0);
        m.params.insert("dy".into(), 0.0);
        apply_fragment(&mut f, &m, 1, 0, h, None);
        let p = f.rgba[(2 * w + 2) as usize];
        assert!(
            (p[0] - exp_x).abs() < 1e-4 && (p[3] - exp_a).abs() < 1e-4,
            "EdgePolicy '{edge_s}' at x=2 with dx=+6 failed: got {:?}, expected x={exp_x}, a={exp_a}",
            p
        );
    }
}

#[test]
fn glt_013_region_overlap_deterministic_precedence_and_no_gpu_race() {
    let src = fixture_coordinate_ramp_unit(64, 48);

    // 1. CPU move_fragment mode with heavy overlapping duplicates -> 100% deterministic across 5 runs
    let mut m_move = GlitchModuleInstance::new("mv_ov", GlitchModuleKind::Fragment);
    m_move.string_params.insert("transform_mode".into(), "move_fragment".into());
    m_move.string_params.insert("layout".into(), "rect_grid".into());
    m_move.params.insert("coverage".into(), 0.9);
    m_move.params.insert("dup_prob".into(), 1.0);
    m_move.params.insert("dx".into(), 18.0);
    m_move.params.insert("dy".into(), 12.0);
    m_move.params.insert("severity".into(), 0.9);

    let mut baseline = src.clone();
    apply_fragment(&mut baseline, &m_move, 888, 2, 48, None);
    for run in 0..4 {
        let mut again = src.clone();
        apply_fragment(&mut again, &m_move, 888, 2, 48, None);
        assert_eq!(again.rgba, baseline.rgba, "CPU move_fragment overlap non-deterministic on run {run}");
        assert_eq!(again.region_ids, baseline.region_ids);
    }

    // 2. GPU fragment gather deterministic across repeated dispatches (zero GPU write race)
    if glitch_gpu_status().available {
        let mut m_gpu = GlitchModuleInstance::new("gpu_ov", GlitchModuleKind::Fragment);
        m_gpu.params.insert("coverage".into(), 0.85);
        m_gpu.params.insert("dx".into(), 20.0);
        let mut g0 = src.clone();
        assert!(try_execute_module_gpu(&mut g0, &m_gpu, 777, 1, 0, 1080));
        for run in 0..4 {
            let mut gk = src.clone();
            assert!(try_execute_module_gpu(&mut gk, &m_gpu, 777, 1, 0, 1080));
            assert_eq!(gk.rgba, g0.rgba, "GPU fragment dispatch non-deterministic on run {run}");
        }
    }
}

#[test]
fn glt_014_coverage_exact_area_budget_and_statistical_modes() {
    let w = 128u32;
    let h = 96u32;

    for &target in &[0.0f32, 0.25, 0.50, 0.75, 1.0] {
        // Exact area budget mode
        let rm_exact = build_region_map(
            w,
            h,
            &RegionLayoutParams {
                kind: RegionLayoutKind::RectGrid,
                block_w: 16,
                block_h: 12,
                coverage: target,
                clustering: 0.4,
                exact_area_budget: true,
                seed: 4242,
                epoch: 0,
                ref_height: h,
                ..Default::default()
            },
            None,
            None,
        );
        let one_blk = (16.0 * 12.0) / (w * h) as f32;
        if target == 0.0 {
            assert_eq!(rm_exact.measured_coverage, 0.0);
        } else if target == 1.0 {
            assert_eq!(rm_exact.measured_coverage, 1.0);
        } else {
            assert!(
                (rm_exact.measured_coverage - target).abs() <= one_blk + 0.01,
                "Exact area budget target={target} got {}",
                rm_exact.measured_coverage
            );
        }

        // Statistical / quantile mode
        let rm_stat = build_region_map(
            w,
            h,
            &RegionLayoutParams {
                kind: RegionLayoutKind::RectGrid,
                block_w: 16,
                block_h: 12,
                coverage: target,
                clustering: 0.5,
                exact_area_budget: false,
                seed: 4242,
                epoch: 0,
                ref_height: h,
                ..Default::default()
            },
            None,
            None,
        );
        assert!(
            (rm_stat.measured_coverage - target).abs() <= 0.12,
            "Statistical coverage target={target} out of tolerance: {}",
            rm_stat.measured_coverage
        );
    }
}

#[test]
fn glt_015_macroblock_reference_local_coords_and_no_gaps() {
    let w = 64u32;
    let h = 48u32;
    let ramp = fixture_coordinate_ramp(w, h);
    let mut frame = ramp.clone();
    let mut m = GlitchModuleInstance::new("blk_dup", GlitchModuleKind::BlockDamage);
    m.params.insert("block_w".into(), 16.0);
    m.params.insert("block_h".into(), 16.0);
    m.params.insert("coverage".into(), 1.0);
    m.params.insert("w_displace".into(), 0.0);
    m.params.insert("w_duplicate".into(), 1.0);
    m.params.insert("w_dropout".into(), 0.0);
    m.params.insert("w_chroma".into(), 0.0);

    let mut warns = Vec::new();
    apply_block_damage(&mut frame, &m, 333, 0, h, 0, None, &mut warns);

    // Every pixel must have a valid region ID (no block boundary gaps!)
    assert!(frame.region_ids.iter().all(|&id| id != INVALID_REGION_ID));

    // Inside each 16x16 macroblock, donor coordinates (R, G) must step by exact (+1, +1) local coords!
    for by in 0..3u32 {
        for bx in 0..4u32 {
            let x0 = bx * 16;
            let y0 = by * 16;
            let origin = frame.rgba[(y0 * w + x0) as usize];
            for ly in 0..16u32 {
                for lx in 0..16u32 {
                    let p = frame.rgba[((y0 + ly) * w + (x0 + lx)) as usize];
                    assert!(
                        (p[0] - (origin[0] + lx as f32)).abs() < 1e-4
                            && (p[1] - (origin[1] + ly as f32)).abs() < 1e-4,
                        "Macroblock ({bx},{by}) local coord mismatch at ({lx},{ly}): got ({},{}), expected ({},{})",
                        p[0], p[1], origin[0] + lx as f32, origin[1] + ly as f32
                    );
                }
            }
        }
    }
}

#[test]
fn glt_016_packet_propagation_one_hop_ttl_decay_recovery_and_no_wrap() {
    // 9x9 grid with single center seed at (4, 4), TTL=3, decay=0.8, prop_prob=1.0, 4-neighbor
    let mut g0 = PacketLossGrid::new(9, 9, 0);
    g0.blocks[4 * 9 + 4] = BlockLossState {
        damaged: true,
        age: 0,
        remaining_ttl: 3,
        strength: 1.0,
        mode: 2,
        reference_frame: 0,
        vector: [0.0, 0.0],
        event_id: 1,
        recovered_recently: false,
    };

    // Step 1: strictly 1-hop propagation!
    let g1 = step_packet_loss_ping_pong(&g0, 1, 42, 0.0, 1.0, false, 3, 3, 0.8, 1.0, [0.0, 0.0], false);
    for y in 0..9i32 {
        for x in 0..9i32 {
            let dist = (x - 4).abs() + (y - 4).abs();
            let b = &g1.blocks[(y * 9 + x) as usize];
            if dist <= 1 {
                assert!(b.damaged, "Block ({x},{y}) at Manhattan dist {dist} must be damaged after step 1");
            } else {
                assert!(!b.damaged, "Block ({x},{y}) at Manhattan dist {dist} MUST NOT be damaged in 1 hop!");
            }
        }
    }
    assert_eq!(g1.blocks[4 * 9 + 4].remaining_ttl, 2);
    assert_eq!(g1.blocks[4 * 9 + 4].age, 1);
    assert!((g1.blocks[4 * 9 + 4].strength - 0.8).abs() < 1e-5);

    // Step 2: Manhattan dist <= 2 damaged, dist >= 3 healthy
    let g2 = step_packet_loss_ping_pong(&g1, 2, 42, 0.0, 1.0, false, 3, 3, 0.8, 1.0, [0.0, 0.0], false);
    assert!(g2.blocks[4 * 9 + 2].damaged);
    assert!(!g2.blocks[4 * 9 + 1].damaged, "Dist 3 must not be damaged after 2 steps");
    assert_eq!(g2.blocks[4 * 9 + 4].remaining_ttl, 1);

    // Step 3: Center TTL expires -> recovered_recently == true!
    let g3 = step_packet_loss_ping_pong(&g2, 3, 42, 0.0, 1.0, false, 3, 3, 0.8, 1.0, [0.0, 0.0], false);
    assert!(!g3.blocks[4 * 9 + 4].damaged, "Center block must recover when TTL reaches 0");
    assert!(g3.blocks[4 * 9 + 4].recovered_recently, "Recovered block must flag recovered_recently");

    // Corner no-wrap check: damaged (0, 0) must never propagate to (8, 0) or (0, 8)
    let mut gc = PacketLossGrid::new(9, 9, 0);
    gc.blocks[0] = BlockLossState {
        damaged: true,
        remaining_ttl: 4,
        strength: 1.0,
        ..Default::default()
    };
    let gc1 = step_packet_loss_ping_pong(&gc, 1, 42, 0.0, 1.0, true, 3, 3, 0.9, 1.0, [0.0, 0.0], false);
    assert!(!gc1.blocks[8].damaged, "Packet propagation must not wrap horizontally across edge");
    assert!(!gc1.blocks[8 * 9].damaged, "Packet propagation must not wrap vertically across edge");
}

#[test]
fn glt_017_concealment_neighbor_previous_frame_and_all_damaged_fallback() {
    let (w, h) = (32u32, 32u32);
    let (hist, _) = fixture_time_index(w, h, 10, &[]);

    // 1. Previous-valid concealment uses known previous frame color from history
    let mut f_prev = GlitchFrame::with_rgba(w, h, hist[&5].clone());
    let mut m_prev = GlitchModuleInstance::new("pkt_prev", GlitchModuleKind::PacketLoss);
    m_prev.string_params.insert("conceal_mode".into(), "previous_valid".into());
    m_prev.params.insert("block_w".into(), 16.0);
    m_prev.params.insert("block_h".into(), 16.0);
    m_prev.params.insert("coverage".into(), 0.5);
    m_prev.params.insert("max_coverage".into(), 1.0);
    apply_packet_loss(&mut f_prev, &m_prev, 11, h, 5, Some(&hist), None, false);
    let concealed_px = f_prev.block_state.iter().filter(|&&s| s == 2).count();
    assert!(concealed_px > 0, "previous_valid must conceal damaged blocks with state 2");
    // Verify concealed pixels match an earlier frame from history (not current frame 5!)
    let matched_prior = f_prev
        .rgba
        .iter()
        .zip(f_prev.block_state.iter())
        .any(|(&px, &st)| st == 2 && (px[0] - hist[&5][0][0]).abs() > 1e-4);
    assert!(matched_prior, "previous_valid concealed pixel must come from prior history frame");

    // 2. Nearest-neighbor concealment on distinct quadrant colors copies from healthy neighbor
    let mut quad_rgba = vec![[0.0f32; 4]; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let c = match (x >= 16, y >= 16) {
                (false, false) => [0.9, 0.1, 0.1, 1.0],
                (true, false) => [0.1, 0.9, 0.1, 1.0],
                (false, true) => [0.1, 0.1, 0.9, 1.0],
                (true, true) => [0.9, 0.9, 0.1, 1.0],
            };
            quad_rgba[(y * w + x) as usize] = c;
        }
    }
    let mut f_nn = GlitchFrame::with_rgba(w, h, quad_rgba);
    let mut m_nn = m_prev.clone();
    m_nn.string_params.insert("conceal_mode".into(), "nearest_neighbor".into());
    m_nn.params.insert("coverage".into(), 0.30);
    m_nn.params.insert("max_coverage".into(), 0.75);
    apply_packet_loss(&mut f_nn, &m_nn, 99, h, 2, None, None, false);
    assert!(f_nn.block_state.iter().any(|&s| s == 2), "nearest_neighbor must conceal damaged blocks");
    assert!(f_nn.rgba.iter().all(|p| p.iter().all(|v| v.is_finite())));

    // 3. 100%-damaged grid fallback (with history -> previous frame; without history -> deterministic black/transparent)
    let mut m_all = GlitchModuleInstance::new("pkt_all", GlitchModuleKind::PacketLoss);
    m_all.string_params.insert("conceal_mode".into(), "nearest_neighbor".into());
    m_all.string_params.insert("dropout_fill".into(), "transparent".into());
    m_all.params.insert("block_w".into(), 16.0);
    m_all.params.insert("block_h".into(), 16.0);
    m_all.params.insert("coverage".into(), 1.0);
    m_all.params.insert("max_coverage".into(), 1.0);

    let mut f_all_hist = GlitchFrame::with_rgba(w, h, hist[&3].clone());
    apply_packet_loss(&mut f_all_hist, &m_all, 7, h, 3, Some(&hist), None, false);
    assert!(f_all_hist.block_state.iter().all(|&s| s == 2), "100% damaged with history falls back to prior frame");

    let mut f_all_nohist = GlitchFrame::with_rgba(w, h, vec![[0.6, 0.4, 0.2, 1.0]; (w * h) as usize]);
    apply_packet_loss(&mut f_all_nohist, &m_all, 7, h, 0, None, None, false);
    assert!(
        f_all_nohist.rgba.iter().all(|&p| p == [0.0, 0.0, 0.0, 0.0]),
        "100% damaged without history must apply explicit transparent fallback"
    );
}

#[test]
fn glt_018_injection_on_black_opaque_and_transparent_source_independent() {
    for &(w, h) in &[(64u32, 48u32), (97, 65)] {
        for opaque in [true, false] {
            let mut frame = if opaque {
                fixture_black_opaque(w, h)
            } else {
                fixture_black_transparent(w, h)
            };
            let mut m = GlitchModuleInstance::new("inj_blk", GlitchModuleKind::SignalInject);
            m.palette_srgb = vec!["#24DDEB".into(), "#E336EB".into()];
            m.params.insert("band_count".into(), 3.0);
            m.params.insert("min_thickness".into(), 80.0);
            m.params.insert("max_thickness".into(), 160.0);
            m.params.insert("emission_gain".into(), 3.0);
            apply_signal_inject(&mut frame, &m, 4287, 1, 2, 30.0, 1080);

            let max_comb = frame
                .to_combined_f32_linear()
                .iter()
                .fold(0.0f32, |acc, p| acc.max(p[0]).max(p[1]).max(p[2]));
            let max_sig = frame
                .signal
                .iter()
                .fold(0.0f32, |acc, s| acc.max(s[0]).max(s[1]).max(s[2]));
            assert!(
                max_comb > 1.0 && max_sig > 1.0,
                "SignalInject must generate bright cyan/magenta signal on black ({w}x{h}, opaque={opaque}): comb={max_comb}, sig={max_sig}"
            );
            // Verify blue/cyan/magenta channels are strongly present
            let has_chroma = frame.signal.iter().any(|s| s[2] > 0.5 && (s[1] > 0.3 || s[0] > 0.3));
            assert!(has_chroma, "Injected signal must carry cyan/magenta energy");
        }
    }
}

#[test]
fn glt_019_displacement_on_black_remains_black_with_zero_emission() {
    for opaque in [true, false] {
        let base = if opaque {
            fixture_black_opaque(64, 48)
        } else {
            fixture_black_transparent(64, 48)
        };
        let mut m_frag = GlitchModuleInstance::new("d_frag", GlitchModuleKind::Fragment);
        m_frag.params.insert("coverage".into(), 0.8);
        m_frag.params.insert("dx".into(), 30.0);

        let mut m_blk = GlitchModuleInstance::new("d_blk", GlitchModuleKind::BlockDamage);
        m_blk.params.insert("w_displace".into(), 0.6);
        m_blk.params.insert("w_duplicate".into(), 0.4);
        m_blk.params.insert("w_dropout".into(), 0.0);
        m_blk.params.insert("w_chroma".into(), 0.0);

        let m_cd = GlitchModuleInstance::new("d_cd", GlitchModuleKind::ChannelDesync);
        let mut m_ps = GlitchModuleInstance::new("d_ps", GlitchModuleKind::PixelStream);
        m_ps.params.insert("emission_boost".into(), 0.0);

        let g = GlitchGroup {
            timing_mode: TimingMode::Manual,
            modules: vec![m_frag, m_blk, m_cd, m_ps],
            ..GlitchGroup::default()
        };
        let (out, _) = execute_glitch_group_f32(&base, &g, &mut GlitchExecContext { prefer_gpu: false, ..Default::default() });
        assert_eq!(out.rgba, base.rgba, "Pure displacement on black must remain exact black (opaque={opaque})");
        assert!(
            out.emission.iter().all(|&e| e == [0.0, 0.0, 0.0]),
            "Pure displacement on black must produce ZERO hidden emission"
        );
    }
}

#[test]
fn glt_020_injection_holes_reveal_source_lower_black_transparent() {
    let (w, h) = (64u32, 48u32);
    let src_col = [0.75, 0.15, 0.10, 1.0];
    let src = GlitchFrame::with_rgba(w, h, vec![src_col; (w * h) as usize]);

    let make_mod = |policy: &str, bands: f32| {
        let mut m = GlitchModuleInstance::new("inj_h", GlitchModuleKind::SignalInject);
        m.string_params.insert("distribution".into(), "fixed".into());
        m.string_params.insert("hole_policy".into(), policy.into());
        m.string_params.insert("size_units".into(), "absolute_px".into());
        m.params.insert("band_count".into(), bands);
        m.params.insert("center_y".into(), 0.5);
        m.params.insert("center_jitter".into(), 0.0);
        m.params.insert("min_thickness".into(), 32.0);
        m.params.insert("max_thickness".into(), 32.0);
        m.params.insert("feather".into(), 0.0);
        m.params.insert("edge_jitter".into(), 0.0);
        m.params.insert("coarse_hole_coverage".into(), 0.55);
        m.params.insert("hole_w".into(), 8.0);
        m.params.insert("hole_h".into(), 4.0);
        m.params.insert("fine_dropout".into(), 0.0);
        m.params.insert("detached_count".into(), 0.0);
        m.params.insert("emission_gain".into(), 2.0);
        m
    };

    // 1. reveal_source: holes inside the band show exact original source red!
    let mut f_src = src.clone();
    apply_signal_inject(&mut f_src, &make_mod("reveal_source", 1.0), 42, 0, 0, 30.0, h);
    let mut band_lit = 0usize;
    let mut band_revealed = 0usize;
    for y in 12..36u32 {
        for x in 0..w {
            let p = f_src.rgba[(y * w + x) as usize];
            if (p[0] - src_col[0]).abs() < 1e-4 && (p[1] - src_col[1]).abs() < 1e-4 {
                band_revealed += 1;
            } else {
                band_lit += 1;
            }
        }
    }
    assert!(band_lit > 20 && band_revealed > 20, "reveal_source must have both lit band ({band_lit}) and revealed source holes ({band_revealed})");

    // 2. black: holes punch to exact opaque black [0, 0, 0, 1]
    let mut f_blk = src.clone();
    apply_signal_inject(&mut f_blk, &make_mod("black", 1.0), 42, 0, 0, 30.0, h);
    let black_holes = (12..36u32)
        .flat_map(|y| (0..w).map(move |x| (y * w + x) as usize))
        .filter(|&i| f_blk.rgba[i] == [0.0, 0.0, 0.0, 1.0] && f_blk.emission[i] == [0.0, 0.0, 0.0])
        .count();
    assert!(black_holes > 20, "hole_policy='black' must punch opaque black holes, got {black_holes}");

    // 3. transparent: holes punch to exact transparent [0, 0, 0, 0]
    let mut f_trn = src.clone();
    apply_signal_inject(&mut f_trn, &make_mod("transparent", 1.0), 42, 0, 0, 30.0, h);
    let trans_holes = (12..36u32)
        .flat_map(|y| (0..w).map(move |x| (y * w + x) as usize))
        .filter(|&i| f_trn.rgba[i] == [0.0, 0.0, 0.0, 0.0] && f_trn.emission[i] == [0.0, 0.0, 0.0])
        .count();
    assert!(trans_holes > 20, "hole_policy='transparent' must punch alpha=0 holes, got {trans_holes}");

    // 4. reveal_lower vs reveal_source with 2 overlapping bands: reveal_lower keeps strictly more lit pixels!
    let mut f_low = src.clone();
    let mut f_rsrc2 = src.clone();
    apply_signal_inject(&mut f_low, &make_mod("reveal_lower", 2.0), 42, 0, 0, 30.0, h);
    apply_signal_inject(&mut f_rsrc2, &make_mod("reveal_source", 2.0), 42, 0, 0, 30.0, h);
    let lit_low = (12..36u32)
        .flat_map(|y| (0..w).map(move |x| (y * w + x) as usize))
        .filter(|&i| f_low.signal[i][2] > 0.1)
        .count();
    let lit_rsrc2 = (12..36u32)
        .flat_map(|y| (0..w).map(move |x| (y * w + x) as usize))
        .filter(|&i| f_rsrc2.signal[i][2] > 0.1)
        .count();
    assert!(
        lit_low > lit_rsrc2,
        "reveal_lower ({lit_low}) must preserve lower band underneath upper cutouts vs reveal_source ({lit_rsrc2})"
    );
}

#[test]
fn glt_021_hdr_emission_over_range_reaches_shared_glare_without_8bit_clip() {
    let hdr = fixture_hdr_patch(48, 24);
    let mut inj = GlitchModuleInstance::new("hdr_inj", GlitchModuleKind::SignalInject);
    inj.string_params.insert("distribution".into(), "fixed".into());
    inj.params.insert("band_count".into(), 1.0);
    inj.params.insert("center_y".into(), 0.35);
    inj.params.insert("min_thickness".into(), 160.0);
    inj.params.insert("max_thickness".into(), 200.0);
    inj.params.insert("emission_gain".into(), 4.5);

    let group = GlitchGroup {
        timing_mode: TimingMode::Manual,
        shared_glare_enabled: true,
        shared_glare_strength: 0.6,
        shared_glare_threshold: 1.0,
        shared_glare_med_px: 4.0,
        modules: vec![inj],
        ..GlitchGroup::default()
    };

    // 1. Direct f32 group execution preserves 12.0 linear patch + HDR emission + Glare bleed into dark patch!
    let (out, diag) = execute_glitch_group_f32(&hdr, &group, &mut GlitchExecContext { prefer_gpu: false, ..Default::default() });
    assert!(!diag.bypassed);
    let comb = out.to_combined_f32_linear();
    let max_val = comb.iter().fold(0.0f32, |m, p| m.max(p[0]).max(p[1]).max(p[2]));
    assert!(max_val > 10.0, "12.0 HDR patch must survive unclipped, got max={max_val}");
    let max_em = out.emission.iter().fold(0.0f32, |m, e| m.max(e[0]).max(e[1]).max(e[2]));
    assert!(max_em > 1.5, "Over-range emission must survive into emission buffer, got {max_em}");

    // 2. Through `signal::apply_effect_layer_f32` + downstream `EffectKind::Bloom` (Glare)
    let mut flat = Vec::with_capacity(hdr.rgba.len() * 4);
    for p in &hdr.rgba {
        flat.extend_from_slice(p);
    }
    let surf = ImageSurface {
        width: hdr.width,
        height: hdr.height,
        rgba_f32: flat,
        emission_f32: None,
        precision: SurfacePrecision::F32Linear,
        transfer: TransferFunctionKind::Linear,
        alpha: AlphaPolicy::Premultiplied,
    };
    let glitch_layer = make_glitch_effect_layer(50, "HDR Glitch", group);
    let after_glitch = apply_effect_layer_f32(&surf, &glitch_layer, None);
    let max_after_g = after_glitch.rgba_f32.chunks_exact(4).fold(0.0f32, |m, p| m.max(p[0]).max(p[1]).max(p[2]));
    assert!(max_after_g > 10.0, "apply_effect_layer_f32 must preserve >10.0 HDR, got {max_after_g}");
    assert!(after_glitch.emission_f32.is_some());

    let mut bloom = EffectLayer::new(51, EffectKind::Bloom);
    bloom.string_params.insert("glare_mode".into(), "multiscale".into());
    bloom.params.insert("intensity".into(), 0.8);
    bloom.params.insert("threshold".into(), 1.5);
    bloom.params.insert("radius".into(), 6.0);
    let after_glare = apply_effect_layer_f32(&after_glitch, &bloom, None);
    let max_after_glare = after_glare.rgba_f32.chunks_exact(4).fold(0.0f32, |m, p| m.max(p[0]).max(p[1]).max(p[2]));
    assert!(max_after_glare > 10.0, "Downstream Glare f32 must preserve HDR > 10.0 without 8-bit clip");
}

#[test]
fn glt_022_overlap_energy_rules_and_no_emission_double_count() {
    let (w, h) = (32u32, 32u32);
    let black = fixture_black_opaque(w, h);

    let make_overlap_mod = |overlap_mode: &str| {
        let mut m = GlitchModuleInstance::new("ov_inj", GlitchModuleKind::SignalInject);
        m.string_params.insert("distribution".into(), "fixed".into());
        m.string_params.insert("overlap_mode".into(), overlap_mode.into());
        m.string_params.insert("blend".into(), "replace".into());
        m.string_params.insert("waveform".into(), "constant".into());
        m.string_params.insert("size_units".into(), "absolute_px".into());
        m.palette_srgb = vec!["#FFFFFF".into()];
        m.params.insert("band_count".into(), 2.0);
        m.params.insert("center_y".into(), 0.5);
        m.params.insert("center_jitter".into(), 0.0);
        m.params.insert("min_thickness".into(), 16.0);
        m.params.insert("max_thickness".into(), 16.0);
        m.params.insert("feather".into(), 0.0);
        m.params.insert("edge_jitter".into(), 0.0);
        m.params.insert("coarse_hole_coverage".into(), 0.0);
        m.params.insert("fine_dropout".into(), 0.0);
        m.params.insert("detached_count".into(), 0.0);
        m.params.insert("carrier_contrast".into(), 0.0);
        m.params.insert("static_amount".into(), 0.0);
        m.params.insert("white_core".into(), 0.0);
        m.params.insert("emission_gain".into(), 3.0);
        m
    };

    let mut f_over = black.clone();
    let mut f_add = black.clone();
    let mut f_max = black.clone();
    apply_signal_inject(&mut f_over, &make_overlap_mod("over"), 7, 0, 0, 30.0, h);
    apply_signal_inject(&mut f_add, &make_overlap_mod("add"), 7, 0, 0, 30.0, h);
    apply_signal_inject(&mut f_max, &make_overlap_mod("max"), 7, 0, 0, 30.0, h);

    let center = (16 * w + 16) as usize;
    let e_over = f_over.rgba[center][0] + f_over.emission[center][0];
    let e_add = f_add.rgba[center][0] + f_add.emission[center][0];
    let e_max = f_max.rgba[center][0] + f_max.emission[center][0];

    // Additive overlap must accumulate both bands (~2x single band), while over/max stay at single-band energy
    assert!(e_add > e_over * 1.6, "Additive overlap ({e_add}) must exceed over ({e_over})");
    assert!(e_add > e_max * 1.6, "Additive overlap ({e_add}) must exceed max ({e_max})");

    // Zero double-counting check: combined `rgba + emission` must match exact `signal` value!
    assert!(
        (e_over - f_over.signal[center][0]).abs() < 1e-4,
        "Emission double-count detected in 'over': rgba+em={e_over}, signal={}",
        f_over.signal[center][0]
    );
    assert!(
        (e_add - f_add.signal[center][0]).abs() < 1e-4,
        "Emission double-count detected in 'add': rgba+em={e_add}, signal={}",
        f_add.signal[center][0]
    );
}

#[test]
fn glt_023_pixel_collapse_endpoints_vertical_and_horizontal() {
    let w = 13u32;
    let h = 9u32;
    let ramp = fixture_coordinate_ramp(w, h);

    for (dir, filter) in [
        ("vertical", "nearest"),
        ("vertical", "linear"),
        ("horizontal", "nearest"),
        ("horizontal", "linear"),
    ] {
        let mut m = GlitchModuleInstance::new("ps_ep", GlitchModuleKind::PixelStream);
        m.string_params.insert("direction".into(), dir.into());
        m.string_params.insert("sampling".into(), filter.into());
        m.params.insert("coverage".into(), 1.0);
        m.params.insert("address_jitter".into(), 0.0);
        m.params.insert("source_pos".into(), 0.5); // row 4 on h=9, col 6 on w=13

        // Endpoint 0: exact identity
        let mut f0 = ramp.clone();
        m.params.insert("collapse".into(), 0.0);
        apply_pixel_stream(&mut f0, &m, 42, 0, h, None);
        assert_eq!(f0.rgba, ramp.rgba, "collapse=0 must be exact identity ({dir}/{filter})");

        // Endpoint 1: exact selected row/column
        let mut f1 = ramp.clone();
        m.params.insert("collapse".into(), 1.0);
        apply_pixel_stream(&mut f1, &m, 42, 0, h, None);
        for y in 0..h {
            for x in 0..w {
                let got = f1.rgba[(y * w + x) as usize];
                let exp = if dir == "vertical" {
                    ramp.rgba[(4 * w + x) as usize]
                } else {
                    ramp.rgba[(y * w + 6) as usize]
                };
                for c in 0..4 {
                    assert!(
                        (got[c] - exp[c]).abs() < 1e-4,
                        "collapse=1 mismatch ({dir}/{filter}) at ({x},{y}) ch={c}: got {}, exp {}",
                        got[c], exp[c]
                    );
                }
            }
        }
    }
}

#[test]
fn glt_024_pixel_sort_stable_equal_key_multiset_and_excluded_preserved() {
    let p_eq_a = [0.50f32, 0.50, 0.50, 1.0]; // luma = 0.50
    let g_eq = (0.50 - 0.2126) / 0.7152;
    let p_eq_b = [1.0f32, g_eq, 0.0, 1.0]; // exact same luma = 0.50

    let row = vec![
        [0.04, 0.04, 0.04, 1.0], // excluded (below 0.2)
        [0.82, 0.82, 0.82, 1.0],
        p_eq_a,
        [0.28, 0.28, 0.28, 1.0],
        p_eq_b,
        [0.64, 0.64, 0.64, 1.0],
        [0.39, 0.39, 0.39, 1.0],
        [0.96, 0.96, 0.96, 1.0], // excluded (above 0.9)
    ];

    let mut frame = GlitchFrame::with_rgba(8, 1, row.clone());
    let mut m = GlitchModuleInstance::new("psort", GlitchModuleKind::PixelSort);
    m.params.insert("threshold_min".into(), 0.20);
    m.params.insert("threshold_max".into(), 0.90);
    m.params.insert("min_run".into(), 2.0);
    m.params.insert("max_run".into(), 64.0);
    m.params.insert("amount".into(), 1.0);
    apply_pixel_sort(&mut frame, &m, 7, 0);

    // Excluded pixels bit-for-bit untouched
    assert_eq!(frame.rgba[0], row[0]);
    assert_eq!(frame.rgba[7], row[7]);

    // Equal-key stability: p_eq_a MUST remain before p_eq_b
    assert_eq!(frame.rgba[3], p_eq_a);
    assert_eq!(frame.rgba[4], p_eq_b);

    // Selected multiset exact preservation
    let mut in_bits: Vec<[u32; 4]> = row[1..7].iter().map(|p| p.map(f32::to_bits)).collect();
    let mut out_bits: Vec<[u32; 4]> = frame.rgba[1..7].iter().map(|p| p.map(f32::to_bits)).collect();
    in_bits.sort();
    out_bits.sort();
    assert_eq!(in_bits, out_bits, "Sorted run must preserve exact pixel multiset");

    // Diagonal direction preserves exact full-image multiset as well!
    let mut diag_f = fixture_coordinate_ramp_unit(11, 9);
    let diag_orig = diag_f.rgba.clone();
    m.string_params.insert("direction".into(), "diagonal".into());
    m.params.insert("threshold_min".into(), 0.0);
    m.params.insert("threshold_max".into(), 1.0);
    m.params.insert("min_run".into(), 1.0);
    apply_pixel_sort(&mut diag_f, &m, 7, 0);
    let mut d_in: Vec<[u32; 4]> = diag_orig.iter().map(|p| p.map(f32::to_bits)).collect();
    let mut d_out: Vec<[u32; 4]> = diag_f.rgba.iter().map(|p| p.map(f32::to_bits)).collect();
    d_in.sort();
    d_out.sort();
    assert_eq!(d_in, d_out, "Diagonal sort must preserve exact full-frame pixel multiset");
}


#[test]
fn glt_025_channel_matrix_identity_swap_and_crosstalk_oracle() {
    let w = 8u32;
    let h = 4u32;
    let src_px = [0.20f32, 0.50, 0.80, 1.0];
    let src = GlitchFrame::with_rgba(w, h, vec![src_px; (w * h) as usize]);

    // 1. Identity matrix + zero shifts = exact identity
    let mut f_id = src.clone();
    let mut m = GlitchModuleInstance::new("cd_mat", GlitchModuleKind::ChannelDesync);
    m.params.insert("r_dx".into(), 0.0);
    m.params.insert("r_dy".into(), 0.0);
    m.params.insert("g_dx".into(), 0.0);
    m.params.insert("g_dy".into(), 0.0);
    m.params.insert("b_dx".into(), 0.0);
    m.params.insert("b_dy".into(), 0.0);
    m.params.insert("coverage".into(), 1.0);
    apply_channel_desync(&mut f_id, &m, 1, 0, h, 0, None);
    for c in 0..4 {
        assert!((f_id.rgba[0][c] - src_px[c]).abs() < 1e-5, "Identity matrix ch={c} drifted");
    }

    // 2. Exact channel swap (R<-B, G<-R, B<-G)
    let mut f_swap = src.clone();
    m.params.insert("m00".into(), 0.0);
    m.params.insert("m01".into(), 0.0);
    m.params.insert("m02".into(), 1.0);
    m.params.insert("m10".into(), 1.0);
    m.params.insert("m11".into(), 0.0);
    m.params.insert("m12".into(), 0.0);
    m.params.insert("m20".into(), 0.0);
    m.params.insert("m21".into(), 1.0);
    m.params.insert("m22".into(), 0.0);
    apply_channel_desync(&mut f_swap, &m, 1, 0, h, 0, None);
    assert!((f_swap.rgba[0][0] - 0.80).abs() < 1e-5);
    assert!((f_swap.rgba[0][1] - 0.20).abs() < 1e-5);
    assert!((f_swap.rgba[0][2] - 0.50).abs() < 1e-5);
    assert!((f_swap.rgba[0][3] - 1.0).abs() < 1e-5);

    // 3. Exact 3x3 cross-talk numeric oracle
    let mut f_xt = src.clone();
    m.params.insert("m00".into(), 0.80);
    m.params.insert("m01".into(), 0.20);
    m.params.insert("m02".into(), 0.00);
    m.params.insert("m10".into(), 0.10);
    m.params.insert("m11".into(), 0.70);
    m.params.insert("m12".into(), 0.20);
    m.params.insert("m20".into(), 0.25);
    m.params.insert("m21".into(), 0.00);
    m.params.insert("m22".into(), 0.75);
    apply_channel_desync(&mut f_xt, &m, 1, 0, h, 0, None);
    let exp_r = 0.80 * 0.20 + 0.20 * 0.50;
    let exp_g = 0.10 * 0.20 + 0.70 * 0.50 + 0.20 * 0.80;
    let exp_b = 0.25 * 0.20 + 0.75 * 0.80;
    assert!((f_xt.rgba[0][0] - exp_r).abs() < 1e-5, "R cross-talk: got {}, exp {exp_r}", f_xt.rgba[0][0]);
    assert!((f_xt.rgba[0][1] - exp_g).abs() < 1e-5, "G cross-talk: got {}, exp {exp_g}", f_xt.rgba[0][1]);
    assert!((f_xt.rgba[0][2] - exp_b).abs() < 1e-5, "B cross-talk: got {}, exp {exp_b}", f_xt.rgba[0][2]);

    // 4. YCbCr neutral roundtrip preserves exact RGB
    let mut f_ycc = src.clone();
    let mut m_ycc = GlitchModuleInstance::new("cd_ycc", GlitchModuleKind::ChannelDesync);
    m_ycc.string_params.insert("color_domain".into(), "ycbcr".into());
    m_ycc.params.insert("r_dx".into(), 0.0);
    m_ycc.params.insert("b_dx".into(), 0.0);
    m_ycc.params.insert("coverage".into(), 1.0);
    apply_channel_desync(&mut f_ycc, &m_ycc, 1, 0, h, 0, None);
    for c in 0..4 {
        assert!((f_ycc.rgba[0][c] - src_px[c]).abs() < 1e-4, "YCbCr neutral roundtrip ch={c} failed");
    }
}

#[test]
fn glt_026_channel_delays_time_index_sampling_and_boundary_hold() {
    let (w, h) = (16u32, 16u32);
    let (hist, _) = fixture_time_index(w, h, 24, &[]);

    let mut m = GlitchModuleInstance::new("cd_del", GlitchModuleKind::ChannelDesync);
    m.params.insert("r_dx".into(), 0.0);
    m.params.insert("r_dy".into(), 0.0);
    m.params.insert("g_dx".into(), 0.0);
    m.params.insert("g_dy".into(), 0.0);
    m.params.insert("b_dx".into(), 0.0);
    m.params.insert("b_dy".into(), 0.0);
    m.params.insert("r_delay".into(), -3.0);
    m.params.insert("g_delay".into(), 0.0);
    m.params.insert("b_delay".into(), -7.0);
    m.params.insert("coverage".into(), 1.0);

    // At frame 15: R must match frame 12, G frame 15, B frame 8
    let mut f15 = GlitchFrame::with_rgba(w, h, hist[&15].clone());
    apply_channel_desync(&mut f15, &m, 1, 0, h, 15, Some(&hist));
    assert!((f15.rgba[0][0] - hist[&12][0][0]).abs() < 1e-5, "R delay -3 must read frame 12");
    assert!((f15.rgba[0][1] - hist[&15][0][1]).abs() < 1e-5, "G delay 0 must read frame 15");
    assert!((f15.rgba[0][2] - hist[&8][0][2]).abs() < 1e-5, "B delay -7 must read frame 8");

    // At frame 2: R delay -3 -> -1 clamps to frame 0; B delay -7 -> -5 clamps to frame 0
    let mut f2 = GlitchFrame::with_rgba(w, h, hist[&2].clone());
    apply_channel_desync(&mut f2, &m, 1, 0, h, 2, Some(&hist));
    assert!((f2.rgba[0][0] - hist[&0][0][0]).abs() < 1e-5, "Underflow R delay must hold frame 0");
    assert!((f2.rgba[0][1] - hist[&2][0][1]).abs() < 1e-5, "G delay 0 at frame 2 must read frame 2");
    assert!((f2.rgba[0][2] - hist[&0][0][2]).abs() < 1e-5, "Underflow B delay must hold frame 0");
}

#[test]
fn glt_027_alpha_premult_edges_and_zero_hidden_rgb_sentinel_contamination() {
    let w = 64u32;
    let h = 64u32;

    // 1. u8 sRGB conversion must immediately sanitize [255, 0, 255, 0] sentinel to [0, 0, 0, 0]
    let logo_u8 = fixture_alpha_logo_u8(w, h);
    let clean_f = GlitchFrame::from_u8_srgb(&logo_u8, w, h);
    for p in &clean_f.rgba {
        if p[3] <= 1e-5 {
            assert_eq!(*p, [0.0, 0.0, 0.0, 0.0], "from_u8_srgb leaked hidden sentinel RGB!");
        }
    }

    // 2. Even when given an unsanitized dirty f32 buffer with bright [10, 0, 10, 0] sentinels,
    //    ChannelDesync (CPU & GPU), Fragment, PixelStream, and Overload must NEVER leak magenta!
    let dirty = fixture_alpha_logo_dirty_f32(w, h);

    let mut m_cd = GlitchModuleInstance::new("cd_a", GlitchModuleKind::ChannelDesync);
    m_cd.string_params.insert("sampling".into(), "linear".into());
    m_cd.string_params.insert("alpha_policy".into(), "preserve_source".into());
    m_cd.params.insert("r_dx".into(), 2.5);
    m_cd.params.insert("b_dx".into(), -2.5);
    m_cd.params.insert("coverage".into(), 1.0);

    let mut f_cd_cpu = dirty.clone();
    apply_channel_desync(&mut f_cd_cpu, &m_cd, 7, 0, h, 0, None);
    for (i, p) in f_cd_cpu.rgba.iter().enumerate() {
        assert!(p.iter().all(|v| v.is_finite()), "Non-finite pixel at {i}");
        if p[3] <= 1e-5 {
            assert_eq!(*p, [0.0, 0.0, 0.0, 0.0], "CPU ChannelDesync leaked sentinel at {i}: {:?}", p);
        } else {
            // Valid logo is warm-white/gold (R~0.95, G~0.90, B~0.85) — sentinel is bright magenta (R=10, G=0, B=10)
            assert!(
                p[0] <= 1.2 && p[2] <= 1.2,
                "CPU ChannelDesync bled sentinel into AA edge at {i}: {:?}",
                p
            );
        }
    }

    // GPU ChannelDesync sentinel guard
    if glitch_gpu_status().available {
        let mut f_cd_gpu = dirty.clone();
        assert!(try_execute_module_gpu(&mut f_cd_gpu, &m_cd, 7, 0, 0, h));
        for (i, p) in f_cd_gpu.rgba.iter().enumerate() {
            if p[3] <= 1e-5 {
                assert!(
                    p[0].abs() < 1e-4 && p[1].abs() < 1e-4 && p[2].abs() < 1e-4,
                    "GPU ChannelDesync leaked sentinel at {i}: {:?}",
                    p
                );
            } else {
                assert!(p[0] <= 1.2 && p[2] <= 1.2, "GPU ChannelDesync bled sentinel into AA edge at {i}: {:?}", p);
            }
        }
    }

    // Fragment linear gather with dirty sentinel
    let mut f_frag = dirty.clone();
    let mut m_frag = GlitchModuleInstance::new("fr_a", GlitchModuleKind::Fragment);
    m_frag.string_params.insert("sampling".into(), "linear".into());
    m_frag.params.insert("coverage".into(), 1.0);
    m_frag.params.insert("dx".into(), 2.5);
    apply_fragment(&mut f_frag, &m_frag, 7, 0, h, None);
    for (i, p) in f_frag.rgba.iter().enumerate() {
        if p[3] <= 1e-5 {
            assert_eq!(*p, [0.0, 0.0, 0.0, 0.0], "Fragment leaked sentinel at {i}: {:?}", p);
        } else {
            assert!(p[0] <= 1.2 && p[2] <= 1.2, "Fragment bled sentinel into AA edge at {i}: {:?}", p);
        }
    }

    // Overload must preserve exact zero-alpha pixels
    let mut f_ov = clean_f.clone();
    let mut m_ov = GlitchModuleInstance::new("ov_a", GlitchModuleKind::Overload);
    m_ov.string_params.insert("target".into(), "source".into());
    m_ov.params.insert("coverage".into(), 1.0);
    m_ov.params.insert("severity".into(), 1.0);
    m_ov.params.insert("gain".into(), 3.0);
    apply_overload(&mut f_ov, &m_ov, 7, 0, h);
    for (i, (orig, out)) in clean_f.rgba.iter().zip(f_ov.rgba.iter()).enumerate() {
        if orig[3] <= 1e-5 {
            assert_eq!(*out, [0.0, 0.0, 0.0, 0.0], "Overload polluted transparent pixel at {i}: {:?}", out);
        }
    }
}

#[test]
fn glt_028_overload_shaper_bounds_neutral_bypass_and_rail_behavior() {
    let hdr = fixture_hdr_patch(48, 24);

    // 1. Neutral bypass: amount=0 OR severity=0 must return exact bit-identical input (NO tanh curvature!)
    for (param_k, param_v) in [("amount", 0.0f32), ("severity", 0.0f32)] {
        let mut f_bp = hdr.clone();
        let mut m_bp = GlitchModuleInstance::new("ov_bp", GlitchModuleKind::Overload);
        m_bp.string_params.insert("target".into(), "source".into());
        m_bp.string_params.insert("shaper".into(), "soft_clip".into());
        m_bp.params.insert("coverage".into(), 1.0);
        m_bp.params.insert("gain".into(), 6.0);
        m_bp.params.insert("rail".into(), 1.0);
        m_bp.params.insert(param_k.into(), param_v);
        apply_overload(&mut f_bp, &m_bp, 1, 0, 24);
        assert_eq!(f_bp.rgba, hdr.rgba, "Overload {param_k}=0 must be bit-exact bypass");
    }

    // 2. All shaper modes must produce strictly finite output under extreme values & obey rail!
    let mut extreme = GlitchFrame::with_rgba(
        8,
        4,
        vec![[1000.0, -50.0, 12.0, 1.0]; 32],
    );
    extreme.rgba[0] = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.0];

    for shaper in ["soft_clip", "hard_clip", "fold", "custom", "none"] {
        let mut f = extreme.clone();
        let mut m = GlitchModuleInstance::new("ov_sh", GlitchModuleKind::Overload);
        m.string_params.insert("target".into(), "source".into());
        m.string_params.insert("shaper".into(), shaper.into());
        m.params.insert("coverage".into(), 1.0);
        m.params.insert("amount".into(), 1.0);
        m.params.insert("severity".into(), 1.0);
        m.params.insert("gain".into(), 4.0);
        m.params.insert("rail".into(), 2.5);
        m.params.insert("white_core".into(), 0.0);
        apply_overload(&mut f, &m, 5, 0, 4);

        for (i, p) in f.rgba.iter().enumerate() {
            assert!(
                p.iter().all(|v| v.is_finite()),
                "Shaper '{shaper}' emitted non-finite at px {i}: {:?}",
                p
            );
            if shaper != "none" {
                assert!(
                    p[0].abs() <= 2.501 && p[1].abs() <= 2.501 && p[2].abs() <= 2.501,
                    "Shaper '{shaper}' exceeded rail=2.5 at px {i}: {:?}",
                    p
                );
            }
        }
    }
}

#[test]
fn glt_029_static_hold_same_epoch_identical_and_controlled_change_across_epoch() {
    let src = fixture_coordinate_ramp_unit(48, 32);

    let mut m = GlitchModuleInstance::new("st_hold", GlitchModuleKind::Static);
    m.string_params.insert("random_mode".into(), "hold".into());
    m.params.insert("hold_frames".into(), 4.0);
    m.string_params.insert("mode".into(), "clustered_speckle".into());
    m.params.insert("density".into(), 0.35);
    m.params.insert("amplitude".into(), 0.65);

    let group = GlitchGroup {
        seed: 707,
        timing_mode: TimingMode::Manual,
        modules: vec![m],
        ..GlitchGroup::default()
    };

    // Frames 4, 5, 6, 7 share epoch 1 -> identical arrangement!
    let mut frames_e1 = Vec::new();
    for f_idx in 4..=7 {
        let mut ctx = GlitchExecContext {
            project_frame: f_idx,
            source_frame: f_idx,
            prefer_gpu: false,
            ..Default::default()
        };
        let (out, _) = execute_glitch_group_f32(&src, &group, &mut ctx);
        frames_e1.push(out.rgba);
    }
    for k in 1..frames_e1.len() {
        assert_eq!(frames_e1[k], frames_e1[0], "Static hold_frames=4 must match across epoch 1 (frame {})", 4 + k);
    }

    // Frame 8 enters epoch 2 -> controlled change!
    let (out_e2, _) = execute_glitch_group_f32(
        &src,
        &group,
        &mut GlitchExecContext {
            project_frame: 8,
            source_frame: 8,
            prefer_gpu: false,
            ..Default::default()
        },
    );
    assert_ne!(out_e2.rgba, frames_e1[0], "Static must change cleanly on next hold epoch (frame 8)");

    // Exercise additional static modes to confirm finite output on every documented mode
    for mode in ["white", "impulse", "scanline", "band_limited", "gabor", "residual_electronic"] {
        let mut f = src.clone();
        let mut sm = GlitchModuleInstance::new("st_m", GlitchModuleKind::Static);
        sm.string_params.insert("mode".into(), mode.into());
        sm.params.insert("density".into(), 0.30);
        sm.params.insert("amplitude".into(), 0.50);
        apply_static(&mut f, &sm, 12, 1, 5, 32);
        assert!(f.rgba.iter().all(|p| p.iter().all(|v| v.is_finite())), "Static mode '{mode}' emitted NaN/Inf");
    }
}

#[test]
fn glt_030_disintegrate_monotonic_source_removal_and_exact_endpoints() {
    let w = 64u32;
    let h = 48u32;
    let src = GlitchFrame::with_rgba(w, h, vec![[0.65, 0.45, 0.25, 1.0]; (w * h) as usize]);

    // 1. Exact endpoint progress = 0 -> exact source identity
    let mut m = GlitchModuleInstance::new("dis_m", GlitchModuleKind::Disintegrate);
    m.string_params.insert("layout".into(), "hybrid".into());
    m.string_params.insert("alpha_mode".into(), "opaque_black".into());
    m.params.insert("amount".into(), 1.0);
    m.params.insert("progress".into(), 0.0);
    let mut f0 = src.clone();
    apply_disintegrate(&mut f0, &m, 99, 0, h);
    assert_eq!(f0.rgba, src.rgba, "Disintegrate progress=0 must be exact source identity");

    // 2. Strictly monotonic survival count as progress increases (even across varying epochs!)
    let mut prev_alive = (w * h) as usize;
    let mut prev_mask: Vec<bool> = vec![true; (w * h) as usize];
    for (step, &prog) in [0.15f32, 0.35, 0.55, 0.75, 0.90, 1.0].iter().enumerate() {
        m.params.insert("progress".into(), prog);
        let mut fp = src.clone();
        apply_disintegrate(&mut fp, &m, 99, step as u32, h);
        let alive_mask: Vec<bool> = fp
            .rgba
            .iter()
            .map(|p| (p[0] + p[1] + p[2]) > 0.05)
            .collect();
        let alive = alive_mask.iter().filter(|&&a| a).count();
        assert!(
            alive <= prev_alive,
            "Disintegrate survival must be monotonic non-increasing at progress={prog}: {alive} > {prev_alive}"
        );
        // Once a pixel is removed, it MUST NOT pop back alive at higher progress!
        let resurrected = alive_mask
            .iter()
            .zip(prev_mask.iter())
            .filter(|(&now, &was)| now && !was)
            .count();
        assert_eq!(
            resurrected, 0,
            "Disintegrate resurrected {resurrected} pixels at progress={prog}"
        );
        prev_alive = alive;
        prev_mask = alive_mask;
    }

    // 3. Exact endpoint progress = 1 -> exact full removal in opaque_black and transparent modes
    assert_eq!(prev_alive, 0, "Disintegrate progress=1 must remove 100% of source");
    m.params.insert("progress".into(), 1.0);
    m.string_params.insert("alpha_mode".into(), "opaque_black".into());
    let mut f1_blk = src.clone();
    apply_disintegrate(&mut f1_blk, &m, 99, 7, h);
    assert!(f1_blk.rgba.iter().all(|&p| p == [0.0, 0.0, 0.0, 1.0]));

    m.string_params.insert("alpha_mode".into(), "transparent".into());
    let mut f1_trn = src.clone();
    apply_disintegrate(&mut f1_trn, &m, 99, 7, h);
    assert!(f1_trn.rgba.iter().all(|&p| p == [0.0, 0.0, 0.0, 0.0]));
}

#[test]
fn glt_031_blackout_modes_exact_black_transparent_preserve_alpha_and_blackout_all() {
    let mut src = GlitchFrame::with_rgba(
        16,
        16,
        vec![[0.40, 0.50, 0.60, 0.50]; 256],
    );
    src.emission = vec![[1.5, 0.5, 0.0]; 256];
    src.signal = vec![[0.0, 2.0, 2.0]; 256];

    // 1. opaque_black
    let mut f_blk = src.clone();
    let mut m = GlitchModuleInstance::new("sg", GlitchModuleKind::SourceGate);
    m.params.insert("visibility".into(), 0.0);
    m.string_params.insert("blackout_mode".into(), "opaque_black".into());
    apply_source_gate(&mut f_blk, &m);
    assert!(f_blk.rgba.iter().all(|&p| p == [0.0, 0.0, 0.0, 1.0]));
    // Without gate_emission/gate_generated, emission & signal remain intact!
    assert_eq!(f_blk.emission[0], [1.5, 0.5, 0.0]);
    assert_eq!(f_blk.signal[0], [0.0, 2.0, 2.0]);

    // 2. transparent
    let mut f_trn = src.clone();
    m.string_params.insert("blackout_mode".into(), "transparent".into());
    apply_source_gate(&mut f_trn, &m);
    assert!(f_trn.rgba.iter().all(|&p| p == [0.0, 0.0, 0.0, 0.0]));

    // 3. preserve_alpha
    let mut f_pa = src.clone();
    m.string_params.insert("blackout_mode".into(), "preserve_alpha".into());
    apply_source_gate(&mut f_pa, &m);
    assert!(f_pa.rgba.iter().all(|&p| p == [0.0, 0.0, 0.0, 0.50]));

    // 4. blackout_all = 1 clears rgba, emission, and signal simultaneously
    let mut f_all = src.clone();
    m.string_params.insert("blackout_mode".into(), "opaque_black".into());
    m.params.insert("blackout_all".into(), 1.0);
    apply_source_gate(&mut f_all, &m);
    assert!(f_all.rgba.iter().all(|&p| p == [0.0, 0.0, 0.0, 1.0]));
    assert!(f_all.emission.iter().all(|&e| e == [0.0, 0.0, 0.0]));
    assert!(f_all.signal.iter().all(|&s| s == [0.0, 0.0, 0.0]));
}

#[test]
fn glt_032_residual_quiet_zero_energy_outside_events_and_sparse_burst_inside() {
    let black = fixture_black_opaque(64, 48);

    let mut m = GlitchModuleInstance::new("res_q", GlitchModuleKind::Residual);
    m.string_params.insert("quiet_mode".into(), "true".into());
    m.params.insert("count".into(), 12.0);
    m.params.insert("burst_duration".into(), 2.0);
    m.params.insert("quiet_interval".into(), 1.0);
    m.params.insert("emission_gain".into(), 2.5);

    // 1. Outside active event (event_active = false): exact ZERO energy across frames!
    for f_idx in 0..10 {
        let mut f_off = black.clone();
        apply_residual(&mut f_off, &m, 42, f_idx as u32, f_idx, 48, false);
        assert_eq!(f_off.rgba, black.rgba, "Residual quiet_mode leaked RGBA outside event on frame {f_idx}");
        assert!(f_off.emission.iter().all(|&e| e == [0.0, 0.0, 0.0]));
        assert!(f_off.signal.iter().all(|&s| s == [0.0, 0.0, 0.0]));
    }

    // 2. Inside active event (event_active = true): sparse bright bursts while most background stays pure black
    let mut f_on = black.clone();
    apply_residual(&mut f_on, &m, 42, 1, 0, 48, true);
    let lit = f_on
        .to_combined_f32_linear()
        .iter()
        .filter(|p| p[0] + p[1] + p[2] > 0.1)
        .count();
    let total = (64 * 48) as usize;
    assert!(
        lit > 0 && lit < total / 2,
        "Residual during active event must produce sparse bursts (got {lit}/{total} lit)"
    );
}

#[test]
fn glt_033_dct_neutral_reconstruction_aligned_odd_tiny_and_gray_color() {
    let dims = [(16u32, 16u32), (13, 17), (97, 65), (1, 1)];
    for &(w, h) in &dims {
        // Test both color ramp and grayscale ramp
        for is_gray in [false, true] {
            let mut src = fixture_coordinate_ramp_unit(w, h);
            if is_gray {
                for p in &mut src.rgba {
                    let y = luma709([p[0], p[1], p[2]]);
                    *p = [y, y, y, 1.0];
                }
            }
            for &bs in &[4.0f32, 8.0, 16.0, 32.0] {
                for domain in ["rgb", "ycbcr"] {
                    let mut m = GlitchModuleInstance::new("dct_n", GlitchModuleKind::Compression);
                    m.string_params.insert("mode".into(), "dct_blocks".into());
                    m.string_params.insert("color_domain".into(), domain.into());
                    m.string_params.insert("chroma_mode".into(), "444".into());
                    m.params.insert("block_size".into(), bs);
                    m.params.insert("coverage".into(), 1.0);
                    m.params.insert("amount".into(), 1.0);
                    m.params.insert("quant_step".into(), 0.0);
                    m.params.insert("dc_gain".into(), 1.0);
                    m.params.insert("ac_low_gain".into(), 1.0);
                    m.params.insert("ac_mid_gain".into(), 1.0);
                    m.params.insert("ac_high_gain".into(), 1.0);
                    m.params.insert("ac_drop_prob".into(), 0.0);
                    m.params.insert("sign_flip_prob".into(), 0.0);
                    m.params.insert("block_swap".into(), 0.0);

                    let mut out = src.clone();
                    apply_compression(&mut out, &m, 42, 0, h);
                    let max_err = src
                        .rgba
                        .iter()
                        .zip(out.rgba.iter())
                        .fold(0.0f32, |acc, (a, b)| {
                            acc.max((a[0] - b[0]).abs())
                                .max((a[1] - b[1]).abs())
                                .max((a[2] - b[2]).abs())
                                .max((a[3] - b[3]).abs())
                        });
                    assert!(
                        max_err < 1e-4,
                        "DCT neutral reconstruction failed ({w}x{h}, gray={is_gray}, bs={bs}, {domain}): max_err={max_err}"
                    );
                }
            }
        }
    }
}

#[test]
fn glt_034_bit_operations_code_masks_planes_shifts_and_hdr_residual() {
    let code_u8: u8 = 0b1010_0101; // 165
    let val = code_u8 as f32 / 255.0;
    let base = GlitchFrame::with_rgba(8, 4, vec![[val, val, val, 1.0]; 32]);

    // 1. plane_mask = 0 must be exact bit-for-bit bypass (zero float-to-int roundtrip!)
    let mut f_bp = GlitchFrame::with_rgba(4, 4, vec![[0.1234567, 2.75, 0.9876543, 1.0]; 16]);
    let bp_orig = f_bp.rgba.clone();
    let mut m_bp = GlitchModuleInstance::new("bit_bp", GlitchModuleKind::BitDamage);
    m_bp.params.insert("plane_mask".into(), 0.0);
    m_bp.params.insert("coverage".into(), 1.0);
    apply_bit_damage(&mut f_bp, &m_bp, 1, 0, 0, None);
    assert_eq!(f_bp.rgba, bp_orig, "plane_mask=0 must skip float->int roundtrip completely");

    // 2. XOR involution (applying twice restores exact code value) & exact masked XOR oracle
    let mut m_xor = GlitchModuleInstance::new("bit_x", GlitchModuleKind::BitDamage);
    m_xor.string_params.insert("op".into(), "xor".into());
    m_xor.params.insert("bit_depth".into(), 8.0);
    m_xor.params.insert("plane_mask".into(), 0b0000_1111 as f32); // lower 4 bits
    m_xor.params.insert("operand".into(), 0b1111_1111 as f32);
    m_xor.params.insert("coverage".into(), 1.0);
    m_xor.params.insert("channel_mask".into(), 7.0);

    let mut f_xor = base.clone();
    apply_bit_damage(&mut f_xor, &m_xor, 1, 0, 0, None);
    let expected_xor = (code_u8 ^ 0b0000_1111) as f32 / 255.0; // 0b1010_1010 = 170
    assert!(
        (f_xor.rgba[0][0] - expected_xor).abs() < 1e-4,
        "XOR oracle failed: got {}, exp {expected_xor}",
        f_xor.rgba[0][0]
    );
    apply_bit_damage(&mut f_xor, &m_xor, 1, 0, 0, None);
    assert!(
        (f_xor.rgba[0][0] - val).abs() < 1e-4,
        "Double XOR involution failed: got {}, exp {val}",
        f_xor.rgba[0][0]
    );

    // 3. AND, OR, MASK, INVERT, ROTATE, and SHIFT (including extreme out-of-range shifts ±32!)
    for (op, shift_v, operand_v, mask_v, exp_code) in [
        ("and", 0.0, 0b1111_0000 as f32, 255.0, code_u8 & 0b1111_0000),
        ("or", 0.0, 0b0000_1111 as f32, 255.0, code_u8 | 0b0000_1111),
        ("invert", 0.0, 0.0, 0b1100_0000 as f32, code_u8 ^ 0b1100_0000),
        ("mask", 0.0, 0.0, 0b1111_0000 as f32, code_u8 & 0b1111_0000),
        ("rotate", 1.0, 0.0, 255.0, code_u8.rotate_left(1)),
        ("shift", 2.0, 0.0, 255.0, code_u8.wrapping_shl(2)),
    ] {
        let mut f = base.clone();
        let mut m = m_xor.clone();
        m.string_params.insert("op".into(), op.into());
        m.params.insert("shift_bits".into(), shift_v);
        m.params.insert("operand".into(), operand_v);
        m.params.insert("plane_mask".into(), mask_v);
        apply_bit_damage(&mut f, &m, 1, 0, 0, None);
        let exp_f = exp_code as f32 / 255.0;
        assert!(
            (f.rgba[0][0] - exp_f).abs() < 1e-4,
            "Bit op '{op}' mismatch: got {:.5} (code {}), exp {:.5} (code {exp_code})",
            f.rgba[0][0],
            (f.rgba[0][0] * 255.0).round() as u32,
            exp_f
        );
    }

    // Extreme shift counts ±32 must never panic or overflow!
    for extreme_shift in [-32.0f32, 32.0, 999.0] {
        let mut f = base.clone();
        let mut m = m_xor.clone();
        m.string_params.insert("op".into(), "shift".into());
        m.params.insert("shift_bits".into(), extreme_shift);
        apply_bit_damage(&mut f, &m, 1, 0, 0, None);
        assert!(f.rgba.iter().all(|p| p.iter().all(|v| v.is_finite())));
    }

    // 4. 10-bit & 16-bit depth + HDR preserve_residual keeps over-range > 1.0 energy!
    let mut f_hdr = GlitchFrame::with_rgba(4, 4, vec![[3.5, 0.5, 0.25, 1.0]; 16]);
    let mut m_hdr = m_xor.clone();
    m_hdr.string_params.insert("hdr_mode".into(), "preserve_residual".into());
    m_hdr.params.insert("bit_depth".into(), 10.0);
    m_hdr.params.insert("plane_mask".into(), 15.0);
    apply_bit_damage(&mut f_hdr, &m_hdr, 1, 0, 0, None);
    assert!(f_hdr.rgba[0][0] > 2.5, "preserve_residual must keep HDR residual > 2.5, got {}", f_hdr.rgba[0][0]);
}

#[test]
fn glt_035_fft_neutral_identity_conjugate_symmetry_and_directional_isolation() {
    // 1. Neutral roundtrip on aligned (16x16) and odd (19x13) dimensions across window modes
    for &(w, h) in &[(16u32, 16u32), (19, 13)] {
        let src = fixture_coordinate_ramp_unit(w, h);
        for win in ["none", "hann", "rect"] {
            let mut m = GlitchModuleInstance::new("fft_id", GlitchModuleKind::SpectralDamage);
            m.string_params.insert("mode".into(), "sector_gain".into());
            m.string_params.insert("window".into(), win.into());
            m.params.insert("amount".into(), 1.0);
            m.params.insert("coverage".into(), 1.0);
            m.params.insert("band_gain".into(), 1.0);
            m.params.insert("dc_gain".into(), 1.0);
            m.params.insert("phase_scramble".into(), 0.0);
            let mut out = src.clone();
            apply_spectral_damage(&mut out, &m, 42, 0);
            let max_err = src
                .rgba
                .iter()
                .zip(out.rgba.iter())
                .fold(0.0f32, |acc, (a, b)| {
                    acc.max((a[0] - b[0]).abs())
                        .max((a[1] - b[1]).abs())
                        .max((a[2] - b[2]).abs())
                });
            assert!(max_err < 1e-3, "FFT neutral roundtrip failed ({w}x{h}, window={win}): max_err={max_err}");
        }
    }

    // 2. Phase scramble preserves Hermitian conjugate symmetry -> finite real output + DC mean preserved
    let src16 = fixture_coordinate_ramp_unit(16, 16);
    let mean_in: f32 = src16.rgba.iter().map(|p| p[0]).sum::<f32>() / 256.0;
    let mut m_ph = GlitchModuleInstance::new("fft_ph", GlitchModuleKind::SpectralDamage);
    m_ph.string_params.insert("mode".into(), "phase_scramble".into());
    m_ph.string_params.insert("window".into(), "none".into());
    m_ph.params.insert("phase_scramble".into(), 1.0);
    m_ph.params.insert("dc_gain".into(), 1.0);
    let mut out_ph = src16.clone();
    apply_spectral_damage(&mut out_ph, &m_ph, 77, 0);
    assert!(out_ph.rgba.iter().all(|p| p.iter().all(|v| v.is_finite())));
    let mean_out: f32 = out_ph.rgba.iter().map(|p| p[0]).sum::<f32>() / 256.0;
    assert!((mean_out - mean_in).abs() < 1e-2, "Hermitian phase scramble broke DC mean: in={mean_in}, out={mean_out}");

    // 3. Directional isolation: horizontal sinusoid cos(2*pi*4*x/32) vs vertical sinusoid cos(2*pi*4*y/32)
    let n = 32u32;
    let mut h_wave = Vec::with_capacity((n * n) as usize);
    let mut v_wave = Vec::with_capacity((n * n) as usize);
    for y in 0..n {
        for x in 0..n {
            let hx = 0.5 + 0.4 * (2.0 * std::f32::consts::PI * 4.0 * x as f32 / n as f32).cos();
            let vy = 0.5 + 0.4 * (2.0 * std::f32::consts::PI * 4.0 * y as f32 / n as f32).cos();
            h_wave.push([hx, hx, hx, 1.0]);
            v_wave.push([vy, vy, vy, 1.0]);
        }
    }
    let mut fh = GlitchFrame::with_rgba(n, n, h_wave);
    let mut fv = GlitchFrame::with_rgba(n, n, v_wave);
    let mut m_dir = GlitchModuleInstance::new("fft_dir", GlitchModuleKind::SpectralDamage);
    m_dir.string_params.insert("mode".into(), "sector_gain".into());
    m_dir.string_params.insert("window".into(), "none".into());
    m_dir.params.insert("band_low".into(), 0.05);
    m_dir.params.insert("band_high".into(), 0.95);
    m_dir.params.insert("sector_angle_deg".into(), 0.0); // targets fx axis (horizontal variation!)
    m_dir.params.insert("sector_width_deg".into(), 20.0);
    m_dir.params.insert("band_gain".into(), 0.0); // attenuate horizontal frequency sector to 0
    m_dir.params.insert("dc_gain".into(), 1.0);

    apply_spectral_damage(&mut fh, &m_dir, 1, 0);
    apply_spectral_damage(&mut fv, &m_dir, 1, 0);

    let var = |rgba: &[[f32; 4]]| {
        let mean = rgba.iter().map(|p| p[0]).sum::<f32>() / rgba.len() as f32;
        rgba.iter().map(|p| (p[0] - mean).powi(2)).sum::<f32>() / rgba.len() as f32
    };
    let vh = var(&fh.rgba);
    let vv = var(&fv.rgba);
    assert!(
        vh < 0.01 && vv > 0.06,
        "Directional sector_angle=0° must suppress horizontal wave (var={vh}) while preserving vertical wave (var={vv})"
    );
}

#[test]
fn glt_036_prediction_dpcm_identity_mismatch_and_row_reset() {
    let src = fixture_coordinate_ramp_unit(24, 16);

    // 1. Exact reconstruction when encoder predictor == decoder predictor & dpcm_quant = 0
    for pred in ["left", "up", "paeth"] {
        let mut m = GlitchModuleInstance::new("dpcm_id", GlitchModuleKind::Compression);
        m.string_params.insert("mode".into(), "dpcm".into());
        m.string_params.insert("predictor".into(), pred.into());
        m.string_params.insert("recon_predictor".into(), pred.into());
        m.params.insert("coverage".into(), 1.0);
        m.params.insert("amount".into(), 1.0);
        m.params.insert("dpcm_quant".into(), 0.0);
        m.params.insert("dpcm_residual_gain".into(), 1.0);
        m.params.insert("dpcm_reset_rows".into(), 4.0);

        let mut out = src.clone();
        apply_compression(&mut out, &m, 1, 0, 16);
        let max_err = src
            .rgba
            .iter()
            .zip(out.rgba.iter())
            .fold(0.0f32, |acc, (a, b)| acc.max((a[0] - b[0]).abs()).max((a[1] - b[1]).abs()));
        assert!(max_err < 1e-5, "DPCM matched predictor '{pred}' must reconstruct exactly, max_err={max_err}");
    }

    // 2. Deliberate mismatch (encode 'left', decode 'up') diverges intentionally, then resets cleanly at row % 4 == 0, x == 0!
    let mut m_mis = GlitchModuleInstance::new("dpcm_mis", GlitchModuleKind::Compression);
    m_mis.string_params.insert("mode".into(), "dpcm".into());
    m_mis.string_params.insert("predictor".into(), "left".into());
    m_mis.string_params.insert("recon_predictor".into(), "up".into());
    m_mis.params.insert("coverage".into(), 1.0);
    m_mis.params.insert("amount".into(), 1.0);
    m_mis.params.insert("dpcm_quant".into(), 0.0);
    m_mis.params.insert("dpcm_residual_gain".into(), 1.0);
    m_mis.params.insert("dpcm_reset_rows".into(), 4.0);

    let mut out_mis = src.clone();
    apply_compression(&mut out_mis, &m_mis, 1, 0, 16);
    let max_div = src
        .rgba
        .iter()
        .zip(out_mis.rgba.iter())
        .fold(0.0f32, |acc, (a, b)| acc.max((a[0] - b[0]).abs()));
    assert!(max_div > 0.1, "Deliberate left/up DPCM mismatch must produce visible predictive drift");

    // On reset rows (y = 0, 4, 8, 12) at x = 0, both 'left' and 'up' predict 0 -> exact reconstruction!
    for reset_y in [0u32, 4, 8, 12] {
        let idx = (reset_y * 24) as usize;
        assert!(
            (out_mis.rgba[idx][0] - src.rgba[idx][0]).abs() < 1e-4
                && (out_mis.rgba[idx][1] - src.rgba[idx][1]).abs() < 1e-4,
            "DPCM row reset boundary at y={reset_y}, x=0 failed: got {:?}, exp {:?}",
            out_mis.rgba[idx],
            src.rgba[idx]
        );
    }
}

#[test]
fn glt_037_raster_row_map_and_interlace_parity_even_and_odd_heights() {
    for &h in &[16u32, 15u32] {
        let w = 16u32;
        let labels = fixture_row_column_labels(w, h);

        // 1. Exact constant line_offset = -3 under wrap, clamp, and transparent
        //    (`fixture_row_column_labels` stores row `y` in R=[0], col `x` in G=[1])
        for (edge, exp_src_row_0) in [
            ("wrap", Some((h - 3) as f32)),
            ("clamp", Some(0.0f32)),
            ("transparent", None),
        ] {
            let mut m = GlitchModuleInstance::new("ras_off", GlitchModuleKind::RasterDamage);
            m.string_params.insert("edge_mode".into(), edge.into());
            m.string_params.insert("size_units".into(), "px".into());
            m.params.insert("line_offset".into(), -3.0);
            m.params.insert("vertical_roll".into(), 0.0);
            m.params.insert("hsync_amp".into(), 0.0);
            m.params.insert("line_jitter".into(), 0.0);
            m.params.insert("raster_skip".into(), 0.0);
            m.params.insert("scanline_repeat".into(), 0.0);
            m.params.insert("dropout_cov".into(), 0.0);
            m.params.insert("interlace_enable".into(), 0.0);

            let mut f = labels.clone();
            apply_raster_damage(&mut f, &m, 1, 0, 0, h);
            let row0 = f.rgba[0];
            match exp_src_row_0 {
                Some(er) => assert!(
                    (row0[0] - er).abs() < 1e-4,
                    "Raster line_offset=-3 ({edge}, h={h}) row 0 got R={}, exp {er}",
                    row0[0]
                ),
                None => assert_eq!(row0, [0.0, 0.0, 0.0, 0.0], "Transparent raster offset row 0 must be alpha 0"),
            }
            // Row 5 must always map from row 2 (5 + (-3) = 2)
            assert!((f.rgba[(5 * w) as usize][0] - 2.0).abs() < 1e-4);
        }

        // 2. Interlace parity: top_first shifts odd rows (y%2==1) while bottom_first shifts even rows (y%2==0)!
        let mut m_int = GlitchModuleInstance::new("ras_int", GlitchModuleKind::RasterDamage);
        m_int.string_params.insert("size_units".into(), "px".into());
        m_int.string_params.insert("edge_mode".into(), "clamp".into());
        m_int.params.insert("hsync_amp".into(), 0.0);
        m_int.params.insert("line_jitter".into(), 0.0);
        m_int.params.insert("raster_skip".into(), 0.0);
        m_int.params.insert("scanline_repeat".into(), 0.0);
        m_int.params.insert("dropout_cov".into(), 0.0);
        m_int.params.insert("interlace_enable".into(), 1.0);
        m_int.params.insert("interlace_x_offset".into(), 4.0);
        m_int.params.insert("interlace_offset".into(), 0.0);

        m_int.string_params.insert("field_order".into(), "top_first".into());
        let mut f_top = labels.clone();
        apply_raster_damage(&mut f_top, &m_int, 1, 0, 0, h);

        m_int.string_params.insert("field_order".into(), "bottom_first".into());
        let mut f_bot = labels.clone();
        apply_raster_damage(&mut f_bot, &m_int, 1, 0, 0, h);

        // Compare row 2 (even) vs row 3 (odd) at x = 8 (column x is stored in G=[1]): opposite parity shifts!
        let top_even_dx = f_top.rgba[(2 * w + 8) as usize][1] - 8.0;
        let top_odd_dx = f_top.rgba[(3 * w + 8) as usize][1] - 8.0;
        let bot_even_dx = f_bot.rgba[(2 * w + 8) as usize][1] - 8.0;
        let bot_odd_dx = f_bot.rgba[(3 * w + 8) as usize][1] - 8.0;
        assert_ne!(top_even_dx.round() as i32, top_odd_dx.round() as i32, "Interlace must separate even/odd fields");
        assert_eq!(top_even_dx.round() as i32, bot_odd_dx.round() as i32, "top_first even == bottom_first odd");
        assert_eq!(top_odd_dx.round() as i32, bot_even_dx.round() as i32, "top_first odd == bottom_first even");
    }
}

#[test]
fn glt_038_optical_flow_known_translation_and_occlusion_confidence_fallback() {
    let (w, h) = (128u32, 64u32);
    let f1 = fixture_motion_translate(w, h, 1);
    let f2 = fixture_motion_translate(w, h, 2); // +8 px/frame rightward shift

    let (gw, gh, flow) = estimate_block_flow(&f1.rgba, &f2.rgba, w, h, 16, 12);
    assert_eq!(gw, 8);
    assert_eq!(gh, 4);

    // Interior of moving textured square at frame 2: x in [24..56], y in [16..48] -> block (2, 1) covers x=[32..48], y=[16..32]
    let moving_blk = flow[(1 * gw + 2) as usize];
    assert!(
        (moving_blk[0] - 8.0).abs() <= 1.0 && moving_blk[1].abs() <= 1.0,
        "Optical flow must recover +8 px/frame translation on textured square, got vx={}, vy={}",
        moving_blk[0],
        moving_blk[1]
    );
    assert!(
        moving_blk[2] > 0.5,
        "Moving textured block must have high flow confidence, got {}",
        moving_blk[2]
    );

    // Flat background block (0, 0) has zero texture variance -> low confidence fallback (< 0.3)
    let flat_blk = flow[0];
    assert!(
        flat_blk[2] < 0.3,
        "Textureless flat region must report low confidence (< 0.3), got {}",
        flat_blk[2]
    );

    // MotionDamage in motion_vector mode uses history and respects confidence_thresh without NaN/explosions
    let mut hist = HashMap::new();
    hist.insert(1i64, f1.rgba.clone());
    hist.insert(2i64, f2.rgba.clone());
    let mut out = f2.clone();
    let mut m = GlitchModuleInstance::new("mot_v", GlitchModuleKind::MotionDamage);
    m.string_params.insert("mode".into(), "motion_vector".into());
    m.params.insert("coverage".into(), 1.0);
    m.params.insert("confidence_thresh".into(), 0.35);
    m.params.insert("vector_gain".into(), 1.5);
    apply_motion_damage(&mut out, &m, 42, h, 2, Some(&hist), None, false);
    assert!(out.rgba.iter().all(|p| p.iter().all(|v| v.is_finite())));
    // Flat background corner (0, 0) fell back cleanly to exact dark background!
    assert!((out.rgba[0][0] - f2.rgba[0][0]).abs() < 1e-4);
}

#[test]
fn glt_039_fragment_reveal_exact_endpoints_and_independent_emission_policy() {
    let w = 64u32;
    let h = 64u32;
    let logo = GlitchFrame::from_u8_srgb(&fixture_alpha_logo_u8(w, h), w, h);

    let mut m = GlitchModuleInstance::new("rev_m", GlitchModuleKind::FragmentReveal);
    m.string_params.insert("hidden_fill".into(), "transparent".into());
    m.params.insert("preserve_final".into(), 1.0);
    m.params.insert("emission_gain".into(), 3.0);

    // 1. progress = 0: completely hidden (exact transparent + zero emission)
    let mut f0 = logo.clone();
    m.params.insert("progress".into(), 0.0);
    apply_fragment_reveal(&mut f0, &m, 42, 0, 0, h);
    assert!(f0.rgba.iter().all(|&p| p == [0.0, 0.0, 0.0, 0.0]), "progress=0 must be completely hidden");
    assert!(f0.emission.iter().all(|&e| e == [0.0, 0.0, 0.0]), "progress=0 must have zero emission");

    // 2. progress = 1, preserve_final = 1: exact pixel-identical original + zero emission
    let mut f1 = logo.clone();
    m.params.insert("progress".into(), 1.0);
    apply_fragment_reveal(&mut f1, &m, 42, 0, 10, h);
    assert_eq!(f1.rgba, logo.rgba, "progress=1 preserve_final=1 must be bit-identical original logo");
    assert!(f1.emission.iter().all(|&e| e == [0.0, 0.0, 0.0]), "Settled progress=1 must have zero reveal emission");

    // 3. progress = 0.5: partial reveal produces active emission while transparent outer corners stay clean
    let mut f_mid = logo.clone();
    m.params.insert("progress".into(), 0.5);
    apply_fragment_reveal(&mut f_mid, &m, 42, 0, 5, h);
    let max_em = f_mid.emission.iter().fold(0.0f32, |a, e| a.max(e[0]).max(e[1]).max(e[2]));
    assert!(max_em > 0.2, "Mid-reveal must emit independent HDR glow, got {max_em}");

    // 4. Independent emission policy: emission_gain = 0 produces zero emission even mid-reveal
    let mut f_no_em = logo.clone();
    m.params.insert("emission_gain".into(), 0.0);
    apply_fragment_reveal(&mut f_no_em, &m, 42, 0, 5, h);
    assert!(f_no_em.emission.iter().all(|&e| e == [0.0, 0.0, 0.0]), "emission_gain=0 must suppress all reveal emission");
}

#[test]
fn glt_040_glyph_layout_original_immutable_and_cluster_preservation() {
    let samples = fixture_text_clusters();
    for orig in samples {
        let orig_snapshot = orig.to_string();

        // 1. Scramble preserves Unicode grapheme cluster integrity (no orphaned combining marks / ZWJ!)
        let scrambled = scramble_text_clusters(orig, "0123456789ABCDEF", 0.5, "scramble", 0.5, 42);
        assert_eq!(orig, orig_snapshot, "Original text must remain completely immutable");
        assert!(!scrambled.is_empty());
        let chars: Vec<char> = scrambled.chars().collect();
        for (i, &ch) in chars.iter().enumerate() {
            if ch == '\u{0301}' {
                assert!(
                    i > 0 && chars[i - 1] == 'e',
                    "Combining acute U+0301 was orphaned from its base cluster in '{scrambled}'"
                );
            }
            if ch == '\u{200D}' {
                assert!(
                    i > 0 && i + 1 < chars.len() && !chars[i - 1].is_ascii() && !chars[i + 1].is_ascii(),
                    "Emoji ZWJ was split from its sequence in '{scrambled}'"
                );
            }
        }

        // 2. Reveal mode at reveal=1.0 restores exact original string!
        let revealed = scramble_text_clusters(orig, "0123456789ABCDEF", 1.0, "reveal", 1.0, 42);
        assert_eq!(revealed, orig_snapshot);
    }

    // 3. apply_glyph_damage renders cleanly in both preserve_layout and reflow without mutating input string
    for layout_mode in ["preserve_layout", "reflow"] {
        let mut frame = fixture_black_opaque(96, 48);
        let mut m = GlitchModuleInstance::new("gly_m", GlitchModuleKind::GlyphDamage);
        m.string_params.insert("layout_mode".into(), layout_mode.into());
        m.params.insert("cluster_prob".into(), 0.5);
        m.params.insert("amount".into(), 1.0);
        apply_glyph_damage(&mut frame, &m, 42, 0, 3, 48, Some(samples[4]));
        assert!(frame.rgba.iter().all(|p| p.iter().all(|v| v.is_finite())));
        let lit = frame.to_combined_f32_linear().iter().filter(|p| p[0] + p[1] + p[2] > 0.05).count();
        assert!(lit > 10, "GlyphDamage ({layout_mode}) must render visible glyphs, lit={lit}");
    }
}

#[test]
fn glt_041_transition_endpoints_exact_a_and_b_all_modes_and_mismatched_dims() {
    let ts = fixture_two_sources();
    let a = &ts.a_same;
    let b_same = &ts.b_same;
    let b_diff = &ts.b_diff_size; // deliberately mismatched dimensions (80x50 vs 64x48)!

    let glitch_types = [
        "digital_breakdown",
        "packet_loss",
        "channel_swap",
        "datamosh_cut",
        "signal_reboot",
        "raster_collapse",
        "pixel_streaming",
        "frequency_dissolve",
        "bit_plane_transition",
        "fragment_reconstruction",
        "interface_hack",
    ];

    for ttype in glitch_types {
        let mut m = GlitchModuleInstance::new("tr_m", GlitchModuleKind::Transition);
        m.string_params.insert("transition_type".into(), ttype.into());
        m.params.insert("preserve_endpoints".into(), 1.0);

        // progress = 0 -> exact A
        let mut f0 = a.clone();
        apply_glitch_transition_f32(&mut f0, &b_same, &m, 0.0, 42, 48);
        assert_eq!(f0.rgba, a.rgba, "Transition '{ttype}' p=0 must be exact A");

        // progress = 1 -> exact B (same size)
        let mut f1 = a.clone();
        apply_glitch_transition_f32(&mut f1, &b_same, &m, 1.0, 42, 48);
        assert_eq!(f1.rgba, b_same.rgba, "Transition '{ttype}' p=1 must be exact B");

        // progress = 0.5 -> finite intermediate combining/transforming A & B
        let mut fmid = a.clone();
        apply_glitch_transition_f32(&mut fmid, &b_same, &m, 0.5, 42, 48);
        assert!(fmid.rgba.iter().all(|p| p.iter().all(|v| v.is_finite())));

        // Mismatched dimensions B must also succeed cleanly at p=0.5 and p=1.0
        let mut fm_diff = a.clone();
        apply_glitch_transition_f32(&mut fm_diff, &b_diff, &m, 0.5, 42, 48);
        assert!(fm_diff.rgba.iter().all(|p| p.iter().all(|v| v.is_finite())));
    }

    // Also verify NLE u8 `apply_transition` for all 11 Advanced Glitch TransitionKinds at p=0 & p=1!
    let a_u8 = a.render_view_to_u8(OutputView::Combined, None);
    let b_u8 = b_same.render_view_to_u8(OutputView::Combined, None);
    for &kind in &[
        TransitionKind::DigitalBreakdown,
        TransitionKind::PacketLoss,
        TransitionKind::ChannelSwap,
        TransitionKind::DatamoshCut,
        TransitionKind::SignalReboot,
        TransitionKind::RasterCollapse,
        TransitionKind::PixelStreaming,
        TransitionKind::FrequencyDissolve,
        TransitionKind::BitPlaneTransition,
        TransitionKind::FragmentReconstruction,
        TransitionKind::InterfaceHack,
    ] {
        let tr = ClipTransition {
            kind,
            duration_frames: 20,
            softness: 0.25,
            angle_deg: 0.0,
            seed: 42,
            color: [0, 0, 0],
            ..Default::default()
        };
        let out0 = apply_transition(&a_u8, &b_u8, 64, 48, 0.0, &tr);
        let out1 = apply_transition(&a_u8, &b_u8, 64, 48, 1.0, &tr);
        assert_eq!(out0, a_u8, "NLE apply_transition {:?} p=0 must equal A", kind);
        assert_eq!(out1, b_u8, "NLE apply_transition {:?} p=1 must equal B", kind);
    }
}

#[test]
fn glt_042_missing_field_and_secondary_source_explicit_diagnostics() {
    let src = fixture_coordinate_ramp_unit(32, 24);

    // 1. Module referencing missing external field layer ID 999
    let mut m_frag = GlitchModuleInstance::new("miss_fld", GlitchModuleKind::Fragment);
    m_frag.fields.push(FieldBinding {
        param_id: "dx".into(),
        source_layer_id: 999,
        channel: FieldChannel::Luma,
        in_min: 0.0,
        in_max: 1.0,
        out_min: -20.0,
        out_max: 20.0,
        invert: false,
        strength: 1.0,
        combine: FieldCombine::Add,
        address: FieldAddress::Clamp,
        enabled: true,
    });

    // 2. Transition module with secondary_b = None
    let m_tr = GlitchModuleInstance::new("miss_tr", GlitchModuleKind::Transition);

    let g = GlitchGroup {
        timing_mode: TimingMode::Manual,
        modules: vec![m_frag, m_tr],
        ..GlitchGroup::default()
    };

    let (_, diag) = execute_glitch_group_f32(
        &src,
        &g,
        &mut GlitchExecContext {
            prefer_gpu: false,
            field_sources: None,
            secondary_b: None,
            ..Default::default()
        },
    );
    assert!(
        diag.warnings.iter().any(|w| w.contains("999") || w.to_lowercase().contains("field")),
        "Missing field source layer must emit explicit diagnostic warning, got: {:?}",
        diag.warnings
    );
    assert!(
        diag.warnings.iter().any(|w| w.to_lowercase().contains("transition") || w.to_lowercase().contains("source")),
        "Missing secondary transition source B must emit explicit diagnostic warning, got: {:?}",
        diag.warnings
    );
}

#[test]
fn glt_043_graph_validation_ports_types_cycles_and_duplicate_ids() {
    let mk_node = |id: &str, kind: &str| GraphNode {
        id: id.into(),
        kind: kind.into(),
        label: id.into(),
        params: HashMap::new(),
        exposed_macros: Vec::new(),
    };
    let mk_edge = |f: &str, fs: &str, t: &str, ts: &str, delay: u32| GraphEdge {
        from_node: f.into(),
        from_socket: fs.into(),
        to_node: t.into(),
        to_socket: ts.into(),
        delay_frames: delay,
    };

    // 1. Valid DAG + explicit delayed feedback edge (delay_frames = 1) compiles cleanly!
    let valid_g = SignalGraph {
        name: "valid".into(),
        nodes: vec![
            mk_node("src", "Source"),
            mk_node("blend", "Blend"),
            mk_node("out", "Output"),
        ],
        edges: vec![
            mk_edge("src", "out", "blend", "in_a", 0),
            mk_edge("blend", "out", "out", "in", 0),
            mk_edge("blend", "out", "blend", "in_b", 1), // delayed 1-frame feedback allowed!
        ],
    };
    let plan = valid_g.compile_plan();
    assert!(plan.ok, "Valid DAG with delayed feedback should compile: {:?}", plan.error);
    assert_eq!(plan.delayed_edges, 1);

    // 2. Reject unknown node kind
    let bad_kind = SignalGraph {
        name: "bad_kind".into(),
        nodes: vec![mk_node("x", "TotallyFakeNodeKind")],
        edges: vec![],
    };
    assert!(!bad_kind.compile_plan().ok, "Unknown graph node kind must be rejected");

    // 3. Reject invalid output / input socket
    let bad_socket = SignalGraph {
        name: "bad_sock".into(),
        nodes: vec![mk_node("src", "Source"), mk_node("out", "Output")],
        edges: vec![mk_edge("src", "out", "out", "bogus_port", 0)],
    };
    assert!(!bad_socket.compile_plan().ok, "Invalid socket name must be rejected");

    // 4. Reject zero-delay self-loop
    let self_loop = SignalGraph {
        name: "self_loop".into(),
        nodes: vec![mk_node("b", "Blend")],
        edges: vec![mk_edge("b", "out", "b", "in_a", 0)],
    };
    assert!(!self_loop.compile_plan().ok, "Zero-delay self-loop must be rejected");

    // 5. Reject zero-delay multi-node cycle
    let cycle = SignalGraph {
        name: "cycle".into(),
        nodes: vec![mk_node("a", "Blend"), mk_node("b", "Blend")],
        edges: vec![
            mk_edge("a", "out", "b", "in_a", 0),
            mk_edge("b", "out", "a", "in_a", 0),
        ],
    };
    assert!(!cycle.compile_plan().ok, "Zero-delay 2-node cycle must be rejected");

    // 6. Reject duplicate node IDs
    let dup_node = SignalGraph {
        name: "dup".into(),
        nodes: vec![mk_node("n1", "Source"), mk_node("n1", "Output")],
        edges: vec![],
    };
    assert!(!dup_node.compile_plan().ok, "Duplicate graph node ID must be rejected");

    // 7. Reject fan-in onto same single-input socket
    let fan_in = SignalGraph {
        name: "fanin".into(),
        nodes: vec![
            mk_node("s1", "Source"),
            mk_node("s2", "Source"),
            mk_node("out", "Output"),
        ],
        edges: vec![
            mk_edge("s1", "out", "out", "in", 0),
            mk_edge("s2", "out", "out", "in", 0),
        ],
    };
    assert!(!fan_in.compile_plan().ok, "Two edges targeting same single-input port must be rejected");

    // 8. GlitchGroup rejects duplicate module IDs & duplicate track IDs
    let dup_mod_group = GlitchGroup {
        modules: vec![
            GlitchModuleInstance::new("dup_id", GlitchModuleKind::Fragment),
            GlitchModuleInstance::new("dup_id", GlitchModuleKind::Static),
        ],
        ..GlitchGroup::default()
    };
    assert!(!validate_glitch_group(&dup_mod_group).ok, "Duplicate module ID must be rejected");

    let dup_trk_group = GlitchGroup {
        event_tracks: vec![make_event_track("t1"), make_event_track("t1")],
        ..GlitchGroup::default()
    };
    assert!(!validate_glitch_group(&dup_trk_group).ok, "Duplicate event track ID must be rejected");
}

#[test]
fn glt_044_shader_validation_wgsl_bindings_and_resource_limits() {
    // 1. Valid compute WGSL passes
    let valid_wgsl = r#"
        @group(0) @binding(0) var<storage, read> src: array<vec4<f32>>;
        @group(0) @binding(1) var<storage, read_write> dst: array<vec4<f32>>;
        @compute @workgroup_size(16, 16, 1)
        fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
            let idx = gid.x;
            dst[idx] = src[idx];
        }
    "#;
    assert!(validate_glitch_wgsl(valid_wgsl).is_ok(), "Valid compute WGSL must pass");

    // 2. Empty WGSL rejected
    assert!(validate_glitch_wgsl("   ").is_err(), "Empty WGSL must be rejected");

    // 3. Syntax error rejected
    assert!(
        validate_glitch_wgsl("@compute @workgroup_size(8, 8, 1) fn main( { broken").is_err(),
        "Malformed WGSL syntax must be rejected"
    );

    // 4. Semantic type error rejected
    let bad_sem = r#"
        @compute @workgroup_size(8, 8, 1)
        fn main() {
            let x: f32 = vec2<u32>(1u, 2u);
        }
    "#;
    assert!(validate_glitch_wgsl(bad_sem).is_err(), "Semantic WGSL type mismatch must be rejected");

    // 5. Missing @compute entry point rejected
    let no_compute = r#"
        fn helper(x: f32) -> f32 { return x * 2.0; }
    "#;
    assert!(validate_glitch_wgsl(no_compute).is_err(), "WGSL without @compute must be rejected");

    // 6. Excessive workgroup_size (> 1024 threads) rejected
    let huge_wg = r#"
        @compute @workgroup_size(64, 64, 1)
        fn main() {}
    "#;
    assert!(validate_glitch_wgsl(huge_wg).is_err(), "Excessive workgroup_size 64x64 must be rejected");

    // 7. Duplicate @group(0) @binding(0) rejected
    let dup_bind = r#"
        @group(0) @binding(0) var<storage, read> a: array<u32>;
        @group(0) @binding(0) var<storage, read> b: array<u32>;
        @compute @workgroup_size(8, 1, 1)
        fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
            let _v = a[gid.x] + b[gid.x];
        }
    "#;
    assert!(validate_glitch_wgsl(dup_bind).is_err(), "Duplicate binding slot must be rejected");

    // 8. Out-of-range @group(9) rejected
    let bad_group = r#"
        @group(9) @binding(0) var<storage, read> a: array<u32>;
        @compute @workgroup_size(8, 1, 1)
        fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
            let _v = a[gid.x];
        }
    "#;
    assert!(validate_glitch_wgsl(bad_group).is_err(), "Out-of-range @group(9) must be rejected");

    // 9. Oversized > 2 MiB WGSL source rejected
    let huge_src = format!("{}\n// {}", valid_wgsl, "A".repeat(2 * 1024 * 1024 + 64));
    assert!(validate_glitch_wgsl(&huge_src).is_err(), "Oversized >2 MiB WGSL must be rejected");

    // 10. Custom shader package JSON validator catches invalid WGSL & marks placeholder_disabled
    let bad_pkg = serde_json::json!({
        "id": "bad_pkg",
        "name": "Bad Shader",
        "entry_point": "main",
        "wgsl_source": "@compute @workgroup_size(8,8,1) fn main() { let z: f32 = true; }"
    })
    .to_string();
    let rep = validate_custom_shader_package_json(&bad_pkg);
    assert!(!rep.valid && rep.placeholder_disabled && !rep.errors.is_empty());
}


// ============================================================================
// §19.3 Timing, Persistence & Integration Tests (GLT-045 .. GLT-066)
// ============================================================================

#[test]
fn glt_045_one_frame_event_visible_peak_exact_frame() {
    let black = fixture_black_opaque(48, 32);

    let mut inj = GlitchModuleInstance::new("inj_1f", GlitchModuleKind::SignalInject);
    inj.params.insert("amount".into(), 1.0);
    inj.params.insert("emission_gain".into(), 3.0);

    let mut trk = make_event_track("t_1f");
    trk.mode = TriggerMode::Authored;
    trk.events.push(GlitchEvent {
        id: "e_one".into(),
        name: "SingleFrame".into(),
        start_frame: 10,
        duration: 1,
        attack: 0,
        release: 0,
        peak: 0.90,
        easing: EnvelopeEasing::Linear,
        seed: 7,
        ..Default::default()
    });
    trk.bindings.push(EventBinding {
        module_id: "inj_1f".into(),
        property: "amount".into(),
        source: EventOutputField::Energy,
        combine: BindingCombine::Replace,
        out_min: 0.0,
        out_max: 1.0,
        weight: 1.0,
        inactive_value: 0.0,
    });

    let g = GlitchGroup {
        timing_mode: TimingMode::Events,
        event_tracks: vec![trk],
        modules: vec![inj],
        ..GlitchGroup::default()
    };

    // Envelope value oracle
    assert_eq!(eval_discrete_envelope(-1, 1, 0, 0, 0.9, EnvelopeEasing::Linear), 0.0);
    assert!((eval_discrete_envelope(0, 1, 0, 0, 0.9, EnvelopeEasing::Linear) - 0.9).abs() < 1e-6);
    assert_eq!(eval_discrete_envelope(1, 1, 0, 0, 0.9, EnvelopeEasing::Linear), 0.0);

    // Frame 9: exact neutral
    let (out9, d9) = execute_glitch_group_f32(
        &black,
        &g,
        &mut GlitchExecContext { project_frame: 9, source_frame: 9, prefer_gpu: false, ..Default::default() },
    );
    assert_eq!(d9.active_events, 0);
    assert_eq!(out9.rgba, black.rgba);
    assert!(out9.emission.iter().all(|&e| e == [0.0, 0.0, 0.0]));

    // Frame 10: visible peak!
    let (out10, d10) = execute_glitch_group_f32(
        &black,
        &g,
        &mut GlitchExecContext { project_frame: 10, source_frame: 10, prefer_gpu: false, ..Default::default() },
    );
    assert_eq!(d10.active_events, 1);
    let peak_sig = out10.signal.iter().fold(0.0f32, |m, s| m.max(s[0]).max(s[1]).max(s[2]));
    assert!(peak_sig > 0.8, "1-frame event at frame 10 must produce visible signal peak, got {peak_sig}");

    // Frame 11: exact neutral again
    let (out11, d11) = execute_glitch_group_f32(
        &black,
        &g,
        &mut GlitchExecContext { project_frame: 11, source_frame: 11, prefer_gpu: false, ..Default::default() },
    );
    assert_eq!(d11.active_events, 0);
    assert_eq!(out11.rgba, black.rgba);
}

#[test]
fn glt_046_envelope_duration_half_open_and_attack_release_overlap_validation() {
    // 1. Half-open interval [start, start + D): active on k in 0..5, zero on k=-1 and k=5
    assert_eq!(eval_discrete_envelope(-1, 5, 2, 2, 1.0, EnvelopeEasing::Linear), 0.0);
    for k in 0..5 {
        let v = eval_discrete_envelope(k, 5, 2, 2, 1.0, EnvelopeEasing::Linear);
        assert!(v > 0.0 && v <= 1.0, "Half-open active frame k={k} expected in (0, 1], got {v}");
    }
    assert_eq!(eval_discrete_envelope(5, 5, 2, 2, 1.0, EnvelopeEasing::Linear), 0.0);

    // 2. Attack + Release > D - 1 (e.g. D=4, A=3, R=3) scales proportionally and STILL reaches exact peak!
    let vals: Vec<f32> = (0..4)
        .map(|k| eval_discrete_envelope(k, 4, 3, 3, 0.85, EnvelopeEasing::Linear))
        .collect();
    let max_v = vals.iter().copied().fold(0.0f32, f32::max);
    assert!(
        (max_v - 0.85).abs() < 1e-5,
        "Overlapping A+R>D-1 must proportionally scale and still reach peak 0.85, vals={:?}",
        vals
    );

    // 3. validate_glitch_group emits explicit warning when A + R > D - 1
    let mut trk = make_event_track("ar_warn");
    trk.events.push(GlitchEvent {
        id: "e_ar".into(),
        start_frame: 5,
        duration: 4,
        attack: 3,
        release: 3,
        peak: 1.0,
        ..Default::default()
    });
    let g = GlitchGroup {
        event_tracks: vec![trk],
        ..GlitchGroup::default()
    };
    let rep = validate_glitch_group(&g);
    assert!(rep.ok);
    assert!(
        rep.warnings.iter().any(|w| w.contains("attack") || w.contains("release")),
        "A+R>D-1 must emit validation warning, got: {:?}",
        rep.warnings
    );
}

#[test]
fn glt_047_overlapping_events_max_add_multiply_priority_weighted() {
    let mk_track = |mode: OverlapMode, add_cap: f32| {
        let mut t = make_event_track("ov");
        t.mode = TriggerMode::Authored;
        t.overlap = mode;
        t.add_cap = add_cap;
        t.events.push(GlitchEvent {
            id: "e1".into(),
            start_frame: 0,
            duration: 10,
            attack: 0,
            release: 0,
            peak: 0.60,
            seed: 1,
            ..Default::default()
        });
        t.events.push(GlitchEvent {
            id: "e2".into(),
            start_frame: 2,
            duration: 10,
            attack: 0,
            release: 0,
            peak: 0.80,
            seed: 2,
            ..Default::default()
        });
        t
    };

    let ctx = EventEvalContext { frame: 5, ..Default::default() };

    let e_max = evaluate_event_track(&mk_track(OverlapMode::Max, 1.0), 1, &ctx).energy;
    assert!((e_max - 0.80).abs() < 1e-5, "OverlapMode::Max got {e_max}, exp 0.80");

    let e_add_cap = evaluate_event_track(&mk_track(OverlapMode::Add, 1.0), 1, &ctx).energy;
    assert!((e_add_cap - 1.00).abs() < 1e-5, "OverlapMode::Add capped@1.0 got {e_add_cap}, exp 1.00");

    let e_add_uncap = evaluate_event_track(&mk_track(OverlapMode::Add, 2.0), 1, &ctx).energy;
    assert!((e_add_uncap - 1.40).abs() < 1e-5, "OverlapMode::Add capped@2.0 got {e_add_uncap}, exp 1.40");

    let e_mul = evaluate_event_track(&mk_track(OverlapMode::Multiply, 1.0), 1, &ctx).energy;
    let exp_mul = 1.0 - (1.0 - 0.60) * (1.0 - 0.80); // 0.92 (probabilistic screen combine) OR 0.48 (product)
    assert!(
        (e_mul - exp_mul).abs() < 1e-4 || (e_mul - 0.48).abs() < 1e-4,
        "OverlapMode::Multiply unexpected value {e_mul}"
    );

    let e_prio = evaluate_event_track(&mk_track(OverlapMode::Priority, 1.0), 1, &ctx).energy;
    assert!((e_prio - 0.80).abs() < 1e-5, "OverlapMode::Priority (latest start wins) got {e_prio}, exp 0.80");

    let e_wt = evaluate_event_track(&mk_track(OverlapMode::WeightedBlend, 1.0), 1, &ctx).energy;
    assert!(e_wt >= 0.60 - 1e-5 && e_wt <= 0.80 + 1e-5, "OverlapMode::WeightedBlend out of [0.6, 0.8]: {e_wt}");
}

#[test]
fn glt_048_procedural_random_schedule_direct_seek_and_negative_bounds() {
    for mode in [TriggerMode::Random, TriggerMode::Cluster] {
        let mut trk = make_event_track("proc_t");
        trk.mode = mode;
        trk.seed = 4242;
        trk.interval_frames = 12;
        trk.probability = 0.75;
        trk.min_duration = 3;
        trk.max_duration = 7;
        trk.cluster_children = 3;
        trk.cluster_spread_frames = 6;

        // Sequential sweep from -30..=90
        let seq: Vec<_> = (-30i64..=90)
            .map(|f| evaluate_event_track(&trk, 77, &EventEvalContext { frame: f, ..Default::default() }))
            .collect();

        // Direct random-order & negative/pre-start seeks must match sequential bit-for-bit!
        let seek_order = [87i64, -29, 0, 45, -1, 12, -15, 90, -30, 33, 5, 61];
        for f in seek_order {
            let direct = evaluate_event_track(&trk, 77, &EventEvalContext { frame: f, ..Default::default() });
            let expected = &seq[(f + 30) as usize];
            assert_eq!(direct.active, expected.active, "Mode {:?} frame {f} active mismatch", mode);
            assert_eq!(direct.energy.to_bits(), expected.energy.to_bits(), "Mode {:?} frame {f} energy mismatch", mode);
            assert_eq!(direct.active_event_seed, expected.active_event_seed, "Mode {:?} frame {f} seed mismatch", mode);
            assert_eq!(direct.active_count, expected.active_count);
        }
    }
}

#[test]
fn glt_049_loop_boundary_coherence_and_stateless_periodic_match() {
    let src = fixture_coordinate_ramp_unit(48, 32);

    // 1. Authored event straddling loop_period=30 (start=28, dur=5 -> active at 28,29,30(=0),31(=1),32(=2))
    let mut trk = make_event_track("loop_t");
    trk.mode = TriggerMode::Authored;
    trk.events.push(GlitchEvent {
        id: "e_wrap".into(),
        start_frame: 28,
        duration: 5,
        attack: 1,
        release: 1,
        peak: 1.0,
        easing: EnvelopeEasing::Linear,
        seed: 55,
        ..Default::default()
    });

    for k in 0..5i64 {
        let f_orig = 28 + k;
        let f_wrapped = f_orig.rem_euclid(30);
        let ev_orig = evaluate_event_track(&trk, 10, &EventEvalContext { frame: f_orig, loop_period: 30, ..Default::default() });
        let ev_wrap = evaluate_event_track(&trk, 10, &EventEvalContext { frame: f_wrapped, loop_period: 30, ..Default::default() });
        assert!(ev_wrap.active && ev_wrap.energy > 0.0, "Wrapped event must stay coherent at frame {f_wrapped}");
        assert_eq!(
            ev_orig.energy.to_bits(),
            ev_wrap.energy.to_bits(),
            "Loop boundary energy mismatch between frame {f_orig} and wrapped {f_wrapped}"
        );
    }

    // 2. Stateless periodic/random render at frame f matches f + 30 and f + 60 bit-for-bit!
    let mut m = GlitchModuleInstance::new("lp_inj", GlitchModuleKind::SignalInject);
    m.params.insert("emission_gain".into(), 2.0);
    let mut r_trk = make_event_track("r_lp");
    r_trk.mode = TriggerMode::Random;
    r_trk.interval_frames = 10;
    r_trk.probability = 0.8;
    r_trk.bindings.push(EventBinding {
        module_id: "lp_inj".into(),
        property: "amount".into(),
        ..Default::default()
    });
    let g = GlitchGroup {
        seed: 99,
        timing_mode: TimingMode::Events,
        loop_period_frames: 30,
        event_tracks: vec![r_trk],
        modules: vec![m],
        ..GlitchGroup::default()
    };

    for base_f in [0i64, 7, 15, 29] {
        let (o0, _) = execute_glitch_group_f32(&src, &g, &mut GlitchExecContext { project_frame: base_f, source_frame: base_f, prefer_gpu: false, ..Default::default() });
        let (o1, _) = execute_glitch_group_f32(&src, &g, &mut GlitchExecContext { project_frame: base_f + 30, source_frame: base_f + 30, prefer_gpu: false, ..Default::default() });
        let (o2, _) = execute_glitch_group_f32(&src, &g, &mut GlitchExecContext { project_frame: base_f + 60, source_frame: base_f + 60, prefer_gpu: false, ..Default::default() });
        assert_eq!(o0.rgba, o1.rgba, "Periodic render f={base_f} != f+30");
        assert_eq!(o0.rgba, o2.rgba, "Periodic render f={base_f} != f+60");
    }
}

#[test]
fn glt_050_stateful_checkpoint_direct_backward_seek_vs_sequential() {
    let (w, h) = (48u32, 32u32);
    let (hist, _) = fixture_time_index(w, h, 20, &[]);

    let mut m_pkt = GlitchModuleInstance::new("pkt_ck", GlitchModuleKind::PacketLoss);
    m_pkt.params.insert("block_w".into(), 16.0);
    m_pkt.params.insert("block_h".into(), 16.0);
    m_pkt.params.insert("coverage".into(), 0.25);
    m_pkt.params.insert("prop_prob".into(), 0.35);

    let mut m_tf = GlitchModuleInstance::new("tf_ck", GlitchModuleKind::TimeFragments);
    m_tf.params.insert("coverage".into(), 0.5);
    m_tf.params.insert("max_delay".into(), 5.0);

    let g = GlitchGroup {
        seed: 5150,
        timing_mode: TimingMode::Manual,
        modules: vec![m_pkt, m_tf],
        ..GlitchGroup::default()
    };

    // 1. Sequential playback 0..=15
    let mut seq_state = LayerTemporalState::default();
    let mut seq_frames: HashMap<i64, Vec<[f32; 4]>> = HashMap::new();
    for f_idx in 0..=15i64 {
        let cur = GlitchFrame::with_rgba(w, h, hist[&f_idx].clone());
        let (out, _) = execute_glitch_group_f32(
            &cur,
            &g,
            &mut GlitchExecContext {
                project_frame: f_idx,
                source_frame: f_idx,
                prefer_gpu: false,
                history_frames: Some(&hist),
                temporal_state: Some(&mut seq_state),
                ..Default::default()
            },
        );
        if f_idx % 5 == 0 {
            seq_state.w = w;
            seq_state.h = h;
            seq_state.save_checkpoint(f_idx as u32, 16);
        }
        seq_frames.insert(f_idx, out.rgba);
    }

    // 2. Direct jump straight to frame 15 on fresh state -> bit-exact match with sequential!
    let mut direct_state = LayerTemporalState::default();
    let cur15 = GlitchFrame::with_rgba(w, h, hist[&15].clone());
    let (out15_direct, _) = execute_glitch_group_f32(
        &cur15,
        &g,
        &mut GlitchExecContext {
            project_frame: 15,
            source_frame: 15,
            prefer_gpu: false,
            history_frames: Some(&hist),
            temporal_state: Some(&mut direct_state),
            ..Default::default()
        },
    );
    assert_eq!(out15_direct.rgba, seq_frames[&15], "Direct seek to frame 15 must match sequential");

    // 3. Backward seek from frame 15 to frame 7 -> checkpoint restores nearest <= 7 (frame 5) & output matches sequential frame 7!
    let restored = seq_state.restore_nearest_checkpoint(7, w, h);
    assert_eq!(restored, Some(5), "Nearest checkpoint <= 7 must be frame 5");
    let cur7 = GlitchFrame::with_rgba(w, h, hist[&7].clone());
    let (out7_back, _) = execute_glitch_group_f32(
        &cur7,
        &g,
        &mut GlitchExecContext {
            project_frame: 7,
            source_frame: 7,
            prefer_gpu: false,
            history_frames: Some(&hist),
            temporal_state: Some(&mut seq_state),
            ..Default::default()
        },
    );
    assert_eq!(out7_back.rgba, seq_frames[&7], "Backward seek to frame 7 must match sequential");
}

#[test]
fn glt_051_skipped_preview_frames_advance_state_identically() {
    let (w, h) = (64u32, 48u32);
    let mut hist: HashMap<i64, Vec<[f32; 4]>> = HashMap::new();
    for f in 0..=12i64 {
        hist.insert(f, fixture_motion_translate(w, h, f).rgba);
    }

    let mut m_pkt = GlitchModuleInstance::new("pkt_sk", GlitchModuleKind::PacketLoss);
    m_pkt.params.insert("block_w".into(), 16.0);
    m_pkt.params.insert("block_h".into(), 16.0);
    m_pkt.params.insert("coverage".into(), 0.20);
    m_pkt.params.insert("prop_prob".into(), 0.40);

    let mut m_mot = GlitchModuleInstance::new("mot_sk", GlitchModuleKind::MotionDamage);
    m_mot.string_params.insert("mode".into(), "datamosh_pframe".into());
    m_mot.params.insert("coverage".into(), 0.8);
    m_mot.params.insert("retention".into(), 0.7);

    let g = GlitchGroup {
        seed: 717,
        timing_mode: TimingMode::Manual,
        modules: vec![m_pkt, m_mot],
        ..GlitchGroup::default()
    };

    // Full sequential playback: 0, 1, 2, ..., 12
    let mut st_full = LayerTemporalState::default();
    let mut full_f12 = None;
    for f in 0..=12i64 {
        let cur = GlitchFrame::with_rgba(w, h, hist[&f].clone());
        let (out, _) = execute_glitch_group_f32(
            &cur,
            &g,
            &mut GlitchExecContext {
                project_frame: f,
                source_frame: f,
                prefer_gpu: false,
                history_frames: Some(&hist),
                temporal_state: Some(&mut st_full),
                ..Default::default()
            },
        );
        if f == 12 {
            full_f12 = Some(out.rgba);
        }
    }

    // Dropped preview playback: only displays frames [0, 3, 7, 12]
    let mut st_skip = LayerTemporalState::default();
    let mut skip_f12 = None;
    for f in [0i64, 3, 7, 12] {
        let cur = GlitchFrame::with_rgba(w, h, hist[&f].clone());
        let (out, _) = execute_glitch_group_f32(
            &cur,
            &g,
            &mut GlitchExecContext {
                project_frame: f,
                source_frame: f,
                prefer_gpu: false,
                history_frames: Some(&hist),
                temporal_state: Some(&mut st_skip),
                ..Default::default()
            },
        );
        if f == 12 {
            skip_f12 = Some(out.rgba);
        }
    }

    assert_eq!(
        skip_f12.unwrap(),
        full_f12.unwrap(),
        "Skipped preview frames [0,3,7,12] must advance stateful simulation identically to full [0..=12]"
    );
}

#[test]
fn glt_052_cache_invalidation_seed_order_preset_trim_and_keyframe_edit() {
    let src = fixture_coordinate_ramp_unit(48, 32);

    // 1. Seed change & module reorder change rendered output immediately
    let mut m_frag = GlitchModuleInstance::new("ci_f", GlitchModuleKind::Fragment);
    m_frag.string_params.insert("size_units".into(), "absolute_px".into());
    m_frag.params.insert("coverage".into(), 1.0);
    m_frag.params.insert("dx".into(), 8.0);
    m_frag.params.insert("dy".into(), 10.0);
    let mut m_inj = GlitchModuleInstance::new("ci_i", GlitchModuleKind::SignalInject);
    m_inj.string_params.insert("size_units".into(), "absolute_px".into());
    m_inj.string_params.insert("distribution".into(), "fixed".into());
    m_inj.params.insert("band_count".into(), 1.0);
    m_inj.params.insert("center_y".into(), 0.25);
    m_inj.params.insert("min_thickness".into(), 8.0);
    m_inj.params.insert("max_thickness".into(), 8.0);
    m_inj.params.insert("emission_gain".into(), 2.0);

    let g_a = GlitchGroup { seed: 10, timing_mode: TimingMode::Manual, modules: vec![m_frag.clone(), m_inj.clone()], ..Default::default() };
    let g_seed = GlitchGroup { seed: 20, timing_mode: TimingMode::Manual, modules: vec![m_frag.clone(), m_inj.clone()], ..Default::default() };
    let g_reord = GlitchGroup { seed: 10, timing_mode: TimingMode::Manual, modules: vec![m_inj, m_frag], ..Default::default() };

    let (o_a, _) = execute_glitch_group_f32(&src, &g_a, &mut GlitchExecContext { prefer_gpu: false, ..Default::default() });
    let (o_seed, _) = execute_glitch_group_f32(&src, &g_seed, &mut GlitchExecContext { prefer_gpu: false, ..Default::default() });
    let (o_reord, _) = execute_glitch_group_f32(&src, &g_reord, &mut GlitchExecContext { prefer_gpu: false, ..Default::default() });
    assert_ne!(o_a.rgba, o_seed.rgba, "Seed edit must produce updated output");
    assert_ne!(o_a.rgba, o_reord.rgba, "Module reorder must produce updated output");

    // 2. Live DitherEngine: apply_preset invalidates temporal_history, cached_nle_raw, and bumps nle_state_rev!
    let eng_ptr = ds_engine_new();
    assert!(!eng_ptr.is_null());
    {
        let e = unsafe { &mut *eng_ptr };
        let fx_id = e.nle.alloc_id();
        let fx = make_glitch_effect_layer(fx_id, "Glitch Cache Test", g_a);
        e.nle.image_effect_layers.push(fx);
        // Populate temporal history & cached frame
        let st = e.temporal_history.get_or_create(fx_id);
        st.prev_output = Some((0, vec![128u8; 64]));
        e.cached_nle_raw = Some((0, 0, vec![0u8; 64], 4, 4));
        let rev_before = e.nle_state_rev;

        let cmd = serde_json::json!({
            "op": "apply_preset",
            "scope": "image_legacy",
            "effect_id": fx_id,
            "preset_id": "cybernetic_interference"
        })
        .to_string();
        let c_cmd = CString::new(cmd).unwrap();
        let resp = unsafe { take_ffi_json(ds_glitch_command_json(eng_ptr, c_cmd.as_ptr())) };
        assert_eq!(resp["ok"], serde_json::Value::Bool(true), "apply_preset failed: {resp}");
        assert!(e.nle_state_rev > rev_before, "apply_preset must bump nle_state_rev");
        assert!(e.cached_nle_raw.is_none(), "apply_preset must clear cached_nle_raw");
        assert_eq!(e.temporal_history.total_bytes(), 0, "apply_preset must invalidate temporal_history");
    }
    ds_engine_free(eng_ptr);

    // 3. Keyframe edit on master_mix changes rendered u8 output through apply_effect_layers_v2
    let src_u8 = src.render_view_to_u8(OutputView::Combined, None);
    let cfg = RenderConfig::default();
    let mut layer = make_glitch_effect_layer(1, "KF Glitch", g_seed);
    let mut ch = AnimatedChannel {
        path: "master_mix".into(),
        enabled: true,
        ..Default::default()
    };
    ch.keys.push(CurveKey { frame: 0.0, value: 0.0, interp: KeyInterp::Linear, ..Default::default() });
    ch.keys.push(CurveKey { frame: 10.0, value: 1.0, interp: KeyInterp::Linear, ..Default::default() });
    layer.animated_channels.push(ch);

    let r0 = apply_effect_layers_v2(&src_u8, 48, 32, &RenderContext::for_frame(0, 30.0, 48, 32), true, &cfg, &[layer.clone()], None, None);
    let r10 = apply_effect_layers_v2(&src_u8, 48, 32, &RenderContext::for_frame(10, 30.0, 48, 32), true, &cfg, &[layer], None, None);
    assert_eq!(r0, src_u8, "Keyframe master_mix=0 at frame 0 must be identity");
    assert_ne!(r10, src_u8, "Keyframe master_mix=1 at frame 10 must apply glitch");
}

#[test]
fn glt_053_preview_export_and_thumbnail_isolation() {
    // 1. Live DitherEngine temporal_history is untouched by ds_render_preset_draft_at_frame!
    let eng_ptr = ds_engine_new();
    assert!(!eng_ptr.is_null());
    let sentinel_bytes = vec![42u8, 99, 17, 255, 13, 37, 88, 12];
    {
        let e = unsafe { &mut *eng_ptr };
        let st = e.temporal_history.get_or_create(999);
        st.prev_output = Some((17, sentinel_bytes.clone()));
        st.last_frame_idx = Some(17);
    }
    let records = build_glitch_preset_v2_records();
    assert!(!records.is_empty(), "Built-in glitch PresetRecord list must be non-empty");
    let preset_json = serde_json::to_string(&records[0]).unwrap();
    let c_preset = CString::new(preset_json).unwrap();
    let mut draft_buf = vec![0u8; 64 * 64 * 4];
    let ok = ds_render_preset_draft_at_frame(
        eng_ptr,
        c_preset.as_ptr(),
        0,
        12,
        64,
        64,
        draft_buf.as_mut_ptr(),
        draft_buf.len(),
    );
    assert_eq!(ok, 1, "ds_render_preset_draft_at_frame must render draft thumbnail cleanly");
    assert!(draft_buf.iter().any(|&b| b != 0), "Draft thumbnail must contain rendered pixels");
    {
        let e = unsafe { &mut *eng_ptr };
        let st = e.temporal_history.get_or_create(999);
        assert_eq!(st.prev_output.as_ref().map(|p| &p.1), Some(&sentinel_bytes), "Draft thumbnail MUST NOT mutate live temporal_history");
        assert_eq!(st.last_frame_idx, Some(17), "Draft thumbnail MUST NOT mutate live last_frame_idx");
    }
    ds_engine_free(eng_ptr);

    // 2. preview_flash_attenuate only attenuates preview (is_export=false), NEVER alters export (is_export=true)!
    let black = fixture_black_opaque(32, 32);
    let mut inj = GlitchModuleInstance::new("fl_inj", GlitchModuleKind::SignalInject);
    inj.params.insert("emission_gain".into(), 6.0);
    inj.params.insert("band_count".into(), 4.0);
    inj.params.insert("min_thickness".into(), 200.0);
    inj.params.insert("max_thickness".into(), 300.0);
    let g_att = GlitchGroup {
        timing_mode: TimingMode::Manual,
        preview_flash_attenuate: true,
        modules: vec![inj.clone()],
        ..Default::default()
    };
    let g_raw = GlitchGroup {
        timing_mode: TimingMode::Manual,
        preview_flash_attenuate: false,
        modules: vec![inj],
        ..Default::default()
    };

    let (prev_out, _) = execute_glitch_group_f32(&black, &g_att, &mut GlitchExecContext { is_export: false, prefer_gpu: false, ..Default::default() });
    let (exp_out, _) = execute_glitch_group_f32(&black, &g_att, &mut GlitchExecContext { is_export: true, prefer_gpu: false, ..Default::default() });
    let (raw_exp, _) = execute_glitch_group_f32(&black, &g_raw, &mut GlitchExecContext { is_export: true, prefer_gpu: false, ..Default::default() });

    assert_eq!(exp_out.rgba, raw_exp.rgba, "preview_flash_attenuate MUST NOT alter export rgba");
    assert_eq!(exp_out.emission, raw_exp.emission, "preview_flash_attenuate MUST NOT alter export emission");
    let max_prev_em = prev_out.emission.iter().fold(0.0f32, |m, e| m.max(e[0]).max(e[1]).max(e[2]));
    let max_exp_em = exp_out.emission.iter().fold(0.0f32, |m, e| m.max(e[0]).max(e[1]).max(e[2]));
    assert!(
        max_prev_em <= max_exp_em && max_exp_em > 1.5,
        "Preview flash attenuation should protect preview ({max_prev_em}) while keeping full export ({max_exp_em})"
    );
}

#[test]
fn glt_054_timeline_split_preserves_source_time_pattern_and_history() {
    let mut proj = NleProject::default();
    let track_id = proj.tracks[0].id;
    let clip_id = proj.alloc_id();
    let fx_id = proj.alloc_id();

    let mut g = GlitchGroup {
        seed: 8080,
        clock: EventClock::Source,
        timing_mode: TimingMode::Manual,
        ..Default::default()
    };
    g.modules.push(GlitchModuleInstance::new("sp_pkt", GlitchModuleKind::PacketLoss));
    g.modules.push(GlitchModuleInstance::new("sp_inj", GlitchModuleKind::SignalInject));

    let mut clip = VideoClip::default();
    clip.id = clip_id;
    clip.name = "Hero".into();
    clip.clip_kind = ClipKind::Media;
    clip.source_width = 48;
    clip.source_height = 32;
    clip.source_fps = 30.0;
    clip.source_frames = 60;
    clip.timeline_start = 0;
    clip.in_frame = 0;
    clip.out_frame = 60;
    clip.effects.push(make_glitch_effect_layer(fx_id, "Hero Glitch", g));
    proj.tracks[0].clips.push(clip);

    let outcome = split_video_clip(&mut proj, track_id, clip_id, 25);
    assert!(outcome.ok, "split_video_clip failed: {}", outcome.message);
    assert_eq!(proj.tracks[0].clips.len(), 2);

    let left = &proj.tracks[0].clips[0];
    let right = &proj.tracks[0].clips[1];
    assert_eq!(left.out_frame, 25);
    assert_eq!(right.in_frame, 25);
    assert_eq!(right.timeline_start, 25);
    assert_ne!(left.effects[0].id, right.effects[0].id, "Split clip must get fresh effect ID");

    let g_left = left.effects[0].glitch_group.as_ref().unwrap();
    let g_right = right.effects[0].glitch_group.as_ref().unwrap();
    assert_eq!(g_left.seed, g_right.seed, "Split clip must preserve seed for continuous source-time pattern");
    assert_eq!(g_right.clock, EventClock::Source);

    // At timeline frame 25 (source frame 25), rendering via right clip matches unsplit source frame 25 bit-for-bit!
    let (hist, _) = fixture_time_index(48, 32, 30, &[]);
    let f25 = GlitchFrame::with_rgba(48, 32, hist[&25].clone());
    let (o_unsplit, _) = execute_glitch_group_f32(
        &f25,
        g_left,
        &mut GlitchExecContext { project_frame: 25, clip_frame: 25, source_frame: 25, prefer_gpu: false, history_frames: Some(&hist), ..Default::default() },
    );
    let (o_right, _) = execute_glitch_group_f32(
        &f25,
        g_right,
        &mut GlitchExecContext { project_frame: 25, clip_frame: 0, source_frame: 25, prefer_gpu: false, history_frames: Some(&hist), ..Default::default() },
    );
    assert_eq!(o_unsplit.rgba, o_right.rgba, "Split right clip must continue exact source-time pattern at frame 25");
}

#[test]
fn glt_055_duplication_same_vs_independent_seed_and_no_shared_history() {
    let mut proj = NleProject::default();
    let mut g = GlitchGroup {
        seed: 31415,
        timing_mode: TimingMode::Manual,
        ..Default::default()
    };
    g.modules.push(GlitchModuleInstance::new("dup_inj", GlitchModuleKind::SignalInject));
    let fx_a = make_glitch_effect_layer(proj.alloc_id(), "Glitch A", g);
    let fx_b = clone_effect_fresh_id(&mut proj, &fx_a);

    assert_ne!(fx_a.id, fx_b.id, "Cloned effect must have distinct layer ID");
    let ga = fx_a.glitch_group.as_ref().unwrap();
    let gb_same = fx_b.glitch_group.as_ref().unwrap();

    let src = fixture_coordinate_ramp_unit(48, 32);
    // Same seed -> exact match
    let (oa, _) = execute_glitch_group_f32(&src, ga, &mut GlitchExecContext { prefer_gpu: false, ..Default::default() });
    let (ob_same, _) = execute_glitch_group_f32(&src, gb_same, &mut GlitchExecContext { prefer_gpu: false, ..Default::default() });
    assert_eq!(oa.rgba, ob_same.rgba, "Duplicated layer with same seed must match");

    // Explicit independent seed -> distinct pattern
    let mut gb_indep = gb_same.clone();
    gb_indep.seed = 99991;
    let (ob_indep, _) = execute_glitch_group_f32(&src, &gb_indep, &mut GlitchExecContext { prefer_gpu: false, ..Default::default() });
    assert_ne!(oa.rgba, ob_indep.rgba, "Explicit independent seed must produce distinct pattern");

    // Separate mutable history slots inside LayerHistoryStore never cross-contaminate!
    let mut store = LayerHistoryStore::default();
    store.get_or_create(fx_a.id).prev_output = Some((1, vec![11u8; 32]));
    store.get_or_create(fx_b.id).prev_output = Some((1, vec![22u8; 32]));
    store.clear_layer(fx_a.id);
    assert_eq!(store.get_or_create(fx_b.id).prev_output.as_ref().map(|p| p.1.as_slice()), Some(&[22u8; 32][..]));
}

#[test]
fn glt_056_vfr_speed_reverse_and_event_clock_mapping() {
    let mut proj = NleProject::default();
    let track_id = proj.tracks[0].id;
    let clip_id = proj.alloc_id();

    let mut clip = VideoClip::default();
    clip.id = clip_id;
    clip.name = "VFRClip".into();
    clip.clip_kind = ClipKind::Media;
    clip.source_width = 64;
    clip.source_height = 48;
    clip.source_fps = 24.0;
    clip.source_frames = 48;
    clip.timeline_start = 0;
    clip.in_frame = 0;
    clip.out_frame = 48;
    // Non-uniform VFR PTS table (in seconds)
    clip.pts_table = (0..48)
        .map(|i| i as f64 / 24.0 + if i % 2 == 1 { 0.008 } else { 0.0 })
        .collect();
    proj.tracks[0].clips.push(clip);

    // 1. 24fps source mapped to 30fps project rate with VFR pts_table
    let rate_30 = Rate::new(30, 1);
    let m0 = proj.tracks[0].clips[0].source_frame_at_rate(0, rate_30).unwrap();
    let m15 = proj.tracks[0].clips[0].source_frame_at_rate(15, rate_30).unwrap();
    assert_eq!(m0.0, 0);
    assert!((m15.0 as i32 - 12).abs() <= 1, "15 frames @ 30fps (0.5s) -> ~frame 12 @ 24fps, got {}", m15.0);

    // 2. Speed = 2.0x via set_clip_speed doubles source progression
    assert!(set_clip_speed(&mut proj, track_id, clip_id, 2.0, false).ok);
    let m10_fast = proj.tracks[0].clips[0].source_frame_at_rate(10, rate_30).unwrap();
    assert!(m10_fast.0 >= 14 && m10_fast.0 <= 18, "2x speed at t=10@30fps expected ~16@24fps, got {}", m10_fast.0);

    // 3. Reverse = true reverses mapping monotonically from tail to head
    assert!(set_clip_reverse(&mut proj, track_id, clip_id, true).ok);
    let r_start = proj.tracks[0].clips[0].source_frame_at_rate(0, rate_30).unwrap().0;
    let r_mid = proj.tracks[0].clips[0].source_frame_at_rate(10, rate_30).unwrap().0;
    assert!(r_start > r_mid, "Reverse clip must map earlier timeline frames to later source frames: {r_start} vs {r_mid}");

    // 4. EventClock::Source vs EventClock::Project respect explicit clock frames
    let ctx = GlitchExecContext {
        project_frame: 10,
        composition_frame: 10,
        clip_frame: 10,
        source_frame: r_mid as i64,
        is_video: true,
        ..Default::default()
    };
    assert_eq!(ctx.clock_frame(EventClock::Project, 0), 10);
    assert_eq!(ctx.clock_frame(EventClock::Source, 0), r_mid as i64);
}

#[test]
fn glt_057_audio_transient_and_bpm_beat_sample_aligned_reproducible() {
    let clicks = [15usize, 45, 75];
    let (_frames, audio_timeline) = fixture_time_index(16, 16, 90, &clicks);

    // 1. AudioTransient track detects sample-aligned clicks deterministically across direct seeks & repeats!
    let mut trk_au = make_event_track("au_trk");
    trk_au.mode = TriggerMode::AudioTransient;
    trk_au.threshold = 0.20;
    trk_au.hysteresis = 0.05;
    trk_au.cooldown_frames = 8;
    trk_au.min_duration = 3;
    trk_au.max_duration = 3;

    let mut hits_pass1 = Vec::new();
    for f in 0..90i64 {
        let ev = evaluate_event_track(
            &trk_au,
            10,
            &EventEvalContext {
                frame: f,
                fps: 30.0,
                audio_timeline: Some(&audio_timeline),
                ..Default::default()
            },
        );
        if ev.active {
            hits_pass1.push((f, ev.energy.to_bits()));
        }
    }
    assert!(
        clicks.iter().all(|&cf| hits_pass1.iter().any(|&(hf, _)| (hf - cf as i64).abs() <= 1)),
        "AudioTransient missed expected click frames {:?}, hits={:?}",
        clicks,
        hits_pass1
    );

    // Direct reverse-order seek produces exact bit-identical event hits!
    let mut hits_pass2 = Vec::new();
    for f in (0..90i64).rev() {
        let ev = evaluate_event_track(
            &trk_au,
            10,
            &EventEvalContext {
                frame: f,
                fps: 30.0,
                audio_timeline: Some(&audio_timeline),
                ..Default::default()
            },
        );
        if ev.active {
            hits_pass2.push((f, ev.energy.to_bits()));
        }
    }
    hits_pass2.reverse();
    assert_eq!(hits_pass1, hits_pass2, "AudioTransient must be 100% reproducible across reverse direct seeks");

    // 2. BpmBeat at 120 BPM @ 30 fps = exact 15-frame beat period -> triggers at 0, 15, 30, 45, 60, 75!
    let mut trk_bpm = make_event_track("bpm_trk");
    trk_bpm.mode = TriggerMode::BpmBeat;
    trk_bpm.bpm = 120.0;
    trk_bpm.beats_per_trigger = 1.0;
    trk_bpm.min_duration = 2;
    trk_bpm.max_duration = 2;
    for beat_f in [0i64, 15, 30, 45, 60, 75] {
        let ev = evaluate_event_track(&trk_bpm, 10, &EventEvalContext { frame: beat_f, fps: 30.0, ..Default::default() });
        assert!(ev.active, "120 BPM @ 30fps must fire at beat frame {beat_f}");
    }
    let off_beat = evaluate_event_track(&trk_bpm, 10, &EventEvalContext { frame: 8, fps: 30.0, ..Default::default() });
    assert!(!off_beat.active, "120 BPM @ 30fps must be inactive between beats (frame 8)");
}

#[test]
fn glt_058_live_control_baking_and_unrecorded_warning() {
    // 1. Live AutomationRecorder records samples and bakes deterministic CurveKeys
    let mut rec = AutomationRecorder::new();
    rec.start(101, "master_mix");
    rec.record(0.0, 0.0);
    rec.record(5.0, 0.45);
    rec.record(10.0, 1.0);
    rec.record(20.0, 0.25);
    let baked_keys = rec.stop_and_bake(0.01);
    assert!(baked_keys.len() >= 3, "AutomationRecorder must bake recorded control curve");
    assert_eq!(baked_keys.first().unwrap().frame, 0.0);
    assert_eq!(baked_keys.last().unwrap().frame, 20.0);

    // 2. Recorded MidiOsc triggers bake to exact deterministic authored events
    let mut trk = make_event_track("midi_live");
    trk.mode = TriggerMode::MidiOsc;
    trk.min_duration = 3;
    trk.max_duration = 3;
    let triggers = [(6i64, 0.85f32), (22i64, 1.0f32)];
    let ctx = EventEvalContext {
        frame: 0,
        fps: 30.0,
        recorded_triggers: &triggers,
        ..Default::default()
    };
    let baked = bake_track_events(&trk, 42, 0, 30, &ctx);
    assert_eq!(baked.len(), 2, "bake_track_events must bake both recorded MIDI/OSC triggers, got {:?}", baked);
    assert_eq!(baked[0].start_frame, 6);
    assert_eq!(baked[1].start_frame, 22);

    // 3. Unrecorded MidiOsc track (empty events) MUST emit explicit warning in validate_glitch_group!
    let g_unrec = GlitchGroup {
        event_tracks: vec![trk],
        ..Default::default()
    };
    let rep = validate_glitch_group(&g_unrec);
    assert!(rep.ok);
    assert!(
        rep.warnings.iter().any(|w| w.to_lowercase().contains("midi") || w.to_lowercase().contains("unrecorded")),
        "Unrecorded MidiOsc track must emit warning, got: {:?}",
        rep.warnings
    );
}

#[test]
fn glt_059_loop_convergence_success_nonconvergence_and_isolated_preroll() {
    // 1. Convergent configuration: resync_interval == loop_period == 12 resets cleanly at every loop boundary
    let mut m_conv = GlitchModuleInstance::new("pl_conv", GlitchModuleKind::PacketLoss);
    m_conv.params.insert("coverage".into(), 0.20);
    m_conv.params.insert("prop_prob".into(), 0.25);
    m_conv.params.insert("resync_interval".into(), 12.0);
    let (ok_c, iters_c) = check_packet_loss_loop_convergence(6, 6, 12, 42, &m_conv, 8);
    assert!(ok_c, "PacketLoss with resync_interval=12 on loop_period=12 must converge (iters={iters_c})");
    assert!(iters_c >= 1 && iters_c <= 8);

    // 2. Non-convergent configuration: resync_interval=0, long TTL=25, high propagation, max_iterations=2
    let mut m_div = GlitchModuleInstance::new("pl_div", GlitchModuleKind::PacketLoss);
    m_div.params.insert("coverage".into(), 0.15);
    m_div.params.insert("prop_prob".into(), 0.65);
    m_div.params.insert("ttl_min".into(), 20.0);
    m_div.params.insert("ttl_max".into(), 25.0);
    m_div.params.insert("resync_interval".into(), 0.0);
    let (ok_d, iters_d) = check_packet_loss_loop_convergence(8, 8, 6, 42, &m_div, 2);
    assert!(!ok_d, "Rapidly drifting PacketLoss within 2 loop passes must report non-convergence");
    assert_eq!(iters_d, 2);
}

#[test]
fn glt_060_transition_handles_explicit_policy_and_no_hidden_duration_changes() {
    let ts = fixture_two_sources();
    let (min_a, max_a) = ts.a_handles; // (0, 59)
    let (min_b, max_b) = ts.b_handles; // (10, 49)

    // In-bounds succeeds under every policy for both A and B
    assert_eq!(resolve_handle_frame(0, min_a, max_a, "error").unwrap(), 0);
    assert_eq!(resolve_handle_frame(59, min_a, max_a, "freeze").unwrap(), 59);
    assert!(resolve_handle_frame(65, min_a, max_a, "error").is_err());
    assert_eq!(resolve_handle_frame(25, min_b, max_b, "freeze").unwrap(), 25);
    assert_eq!(resolve_handle_frame(25, min_b, max_b, "error").unwrap(), 25);

    // Out-of-bounds below min_b (frame 4 < 10) and above max_b (frame 55 > 49)
    assert_eq!(resolve_handle_frame(4, min_b, max_b, "freeze").unwrap(), 10);
    assert_eq!(resolve_handle_frame(55, min_b, max_b, "freeze").unwrap(), 49);
    assert_eq!(resolve_handle_frame(4, min_b, max_b, "shorten").unwrap(), 10);
    assert_eq!(resolve_handle_frame(55, min_b, max_b, "fade").unwrap(), 49);
    assert!(resolve_handle_frame(4, min_b, max_b, "error").is_err(), "'error' policy must reject insufficient pre-handle");
    assert!(resolve_handle_frame(55, min_b, max_b, "error").is_err(), "'error' policy must reject insufficient post-handle");
    assert!(resolve_handle_frame(20, min_b, max_b, "bogus_policy").is_err(), "Unknown policy must be rejected");
    assert!(resolve_handle_frame(20, 50, 10, "freeze").is_err(), "Inverted handle range must be rejected");

    // Attaching a ClipTransition onto a VideoClip MUST NOT silently mutate clip in_frame/out_frame/duration!
    let mut clip = VideoClip::default();
    clip.in_frame = 10;
    clip.out_frame = 50;
    clip.source_frames = 60;
    let dur_before = clip.out_frame - clip.in_frame;
    clip.transition_in = Some(ClipTransition {
        kind: TransitionKind::DigitalBreakdown,
        duration_frames: 15,
        ..Default::default()
    });
    assert_eq!(clip.in_frame, 10);
    assert_eq!(clip.out_frame, 50);
    assert_eq!(clip.out_frame - clip.in_frame, dur_before);
}

#[test]
fn glt_061_save_reload_dith_roundtrip_ids_params_fields_events_keys_and_output() {
    let dir = unique_temp_dir("glt061");
    let path = dir.join("glitch_roundtrip.dith");

    // Build a rich AdvancedGlitch layer with modules, params, FieldBinding, EventTrack, FailureStage, GlitchMacro, and ParamCurve
    let mut m_inj = GlitchModuleInstance::new("m_inj_rt", GlitchModuleKind::SignalInject);
    m_inj.params.insert("band_count".into(), 3.0);
    m_inj.params.insert("emission_gain".into(), 2.4);
    m_inj.palette_srgb = vec!["#24DDEB".into(), "#E336EB".into()];
    m_inj.fields.push(FieldBinding {
        param_id: "amount".into(),
        source_layer_id: 77,
        channel: FieldChannel::Luma,
        in_min: 0.0,
        in_max: 1.0,
        out_min: 0.1,
        out_max: 0.9,
        invert: false,
        strength: 0.65,
        combine: FieldCombine::Multiply,
        address: FieldAddress::Clamp,
        enabled: true,
    });

    let mut m_cd = GlitchModuleInstance::new("m_cd_rt", GlitchModuleKind::ChannelDesync);
    m_cd.params.insert("r_dx".into(), 4.5);
    m_cd.params.insert("b_dx".into(), -3.5);

    let mut trk = make_event_track("trk_rt");
    trk.mode = TriggerMode::Authored;
    trk.events.push(GlitchEvent {
        id: "ev_rt".into(),
        start_frame: 2,
        duration: 8,
        attack: 1,
        release: 2,
        peak: 0.95,
        seed: 77,
        ..Default::default()
    });
    trk.bindings.push(EventBinding {
        module_id: "m_inj_rt".into(),
        property: "amount".into(),
        ..Default::default()
    });

    let group = GlitchGroup {
        seed: 202607,
        master_mix: 0.88,
        timing_mode: TimingMode::Events,
        shared_glare_enabled: true,
        shared_glare_strength: 0.42,
        event_tracks: vec![trk],
        failure_stages: vec![FailureStage {
            id: "stg_1".into(),
            name: "Initial Disruption".into(),
            duration_frames: 15,
            ..Default::default()
        }],
        macros: vec![GlitchMacro {
            id: "mac_sev".into(),
            label: "Severity".into(),
            value: 0.72,
            default_value: 0.5,
            targets: vec![GlitchMacroTarget {
                module_id: "m_cd_rt".into(),
                param_id: "r_dx".into(),
                min_val: 0.0,
                max_val: 12.0,
                weight: 1.0,
            }],
        }],
        modules: vec![m_inj, m_cd],
        ..Default::default()
    };

    let mut fx = make_glitch_effect_layer(4242, "Roundtrip Glitch", group.clone());
    let mut ch = AnimatedChannel {
        path: "master_mix".into(),
        enabled: true,
        ..Default::default()
    };
    ch.keys.push(CurveKey { frame: 0.0, value: 0.25, interp: KeyInterp::Linear, ..Default::default() });
    ch.keys.push(CurveKey { frame: 10.0, value: 0.95, interp: KeyInterp::Linear, ..Default::default() });
    fx.animated_channels.push(ch);

    let mut dith = DithProjectFile::default();
    dith.title = "GLT-061 Roundtrip".into();
    dith.nle.image_effect_layers.push(fx);

    let receipt = save_dith_atomic(&path, &dith).expect("save_dith_atomic must succeed");
    assert!(receipt.bytes > 100);

    let loaded = load_project_staged(&path).expect("load_project_staged must succeed");
    assert_eq!(loaded.project.nle.image_effect_layers.len(), 1);
    let fx2 = &loaded.project.nle.image_effect_layers[0];
    assert_eq!(fx2.id, 4242);
    assert_eq!(fx2.kind, EffectKind::AdvancedGlitch);
    assert_eq!(fx2.animated_channels.iter().find(|c| c.path == "master_mix").unwrap().keys.len(), 2);

    let g2 = fx2.glitch_group.as_ref().expect("glitch_group must survive roundtrip");
    assert_eq!(g2.seed, group.seed);
    assert_eq!(g2.modules.len(), 2);
    // CRITICAL REGRESSION GUARD (Root-cause bug fixed in project_io.rs): all known glitch modules MUST stay enabled!
    assert!(g2.modules.iter().all(|m| m.enabled), "Known glitch modules were erroneously disabled on reload: {:?}", g2.modules);
    assert_eq!(g2.modules[0].id, "m_inj_rt");
    assert_eq!(g2.modules[0].fields.len(), 1);
    assert_eq!(g2.modules[0].fields[0].source_layer_id, 77);
    assert_eq!(g2.event_tracks.len(), 1);
    assert_eq!(g2.event_tracks[0].events[0].id, "ev_rt");
    assert_eq!(g2.failure_stages.len(), 1);
    assert_eq!(g2.macros.len(), 1);
    assert!((g2.macros[0].value - 0.72).abs() < 1e-6);

    // Frame output before vs after reload must be bit-for-bit identical!
    let src = fixture_coordinate_ramp_unit(48, 32);
    let mut ctx_before = GlitchExecContext { project_frame: 5, source_frame: 5, prefer_gpu: false, ..Default::default() };
    let mut ctx_after = GlitchExecContext { project_frame: 5, source_frame: 5, prefer_gpu: false, ..Default::default() };
    let (out_before, _) = execute_glitch_group_f32(&src, &group, &mut ctx_before);
    let (out_after, _) = execute_glitch_group_f32(&src, g2, &mut ctx_after);
    assert_eq!(out_before.rgba, out_after.rgba, "Rendered output changed after .dith save/reload!");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn glt_062_legacy_glitch_slice_compat_and_opt_in_undoable_upgrade() {
    let src = fixture_coordinate_ramp_unit(64, 48);
    let src_u8 = src.render_view_to_u8(OutputView::Combined, None);
    let cfg = RenderConfig::default();

    let mut legacy = EffectLayer::new(77, EffectKind::GlitchSlice);
    legacy.params.insert("slices".into(), 12.0);
    legacy.params.insert("max_offset".into(), 22.0);
    legacy.params.insert("rgb_split".into(), 4.0);
    legacy.params.insert("seed".into(), 123.0);
    let mut ch = AnimatedChannel {
        path: "max_offset".into(),
        enabled: true,
        ..Default::default()
    };
    ch.keys.push(CurveKey { frame: 0.0, value: 8.0, interp: KeyInterp::Linear, ..Default::default() });
    ch.keys.push(CurveKey { frame: 10.0, value: 24.0, interp: KeyInterp::Linear, ..Default::default() });
    legacy.animated_channels.push(ch);

    // 1. Legacy GlitchSlice output matches upgraded AdvancedGlitch(LegacySlice) bit-for-bit!
    let upgraded = upgrade_legacy_glitch_slice(&legacy).expect("upgrade_legacy_glitch_slice must succeed");
    assert_eq!(upgraded.kind, EffectKind::AdvancedGlitch);
    assert!(
        upgraded.animated_channels.iter().any(|c| c.path == "mod.mod_legacy_slice_01.max_offset"),
        "Upgrade must remap legacy animated_channels"
    );

    let rctx = RenderContext::for_frame(5, 30.0, 64, 48);
    let out_legacy = apply_effect_layers_v2(&src_u8, 64, 48, &rctx, true, &cfg, &[legacy.clone()], None, None);
    let out_upgraded = apply_effect_layers_v2(&src_u8, 64, 48, &rctx, true, &cfg, &[upgraded], None, None);
    assert_eq!(out_legacy, out_upgraded, "Legacy GlitchSlice and opt-in upgraded AdvancedGlitch must render bit-identically");

    // 2. Opt-in upgrade via FFI `ds_glitch_command_json("upgrade_glitch_slice")` is cleanly undoable via `ds_undo`!
    let eng_ptr = ds_engine_new();
    assert!(!eng_ptr.is_null());
    {
        let e = unsafe { &mut *eng_ptr };
        e.nle.image_effect_layers.push(legacy.clone());
    }
    let cmd = serde_json::json!({
        "op": "upgrade_glitch_slice",
        "scope": "image_legacy",
        "effect_id": 77
    })
    .to_string();
    let c_cmd = CString::new(cmd).unwrap();
    let resp = unsafe { take_ffi_json(ds_glitch_command_json(eng_ptr, c_cmd.as_ptr())) };
    assert_eq!(resp["ok"], serde_json::Value::Bool(true));
    {
        let e = unsafe { &*eng_ptr };
        assert_eq!(e.nle.image_effect_layers[0].kind, EffectKind::AdvancedGlitch);
    }

    // Undo restores exact original EffectKind::GlitchSlice!
    let undo_ptr = ds_undo(eng_ptr);
    let undo_lbl = unsafe { CStr::from_ptr(undo_ptr).to_string_lossy().into_owned() };
    ds_free_string(undo_ptr);
    assert!(!undo_lbl.is_empty(), "ds_undo must undo Upgrade Glitch Slice");
    {
        let e = unsafe { &*eng_ptr };
        assert_eq!(e.nle.image_effect_layers[0].kind, EffectKind::GlitchSlice, "Undo must restore EffectKind::GlitchSlice");
        assert!(e.nle.image_effect_layers[0].glitch_group.is_none());
    }
    ds_engine_free(eng_ptr);
}

#[test]
fn glt_063_unknown_version_and_future_module_preserved_with_warnings() {
    // 1. Project containing GlitchGroup.version = 99, a valid SignalInject module, AND a future unknown module
    let mut dith = DithProjectFile::default();
    let mut g = GlitchGroup {
        version: 99, // future GlitchGroup schema version
        timing_mode: TimingMode::Manual,
        modules: vec![GlitchModuleInstance::new("m_known", GlitchModuleKind::SignalInject)],
        ..Default::default()
    };
    g.modules[0].params.insert("emission_gain".into(), 2.0);
    dith.nle.image_effect_layers.push(make_glitch_effect_layer(501, "Future Glitch", g));

    let mut v = serde_json::to_value(&dith).unwrap();
    // Inject unknown future module directly into glitch_group.modules JSON array
    v["nle"]["image_effect_layers"][0]["glitch_group"]["modules"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": "m_future_v9",
            "name": "Quantum Hologram",
            "kind": "quantum_hologram_v9",
            "version": 9,
            "enabled": true,
            "params": { "flux_capacitor": 1.21 },
            "future_nested": { "eigenmodes": [1, 2, 3] }
        }));

    let raw_json = serde_json::to_string_pretty(&v).unwrap();
    let fake_dir = std::env::temp_dir();
    let fake_src = fake_dir.join("future_test.dith");
    let loaded = parse_project_str_staged(&raw_json, &fake_dir, &fake_src)
        .expect("Future glitch module & version must load cleanly with preservation + warnings");

    let g_loaded = loaded.project.nle.image_effect_layers[0]
        .glitch_group
        .as_ref()
        .expect("glitch_group must exist");
    assert_eq!(g_loaded.modules.len(), 2);
    // Known module remains active!
    assert_eq!(g_loaded.modules[0].kind, GlitchModuleKind::SignalInject);
    assert!(g_loaded.modules[0].enabled, "Known SignalInject must stay enabled alongside unknown module");

    // Unknown module is preserved as disabled Unknown placeholder with raw kind & JSON intact!
    let unk = &g_loaded.modules[1];
    assert_eq!(unk.kind, GlitchModuleKind::Unknown);
    assert!(!unk.enabled, "Unknown future module must be disabled as safe placeholder");
    assert_eq!(unk.unknown_kind_raw.as_deref(), Some("quantum_hologram_v9"));
    assert!(
        unk.unknown_raw_json
            .as_ref()
            .map(|jv| jv.to_string().contains("flux_capacitor"))
            .unwrap_or(false),
        "Unknown module raw JSON payload must be preserved: {:?}",
        unk.unknown_raw_json
    );

    // Explicit warnings in BOTH staged load AND validate_glitch_group
    let val_rep = validate_glitch_group(g_loaded);
    assert!(val_rep.ok);
    assert!(
        loaded.warnings.iter().any(|w| w.contains("quantum_hologram_v9") || w.contains("Unsupported")),
        "LoadedProject must warn on unknown future module, got: {:?}",
        loaded.warnings
    );
    assert!(
        val_rep.warnings.iter().any(|w| w.contains("version 99") || w.contains("schema")),
        "validate_glitch_group must warn on future GlitchGroup version 99, got: {:?}",
        val_rep.warnings
    );

    // Executing the loaded group skips disabled Unknown cleanly and runs known SignalInject without crashing!
    let black = fixture_black_opaque(32, 24);
    let (out, diag) = execute_glitch_group_f32(&black, g_loaded, &mut GlitchExecContext { prefer_gpu: false, ..Default::default() });
    assert!(out.signal.iter().any(|s| s[0] + s[1] + s[2] > 0.1));
    assert!(diag.modules.iter().any(|m| m.module_id == "m_known" && m.backend != "bypass"));

    // 2. Unsupported top-level .dith schema_version > DITH_SCHEMA_VERSION fails cleanly with explicit Err
    v["schema_version"] = serde_json::json!(99);
    let bad_schema_res = parse_project_str_staged(&serde_json::to_string(&v).unwrap(), &fake_dir, &fake_src);
    assert!(bad_schema_res.is_err(), "Unsupported top-level schema_version=99 must return explicit Err");
}

#[test]
fn glt_064_resource_caps_modules_tracks_events_regions_history_and_ram() {
    // 1. Exceeding MAX_GLITCH_MODULES rejected
    let g_mods = GlitchGroup {
        modules: (0..=MAX_GLITCH_MODULES)
            .map(|i| GlitchModuleInstance::new(format!("m_{i}"), GlitchModuleKind::Static))
            .collect(),
        ..Default::default()
    };
    assert!(!validate_glitch_group(&g_mods).ok, "Exceeding MAX_GLITCH_MODULES must be rejected");

    // 2. Exceeding MAX_GLITCH_EVENT_TRACKS rejected
    let g_trks = GlitchGroup {
        event_tracks: (0..=MAX_GLITCH_EVENT_TRACKS)
            .map(|i| make_event_track(&format!("t_{i}")))
            .collect(),
        ..Default::default()
    };
    assert!(!validate_glitch_group(&g_trks).ok, "Exceeding MAX_GLITCH_EVENT_TRACKS must be rejected");

    // 3. Exceeding MAX_GLITCH_EVENTS_PER_TRACK rejected
    let mut big_trk = make_event_track("t_big");
    big_trk.events = (0..=MAX_GLITCH_EVENTS_PER_TRACK)
        .map(|i| GlitchEvent { id: format!("e_{i}"), start_frame: i as i64, duration: 1, ..Default::default() })
        .collect();
    let g_evts = GlitchGroup { event_tracks: vec![big_trk], ..Default::default() };
    assert!(!validate_glitch_group(&g_evts).ok, "Exceeding MAX_GLITCH_EVENTS_PER_TRACK must be rejected");

    // 4. Region cap respected even when huge count requested
    let rm = build_region_map(
        128,
        128,
        &RegionLayoutParams {
            kind: RegionLayoutKind::Horizontal,
            count: 50_000,
            coverage: 0.5,
            seed: 1,
            ref_height: 128,
            ..Default::default()
        },
        None,
        None,
    );
    assert!(rm.regions.len() <= MAX_GLITCH_REGIONS, "Regions exceeded MAX_GLITCH_REGIONS");

    // 5. Delay cap warning for out-of-range delay > MAX_HISTORY_DELAY_FRAMES
    let mut m_del = GlitchModuleInstance::new("del_cap", GlitchModuleKind::ChannelDesync);
    m_del.params.insert("r_delay".into(), -((MAX_HISTORY_DELAY_FRAMES as f32) + 50.0));
    let g_del = GlitchGroup { modules: vec![m_del], ..Default::default() };
    let rep_del = validate_glitch_group(&g_del);
    assert!(rep_del.warnings.iter().any(|w| w.contains("delay") || w.contains("clamped")));

    // 6. LayerHistoryStore memory budget enforcement caps RAM cleanly
    let mut store = LayerHistoryStore::with_budget(2 * 1024 * 1024); // 2 MiB budget
    let st = store.get_or_create(1);
    for i in 0..16u32 {
        st.ring.push_back((i, 0.0, vec![i as u8; 512 * 1024])); // 8 MiB pushed
    }
    store.enforce_budget();
    assert!(
        store.total_bytes() <= 2 * 1024 * 1024,
        "LayerHistoryStore must enforce 2 MiB RAM cap, got {} bytes",
        store.total_bytes()
    );

    // 7. Bounded packet-loss simulation even at frame 1,000,000 (never hangs / never loops 1M times!)
    let m_pl = GlitchModuleInstance::new("pl_1m", GlitchModuleKind::PacketLoss);
    let t0 = Instant::now();
    let grid = simulate_packet_loss_to_frame(16, 16, 1_000_000, 42, &m_pl, false);
    assert_eq!(grid.last_frame, 1_000_000);
    assert!(t0.elapsed().as_millis() < 500, "Packet loss sim at frame 1,000,000 must stay bounded & fast");
}

#[test]
fn glt_065_export_alpha_and_hdr_f32_openexr_roundtrip() {
    let hdr = fixture_hdr_patch(48, 24);

    let mut inj = GlitchModuleInstance::new("exr_inj", GlitchModuleKind::SignalInject);
    inj.string_params.insert("distribution".into(), "fixed".into());
    inj.params.insert("band_count".into(), 1.0);
    inj.params.insert("center_y".into(), 0.5);
    inj.params.insert("min_thickness".into(), 120.0);
    inj.params.insert("max_thickness".into(), 160.0);
    inj.params.insert("emission_gain".into(), 3.5);

    let mut ov = GlitchModuleInstance::new("exr_ov", GlitchModuleKind::Overload);
    ov.string_params.insert("target".into(), "combined".into());
    ov.string_params.insert("shaper".into(), "none".into());
    ov.params.insert("coverage".into(), 1.0);
    ov.params.insert("severity".into(), 0.25);
    ov.params.insert("gain".into(), 1.1);
    ov.params.insert("rail".into(), 16.0);

    let group = GlitchGroup {
        timing_mode: TimingMode::Manual,
        modules: vec![inj, ov],
        ..Default::default()
    };

    // Pass through high-precision apply_effect_layer_f32
    let mut flat = Vec::with_capacity(hdr.rgba.len() * 4);
    for p in &hdr.rgba {
        flat.extend_from_slice(p);
    }
    let surf = ImageSurface {
        width: hdr.width,
        height: hdr.height,
        rgba_f32: flat,
        emission_f32: None,
        precision: SurfacePrecision::F32Linear,
        transfer: TransferFunctionKind::Linear,
        alpha: AlphaPolicy::Premultiplied,
    };
    let layer = make_glitch_effect_layer(65, "HDR EXR Export", group);
    let processed = apply_effect_layer_f32(&surf, &layer, None);

    // Pure-Rust OpenEXR 2.0 f32 encode -> decode roundtrip!
    let exr_bytes = encode_exr_rgba_f32(&processed.rgba_f32, processed.width, processed.height)
        .expect("encode_exr_rgba_f32 must succeed");
    let (decoded, dw, dh) = decode_exr_rgba_f32(&exr_bytes).expect("decode_exr_rgba_f32 must succeed");
    assert_eq!((dw, dh), (hdr.width, hdr.height));
    assert_eq!(decoded.len(), processed.rgba_f32.len());

    // Exact float preservation through EXR + verify HDR > 1.0 AND alpha semantics (0.0 / 0.5 / 1.0)!
    let max_diff = decoded
        .iter()
        .zip(processed.rgba_f32.iter())
        .fold(0.0f32, |m, (&a, &b)| m.max((a - b).abs()));
    assert!(max_diff < 1e-6, "OpenEXR f32 roundtrip lost precision: max_diff={max_diff}");

    let max_hdr = decoded.chunks_exact(4).fold(0.0f32, |m, p| m.max(p[0]).max(p[1]).max(p[2]));
    assert!(max_hdr > 10.0, "OpenEXR export must preserve over-range HDR > 10.0, got {max_hdr}");

    // Check alpha bands on leftmost column (x=0): y=2 -> alpha 1.0, y=12 -> alpha 0.5, y=20 -> alpha 0.0 (outside band)
    let a_top = decoded[((2 * dw) * 4 + 3) as usize];
    let a_bot = decoded[((22 * dw) * 4 + 3) as usize];
    assert!((a_top - 1.0).abs() < 1e-4, "Top alpha band expected 1.0, got {a_top}");
    assert!(a_bot < 0.05, "Bottom transparent band expected ~0.0, got {a_bot}");
}

#[test]
fn glt_066_flash_analysis_full_duration_detects_late_only_flashing() {
    // 120-frame sequence @ 30 fps (4.0 seconds):
    //   frames 0..=80   : calm constant luma 0.25
    //   frames 81..=110 : intense alternating flashing (0.02 <-> 0.95 every 2 frames -> 7+ flashes/sec!)
    //   frames 111..120 : calm 0.25
    let mut lumas = vec![0.25f32; 120];
    for f in 81..=110 {
        lumas[f] = if (f / 2) % 2 == 0 { 0.02 } else { 0.95 };
    }

    // Partial check of only first 60 frames misses the late flashing AND explicitly flags not full-duration!
    let rep_partial = analyze_photosensitivity_lumas(&lumas[..60], 30.0, Some(120));
    assert!(
        rep_partial.note.to_lowercase().contains("not full-duration")
            || rep_partial.note.to_lowercase().contains("partial")
            || rep_partial.note.contains("60/120"),
        "Partial flash scan must explicitly warn it did not cover full duration: {}",
        rep_partial.note
    );

    // Full-duration scan detects late-only flashing violation (> 3 flashes/sec)!
    let rep_full = analyze_photosensitivity_lumas(&lumas, 30.0, Some(120));
    assert!(!rep_full.safe, "Full-duration scan MUST flag late-only flashing as unsafe: {:?}", rep_full);
    assert!(
        rep_full.max_flashes_per_sec > 3,
        "Expected > 3 flashes/sec in late window, got {}",
        rep_full.max_flashes_per_sec
    );
    assert!(rep_full.peak_luma_delta > 0.8);

    // Smooth monotonic ramp passes flash safety cleanly
    let smooth: Vec<f32> = (0..120).map(|i| i as f32 / 119.0).collect();
    let rep_smooth = analyze_photosensitivity_lumas(&smooth, 30.0, Some(120));
    assert!(rep_smooth.safe, "Smooth ramp must pass WCAG flash check: {:?}", rep_smooth);
    assert_eq!(rep_smooth.max_flashes_per_sec, 0);
}

// ============================================================================
// §19.4 Hardware Benchmark (GLT-080) & Codec Lab Verification (GLT-084)
// ============================================================================

#[test]
fn glt_080_performance_cpu_gpu_benchmark() {
    let gpu = glitch_gpu_status();
    println!(
        "\n[GLT-080] Hardware GPU status: available={}, adapter='{}', backend='{}'",
        gpu.available, gpu.adapter_name, gpu.backend
    );
    assert!(
        gpu.available,
        "GLT-080 requires active RTX 3050 Vulkan GPU; got unavailable ({} / {})",
        gpu.adapter_name, gpu.backend
    );

    // Individual GPU-accelerated modules configured on eligible GPU paths
    let mut m_inj = GlitchModuleInstance::new("bench_inj", GlitchModuleKind::SignalInject);
    m_inj.params.insert("emission_gain".into(), 2.5);

    let mut m_cd = GlitchModuleInstance::new("bench_cd", GlitchModuleKind::ChannelDesync);
    m_cd.params.insert("coverage".into(), 1.0);
    m_cd.params.insert("r_dx".into(), 6.0);
    m_cd.params.insert("b_dx".into(), -6.0);

    let mut m_ov = GlitchModuleInstance::new("bench_ov", GlitchModuleKind::Overload);
    m_ov.string_params.insert("target".into(), "combined".into());
    m_ov.string_params.insert("shaper".into(), "soft_clip".into());
    m_ov.params.insert("coverage".into(), 1.0);
    m_ov.params.insert("severity".into(), 0.75);
    m_ov.params.insert("gain".into(), 2.5);

    let mut m_sg = GlitchModuleInstance::new("bench_sg", GlitchModuleKind::SourceGate);
    m_sg.params.insert("visibility".into(), 0.0);

    let mut m_st = GlitchModuleInstance::new("bench_st", GlitchModuleKind::Static);
    m_st.string_params.insert("mode".into(), "clustered_speckle".into());
    m_st.params.insert("density".into(), 0.25);
    m_st.params.insert("amplitude".into(), 0.45);
    m_st.params.insert("impulse_tail".into(), 0.0);

    let single_modules: [(&str, GlitchGroup); 5] = [
        ("SignalInject", GlitchGroup { timing_mode: TimingMode::Manual, modules: vec![m_inj], ..Default::default() }),
        ("ChannelDesync", GlitchGroup { timing_mode: TimingMode::Manual, modules: vec![m_cd], ..Default::default() }),
        ("Overload", GlitchGroup { timing_mode: TimingMode::Manual, modules: vec![m_ov], ..Default::default() }),
        ("SourceGate", GlitchGroup { timing_mode: TimingMode::Manual, modules: vec![m_sg], ..Default::default() }),
        ("Static", GlitchGroup { timing_mode: TimingMode::Manual, modules: vec![m_st], ..Default::default() }),
    ];

    let preset_a = find_glitch_preset("cybernetic_interference").expect("Preset A missing");
    let preset_b = find_glitch_preset("neural_overload").expect("Preset B missing");
    let preset_c = find_glitch_preset("optical_implant_failure").expect("Preset C missing");
    let presets = [
        ("Preset A (Cybernetic Interference)", preset_a.group, preset_a.preview_frames[1]),
        ("Preset B (Neural Overload)", preset_b.group, preset_b.preview_frames[1]),
        ("Preset C (Optical Implant Failure)", preset_c.group, preset_c.preview_frames[1]),
    ];

    // Warm up GPU pipelines once at small size so shader compilation is excluded from steady-state timings
    {
        let warm = fixture_reference_style(128, 72);
        for (_, g) in &single_modules {
            let _ = execute_glitch_group_f32(&warm, g, &mut GlitchExecContext { prefer_gpu: true, ..Default::default() });
        }
    }

    println!("[GLT-080] Resolution | Workload                              | CPU (ms) | GPU (ms) | Module Backends (GPU run)");
    println!("[GLT-080] -----------+---------------------------------------+----------+----------+--------------------------");

    // Scope each resolution block so 4K buffers are dropped promptly (respects 7.1 GiB host RAM!)
    for &(label, w, h) in &[("720p", 1280u32, 720u32), ("1080p", 1920, 1080), ("4K", 3840, 2160)] {
        let src = fixture_reference_style(w, h);

        for (name, g) in &single_modules {
            let t_cpu = Instant::now();
            let (out_cpu, d_cpu) = execute_glitch_group_f32(
                &src,
                g,
                &mut GlitchExecContext { project_frame: 12, source_frame: 12, prefer_gpu: false, ..Default::default() },
            );
            let cpu_ms = t_cpu.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(d_cpu.modules[0].backend, "cpu", "{name} CPU run must use cpu backend");
            drop(out_cpu);

            let t_gpu = Instant::now();
            let (out_gpu, d_gpu) = execute_glitch_group_f32(
                &src,
                g,
                &mut GlitchExecContext { project_frame: 12, source_frame: 12, prefer_gpu: true, ..Default::default() },
            );
            let gpu_ms = t_gpu.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(
                d_gpu.modules[0].backend, "gpu",
                "{name} @ {label} must execute on real RTX 3050 GPU backend (got '{}')",
                d_gpu.modules[0].backend
            );
            drop(out_gpu);

            println!(
                "[GLT-080] {:<10} | {:<37} | {:>8.2} | {:>8.2} | {}",
                label, name, cpu_ms, gpu_ms, d_gpu.modules[0].backend
            );
        }

        for (pname, pg, pframe) in &presets {
            let t_cpu = Instant::now();
            let (out_cpu, _d_cpu) = execute_glitch_group_f32(
                &src,
                pg,
                &mut GlitchExecContext { project_frame: *pframe, source_frame: *pframe, prefer_gpu: false, ..Default::default() },
            );
            let cpu_ms = t_cpu.elapsed().as_secs_f64() * 1000.0;
            drop(out_cpu);

            let t_gpu = Instant::now();
            let (out_gpu, d_gpu) = execute_glitch_group_f32(
                &src,
                pg,
                &mut GlitchExecContext { project_frame: *pframe, source_frame: *pframe, prefer_gpu: true, ..Default::default() },
            );
            let gpu_ms = t_gpu.elapsed().as_secs_f64() * 1000.0;
            assert!(out_gpu.rgba.len() == (w * h) as usize);
            drop(out_gpu);

            let backends: Vec<String> = d_gpu
                .modules
                .iter()
                .map(|m| format!("{}:{}", m.kind, m.backend))
                .collect();
            println!(
                "[GLT-080] {:<10} | {:<37} | {:>8.2} | {:>8.2} | {}",
                label,
                pname,
                cpu_ms,
                gpu_ms,
                backends.join(", ")
            );
        }
    }
}

#[test]
fn glt_084_codec_lab_immutability_and_errors() {
    let dir = unique_temp_dir("glt084");
    let valid_mp4 = dir.join("source_valid.mp4");
    let corrupt_mp4 = dir.join("corrupt_input.mp4");
    let out_ok = dir.join("codec_out_ok.mp4");
    let out_bad = dir.join("codec_out_bad.mp4");

    // 1. Generate a small valid synthetic MP4 using local ffmpeg
    let ff_status = Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x120:rate=24:duration=1.2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            valid_mp4.to_str().unwrap(),
        ])
        .status()
        .expect("ffmpeg must be available on host for GLT-084");
    assert!(ff_status.success(), "Synthetic ffmpeg MP4 creation failed");

    let orig_bytes = fs::read(&valid_mp4).expect("read original MP4");
    assert!(orig_bytes.len() > 1000);

    // 2. Reject unsupported codec (`h265_bogus`)
    let err_codec = run_offline_codec_experiment(&valid_mp4, &out_bad, "h265_bogus", "bit_flip_payload", 0.02, 2.0);
    assert!(err_codec.is_err(), "Unsupported codec 'h265_bogus' MUST be rejected");
    assert!(!out_bad.exists(), "Failed codec run must not leave output file");

    // 3. Reject unsupported corrupt_mode
    let err_mode = run_offline_codec_experiment(&valid_mp4, &out_bad, "mpeg4", "totally_bogus_mode", 0.02, 2.0);
    assert!(err_mode.is_err(), "Unsupported corrupt_mode MUST be rejected");

    // 4. Reject overwriting original input path (same raw path)
    let err_overwrite = run_offline_codec_experiment(&valid_mp4, &valid_mp4, "mpeg4", "bit_flip_payload", 0.02, 2.0);
    assert!(err_overwrite.is_err(), "Overwriting input path MUST be rejected");

    // 5. Reject corrupt / non-media file with Err (NEVER false success!)
    let corrupt_bytes = b"NOT_A_VALID_VIDEO_FILE_0123456789_CORRUPT_HEADER".to_vec();
    fs::write(&corrupt_mp4, &corrupt_bytes).unwrap();
    let err_corrupt = run_offline_codec_experiment(&corrupt_mp4, &out_bad, "mpeg4", "bit_flip_payload", 0.02, 2.0);
    assert!(err_corrupt.is_err(), "Corrupt non-media file MUST return Err (never false success!)");
    assert!(!out_bad.exists(), "Corrupt input failure must not create output file");
    assert_eq!(fs::read(&corrupt_mp4).unwrap(), corrupt_bytes, "Corrupt input file must remain unmodified");

    // 6. Valid synthetic MP4 succeeds & leaves original 100% bit-for-bit immutable!
    let rep = run_offline_codec_experiment(&valid_mp4, &out_ok, "mpeg4", "bit_flip_payload", 0.01, 2.0)
        .expect("Valid synthetic MP4 Codec Lab experiment must succeed");
    assert!(rep.ok, "Report must indicate ok=true");
    assert!(rep.frames_decoded > 0, "Report must decode >0 frames, got {}", rep.frames_decoded);
    assert!(out_ok.exists() && fs::metadata(&out_ok).unwrap().len() > 500);

    // Byte-for-byte immutability proof on original source file!
    let orig_bytes_after = fs::read(&valid_mp4).expect("re-read original MP4");
    assert_eq!(orig_bytes, orig_bytes_after, "Codec Lab MUST NEVER modify original source file!");

    let _ = fs::remove_dir_all(&dir);
}
