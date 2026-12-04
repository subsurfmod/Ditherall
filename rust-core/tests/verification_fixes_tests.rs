use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::path::PathBuf;

use dither_core::animation::{
    eval_channel, eval_curve_value_ex, validate_seamless_loop, AnimatedChannel, CurveKey,
    FCurveModifier, FCurveModifierKind, KeyInterp, LoopCertification, RepeatMode,
};
use dither_core::config::{Algorithm, RenderConfig};
use dither_core::export_queue::{verify_png_sequence, verify_webp_riff};
use dither_core::ffi::{
    ds_animation_command_json, ds_composition_command_json, ds_engine_free, ds_engine_new,
    ds_free_string, ds_get_nle_json, ds_get_status_json, ds_load_image, ds_load_project_dith,
    ds_new_project_from_template, ds_save_project_dith, ds_scan_recovery_json, ds_set_nle_json,
    ds_set_preferences_json, ds_validate_loop_json, ds_write_autosave_snapshot,
};
use dither_core::nle::{apply_effect_layers_v2, BlendMode, EffectKind, EffectLayer};
use dither_core::render_core::RenderContext;

fn take_json(ptr: *mut std::os::raw::c_char) -> serde_json::Value {
    assert!(!ptr.is_null());
    let s = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
    ds_free_string(ptr);
    serde_json::from_str(&s).unwrap_or_else(|e| panic!("Invalid JSON '{s}': {e}"))
}

fn cstr(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn make_temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!("undithered_{tag}_{nanos}"));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_test_png(path: &std::path::Path, w: u32, h: u32, seed: u8) {
    let mut img = image::RgbaImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let r = ((x * 255 / w.max(1)) as u8).wrapping_add(seed);
            let g = ((y * 255 / h.max(1)) as u8).wrapping_add(seed / 2);
            let b = (((x + y) * 127 / (w + h).max(1)) as u8).wrapping_add(seed);
            img.put_pixel(x, y, image::Rgba([r, g, b, 255]));
        }
    }
    img.save(path).unwrap();
}

static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn s04_001_002_import_isolation_and_direct_import_recovery() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = make_temp_dir("s04_001_002");
    std::env::set_var("XDG_CONFIG_HOME", tmp.join("cfg"));
    std::env::set_var("XDG_STATE_HOME", tmp.join("state"));

    let img1 = tmp.join("first_art.png");
    let img2 = tmp.join("second_art.png");
    write_test_png(&img1, 64, 48, 10);
    write_test_png(&img2, 64, 48, 140);

    let eng = ds_engine_new();
    let p1 = cstr(&img1.display().to_string());
    assert_eq!(ds_load_image(eng, p1.as_ptr()), 1);

    // S04-002: Direct image import MUST have non-empty project_id and write recoverable snapshots!
    let st = take_json(ds_get_status_json(eng));
    let pid = st["project_id"].as_str().unwrap_or("");
    assert!(!pid.is_empty(), "S04-002: direct import must assign non-empty project_id");

    let snap = take_json(ds_write_autosave_snapshot(eng, cstr("image").as_ptr()));
    assert_eq!(snap["ok"], true, "autosave snapshot must succeed after direct import");

    // A fresh engine (simulating crash restart) MUST discover that direct-import recovery session!
    let eng2 = ds_engine_new();
    let rec = take_json(ds_scan_recovery_json(eng2));
    let arr = rec.as_array().unwrap();
    assert!(
        arr.iter().any(|r| r["project_id"].as_str() == Some(pid)),
        "S04-002: fresh engine must discover direct-import recovery session (found: {rec})"
    );
    ds_engine_free(eng2);

    // S04-001: Send comp1 to Video sequence, then open img2 -> comp1 must NOT be overwritten!
    let nle_before = take_json(ds_get_nle_json(eng));
    let comp1_id = nle_before["active_comp_id"].as_str().unwrap().to_string();
    let add_res = take_json(ds_composition_command_json(
        eng,
        cstr(&serde_json::json!({
            "op": "add_to_sequence", "comp_id": comp1_id, "source_mode": "editable",
            "track_idx": 0, "timeline_start": 0, "duration_frames": 60
        }).to_string()).as_ptr(),
    ));
    assert_eq!(add_res["ok"], true);

    let p2 = cstr(&img2.display().to_string());
    assert_eq!(ds_load_image(eng, p2.as_ptr()), 1);
    let nle_after = take_json(ds_get_nle_json(eng));
    let comps = nle_after["compositions"].as_array().unwrap();
    assert!(comps.len() >= 2, "S04-001: opening second image must preserve first composition");
    let orig_comp = comps.iter().find(|c| c["comp_id"].as_str() == Some(&comp1_id)).unwrap();
    let orig_layer_path = orig_comp["layers"][0]["content"]["path"].as_str().unwrap_or("");
    assert!(
        orig_layer_path.ends_with("first_art.png"),
        "S04-001: linked first composition was overwritten with '{orig_layer_path}'"
    );

    ds_engine_free(eng);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn s04_012_013_015_017_atomic_save_graph_validation_prefs_and_retention() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = make_temp_dir("s04_persist");
    std::env::set_var("XDG_CONFIG_HOME", tmp.join("cfg"));
    std::env::set_var("XDG_STATE_HOME", tmp.join("state"));

    let img = tmp.join("pic.png");
    write_test_png(&img, 48, 32, 33);

    let eng = ds_engine_new();
    assert_eq!(ds_load_image(eng, cstr(&img.display().to_string()).as_ptr()), 1);

    let base_path = tmp.join("baseline.dith");
    let sv = take_json(ds_save_project_dith(eng, cstr(&base_path.display().to_string()).as_ptr(), cstr("image").as_ptr()));
    assert_eq!(sv["ok"], true);
    assert_eq!(take_json(ds_get_status_json(eng))["title"], "baseline");

    // S04-012: Failed Save As MUST NOT mutate live title or path!
    let bad_dest = tmp.join("pic.png").join("child.dith"); // parent is a regular file -> guaranteed error
    let fail_sv = take_json(ds_save_project_dith(eng, cstr(&bad_dest.display().to_string()).as_ptr(), cstr("image").as_ptr()));
    assert_eq!(fail_sv["ok"], false);
    let st_after = take_json(ds_get_status_json(eng));
    assert_eq!(st_after["title"], "baseline", "S04-012: failed Save As mutated live title!");
    assert_eq!(st_after["project_path"].as_str().unwrap(), base_path.display().to_string());

    // S04-013: Dangling active_comp_id MUST be rejected atomically!
    let mut bad_manifest: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&base_path).unwrap()).unwrap();
    bad_manifest["nle"]["active_comp_id"] = serde_json::json!("no-such-comp");
    let bad_comp_path = tmp.join("dangling_comp.dith");
    std::fs::write(&bad_comp_path, serde_json::to_vec_pretty(&bad_manifest).unwrap()).unwrap();
    let load_bad = take_json(ds_load_project_dith(eng, cstr(&bad_comp_path.display().to_string()).as_ptr()));
    assert_eq!(load_bad["ok"], false, "S04-013: dangling active_comp_id must be rejected");

    // SAVE-05: Unknown future effect preserved as disabled placeholder with warning!
    let mut future_fx: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&base_path).unwrap()).unwrap();
    future_fx["nle"]["effect_layers"] = serde_json::json!([{
        "id": 999, "name": "Quantum", "kind": "QuantumWarp9000", "enabled": true, "opacity": 1.0, "blend_mode": "Normal"
    }]);
    let fut_path = tmp.join("future_fx.dith");
    std::fs::write(&fut_path, serde_json::to_vec_pretty(&future_fx).unwrap()).unwrap();
    let load_fut = take_json(ds_load_project_dith(eng, cstr(&fut_path.display().to_string()).as_ptr()));
    assert_eq!(load_fut["ok"], true, "SAVE-05: unknown future effect must load safely: {load_fut}");
    assert!(!load_fut["warnings"].as_array().unwrap().is_empty());
    let nle_fut = take_json(ds_get_nle_json(eng));
    assert_eq!(nle_fut["effect_layers"][0]["kind"], "Unknown");
    assert_eq!(nle_fut["effect_layers"][0]["enabled"], false);
    assert_eq!(nle_fut["effect_layers"][0]["unknown_kind"], "QuantumWarp9000");

    // S04-015: Invalid FPS rational "0/0" MUST be rejected!
    let bad_prefs = take_json(ds_set_preferences_json(
        eng,
        cstr(&serde_json::json!({"editor": {"default_fps_rational": "0/0"}}).to_string()).as_ptr(),
    ));
    assert_eq!(bad_prefs["ok"], false, "S04-015: 0/0 FPS rational must be rejected");

    // S04-017: retention_count = 2 keeps EXACTLY 2 snapshot files on disk!
    let ok_prefs = take_json(ds_set_preferences_json(
        eng,
        cstr(&serde_json::json!({
            "editor": {"default_fps_rational": "24000/1001"},
            "recovery": {"retention_count": 2, "autosave_enabled": true}
        }).to_string()).as_ptr(),
    ));
    assert_eq!(ok_prefs["ok"], true);
    let mut last_snap_dir = None;
    for _ in 0..4 {
        let s = take_json(ds_write_autosave_snapshot(eng, cstr("image").as_ptr()));
        assert_eq!(s["ok"], true);
        last_snap_dir = Some(PathBuf::from(s["path"].as_str().unwrap()).parent().unwrap().to_path_buf());
    }
    let dith_count = std::fs::read_dir(last_snap_dir.unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("dith"))
        .count();
    assert_eq!(dith_count, 2, "S04-017: retention_count=2 must keep exactly 2 snapshots");

    ds_engine_free(eng);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn s04_016_018_webp_png_verification_and_blend_modes() {
    let tmp = make_temp_dir("s04_verify");

    // Build minimal valid RIFF WEBP with VP8X (160x120 alpha), ANIM (loop=0), and 3 ANMF frames (33+34+33=100ms)
    let mut body = Vec::new();
    body.extend_from_slice(b"WEBP");
    // VP8X (10 bytes)
    body.extend_from_slice(b"VP8X");
    body.extend_from_slice(&10u32.to_le_bytes());
    let w1 = 159u32; // 160 - 1
    let h1 = 119u32; // 120 - 1
    body.extend_from_slice(&[
        0x12, 0, 0, 0, // alpha + anim flags
        (w1 & 0xFF) as u8, ((w1 >> 8) & 0xFF) as u8, ((w1 >> 16) & 0xFF) as u8,
        (h1 & 0xFF) as u8, ((h1 >> 8) & 0xFF) as u8, ((h1 >> 16) & 0xFF) as u8,
    ]);
    // ANIM (6 bytes)
    body.extend_from_slice(b"ANIM");
    body.extend_from_slice(&6u32.to_le_bytes());
    body.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    for dur in [33u32, 34, 33] {
        body.extend_from_slice(b"ANMF");
        body.extend_from_slice(&16u32.to_le_bytes());
        let mut anmf = [0u8; 16];
        anmf[12] = (dur & 0xFF) as u8;
        anmf[13] = ((dur >> 8) & 0xFF) as u8;
        anmf[14] = ((dur >> 16) & 0xFF) as u8;
        body.extend_from_slice(&anmf);
    }
    let mut riff = Vec::new();
    riff.extend_from_slice(b"RIFF");
    riff.extend_from_slice(&(body.len() as u32).to_le_bytes());
    riff.extend_from_slice(&body);
    let webp_path = tmp.join("anim.webp");
    std::fs::write(&webp_path, &riff).unwrap();

    let v = verify_webp_riff(&webp_path.display().to_string());
    assert!(v.verified, "S04-016: valid RIFF animated WebP must verify");
    assert_eq!((v.width, v.height, v.frame_count), (160, 120, 3));
    assert!((v.duration_sec - 0.100).abs() < 1e-4);

    // Invalid WebP MUST NOT report verified:true!
    let bad_webp = tmp.join("bad.webp");
    std::fs::write(&bad_webp, b"NOT_WEBP").unwrap();
    let bv = verify_webp_riff(&bad_webp.display().to_string());
    assert!(!bv.verified);
    assert_eq!(bv.status, "verification_unavailable");

    // PNG sequence verifier (S04-016)
    let seq_dir = tmp.join("png_seq");
    std::fs::create_dir_all(&seq_dir).unwrap();
    for i in 0..4 {
        write_test_png(&seq_dir.join(format!("frame_{i:06}.png")), 32, 24, i as u8 * 30);
    }
    let pv = verify_png_sequence(&seq_dir.display().to_string(), 4, 30.0);
    assert!(pv.verified);
    assert_eq!((pv.width, pv.height, pv.frame_count), (32, 24, 4));

    // S04-018: All 5 newly added BlendModes parse and render cleanly
    let src: Vec<u8> = (0..(32 * 24 * 4)).map(|i| (i * 17 % 251) as u8).collect();
    for name in ["Subtract", "SoftLight", "HardLight", "ColorDodge", "ColorBurn"] {
        let bm: BlendMode = serde_json::from_str(&format!("\"{name}\"")).unwrap();
        let mut l = EffectLayer::new(1, EffectKind::ColorGrade);
        l.blend_mode = bm;
        l.params.insert("contrast".into(), 0.4);
        let out = apply_effect_layers_v2(&src, 32, 24, &RenderContext::for_frame(0, 30.0, 32, 24), false, &RenderConfig::default(), &[l], None, None);
        assert_eq!(out.len(), src.len());
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn a01_to_a18_phase_drivers_fcurve_modifiers_path_validation_and_loops() {
    let w = 64u32;
    let h = 48u32;
    let mut src = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let o = ((y * w + x) * 4) as usize;
            src[o] = (x * 255 / w) as u8;
            src[o + 1] = (y * 255 / h) as u8;
            src[o + 2] = ((x + y) * 127 / (w + h)) as u8;
            src[o + 3] = 255;
        }
    }
    let ctx0 = RenderContext::for_frame(0, 30.0, w, h);

    // A05: ModulationWave manual `phase_turns` moves bands on a still frame AND wraps at 1.0 turn!
    let mut mw0 = EffectLayer::new(1, EffectKind::ModulationWave);
    mw0.params.insert("phase_turns".into(), 0.0);
    let mut mw_q = mw0.clone();
    mw_q.params.insert("phase_turns".into(), 0.25);
    let mut mw_1 = mw0.clone();
    mw_1.params.insert("phase_turns".into(), 1.0);
    let r0 = apply_effect_layers_v2(&src, w, h, &ctx0, false, &RenderConfig::default(), &[mw0], None, None);
    let rq = apply_effect_layers_v2(&src, w, h, &ctx0, false, &RenderConfig::default(), &[mw_q], None, None);
    let r1 = apply_effect_layers_v2(&src, w, h, &ctx0, false, &RenderConfig::default(), &[mw_1], None, None);
    assert_ne!(r0, rq, "A05: ModulationWave manual phase_turns=0.25 must shift bands on still frame");
    assert_eq!(r0, r1, "A05: ModulationWave full turn (1.0) must match 0.0");

    // A04: Dither Engine RuttEtraScanline manual `phase_turns` shifts scanline origins on a still frame!
    let mut re0 = EffectLayer::new(2, EffectKind::Dither);
    re0.dither_config.as_mut().unwrap().dither.algorithm = Algorithm::RuttEtraScanline;
    re0.dither_config.as_mut().unwrap().dither.phase_turns = 0.0;
    let mut req = re0.clone();
    req.dither_config.as_mut().unwrap().dither.phase_turns = 0.5;
    let ro0 = apply_effect_layers_v2(&src, w, h, &ctx0, false, &RenderConfig::default(), &[re0], None, None);
    let roq = apply_effect_layers_v2(&src, w, h, &ctx0, false, &RenderConfig::default(), &[req], None, None);
    assert_ne!(ro0, roq, "A04: Dither/RuttEtraScanline manual phase_turns must shift scanlines on still frame");

    // A10 & A11: F-Curve Modifiers (Cycles, Stepped, Generator, Limits, Mute, Influence, Restrict)
    let keys = vec![
        CurveKey { frame: 0.0, value: 0.0, interp: KeyInterp::Linear, ..CurveKey::default() },
        CurveKey { frame: 10.0, value: 10.0, interp: KeyInterp::Linear, ..CurveKey::default() },
    ];
    assert!((eval_curve_value_ex(&keys, RepeatMode::CycleOffset, RepeatMode::CycleOffset, 0, 0, 25.0).unwrap() - 25.0).abs() < 1e-6);
    assert!((eval_curve_value_ex(&keys, RepeatMode::PingPong, RepeatMode::PingPong, 0, 0, 14.0).unwrap() - 6.0).abs() < 1e-6);
    assert!((eval_curve_value_ex(&keys, RepeatMode::Cycle, RepeatMode::Cycle, 1, 1, 25.0).unwrap() - 10.0).abs() < 1e-6);

    let ch = AnimatedChannel {
        path: "opacity".into(),
        modifiers: vec![
            FCurveModifier {
                enabled: true,
                influence: 0.5,
                restrict_start: Some(5.0),
                restrict_end: Some(20.0),
                kind: FCurveModifierKind::Generator { c0: 2.0, c1: 0.0, c2: 0.0, additive: true },
            },
            FCurveModifier {
                enabled: false, // muted!
                influence: 1.0,
                restrict_start: None,
                restrict_end: None,
                kind: FCurveModifierKind::Generator { c0: 100.0, c1: 0.0, c2: 0.0, additive: true },
            },
            FCurveModifier {
                enabled: true,
                influence: 1.0,
                restrict_start: None,
                restrict_end: None,
                kind: FCurveModifierKind::Limits { use_min: true, min_val: 0.0, use_max: true, max_val: 1.5 },
            },
        ],
        ..AnimatedChannel::default()
    };
    let empty = HashMap::new();
    // Frame 2 is outside [5..20], so Generator doesn't apply -> stays base=0.5
    assert!((eval_channel(&ch, 0.5, 2, 30.0, 42, None, &empty) - 0.5).abs() < 1e-6);
    // Frame 10 is inside [5..20]: 0.5 + 2.0*0.5 = 1.5 (muted +100 ignored; Limits max=1.5)
    assert!((eval_channel(&ch, 0.5, 10, 30.0, 42, None, &empty) - 1.5).abs() < 1e-6);

    // A12: Non-periodic noise modifier MUST NOT receive ExactSeamless certification!
    let mut cg_np = EffectLayer::new(3, EffectKind::ColorGrade);
    cg_np.animated_channels.push(AnimatedChannel {
        path: "exposure".into(),
        modifiers: vec![FCurveModifier {
            enabled: true,
            influence: 1.0,
            restrict_start: None,
            restrict_end: None,
            kind: FCurveModifierKind::Noise {
                seed: 7, scale_frames: 6.0, strength: 0.5, offset: 0.0, octaves: 2,
                periodic: false, period_frames: 30, additive: true,
            },
        }],
        ..AnimatedChannel::default()
    });
    let rep_np = validate_seamless_loop(&src, w, h, 30.0, 30, &RenderConfig::default(), &[cg_np], None);
    assert_eq!(rep_np.certification, LoopCertification::NotCertified, "A12: non-periodic noise must not be certified");

    // A06 / A13 / A15 / A16 / A17: Authoritative FFI `ds_animation_command_json`
    let eng = ds_engine_new();
    let mut nle_v = take_json(ds_get_nle_json(eng));
    let mut cg = EffectLayer::new(401, EffectKind::ColorGrade);
    cg.params.insert("saturation".into(), 0.2);
    nle_v["effect_layers"] = serde_json::json!([cg]);
    assert_eq!(ds_set_nle_json(eng, cstr(&nle_v.to_string()).as_ptr()), 1);

    // Wrong path `hue` on ColorGrade MUST be rejected!
    let bad_path = take_json(ds_animation_command_json(
        eng,
        cstr(&serde_json::json!({
            "op": "set_channel", "scope": "master", "owner_id": 0, "effect_id": 401,
            "channel": {"path": "hue", "driver": {"kind": "phase_loop", "period_frames": 30, "signed_cycles": 1, "scale": 360.0}}
        }).to_string()).as_ptr(),
    ));
    assert_eq!(bad_path["ok"], false, "A06: invalid path 'hue' on ColorGrade must be rejected");

    // Missing/deleted target MUST be rejected (A15 — zero fallback!)
    let bad_tgt = take_json(ds_animation_command_json(
        eng,
        cstr(&serde_json::json!({
            "op": "set_channel", "scope": "master", "owner_id": 0, "effect_id": 999999,
            "channel": {"path": "hue_shift", "driver": {"kind": "phase_loop", "period_frames": 30, "signed_cycles": 1, "scale": 360.0}}
        }).to_string()).as_ptr(),
    ));
    assert_eq!(bad_tgt["ok"], false, "A15: deleted/missing target must be rejected");

    // Invalid expression MUST be rejected atomically (A13)
    let bad_expr = take_json(ds_animation_command_json(
        eng,
        cstr(&serde_json::json!({
            "op": "set_channel", "scope": "master", "owner_id": 0, "effect_id": 401,
            "channel": {"path": "hue_shift", "driver": {"kind": "expression", "source": "1 / 0", "period_frames": 30}}
        }).to_string()).as_ptr(),
    ));
    assert_eq!(bad_expr["ok"], false, "A13: invalid expression must fail cleanly");

    // Apply Hue Cycle recipe TWICE -> binds canonical `hue_shift` and deduplicates to 1 channel (A16 / A17!)
    for _ in 0..2 {
        let app = take_json(ds_animation_command_json(
            eng,
            cstr(&serde_json::json!({
                "op": "apply_recipe", "scope": "master", "owner_id": 0, "effect_id": 401,
                "recipe_id": "palette_hue_cycle", "period_frames": 60, "cycles": 1
            }).to_string()).as_ptr(),
        ));
        assert_eq!(app["ok"], true, "A17: palette_hue_cycle must succeed on ColorGrade: {app}");
        assert_eq!(app["applied_paths"], serde_json::json!(["hue_shift"]));
    }
    let nle_done = take_json(ds_get_nle_json(eng));
    assert_eq!(
        nle_done["effect_layers"][0]["animated_channels"].as_array().unwrap().len(),
        1,
        "A16: applying recipe twice must deduplicate channels"
    );

    ds_engine_free(eng);
}

#[test]
fn w1_w3_w4_video_motion_templates_and_loop_validation() {
    let eng = ds_engine_new();
    let res = take_json(ds_new_project_from_template(
        eng,
        cstr(r#"{"template":"phosphor_loop","width":192,"height":192,"duration_frames":60}"#).as_ptr(),
    ));
    assert_eq!(res["ok"], true);
    assert!(res["clip_id"].as_u64().unwrap_or(0) > 0, "W1: phosphor_loop must create a V1 composition clip: {res}");

    let st = take_json(ds_get_status_json(eng));
    assert_eq!(st["workspace_mode"], 1, "W1: motion templates route into Video workspace_mode=1");
    assert_eq!(st["nle_total_frames"], 60, "W1: V1 composition clip must populate sequence duration");

    let nle = take_json(ds_get_nle_json(eng));
    let dither_fx = &nle["compositions"][0]["layers"][0]["effects"][0];
    let chans = dither_fx["animated_channels"].as_array().unwrap();
    assert_eq!(chans.len(), 1, "W1: phosphor_loop must filter channels to only canonical Spectral path");
    assert_eq!(chans[0]["path"], "dither.spectral.phase_offset_rad");

    // W3: Video-mode ds_validate_loop_json validates the actual V1 Composition clip composite!
    let rep = take_json(ds_validate_loop_json(eng, 60, 30.0));
    assert_eq!(rep["certification"], "exact_seamless", "W3: Video phosphor_loop must certify exact_seamless: {rep}");
    assert_eq!(rep["has_motion"], true, "W3: Video phosphor_loop must detect real frame motion: {rep}");

    // W4: Editing the linked Composition layer FX via ds_animation_command_json from Video mode works and adding non-periodic noise fails certification!
    let layer_id = nle["compositions"][0]["layers"][0]["id"].as_u64().unwrap();
    let fx_id = dither_fx["id"].as_u64().unwrap();
    let upd = take_json(ds_animation_command_json(
        eng,
        cstr(&serde_json::json!({
            "op": "set_channel",
            "scope": "image_layer",
            "owner_id": layer_id,
            "effect_id": fx_id,
            "channel": {
                "path": "dither.spectral.phase_offset_rad",
                "enabled": true,
                "driver": {"kind": "phase_loop", "period_frames": 60, "signed_cycles": 1, "scale": 6.283185307179586},
                "modifiers": [{"enabled": true, "influence": 1.0, "kind": "noise", "seed": 7, "scale_frames": 8.0, "strength": 0.5, "octaves": 2, "periodic": false, "period_frames": 60, "additive": true}]
            }
        }).to_string()).as_ptr(),
    ));
    assert_eq!(upd["ok"], true, "W4: editing linked comp channel from Video mode must succeed: {upd}");

    let rep_np = take_json(ds_validate_loop_json(eng, 60, 30.0));
    assert_eq!(rep_np["certification"], "not_certified", "W3: non-periodic noise on linked comp must fail certification: {rep_np}");

    ds_engine_free(eng);
}
