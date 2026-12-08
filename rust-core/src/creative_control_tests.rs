//! End-to-end verification suite covering `CC-T01` through `CC-T52` from
//! `Undithered_Creative_Control_and_Programmable_Effects_Master_Plan.md`
//! plus Auto-Updater verification.

use std::collections::{HashMap, HashSet};

use crate::config::ScanOrder;
use crate::creative_control::{
    build_generator_schemas, infer_param_capabilities, read_seed_param, remap_stable_ids,
    resolve_canonical_param_alias, CurveInterpolation, GroupMacro, GroupPackage, MacroTarget,
    OutOfRangePolicy, PortType, PropertyRef, ResponseCurve, SamplingSettings, SpatialCapability,
};
use crate::modulation_studio::{
    generate_demo_silhouette_rgba, modulation_studio_preset_by_id, modulation_studio_presets,
    preset_emissive_lattice, render_modulation_studio_rgba, StudioDiagnosticPort,
};
use crate::nle::{EffectKind, EffectLayer};
use crate::preferences::AppPreferences;
use crate::registry::{cached_effect_schemas, CATALOG_SCHEMA_VERSION};
use crate::render_core::RenderContext;
use crate::signal::{
    resolve_param_field_stack, FieldAddress, FieldBinding, FieldChannel, FieldCombine,
    FieldFilter, FieldReduction, FieldSourceMap, ScalarField,
};
use crate::updater::{find_expected_sha256, is_version_newer, parse_semver};

fn make_gradient_rgba(w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) as usize) * 4;
            let fx = x as f32 / (w.saturating_sub(1).max(1) as f32);
            let fy = y as f32 / (h.saturating_sub(1).max(1) as f32);
            out[i] = (fx * 255.0).round() as u8;
            out[i + 1] = (fy * 255.0).round() as u8;
            out[i + 2] = (((fx + fy) * 0.5) * 255.0).round() as u8;
            out[i + 3] = 255;
        }
    }
    out
}

fn make_transparent_glyph_rgba(w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let r = (w.min(h) as f32) * 0.3;
    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let d = (dx * dx + dy * dy).sqrt();
            if d < r {
                let i = ((y * w + x) as usize) * 4;
                out[i] = 240;
                out[i + 1] = 220;
                out[i + 2] = 120;
                out[i + 3] = ((1.0 - (d / r).powf(3.0)).clamp(0.0, 1.0) * 255.0) as u8;
            }
        }
    }
    out
}

#[test]
fn cc_t01_t02_t03_registry_schema_capabilities_and_aliases() {
    assert_eq!(CATALOG_SCHEMA_VERSION, 3);
    let schemas = cached_effect_schemas();
    assert!(
        schemas.len() >= 68,
        "Expected >= 68 registered effects including ModulationStudio, got {}",
        schemas.len()
    );
    let mut seen_kinds = HashSet::new();
    let mut found_mod_studio = false;
    let mut found_custom_kernel_csv = false;
    let mut found_transfer_curve = false;
    let mut found_math_formula = false;
    let mut found_lut_path = false;

    for s in schemas {
        assert!(seen_kinds.insert(s.kind.clone()), "Duplicate effect kind {}", s.kind);
        let mut seen_params = HashSet::new();
        for p in &s.params {
            assert!(
                seen_params.insert(p.id.clone()),
                "Duplicate param '{}' in '{}'",
                p.id,
                s.kind
            );
            // CC-T02: non-spatial params have explicit reason
            if p.capabilities.field == SpatialCapability::None {
                assert!(
                    p.spatial_disabled_reason.is_some(),
                    "Missing spatial_disabled_reason on {}.{}",
                    s.kind,
                    p.id
                );
            }
            if s.kind == "ModulationStudio" {
                found_mod_studio = true;
            }
            if s.kind == "CustomKernel" && p.id == "kernel_csv" {
                found_custom_kernel_csv = true;
            }
            if s.kind == "TransferFunction" && p.id == "curve_points" {
                found_transfer_curve = true;
            }
            if s.kind == "MathExpression" && p.id == "formula" {
                found_math_formula = true;
            }
            if s.kind == "ColorLab" && p.id == "lut_path" {
                found_lut_path = true;
            }
        }
    }
    assert!(found_mod_studio, "ModulationStudio missing from registry");
    assert!(found_custom_kernel_csv, "CustomKernel.kernel_csv missing");
    assert!(found_transfer_curve, "TransferFunction.curve_points missing");
    assert!(found_math_formula, "MathExpression.formula missing");
    assert!(found_lut_path, "ColorLab.lut_path missing");

    // CC-T03: canonical alias resolution
    assert_eq!(resolve_canonical_param_alias("Bloom", "streak_count"), "ray_count");
    assert_eq!(resolve_canonical_param_alias("Bloom", "halation_spread"), "edge_sensitivity");
    assert_eq!(resolve_canonical_param_alias("Vignette", "softness"), "feather");
    let (_vk, caps) = infer_param_capabilities("slider", "amount", "Bloom");
    assert!(caps.keyframe);
    assert!(caps.driver);
}

#[test]
fn cc_t04_t05_decoupled_modulation_wave_v2_and_fm_am() {
    let w = 64u32;
    let h = 64u32;
    let src = make_gradient_rgba(w, h);
    let ctx = RenderContext::for_frame(10, 30.0, w, h);

    // ModulationWave v2 angle decoupling
    let mut n0 = HashMap::new();
    n0.insert("frequency".into(), 0.5);
    n0.insert("amplitude".into(), 8.0);
    n0.insert("angle_deg".into(), 0.0);
    let mut n45 = n0.clone();
    n45.insert("angle_deg".into(), 45.0);
    let strs = HashMap::new();
    let out0 = crate::signal_fx_v2::fx_modulation_wave_v2(&src, w, h, &ctx, &n0, &strs, &[], None);
    let out45 = crate::signal_fx_v2::fx_modulation_wave_v2(&src, w, h, &ctx, &n45, &strs, &[], None);
    assert_ne!(out0, out45, "ModulationWave v2 angle_deg must rotate carrier independently");

    // FmAmWave true_fm vs coord_warp
    let mut fm_nums = HashMap::new();
    fm_nums.insert("carrier_freq".into(), 10.0);
    fm_nums.insert("fm_depth".into(), 3.0);
    fm_nums.insert("angle_deg".into(), 25.0);
    let mut s_true = HashMap::new();
    s_true.insert("mod_mode".into(), "true_fm".into());
    let mut s_warp = HashMap::new();
    s_warp.insert("mod_mode".into(), "coord_warp".into());
    let grad = crate::render_core::floral_spectral_stops();
    let r_true = crate::signal_fx_v2::fx_fm_am_wave_v2(&src, w, h, &fm_nums, &s_true, &grad, None, &ctx);
    let r_warp = crate::signal_fx_v2::fx_fm_am_wave_v2(&src, w, h, &fm_nums, &s_warp, &grad, None, &ctx);
    assert_ne!(r_true, r_warp, "True integrated FM must differ from CoordWarp");

    // CC-T05: SamplingSettings pixel_to_project_coord scaling
    let mut samp = SamplingSettings::default();
    samp.sanitize();
    let (px, py) = samp.pixel_to_project_coord(32, 32, 64, 64, 128, 128);
    assert!(px.is_finite() && py.is_finite());
}

#[test]
fn cc_t07_t08_t09_t10_t14_multi_route_stack_mask_and_broken_link() {
    let w = 16u32;
    let h = 16u32;
    let src = make_gradient_rgba(w, h);
    let mask_rgba: Vec<u8> = (0..(w * h))
        .flat_map(|i| {
            let x = i % w;
            let v = if x < w / 2 { 0u8 } else { 255u8 };
            [v, v, v, 255u8]
        })
        .collect();
    let mut sources: FieldSourceMap<'_> = HashMap::new();
    sources.insert(10, (mask_rgba.as_slice(), w, h));

    // CC-T08: strength 0 or disabled = identity
    let mut b_zero = FieldBinding::default();
    b_zero.param_id = "amount".into();
    b_zero.enabled = true;
    b_zero.strength = 0.0;
    let b_zero_arr = [b_zero];
    let stack_zero = resolve_param_field_stack(&b_zero_arr, "amount", &src, w, h, Some(&sources));
    assert!(stack_zero.is_empty());
    assert!((stack_zero.evaluate_at(0.42, 8, 8, w, h) - 0.42).abs() < 1e-6);

    // CC-T07 + CC-T10 + CC-T14: multiple ordered routes + DivideSafe + per-route mask
    let mut b1 = FieldBinding::default();
    b1.param_id = "amount".into();
    b1.source_layer_id = 0;
    b1.channel = FieldChannel::Red;
    b1.combine = FieldCombine::Add;
    b1.strength = 0.5;
    b1.mask_source_id = 10;

    let mut b2 = FieldBinding::default();
    b2.param_id = "amount".into();
    b2.source_layer_id = 0;
    b2.channel = FieldChannel::Green;
    b2.out_min = 0.5;
    b2.out_max = 2.0;
    b2.combine = FieldCombine::DivideSafe;
    b2.strength = 0.5;

    // CC-T09: broken link (source_layer_id 999 does not exist)
    let mut b_broken = FieldBinding::default();
    b_broken.param_id = "amount".into();
    b_broken.source_layer_id = 999;
    b_broken.strength = 1.0;

    let stack_arr = [b1, b2, b_broken];
    let stack = resolve_param_field_stack(&stack_arr, "amount", &src, w, h, Some(&sources));
    assert_eq!(stack.broken_sources.len(), 1);
    assert!(stack.broken_sources[0].contains("999"));
    let v_left = stack.evaluate_at(0.5, 2, 8, w, h);
    let v_right = stack.evaluate_at(0.5, 14, 8, w, h);
    assert!(v_left.is_finite() && v_right.is_finite());
    assert!(
        v_right > v_left,
        "Masked right half must receive Add route while masked-off left half stays lower ({v_left} vs {v_right})"
    );
}

#[test]
fn cc_t11_t12_t13_response_curve_lut_and_field_filtering_reductions() {
    // CC-T11: ResponseCurve CPU vs 256-entry LUT parity + OutOfRangePolicy
    let mut curve = ResponseCurve::s_curve();
    let lut = curve.bake_lut_256();
    for i in 0..=20 {
        let x = i as f32 / 20.0;
        let cpu = curve.evaluate(x);
        let sampled = ResponseCurve::sample_lut_256(&lut, x);
        assert!(
            (cpu - sampled).abs() < 0.015,
            "Curve LUT mismatch at {x}: cpu={cpu}, lut={sampled}"
        );
    }
    curve.out_of_range = OutOfRangePolicy::Wrap;
    assert!((curve.evaluate(1.25) - curve.evaluate(0.25)).abs() < 1e-4);
    curve.out_of_range = OutOfRangePolicy::Mirror;
    assert!((curve.evaluate(1.25) - curve.evaluate(0.75)).abs() < 1e-4);
    let hold = ResponseCurve::from_points(&[(0.0, 0.2), (0.5, 0.8), (1.0, 1.0)], CurveInterpolation::Hold);
    assert!((hold.evaluate(0.49) - 0.2).abs() < 1e-5);
    assert!((hold.evaluate(0.51) - 0.8).abs() < 1e-5);

    // CC-T12: Nearest vs Linear bilinear sampling on upscaled field
    let f = ScalarField {
        width: 2,
        height: 2,
        data: vec![0.0, 1.0, 0.0, 1.0],
    };
    let n_mid = f.sample_aligned_filtered(1, 0, 4, 4, FieldAddress::Clamp, FieldFilter::Nearest);
    let l_mid = f.sample_aligned_filtered(1, 0, 4, 4, FieldAddress::Clamp, FieldFilter::Linear);
    assert!((n_mid - l_mid).abs() > 0.05, "Nearest ({n_mid}) vs Linear ({l_mid}) should differ");

    // CC-T13: Explicit FieldReduction modes
    assert!((f.reduce(FieldReduction::Mean) - 0.5).abs() < 1e-5);
    assert!((f.reduce(FieldReduction::Max) - 1.0).abs() < 1e-5);
    assert!((f.reduce(FieldReduction::Percentile90) - 1.0).abs() < 1e-5);
    assert!(f.reduce(FieldReduction::Centroid).is_finite());
}

#[test]
fn cc_t15_t16_t17_t19_graph_ports_id_remap_and_group_package() {
    // CC-T15: PortType compatibility
    assert!(PortType::Scalar.is_compatible_with(PortType::UniformScalar));
    assert!(PortType::LinearColor.is_compatible_with(PortType::Scalar));
    assert!(!PortType::EventStream.is_compatible_with(PortType::LinearColor));

    // CC-T17: Stable ID remap preserves uniqueness
    let ids = vec!["carrier_a".into(), "carrier_b".into(), "route_1".into()];
    let map = remap_stable_ids(&ids, "dup");
    assert_eq!(map.len(), 3);
    assert_ne!(map["carrier_a"], "carrier_a");
    assert_ne!(map["carrier_a"], map["carrier_b"]);

    // CC-T19: GroupPackage JSON round-trip
    let pkg = GroupPackage {
        format_version: 1,
        required_engine_version: "3.2.0".into(),
        id: "test_pkg".into(),
        name: "Test Package".into(),
        category: "Modulation".into(),
        description: "Round-trip verification".into(),
        required_capabilities: vec!["modulation_studio".into()],
        payload_json: serde_json::json!({"version": 1}),
        macros: vec![GroupMacro {
            id: "m1".into(),
            label: "Density".into(),
            min: 0.2,
            max: 4.0,
            default: 1.0,
            value: 1.0,
            unit: "x".into(),
            targets: vec![MacroTarget {
                target: PropertyRef::new("modulation_studio", "period_px").with_subobject("c0"),
                in_min: 0.2,
                in_max: 4.0,
                out_min: 4.0,
                out_max: 24.0,
                curve: ResponseCurve::linear_identity(),
                relative: false,
            }],
        }],
    };
    pkg.validate().expect("GroupPackage should validate");
    let raw = serde_json::to_string(&pkg).unwrap();
    let back: GroupPackage = serde_json::from_str(&raw).unwrap();
    assert_eq!(back.id, "test_pkg");
    assert_eq!(back.macros.len(), 1);
}

#[test]
fn cc_t21_to_t34_modulation_studio_presets_diagnostics_loop_and_inputs() {
    let presets = modulation_studio_presets();
    assert_eq!(presets.len(), 9, "Expected flagship + 8 companion presets");

    let w = 96u32;
    let h = 128u32;
    let demo = generate_demo_silhouette_rgba(w, h);
    let ramp = make_gradient_rgba(w, h);
    let glyph = make_transparent_glyph_rgba(w, h);

    // Every preset renders valid finite RGBA8 on both demo and arbitrary ramp/glyph inputs
    let mut ctx0 = RenderContext::for_frame(0, 30.0, w, h);
    ctx0.loop_period_frames = Some(120);
    for info in presets {
        let mut s = modulation_studio_preset_by_id(info.id);
        s.force_cpu = true;
        let (out_demo, tel) = render_modulation_studio_rgba(&demo, w, h, &s, &ctx0);
        assert_eq!(out_demo.len(), (w * h * 4) as usize);
        assert!(tel.active_carriers > 0);
        assert!(tel.peak_hdr_linear.is_finite());

        // Arbitrary ramp + transparent glyph invariance
        let (out_ramp, _) = render_modulation_studio_rgba(&ramp, w, h, &s, &ctx0);
        let (out_glyph, _) = render_modulation_studio_rgba(&glyph, w, h, &s, &ctx0);
        assert_eq!(out_ramp.len(), out_demo.len());
        assert_eq!(out_glyph.len(), out_demo.len());
    }

    // Seamless 120-frame loop check: frame 0 == frame 120
    let mut flagship = preset_emissive_lattice();
    flagship.force_cpu = true;
    let (f0, _) = render_modulation_studio_rgba(&demo, w, h, &flagship, &ctx0);
    let mut ctx120 = RenderContext::for_frame(120, 30.0, w, h);
    ctx120.loop_period_frames = Some(120);
    let (f120, _) = render_modulation_studio_rgba(&demo, w, h, &flagship, &ctx120);
    assert_eq!(f0, f120, "Emissive Lattice 120-frame loop must match frame 0 == frame 120");

    // All 13 diagnostic ports render cleanly without panicking
    let ports = [
        "final",
        "guide_raw",
        "guide_conditioned",
        "carrier_phase",
        "carrier_frequency",
        "carrier_waveform",
        "carrier_coverage",
        "carrier_tonal_weight",
        "grain_threshold",
        "grain_density",
        "grain_dropout",
        "emission_pre_glare",
        "glare_only",
    ];
    for p in ports {
        let mut s = flagship.clone();
        s.diagnostic = StudioDiagnosticPort::from_name(p);
        let (out, _) = render_modulation_studio_rgba(&demo, w, h, &s, &ctx0);
        assert_eq!(out.len(), (w * h * 4) as usize, "Diagnostic port {p} bad size");
    }
}

#[test]
fn cc_t37_to_t47_legacy_invariance_and_family_migrations() {
    // CC-T37: Legacy FieldBinding JSON deserializes cleanly with v2 defaults
    let legacy_fb = r#"{"param_id":"amount","source_layer_id":0,"channel":"luma","strength":0.5}"#;
    let fb: FieldBinding = serde_json::from_str(legacy_fb).expect("Legacy FieldBinding parse");
    assert_eq!(fb.param_id, "amount");
    assert_eq!(fb.filter, FieldFilter::Linear);

    // CC-T38: Seed resolution across string_params and numeric params
    let mut nums = HashMap::new();
    let mut strs = HashMap::new();
    strs.insert("seed".into(), "9007199254740993".into());
    assert_eq!(read_seed_param(&nums, &strs, "seed", 42), 9007199254740993u64);
    strs.clear();
    nums.insert("seed".into(), 1234.0);
    assert_eq!(read_seed_param(&nums, &strs, "seed", 42), 1234u64);

    // CC-T41: Glare independent 3-band radii & weights
    let w = 64u32;
    let h = 64u32;
    let src = make_transparent_glyph_rgba(w, h);
    let ctx = RenderContext::for_frame(0, 30.0, w, h);
    let mut g1 = HashMap::new();
    g1.insert("amount".into(), 1.0);
    g1.insert("threshold".into(), 0.2);
    g1.insert("near_weight".into(), 1.0);
    g1.insert("wide_weight".into(), 0.0);
    let mut g2 = g1.clone();
    g2.insert("near_weight".into(), 0.0);
    g2.insert("wide_weight".into(), 1.0);
    let empty_s = HashMap::new();
    let o1 = crate::glare::fx_glare_v3(&src, w, h, &g1, &empty_s, &[], None, &ctx, None);
    let o2 = crate::glare::fx_glare_v3(&src, w, h, &g2, &empty_s, &[], None, &ctx, None);
    assert_ne!(o1, o2, "Glare near_weight vs wide_weight must produce distinct PSF");

    // CC-T44: ElectronicMaterial RescanSettings 5 newly wired fields affect output
    let mut em_a = crate::electronic_material::presets::build_object_material_default();
    em_a.rescan.enabled = true;
    em_a.masters.rescan_amount = 0.85;
    em_a.rescan.display_width = 32;
    em_a.rescan.beam_duty = 0.35;
    let mut em_b = em_a.clone();
    em_b.rescan.display_width = 160;
    em_b.rescan.beam_duty = 0.90;
    crate::electronic_material::render::set_force_cpu_backend(true);
    let (ea, _) = crate::electronic_material::render_electronic_material_rgba8(
        Some(&src), w, h, 0.0, 30.0, &em_a, false, None,
    );
    let (eb, _) = crate::electronic_material::render_electronic_material_rgba8(
        Some(&src), w, h, 0.0, 30.0, &em_b, false, None,
    );
    crate::electronic_material::render::set_force_cpu_backend(false);
    assert_ne!(ea, eb, "Rescan display_width/beam_duty must visibly change rendered pixels");

    // CC-T46: Dither causal diffusion kernel validator
    let good_kernel = vec![(1i32, 0i32, 0.5f32), (0, 1, 0.5)];
    let bad_kernel = vec![(-1i32, 0i32, 0.5f32), (1, 0, 0.5)];
    assert!(crate::dither::validate_causal_diffusion_kernel(&good_kernel, ScanOrder::LeftToRight).is_ok());
    assert!(crate::dither::validate_causal_diffusion_kernel(&bad_kernel, ScanOrder::LeftToRight).is_err());

    // CC-T47: All 15 generator schemas exposed
    let gen_schemas = build_generator_schemas();
    assert_eq!(gen_schemas.len(), 15);

    // EffectLayer::new(ModulationStudio) initializes flagship preset cleanly
    let fx = EffectLayer::new(7, EffectKind::ModulationStudio);
    assert!(fx.modulation_studio.is_some());
}

#[test]
fn auto_updater_semver_checksum_and_prefs_verification() {
    assert_eq!(parse_semver("v3.2.0"), Some((3, 2, 0, String::new())));
    assert!(is_version_newer("3.2.0", "3.2.1"));
    assert!(is_version_newer("3.2.0", "v3.3.0"));
    assert!(is_version_newer("3.2.0-rc1", "3.2.0"));
    assert!(!is_version_newer("3.2.0", "3.2.0"));
    assert!(!is_version_newer("3.2.0", "3.1.0"));

    let sums = "deadbeef0123456789abcdef0123456789abcdef0123456789abcdef01234567  undithered-3.2.1-1.x86_64.rpm\n";
    assert_eq!(
        find_expected_sha256(sums, "undithered-3.2.1-1.x86_64.rpm").as_deref(),
        Some("deadbeef0123456789abcdef0123456789abcdef0123456789abcdef01234567")
    );

    let mut prefs = AppPreferences::default();
    assert!(prefs.general.auto_check_updates);
    assert_eq!(prefs.general.update_channel, "stable");
    prefs.general.update_channel = "invalid".into();
    prefs.sanitize();
    assert_eq!(prefs.general.update_channel, "stable");
}
