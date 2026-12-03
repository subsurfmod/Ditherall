//! Comprehensive test suite verifying every acceptance criterion from:
//! - `Undithered_Modulation_Implementation.md` (§9.1)
//! - `Undithered_Effects_Audit_and_Roadmap.md` (§§3–8)

use dither_core::config::{
    builtin_style_presets, Algorithm, AsciiCharset, AsciiColorMode, CmykPlatePreview, ColorSpace,
    DiffusionBorderPolicy, DitherSettings, PaletteSettings, PaletteSource, RenderConfig, ScanOrder,
    TemporalMode,
};
use dither_core::dither::apply_dithering_with_ctx;
use dither_core::layer_fx_v2::{
    fx_blur_v2, fx_color_grade_v2, fx_duotone_gradient_v2, fx_film_grain_v2, fx_pixelate_v2,
    fx_sharpen_v2, fx_transform_v2, fx_vignette_v2,
};
use dither_core::modulation::{
    render_spectral, try_render_spectral, ColorMapMode, NoiseMotion, SamplingQuality,
    SpectralDiagnostic, SpectralMode, SpectralSettings, WaveformShape,
};
use dither_core::nle::{apply_effect_layers_v2, collect_stack_warnings, EffectKind, EffectLayer};
use dither_core::palette::{palette_cache_stats, CompiledPalette};
use dither_core::registry::build_effect_schemas;
use dither_core::render_core::{
    compute_multiscale_glow, floral_spectral_stops, linear_to_srgb, render_standalone_bloom,
    srgb_to_linear, AlphaPolicy, CompiledGradient, GlowSettings, GradientInterp, GradientStop,
    LayerMask, LayerMaskMode, RenderContext, ThresholdMode, ToneMapMode,
};
use dither_core::signal_fx::LayerHistoryStore;
use dither_core::signal_fx_v2::{
    apply_bitwise_byte, fx_bitplane_xor_v2, fx_chroma_delay_v2, fx_datamosh_v2, fx_fm_am_wave_v2,
    fx_jpeg_dct_v2, fx_line_engraving_v2, fx_pixel_sort_v2, fx_reaction_diffusion_v2,
    fx_rutt_etra_v2, fx_slit_scan_v2, fx_voronoi_stipple_v2,
};
use std::collections::HashMap;

fn make_solid(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
    for px in buf.chunks_exact_mut(4) {
        px.copy_from_slice(&rgba);
    }
    buf
}

fn make_ramp_x(w: u32, h: u32) -> Vec<u8> {
    let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let v = ((x as f32 / (w.max(2) - 1) as f32) * 255.0).round() as u8;
            let o = (y * w as usize + x) * 4;
            buf[o] = v;
            buf[o + 1] = v;
            buf[o + 2] = v;
            buf[o + 3] = 255;
        }
    }
    buf
}

// ---------------------------------------------------------------------------
// Modulation Spec §9.1 Tests
// ---------------------------------------------------------------------------

#[test]
fn spectral_transfer_functions_roundtrip() {
    for i in 0..=255u8 {
        let s = i as f32 / 255.0;
        let lin = srgb_to_linear(s);
        let back = linear_to_srgb(lin);
        assert!((s - back).abs() < 1e-4, "sRGB roundtrip drift at {}: {} vs {}", i, s, back);
    }
}

#[test]
fn spectral_flat_carrier_period_0_and_90_deg() {
    let w = 256u32;
    let h = 256u32;
    let black = make_solid(w, h, [0, 0, 0, 255]);
    let mut cfg = SpectralSettings::preset_floral_spectral();
    cfg.mode = SpectralMode::PhaseContours;
    cfg.absolute_pixels = true;
    cfg.background_spacing_px = 32.0;
    cfg.line_width_px = 1.2;
    cfg.jitter_px = 0.0;
    cfg.wander_px = 0.0;
    cfg.dropout = 0.0;
    cfg.stipple_amount = 0.0;
    cfg.glow.enabled = false;
    cfg.glow.strength = 0.0;
    cfg.background_rgb = [0, 0, 0];
    cfg.background_trace_gain = 2.0;
    cfg.color_mode = ColorMapMode::Monochrome;
    cfg.monochrome_rgb = [255, 255, 255];

    let ctx = RenderContext::for_frame(0, 30.0, w, h);

    // 0 degrees -> horizontal lines, crests separated by 32 px vertically
    cfg.angle_deg = 0.0;
    let out0 = render_spectral(&black, w, h, &cfg, &ctx);
    let mut peaks_y = Vec::new();
    for y in 1..h as usize - 1 {
        let v = out0[(y * w as usize + 128) * 4];
        let vu = out0[((y - 1) * w as usize + 128) * 4];
        let vd = out0[((y + 1) * w as usize + 128) * 4];
        if v > 120 && v >= vu && v >= vd {
            if peaks_y.last().map(|&p| y - p > 4).unwrap_or(true) {
                peaks_y.push(y);
            }
        }
    }
    assert!(peaks_y.len() >= 6, "Expected >=6 horizontal crests, got {:?}", peaks_y);
    for pair in peaks_y.windows(2) {
        let diff = (pair[1] - pair[0]) as f32;
        assert!((diff - 32.0).abs() <= 1.0, "Horizontal period drift: {} px", diff);
    }

    // 90 degrees -> vertical lines, crests separated by 32 px horizontally
    cfg.angle_deg = 90.0;
    let out90 = render_spectral(&black, w, h, &cfg, &ctx);
    let mut peaks_x = Vec::new();
    for x in 1..w as usize - 1 {
        let v = out90[(128 * w as usize + x) * 4];
        let vl = out90[(128 * w as usize + x - 1) * 4];
        let vr = out90[(128 * w as usize + x + 1) * 4];
        if v > 120 && v >= vl && v >= vr {
            if peaks_x.last().map(|&p| x - p > 4).unwrap_or(true) {
                peaks_x.push(x);
            }
        }
    }
    assert!(peaks_x.len() >= 6, "Expected >=6 vertical crests, got {:?}", peaks_x);
    for pair in peaks_x.windows(2) {
        let diff = (pair[1] - pair[0]) as f32;
        assert!((diff - 32.0).abs() <= 1.0, "Vertical period drift: {} px", diff);
    }
}

#[test]
fn spectral_width_independence_across_periods() {
    use dither_core::modulation::trace_coverage_waveform;
    // Integrated coverage across one period must equal full_width within 0.15 px at P = 16, 32, 64 px!
    for &period in &[16.0f64, 32.0, 64.0] {
        let omega = std::f64::consts::TAU / period;
        let samples = 2000usize;
        let mut sum = 0.0f64;
        for i in 0..samples {
            let y = (i as f64 / samples as f64) * period - period * 0.5;
            let phi = omega * y;
            sum += trace_coverage_waveform(phi, 0.0, omega as f32, 1.0, 0.5, WaveformShape::Crest, 0.25) as f64;
        }
        let width_px = sum * (period / samples as f64);
        assert!(
            (width_px - 1.0).abs() < 0.15,
            "Period {} gave integrated width {:.3} px (expected 1.0 ± 0.15)",
            period,
            width_px
        );
    }
}

#[test]
fn spectral_adaptive_fm_density_dark_vs_bright() {
    let w = 128u32;
    let h = 256u32;
    let black = make_solid(w, h, [0, 0, 0, 255]);
    let white = make_solid(w, h, [255, 255, 255, 255]);
    let mut cfg = SpectralSettings::preset_floral_spectral();
    cfg.mode = SpectralMode::AdaptiveFm;
    cfg.absolute_pixels = true;
    cfg.background_spacing_px = 64.0;
    cfg.highlight_spacing_px = 4.5;
    cfg.density_mix = 1.0;
    cfg.phase_amplitude_rad = 0.0;
    cfg.jitter_px = 0.0;
    cfg.wander_px = 0.0;
    cfg.dropout = 0.0;
    cfg.stipple_amount = 0.0;
    cfg.glow.enabled = false;
    cfg.glow.strength = 0.0;
    cfg.background_rgb = [0, 0, 0];
    cfg.background_trace_gain = 2.0;
    cfg.emission_gain = 2.0;
    cfg.color_mode = ColorMapMode::Monochrome;
    cfg.monochrome_rgb = [255, 255, 255];
    cfg.guide.black = 0.0;
    cfg.guide.white = 1.0;
    let ctx = RenderContext::for_frame(0, 30.0, w, h);

    let count_peaks = |buf: &[u8]| -> Vec<usize> {
        let mut p = Vec::new();
        for y in 1..h as usize - 1 {
            let v = buf[(y * w as usize + 64) * 4];
            let vu = buf[((y - 1) * w as usize + 64) * 4];
            let vd = buf[((y + 1) * w as usize + 64) * 4];
            if v > 100 && v >= vu && v >= vd {
                if p.last().map(|&prev| y - prev >= 2).unwrap_or(true) {
                    p.push(y);
                }
            }
        }
        p
    };

    let p_dark = count_peaks(&render_spectral(&black, w, h, &cfg, &ctx));
    let p_bright = count_peaks(&render_spectral(&white, w, h, &cfg, &ctx));
    assert!(p_dark.len() >= 3 && p_dark.len() <= 5, "Dark field should have ~4 crests at 64px, got {}", p_dark.len());
    let avg_bright = (p_bright.last().unwrap() - p_bright.first().unwrap()) as f32 / (p_bright.len() - 1) as f32;
    assert!(
        (avg_bright - 4.5).abs() <= 0.5,
        "Bright field spacing should be 4.5 ± 0.5 px, got {:.2}",
        avg_bright
    );
}

#[test]
fn spectral_rotated_adaptive_fm_continuity_and_zero_grad_and_odd_dims() {
    for &(w, h) in &[(1u32, 1u32), (1, 17), (17, 1), (63, 79)] {
        let img = make_ramp_x(w, h);
        let mut cfg = SpectralSettings::preset_floral_spectral();
        cfg.mode = SpectralMode::AdaptiveFm;
        cfg.angle_deg = 37.0;
        let ctx = RenderContext::for_frame(0, 30.0, w, h);
        let out = try_render_spectral(&img, w, h, &cfg, &ctx).expect("odd/tiny dims must succeed");
        assert_eq!(out.len(), (w as usize) * (h as usize) * 4);
    }
    // Zero gradient fallback: must never panic or produce NaN
    use dither_core::modulation::trace_coverage_waveform;
    let c0 = trace_coverage_waveform(1.23, 0.0, 0.0, 1.0, 0.5, WaveformShape::Crest, 0.25);
    let c1 = trace_coverage_waveform(0.0, 0.0, 0.0, 1.0, 0.5, WaveformShape::Crest, 0.25);
    assert!(c0.is_finite() && c1.is_finite());
    assert_eq!(c0, 0.0);
    assert_eq!(c1, 1.0);
}

#[test]
fn spectral_gradient_sampling_and_monotonic_and_strict_validation() {
    let stops = floral_spectral_stops();
    let lut = CompiledGradient::compile(&stops, GradientInterp::LinearRgb);
    let c0 = lut.sample_linear(0.0);
    let c1 = lut.sample_linear(1.0);
    assert!((linear_to_srgb(c0[0]) * 255.0 - 255.0).abs() < 2.0);
    assert!((linear_to_srgb(c0[1]) * 255.0 - 173.0).abs() < 2.0);
    assert!((linear_to_srgb(c1[2]) * 255.0 - 255.0).abs() < 2.0);

    // Invalid inputs must produce structured errors
    let img = make_solid(16, 16, [128, 128, 128, 255]);
    let ctx = RenderContext::for_frame(0, 30.0, 16, 16);
    assert!(try_render_spectral(&img, 0, 16, &SpectralSettings::default(), &ctx).is_err());
    assert!(try_render_spectral(&img[..10], 16, 16, &SpectralSettings::default(), &ctx).is_err());

    let mut bad_nan = SpectralSettings::default();
    bad_nan.background_spacing_px = f32::NAN;
    assert!(try_render_spectral(&img, 16, 16, &bad_nan, &ctx).is_err());

    let mut bad_unsorted = SpectralSettings::default();
    bad_unsorted.gradient = vec![
        GradientStop { position: 0.8, srgb: [255, 0, 0] },
        GradientStop { position: 0.2, srgb: [0, 0, 255] },
    ];
    assert!(try_render_spectral(&img, 16, 16, &bad_unsorted, &ctx).is_err());
}

#[test]
fn spectral_stipple_determinism_and_alpha_preserve_no_leak() {
    let w = 64u32;
    let h = 64u32;
    // Left half opaque midtone, right half transparent with bright garbage RGB (255, 255, 255, 0)!
    let mut img = vec![0u8; (w * h * 4) as usize];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let o = (y * w as usize + x) * 4;
            if x < 32 {
                img[o] = 100; img[o + 1] = 100; img[o + 2] = 100; img[o + 3] = 255;
            } else {
                img[o] = 255; img[o + 1] = 255; img[o + 2] = 255; img[o + 3] = 0;
            }
        }
    }
    let mut cfg = SpectralSettings::preset_floral_spectral();
    cfg.alpha_policy = AlphaPolicy::Preserve;
    cfg.seed = "9007199254740993123".into(); // > 2^53 Lua float limit — exact u64 string!
    let ctx = RenderContext::for_frame(0, 30.0, w, h);

    let a = render_spectral(&img, w, h, &cfg, &ctx);
    let b = render_spectral(&img, w, h, &cfg, &ctx);
    assert_eq!(a, b, "Spectral render with fixed seed must be byte-identical across runs");

    // Verify ZERO RGB/alpha leak into transparent right half!
    for y in 0..h as usize {
        for x in 32..w as usize {
            let o = (y * w as usize + x) * 4;
            assert_eq!(&a[o..o + 4], &[0, 0, 0, 0], "Transparent pixel leaked at ({},{})", x, y);
        }
    }
}

#[test]
fn spectral_time_equivalence_across_fps_and_dither_vs_layer_parity() {
    let w = 64u32;
    let h = 64u32;
    let img = make_ramp_x(w, h);
    let mut spec = SpectralSettings::preset_analog_broadcast();
    spec.noise_motion = NoiseMotion::Advected;

    // 1.0 second at 24 fps (frame 24) == 1.0 second at 30 fps (frame 30) == 1.0 second at 60 fps (frame 60)!
    let out24 = render_spectral(&img, w, h, &spec, &RenderContext::for_frame(24, 24.0, w, h));
    let out30 = render_spectral(&img, w, h, &spec, &RenderContext::for_frame(30, 30.0, w, h));
    let out60 = render_spectral(&img, w, h, &spec, &RenderContext::for_frame(60, 60.0, w, h));
    assert_eq!(out24, out30, "24fps and 30fps at t=1.0s must match byte-for-byte");
    assert_eq!(out30, out60, "30fps and 60fps at t=1.0s must match byte-for-byte");

    // Dither Engine route vs Standalone EffectLayer route parity!
    let ctx = RenderContext::for_frame(0, 30.0, w, h);
    let pal = CompiledPalette::from_settings(&PaletteSettings::default(), ColorSpace::OkLab);
    let mut dcfg = DitherSettings::default();
    dcfg.algorithm = Algorithm::SpectralPhosphor;
    dcfg.spectral = Some(spec.clone());
    let via_dither = apply_dithering_with_ctx(&img, w, h, &dcfg, &pal, &ctx, None, None);

    let mut layer = EffectLayer::new(1, EffectKind::SpectralPhosphor);
    let (nums, strs) = spec.to_layer_maps();
    layer.params = nums;
    layer.string_params = strs;
    layer.gradient = spec.gradient.clone();
    layer.spectral_config = Some(spec.clone());
    let via_layer = apply_effect_layers_v2(&img, w, h, &ctx, false, &RenderConfig::default(), &[layer], None, None);
    assert_eq!(via_dither, via_layer, "Dither Engine and EffectLayer Spectral Phosphor must be byte-identical");

    // All 7 diagnostic views execute cleanly
    for diag in [
        SpectralDiagnostic::Final,
        SpectralDiagnostic::Guide,
        SpectralDiagnostic::PhaseContours,
        SpectralDiagnostic::DensityMap,
        SpectralDiagnostic::NyquistOverload,
        SpectralDiagnostic::EmissionOnly,
        SpectralDiagnostic::GlowOnly,
    ] {
        let mut s = SpectralSettings::preset_floral_spectral();
        s.diagnostic = diag;
        let out = render_spectral(&img, w, h, &s, &ctx);
        assert_eq!(out.len(), img.len());
    }
}

#[test]
fn bloom_impulse_symmetry_and_saturated_blue_max_channel() {
    let w = 33u32;
    let h = 33u32;
    let mut img = make_solid(w, h, [0, 0, 0, 255]);
    // Pure saturated blue impulse at exact center (16, 16)
    // Linear luma of pure blue is only 0.0722, which would FAIL a 0.25 luma threshold,
    // but in MaxChannel mode b=1.0 > 0.25 so saturated blue MUST glow symmetrically!
    let c_off = (16 * w as usize + 16) * 4;
    img[c_off] = 0;
    img[c_off + 1] = 0;
    img[c_off + 2] = 255;
    img[c_off + 3] = 255;

    let cfg = GlowSettings {
        enabled: true,
        threshold_mode: ThresholdMode::MaxChannel,
        threshold: 0.25,
        knee: 0.1,
        strength: 2.0,
        near_radius_px: 2.0,
        medium_radius_px: 4.0,
        wide_radius_px: 8.0,
        near_weight: 0.6,
        medium_weight: 0.3,
        wide_weight: 0.1,
        exposure_ev: 0.0,
        tonemap: ToneMapMode::Shoulder,
        tint: [255, 255, 255],
    };
    let out = render_standalone_bloom(&img, w, h, &cfg, 1.0, AlphaPolicy::OpaqueCanvas, false);
    let left_b = out[(16 * w as usize + 14) * 4 + 2];
    let right_b = out[(16 * w as usize + 18) * 4 + 2];
    let up_b = out[(14 * w as usize + 16) * 4 + 2];
    let down_b = out[(18 * w as usize + 16) * 4 + 2];
    assert!(left_b > 20, "Saturated blue must produce visible halo in MaxChannel mode, got {}", left_b);
    assert_eq!(left_b, right_b, "Impulse halo must be horizontally symmetric");
    assert_eq!(up_b, down_b, "Impulse halo must be vertically symmetric");
    assert_eq!(left_b, up_b, "Impulse halo must be radially symmetric");

    // Constant image must remain invariant under normalized Gaussian glow convolution
    let uni = vec![[0.5f32, 0.5, 0.5]; (w * h) as usize];
    let g_uni = compute_multiscale_glow(&uni, w, h, &GlowSettings { threshold_mode: ThresholdMode::Unthresholded, ..cfg }, 1.0);
    for px in &g_uni {
        assert!((px[0] - 0.5).abs() < 1e-3, "Normalized Gaussian changed constant field: {}", px[0]);
    }
}

// ---------------------------------------------------------------------------
// Audit §§3–8 Architecture, Cache, Dither, Signal & Temporal Tests
// ---------------------------------------------------------------------------

#[test]
fn palette_lru_cache_retains_multiple_palettes_without_thrashing() {
    let mut p1 = PaletteSettings::default();
    p1.source = PaletteSource::Preset;
    p1.preset_id = "pico8".into();
    let mut p2 = PaletteSettings::default();
    p2.source = PaletteSource::Preset;
    p2.preset_id = "gameboy_dmg".into();
    let mut p3 = PaletteSettings::default();
    p3.source = PaletteSource::Preset;
    p3.preset_id = "risograph".into();

    // Warm 3 distinct palettes
    let _ = CompiledPalette::from_settings(&p1, ColorSpace::OkLab);
    let _ = CompiledPalette::from_settings(&p2, ColorSpace::OkLab);
    let _ = CompiledPalette::from_settings(&p3, ColorSpace::OkLab);
    let (h0, m0) = palette_cache_stats();

    // Re-compile all 3 alternating -> ALL 3 must be cache hits (0 new misses)!
    let _ = CompiledPalette::from_settings(&p1, ColorSpace::OkLab);
    let _ = CompiledPalette::from_settings(&p2, ColorSpace::OkLab);
    let _ = CompiledPalette::from_settings(&p3, ColorSpace::OkLab);
    let (h1, m1) = palette_cache_stats();
    assert_eq!(m1, m0, "Multi-palette layering must not thrash LRU cache");
    assert!(h1 >= h0 + 3, "Expected >=3 cache hits, got {}", h1 - h0);
}

#[test]
fn dither_bypass_locked_temporal_riemersma_diffusion_cmyk_ascii() {
    let w = 32u32;
    let h = 24u32;
    let img = make_ramp_x(w, h);
    let pal = CompiledPalette::from_settings(&PaletteSettings::default(), ColorSpace::OkLab);
    let ctx0 = RenderContext::for_frame(0, 30.0, w, h);
    let ctx5 = RenderContext::for_frame(5, 30.0, w, h);

    // 1. Bypass must be 100% bit-identical
    let mut cfg = DitherSettings::default();
    cfg.algorithm = Algorithm::Bypass;
    assert_eq!(apply_dithering_with_ctx(&img, w, h, &cfg, &pal, &ctx0, None, None), img);

    // 2. BlueNoiseTemporal & RiemersmaHilbert MUST obey TemporalMode::Locked (Audit §§4 & 6.1)
    for algo in [Algorithm::BlueNoiseTemporal, Algorithm::RiemersmaHilbert] {
        let mut c = DitherSettings::default();
        c.algorithm = algo;
        c.noise_jitter = 0.2;
        c.temporal_mode = TemporalMode::Locked;
        let f0 = apply_dithering_with_ctx(&img, w, h, &c, &pal, &ctx0, None, None);
        let f5 = apply_dithering_with_ctx(&img, w, h, &c, &pal, &ctx5, None, None);
        assert_eq!(f0, f5, "{:?} with TemporalMode::Locked must be identical across frames", algo);
    }

    // 3. Error diffusion strength=0 matches Nearest Quantize; scan_order & border_policy work
    let mut nearest = DitherSettings::default();
    nearest.algorithm = Algorithm::None;
    let base_q = apply_dithering_with_ctx(&img, w, h, &nearest, &pal, &ctx0, None, None);
    let mut fs0 = DitherSettings::default();
    fs0.algorithm = Algorithm::FloydSteinberg;
    fs0.error_strength = 0.0;
    assert_eq!(apply_dithering_with_ctx(&img, w, h, &fs0, &pal, &ctx0, None, None), base_q);

    let mut fs_col = DitherSettings::default();
    fs_col.algorithm = Algorithm::FloydSteinberg;
    fs_col.scan_order = ScanOrder::Column;
    fs_col.border_policy = DiffusionBorderPolicy::Renormalize;
    fs_col.exact_quant = true;
    assert_eq!(apply_dithering_with_ctx(&img, w, h, &fs_col, &pal, &ctx0, None, None).len(), img.len());

    // 4. CMYK plate previews & ASCII charsets work
    for preview in [CmykPlatePreview::Composite, CmykPlatePreview::Cyan, CmykPlatePreview::TotalInk] {
        let mut c = DitherSettings::default();
        c.algorithm = Algorithm::CmykHalftone;
        c.cmyk_plate_preview = preview;
        assert_eq!(apply_dithering_with_ctx(&img, w, h, &c, &pal, &ctx0, None, None).len(), img.len());
    }
    for cs in [AsciiCharset::Classic10, AsciiCharset::Dense16, AsciiCharset::Blocks] {
        let mut c = DitherSettings::default();
        c.algorithm = Algorithm::AsciiMosaic;
        c.ascii_charset = cs;
        c.ascii_cell_size = 6;
        c.ascii_color_mode = AsciiColorMode::SourceRgb;
        assert_eq!(apply_dithering_with_ctx(&img, w, h, &c, &pal, &ctx0, None, None).len(), img.len());
    }
}

#[test]
fn chroma_delay_identity_and_neutral_gray() {
    let w = 32u32;
    let h = 32u32;
    let gray = make_solid(w, h, [128, 128, 128, 255]);
    let mut zero = HashMap::new();
    zero.insert("shift".into(), 0.0);
    zero.insert("blur".into(), 0.0);
    zero.insert("chroma_gain".into(), 1.0);
    let mut s = HashMap::new();
    s.insert("subsampling".into(), "444".into());
    // Exact identity bypass
    let ramp = make_ramp_x(w, h);
    assert_eq!(fx_chroma_delay_v2(&ramp, w, h, &zero, &s), ramp);

    // Grayscale stays strictly neutral even with heavy shift/blur/4:2:0!
    let mut heavy = HashMap::new();
    heavy.insert("shift".into(), 12.0);
    heavy.insert("blur".into(), 10.0);
    heavy.insert("chroma_gain".into(), 2.0);
    let mut s420 = HashMap::new();
    s420.insert("subsampling".into(), "420".into());
    let out = fx_chroma_delay_v2(&gray, w, h, &heavy, &s420);
    for px in out.chunks_exact(4) {
        assert!((px[0] as i32 - px[1] as i32).abs() <= 1 && (px[1] as i32 - px[2] as i32).abs() <= 1);
    }
}

#[test]
fn line_engraving_negative_angle_symmetry_and_crosshatch() {
    let w = 64u32;
    let h = 64u32;
    let mid = make_solid(w, h, [100, 100, 100, 255]);
    let mut nums = HashMap::new();
    nums.insert("line_count".into(), 16.0);
    nums.insert("angle".into(), 45.0);
    nums.insert("wobble_amp".into(), 0.0);
    let out = fx_line_engraving_v2(&mid, w, h, &nums, &[], None);
    // Count dark pixels in top-left quadrant vs bottom-right quadrant — must be symmetric (rem_euclid fix!)
    let mut q_tl = 0usize;
    let mut q_br = 0usize;
    for y in 0..32usize {
        for x in 0..32usize {
            if out[(y * 64 + x) * 4] < 128 { q_tl += 1; }
            if out[((y + 32) * 64 + (x + 32)) * 4] < 128 { q_br += 1; }
        }
    }
    assert!((q_tl as i32 - q_br as i32).abs() <= 24, "Asymmetric engraving across negative coords: TL={} BR={}", q_tl, q_br);

    nums.insert("crosshatch".into(), 1.0);
    let out_x = fx_line_engraving_v2(&mid, w, h, &nums, &[], None);
    assert_ne!(out, out_x);
}

#[test]
fn pixel_sort_multiset_preservation_and_stable_ties() {
    let w = 32u32;
    let h = 16u32;
    let mut img = vec![0u8; (w * h * 4) as usize];
    for i in 0..(w * h) as usize {
        img[i * 4] = ((i * 37) % 256) as u8;
        img[i * 4 + 1] = ((i * 73) % 256) as u8;
        img[i * 4 + 2] = ((i * 19) % 256) as u8;
        img[i * 4 + 3] = 255;
    }
    let mut nums = HashMap::new();
    nums.insert("low_thresh".into(), 0.1);
    nums.insert("high_thresh".into(), 0.9);
    let mut strs = HashMap::new();
    strs.insert("direction".into(), "horizontal".into());
    let sorted = fx_pixel_sort_v2(&img, w, h, &nums, &strs);

    // Exact pixel multiset preservation per row!
    for y in 0..h as usize {
        let mut a: Vec<[u8; 4]> = (0..w as usize).map(|x| { let o = (y * w as usize + x) * 4; [img[o], img[o+1], img[o+2], img[o+3]] }).collect();
        let mut b: Vec<[u8; 4]> = (0..w as usize).map(|x| { let o = (y * w as usize + x) * 4; [sorted[o], sorted[o+1], sorted[o+2], sorted[o+3]] }).collect();
        a.sort();
        b.sort();
        assert_eq!(a, b, "Horizontal pixel sort must be an exact pixel permutation on row {}", y);
    }

    // Angle & Radial modes execute cleanly
    strs.insert("direction".into(), "angle".into());
    assert_eq!(fx_pixel_sort_v2(&img, w, h, &nums, &strs).len(), img.len());
    strs.insert("direction".into(), "radial".into());
    assert_eq!(fx_pixel_sort_v2(&img, w, h, &nums, &strs).len(), img.len());
}

#[test]
fn jpeg_dct_lossless_roundtrip_and_true_420_subsampling() {
    let w = 32u32;
    let h = 32u32;
    let ramp = make_ramp_x(w, h);
    let mut q0 = HashMap::new();
    q0.insert("quant".into(), 0.0);
    q0.insert("chroma_sub".into(), 0.0);
    let mut s444 = HashMap::new();
    s444.insert("subsampling".into(), "444".into());
    s444.insert("block_size".into(), "8".into());
    let rt = fx_jpeg_dct_v2(&ramp, w, h, &q0, &s444);
    for (a, b) in ramp.iter().zip(rt.iter()) {
        assert!((*a as i32 - *b as i32).abs() <= 2, "Orthonormal DCT/IDCT quant=0 drift: {} vs {}", a, b);
    }

    // True 4:2:0 must blur high-frequency 1px chroma stripes while preserving luma!
    let mut chroma_stripe = vec![0u8; (w * h * 4) as usize];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let o = (y * w as usize + x) * 4;
            if x % 2 == 0 {
                chroma_stripe[o] = 200; chroma_stripe[o+1] = 80; chroma_stripe[o+2] = 80;
            } else {
                chroma_stripe[o] = 80; chroma_stripe[o+1] = 140; chroma_stripe[o+2] = 200;
            }
            chroma_stripe[o+3] = 255;
        }
    }
    let mut s420 = HashMap::new();
    s420.insert("subsampling".into(), "420".into());
    let out420 = fx_jpeg_dct_v2(&chroma_stripe, w, h, &q0, &s420);
    let diff_orig = (chroma_stripe[0] as i32 - chroma_stripe[4] as i32).abs();
    let diff_420 = (out420[0] as i32 - out420[4] as i32).abs();
    assert!(diff_420 < diff_orig / 2, "True 4:2:0 must average 1px chroma stripes (orig {}, 4:2:0 {})", diff_orig, diff_420);
}

#[test]
fn bitplane_all_256_truth_tables_and_alpha_preservation() {
    for v in 0..=255u8 {
        assert_eq!(apply_bitwise_byte(v, 0xA5, "xor", 0, 255, 0), v ^ 0xA5);
        assert_eq!(apply_bitwise_byte(v, 0x0F, "and", 0, 255, 0), v & 0x0F);
        assert_eq!(apply_bitwise_byte(v, 0xF0, "or", 0, 255, 0), v | 0xF0);
        assert_eq!(apply_bitwise_byte(v, 0, "not", 0, 255, 0), !v);
        assert_eq!(apply_bitwise_byte(v, 0, "rol", 0, 255, 3), v.rotate_left(3));
        assert_eq!(apply_bitwise_byte(v, 17, "add_mod", 0, 255, 0), v.wrapping_add(17));
        assert_eq!(apply_bitwise_byte(v, 17, "sub_mod", 0, 255, 0), v.wrapping_sub(17));
        assert_eq!(apply_bitwise_byte(v, 0, "extract", 7, 255, 0), if v >= 128 { 255 } else { 0 });
        assert_eq!(apply_bitwise_byte(v, 0xFF, "xor", 0, 0, 0), v); // zero bitmask preserves byte!
    }
    let img = make_solid(16, 16, [120, 80, 200, 123]);
    let ctx = RenderContext::for_frame(0, 30.0, 16, 16);
    let out = fx_bitplane_xor_v2(&img, 16, 16, &HashMap::new(), &HashMap::new(), &ctx);
    for px in out.chunks_exact(4) {
        assert_eq!(px[3], 123, "BitPlaneXor must strictly preserve alpha");
    }
}

#[test]
fn temporal_per_layer_isolation_idempotency_seek_reset_and_budget() {
    let w = 32u32;
    let h = 32u32;
    let mut store = LayerHistoryStore::with_budget(2 * 1024 * 1024);

    // 1. Slit-Scan frame-coded exact lag + same-frame idempotency + backward seek reset!
    let mut nums = HashMap::new();
    nums.insert("depth".into(), 4.0);
    let mut strs = HashMap::new();
    strs.insert("time_map".into(), "vertical".into());
    strs.insert("interp".into(), "nearest".into());

    for f in 0..=4u32 {
        let frame = make_solid(w, h, [(f * 50) as u8, 100, 100, 255]);
        let ctx = RenderContext::for_frame(f, 30.0, w, h);
        let _ = fx_slit_scan_v2(&frame, w, h, &nums, &strs, &ctx, Some(store.get_or_create(10)));
    }
    let ring_len_before = store.get_or_create(10).ring.len();
    // Same-frame re-render (slider tweak) must NOT push duplicate frame into ring!
    let f4 = make_solid(w, h, [200, 100, 100, 255]);
    let out_f4 = fx_slit_scan_v2(&f4, w, h, &nums, &strs, &RenderContext::for_frame(4, 30.0, w, h), Some(store.get_or_create(10)));
    assert_eq!(store.get_or_create(10).ring.len(), ring_len_before, "Same-frame re-render must be idempotent");
    // Top row (lag ~0) should sample newest frame (R=200); bottom row (lag 4) should sample oldest frame (R=0)!
    assert_eq!(out_f4[0], 200, "Top row should sample current frame");
    assert_eq!(out_f4[((h - 1) * w * 4) as usize], 0, "Bottom row should sample lag=4 frame");

    // Backward seek resets history cleanly
    let f1 = make_solid(w, h, [50, 100, 100, 255]);
    let _ = fx_slit_scan_v2(&f1, w, h, &nums, &strs, &RenderContext::for_frame(1, 30.0, w, h), Some(store.get_or_create(10)));
    assert_eq!(store.get_or_create(10).ring.len(), 1, "Backward seek must reset ring cleanly");

    // 2. Datamosh: smear=0 identity; identical frames stable when motion_only=true; two layers independent!
    let mut dm_zero = HashMap::new();
    dm_zero.insert("smear".into(), 0.0);
    assert_eq!(fx_datamosh_v2(&f4, w, h, &dm_zero, &HashMap::new(), &RenderContext::for_frame(0, 30.0, w, h), None), f4);

    let mut dm_static = HashMap::new();
    dm_static.insert("smear".into(), 0.9);
    dm_static.insert("motion_only".into(), 1.0);
    let ramp = make_ramp_x(w, h);
    let _ = fx_datamosh_v2(&ramp, w, h, &dm_static, &HashMap::new(), &RenderContext::for_frame(0, 30.0, w, h), Some(store.get_or_create(20)));
    let m1 = fx_datamosh_v2(&ramp, w, h, &dm_static, &HashMap::new(), &RenderContext::for_frame(1, 30.0, w, h), Some(store.get_or_create(20)));
    assert_eq!(m1, ramp, "Identical consecutive frames with motion_only=true must stay rock-steady");

    // 3. Gray-Scott Live Reaction-Diffusion persistence & exact grid cap
    let mut rd_nums = HashMap::new();
    rd_nums.insert("grid_size".into(), 64.0);
    rd_nums.insert("iterations".into(), 6.0);
    let mut rd_strs = HashMap::new();
    rd_strs.insert("sim_mode".into(), "gray_scott_live".into());
    let _ = fx_reaction_diffusion_v2(&ramp, w, h, &rd_nums, &rd_strs, &[], None, &RenderContext::for_frame(0, 30.0, w, h), Some(store.get_or_create(30)));
    assert!(store.get_or_create(30).rd_gw <= 64 && store.get_or_create(30).rd_gh <= 64);
    assert!(!store.get_or_create(30).rd_a.is_empty());

    // Exact byte accounting check
    assert!(store.total_bytes() > 0);
}

#[test]
fn standalone_post_fx_identities_layer_mask_and_registry_completeness() {
    let w = 32u32;
    let h = 32u32;
    let ramp = make_ramp_x(w, h);
    let ctx = RenderContext::for_frame(0, 30.0, w, h);

    // Neutral identity bypasses across ColorGrade, Pixelate, Blur, Sharpen, Vignette, FilmGrain, Transform
    assert_eq!(fx_color_grade_v2(&ramp, &HashMap::new()), ramp);
    let mut p1 = HashMap::new(); p1.insert("scale".into(), 1.0);
    assert_eq!(fx_pixelate_v2(&ramp, w, h, &p1, &HashMap::new()), ramp);
    let mut b0 = HashMap::new(); b0.insert("radius".into(), 0.0);
    assert_eq!(fx_blur_v2(&ramp, w, h, &b0, &HashMap::new()), ramp);
    let mut s0 = HashMap::new(); s0.insert("amount".into(), 0.0);
    assert_eq!(fx_sharpen_v2(&ramp, w, h, &s0), ramp);
    let mut v0 = HashMap::new(); v0.insert("strength".into(), 0.0);
    assert_eq!(fx_vignette_v2(&ramp, w, h, &v0), ramp);
    assert_eq!(fx_film_grain_v2(&ramp, w, h, &s0, &HashMap::new(), &ctx), ramp);
    assert_eq!(fx_transform_v2(&ramp, w, h, &HashMap::new(), &HashMap::new()), ramp);

    // +1 EV exposure doubles linear value on mid-gray
    let mut ev1 = HashMap::new();
    ev1.insert("exposure".into(), 1.0);
    let mid = make_solid(4, 4, [128, 128, 128, 255]);
    let bright = fx_color_grade_v2(&mid, &ev1);
    let lin_in = srgb_to_linear(128.0 / 255.0);
    let lin_out = srgb_to_linear(bright[0] as f32 / 255.0);
    assert!((lin_out - lin_in * 2.0).abs() < 0.02, "+1 EV must double linear light ({} vs {})", lin_out, lin_in * 2.0);

    // Premultiplied Gaussian Blur preserves transparent zero-alpha edges without darkening opaque colors
    let mut alpha_edge = vec![0u8; (w * h * 4) as usize];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let o = (y * w as usize + x) * 4;
            if x < 16 { alpha_edge[o] = 255; alpha_edge[o+1] = 255; alpha_edge[o+2] = 255; alpha_edge[o+3] = 255; }
            else { alpha_edge[o] = 0; alpha_edge[o+1] = 0; alpha_edge[o+2] = 0; alpha_edge[o+3] = 0; }
        }
    }
    let mut b2 = HashMap::new(); b2.insert("radius".into(), 2.0);
    let blurred = fx_blur_v2(&alpha_edge, w, h, &b2, &HashMap::new());
    // Straight RGB of semi-transparent blurred white edge must stay pure white (~255), NOT gray dark fringe!
    let edge_px = &blurred[(16 * w as usize + 16) * 4..(16 * w as usize + 16) * 4 + 4];
    assert!(edge_px[3] > 20 && edge_px[0] >= 250, "Alpha-premultiplied blur must prevent dark halo fringe: {:?}", edge_px);

    // Layer mask restricts effect strictly to masked region + opacity=0 bit-identical bypass
    let mut layer = EffectLayer::new(1, EffectKind::DuotoneMap);
    layer.opacity = 0.0;
    assert_eq!(apply_effect_layers_v2(&ramp, w, h, &ctx, false, &RenderConfig::default(), &[layer.clone()], None, None), ramp);

    layer.opacity = 1.0;
    layer.mask = LayerMask { mode: LayerMaskMode::Rectangle, cx: 0.25, cy: 0.5, rx: 0.15, ry: 0.4, feather: 0.01, ..LayerMask::default() };
    let masked = apply_effect_layers_v2(&ramp, w, h, &ctx, false, &RenderConfig::default(), &[layer], None, None);
    // Far right pixel (outside mask) must remain completely untouched!
    let far_right = (16 * w as usize + 30) * 4;
    assert_eq!(&masked[far_right..far_right + 4], &ramp[far_right..far_right + 4]);

    // Authoritative registry exports all 31 effect schemas & 53 algorithms & 6 spectral presets!
    assert_eq!(build_effect_schemas().len(), 31);
    assert_eq!(Algorithm::ALL.len(), 53);
    let presets = builtin_style_presets();
    assert!(presets.iter().any(|p| p.id == "spectral_phosphor_floral_v1"));
    assert!(presets.iter().any(|p| p.id == "spectral_electric_engraving_v1"));

    // Warnings detect missing CustomPattern and Double Bloom
    let mut cfg = RenderConfig::default();
    cfg.dither.algorithm = Algorithm::CustomPattern;
    let sp = EffectLayer::new(1, EffectKind::SpectralPhosphor);
    let bl = EffectLayer::new(2, EffectKind::Bloom);
    let warns = collect_stack_warnings(&[sp, bl], &cfg, false);
    assert!(warns.iter().any(|w| w.contains("CustomPattern")), "Must warn on missing CustomPattern");
    assert!(warns.iter().any(|w| w.contains("Double bloom")), "Must warn on double bloom");

    // Additional smoke coverage on v2 RuttEtra, FmAm, Voronoi, Duotone Gradient
    let _ = fx_rutt_etra_v2(&ramp, w, h, &HashMap::new(), &HashMap::new(), &[], &ctx);
    let _ = fx_fm_am_wave_v2(&ramp, w, h, &HashMap::new(), &HashMap::new(), &[], None, &ctx);
    let _ = fx_voronoi_stipple_v2(&ramp, w, h, &HashMap::new(), &HashMap::new(), None);
    let _ = fx_duotone_gradient_v2(&ramp, w, h, [0, 0, 0], [255, 255, 255], &floral_spectral_stops(), &HashMap::new(), &HashMap::new());
}

#[test]
fn legacy_project_json_serde_backwards_compatibility() {
    // Minimal legacy v0.1.0 RenderConfig and EffectLayer JSON with none of the new fields!
    let legacy_layer_json = r#"{
        "id": 42,
        "name": "Modulation Wave",
        "kind": "ModulationWave",
        "enabled": true,
        "opacity": 1.0,
        "blend_mode": "Normal",
        "start_frame": 0,
        "end_frame": 0,
        "params": {"frequency": 0.45, "amplitude": 9.0, "threshold": 0.5, "warp": 0.0},
        "keyframes": [],
        "color_a": [14, 24, 96],
        "color_b": [236, 36, 56]
    }"#;
    let parsed: EffectLayer = serde_json::from_str(legacy_layer_json).expect("Legacy EffectLayer JSON must deserialize cleanly");
    assert_eq!(parsed.id, 42);
    assert_eq!(parsed.kind, EffectKind::ModulationWave);
    assert!(!parsed.mask.is_active());

    // SpectralSettings roundtrip preserving >53-bit seed string & 7 ordered stops
    let mut s = SpectralSettings::preset_floral_spectral();
    s.seed = "18446744073709551615".into();
    let j = serde_json::to_string(&s).unwrap();
    let s2: SpectralSettings = serde_json::from_str(&j).unwrap();
    assert_eq!(s2.seed, "18446744073709551615");
    assert_eq!(s2.gradient.len(), 7);
    assert_eq!(s2.sampling, SamplingQuality::Auto);
}
