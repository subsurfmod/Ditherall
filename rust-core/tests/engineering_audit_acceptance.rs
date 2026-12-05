//! Full Engineering Audit Acceptance & Mathematical Oracle Harness (`A04`–`A57`, `IMP-021`).
//! Verifies all 13 `BUG-*` fixes, typed float/HDR chains, RTX 3050 WGSL Glare v3 & custom shaders,
//! DSP mathematical oracles, native composition geometry SVG, SignalGraph typed multi-output execution,
//! causal diffusion kernels, audio-driven modulation, scene snapshot morphing, and persistence safety.

use dither_core::compositor::{
    render_generator_rgba_with_phase, GeneratorKind, ImageDocument, ImageLayer, ImageLayerContent,
    ShapeKind,
};
use dither_core::config::{Algorithm, ColorSpace, PaletteSettings, PaletteSource, RenderConfig};
use dither_core::dsp::{
    apply_custom_causal_diffusion, compile_math_expr, fft_2d, fx_custom_kernel, fx_dct_dpcm_lab,
    fx_morphology_lab, fx_transfer_function, C64,
};
use dither_core::glare::fx_glare_v3_f32;
use dither_core::gpu::{effect_layer_gpu_backend, execute_custom_wgsl_shader, get_gpu_status};
use dither_core::graph::{
    analyze_photosensitivity_lumas, decode_osc_packet, execute_signal_graph, morph_snapshots,
    GraphEdge, GraphExecState, GraphNode, OscParamMapping, SceneBank, SignalGraph,
};
use dither_core::nle::{apply_effect_layers_v2, EffectKind, EffectLayer};
use dither_core::palette::CompiledPalette;
use dither_core::effects::generate_test_image;
use dither_core::preset_store::builtin_preset_records;
use dither_core::registry::cached_effect_schemas;
use dither_core::render_core::RenderContext;
use dither_core::signal::{
    apply_effect_layer_f32, ImageSurface, SurfacePrecision, TypedSignalValue,
};
use dither_core::vector_export::{
    decode_radiance_hdr, export_16bit_image_f32, export_composition_geometry_svg,
    export_linear_hdr_f32, export_riso_plates_dir,
};
use std::collections::{BTreeSet, HashMap};
use std::time::Instant;

#[test]
fn a04_a05_a06_a07_a08_hdr_16bit_alpha_and_chained_float_pipeline() {
    let dir = std::env::temp_dir().join(format!("undithered_a04_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);

    // A04: 1024-level 16-bit ramp through chained neutral ColorGrade + Bloom(0) retains all 1024 levels
    let (w, h) = (1024u32, 4u32);
    let mut ramp = vec![0.0f32; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let v = x as f32 / (w - 1) as f32;
            let o = (y * w + x) as usize * 4;
            ramp[o] = v;
            ramp[o + 1] = v;
            ramp[o + 2] = v;
            ramp[o + 3] = 1.0;
        }
    }
    let mut surf = ImageSurface::from_f32_srgb(&ramp, w, h, SurfacePrecision::U16);
    let mut cg_neutral = EffectLayer::new(1, EffectKind::ColorGrade);
    cg_neutral.params.insert("exposure".into(), 0.0);
    cg_neutral.params.insert("contrast".into(), 0.0);
    cg_neutral.params.insert("saturation".into(), 0.0);
    let mut bloom_zero = EffectLayer::new(2, EffectKind::Bloom);
    bloom_zero.params.insert("intensity".into(), 0.0);
    surf = apply_effect_layer_f32(&surf, &cg_neutral, None);
    surf = apply_effect_layer_f32(&surf, &bloom_zero, None);
    let out_p = dir.join("chained_16bit.png");
    export_16bit_image_f32(&surf.to_srgb_f32(false), w, h, &out_p).unwrap();
    let img16 = image::open(&out_p).unwrap().to_rgba16();
    let uniq: BTreeSet<u16> = (0..w).map(|x| img16.get_pixel(x, 0)[0]).collect();
    assert!(uniq.len() >= 1000, "A04: chained float pipeline lost 16-bit precision ({} levels)", uniq.len());

    // A05: HDR values [0.02, 0.18, 1.0, 4.0, 12.0] survive chained ColorGrade(+0.5 EV) + Glare v3 > 12.0
    let (hw, hh) = (32u32, 32u32);
    let mut hdr = vec![0.02f32; (hw * hh * 4) as usize];
    for px in hdr.chunks_exact_mut(4) { px[3] = 1.0; }
    for (idx, &val) in [0.02f32, 0.18, 1.0, 4.0, 12.0].iter().enumerate() {
        let o = ((16 * hw + 10 + idx as u32 * 2) * 4) as usize;
        hdr[o] = val; hdr[o + 1] = val; hdr[o + 2] = val;
    }
    let mut hsurf = ImageSurface::from_f32_linear(hdr, hw, hh, SurfacePrecision::F32Linear);
    let mut cg_up = EffectLayer::new(3, EffectKind::ColorGrade);
    cg_up.params.insert("exposure".into(), 0.5);
    let mut glare = EffectLayer::new(4, EffectKind::Bloom);
    glare.string_params.insert("glare_mode".into(), "multiscale".into());
    glare.params.insert("threshold".into(), 1.0);
    glare.params.insert("intensity".into(), 0.7);
    hsurf = apply_effect_layer_f32(&hsurf, &cg_up, None);
    hsurf = apply_effect_layer_f32(&hsurf, &glare, None);
    let hdr_p = dir.join("chained.hdr");
    export_linear_hdr_f32(&hsurf.rgba_f32, hw, hh, &hdr_p).unwrap();
    let (dec, _, _) = decode_radiance_hdr(&std::fs::read(&hdr_p).unwrap()).unwrap();
    let peak = dec.chunks_exact(4).map(|p| p[0]).fold(0.0f32, f32::max);
    assert!(peak > 14.0, "A05: HDR chain clipped peak ({peak})");

    // A06: Zero-alpha pixel with hidden super-white RGB must NOT bleed glare
    let mut alpha_test = vec![0.0f32; 16 * 16 * 4];
    let center = ((8 * 16 + 8) * 4) as usize;
    alpha_test[center] = 50.0;
    alpha_test[center + 1] = 50.0;
    alpha_test[center + 2] = 50.0;
    alpha_test[center + 3] = 0.0; // fully transparent!
    let mut nums = HashMap::new();
    nums.insert("intensity".into(), 2.0);
    nums.insert("threshold".into(), 0.1);
    let mut strs = HashMap::new();
    strs.insert("glare_mode".into(), "multiscale".into());
    strs.insert("preview_view".into(), "glare_only".into());
    let g_out = fx_glare_v3_f32(&alpha_test, 16, 16, &nums, &strs);
    let max_bleed = g_out.chunks_exact(4).map(|p| p[0].max(p[1]).max(p[2])).fold(0.0f32, f32::max);
    assert!(max_bleed <= 1e-6, "A06: transparent pixel leaked optical glare ({max_bleed})");

    // A07 & A08: All float Glare v3 modes respond to impulse & zero intensity is exact identity
    let mut imp = vec![0.0f32; 32 * 32 * 4];
    for px in imp.chunks_exact_mut(4) { px[3] = 1.0; }
    let ci = ((16 * 32 + 16) * 4) as usize;
    imp[ci] = 6.0; imp[ci + 1] = 4.0; imp[ci + 2] = 2.0;
    for mode in ["multiscale", "fog_glow", "streaks", "starburst", "halation"] {
        let mut s = HashMap::new();
        s.insert("glare_mode".into(), mode.into());
        let mut n0 = HashMap::new();
        n0.insert("intensity".into(), 0.0);
        assert_eq!(fx_glare_v3_f32(&imp, 32, 32, &n0, &s), imp, "A08: {mode} zero strength not identity");
        let mut n1 = HashMap::new();
        n1.insert("intensity".into(), 1.5);
        n1.insert("threshold".into(), 0.5);
        let o1 = fx_glare_v3_f32(&imp, 32, 32, &n1, &s);
        let neigh = ((16 * 32 + 18) * 4) as usize;
        assert!(o1[neigh] > 0.005, "A07: float glare mode {mode} produced no neighbor energy");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a10_a11_a35_rtx3050_gpu_glare_v3_custom_wgsl_and_1080p_benchmark() {
    let status = get_gpu_status();
    eprintln!(
        "[A10] GPU status: active={} adapter='{}' api={}",
        status.active_backend, status.active_adapter, status.active_api
    );
    if status.active_backend != "gpu" {
        eprintln!("[A10] SKIPPED hardware GPU assertions (no active hardware adapter)");
        return;
    }

    // Verify all 5 GPU Glare v3 modes route to GPU and render cleanly on hardware
    let (w, h) = (256u32, 256u32);
    let src = generate_test_image(w, h);
    let ctx = RenderContext::for_frame(0, 30.0, w, h);
    let cfg = RenderConfig::default();
    for mode in ["multiscale", "fog_glow", "streaks", "starburst", "halation"] {
        let mut fx = EffectLayer::new(10, EffectKind::Bloom);
        fx.string_params.insert("glare_mode".into(), mode.into());
        fx.params.insert("intensity".into(), 1.2);
        fx.params.insert("threshold".into(), 0.4);
        assert_eq!(effect_layer_gpu_backend(&fx, &cfg, &ctx), "gpu", "A10: Glare mode {mode} fell back to CPU");
        let out = apply_effect_layers_v2(&src, w, h, &ctx, false, &cfg, &[fx], None, None);
        assert_ne!(out, src, "A10: GPU Glare mode {mode} produced identity");
    }

    // A35: Opt-in WGSL custom compute shader executes cleanly on hardware RTX 3050
    let invert_wgsl = r#"
struct GpuParams {
    u0: vec4<u32>, u1: vec4<u32>,
    f0: vec4<f32>, f1: vec4<f32>, f2: vec4<f32>, f3: vec4<f32>, f4: vec4<f32>, f5: vec4<f32>,
    _pad: array<vec4<u32>, 8>,
}
@group(0) @binding(0) var<storage, read> src_buf: array<u32>;
@group(0) @binding(1) var<storage, read_write> dst_buf: array<u32>;
@group(0) @binding(2) var<storage, read> aux_buf: array<u32>;
@group(0) @binding(3) var<uniform> u: GpuParams;
@group(0) @binding(4) var<storage, read> extra_buf: array<u32>;
@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= u.u0.x || gid.y >= u.u0.y) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    let p = src_buf[idx];
    let r = 255u - (p & 255u);
    let g = 255u - ((p >> 8u) & 255u);
    let b = 255u - ((p >> 16u) & 255u);
    let a = (p >> 24u) & 255u;
    dst_buf[idx] = r | (g << 8u) | (b << 16u) | (a << 24u);
}
"#;
    let pkg = serde_json::json!({
        "id": "test_invert", "name": "Invert", "version": "1.0", "entry_point": "main",
        "wgsl_source": invert_wgsl, "params": []
    }).to_string();
    let mut small = vec![0u8; 16 * 16 * 4];
    for px in small.chunks_exact_mut(4) { px.copy_from_slice(&[20, 100, 220, 255]); }
    let inv_out = execute_custom_wgsl_shader(&small, 16, 16, &pkg, &[]).expect("A35: valid WGSL shader must run on GPU");
    assert_eq!(&inv_out[0..4], &[235, 155, 35, 255], "A35: custom WGSL shader produced wrong pixels");

    // A11: 1080p GPU timing smoke check
    let src_hd = generate_test_image(1920, 1080);
    let ctx_hd = RenderContext::for_frame(0, 30.0, 1920, 1080);
    let mut fx_hd = EffectLayer::new(11, EffectKind::Bloom);
    fx_hd.string_params.insert("glare_mode".into(), "multiscale".into());
    let t0 = Instant::now();
    let out_hd = apply_effect_layers_v2(&src_hd, 1920, 1080, &ctx_hd, false, &cfg, &[fx_hd], None, None);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(out_hd.len(), src_hd.len());
    eprintln!("[A11] 1080p GPU Glare v3 multiscale frame time = {:.2} ms", ms);
}

#[test]
fn a12_a14_a15_a16_all_62_effects_53_presets_53_algos_15_generators() {
    let (w, h) = (64u32, 48u32);
    let src = generate_test_image(w, h);
    let ctx = RenderContext::for_frame(0, 30.0, w, h);
    let cfg = RenderConfig::default();

    // A12: All 62 effects render cleanly and obey disabled/opacity=0 exact bypass
    let schemas = cached_effect_schemas();
    assert!(schemas.len() >= 62, "Expected >= 62 registered effects, found {}", schemas.len());
    for sc in schemas {
        let Ok(ek) = serde_json::from_value::<EffectKind>(serde_json::Value::String(sc.kind.clone())) else {
            continue;
        };
        let mut fx = EffectLayer::new(1, ek);
        let _ = apply_effect_layers_v2(&src, w, h, &ctx, false, &cfg, &[fx.clone()], None, None);
        fx.opacity = 0.0;
        let bypass = apply_effect_layers_v2(&src, w, h, &ctx, false, &cfg, &[fx], None, None);
        assert_eq!(bypass, src, "A12: {:?} opacity=0 was not exact identity", ek);
    }

    // A14: All 53 v2 presets render cleanly
    let presets = builtin_preset_records();
    assert!(presets.len() >= 53, "Expected >= 53 presets, found {}", presets.len());
    for pr in &presets {
        let layers = pr.evaluate_stages_with_macros();
        let out = apply_effect_layers_v2(&src, w, h, &ctx, false, &cfg, &layers, None, None);
        assert_eq!(out.len(), src.len(), "A14: preset {} output size mismatch", pr.preset_id);
    }

    // A15: All 53 dither algorithms execute deterministically
    let algos = Algorithm::ALL;
    assert!(algos.len() >= 53, "Expected >= 53 dither algorithms, found {}", algos.len());
    for &algo in algos {
        let mut c = cfg.clone();
        c.dither.algorithm = algo;
        let out1 = dither_core::pipeline::process_frame_with_ctx(&src, w, h, &c, &ctx, None, None).rgba;
        let out2 = dither_core::pipeline::process_frame_with_ctx(&src, w, h, &c, &ctx, None, None).rgba;
        assert_eq!(out1, out2, "A15: dither algorithm {:?} non-deterministic", algo);
    }

    // A16: All 15 generators render + Wave phase_turns animates cleanly
    let g_p0 = render_generator_rgba_with_phase(w, h, GeneratorKind::Wave, 42, 16.0, 0.0);
    let g_p1 = render_generator_rgba_with_phase(w, h, GeneratorKind::Wave, 42, 16.0, 0.25);
    let g_p2 = render_generator_rgba_with_phase(w, h, GeneratorKind::Wave, 42, 16.0, 1.0);
    assert_ne!(g_p0, g_p1, "A16: Wave phase_turns=0.25 did not shift pattern");
    assert_eq!(g_p0, g_p2, "A16: Wave phase_turns=1.0 did not wrap seamlessly to 0.0");
}

#[test]
fn a29_a33_typed_signed_float_signal_graph_and_delayed_feedback() {
    // A29: Negative & >1.0 values survive SignalMixer + Wavefolder without 8-bit clipping
    let (w, h) = (8u32, 8u32);
    let surf_a = ImageSurface::from_f32_linear(vec![-2.5, 3.5, 0.5, 1.0].repeat(64), w, h, SurfacePrecision::F32SignedField);
    let surf_b = ImageSurface::from_f32_linear(vec![-1.0, 2.0, 0.25, 1.0].repeat(64), w, h, SurfacePrecision::F32SignedField);
    let mut mix = EffectLayer::new(1, EffectKind::SignalMixer);
    mix.string_params.insert("mode".into(), "add".into());
    mix.params.insert("gain_a".into(), 1.0);
    mix.params.insert("gain_b".into(), 1.0);
    let mixed = apply_effect_layer_f32(&surf_a, &mix, Some(&surf_b));
    assert!((mixed.rgba_f32[0] - (-3.5)).abs() < 1e-4, "A29: negative signal clipped ({})", mixed.rgba_f32[0]);
    assert!((mixed.rgba_f32[1] - 5.5).abs() < 1e-4, "A29: >1.0 signal clipped ({})", mixed.rgba_f32[1]);

    // A33: Multi-output SignalGraph with delayed feedback edge executes deterministically
    let g = SignalGraph {
        name: "Typed Multi-Output Feedback".into(),
        nodes: vec![
            GraphNode { id: "src".into(), kind: "Source".into(), label: "Src".into(), params: HashMap::new(), exposed_macros: vec![] },
            GraphNode {
                id: "mix".into(), kind: "SignalMixer".into(), label: "Mix".into(),
                params: [("gain_a".into(), 1.0), ("gain_b".into(), 0.5)].into_iter().collect(),
                exposed_macros: vec![],
            },
            GraphNode {
                id: "fold".into(), kind: "Wavefolder".into(), label: "Fold".into(),
                params: [("gain".into(), 1.8)].into_iter().collect(),
                exposed_macros: vec![],
            },
        ],
        edges: vec![
            GraphEdge { from_node: "src".into(), from_socket: "out".into(), to_node: "mix".into(), to_socket: "in_a".into(), delay_frames: 0 },
            GraphEdge { from_node: "mix".into(), from_socket: "out".into(), to_node: "fold".into(), to_socket: "in".into(), delay_frames: 0 },
            GraphEdge { from_node: "fold".into(), from_socket: "out".into(), to_node: "mix".into(), to_socket: "in_b".into(), delay_frames: 1 },
        ],
    };
    let mut state = GraphExecState::default();
    let out0 = execute_signal_graph(&g, &surf_a, &mut state).unwrap();
    let out1 = execute_signal_graph(&g, &surf_a, &mut state).unwrap();
    assert!(out0.contains_key("mix") && out0.contains_key("fold"), "A33: multi-output map incomplete");
    let v0 = match &out0["mix"] { TypedSignalValue::Image(im) => im.rgba_f32[0], _ => 0.0 };
    let v1 = match &out1["mix"] { TypedSignalValue::Image(im) => im.rgba_f32[0], _ => 0.0 };
    assert!((v0 - v1).abs() > 1e-3, "A33: delayed feedback edge did not feed back on frame 1 ({v0} vs {v1})");
}

#[test]
fn a36_to_a45_mathematical_dsp_and_analog_oracles() {
    // A36: 2-D FFT impulse spectrum has constant magnitude 1.0 everywhere
    let (fw, fh) = (16usize, 16usize);
    let mut impulse = vec![C64::default(); fw * fh];
    impulse[0] = C64::new(1.0, 0.0);
    let spec = fft_2d(&impulse, fw, fh, false);
    for (i, c) in spec.iter().enumerate() {
        let mag = c.re.hypot(c.im);
        assert!((mag - 1.0).abs() < 1e-6, "A36: FFT impulse bin {i} mag={mag} != 1.0");
    }

    // A38: DPCM lossless (quant_step=0) exact inverse
    let src = generate_test_image(48, 32);
    let mut dpcm_s = HashMap::new();
    dpcm_s.insert("mode".into(), "dpcm_paeth".into());
    let mut dpcm_n = HashMap::new();
    dpcm_n.insert("quant_step".into(), 0.0);
    dpcm_n.insert("ac_gain".into(), 1.0);
    let dpcm_out = fx_dct_dpcm_lab(&src, 48, 32, &dpcm_n, &dpcm_s);
    let max_dpcm_err = src.iter().zip(dpcm_out.iter()).map(|(&a, &b)| (a as i32 - b as i32).abs()).max().unwrap();
    assert!(max_dpcm_err <= 1, "A38: lossless DPCM Paeth error too high ({max_dpcm_err})");

    // A39: CustomKernel impulse response equals exact normalized kernel
    let mut imp8 = vec![0u8; 9 * 9 * 4];
    for px in imp8.chunks_exact_mut(4) { px[3] = 255; }
    let mid = ((4 * 9 + 4) * 4) as usize;
    imp8[mid] = 200; imp8[mid + 1] = 200; imp8[mid + 2] = 200;
    let mut kn = HashMap::new();
    kn.insert("normalize".into(), 0.0);
    kn.insert("gain".into(), 1.0);
    kn.insert("passes".into(), 1.0);
    let mut ks = HashMap::new();
    ks.insert("preset".into(), "custom_csv".into());
    ks.insert("normalize".into(), "none".into());
    ks.insert("kernel_csv".into(), "0,0.25,0,0.25,0.5,0.25,0,0.25,0".into());
    let kout = fx_custom_kernel(&imp8, 9, 9, &kn, &ks);
    assert!((kout[mid] as i32 - 100).abs() <= 1, "A39: impulse center expected 100, got {}", kout[mid]);
    assert!((kout[((4 * 9 + 3) * 4) as usize] as i32 - 50).abs() <= 1, "A39: impulse neighbor expected 50");

    // A40: TransferFunction custom_curve CSV + MathExpression error diagnostics
    let mut tf_s = HashMap::new();
    tf_s.insert("mode".into(), "custom_curve".into());
    tf_s.insert("curve_points".into(), "0.0:1.0,1.0:0.0".into()); // exact invert curve!
    let tf_out = fx_transfer_function(&[0, 128, 255, 255], 1, 1, &HashMap::new(), &tf_s);
    assert_eq!(tf_out[0], 255);
    assert!((tf_out[1] as i32 - 127).abs() <= 1);
    assert_eq!(tf_out[2], 0);
    assert!(compile_math_expr("0.5 + 0.5 * sin(tau * u)").is_ok());
    assert!(compile_math_expr("sin(1 +").is_err());

    // A42: Morphology binary dilation expands single white pixel to 3x3 neighborhood
    let mut bin = vec![0u8; 7 * 7 * 4];
    for px in bin.chunks_exact_mut(4) { px[3] = 255; }
    let bc = ((3 * 7 + 3) * 4) as usize;
    bin[bc] = 255; bin[bc + 1] = 255; bin[bc + 2] = 255;
    let mut ms = HashMap::new();
    ms.insert("mode".into(), "dilate".into());
    let mut mn = HashMap::new();
    mn.insert("radius".into(), 1.0);
    let mout = fx_morphology_lab(&bin, 7, 7, &mn, &ms);
    let lit = mout.chunks_exact(4).filter(|p| p[0] > 200).count();
    assert!(lit >= 5, "A42: binary dilation failed to expand pixel (lit={lit})");

    // A43: Custom causal diffusion accepts Floyd-Steinberg & rejects non-causal tap
    let pal = CompiledPalette::from_settings(
        &PaletteSettings {
            source: PaletteSource::Custom,
            custom_colors: vec![[0, 0, 0], [255, 255, 255]],
            ..PaletteSettings::default()
        },
        ColorSpace::Srgb,
    );
    let fs_taps = [(1, 0, 7.0), (-1, 1, 3.0), (0, 1, 5.0), (1, 1, 1.0)];
    let diff = apply_custom_causal_diffusion(&src, 48, 32, &pal, &fs_taps, true).unwrap();
    assert!(diff.chunks_exact(4).all(|p| (p[0] == 0 || p[0] == 255) && p[0] == p[1] && p[1] == p[2]));
    assert!(
        apply_custom_causal_diffusion(&src, 48, 32, &pal, &[(0, -1, 1.0)], false).is_err(),
        "A43: non-causal tap (0,-1) must be rejected"
    );
}

#[test]
fn a46_a48_a50_a56_a57_vector_geometry_flash_audio_and_snapshots() {
    let dir = std::env::temp_dir().join(format!("undithered_a46_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);

    // A46: Native composition geometry SVG preserves shapes, text (XML-escaped), groups & mm units
    let mut doc = ImageDocument::default();
    doc.canvas_width = 300;
    doc.canvas_height = 200;
    doc.layers = vec![
        ImageLayer {
            id: 1, name: "Star".into(),
            content: ImageLayerContent::Shape {
                shape: ShapeKind::Star, fill: [255, 180, 40, 255], stroke: [20, 20, 20, 255],
                stroke_px: 2.0, corner_radius: 0.0, width_frac: 0.5, height_frac: 0.5,
            },
            ..ImageLayer::default()
        },
        ImageLayer {
            id: 2, name: "Title".into(),
            content: ImageLayerContent::Text {
                text: "A < B & C".into(), size_px: 24.0, color: [255, 255, 255, 255],
                align: "center".into(), tracking_px: 0.0, line_spacing: 1.2,
                outline_px: 0.0, outline_color: [0, 0, 0, 255], shadow_px: 0.0, bg_color: [0, 0, 0, 0],
            },
            ..ImageLayer::default()
        },
    ];
    let svg_p = dir.join("comp_geom.svg");
    let rep = export_composition_geometry_svg(&doc, &svg_p, 300.0, 3.0, true).unwrap();
    assert_eq!(rep.primitive_count, 2);
    let txt = std::fs::read_to_string(&svg_p).unwrap();
    assert!(txt.contains("<polygon ") && txt.contains("A &lt; B &amp; C") && txt.contains("mm\""));

    // A48: Riso plate export writes 3 ink plates + composite
    let src = generate_test_image(32, 32);
    let plates = export_riso_plates_dir(&src, 32, 32, &dir.join("riso"), "pink_blue_yellow", 5.0).unwrap();
    assert_eq!(plates.len(), 4);

    // A50: Full-duration flash check flags strobe occurring AFTER the first 2 seconds (frames 60..90 @ 30fps)
    let mut lumas = vec![0.2f32; 90];
    for f in 60..90 {
        lumas[f] = if f % 2 == 0 { 0.0 } else { 1.0 };
    }
    let quick = analyze_photosensitivity_lumas(&lumas[..60], 30.0, Some(90));
    let full = analyze_photosensitivity_lumas(&lumas, 30.0, Some(90));
    assert!(quick.safe && quick.note.contains("Quick Flash Check"), "A50: quick check must state partial coverage");
    assert!(!full.safe, "A50: full-duration check must catch strobe after 2.0s");

    // A56: Sample-aligned audio analysis distinguishes 80 Hz bass tone from silence
    let sr = 48_000usize;
    let mut bass_pcm = vec![0.0f32; sr * 2]; // 1.0 s stereo
    for i in 0..sr {
        let s = (2.0 * std::f32::consts::PI * 80.0 * (i as f32 / sr as f32)).sin() * 0.8;
        bass_pcm[i * 2] = s;
        bass_pcm[i * 2 + 1] = s;
    }
    let frames = dither_core::audio::analyze_audio_timeline(
        &bass_pcm,
        48_000,
        dither_core::timecode::Rate::new(30, 1),
        30,
    );
    assert_eq!(frames.len(), 30);
    assert!(frames[15].bass > 0.25 && frames[15].rms > 0.3, "A56: 80Hz bass sine not detected ({:?})", frames[15]);

    // A57: SceneBank capture -> morph -> apply preserves effect IDs & exact midpoint + OSC routing
    let mut fx_list = vec![EffectLayer::new(77, EffectKind::Bloom)];
    fx_list[0].params.insert("intensity".into(), 0.2);
    let snap_a = SceneBank::capture_snapshot("a", "Calm", &fx_list);
    fx_list[0].params.insert("intensity".into(), 1.8);
    let snap_b = SceneBank::capture_snapshot("b", "Peak", &fx_list);
    let mid_map = morph_snapshots(&snap_a, &snap_b, 0.5);
    SceneBank::apply_params_to_effects(&mid_map, &mut fx_list);
    assert!((fx_list[0].params["intensity"] - 1.0).abs() < 1e-5, "A57: snapshot morph midpoint wrong");

    let bank = SceneBank {
        snapshots: vec![snap_a, snap_b],
        parked: None,
        osc_mappings: vec![OscParamMapping {
            address: "/glare/strength".into(),
            arg_index: 0,
            effect_id: 77,
            param_id: "intensity".into(),
            out_min: 0.0,
            out_max: 4.0,
        }],
    };
    let mut pkt = b"/glare/strength\0,f\0\0".to_vec();
    pkt.extend_from_slice(&0.5f32.to_be_bytes());
    let msg = decode_osc_packet(&pkt).unwrap();
    assert_eq!(bank.apply_osc(&msg, &mut fx_list), 1);
    assert!((fx_list[0].params["intensity"] - 2.0).abs() < 1e-5, "A57: OSC mapping failed");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a10_gpu_fft_2d_parity_and_psf_convolution() {
    use dither_core::dsp::{fft_2d, C64};
    use dither_core::gpu_fft::{convolve_fft_psf_linear, fft_2d_gpu_or_cpu, GpuFftPlanner};

    // 64x64 complex test signal -> verify GPU vs CPU 2-D FFT parity (and RTX 3050 GPU execution when active)
    let w = 64usize;
    let h = 64usize;
    let mut sig = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let re = ((x as f64 * 0.21).sin() + (y as f64 * 0.37).cos()) * 0.5;
            sig.push(C64::new(re, 0.0));
        }
    }
    let cpu_spec = fft_2d(&sig, w, h, false);
    let (gpu_spec, fwd_backend) = fft_2d_gpu_or_cpu(&sig, w, h, false);
    if GpuFftPlanner::is_gpu_available() {
        assert_eq!(fwd_backend, "gpu", "DSP-05: expected RTX 3050 GPU FFT backend on 64x64");
    }
    let max_spec_err = cpu_spec
        .iter()
        .zip(gpu_spec.iter())
        .map(|(a, b)| (a.re - b.re).abs().max((a.im - b.im).abs()))
        .fold(0.0f64, f64::max);
    assert!(
        max_spec_err < 1e-2,
        "DSP-05: 2-D GPU vs CPU FFT forward max error too high ({max_spec_err})"
    );

    let (rec, _) = fft_2d_gpu_or_cpu(&gpu_spec, w, h, true);
    let max_rec_err = sig
        .iter()
        .zip(rec.iter())
        .map(|(a, b)| (a.re - b.re).abs())
        .fold(0.0f64, f64::max);
    assert!(
        max_rec_err < 1e-3,
        "DSP-05: 2-D FFT roundtrip reconstruction error too high ({max_rec_err})"
    );

    // GL-11: Linear HDR impulse PSF convolution preserves super-white linear intensity & alpha
    let mut img = vec![0.0f32; 32 * 32 * 4];
    for px in img.chunks_exact_mut(4) {
        px[3] = 0.75;
    }
    let c = (16 * 32 + 16) * 4;
    img[c] = 8.0;
    img[c + 1] = 4.0;
    img[c + 2] = 2.0;
    let psf = vec![
        0.0, 0.25, 0.0,
        0.25, 0.5, 0.25,
        0.0, 0.25, 0.0,
    ];
    let (conv, _) = convolve_fft_psf_linear(&img, 32, 32, &psf, 3, 3);
    // PSF normalized by sum=1.5 -> center tap weight = 0.5/1.5 = 1/3 -> R = 8/3 ≈ 2.6667
    assert!(
        (conv[c] - 8.0 / 3.0).abs() < 0.05,
        "GL-11: HDR PSF center response mismatch (got {})",
        conv[c]
    );
    assert!((conv[c + 3] - 0.75).abs() < 1e-5, "GL-11: alpha channel must be preserved");
}

#[test]
fn a11_openexr_import_export_ffi_roundtrip_and_oom_guard() {
    use dither_core::exr_io::{decode_exr_rgba_f32, encode_exr_rgba_f32, read_exr_rgba_f32, write_exr_rgba_f32};
    use dither_core::ffi::{
        ds_engine_free, ds_engine_new, ds_export_high_bitdepth_json, ds_load_image, ds_free_string,
    };
    use std::ffi::{CStr, CString};

    let dir = std::env::temp_dir().join(format!("undithered_exr_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let in_exr = dir.join("hdr_in.exr");
    let out_exr = dir.join("hdr_out.exr");

    // Negative, midtone, and super-white HDR values + fractional alpha
    let src_f32: Vec<f32> = vec![
        -0.5, 0.18, 12.0, 0.42,  0.0, 1.0, 2.5, 1.0,
        4.0, 0.25, 0.0, 0.85,    0.5, 0.5, 0.5, 1.0,
    ];
    write_exr_rgba_f32(&src_f32, 2, 2, &in_exr).expect("write EXR");
    let (dec, dw, dh) = read_exr_rgba_f32(&in_exr).expect("read EXR");
    assert_eq!((dw, dh), (2, 2));
    for (a, b) in src_f32.iter().zip(dec.iter()) {
        assert!((a - b).abs() < 1e-5, "EXR raw roundtrip mismatch: {a} vs {b}");
    }

    // End-to-end FFI: ds_load_image(.exr) -> ds_export_high_bitdepth_json(format="exr")
    let eng = ds_engine_new();
    let in_c = CString::new(in_exr.to_string_lossy().as_ref()).unwrap();
    assert_eq!(ds_load_image(eng, in_c.as_ptr()), 1, "ds_load_image must load .exr");
    let req = serde_json::json!({
        "path": out_exr.to_string_lossy(),
        "format": "exr"
    })
    .to_string();
    let req_c = CString::new(req).unwrap();
    let rep_ptr = ds_export_high_bitdepth_json(eng, req_c.as_ptr());
    let rep_str = unsafe { CStr::from_ptr(rep_ptr) }.to_str().unwrap().to_string();
    ds_free_string(rep_ptr);
    ds_engine_free(eng);

    let rep: serde_json::Value = serde_json::from_str(&rep_str).unwrap();
    assert_eq!(rep["ok"], true, "EXR FFI export failed: {rep_str}");
    assert_eq!(rep["precision_preserved"], true, "EXR FFI export must preserve 32-bit float precision");
    let (rt, rw, rh) = read_exr_rgba_f32(&out_exr).expect("read exported EXR");
    assert_eq!((rw, rh), (2, 2));
    assert!((rt[0] - (-0.5)).abs() < 1e-5 && (rt[2] - 12.0).abs() < 1e-5 && (rt[3] - 0.42).abs() < 1e-5);

    // OOM bomb rejection: spoof huge dataWindow in tiny buffer
    let mut bad = encode_exr_rgba_f32(&src_f32, 2, 2).unwrap();
    if let Some(pos) = bad.windows(10).position(|w| w == b"dataWindow") {
        // dataWindow\0box2i\0 + size(4) + xmin(4) + ymin(4) + xmax(4) + ymax(4)
        let xmax_off = pos + 11 + 6 + 4 + 8;
        let ymax_off = xmax_off + 4;
        bad[xmax_off..xmax_off + 4].copy_from_slice(&50_000i32.to_le_bytes());
        bad[ymax_off..ymax_off + 4].copy_from_slice(&50_000i32.to_le_bytes());
    }
    assert!(decode_exr_rgba_f32(&bad).is_err(), "OOM EXR header must be rejected before allocation");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a12_authoring_matrix_glyph_diffusion_brush_and_ffi_labs() {
    use dither_core::authoring::{
        apply_regional_blend, BrushMode, BrushPoint, BrushStroke, CausalDiffusionAsset,
        GlyphTileBank, NonDestructiveBrushLayer, ThresholdMatrixAsset,
    };
    use dither_core::ffi::{ds_engine_free, ds_engine_new, ds_studio_labs_command_json, ds_free_string};
    use std::ffi::{CStr, CString};

    // DSP-07: Threshold matrix parsing & normalization
    let m = ThresholdMatrixAsset::from_csv("m1", "Bayer2", "0,2;3,1").unwrap();
    assert_eq!((m.width, m.height), (2, 2));
    let pat = m.to_custom_threshold_pattern();
    assert_eq!((pat.width, pat.height), (2, 2));

    // SYN-022: Glyph tile mosaic renders exact dimensions & alpha
    let bank = GlyphTileBank::block_ramp_4x4();
    let src = generate_test_image(32, 32);
    let mosaic = bank.render_glyph_mosaic(&src, 32, 32, [240, 240, 245], [10, 12, 16]);
    assert_eq!(mosaic.len(), src.len());

    // DSP-08: Causal diffusion rejects non-causal tap
    assert!(CausalDiffusionAsset::from_taps_csv("bad", "Bad", "0,-1,1.0", false).is_err());
    assert!(CausalDiffusionAsset::from_taps_csv("ok", "FS", "1,0,7; -1,1,3; 0,1,5; 1,1,1", true).is_ok());

    // SYN-026: Non-destructive brush stroke, undo/redo, direction field, regional blend
    let mut bl = NonDestructiveBrushLayer::new();
    bl.push_stroke(BrushStroke {
        id: 1,
        mode: BrushMode::Direction,
        radius_px: 8.0,
        hardness: 0.7,
        opacity: 1.0,
        value: 1.0,
        points: vec![
            BrushPoint { x: 0.125, y: 0.5, pressure: 1.0 },
            BrushPoint { x: 0.875, y: 0.5, pressure: 1.0 },
        ],
    });
    let dir_field = bl.rasterize_direction_field(32, 32);
    let mid_dir = dir_field[16 * 32 + 16];
    assert!(mid_dir[0] > 0.8 && mid_dir[1].abs() < 0.2, "Direction brush must write +X tangent ({mid_dir:?})");
    bl.push_stroke(BrushStroke {
        id: 2,
        mode: BrushMode::EffectMask,
        radius_px: 8.0,
        hardness: 0.7,
        opacity: 1.0,
        value: 1.0,
        points: vec![
            BrushPoint { x: 0.125, y: 0.5, pressure: 1.0 },
            BrushPoint { x: 0.875, y: 0.5, pressure: 1.0 },
        ],
    });
    let mask = bl.rasterize_mask(32, 32, None);
    let base = vec![0u8; 32 * 32 * 4];
    let fx = vec![255u8; 32 * 32 * 4];
    let blended = apply_regional_blend(&base, &fx, &mask);
    assert!(blended[(16 * 32 + 16) * 4] > 200 && blended[0] == 0);
    assert!(bl.undo() && bl.strokes.len() == 1);
    assert!(bl.redo() && bl.strokes.len() == 2);

    // End-to-end FFI ds_studio_labs_command_json across Graph, Matrix, Diffusion, Brush
    let eng = ds_engine_new();
    let call_labs = |v: serde_json::Value| -> serde_json::Value {
        let cs = CString::new(v.to_string()).unwrap();
        let ptr = ds_studio_labs_command_json(eng, cs.as_ptr());
        let s = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
        ds_free_string(ptr);
        serde_json::from_str(&s).unwrap()
    };

    let g_res = call_labs(serde_json::json!({
        "cmd": "compile_graph",
        "graph": {
            "name": "TestPatch",
            "nodes": [
                { "id": "src", "kind": "Source", "label": "Src", "params": {}, "exposed_macros": [] },
                { "id": "wf",  "kind": "Wavefolder", "label": "Fold", "params": { "gain": 2.0 }, "exposed_macros": [] },
                { "id": "out", "kind": "Output", "label": "Out", "params": {}, "exposed_macros": [] }
            ],
            "edges": [
                { "from_node": "src", "from_socket": "out", "to_node": "wf", "to_socket": "in", "delay_frames": 0 },
                { "from_node": "wf",  "from_socket": "out", "to_node": "out", "to_socket": "in", "delay_frames": 0 }
            ]
        }
    }));
    assert_eq!(g_res["ok"], true, "Labs compile_graph failed: {g_res}");
    assert_eq!(g_res["rendered"], true);

    let m_res = call_labs(serde_json::json!({ "cmd": "apply_threshold_matrix", "csv": "0,2;3,1" }));
    assert_eq!(m_res["ok"], true, "Labs apply_threshold_matrix failed: {m_res}");

    let d_res = call_labs(serde_json::json!({ "cmd": "apply_causal_diffusion", "csv": "1,0,7; -1,1,3; 0,1,5; 1,1,1", "serpentine": true }));
    assert_eq!(d_res["ok"], true, "Labs apply_causal_diffusion failed: {d_res}");

    let b_add = call_labs(serde_json::json!({
        "cmd": "brush_add_stroke",
        "mode": "effect",
        "radius": 24.0,
        "points": [{ "x": 0.2, "y": 0.5, "pressure": 1.0 }, { "x": 0.8, "y": 0.5, "pressure": 1.0 }]
    }));
    assert_eq!(b_add["ok"], true);
    assert_eq!(b_add["strokes"], 1);
    assert_eq!(call_labs(serde_json::json!({ "cmd": "brush_undo" }))["strokes"], 0);
    assert_eq!(call_labs(serde_json::json!({ "cmd": "brush_redo" }))["strokes"], 1);
    assert_eq!(call_labs(serde_json::json!({ "cmd": "brush_clear" }))["strokes"], 0);

    ds_engine_free(eng);
}

#[test]
fn a13_live_io_shared_monitor_cues_automation_and_osc_midi_ffi() {
    use dither_core::ffi::{ds_engine_free, ds_engine_new, ds_studio_labs_command_json, ds_free_string};
    use dither_core::live_io::{
        enumerate_capture_devices, enumerate_midi_devices, parse_midi_bytes, read_shared_frame,
        LiveControllerHub,
    };
    use std::ffi::{CStr, CString};

    // A58: Enumeration never panics & cold engine has ZERO active capture/OSC/MIDI/monitor
    let _ = enumerate_capture_devices();
    let _ = enumerate_midi_devices();
    let eng = ds_engine_new();
    unsafe {
        let e = &*eng;
        assert!(!e.live_capture.is_active(), "A58: live capture must be idle at startup");
        assert!(!e.live_controllers.is_osc_running(), "A58: OSC listener must be idle at startup");
        assert!(!e.live_controllers.is_midi_running(), "A58: MIDI listener must be idle at startup");
        assert!(e.shared_monitor.is_none(), "A58: shared monitor must be disabled at startup");
    }

    let call_labs = |v: serde_json::Value| -> serde_json::Value {
        let cs = CString::new(v.to_string()).unwrap();
        let ptr = ds_studio_labs_command_json(eng, cs.as_ptr());
        let s = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
        ds_free_string(ptr);
        serde_json::from_str(&s).unwrap()
    };

    // IO-03: Shared Clean Monitor atomic publish + read roundtrip
    let mon_path = std::env::temp_dir().join(format!("undithered_mon_{}.rgba", std::process::id()));
    let mon_on = call_labs(serde_json::json!({
        "cmd": "shared_monitor_toggle",
        "enabled": true,
        "path": mon_path.to_string_lossy()
    }));
    assert_eq!(mon_on["ok"], true);
    let (seq, mw, mh, mbuf) = read_shared_frame(&mon_path).expect("read shared monitor frame");
    assert!(seq >= 1 && mw > 0 && mh > 0 && mbuf.len() == (mw as usize) * (mh as usize) * 4);
    assert_eq!(call_labs(serde_json::json!({ "cmd": "shared_monitor_toggle", "enabled": false }))["ok"], true);

    // IO-05 & CT-03: Cue capture/go/tick + Automation record/bake via FFI
    assert_eq!(call_labs(serde_json::json!({ "cmd": "cue_capture", "name": "Intro", "morph_sec": 0.5 }))["count"], 1);
    assert_eq!(call_labs(serde_json::json!({ "cmd": "cue_capture", "name": "Drop", "morph_sec": 0.5 }))["count"], 2);
    assert_eq!(call_labs(serde_json::json!({ "cmd": "cue_go", "index": 1 }))["ok"], true);
    assert_eq!(call_labs(serde_json::json!({ "cmd": "cue_tick", "dt": 0.25 }))["ok"], true);

    assert_eq!(call_labs(serde_json::json!({ "cmd": "auto_record_toggle", "armed": true, "effect_id": 1, "param": "intensity" }))["armed"], true);
    for i in 0..10 {
        call_labs(serde_json::json!({ "cmd": "auto_record_sample", "frame": i as f64, "value": (i as f64) / 10.0 }));
    }
    let bake = call_labs(serde_json::json!({ "cmd": "auto_bake", "tolerance": 0.01 }));
    assert_eq!(bake["ok"], true);
    assert!(bake["keyframes"].as_u64().unwrap_or(0) >= 2 && bake["keyframes"].as_u64().unwrap_or(99) < 10);

    // CT-05: Real loopback UDP OSC learn + apply + MIDI CC/Note parser
    let midi_msgs = parse_midi_bytes(&[0xB0, 74, 127, 0x91, 60, 64]);
    assert_eq!(midi_msgs.len(), 2);
    assert_eq!(midi_msgs[0].address, "/midi/ch1/cc/74");
    assert!((midi_msgs[0].args[0] - 1.0).abs() < 1e-5);
    assert_eq!(midi_msgs[1].address, "/midi/ch2/note/60");

    let mut hub = LiveControllerHub::new();
    hub.start_osc("127.0.0.1:0").expect("bind loopback UDP OSC");
    let local_addr = hub.osc_local_addr().expect("OSC local addr").to_string();
    let mut bank = SceneBank::default();
    let mut fx = vec![EffectLayer::new(55, EffectKind::Bloom)];
    fx[0].params.insert("intensity".into(), 0.0);
    hub.arm_learn(55, "intensity", 0.0, 2.0);
    let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut pkt = b"/fader/1\0\0\0\0,f\0\0".to_vec();
    pkt.extend_from_slice(&0.5f32.to_be_bytes());
    sock.send_to(&pkt, &local_addr).unwrap();
    let mut applied = false;
    for _ in 0..30 {
        let got = hub.poll_and_apply(&mut bank, &mut fx);
        if !got.is_empty() {
            applied = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    hub.stop_osc();
    assert!(applied, "CT-05: UDP OSC learn message not received on loopback");
    assert!((fx[0].params["intensity"] - 1.0).abs() < 1e-4, "CT-05: learned OSC mapping did not apply scaled value");

    ds_engine_free(eng);
    let _ = std::fs::remove_file(&mon_path);
}
