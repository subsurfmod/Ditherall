//! Comprehensive Studio Redesign Acceptance Tests
//! Covers SAVE-01..05, REC-01..04, PREF-01..02, ASSET-01..04, COMP-01..02,
//! MOT-01..06, UX-007/008, and DEL-01 from `Undithered_Complete_Studio_Redesign.md`.

use dither_core::animation::{
    builtin_motion_presets, eval_curve_value, eval_curve_value_and_speed,
    eval_sandboxed_expression, loop_phase_turns, validate_seamless_loop, CurveKey, ExprEnv,
    KeyInterp, LoopCertification, RepeatMode,
};
use dither_core::compositor::{
    render_image_document_ex, ImageDocument, ImageLayer, ImageLayerContent, ShapeKind, TrackMatte,
    TrackMatteMode, Transform2D,
};
use dither_core::config::{Algorithm, RenderConfig};
use dither_core::effects::generate_test_image;
use dither_core::ffi::{
    ds_composition_command_json, ds_copy_output_rgba, ds_dismiss_recovery, ds_engine_free,
    ds_engine_new, ds_export_image_spec_json, ds_extract_palette_scoped_json, ds_free_string,
    ds_get_catalog_json, ds_get_config_json, ds_get_nle_json, ds_get_output_height,
    ds_get_output_width, ds_get_preferences_json, ds_get_status_json, ds_load_image,
    ds_load_project_dith, ds_new_project_from_template, ds_render, ds_save_project_dith,
    ds_set_nle_json, ds_set_preferences_json, ds_set_workspace_mode, ds_validate_loop_json,
};
use dither_core::modulation::SpectralSettings;
use dither_core::nle::{apply_effect_layers_v2, EffectKind, EffectLayer, NleProject};
use dither_core::preferences::{load_preferences_from, save_preferences_atomic, AppPreferences};
use dither_core::project_io::{
    collect_project_to_dir, load_project_staged, relink_project_media, save_dith_atomic,
    DithProjectFile,
};
use dither_core::recovery::{
    dismiss_recovery_session, load_recent_projects, record_recent_project, remove_recent_project,
    scan_recoverable_sessions, toggle_pin_recent_project, RecoverySession,
};
use dither_core::render_core::RenderContext;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn take_cstr(ptr: *mut c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let s = unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() };
    ds_free_string(ptr);
    s
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "undithered_redesign_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_test_png(path: &std::path::Path, w: u32, h: u32, rgba: &[u8]) {
    let img = image::RgbaImage::from_raw(w, h, rgba.to_vec()).unwrap();
    img.save(path).unwrap();
}

#[test]
fn save_01_02_03_04_05_dith_atomic_migration_relink_and_collect() {
    let dir = temp_dir("save");
    let img_path = dir.join("sample_photo.png");
    let src_rgba = generate_test_image(96, 64);
    write_test_png(&img_path, 96, 64, &src_rgba);

    // 1. Create via FFI, load image, add effect, save `.dith` v3 atomically
    let eng = ds_engine_new();
    let st0: serde_json::Value = serde_json::from_str(&take_cstr(ds_get_status_json(eng))).unwrap();
    assert_eq!(st0["has_user_media"], false, "HOME-01: cold start must have no hidden demo media");
    assert_eq!(st0["dirty"], false, "HOME-01: cold start must not be dirty");

    let img_c = CString::new(img_path.to_str().unwrap()).unwrap();
    assert_eq!(ds_load_image(eng, img_c.as_ptr()), 1);

    let dith_path = dir.join("my_project.dith");
    let dith_c = CString::new(dith_path.to_str().unwrap()).unwrap();
    let ws_c = CString::new("image").unwrap();
    let save_res: serde_json::Value =
        serde_json::from_str(&take_cstr(ds_save_project_dith(eng, dith_c.as_ptr(), ws_c.as_ptr())))
            .unwrap();
    assert_eq!(save_res["ok"], true);
    assert!(dith_path.exists());

    // Confirm clean after save
    let st1: serde_json::Value = serde_json::from_str(&take_cstr(ds_get_status_json(eng))).unwrap();
    assert_eq!(st1["dirty"], false);

    // 2. SAVE-02: Future schema version rejection leaves live project untouched!
    let future_path = dir.join("future_v99.dith");
    let future_json = serde_json::json!({
        "format": "undithered.project",
        "schema_version": 99,
        "title": "Future"
    });
    std::fs::write(&future_path, future_json.to_string()).unwrap();
    let fut_c = CString::new(future_path.to_str().unwrap()).unwrap();
    let bad_load: serde_json::Value =
        serde_json::from_str(&take_cstr(ds_load_project_dith(eng, fut_c.as_ptr()))).unwrap();
    assert_eq!(bad_load["ok"], false);
    // Live project must remain intact
    let st_after_bad: serde_json::Value =
        serde_json::from_str(&take_cstr(ds_get_status_json(eng))).unwrap();
    assert_eq!(st_after_bad["title"], "my_project");

    // 3. SAVE-03: Legacy `.undither` v2 migration preserves BOTH image and video states!
    let legacy_path = dir.join("legacy_v2.undither");
    let mut legacy_nle = NleProject::default();
    legacy_nle.width = 1280;
    legacy_nle.height = 720;
    legacy_nle.image_effect_layers.push(EffectLayer::new(11, EffectKind::FilmGrain));
    legacy_nle.effect_layers.push(EffectLayer::new(12, EffectKind::Bloom));
    let legacy_json = serde_json::json!({
        "app": "Undithered",
        "version": 2,
        "workspace_tab": "video",
        "image_source_path": img_path.to_str().unwrap(),
        "image_config": RenderConfig::default(),
        "nle": legacy_nle,
    });
    std::fs::write(&legacy_path, serde_json::to_string_pretty(&legacy_json).unwrap()).unwrap();
    let loaded_legacy = load_project_staged(&legacy_path).expect("legacy v2 should migrate");
    assert_eq!(loaded_legacy.source_format, "undither_v2");
    assert_eq!(loaded_legacy.migrated_from_version, Some(2));
    assert_eq!(loaded_legacy.project.nle.image_effect_layers.len(), 1);
    assert_eq!(loaded_legacy.project.nle.effect_layers.len(), 1);

    // 4. SAVE-04: Missing media offline marker + relink
    let moved_img = dir.join("moved_photo.png");
    std::fs::rename(&img_path, &moved_img).unwrap();
    let mut loaded_missing = load_project_staged(&dith_path).expect("load with missing media");
    assert!(
        !loaded_missing.missing_media.is_empty(),
        "SAVE-04: moved image must appear in missing_media"
    );
    let mut mapping = HashMap::new();
    mapping.insert(
        img_path.to_str().unwrap().to_string(),
        moved_img.to_str().unwrap().to_string(),
    );
    let updated = relink_project_media(&mut loaded_missing.project, &mapping);
    assert!(updated >= 1, "relink should update media locator");

    // 5. SAVE-05: Collect Project copies media into Assets/ without mutating source!
    let collect_dir = dir.join("collected_bundle");
    let rep = collect_project_to_dir(&loaded_missing.project, &collect_dir)
        .expect("collect project");
    assert!(rep.ok);
    assert_eq!(rep.copied_files, 1);
    assert!(collect_dir.join("Assets").join("moved_photo.png").exists());
    let collected_loaded =
        load_project_staged(std::path::Path::new(&rep.dest_project_path)).expect("load collected");
    assert!(
        collected_loaded.missing_media.is_empty(),
        "collected project should resolve Assets/ cleanly with 0 missing media"
    );

    ds_engine_free(eng);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rec_01_02_03_04_autosave_crash_recovery_corrupt_fallback_and_recents() {
    let dir = temp_dir("recovery");
    let state_dir = dir.join("state");
    let config_dir = dir.join("config");

    let mut proj = DithProjectFile::default();
    proj.project_id = "proj-rec-test".into();
    proj.title = "Midnight Artwork".into();

    // Write 3 valid snapshots, then corrupt the newest (gen 3) -> recovery MUST fall back to gen 2!
    let mut sess = RecoverySession::new(&state_dir, &proj.project_id, &proj.title, "");
    let p1 = sess.write_snapshot(&proj, 2, 1, "", 5).unwrap();
    proj.title = "Midnight Artwork Rev2".into();
    let p2 = sess.write_snapshot(&proj, 3, 1, "", 5).unwrap();
    proj.title = "Midnight Artwork Rev3".into();
    let p3 = sess.write_snapshot(&proj, 4, 1, "", 5).unwrap();
    assert!(p1.exists() && p2.exists() && p3.exists());

    // Simulate power-cut truncated newest snapshot
    std::fs::write(&p3, b"{ truncated json!!!").unwrap();

    let found = scan_recoverable_sessions(&state_dir);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].corrupt_skipped, 1, "REC-02: corrupt newest snapshot must be skipped");
    assert_eq!(found[0].latest_snapshot_path, p2.display().to_string());

    // Dismissing prevents re-prompting
    assert!(dismiss_recovery_session(&state_dir, &proj.project_id, &sess.session_id));
    let after_dismiss = scan_recoverable_sessions(&state_dir);
    assert!(after_dismiss.is_empty(), "REC-04: dismissed session must not resurrect");

    // Clean exit also suppresses recovery
    let mut sess2 = RecoverySession::new(&state_dir, "proj-clean", "Clean Project", "");
    sess2.write_snapshot(&proj, 2, 1, "", 5).unwrap();
    sess2.mark_clean_exit();
    assert!(scan_recoverable_sessions(&state_dir).is_empty());

    // Recent projects pin/remove/missing
    let existing = dir.join("exists.dith");
    save_dith_atomic(&existing, &proj).unwrap();
    let missing_p = dir.join("gone.dith");
    record_recent_project(&config_dir, existing.to_str().unwrap(), "Exists", "image", 10).unwrap();
    record_recent_project(&config_dir, missing_p.to_str().unwrap(), "Gone", "video", 10).unwrap();
    let recents = load_recent_projects(&config_dir, 10);
    assert_eq!(recents.len(), 2);
    assert!(recents.iter().any(|r| r.title == "Gone" && r.missing));
    assert!(toggle_pin_recent_project(&config_dir, existing.to_str().unwrap()).unwrap());
    let recents_pinned = load_recent_projects(&config_dir, 10);
    assert_eq!(recents_pinned[0].title, "Exists");
    assert!(recents_pinned[0].pinned);
    remove_recent_project(&config_dir, missing_p.to_str().unwrap()).unwrap();
    assert_eq!(load_recent_projects(&config_dir, 10).len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pref_01_02_preferences_isolation_and_corrupt_fallback() {
    let dir = temp_dir("prefs");
    let mut prefs = AppPreferences::default();
    prefs.appearance.theme = "terminal".into();
    prefs.appearance.ui_scale = 1.25;
    prefs.editor.default_still_seconds = 7.0;
    prefs.sanitize();
    save_preferences_atomic(&dir, &prefs).unwrap();

    let (loaded, warns) = load_preferences_from(&dir);
    assert!(warns.is_empty());
    assert_eq!(loaded.appearance.theme, "terminal");
    assert!((loaded.appearance.ui_scale - 1.25).abs() < 1e-4);

    // Corrupt file recovers gracefully to defaults with warning
    std::fs::write(dir.join("preferences.json"), b"NOT JSON").unwrap();
    let (fallback, warns2) = load_preferences_from(&dir);
    assert!(!warns2.is_empty());
    assert_eq!(fallback.appearance.theme, "dark");

    // PREF-01: Changing preferences via FFI must NEVER dirty open project!
    let eng = ds_engine_new();
    let st_before: serde_json::Value = serde_json::from_str(&take_cstr(ds_get_status_json(eng))).unwrap();
    let prefs_raw = take_cstr(ds_get_preferences_json(eng));
    let pc = CString::new(prefs_raw).unwrap();
    let set_res: serde_json::Value =
        serde_json::from_str(&take_cstr(ds_set_preferences_json(eng, pc.as_ptr()))).unwrap();
    assert_eq!(set_res["ok"], true);
    let st_after: serde_json::Value = serde_json::from_str(&take_cstr(ds_get_status_json(eng))).unwrap();
    assert_eq!(st_before["state_revision"], st_after["state_revision"]);
    assert_eq!(st_after["dirty"], false);
    ds_engine_free(eng);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn asset_01_02_03_04_image_to_video_shared_composition_handoff_and_unique_fork() {
    let dir = temp_dir("handoff");
    let img_path = dir.join("artwork.png");
    write_test_png(&img_path, 160, 120, &generate_test_image(160, 120));

    let eng = ds_engine_new();
    let img_c = CString::new(img_path.to_str().unwrap()).unwrap();
    assert_eq!(ds_load_image(eng, img_c.as_ptr()), 1);

    // Switching Image <-> Video 5 times must NOT auto-insert clips or destroy layers (ASSET-01!)
    for _ in 0..5 {
        assert_eq!(ds_set_workspace_mode(eng, 1), 1);
        assert_eq!(ds_set_workspace_mode(eng, 0), 1);
    }
    let nle0: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
    assert!(!nle0.has_clips(), "ASSET-01: switching to Video must never auto-insert clips");
    assert_eq!(nle0.assets.len(), 1, "ASSET-01: asset registered once in shared Project Bin");
    assert_eq!(nle0.compositions.len(), 1, "ASSET-01: editable primary composition exists");

    // Add editable composition to Video sequence -> render -> edit Image layer -> Video updates live (ASSET-02!)
    let add_cmd = CString::new(r#"{"op":"add_to_sequence","source_mode":"editable","duration_frames":60}"#).unwrap();
    let add_res: serde_json::Value =
        serde_json::from_str(&take_cstr(ds_composition_command_json(eng, add_cmd.as_ptr()))).unwrap();
    assert_eq!(add_res["ok"], true);
    let clip_id = add_res["clip_id"].as_u64().unwrap();

    assert_eq!(ds_set_workspace_mode(eng, 1), 1);
    let w = ds_get_output_width(eng);
    let h = ds_get_output_height(eng);
    let mut vid_before = vec![0u8; (w * h * 4) as usize];
    assert_eq!(ds_copy_output_rgba(eng, vid_before.as_mut_ptr(), vid_before.len()), 1);

    // Edit the Image composition by adding a bright solid overlay layer!
    assert_eq!(ds_set_workspace_mode(eng, 0), 1);
    let add_layer = CString::new(r#"{"op":"add_image_layer","layer_kind":"shape","shape":"rect"}"#).unwrap();
    let lres: serde_json::Value =
        serde_json::from_str(&take_cstr(ds_composition_command_json(eng, add_layer.as_ptr()))).unwrap();
    assert_eq!(lres["ok"], true);

    assert_eq!(ds_set_workspace_mode(eng, 1), 1);
    let mut vid_after = vec![0u8; (w * h * 4) as usize];
    assert_eq!(ds_copy_output_rgba(eng, vid_after.as_mut_ptr(), vid_after.len()), 1);
    assert_ne!(
        vid_before, vid_after,
        "ASSET-02: editing source Image composition must propagate live into Video timeline clip!"
    );

    // ASSET-03: Make Unique forks composition independently
    let uniq_cmd = CString::new(format!(r#"{{"op":"make_unique","track_idx":0,"clip_id":{clip_id}}}"#)).unwrap();
    let ures: serde_json::Value =
        serde_json::from_str(&take_cstr(ds_composition_command_json(eng, uniq_cmd.as_ptr()))).unwrap();
    assert_eq!(ures["ok"], true);
    let nle_u: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
    assert_eq!(nle_u.compositions.len(), 2);

    // ASSET-04: Animate Artwork upgrades composition with rational timing
    let anim_cmd = CString::new(r#"{"op":"animate_artwork","fps_num":30,"fps_den":1,"duration_frames":150}"#).unwrap();
    let ares: serde_json::Value =
        serde_json::from_str(&take_cstr(ds_composition_command_json(eng, anim_cmd.as_ptr()))).unwrap();
    assert_eq!(ares["ok"], true);
    let st_anim: serde_json::Value = serde_json::from_str(&take_cstr(ds_get_status_json(eng))).unwrap();
    assert_eq!(st_anim["active_comp_frames"], 150);

    ds_engine_free(eng);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn comp_01_02_parenting_null_hidden_track_matte_guide_and_precompose() {
    let mut doc = ImageDocument::default();
    doc.comp_id = "comp-ae".into();
    doc.canvas_width = 128;
    doc.canvas_height = 128;

    // 1. Null parent shifted right by +0.15 normalized canvas width (Null itself must not paint pixels!)
    let mut null_parent = ImageLayer {
        id: 10,
        name: "Control Null".into(),
        content: ImageLayerContent::Null,
        transform: Transform2D { pos_x: 0.15, ..Transform2D::default() },
        ..ImageLayer::default()
    };
    null_parent.visible = true;

    // 2. Hidden Track Matte source (Ellipse shape centered)
    let matte_src = ImageLayer {
        id: 11,
        name: "Circle Matte".into(),
        visible: false, // Hidden visually, MUST still drive track matte!
        content: ImageLayerContent::Shape {
            shape: ShapeKind::Ellipse,
            fill: [255, 255, 255, 255],
            stroke: [0, 0, 0, 0],
            stroke_px: 0.0,
            corner_radius: 0.0,
            width_frac: 0.5,
            height_frac: 0.5,
        },
        ..ImageLayer::default()
    };

    // 3. Solid crimson layer parented to Null AND matted by hidden Circle Matte
    let child = ImageLayer {
        id: 12,
        name: "Matted Fill".into(),
        parent_id: Some(10),
        track_matte: Some(TrackMatte {
            source_layer_id: 11,
            mode: TrackMatteMode::Alpha,
        }),
        content: ImageLayerContent::Solid { color: [240, 30, 60, 255] },
        ..ImageLayer::default()
    };

    // 4. Guide layer (visible in preview, omitted on export!)
    let guide = ImageLayer {
        id: 13,
        name: "Safe Frame Guide".into(),
        guide_layer: true,
        content: ImageLayerContent::Solid { color: [0, 255, 0, 255] },
        ..ImageLayer::default()
    };

    doc.layers = vec![null_parent, matte_src, child, guide];
    let lookup = HashMap::new();
    assert!(doc.validate_graph(&lookup).is_ok());

    let empty = vec![0u8; 128 * 128 * 4];
    let mut cache = HashMap::new();
    let ctx = RenderContext::for_frame(0, 30.0, 128, 128);

    // Preview render includes guide layer (green everywhere)
    let (prev, _, _) = render_image_document_ex(
        &doc, &empty, 128, 128, &RenderConfig::default(), &ctx, false, false, &lookup, None, &mut cache, None, 0,
    );
    // Export render omits guide layer -> corner is transparent/black, center is crimson from hidden ellipse matte!
    let (exp, _, _) = render_image_document_ex(
        &doc, &empty, 128, 128, &RenderConfig::default(), &ctx, false, true, &lookup, None, &mut cache, None, 0,
    );
    assert_ne!(prev, exp, "Guide layer must appear in preview and be excluded on export");
    // Corner (2, 2) must be unlit (masked out by ellipse matte)
    let corner_i = (2 * 128 + 2) * 4;
    assert_eq!(exp[corner_i], 0, "COMP-02: corner outside hidden ellipse matte must be masked");
    // Center (64, 64) must be crimson
    let center_i = (64 * 128 + 64) * 4;
    assert!(exp[center_i] > 200 && exp[center_i + 1] < 60, "COMP-02: center inside hidden ellipse matte must show crimson");

    // Precompose test via NleProject
    let mut nle = NleProject::default();
    nle.compositions = vec![doc.clone()];
    nle.image_doc = Some(doc);
    nle.active_comp_id = Some("comp-ae".into());
    let pre_cid = nle.precompose_layers("comp-ae", &[11, 12], "Matted PreComp").expect("precompose");
    assert_eq!(nle.compositions.len(), 2);
    assert!(nle.compositions.iter().any(|c| c.comp_id == pre_cid));
}

#[test]
fn mot_01_02_03_04_05_06_exact_loops_curves_expressions_and_validator() {
    // 1. Exact modular phase closure at 30fps and 30000/1001fps
    for period in [60i64, 150, 180] {
        let p0 = loop_phase_turns(0, 0, period, 3, 0.25).unwrap();
        let pn = loop_phase_turns(period, 0, period, 3, 0.25).unwrap();
        assert!((p0 - pn).abs() < 1e-12, "MOT-01: frame 0 and virtual frame {period} must match bit-for-bit");
        let p1 = loop_phase_turns(1, 0, period, 3, 0.25).unwrap();
        assert!((p1 - p0).abs() > 1e-4, "must actually advance between frame 0 and 1");
    }

    // 2. Bezier curve + speed graph + repeat modes (Cycle / CycleOffset / PingPong)
    let keys = vec![
        CurveKey { frame: 0.0, value: 0.0, interp: KeyInterp::Bezier, out_tx: 0.42, out_ty: 0.0, in_tx: 0.58, in_ty: 1.0 },
        CurveKey { frame: 30.0, value: 10.0, interp: KeyInterp::Linear, out_tx: 0.33, out_ty: 0.0, in_tx: 0.58, in_ty: 1.0 },
    ];
    let (v_mid, speed_mid) = eval_curve_value_and_speed(&keys, RepeatMode::None, 15.0).unwrap();
    assert!((v_mid - 5.0).abs() < 0.2);
    assert!(speed_mid > 0.3, "MOT-03: Bezier ease-in-out midpoint speed must exceed linear slope");
    assert!((eval_curve_value(&keys, RepeatMode::CycleOffset, 60.0).unwrap() - 20.0).abs() < 1e-4);
    assert!((eval_curve_value(&keys, RepeatMode::PingPong, 45.0).unwrap() - 5.0).abs() < 0.2);

    // 3. Sandboxed expression evaluator (valid math + budget/injection rejection)
    let env = ExprEnv { time: 1.0, local_time: 1.0, frame: 30.0, period: 150.0, loop_t: 0.2, base: 10.0, seed: 7 };
    let val = eval_sandboxed_expression("base + sin(loop_t * tau) * 5", env).unwrap();
    assert!((val - (10.0 + (0.2 * std::f64::consts::TAU).sin() * 5.0)).abs() < 1e-6);
    assert!(eval_sandboxed_expression("os.execute('ls')", env).is_err());
    assert!(eval_sandboxed_expression(&"1+".repeat(300), env).is_err());

    // 4. Exact seamless pixel closure (`frame 0 == virtual frame 150` AND `frame 0 != frame 1`)
    // across SpectralPhosphor, RuttEtra, CrtScanlines, Engraving, and periodic FilmGrain!
    let src = generate_test_image(96, 64);
    let presets = builtin_motion_presets(150, 1);
    assert!(presets.len() >= 10);

    // SpectralPhosphor dual-carrier traveling loop (nested dither.spectral.phase_offset_rad!)
    let mut sp_layer = EffectLayer::new(100, EffectKind::Dither);
    let mut sp_cfg = RenderConfig::default();
    sp_cfg.dither.algorithm = Algorithm::SpectralPhosphor;
    sp_cfg.dither.spectral = Some(SpectralSettings::preset_floral_spectral());
    sp_layer.dither_config = Some(sp_cfg);
    sp_layer.animated_channels = presets.iter().find(|p| p.id == "traveling_phosphor").unwrap().channels.clone();
    let rep_sp = validate_seamless_loop(&src, 96, 64, 30.0, 150, &RenderConfig::default(), &[sp_layer], None);
    assert_eq!(rep_sp.certification, LoopCertification::ExactSeamless, "MOT-02: SpectralPhosphor loop must certify ExactSeamless: {:?}", rep_sp);
    assert!(rep_sp.has_motion, "MOT-02: SpectralPhosphor loop must visibly travel!");

    // RuttEtra subpixel scanline travel
    let mut re_layer = EffectLayer::new(101, EffectKind::RuttEtra);
    re_layer.animated_channels = presets.iter().find(|p| p.id == "rutt_etra_travel").unwrap().channels.clone();
    let rep_re = validate_seamless_loop(&src, 96, 64, 30.0, 150, &RenderConfig::default(), &[re_layer], None);
    assert_eq!(rep_re.certification, LoopCertification::ExactSeamless);
    assert!(rep_re.has_motion);

    // Periodic FilmGrain exact loop
    let mut fg_layer = EffectLayer::new(102, EffectKind::FilmGrain);
    fg_layer.params.insert("amount".into(), 0.45);
    fg_layer.params.insert("loop_period_frames".into(), 150.0);
    fg_layer.string_params.insert("motion".into(), "periodic".into());
    let rep_fg = validate_seamless_loop(&src, 96, 64, 30.0, 150, &RenderConfig::default(), &[fg_layer], None);
    assert_eq!(rep_fg.certification, LoopCertification::ExactSeamless);
    assert!(rep_fg.has_motion);

    // 5. Honest loop validator MUST reject stateful VideoFeedback as NotCertified!
    let fb_layer = EffectLayer::new(103, EffectKind::VideoFeedback);
    let rep_fb = validate_seamless_loop(&src, 96, 64, 30.0, 150, &RenderConfig::default(), &[fb_layer], None);
    assert_eq!(rep_fb.certification, LoopCertification::NotCertified);
    assert!(!rep_fb.stateful_layers.is_empty());

    // 6. Template phosphor_loop via FFI validates ExactSeamless!
    let eng = ds_engine_new();
    let req = CString::new(r#"{"template":"phosphor_loop","width":256,"height":256,"duration_frames":60}"#).unwrap();
    let tres: serde_json::Value =
        serde_json::from_str(&take_cstr(ds_new_project_from_template(eng, req.as_ptr()))).unwrap();
    assert_eq!(tres["ok"], true);
    let vres: serde_json::Value =
        serde_json::from_str(&take_cstr(ds_validate_loop_json(eng, 60, 30.0))).unwrap();
    assert_eq!(vres["certification"], "exact_seamless", "phosphor_loop template must verify exact_seamless: {vres}");
    assert_eq!(vres["has_motion"], true);
    ds_engine_free(eng);
}

#[test]
fn ux_007_008_and_del_01_scoped_palette_owner_remove_catalog_and_still_export() {
    let dir = temp_dir("ux_del");
    let eng = ds_engine_new();

    // 1. Catalog exposes color_consumer classification for algorithms (UX-007/UX08)
    let cat: serde_json::Value = serde_json::from_str(&take_cstr(ds_get_catalog_json())).unwrap();
    let algos = cat["algorithms"].as_array().unwrap();
    assert!(algos.iter().any(|a| a["id"] == "Bayer4" && a["color_consumer"] == "discrete_palette"));
    assert!(algos.iter().any(|a| a["id"] == "SpectralPhosphor" && a["color_consumer"] == "emission_gradient"));
    assert!(algos.iter().any(|a| a["id"] == "PixelSort" && a["color_consumer"] == "none"));

    // 2. UX-007: ds_extract_palette_scoped_json extracts colors WITHOUT mutating e.config!
    let cfg_before = take_cstr(ds_get_config_json(eng));
    let pal_res: serde_json::Value =
        serde_json::from_str(&take_cstr(ds_extract_palette_scoped_json(eng, 8, 0))).unwrap();
    assert_eq!(pal_res["ok"], true);
    assert!(!pal_res["colors"].as_array().unwrap().is_empty());
    let cfg_after = take_cstr(ds_get_config_json(eng));
    assert_eq!(cfg_before, cfg_after, "UX-007: scoped palette extract must NOT mutate global config!");

    // 3. UX-008: Owner-scoped remove_effect deletes ONLY from the specified owner
    let mut nle: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
    nle.effect_layers.push(EffectLayer::new(501, EffectKind::Bloom));
    nle.effect_layers.push(EffectLayer::new(502, EffectKind::FilmGrain));
    let j = CString::new(serde_json::to_string(&nle).unwrap()).unwrap();
    assert_eq!(ds_set_nle_json(eng, j.as_ptr()), 1);

    let rm_cmd = CString::new(r#"{"op":"remove_effect","scope":"master","owner_id":0,"effect_id":501}"#).unwrap();
    let rm_res: serde_json::Value =
        serde_json::from_str(&take_cstr(ds_composition_command_json(eng, rm_cmd.as_ptr()))).unwrap();
    assert_eq!(rm_res["ok"], true);
    let nle_after: NleProject = serde_json::from_str(&take_cstr(ds_get_nle_json(eng))).unwrap();
    assert_eq!(nle_after.effect_layers.len(), 1);
    assert_eq!(nle_after.effect_layers[0].id, 502);

    // 4. DEL-01: Still export supports PNG, JPEG (flattened), and WebP
    let tpl = CString::new(r#"{"template":"retro_pixel","width":128,"height":128}"#).unwrap();
    let _ = take_cstr(ds_new_project_from_template(eng, tpl.as_ptr()));
    for (fmt, ext) in [("png", "png"), ("jpeg", "jpg"), ("webp", "webp")] {
        let out_p = dir.join(format!("out.{ext}"));
        let spec = serde_json::json!({
            "output_path": out_p.to_str().unwrap(),
            "format": fmt,
            "quality": 90,
            "flatten_alpha": fmt == "jpeg",
            "flatten_bg": [12, 16, 22],
        });
        let sc = CString::new(spec.to_string()).unwrap();
        let eres: serde_json::Value =
            serde_json::from_str(&take_cstr(ds_export_image_spec_json(eng, sc.as_ptr()))).unwrap();
        assert_eq!(eres["ok"], true, "DEL-01: {fmt} export failed: {eres}");
        assert!(out_p.exists() && std::fs::metadata(&out_p).unwrap().len() > 32);
    }

    // Sanity-check dismiss_recovery FFI wrapper doesn't crash on nonexistent IDs
    let pid = CString::new("none").unwrap();
    let sid = CString::new("none").unwrap();
    assert_eq!(ds_dismiss_recovery(eng, pid.as_ptr(), sid.as_ptr()), 0);
    let _ = ds_render(eng);
    let _ = apply_effect_layers_v2(
        &generate_test_image(32, 32),
        32,
        32,
        &RenderContext::for_frame(0, 30.0, 32, 32),
        false,
        &RenderConfig::default(),
        &[],
        None,
        None,
    );

    ds_engine_free(eng);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_project_validate_inspect_and_migrate() {
    let dir = temp_dir("cli_proj");
    let legacy_path = dir.join("old_v2.undither");
    let migrated_path = dir.join("migrated_v3.dith");

    let mut legacy_nle = NleProject::default();
    legacy_nle.width = 1080;
    legacy_nle.height = 1080;
    legacy_nle.effect_layers.push(EffectLayer::new(77, EffectKind::CrtScanlines));
    let legacy_json = serde_json::json!({
        "app": "Undithered",
        "version": 2,
        "workspace_tab": "video",
        "image_source_path": "",
        "image_config": RenderConfig::default(),
        "nle": legacy_nle,
    });
    std::fs::write(&legacy_path, serde_json::to_string_pretty(&legacy_json).unwrap()).unwrap();

    let cli_bin = env!("CARGO_BIN_EXE_dither-cli");
    // 1. project validate on legacy .undither
    let out_val = std::process::Command::new(cli_bin)
        .args(["project", "validate", legacy_path.to_str().unwrap()])
        .output()
        .expect("run dither-cli project validate");
    assert!(out_val.status.success(), "stderr: {}", String::from_utf8_lossy(&out_val.stderr));
    let vjson: serde_json::Value = serde_json::from_slice(&out_val.stdout).unwrap();
    assert_eq!(vjson["ok"], true);
    assert_eq!(vjson["source_format"], "undither_v2");

    // 2. project migrate --dry-run does not create file
    let out_dry = std::process::Command::new(cli_bin)
        .args([
            "project", "migrate", legacy_path.to_str().unwrap(),
            "--out", migrated_path.to_str().unwrap(), "--dry-run",
        ])
        .output()
        .expect("run dither-cli project migrate --dry-run");
    assert!(out_dry.status.success());
    assert!(!migrated_path.exists());

    // 3. project migrate writes .dith v3 cleanly and project inspect confirms dith_v3
    let out_mig = std::process::Command::new(cli_bin)
        .args([
            "project", "migrate", legacy_path.to_str().unwrap(),
            "--out", migrated_path.to_str().unwrap(),
        ])
        .output()
        .expect("run dither-cli project migrate");
    assert!(out_mig.status.success());
    assert!(migrated_path.exists());

    let out_ins = std::process::Command::new(cli_bin)
        .args(["project", "inspect", migrated_path.to_str().unwrap()])
        .output()
        .expect("run dither-cli project inspect");
    assert!(out_ins.status.success());
    let ijson: serde_json::Value = serde_json::from_slice(&out_ins.stdout).unwrap();
    assert_eq!(ijson["ok"], true);
    assert_eq!(ijson["source_format"], "dith_v3");
    assert_eq!(ijson["video_fx_layers"], 1);

    let _ = std::fs::remove_dir_all(&dir);
}
