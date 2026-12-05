use std::ffi::{CStr, CString};

use dither_core::config::RenderConfig;
use dither_core::ffi::{
    ds_engine_free, ds_engine_new, ds_free_string, ds_get_gpu_info_json, ds_get_preferences_json,
    ds_set_preferences_json,
};
use dither_core::gpu::{configure_gpu, get_gpu_status, is_gpu_active};
use dither_core::nle::apply_effect_layers_v2;
use dither_core::preset_store::builtin_preset_records;
use dither_core::render_core::RenderContext;

#[test]
fn qa_035_gpu_compute_parity_and_software_toggle() {
    // 1. Verify hardware GPU detection & activation in Auto mode
    let st_auto = configure_gpu("auto", "auto");
    let has_hw_gpu = st_auto.adapters.iter().any(|a| a.is_hardware);
    eprintln!(
        "[QA-035] GPU auto status: backend={} adapter='{}' api={} hw_adapters={}",
        st_auto.active_backend,
        st_auto.active_adapter,
        st_auto.active_api,
        st_auto.adapters.iter().filter(|a| a.is_hardware).count()
    );
    if has_hw_gpu {
        assert_eq!(st_auto.active_backend, "gpu");
        assert!(is_gpu_active());
    }

    // 2. Build 512x384 rich test image and render Cyber Phosphor CRT (6 unpacked FX stages)
    let (w, h) = (512u32, 384u32);
    let mut src = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            src[i] = ((x * 255) / w) as u8;
            src[i + 1] = ((y * 255) / h) as u8;
            src[i + 2] = (((x ^ y) * 3) & 255) as u8;
            src[i + 3] = 255;
        }
    }
    let ctx = RenderContext::for_frame(0, 30.0, w, h);
    let cyber = builtin_preset_records()
        .into_iter()
        .find(|p| p.preset_id == "builtin:cyber_crt")
        .expect("builtin:cyber_crt must exist");
    let layers = cyber.evaluate_stages_with_macros();
    assert!(layers.len() >= 5);

    // Per-stage parity diagnostic
    for (idx, l) in layers.iter().enumerate() {
        configure_gpu("auto", "auto");
        let g = apply_effect_layers_v2(&src, w, h, &ctx, false, &RenderConfig::default(), std::slice::from_ref(l), None, None);
        configure_gpu("software", "auto");
        let c = apply_effect_layers_v2(&src, w, h, &ctx, false, &RenderConfig::default(), std::slice::from_ref(l), None, None);
        let mad_i: f64 = g.iter().zip(c.iter()).map(|(&a, &b)| (a as i32 - b as i32).unsigned_abs() as f64).sum::<f64>() / g.len() as f64;
        eprintln!("[QA-035] Stage #{idx} ({:?} '{}'): GPU vs CPU MAD = {:.3}", l.kind, l.name, mad_i);
    }
    configure_gpu("auto", "auto");

    let out_gpu = apply_effect_layers_v2(
        &src,
        w,
        h,
        &ctx,
        false,
        &RenderConfig::default(),
        &layers,
        None,
        None,
    );

    // 3. Switch live to Software (CPU) and compare parity
    let st_sw = configure_gpu("software", "auto");
    assert_eq!(st_sw.active_backend, "software");
    assert!(!is_gpu_active());

    let out_cpu = apply_effect_layers_v2(
        &src,
        w,
        h,
        &ctx,
        false,
        &RenderConfig::default(),
        &layers,
        None,
        None,
    );

    assert_eq!(out_gpu.len(), out_cpu.len());
    let mut sum_abs: u64 = 0;
    let mut non_zero_gpu = 0usize;
    for (&g, &c) in out_gpu.iter().zip(out_cpu.iter()) {
        sum_abs += (g as i32 - c as i32).unsigned_abs() as u64;
        if g > 10 {
            non_zero_gpu += 1;
        }
    }
    let mad = sum_abs as f64 / out_gpu.len() as f64;
    eprintln!("[QA-035] Cyber Phosphor CRT 6-stage GPU vs CPU MAD = {:.3} / 255", mad);
    assert!(non_zero_gpu > (w * h) as usize, "GPU output looks blank!");
    assert!(
        mad < 2.0,
        "GPU vs CPU output diverged too much (MAD={:.3} / 255)",
        mad
    );

    // 4. Verify FFI preferences & ds_get_gpu_info_json live switching
    let eng = ds_engine_new();
    let mut prefs: serde_json::Value = {
        let p = ds_get_preferences_json(eng);
        let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
        ds_free_string(p);
        serde_json::from_str(&s).unwrap()
    };
    prefs["playback"]["render_backend"] = serde_json::json!("software");
    prefs["export"]["hardware_encoder"] = serde_json::json!("cpu");
    let raw = CString::new(prefs.to_string()).unwrap();
    let res = ds_set_preferences_json(eng, raw.as_ptr());
    let res_s = unsafe { CStr::from_ptr(res) }.to_string_lossy().into_owned();
    ds_free_string(res);
    assert!(res_s.contains("\"ok\":true"), "set_prefs failed: {res_s}");

    let gptr = ds_get_gpu_info_json(eng);
    let gjson: serde_json::Value = {
        let s = unsafe { CStr::from_ptr(gptr) }.to_string_lossy().into_owned();
        ds_free_string(gptr);
        serde_json::from_str(&s).unwrap()
    };
    assert_eq!(gjson["active_backend"], "software");

    // Restore Auto GPU
    prefs["playback"]["render_backend"] = serde_json::json!("auto");
    prefs["playback"]["gpu_adapter"] = serde_json::json!("auto");
    prefs["export"]["hardware_encoder"] = serde_json::json!("auto");
    let raw2 = CString::new(prefs.to_string()).unwrap();
    let res2 = ds_set_preferences_json(eng, raw2.as_ptr());
    ds_free_string(res2);
    if has_hw_gpu {
        assert_eq!(get_gpu_status().active_backend, "gpu");
    }

    ds_engine_free(eng);
}

#[test]
fn gpu_stale_adapter_recovery_rescan_and_glitch_shared_device_sync() {
    use dither_core::ffi::ds_rescan_gpu_json;
    use dither_core::glitch::gpu::{glitch_gpu_status, gpu_hash32_golden_test};
    use dither_core::gpu::rescan_gpu;

    let base = rescan_gpu();
    let hw_adapters: Vec<_> = base.adapters.iter().filter(|a| a.is_hardware).cloned().collect();
    if hw_adapters.is_empty() {
        assert!(!base.diagnostics.is_empty(), "Missing GPU must report clear diagnostics");
        return;
    }

    // 1. Stale/missing saved adapter name from another machine MUST auto-recover to hardware GPU!
    let recovered = configure_gpu("auto", "Nonexistent GeForce RTX 9999 Ti");
    assert_eq!(
        recovered.active_backend, "gpu",
        "Stale configured_adapter must auto-recover to best hardware GPU, diag={}",
        recovered.diagnostics
    );
    assert!(
        recovered.diagnostics.contains("unavailable") || !recovered.diagnostics.is_empty(),
        "Recovered status must include clear diagnostic note"
    );

    // 2. Shared single device: Advanced Glitch MUST match Main FX GPU and track live switches!
    let auto_st = configure_gpu("auto", "auto");
    assert_eq!(auto_st.active_backend, "gpu");
    let gl_auto = glitch_gpu_status();
    assert!(gl_auto.available, "Glitch GPU must be active in auto mode");
    assert_eq!(
        gl_auto.adapter_name, auto_st.active_adapter,
        "Main FX and Advanced Glitch must share the exact same active GPU"
    );
    let hashes = gpu_hash32_golden_test(&[0, 1, 42, 0xDEAD_BEEF]).expect("hash test on shared GPU");
    assert_eq!(hashes.len(), 4);

    // If a second hardware GPU exists (e.g. iGPU + dGPU), verify BOTH engines switch together cleanly
    if let Some(other) = hw_adapters.iter().find(|a| a.name != auto_st.active_adapter) {
        let sw = configure_gpu("gpu", &other.name);
        assert_eq!(sw.active_backend, "gpu");
        assert_eq!(sw.active_adapter, other.name);
        let gl_sw = glitch_gpu_status();
        assert!(gl_sw.available);
        assert_eq!(gl_sw.adapter_name, other.name, "Glitch GPU must follow live adapter switch");
        assert!(gpu_hash32_golden_test(&[7, 13, 99]).is_ok());
    }

    // Switching to software disables BOTH main FX and Glitch GPU
    let off = configure_gpu("software", "auto");
    assert_eq!(off.active_backend, "software");
    assert!(!glitch_gpu_status().available);

    // Restore Auto + verify FFI rescan endpoint
    let restored = configure_gpu("auto", "auto");
    assert_eq!(restored.active_backend, "gpu");
    let eng = ds_engine_new();
    let rptr = ds_rescan_gpu_json(eng);
    let rjson: serde_json::Value = {
        let s = unsafe { CStr::from_ptr(rptr) }.to_string_lossy().into_owned();
        ds_free_string(rptr);
        serde_json::from_str(&s).unwrap()
    };
    assert_eq!(rjson["active_backend"], "gpu");
    assert!(!rjson["diagnostics"].as_str().unwrap_or("").is_empty());
    ds_engine_free(eng);
}
