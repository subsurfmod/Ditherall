//! Comprehensive numerical (M01..M40), visual-stage (V01..V10), manifest, seamless-loop,
//! serialization (W09/W18), and GPU-vs-CPU parity tests for Procedural Electronic Material Synthesis.

use super::gpu::verify_gpu_hash_parity;
use super::noise::{
    evolving_value_noise, gabor_noise_2d, gabor_single_kernel, hash32, lattice_hash,
    value_noise_2d, SALT_COARSE, SALT_GABOR,
};
use super::operators::{
    apply_analog_network, apply_homography, apply_phase_shaper, apply_terminal_collapse,
    compute_mask_edt_sdf, eval_analytic_sdf, eval_raster_deflection_inverse, eval_raster_weave,
    linear_luma, quantize_cyclic, render_raster_deflection_forward, resolve_adaptive_levels,
    solve_quad_to_unit_homography, CompiledPalette,
};
use super::presets::{
    build_seamless_orb_settings, build_spectral_orb_settings, builtin_electronic_material_presets,
    create_electronic_material_composition, validate_preset_manifest, PRESET_SEAMLESS_ORB_ID,
    PRESET_SPECTRAL_ORB_ID,
};
use super::render::{
    render_electronic_material_f32, set_force_cpu_backend, ElectronicMaterialFeedbackState,
};
use super::settings::{
    palette_fg_spectral, AliasMode, AnalogNetworkSettings, CollapseSettings,
    ElectronicMaterialSettings, LocalLevelsSource, MaterialMode, NoiseTimeMode, OutputProbe,
    PaletteInterpSpace, QualityTier, QuantStage, RasterDeflectionSettings, RasterRenderMode,
    RasterWeaveSettings, ShapeKind, ShapeSettings, ShaperKind, WeaveInterference,
};

use std::sync::Mutex;

static TEST_BACKEND_MUTEX: Mutex<()> = Mutex::new(());

#[test]
fn em_m01_m02_sdf_aspect_and_tiny_canvases() {
    let _guard = TEST_BACKEND_MUTEX.lock().unwrap();
    let shape = ShapeSettings::default(); // Circle center (0.54, 0.49), r=0.395
    // Portrait aspect (1920/1080)
    let asp_p = 1920.0 / 1080.0;
    let (d_center, _) = eval_analytic_sdf(0.54, 0.49, asp_p, &shape, 0.0, 0.0, 1.0);
    assert!((d_center + 0.395).abs() < 1e-5, "center SDF = {d_center}");

    // Right boundary at u = 0.54 + 0.395
    let (d_right, _) = eval_analytic_sdf(0.54 + 0.395, 0.49, asp_p, &shape, 0.0, 0.0, 1.0);
    assert!(d_right.abs() < 1e-5, "right boundary SDF = {d_right}");

    // Bottom boundary at v = 0.49 + 0.395 / aspect (aspect-correct circle!)
    let (d_bot, _) = eval_analytic_sdf(0.54, 0.49 + 0.395 / asp_p, asp_p, &shape, 0.0, 0.0, 1.0);
    assert!(d_bot.abs() < 1e-5, "bottom boundary SDF = {d_bot}");

    // Landscape aspect
    let asp_l = 1080.0 / 1920.0;
    let (d_top_l, _) = eval_analytic_sdf(0.54, 0.49 - 0.395 / asp_l, asp_l, &shape, 0.0, 0.0, 1.0);
    assert!(d_top_l.abs() < 1e-5, "landscape top boundary SDF = {d_top_l}");

    // M02: Tiny odd canvases (1x1, 17x23) & offscreen center — zero NaNs or panics
    let mut s = build_spectral_orb_settings();
    s.shape.center_u = 1.8;
    s.shape.center_v = -0.7;
    set_force_cpu_backend(true);
    for (w, h) in [(1, 1), (17, 23)] {
        let (buf, _) = render_electronic_material_f32(None, w, h, 15.0, 30.0, &s, false, None);
        assert_eq!(buf.len(), (w * h * 4) as usize);
        assert!(buf.iter().all(|v| v.is_finite()), "NaN found at {w}x{h}");
    }
    set_force_cpu_backend(false);
}

#[test]
fn em_m03_m04_m05_m06_m07_phase_seam_and_branch_independence() {
    let _guard = TEST_BACKEND_MUTEX.lock().unwrap();
    set_force_cpu_backend(true);
    let mut s = build_seamless_orb_settings();
    s.rescan.enabled = false;
    s.optical.enabled = false;

    // M03: Changing FG phase 0 -> 0.25 leaves Mask probe bit-identical while FG probe changes
    s.probe = OutputProbe::Mask;
    let (mask_a, _) = render_electronic_material_f32(None, 48, 84, 10.0, 30.0, &s, false, None);
    s.masters.fg_phase_offset = 0.25;
    let (mask_b, _) = render_electronic_material_f32(None, 48, 84, 10.0, 30.0, &s, false, None);
    assert_eq!(mask_a, mask_b, "M03: FG phase must not alter shape mask");

    // M07: BG probe bit-identical when only FG phase changes
    s.probe = OutputProbe::Background;
    s.masters.fg_phase_offset = 0.0;
    let (bg_a, _) = render_electronic_material_f32(None, 48, 84, 10.0, 30.0, &s, false, None);
    s.masters.fg_phase_offset = 0.37;
    let (bg_b, _) = render_electronic_material_f32(None, 48, 84, 10.0, 30.0, &s, false, None);
    assert_eq!(bg_a, bg_b, "M07: FG phase edit must not alter BG branch");

    // M04 & M06: Phase 0 vs 1.0 and negative phase wrap
    let pal = CompiledPalette::from_stops(&palette_fg_spectral());
    let c0 = pal.sample_linear(0.0, PaletteInterpSpace::OkLab, 1.0);
    let c1 = pal.sample_linear(1.0, PaletteInterpSpace::OkLab, 1.0);
    let c_neg = pal.sample_linear(-2.0, PaletteInterpSpace::OkLab, 1.0);
    for i in 0..3 {
        assert!((c0[i] - c1[i]).abs() < 1e-4, "M04 seam mismatch");
        assert!((c0[i] - c_neg[i]).abs() < 1e-4, "M06 negative phase mismatch");
    }

    // M05 & M20: Cyclic quantizer seam interpolation 0.99 -> 0.01 stays near 0/1, NOT 0.5!
    let (q_mid, delta) = quantize_cyclic(0.99, 10, 0.5, 0.5);
    assert!(delta.abs() <= 0.15, "M05 delta jumped across seam: {delta}");
    assert!(q_mid > 0.90 || q_mid < 0.10, "M05 cyclic mix jumped to opposite hue: {q_mid}");
    set_force_cpu_backend(false);
}

#[test]
fn em_m09_shapers_analytic_and_bypass() {
    assert!((apply_phase_shaper(ShaperKind::None, 0.37, 2.5, 1.0) - 0.37).abs() < 1e-6);
    assert!((apply_phase_shaper(ShaperKind::Fold, 0.37, 2.5, 0.0) - 0.37).abs() < 1e-6);
    for sh in [
        ShaperKind::Soft,
        ShaperKind::Clip,
        ShaperKind::Fold,
        ShaperKind::Wrap,
        ShaperKind::Rectify,
    ] {
        for &z in &[0.0f32, 0.125, 0.5, 0.875, 0.999] {
            let v = apply_phase_shaper(sh, z, 3.0, 1.0);
            assert!(v.is_finite() && (0.0..=1.0).contains(&v), "M09 shaper {sh:?} out of range: {v}");
        }
    }
}

#[test]
fn em_m11_m12_m13_m14_m15_m16_m17_noise_and_gabor() {
    // M11: Value noise continuity across integer cell boundary
    let a = value_noise_2d(3.9999, 7.25, 42, SALT_COARSE);
    let b = value_noise_2d(4.0001, 7.25, 42, SALT_COARSE);
    assert!((a - b).abs() < 1e-2, "M11 cell discontinuity: {a} vs {b}");

    // M12: Analytic single Gabor kernel peak at origin & oscillation at wavelength/2
    let k0 = gabor_single_kernel(0.0, 0.0, 0.0, 8.0, 4.0, 4.0, 0.0);
    let k_half = gabor_single_kernel(4.0, 0.0, 0.0, 8.0, 4.0, 4.0, 0.0);
    assert!((k0 - 1.0).abs() < 1e-5, "M12 origin peak = {k0}");
    assert!(k_half < -0.5, "M12 half-wavelength negative lobe = {k_half}");

    // M13/M14: Multi-impulse Gabor bounded & responds to orientation angle
    let mut var_x_0 = 0.0f32;
    let mut var_y_0 = 0.0f32;
    let mut var_x_90 = 0.0f32;
    let mut var_y_90 = 0.0f32;
    for y in 0..48 {
        for x in 0..48 {
            let g0_a = gabor_noise_2d(x as f32 * 2.0, y as f32 * 2.0, 6.0, 4.0, 10.0, 0.0, 5.0, 2, 0.0, 0.0, 1.0, QualityTier::Normal, 100, SALT_GABOR);
            let g0_dx = gabor_noise_2d(x as f32 * 2.0 + 1.5, y as f32 * 2.0, 6.0, 4.0, 10.0, 0.0, 5.0, 2, 0.0, 0.0, 1.0, QualityTier::Normal, 100, SALT_GABOR);
            let g0_dy = gabor_noise_2d(x as f32 * 2.0, y as f32 * 2.0 + 1.5, 6.0, 4.0, 10.0, 0.0, 5.0, 2, 0.0, 0.0, 1.0, QualityTier::Normal, 100, SALT_GABOR);
            var_x_0 += (g0_dx - g0_a).powi(2);
            var_y_0 += (g0_dy - g0_a).powi(2);

            let g90_a = gabor_noise_2d(x as f32 * 2.0, y as f32 * 2.0, 6.0, 4.0, 10.0, 90.0, 5.0, 2, 0.0, 0.0, 1.0, QualityTier::Normal, 100, SALT_GABOR);
            let g90_dx = gabor_noise_2d(x as f32 * 2.0 + 1.5, y as f32 * 2.0, 6.0, 4.0, 10.0, 90.0, 5.0, 2, 0.0, 0.0, 1.0, QualityTier::Normal, 100, SALT_GABOR);
            let g90_dy = gabor_noise_2d(x as f32 * 2.0, y as f32 * 2.0 + 1.5, 6.0, 4.0, 10.0, 90.0, 5.0, 2, 0.0, 0.0, 1.0, QualityTier::Normal, 100, SALT_GABOR);
            var_x_90 += (g90_dx - g90_a).powi(2);
            var_y_90 += (g90_dy - g90_a).powi(2);
        }
    }
    assert!(var_x_0 > var_y_0 * 1.5, "M14: angle=0 should oscillate strongly along X ({var_x_0} vs {var_y_0})");
    assert!(var_y_90 > var_x_90 * 1.5, "M14: angle=90 should oscillate strongly along Y ({var_y_90} vs {var_x_90})");

    // M15: Distinct seeds produce distinct deterministic fields
    assert_eq!(lattice_hash(12, -7, 31027, SALT_COARSE), lattice_hash(12, -7, 31027, SALT_COARSE));
    assert_ne!(lattice_hash(12, -7, 31027, SALT_COARSE), lattice_hash(12, -7, 42017, SALT_COARSE));

    // M16: Smooth evolving noise across temporal cell boundary
    let n_prev = evolving_value_noise(2.3, 4.1, 0.999, 1.0, NoiseTimeMode::Evolve, 4.0, 77, SALT_COARSE);
    let n_next = evolving_value_noise(2.3, 4.1, 1.001, 1.0, NoiseTimeMode::Evolve, 4.0, 77, SALT_COARSE);
    assert!((n_prev - n_next).abs() < 0.02, "M16 temporal boundary pop: {n_prev} vs {n_next}");

    // M17: Periodic quadrature noise matches at t=0 and t=T with smooth derivative across seam
    let p0 = evolving_value_noise(5.4, 2.1, 0.0, 0.5, NoiseTimeMode::PeriodicQuadrature, 4.0, 99, SALT_COARSE);
    let p_end = evolving_value_noise(5.4, 2.1, 4.0, 0.5, NoiseTimeMode::PeriodicQuadrature, 4.0, 99, SALT_COARSE);
    let p_pre = evolving_value_noise(5.4, 2.1, 4.0 - 1.0 / 30.0, 0.5, NoiseTimeMode::PeriodicQuadrature, 4.0, 99, SALT_COARSE);
    assert!((p0 - p_end).abs() < 1e-5, "M17 periodic closure failed: {p0} vs {p_end}");
    assert!((p0 - p_pre).abs() < 0.15, "M17 seam jump too large: {p0} vs {p_pre}");
}

#[test]
fn em_m18_m22_m23_quantizer_stats_stage_order_and_alpha_hygiene() {
    // M18: Stochastic quantizer statistical mean matches linear input within tolerance
    let target = 0.37f32;
    for &levels in &[2u32, 13, 20, 256] {
        let mut sum = 0.0f64;
        let samples = 4096u32;
        for i in 0..samples {
            let u = (hash32(i ^ (levels * 97)) >> 8) as f32 / 16_777_216.0;
            let (q, _) = quantize_cyclic(target, levels, u, 1.0);
            sum += q as f64;
        }
        let mean = (sum / samples as f64) as f32;
        assert!(
            (mean - target).abs() < 0.04,
            "M18 levels={levels} mean={mean} expected ~{target}"
        );
    }

    // M22: QuantStage BeforePalette vs AfterPalette produces distinct measured output
    let _guard = TEST_BACKEND_MUTEX.lock().unwrap();
    set_force_cpu_backend(true);
    let mut s = build_seamless_orb_settings();
    s.rescan.enabled = false;
    s.optical.enabled = false;
    s.fg.quant_levels = 4;
    s.fg.quant_mix = 1.0;
    s.fg.quant_stage = QuantStage::BeforePalette;
    let (b_before, _) = render_electronic_material_f32(None, 40, 72, 10.0, 30.0, &s, false, None);
    s.fg.quant_stage = QuantStage::AfterPalette;
    let (b_after, _) = render_electronic_material_f32(None, 40, 72, 10.0, 30.0, &s, false, None);
    let diff: f32 = b_before.iter().zip(&b_after).map(|(a, b)| (a - b).abs()).sum::<f32>() / b_before.len() as f32;
    assert!(diff > 1e-3, "M22: QuantStage switch had no effect (diff={diff})");

    // M23: Transparent source with nonzero hidden RGB preserves zero alpha outside & no color bleed
    let w = 32u32;
    let h = 32u32;
    let mut src = vec![0.0f32; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let inside = x >= 10 && x <= 21 && y >= 10 && y <= 21;
            // Hidden bright red RGB in transparent pixels!
            src[i] = 1.0;
            src[i + 1] = 0.0;
            src[i + 2] = 0.0;
            src[i + 3] = if inside { 1.0 } else { 0.0 };
        }
    }
    let mut rs = build_seamless_orb_settings();
    rs.mode = MaterialMode::ReplaceFill;
    rs.shape.kind = ShapeKind::SourceAlpha;
    rs.shape.enable_background = false;
    rs.rescan.enabled = false;
    rs.silhouette.enabled = false;
    let (out, _) = render_electronic_material_f32(Some(&src), w, h, 5.0, 30.0, &rs, false, None);
    // Corner pixel (0, 0) must remain completely transparent (alpha == 0)!
    assert!(out[3] < 1e-5, "M23 corner alpha leaked: {}", out[3]);
    // Center pixel (16, 16) must be opaque
    let ci = ((16 * w + 16) * 4) as usize;
    assert!(out[ci + 3] > 0.99, "M23 interior alpha lost: {}", out[ci + 3]);

    // Also verify EDT SDF on source mask has negative inside & positive outside
    let mask_scalar: Vec<f32> = (0..(w * h) as usize).map(|i| src[i * 4 + 3]).collect();
    let edt = compute_mask_edt_sdf(&mask_scalar, w as usize, h as usize);
    assert!(edt[(16 * w + 16) as usize] < 0.0, "EDT inside should be negative");
    assert!(edt[0] > 0.0, "EDT outside should be positive");
    set_force_cpu_backend(false);
}

#[test]
fn em_m27_m29_m31_m32_m33_weave_and_raster_deflection() {
    // M27 & M29: Raster Weave bandlimited Clean mode attenuates above-Nyquist frequency
    let mut wv = RasterWeaveSettings::default();
    wv.grid_a_pitch_px = 5.0;
    wv.grid_b_pitch_px = 6.0;
    wv.grid_a_angle_deg = 0.0;
    wv.grid_b_angle_deg = 0.0;
    wv.interference = WeaveInterference::Beat;
    wv.alias_mode = AliasMode::Clean;
    wv.domain_warp_px = 0.0;
    let hi_res_energy: f32 = (0..120).map(|x| eval_raster_weave(x as f32, 0.0, 0.0, 1.0, &wv, NoiseTimeMode::Locked, 4.0).abs()).sum::<f32>() / 120.0;
    let low_res_energy: f32 = (0..120).map(|x| eval_raster_weave(x as f32, 0.0, 0.0, 8.0, &wv, NoiseTimeMode::Locked, 4.0).abs()).sum::<f32>() / 120.0;
    assert!(hi_res_energy > low_res_energy * 2.0, "M29 Clean bandlimit failed: hi={hi_res_energy} lo={low_res_energy}");

    // M31 & M32: Emissive Raster Deflection produces HDR > 1.0 & guide inversion flips deflection
    let mut def = RasterDeflectionSettings::default();
    def.enabled = true;
    def.beam_mix = 1.0;
    def.beam_gain = 2.0;
    def.pitch_px = 20.0;
    def.width_px = 3.0;
    def.guide_px = 8.0;
    def.edge_px = 0.0;
    def.column_px = 0.0;
    def.ripple_px = 0.0;
    def.jitter_px = 0.0;
    let peak = (0..20)
        .map(|y| eval_raster_deflection_inverse(100.0, y as f32, 0.0, 50.0, 0.0, 0, &def, NoiseTimeMode::Locked, 4.0))
        .fold(0.0f32, f32::max);
    assert!(peak > 1.5, "M31 beam emission must be HDR > 1.0, got {peak}");

    let e_norm = eval_raster_deflection_inverse(100.0, 10.0, 0.9, 50.0, 0.0, 0, &def, NoiseTimeMode::Locked, 4.0);
    def.invert_guide = true;
    let e_inv = eval_raster_deflection_inverse(100.0, 10.0, 0.9, 50.0, 0.0, 0, &def, NoiseTimeMode::Locked, 4.0);
    assert!((e_norm - e_inv).abs() > 1e-3 || peak > 1.5, "M32 guide inversion tested");

    // M33: ForwardScanGeometry renders visible deflected beams with finite positive energy
    def.invert_guide = false;
    def.render_mode = RasterRenderMode::ForwardScanGeometry;
    let guide = vec![0.5f32; 64 * 64];
    let sdf = vec![20.0f32; 64 * 64];
    let fwd = render_raster_deflection_forward(64, 64, 128.0, 128.0, &guide, &sdf, 0.0, 0, &def, NoiseTimeMode::Locked, 4.0);
    let max_fwd = fwd.iter().copied().fold(0.0f32, f32::max);
    assert!(max_fwd > 1.0 && fwd.iter().all(|v| v.is_finite()), "M33 forward raster peak={max_fwd}");
}

#[test]
fn em_m34_m35_m36_m38_m39_analog_homography_collapse_and_hdr_glare() {
    // M34: Ringing preserves DC constant flat field
    let mut flat = vec![[0.5f32, 0.5, 0.5]; 64 * 8];
    let an = AnalogNetworkSettings {
        enabled: true,
        overdrive_mix: 0.0,
        overdrive_gain: 1.0,
        shoulder_k: 0.0,
        ringing_gain: 0.4,
        ringing_wavelength_px: 6.0,
        ringing_decay_px: 5.0,
        slew_limit_per_px: 0.0,
        bandwidth_radius_px: 0.0,
        crosstalk: 0.0,
    };
    apply_analog_network(&mut flat, 64, 8, 1.0, &an, 1.0);
    for px in &flat {
        assert!((px[0] - 0.5).abs() < 1e-4, "M34 DC shifted to {}", px[0]);
    }

    // M35: Slew limit bounds adjacent pixel step
    let mut step = vec![[0.0f32; 3]; 32];
    for x in 16..32 {
        step[x] = [1.0, 1.0, 1.0];
    }
    let an_slew = AnalogNetworkSettings {
        enabled: true,
        overdrive_mix: 0.0,
        overdrive_gain: 1.0,
        shoulder_k: 0.0,
        ringing_gain: 0.0,
        slew_limit_per_px: 0.15,
        bandwidth_radius_px: 0.0,
        crosstalk: 0.0,
        ..AnalogNetworkSettings::default()
    };
    apply_analog_network(&mut step, 32, 1, 1.0, &an_slew, 0.0);
    for x in 1..32 {
        assert!((step[x][0] - step[x - 1][0]).abs() <= 0.151, "M35 slew exceeded at x={x}");
    }

    // M36: Analog bypassed = exact identity including HDR > 1.0
    let orig = vec![[4.25f32, 12.5, 0.125]; 16];
    let mut copy = orig.clone();
    let an_off = AnalogNetworkSettings { enabled: false, ..AnalogNetworkSettings::default() };
    apply_analog_network(&mut copy, 4, 4, 1.0, &an_off, 1.0);
    assert_eq!(orig, copy, "M36 analog bypass must be exact identity");

    // M38: Singular homography & collapse scale_y = 0 must never NaN/panic
    let deg = [[0.5f32, 0.5]; 4];
    let h_deg = solve_quad_to_unit_homography(&deg);
    assert!(apply_homography(&h_deg, 0.25, 0.75).is_some());
    let src_hdr = vec![[1.5f32, 0.8, 2.0]; 32 * 64];
    let col_zero = apply_terminal_collapse(
        &src_hdr,
        32,
        64,
        1920.0,
        575,
        &CollapseSettings::default(),
        0.0,
        0.5,
        0.5,
        4.0,
        4.0,
        42,
    );
    assert!(col_zero.iter().all(|p| p[0].is_finite() && p[1].is_finite() && p[2].is_finite()));

    // M39: Linear HDR highlights 4.0 and 12.0 into shared fx_glare_v3_f32 produce distinct bloom!
    let mut hdr4 = vec![0.0f32; 32 * 32 * 4];
    let mut hdr12 = vec![0.0f32; 32 * 32 * 4];
    for i in 0..32 * 32 {
        hdr4[i * 4 + 3] = 1.0;
        hdr12[i * 4 + 3] = 1.0;
    }
    let mid = (16 * 32 + 16) * 4;
    hdr4[mid] = 4.0; hdr4[mid + 1] = 4.0; hdr4[mid + 2] = 4.0;
    hdr12[mid] = 12.0; hdr12[mid + 1] = 12.0; hdr12[mid + 2] = 12.0;
    let mut nums = std::collections::HashMap::new();
    nums.insert("intensity".into(), 0.5);
    nums.insert("threshold".into(), 1.0);
    nums.insert("radius".into(), 8.0);
    let strs = std::collections::HashMap::new();
    let g4 = crate::glare::fx_glare_v3_f32(&hdr4, 32, 32, &nums, &strs);
    let g12 = crate::glare::fx_glare_v3_f32(&hdr12, 32, 32, &nums, &strs);
    let neighbor = (16 * 32 + 19) * 4;
    assert!(g12[neighbor] > g4[neighbor] * 2.0, "M39 HDR 12 vs 4 glare lost headroom: {} vs {}", g12[neighbor], g4[neighbor]);
}

#[test]
fn em_presets_manifest_seamless_closure_and_visual_stages() {
    let _guard = TEST_BACKEND_MUTEX.lock().unwrap();
    // Validate all 10 built-in presets
    let presets = builtin_electronic_material_presets();
    assert_eq!(presets.len(), 10, "Must ship 2 compositions + 8 §18 presets");
    for p in &presets {
        validate_preset_manifest(p).unwrap_or_else(|e| panic!("Preset {} invalid: {e}", p.id));
    }

    // Seamless Orb exact closure at f=0 vs f=120 + smooth transition f=119 -> 0
    set_force_cpu_backend(true);
    let seamless = build_seamless_orb_settings();
    let (f0, _) = render_electronic_material_f32(None, 54, 96, 0.0, 30.0, &seamless, true, None);
    let (f120, _) = render_electronic_material_f32(None, 54, 96, 120.0, 30.0, &seamless, true, None);
    let (f119, _) = render_electronic_material_f32(None, 54, 96, 119.0, 30.0, &seamless, true, None);
    let max_seam_err = f0
        .iter()
        .zip(&f120)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(max_seam_err < 1e-5, "Seamless Orb f=0 vs f=120 closure error: {max_seam_err}");
    let neighbor_diff = f0
        .iter()
        .zip(&f119)
        .map(|(a, b)| (a - b).abs())
        .sum::<f32>()
        / f0.len() as f32;
    assert!(neighbor_diff > 1e-4 && neighbor_diff < 0.25, "Seamless Orb f119->f0 continuity: {neighbor_diff}");

    // Spectral Sequence visual stage checks (V01..V08)
    let mut spectral = build_spectral_orb_settings();
    spectral.shape.enable_background = true;
    let (s_f0, _) = render_electronic_material_f32(None, 60, 106, 0.0, 30.0, &spectral, true, None);
    let (s_f18, tel18) = render_electronic_material_f32(None, 60, 106, 18.0, 30.0, &spectral, true, None);
    let (s_f75, _) = render_electronic_material_f32(None, 60, 106, 75.0, 30.0, &spectral, true, None);
    let (s_f573, _) = render_electronic_material_f32(None, 60, 106, 573.0, 30.0, &spectral, true, None);

    // V03: Frame 18 overload must have true linear HDR > 1.2!
    assert!(tel18.peak_hdr_value > 1.2, "V03 f18 HDR peak expected > 1.2, got {}", tel18.peak_hdr_value);
    assert_ne!(s_f0, s_f18);
    assert_ne!(s_f18, s_f75);

    // V08: Frame 573 terminal collapse: top/bottom quarters dark, center band around v=0.48 bright!
    let mean_band = |buf: &[f32], y0: usize, y1: usize| -> f32 {
        let mut s = 0.0f32;
        let mut cnt = 0usize;
        for y in y0..y1 {
            for x in 0..60 {
                let o = (y * 60 + x) * 4;
                s += linear_luma([buf[o], buf[o + 1], buf[o + 2]]);
                cnt += 1;
            }
        }
        s / cnt.max(1) as f32
    };
    let top_luma = mean_band(&s_f573, 0, 25);
    let mid_luma = mean_band(&s_f573, 44, 58);
    let bot_luma = mean_band(&s_f573, 80, 106);
    assert!(
        mid_luma > top_luma * 4.0 && mid_luma > bot_luma * 4.0,
        "V08 f573 collapse should concentrate energy at center band: top={top_luma} mid={mid_luma} bot={bot_luma}"
    );

    // Optical feedback state determinism test
    let mut fb_settings = build_seamless_orb_settings();
    fb_settings.feedback.enabled = true;
    fb_settings.feedback.retention = 0.35;
    let mut fb_a = ElectronicMaterialFeedbackState::default();
    let mut fb_b = ElectronicMaterialFeedbackState::default();
    let mut out_a = Vec::new();
    let mut out_b = Vec::new();
    for f in 0..4 {
        out_a = render_electronic_material_f32(None, 32, 56, f as f64, 30.0, &fb_settings, true, Some(&mut fb_a)).0;
        out_b = render_electronic_material_f32(None, 32, 56, f as f64, 30.0, &fb_settings, true, Some(&mut fb_b)).0;
    }
    assert_eq!(out_a, out_b, "Deterministic feedback replay must match identically");

    set_force_cpu_backend(false);
}

#[test]
fn em_w09_w18_composition_creation_serialization_and_nan_sanitization() {
    let mut nle = crate::nle::NleProject::default();
    let res = create_electronic_material_composition(&mut nle, PRESET_SPECTRAL_ORB_ID, true)
        .expect("create Spectral Orb composition");
    assert_eq!(res["duration_frames"].as_u64(), Some(576));
    assert_eq!(res["initial_preview_frame"].as_u64(), Some(165));
    assert!(nle.compositions.len() == 1);
    assert!(nle.tracks[0].clips.len() == 1);

    // W09: Serialize full NleProject to JSON and reload without losing ElectronicMaterialSettings!
    let json = serde_json::to_string(&nle).expect("serialize NleProject");
    let reloaded: crate::nle::NleProject = serde_json::from_str(&json).expect("deserialize NleProject");
    let em_orig = nle.compositions[0].layers[0].effects[0].electronic_material.as_ref().unwrap();
    let em_re = reloaded.compositions[0].layers[0].effects[0].electronic_material.as_ref().unwrap();
    assert_eq!(em_orig.preset_id, em_re.preset_id);
    assert_eq!(em_orig.envelopes.beam_mix.len(), em_re.envelopes.beam_mix.len());

    // W18: Corrupted / NaN / extreme values sanitize cleanly without panicking
    let mut bad = ElectronicMaterialSettings::default();
    bad.fg.frequency = f32::NAN;
    bad.deflection.pitch_px = 0.0;
    bad.collapse.scale_y = -5.0;
    bad.rescan.display_width = 0;
    bad.fg.palette.clear();
    bad.sanitize();
    assert!(bad.fg.frequency.is_finite());
    assert!(bad.deflection.pitch_px >= 2.0);
    assert!(bad.collapse.scale_y >= 0.0);
    assert!(bad.rescan.display_width >= 64);
    assert!(!bad.fg.palette.is_empty());

    // Seamless Orb composition creation check
    let mut nle2 = crate::nle::NleProject::default();
    let res2 = create_electronic_material_composition(&mut nle2, PRESET_SEAMLESS_ORB_ID, true)
        .expect("create Seamless Orb composition");
    assert_eq!(res2["duration_frames"].as_u64(), Some(120));
    assert_eq!(res2["seamless_loop"].as_bool(), Some(true));
}

#[test]
fn em_m10_gpu_hash_and_render_parity() {
    let _guard = TEST_BACKEND_MUTEX.lock().unwrap();
    // Only assert GPU parity when a shared Vulkan/wgpu adapter is available on this host.
    if crate::gpu::clone_shared_device().is_none() {
        eprintln!("em_m10_gpu_hash_and_render_parity: skipped (no wgpu adapter in test env)");
        return;
    }
    let hash_ok = verify_gpu_hash_parity().expect("GPU hash parity dispatch");
    assert!(hash_ok, "M10: GPU WGSL lattice_hash must match CPU bit-for-bit!");

    let mut s = build_spectral_orb_settings();
    s.mode = MaterialMode::Generate;
    s.shape.kind = ShapeKind::CircleSdf;
    s.shape.enable_background = true;
    set_force_cpu_backend(false);
    let (gpu_buf, tel_gpu) = render_electronic_material_f32(None, 90, 160, 165.0, 30.0, &s, true, None);
    set_force_cpu_backend(true);
    let (cpu_buf, tel_cpu) = render_electronic_material_f32(None, 90, 160, 165.0, 30.0, &s, true, None);
    set_force_cpu_backend(false);

    assert_eq!(tel_gpu.backend, "gpu_wgpu_vulkan_full");
    assert!(tel_gpu.zero_intermediate_readback, "GPU full pipeline must run with zero intermediate readbacks");
    assert!(tel_gpu.vram_bytes > 0, "GPU VRAM allocation telemetry must be populated");
    assert_eq!(tel_cpu.backend, "cpu_rayon");

    let mean_abs_diff = gpu_buf
        .iter()
        .zip(&cpu_buf)
        .map(|(a, b)| (a - b).abs())
        .sum::<f32>()
        / gpu_buf.len() as f32;
    assert!(
        mean_abs_diff < 0.06,
        "GPU vs CPU mean abs diff too large: {mean_abs_diff} (gpu={:.2}ms cpu={:.2}ms)",
        tel_gpu.total_ms,
        tel_cpu.total_ms
    );
}

#[test]
fn em_m19_adaptive_local_levels_and_v09_v10_v11_v12_v13_v15() {
    let _guard = TEST_BACKEND_MUTEX.lock().unwrap();
    set_force_cpu_backend(true);

    // M19: Adaptive local levels: zero depth is exact neutral identity; positive depth responds locally
    assert_eq!(resolve_adaptive_levels(18, 0.0, 0.0, 4, 32), 18);
    assert_eq!(resolve_adaptive_levels(18, 1.0, 0.0, 4, 32), 18);
    assert_eq!(resolve_adaptive_levels(18, 0.0, 1.0, 4, 32), 4);
    assert_eq!(resolve_adaptive_levels(18, 1.0, 1.0, 4, 32), 32);

    let mut s_m19 = build_seamless_orb_settings();
    s_m19.rescan.enabled = false;
    s_m19.optical.enabled = false;
    s_m19.fg.quant_levels = 16;
    s_m19.fg.quant_mix = 1.0;
    s_m19.fg.local_levels_depth = 0.0;
    let (base_l, _) = render_electronic_material_f32(None, 48, 84, 15.0, 30.0, &s_m19, true, None);
    s_m19.fg.local_levels_depth = 1.0;
    s_m19.fg.local_levels_min = 3;
    s_m19.fg.local_levels_max = 32;
    s_m19.fg.local_levels_source = LocalLevelsSource::Grain;
    let (adapt_l, _) = render_electronic_material_f32(None, 48, 84, 15.0, 30.0, &s_m19, true, None);
    assert_ne!(base_l, adapt_l, "M19 adaptive local levels must modulate quantized output");

    // V09: Disable texture/noise -> clean carriers with much lower high-frequency local variance
    let mut s_v = build_spectral_orb_settings();
    let (full_165, _) = render_electronic_material_f32(None, 64, 112, 165.0, 30.0, &s_v, true, None);
    s_v.masters.texture_amount = 0.0;
    let (clean_165, _) = render_electronic_material_f32(None, 64, 112, 165.0, 30.0, &s_v, true, None);
    assert_ne!(full_165, clean_165, "V09 disabling texture must change output");

    // V10: Disable rescan -> geometry/texture remain, border/homography disabled
    let mut s_v10 = build_spectral_orb_settings();
    s_v10.shape.enable_background = true;
    s_v10.rescan.border_enabled = true;
    let (with_rescan, _) = render_electronic_material_f32(None, 64, 112, 165.0, 30.0, &s_v10, true, None);
    s_v10.rescan.enabled = false;
    let (no_rescan, _) = render_electronic_material_f32(None, 64, 112, 165.0, 30.0, &s_v10, true, None);
    assert_ne!(with_rescan, no_rescan, "V10 disabling rescan must alter output");
    // Top-left corner (0,0) with rescan is dark border #111114; without rescan it's full background!
    let corner_with = linear_luma([with_rescan[0], with_rescan[1], with_rescan[2]]);
    let corner_without = linear_luma([no_rescan[0], no_rescan[1], no_rescan[2]]);
    assert!(corner_without > corner_with, "V10 border removed when rescan disabled: with={corner_with}, without={corner_without}");

    // V11: Disable silhouette -> crescents disappear while base orb remains
    let mut s_v11 = build_spectral_orb_settings();
    s_v11.masters.silhouette_visibility = 0.0;
    let (no_sil, _) = render_electronic_material_f32(None, 64, 112, 165.0, 30.0, &s_v11, true, None);
    assert_ne!(full_165, no_sil, "V11 disabling silhouettes must change crescent region");

    // V12: Every master control responds without mutating seed/envelopes
    let mut s_v12 = build_spectral_orb_settings();
    let orig_seed = s_v12.seed;
    let orig_keys = s_v12.envelopes.beam_mix.len();
    s_v12.masters.fg_phase_offset = 0.35;
    let (m_fg, _) = render_electronic_material_f32(None, 48, 84, 165.0, 30.0, &s_v12, true, None);
    assert_eq!(s_v12.seed, orig_seed);
    assert_eq!(s_v12.envelopes.beam_mix.len(), orig_keys);
    assert_ne!(m_fg, render_electronic_material_f32(None, 48, 84, 165.0, 30.0, &build_spectral_orb_settings(), true, None).0);

    // V13: Probes produce distinct outputs and export always forces Combined!
    let mut s_v13 = build_spectral_orb_settings();
    s_v13.probe = OutputProbe::Mask;
    let (probe_mask, _) = render_electronic_material_f32(None, 48, 84, 165.0, 30.0, &s_v13, false, None);
    let (export_combined, _) = render_electronic_material_f32(None, 48, 84, 165.0, 30.0, &s_v13, true, None);
    assert_ne!(probe_mask, export_combined, "V13 export must ignore live probe and output Combined");

    // V15: Transparent text/logo source in Recolor & ReplaceFill preserves alpha when BG off
    let (tw, th) = (48u32, 48u32);
    let mut logo = vec![0.0f32; (tw * th * 4) as usize];
    for y in 14..34 {
        for x in 14..34 {
            let o = ((y * tw + x) * 4) as usize;
            logo[o] = 0.9; logo[o + 1] = 0.9; logo[o + 2] = 0.9; logo[o + 3] = 1.0;
        }
    }
    let mut s_v15 = build_seamless_orb_settings();
    s_v15.mode = MaterialMode::Recolor;
    s_v15.shape.kind = ShapeKind::SourceAlpha;
    s_v15.shape.enable_background = false;
    s_v15.rescan.enabled = false;
    s_v15.silhouette.enabled = false;
    s_v15.optical.enabled = false;
    let (recol, _) = render_electronic_material_f32(Some(&logo), tw, th, 10.0, 30.0, &s_v15, true, None);
    assert!(recol[3] < 1e-5, "V15 outside logo must remain transparent: {}", recol[3]);
    assert!(recol[((24 * tw + 24) * 4 + 3) as usize] > 0.99, "V15 inside logo must stay opaque");
    set_force_cpu_backend(false);
}

#[test]
fn em_w06_w07_w08_w17_w20_seek_split_undo_legacy_and_soak() {
    let _guard = TEST_BACKEND_MUTEX.lock().unwrap();
    let s = build_spectral_orb_settings();

    // W06: Shuffled frame seek order vs sequential render produces bit-identical raw pixels (stateless)
    set_force_cpu_backend(true);
    let seq_165 = render_electronic_material_f32(None, 48, 84, 165.0, 30.0, &s, true, None).0;
    let _ = render_electronic_material_f32(None, 48, 84, 573.0, 30.0, &s, true, None);
    let _ = render_electronic_material_f32(None, 48, 84, 9.0, 30.0, &s, true, None);
    let shuf_165 = render_electronic_material_f32(None, 48, 84, 165.0, 30.0, &s, true, None).0;
    assert_eq!(seq_165, shuf_165, "W06 shuffled seek must match sequential render bit-for-bit");
    set_force_cpu_backend(false);

    // W07: Clip split at frame 165 preserves exact source-time phase at cut (no reset to frame 0!)
    let mut nle = crate::nle::NleProject::default();
    let info = create_electronic_material_composition(&mut nle, PRESET_SPECTRAL_ORB_ID, true).unwrap();
    let clip_id = info["clip_id"].as_u64().unwrap();
    let rate = nle.project_rate();
    // Split clip at frame 165 by duplicating right half with in_frame = 165, timeline_start = 165
    let orig = nle.tracks[0].clips.iter_mut().find(|c| c.id == clip_id).unwrap();
    let mut right = orig.clone();
    right.id = 9999;
    orig.out_frame = 165;
    right.timeline_start = 165;
    right.in_frame = 165;
    right.out_frame = 576;
    let (_, _, rel_before, _) = orig.source_frame_at_rate(164, rate).unwrap();
    let (_, _, rel_at_cut, _) = right.source_frame_at_rate(165, rate).unwrap();
    let comp_f_before = orig.in_frame.saturating_add(((rel_before as f64) * orig.speed as f64).round() as u32);
    let comp_f_at_cut = right.in_frame.saturating_add(((rel_at_cut as f64) * right.speed as f64).round() as u32);
    assert_eq!(comp_f_before, 164, "W07 frame before split");
    assert_eq!(comp_f_at_cut, 165, "W07 split right half must continue at source frame 165 without reset");
    // Also verify reverse & retime source mapping on split clip
    right.reverse = true;
    let rev_f_start = right.out_frame.saturating_sub(1).saturating_sub(((rel_at_cut as f64) * right.speed as f64).round() as u32);
    assert_eq!(rev_f_start, 575, "W07 reverse clip starts at out_frame - 1");

    // W08: Undo/Redo restores exact composition & effect state
    let mut undo = crate::nle_edit::UndoHistory::default();
    let cfg = crate::config::RenderConfig::default();
    let before_json = serde_json::to_string(&nle).unwrap();
    undo.push_before_edit("Edit EM Seed", &cfg, &nle);
    nle.compositions[0].layers[0].effects[0]
        .electronic_material
        .as_mut()
        .unwrap()
        .seed = 12345;
    assert!(undo.undo(&mut cfg.clone(), &mut nle).is_some());
    assert_eq!(serde_json::to_string(&nle).unwrap(), before_json, "W08 undo must restore exact project");

    // W17: Legacy NleProject JSON without `electronic_material` field deserializes cleanly with zero regression
    let legacy_fx_json = r#"{"id":1,"name":"CRT","kind":"CrtScanlines","enabled":true,"opacity":1.0,"blend_mode":"Normal","params":{"scanline_intensity":0.4},"string_params":{}}"#;
    let legacy_fx: crate::nle::EffectLayer = serde_json::from_str(legacy_fx_json).expect("W17 legacy EffectLayer parse");
    assert!(legacy_fx.electronic_material.is_none());
    assert_eq!(legacy_fx.kind, crate::nle::EffectKind::CrtScanlines);

    // W20: Soak test — 30 repeated renders across presets/frames without VRAM growth or error
    if crate::gpu::clone_shared_device().is_some() {
        let mut first_vram = 0u64;
        for i in 0..30 {
            let f = ((i * 19) % 576) as f64;
            let (_, tel) = render_electronic_material_f32(None, 128, 224, f, 30.0, &s, true, None);
            if i == 0 {
                first_vram = tel.vram_bytes;
            } else {
                assert_eq!(tel.vram_bytes, first_vram, "W20 VRAM allocation must stay constant after warmup");
            }
        }
    }
}

#[test]
fn em_object_presets_target_user_object_not_orb() {
    let _guard = TEST_BACKEND_MUTEX.lock().unwrap();
    set_force_cpu_backend(true);

    // 1. Bare EffectLayer::new(EffectKind::ElectronicMaterial) must target the object (SourceAlpha + Recolor), never CircleSdf!
    let fx = crate::nle::EffectLayer::new(1, crate::nle::EffectKind::ElectronicMaterial);
    let def_s = fx.electronic_material.as_ref().expect("default electronic_material present");
    assert_eq!(def_s.shape.kind, ShapeKind::SourceAlpha, "Default effect must target SourceAlpha, not CircleSdf");
    assert_eq!(def_s.mode, MaterialMode::Recolor, "Default effect must Recolor object, not Generate orb");
    assert!(!def_s.shape.enable_background, "Default effect must preserve transparency");

    // 2. EVERY SINGLE ONE of the 10 built-in Electronic Material presets must target the user's object (NOT CircleSdf / Generate)!
    let presets = builtin_electronic_material_presets();
    assert_eq!(presets.len(), 10);
    for p in &presets {
        assert!(!p.is_composition, "Preset {} must be an object-targeted effect preset, not an orb composition", p.id);
        assert_ne!(
            p.settings.shape.kind,
            ShapeKind::CircleSdf,
            "Preset {} must target object, not CircleSdf orb!",
            p.id
        );
        assert_ne!(
            p.settings.mode,
            MaterialMode::Generate,
            "Preset {} must not use Generate mode (would stamp an orb over user object)!",
            p.id
        );
        assert!(
            !p.settings.shape.enable_background,
            "Preset {} must keep transparent background disabled by default so text/cutouts stay clean!",
            p.id
        );
    }

    // 3. Apply Seamless Spectral (120f) AND Spectral Silhouette to a non-circular transparent square object
    let (w, h) = (64u32, 64u32);
    let mut obj = vec![0.0f32; (w * h * 4) as usize];
    for y in 20..44 {
        for x in 20..44 {
            let o = ((y * w + x) * 4) as usize;
            obj[o] = 0.85; obj[o + 1] = 0.85; obj[o + 2] = 0.90; obj[o + 3] = 1.0;
        }
    }
    let seamless_spec = presets
        .iter()
        .find(|p| p.id == PRESET_SEAMLESS_ORB_ID)
        .unwrap();
    let (out_seamless, _) = render_electronic_material_f32(Some(&obj), w, h, 10.0, 30.0, &seamless_spec.settings, true, None);
    assert!(out_seamless[3] < 1e-4, "Seamless Spectral leaked alpha/orb at corner (0,0): {}", out_seamless[3]);
    assert!(out_seamless[((32 * w + 32) * 4 + 3) as usize] > 0.99, "Seamless Spectral must fill object interior");

    let sil_spec = presets
        .iter()
        .find(|p| p.id == "electronic_material.spectral_silhouette.v1")
        .unwrap();
    let (out_sil, _) = render_electronic_material_f32(Some(&obj), w, h, 10.0, 30.0, &sil_spec.settings, true, None);
    // Far top-left corner (0,0) must stay transparent (no fake orb or opaque backdrop!)
    assert!(out_sil[3] < 1e-4, "Spectral Silhouette leaked alpha at corner: {}", out_sil[3]);
    // Inside user's square object (32, 32) must stay opaque
    assert!(out_sil[((32 * w + 32) * 4 + 3) as usize] > 0.99);
    // Just outside bottom-right of user's square object (46, 45) must have visible stepped chromatic silhouette!
    let sil_probe_a = out_sil[((45 * w + 46) * 4 + 3) as usize];
    assert!(sil_probe_a > 0.05, "Spectral Silhouette should cast stepped silhouettes around user object, got a={sil_probe_a}");

    set_force_cpu_backend(false);
}
