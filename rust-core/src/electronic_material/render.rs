//! Scene-linear HDR render pipeline for Procedural Electronic Material Synthesis (§3–§17).
//!
//! Executes all stages in linear floating-point RGBA32F, calls the shared native
//! `crate::glare::fx_glare_v3_f32` optical glare directly on HDR radiance (`> 1.0`),
//! supports all 13 live intermediate probes, deterministic feedback with checkpoint seek,
//! and dispatches eligible pixel-synthesis passes to the native wgpu/Vulkan compute engine
//! with seamless Rayon CPU reference fallback.

use std::collections::HashMap;
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use rayon::prelude::*;

use super::gpu;
use super::noise::{
    blue_noise_01, domain_warp_vec, evolving_value_noise, fbm_2d, gabor_noise_2d,
    GaborNoiseField, smoothstep, SALT_COARSE, SALT_FINE, SALT_GABOR, SALT_MID,
};
use super::operators::{
    apply_analog_network, apply_phase_shaper, apply_repeat_mode, apply_terminal_collapse,
    apply_virtual_display_rescan, compute_mask_edt_sdf, eval_analytic_sdf, eval_coord_field,
    eval_raster_deflection_inverse, eval_raster_weave, linear_luma, quantize_cyclic,
    quantize_linear_rgb, render_raster_deflection_forward, resolve_adaptive_levels,
    sample_linear_rgb_bilinear, srgb_rgb_to_linear, srgb_u8_to_linear,
    tone_transform_linear_to_display, tone_transform_to_srgb_rgba8, CompiledPalette,
};
use super::settings::{
    eval_envelope, ElectronicMaterialSettings, LocalLevelsSource, MaterialBranchSettings,
    MaterialMode, NoiseTimeMode, OutputProbe, QualityTier, QuantStage, RasterRenderMode, ShapeKind,
    SilhouetteFillMode,
};

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ElectronicMaterialTelemetry {
    pub backend: String,
    pub adapter_name: String,
    pub zero_intermediate_readback: bool,
    pub vram_bytes: u64,
    pub width: u32,
    pub height: u32,
    pub frame: f64,
    pub total_ms: f64,
    pub synthesis_ms: f64,
    pub analog_ms: f64,
    pub glare_ms: f64,
    pub rescan_ms: f64,
    pub collapse_ms: f64,
    pub peak_hdr_value: f32,
    pub gpu_fallback_reason: Option<String>,
}

static LAST_TELEMETRY: Mutex<Option<ElectronicMaterialTelemetry>> = Mutex::new(None);
static GPU_FORCE_CPU: AtomicU64 = AtomicU64::new(0);

pub fn get_last_telemetry() -> ElectronicMaterialTelemetry {
    LAST_TELEMETRY
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_default()
}

/// Test/benchmark helper: force CPU reference backend (`true`) or allow automatic GPU (`false`).
pub fn set_force_cpu_backend(force_cpu: bool) {
    GPU_FORCE_CPU.store(if force_cpu { 1 } else { 0 }, Ordering::Relaxed);
}

pub fn is_force_cpu_backend() -> bool {
    GPU_FORCE_CPU.load(Ordering::Relaxed) != 0
}

/// Deterministic optical feedback state (`Delay(1)` + checkpoint ring buffer, §14.5 / M35–M36).
#[derive(Debug, Clone, Default)]
pub struct ElectronicMaterialFeedbackState {
    pub width: usize,
    pub height: usize,
    pub last_frame: Option<i64>,
    pub buffer: Vec<[f32; 3]>,
}

impl ElectronicMaterialFeedbackState {
    pub fn reset(&mut self) {
        self.width = 0;
        self.height = 0;
        self.last_frame = None;
        self.buffer.clear();
    }

    /// Blend transformed previous frame into `cur` with color folding and soft HDR limiting.
    pub fn apply_and_store(
        &mut self,
        cur: &mut [[f32; 3]],
        w: usize,
        h: usize,
        frame_i64: i64,
        fb: &super::settings::FeedbackSettings,
    ) {
        if !fb.enabled || fb.retention <= 1e-5 || w == 0 || h == 0 {
            return;
        }
        let valid_prev = self.width == w
            && self.height == h
            && self.buffer.len() == w * h
            && self.last_frame == Some(frame_i64 - 1);

        if valid_prev {
            let ret = fb.retention.clamp(0.0, 0.96);
            let inv_scale = 1.0 / fb.scale.clamp(0.5, 2.0);
            let (sr, cr) = (-fb.rotate_deg).to_radians().sin_cos();
            let tx = fb.translate_x_px / w as f32;
            let ty = fb.translate_y_px / h as f32;
            let fold = fb.color_fold.clamp(0.0, 1.0);
            let limit = fb.soft_limit.max(0.5);
            let prev = &self.buffer;

            cur.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
                let v = (y as f32 + 0.5) / h as f32;
                let dv = v - 0.5 - ty;
                for x in 0..w {
                    let u = (x as f32 + 0.5) / w as f32;
                    let du = u - 0.5 - tx;
                    let su = 0.5 + (du * cr - dv * sr) * inv_scale;
                    let sv = 0.5 + (du * sr + dv * cr) * inv_scale;
                    if su >= 0.0 && su <= 1.0 && sv >= 0.0 && sv <= 1.0 {
                        let mut p = sample_linear_rgb_bilinear(prev, w, h, su, sv);
                        if fold > 1e-4 {
                            // Subtle cyclic channel fold inside feedback loop
                            let pf = [p[1] * 0.8 + p[2] * 0.2, p[2] * 0.8 + p[0] * 0.2, p[0] * 0.8 + p[1] * 0.2];
                            for c in 0..3 {
                                p[c] = p[c] + (pf[c] - p[c]) * fold;
                            }
                        }
                        for c in 0..3 {
                            let sum = row[x][c] + p[c] * ret;
                            // Soft rational limiter preventing runaway feedback oscillation
                            row[x][c] = if sum > limit {
                                limit + (sum - limit) / (1.0 + (sum - limit))
                            } else {
                                sum.max(0.0)
                            };
                        }
                    }
                }
            });
        }

        self.width = w;
        self.height = h;
        self.last_frame = Some(frame_i64);
        if self.buffer.len() != w * h {
            self.buffer = cur.to_vec();
        } else {
            self.buffer.copy_from_slice(cur);
        }
    }
}

/// All resolved time-varying scalars for a single frame (after Tables A/B/C/D & MasterControls).
#[derive(Debug, Clone)]
pub struct EvaluatedFrameParams {
    pub frame: f64,
    pub frame_idx: u32,
    pub t_sec: f32,
    pub loop_period_sec: f32,
    pub fg_t_sec: f32,
    pub bg_t_sec: f32,

    // Table A
    pub beam_mix: f32,
    pub bg_vis: f32,
    pub fg_gain: f32,
    pub overdrive: f32,
    pub texture: f32,
    pub rim_vis: f32,
    pub beam_gain: f32,
    pub wide_glare_strength: f32,

    // Table B
    pub beam_pitch_px: f32,
    pub beam_width_px: f32,
    pub deflect_guide_px: f32,
    pub deflect_edge_px: f32,
    pub deflect_column_px: f32,
    pub deflect_ripple_px: f32,
    pub deflect_jitter_px: f32,
    pub display_mask_amount: f32,

    // Table C
    pub bg_mix_b: f32,
    pub bg_mix_c: f32,
    pub red_band_opacity: f32,
    pub weave_mix: f32,
    pub bg_pit: f32,
    pub bg_gabor_angle_deg: f32,
    pub pale_alpha: f32,

    // Table D
    pub collapse_scale_y: f32,
    pub collapse_source_vis: f32,
    pub collapse_residual_gain: f32,
    pub collapse_residual_width_px: f32,
    pub collapse_jitter_px: f32,
}

impl EvaluatedFrameParams {
    pub fn resolve(settings: &ElectronicMaterialSettings, raw_frame: f64, fps: f64) -> Self {
        let fps_safe = if fps.is_finite() && fps > 0.1 { fps } else { 30.0 };
        let mut frame = if settings.masters.freeze_frame >= 0 {
            settings.masters.freeze_frame as f64
        } else {
            raw_frame.max(0.0)
        };

        let loop_period_frames = settings.envelopes.loop_period_frames.max(1);
        let loop_period_sec = loop_period_frames as f32 / fps_safe as f32;
        if settings.envelopes.seamless_loop {
            frame = frame.rem_euclid(loop_period_frames as f64);
        }

        // Respect intro_enabled / outro_enabled toggles non-destructively
        let env_frame = if settings.envelopes.use_envelopes {
            let mut ef = frame;
            if !settings.masters.intro_enabled && ef < 56.0 {
                ef = 56.0;
            }
            if !settings.masters.outro_enabled && ef > 568.0 {
                ef = 568.0;
            }
            ef
        } else {
            frame
        };

        let t_sec = (frame / fps_safe) as f32;
        let m = &settings.masters;
        let env = &settings.envelopes;

        let eval = |keys: &[super::settings::KeyframePoint], fallback: f32| -> f32 {
            if env.use_envelopes && !keys.is_empty() {
                eval_envelope(keys, env_frame, fallback)
            } else {
                fallback
            }
        };

        let brk = m.breakdown_amount.clamp(0.0, 1.0);
        let rst = m.raster_amount.clamp(0.0, 2.0);
        let tex_m = m.texture_amount.clamp(0.0, 2.0);

        let beam_mix_raw = eval(&env.beam_mix, settings.deflection.beam_mix);
        let bg_vis_raw = eval(&env.bg_vis, 1.0);
        let fg_gain_raw = eval(&env.fg_gain, settings.fg.emission_gain);
        let overdrive_raw = eval(&env.overdrive, settings.analog.overdrive_mix);
        let texture_raw = eval(&env.texture, 1.0);
        let rim_vis_raw = eval(&env.rim_vis, 1.0);
        let beam_gain_raw = eval(&env.beam_gain, settings.deflection.beam_gain);
        let wide_glare_raw = eval(&env.wide_glare_strength, settings.optical.wide_strength);

        let collapse_scale_raw = eval(&env.collapse_scale_y, settings.collapse.scale_y);
        let collapse_src_raw = eval(&env.collapse_source_vis, settings.collapse.source_visibility);
        let collapse_res_raw = eval(&env.collapse_residual_gain, settings.collapse.residual_gain);

        // Scale breakdown stages cleanly by `breakdown_amount`
        let beam_mix = (beam_mix_raw * brk * rst).clamp(0.0, 1.0);
        let bg_vis = 1.0 + (bg_vis_raw - 1.0) * brk;
        let fg_gain = settings.fg.emission_gain + (fg_gain_raw - settings.fg.emission_gain) * brk;
        let overdrive = (overdrive_raw * brk).clamp(0.0, 1.0);
        let collapse_scale_y = 1.0 + (collapse_scale_raw - 1.0) * brk;
        let collapse_source_vis = 1.0 + (collapse_src_raw - 1.0) * brk;
        let collapse_residual_gain = (collapse_res_raw * brk).max(0.0);

        let bg_mix_b = if env.seamless_loop && env.bg_mix_b.is_empty() {
            (0.50 + 0.35 * (TAU * (t_sec / loop_period_sec) + 0.6).sin()).clamp(0.0, 1.0)
        } else {
            eval(&env.bg_mix_b, settings.bg.palette_mix_b).clamp(0.0, 1.0)
        };
        let bg_mix_c = if env.seamless_loop && env.bg_mix_c.is_empty() {
            (0.15 + 0.12 * (TAU * (t_sec / loop_period_sec) + 2.0).sin()).clamp(0.0, 1.0)
        } else {
            eval(&env.bg_mix_c, settings.bg.palette_mix_c).clamp(0.0, 1.0)
        };
        let weave_mix_base = if env.seamless_loop && env.weave_mix.is_empty() {
            0.45 + 0.20 * (TAU * (t_sec / loop_period_sec) + 0.3).sin()
        } else {
            eval(&env.weave_mix, settings.weave.beat_weave_mix)
        };
        let bg_pit_base = if env.seamless_loop && env.bg_pit.is_empty() {
            0.66 + 0.06 * (TAU * 2.0 * (t_sec / loop_period_sec)).sin()
        } else {
            eval(&env.bg_pit, settings.bg.pit_depth)
        };
        let bg_gabor_angle_deg = if env.seamless_loop && env.bg_gabor_angle.is_empty() {
            8.0 + 10.0 * (TAU * (t_sec / loop_period_sec) + 0.4).sin()
        } else {
            eval(&env.bg_gabor_angle, settings.bg.gabor_angle_deg)
        };
        let pale_alpha = if env.seamless_loop && env.pale_alpha.is_empty() {
            (0.33 + 0.09 * (TAU * (t_sec / loop_period_sec) + 1.2).sin()).clamp(0.0, 1.0)
        } else {
            eval(&env.pale_alpha, settings.silhouette.copies.get(1).map(|c| c.alpha).unwrap_or(0.28)).clamp(0.0, 1.0)
        };

        Self {
            frame,
            frame_idx: frame.round().max(0.0) as u32,
            t_sec,
            loop_period_sec,
            fg_t_sec: t_sec * m.fg_speed_multiplier,
            bg_t_sec: t_sec * m.bg_speed_multiplier,

            beam_mix,
            bg_vis: bg_vis.clamp(0.0, 2.0),
            fg_gain: fg_gain.max(0.0),
            overdrive,
            texture: (texture_raw * tex_m).clamp(0.0, 2.0),
            rim_vis: (rim_vis_raw * m.silhouette_visibility).clamp(0.0, 1.0),
            beam_gain: (beam_gain_raw * rst).max(0.0),
            wide_glare_strength: (wide_glare_raw * m.glare_amount).max(0.0),

            beam_pitch_px: eval(&env.beam_pitch, settings.deflection.pitch_px).max(2.0),
            beam_width_px: eval(&env.beam_width, settings.deflection.width_px).max(0.4),
            deflect_guide_px: eval(&env.deflect_guide, settings.deflection.guide_px),
            deflect_edge_px: eval(&env.deflect_edge, settings.deflection.edge_px),
            deflect_column_px: eval(&env.deflect_column, settings.deflection.column_px),
            deflect_ripple_px: eval(&env.deflect_ripple, settings.deflection.ripple_px),
            deflect_jitter_px: eval(&env.deflect_jitter, settings.deflection.jitter_px),
            display_mask_amount: eval(&env.display_mask_amount, settings.rescan.mask_amount),

            bg_mix_b,
            bg_mix_c,
            red_band_opacity: eval(&env.red_band_opacity, settings.bg.top_band_opacity).clamp(0.0, 1.0),
            weave_mix: (weave_mix_base * rst).clamp(0.0, 2.0),
            bg_pit: (bg_pit_base * tex_m).clamp(0.0, 1.0),
            bg_gabor_angle_deg,
            pale_alpha,

            collapse_scale_y: collapse_scale_y.clamp(0.0, 1.0),
            collapse_source_vis: collapse_source_vis.clamp(0.0, 1.0),
            collapse_residual_gain,
            collapse_residual_width_px: eval(&env.collapse_residual_width, settings.collapse.residual_line_width_px).max(0.8),
            collapse_jitter_px: (eval(&env.collapse_jitter_px, settings.collapse.horiz_jitter_px) * brk).max(0.0),
        }
    }
}

/// Evaluate a single material branch (FG or BG) at pixel `(x, y)` in reference coords `(x_ref, y_ref)`.
/// Returns `(linear_rgb, phase_01, grain_val, quant_err)`.
#[allow(clippy::too_many_arguments)]
fn eval_material_branch(
    br: &MaterialBranchSettings,
    pal_a: &CompiledPalette,
    pal_b: Option<&CompiledPalette>,
    pal_c: Option<&CompiledPalette>,
    mix_b: f32,
    mix_c: f32,
    u: f32,
    v: f32,
    x_ref: f32,
    y_ref: f32,
    px: u32,
    py: u32,
    aspect_h_over_w: f32,
    center_u: f32,
    center_v: f32,
    sdf_w: f32,
    src_luma: f32,
    src_guide_depth: f32,
    t_sec: f32,
    phase_offset_master: f32,
    texture_env: f32,
    directional_master: f32,
    pit_depth_eff: f32,
    gabor_angle_eff: f32,
    gabor_field: Option<&GaborNoiseField>,
    weave_val: f32,
    weave_mix_eff: f32,
    scale_ref_per_out: f32,
    loop_period_sec: f32,
    quality: QualityTier,
    emission_gain_eff: f32,
) -> ([f32; 3], f32, f32, f32) {
    let time_mode = br.time_mode;
    let tex_act = texture_env.clamp(0.0, 2.0);
    let tex_01 = tex_act.clamp(0.0, 1.0);

    // 1. Low-frequency organic coordinate warp
    let (mut wu, mut wv) = (u, v);
    if br.low_warp_px > 1e-4 {
        let (dx, dy) = domain_warp_vec(
            x_ref,
            y_ref,
            br.low_warp_scale_px.max(4.0),
            br.low_warp_px,
            t_sec,
            br.coarse_rate_hz,
            time_mode,
            loop_period_sec,
            br.warp_seed,
        );
        wu += dx / 1080.0;
        wv += dy / 1920.0;
    }

    // 2. Primary & secondary coordinate fields + multi-carrier phase bank (§5)
    let (c0, c1) = eval_coord_field(
        br.field_kind,
        wu,
        wv,
        aspect_h_over_w,
        center_u,
        center_v,
        br.angle_deg,
        sdf_w,
        src_luma,
    );

    let p0 = c0 * br.frequency + br.phase0 + phase_offset_master + t_sec * br.rate_tps
        + src_guide_depth * (src_luma - 0.5);
    let p1 = c1 * br.sec_freq + br.sec_phase0 + t_sec * br.sec_rate_tps
        + br.carrier_pm1 * (TAU * p0).sin();
    let p2 = (c0 + c1) * br.third_freq + br.third_phase0 + t_sec * br.third_rate_tps
        + br.carrier_pm2 * (TAU * p1).sin();

    let z_raw = p0 + br.sec_pm_depth * (TAU * p1).sin() + br.third_pm_depth * (TAU * p2).sin();
    let z_rep = apply_repeat_mode(br.repeat_mode, z_raw);
    let z_clean = apply_phase_shaper(br.shaper, z_rep, br.fold_gain, br.fold_mix);

    // Clean color (used when `texture_env == 0` at Frame 0 and crossfaded smoothly)
    let sample_pal = |ph: f32| -> [f32; 3] {
        let mut col = pal_a.sample_linear(ph, br.interp_space, br.saturation);
        if let Some(pb) = pal_b {
            if mix_b > 1e-4 {
                let cb = pb.sample_linear(ph, br.interp_space, br.saturation);
                for i in 0..3 {
                    col[i] = col[i] + (cb[i] - col[i]) * mix_b;
                }
            }
        }
        if let Some(pc) = pal_c {
            if mix_c > 1e-4 {
                let cc = pc.sample_linear(ph, br.interp_space, br.saturation);
                for i in 0..3 {
                    col[i] = col[i] + (cc[i] - col[i]) * mix_c;
                }
            }
        }
        col
    };

    if tex_act <= 1e-4 {
        let mut c = sample_pal(z_clean);
        c[0] *= emission_gain_eff;
        c[1] *= emission_gain_eff;
        c[2] *= emission_gain_eff;
        return (c, z_clean, 0.0, 0.0);
    }

    // 3. Structured multi-band noise bank (§7): coarse + mid + anisotropic Gabor + fine
    let mut nx_ref = x_ref;
    let mut ny_ref = y_ref;
    if br.domain_warp_px > 1e-4 {
        let (dx, dy) = domain_warp_vec(
            x_ref,
            y_ref,
            br.coarse_scale_px.max(4.0) * 0.65,
            br.domain_warp_px * tex_01,
            t_sec,
            br.mid_rate_hz * 0.5,
            time_mode,
            loop_period_sec,
            br.seed.wrapping_add(7),
        );
        nx_ref += dx;
        ny_ref += dy;
    }

    let coarse_oct = match quality {
        QualityTier::Draft => 2,
        QualityTier::Normal => 2,
        QualityTier::High => 3,
    };
    let n_coarse = fbm_2d(
        nx_ref / br.coarse_scale_px.max(2.0),
        ny_ref / br.coarse_scale_px.max(2.0),
        coarse_oct,
        t_sec,
        br.coarse_rate_hz,
        time_mode,
        loop_period_sec,
        br.seed.wrapping_add(13),
        SALT_COARSE,
    );

    let n_mid = evolving_value_noise(
        nx_ref / br.mid_scale_px.max(1.0),
        ny_ref / br.mid_scale_px.max(1.0),
        t_sec,
        br.mid_rate_hz,
        time_mode,
        loop_period_sec,
        br.seed.wrapping_add(29),
        SALT_MID,
    );

    // Anisotropic Gabor noise with time-modulated orientation/anisotropy
    let aniso_mod = 1.0 + br.anisotropy_mod * (TAU * t_sec * br.anisotropy_rate_tps).sin();
    let sigma_y = (br.gabor_sigma_y_px * aniso_mod.max(0.35)).max(1.0);
    let n_gabor = if br.w_gabor > 1e-4 && directional_master > 1e-4 {
        let noise = if let Some(field) = gabor_field {
            field.sample(nx_ref, ny_ref)
        } else {
            gabor_noise_2d(
                nx_ref,
                ny_ref,
                br.gabor_wavelength_px,
                br.gabor_sigma_x_px,
                sigma_y,
                gabor_angle_eff,
                br.gabor_angle_spread_deg,
                br.gabor_impulses,
                t_sec,
                br.gabor_rate_tps,
                scale_ref_per_out,
                quality,
                br.seed.wrapping_add(53),
                SALT_GABOR,
            )
        };
        noise * directional_master.clamp(0.0, 2.0)
    } else {
        0.0
    };

    // Fine locked + evolving blend (eliminates flat digital swimming while keeping tactile shimmer!)
    let n_fine_lock = evolving_value_noise(
        x_ref / br.fine_scale_px.max(0.75),
        y_ref / br.fine_scale_px.max(0.75),
        0.0,
        0.0,
        NoiseTimeMode::Locked,
        loop_period_sec,
        br.seed.wrapping_add(89),
        SALT_FINE,
    );
    let n_fine_dyn = evolving_value_noise(
        nx_ref / br.fine_scale_px.max(0.75),
        ny_ref / br.fine_scale_px.max(0.75),
        t_sec,
        br.fine_rate_hz,
        time_mode,
        loop_period_sec,
        br.seed.wrapping_add(131),
        SALT_FINE,
    );
    let n_fine = n_fine_lock * br.fine_locked_mix + n_fine_dyn * (1.0 - br.fine_locked_mix);

    let w_sum = (br.w_coarse + br.w_mid + br.w_gabor + br.w_fine).max(1e-4);
    let grain = ((br.w_coarse * n_coarse
        + br.w_mid * n_mid
        + br.w_gabor * n_gabor
        + br.w_fine * n_fine)
        / w_sum)
        * br.grain_scale;

    // 4. Correlated blue-noise + structured grain + Raster Weave threshold & phase modulation (§8)
    let bn = blue_noise_01(px as i32, py as i32, br.seed.wrapping_add(173)) - 0.5;
    let thresh_noise = ((1.0 - br.threshold_corr_mix) * bn + br.threshold_corr_mix * grain * 0.5)
        + br.threshold_weave_depth * weave_val * weave_mix_eff;

    let z_noisy = (z_clean
        + tex_act * (br.pre_phase_noise * grain + br.weave_phase_depth * weave_val * weave_mix_eff)
        + tex_act * br.pre_q_noise * bn)
        .rem_euclid(1.0);

    // M19: Adaptive local quantization levels (exact neutral identity at local_levels_depth == 0)
    let local_map_01 = match br.local_levels_source {
        LocalLevelsSource::Grain => (0.5 + 0.5 * grain).clamp(0.0, 1.0),
        LocalLevelsSource::SourceLuma => src_luma.clamp(0.0, 1.0),
        LocalLevelsSource::SdfDistance => (0.5 + sdf_w * 2.0).clamp(0.0, 1.0),
    };
    let eff_levels = resolve_adaptive_levels(
        br.quant_levels,
        local_map_01,
        br.local_levels_depth,
        br.local_levels_min,
        br.local_levels_max,
    );

    let (mut col, quant_err, final_phase) = match br.quant_stage {
        QuantStage::BeforePalette => {
            let (q_ph, err) = quantize_cyclic(
                z_noisy,
                eff_levels,
                thresh_noise * tex_01,
                br.quant_mix * tex_01,
            );
            let c = sample_pal(q_ph);
            (c, err, q_ph)
        }
        QuantStage::AfterPalette => {
            let c0 = sample_pal(z_noisy);
            let (cq, err) = quantize_linear_rgb(
                c0,
                eff_levels,
                thresh_noise * tex_01,
                br.quant_mix * tex_01,
            );
            (cq, err, z_noisy)
        }
    };

    // 5. Micro-pit carving (dark tactile craters/pores — strong on BG f75..240, crisp on FG!)
    let pit_signal = (0.55 * (-n_gabor) + 0.35 * (-n_mid) + 0.25 * (-n_coarse)).max(0.0);
    let pit_mask = smoothstep(
        br.pit_threshold,
        (br.pit_threshold + br.pit_softness.max(0.02)).min(1.5),
        pit_signal,
    );
    let pit_atten = 1.0 - (pit_depth_eff * tex_01).clamp(0.0, 0.96) * pit_mask;
    col[0] *= pit_atten;
    col[1] *= pit_atten;
    col[2] *= pit_atten;

    // 6. Micro-sparkle excitation (crisp multicolored crystalline flecks on FG orb!)
    let spark_signal = 0.55 * n_fine.max(0.0) + 0.35 * n_mid.max(0.0) + 0.25 * n_gabor.max(0.0);
    let spark_mask = smoothstep(
        br.spark_threshold,
        (br.spark_threshold + br.spark_softness.max(0.02)).min(1.5),
        spark_signal,
    );
    if spark_mask > 1e-4 && br.spark_intensity > 1e-4 {
        let spark_col = sample_pal((final_phase + 0.28 + 0.17 * n_fine).rem_euclid(1.0));
        let sp_gain = spark_mask * br.spark_intensity * tex_01;
        for c in 0..3 {
            let target = 1.0 * (1.0 - br.spark_palette_mix) + spark_col[c] * br.spark_palette_mix;
            col[c] += target * sp_gain;
        }
    }

    // 7. Subtle chromatic micro-noise + post grain
    if br.chroma_noise_mix > 1e-4 || br.post_grain > 1e-4 {
        let cn = br.chroma_noise_mix * tex_01 * 0.08;
        let pg = br.post_grain * tex_01;
        let n_r = n_fine;
        let n_g = n_mid * 0.7 - n_fine * 0.3;
        let n_b = -n_fine * 0.6 + n_gabor * 0.4;
        col[0] = (col[0] + cn * n_r * (0.3 + col[0]) + pg * grain).max(0.0);
        col[1] = (col[1] + cn * n_g * (0.3 + col[1]) + pg * grain).max(0.0);
        col[2] = (col[2] + cn * n_b * (0.3 + col[2]) + pg * grain).max(0.0);
    }

    // Smooth crossfade from clean surface (`tex_act = 0`) to fully textured (`tex_act >= 1`)
    if tex_act < 0.999 {
        let clean = sample_pal(z_clean);
        for c in 0..3 {
            col[c] = clean[c] + (col[c] - clean[c]) * tex_01;
        }
    }

    col[0] = (col[0] * emission_gain_eff).max(0.0);
    col[1] = (col[1] * emission_gain_eff).max(0.0);
    col[2] = (col[2] * emission_gain_eff).max(0.0);

    (col, final_phase, grain, quant_err)
}

/// Core scene-linear HDR RGBA32F renderer (`render_electronic_material_f32`).
/// Returns `(linear_rgba32f, telemetry)`.
pub fn render_electronic_material_f32(
    src_linear_rgba: Option<&[f32]>,
    w: u32,
    h: u32,
    frame: f64,
    fps: f64,
    settings_in: &ElectronicMaterialSettings,
    is_export: bool,
    feedback_state: Option<&mut ElectronicMaterialFeedbackState>,
) -> (Vec<f32>, ElectronicMaterialTelemetry) {
    let t_total_start = Instant::now();
    let wi = w as usize;
    let hi = h as usize;
    let n = wi.saturating_mul(hi);
    if n == 0 {
        return (Vec::new(), ElectronicMaterialTelemetry::default());
    }

    let mut settings = settings_in.clone();
    settings.sanitize();
    // Exports always force Combined output (§15.3) unless caller explicitly passed a probe in non-export mode.
    let active_probe = if is_export {
        OutputProbe::Combined
    } else {
        settings.probe
    };

    let ep = EvaluatedFrameParams::resolve(&settings, frame, fps);
    let ref_w = settings.ref_width.max(64) as f32;
    let ref_h = settings.ref_height.max(64) as f32;
    let aspect_h_over_w = hi as f32 / (wi as f32).max(1.0);
    let scale_ref_per_out = ref_w / (wi as f32).max(1.0);
    let scale_out_per_ref = (wi as f32) / ref_w.max(1.0);

    // Optional source extraction (for ReplaceFill, Recolor, Blend, SourceAlpha, SourceLuma)
    let has_source = src_linear_rgba.map(|s| s.len() >= n * 4).unwrap_or(false);
    let use_source_shape = has_source
        && matches!(
            settings.shape.kind,
            ShapeKind::SourceAlpha | ShapeKind::SourceLuma
        );

    let (src_mask_buf, src_sdf_buf, src_luma_buf): (Vec<f32>, Vec<f32>, Vec<f32>) = if has_source {
        let src = src_linear_rgba.unwrap();
        let mut mask = vec![0.0f32; n];
        let mut luma = vec![0.0f32; n];
        let mut has_transparency = false;
        for i in 0..n {
            let o = i * 4;
            let r = src[o].max(0.0);
            let g = src[o + 1].max(0.0);
            let b = src[o + 2].max(0.0);
            let a = src[o + 3].clamp(0.0, 1.0);
            if a < 0.95 {
                has_transparency = true;
            }
            let y = linear_luma([r, g, b]).clamp(0.0, 1.0);
            luma[i] = y;
            mask[i] = match settings.shape.kind {
                ShapeKind::SourceAlpha => a,
                ShapeKind::SourceLuma => (y * a).clamp(0.0, 1.0),
                _ => a,
            };
        }
        let sdf = if use_source_shape {
            if matches!(settings.shape.kind, ShapeKind::SourceAlpha) && !has_transparency {
                // Opaque photo/video: derive SDF edges from source luminance contrast so silhouettes &
                // edge-bent beams follow the actual image subject instead of an empty border!
                let luma_mask: Vec<f32> = luma.iter().map(|&y| if y >= 0.35 { 1.0 } else { 0.0 }).collect();
                compute_mask_edt_sdf(&luma_mask, wi, hi)
            } else {
                compute_mask_edt_sdf(&mask, wi, hi)
            }
        } else {
            Vec::new()
        };
        (mask, sdf, luma)
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };

    // Compile palettes once per frame
    let fg_pal = CompiledPalette::from_stops(&settings.fg.palette);
    let bg_pal_a = CompiledPalette::from_stops(&settings.bg.palette);
    let bg_pal_b = if settings.bg.palette_b.is_empty() {
        None
    } else {
        Some(CompiledPalette::from_stops(&settings.bg.palette_b))
    };
    let bg_pal_c = if settings.bg.palette_c.is_empty() {
        None
    } else {
        Some(CompiledPalette::from_stops(&settings.bg.palette_c))
    };

    let t_synth_start = Instant::now();
    let mut backend_used = "cpu_rayon".to_string();
    let mut adapter_name = "CPU Rayon".to_string();
    let mut vram_bytes = 0u64;
    let mut zero_intermediate_readback = false;
    let mut gpu_full_done = false;
    let mut gpu_fallback_reason: Option<String> = None;

    // Attempt native wgpu/Vulkan GPU compute pipeline whenever eligible:
    // runs ALL 5 stages (synth -> analog -> HDR glare -> homography rescan -> collapse)
    // in VRAM with ZERO intermediate GPU->CPU readbacks when slew/feedback/local-levels are inactive!
    let gpu_eligible = !is_force_cpu_backend()
        && matches!(active_probe, OutputProbe::Combined)
        && matches!(settings.mode, MaterialMode::Generate)
        && !use_source_shape
        && matches!(settings.deflection.render_mode, RasterRenderMode::InversePhaseField)
        && settings.silhouette.spatial_recursion_count == 0
        && matches!(settings.fg.quant_stage, QuantStage::BeforePalette)
        && matches!(settings.bg.quant_stage, QuantStage::BeforePalette)
        && settings.fg.local_levels_depth <= 1e-5
        && settings.bg.local_levels_depth <= 1e-5;

    let run_full_gpu = gpu_eligible
        && !settings.feedback.enabled
        && settings.analog.slew_limit_per_px <= 1e-5;

    let mut hdr_rgb: Vec<[f32; 3]> = Vec::new();
    let mut out_alpha: Vec<f32> = vec![1.0; n];

    if gpu_eligible {
        match gpu::try_render_gpu_pipeline(
            wi,
            hi,
            &settings,
            &ep,
            &fg_pal,
            &bg_pal_a,
            bg_pal_b.as_ref(),
            bg_pal_c.as_ref(),
            run_full_gpu,
        ) {
            Ok(g_out) => {
                hdr_rgb = g_out.rgb;
                gpu_full_done = g_out.full_pipeline_completed;
                zero_intermediate_readback = gpu_full_done;
                vram_bytes = g_out.vram_bytes;
                adapter_name = g_out.adapter_name;
                backend_used = if gpu_full_done {
                    "gpu_wgpu_vulkan_full".to_string()
                } else {
                    "gpu_wgpu_vulkan".to_string()
                };
            }
            Err(reason) => {
                gpu_fallback_reason = Some(reason);
            }
        }
    }

    if gpu_full_done {
        let total_ms = t_total_start.elapsed().as_secs_f64() * 1000.0;
        let peak_hdr_value = hdr_rgb
            .iter()
            .fold(0.0f32, |acc, px| acc.max(px[0]).max(px[1]).max(px[2]));
        let mut rgba = vec![0.0f32; n * 4];
        for i in 0..n {
            rgba[i * 4] = if hdr_rgb[i][0].is_finite() { hdr_rgb[i][0].max(0.0) } else { 0.0 };
            rgba[i * 4 + 1] = if hdr_rgb[i][1].is_finite() { hdr_rgb[i][1].max(0.0) } else { 0.0 };
            rgba[i * 4 + 2] = if hdr_rgb[i][2].is_finite() { hdr_rgb[i][2].max(0.0) } else { 0.0 };
            rgba[i * 4 + 3] = 1.0;
        }
        let tel = ElectronicMaterialTelemetry {
            backend: backend_used,
            adapter_name,
            zero_intermediate_readback,
            vram_bytes,
            width: w,
            height: h,
            frame: ep.frame,
            total_ms,
            synthesis_ms: total_ms,
            analog_ms: 0.0,
            glare_ms: 0.0,
            rescan_ms: 0.0,
            collapse_ms: 0.0,
            peak_hdr_value,
            gpu_fallback_reason,
        };
        if let Ok(mut g) = LAST_TELEMETRY.lock() {
            *g = Some(tel.clone());
        }
        return (rgba, tel);
    }

    // CPU Rayon reference path (also handles all 13 probes, arbitrary source masks/EDT,
    // ForwardScanGeometry, spatial recursion silhouettes, ReplaceFill/Recolor/Blend).
    if hdr_rgb.is_empty() {
        let feather_w = (settings.shape.feather_ref_px / ref_w).max(0.5 / (wi as f32).max(1.0));
        let red_band_lin = srgb_rgb_to_linear(settings.bg.top_band_color);
        let beam_col_lin = srgb_rgb_to_linear(settings.deflection.beam_color_srgb);

        // Pre-build resolved silhouette descriptors (explicit copies + optional spatial recursion)
        let mut sil_list: Vec<(
            f32,
            f32,
            f32,
            f32,
            f32,
            f32,
            bool,
            SilhouetteFillMode,
            [f32; 3],
            [f32; 3],
            f32,
        )> = Vec::new();
        if settings.silhouette.enabled && ep.rim_vis > 1e-4 {
            let dist_mult = settings.masters.silhouette_distance.max(0.0);
            if settings.silhouette.spatial_recursion_count > 0 {
                let count = settings.silhouette.spatial_recursion_count.min(32);
                let base_col = srgb_rgb_to_linear([0x64, 0xCD, 0xD0]);
                // Back-to-front: deepest copy first!
                for k in (1..=count).rev() {
                    let kf = k as f32;
                    let dx = settings.silhouette.recursion_dx_step * kf * dist_mult;
                    let dy = settings.silhouette.recursion_dy_step * kf * dist_mult;
                    let sc = settings.silhouette.recursion_scale_step.powf(kf);
                    let al = settings.silhouette.recursion_alpha_decay.powf(kf) * ep.rim_vis;
                    let ph_off = settings.silhouette.recursion_phase_step * kf;
                    sil_list.push((
                        dx,
                        dy,
                        sc,
                        al,
                        3.0,
                        0.30,
                        false,
                        SilhouetteFillMode::FgPaletteOffset,
                        base_col,
                        base_col,
                        ph_off,
                    ));
                }
            } else {
                for (ci, copy) in settings.silhouette.copies.iter().enumerate() {
                    if !copy.enabled {
                        continue;
                    }
                    let ang = TAU * (copy.orbit_phase0 + ep.t_sec * copy.orbit_rate_tps);
                    let dx = (copy.base_dx + copy.orbit_rx * ang.cos()) * dist_mult;
                    let dy = (copy.base_dy + copy.orbit_ry * ang.sin()) * dist_mult;
                    let alpha_base = if ci == 1 && settings.envelopes.use_envelopes && !settings.envelopes.pale_alpha.is_empty() {
                        ep.pale_alpha
                    } else {
                        copy.alpha
                    };
                    sil_list.push((
                        dx,
                        dy,
                        copy.scale,
                        (alpha_base * ep.rim_vis).clamp(0.0, 1.0),
                        copy.feather_px.max(0.5),
                        copy.edge_texture,
                        copy.ring_only,
                        copy.fill_mode,
                        srgb_rgb_to_linear(copy.color_srgb),
                        srgb_rgb_to_linear(copy.color_warm_srgb),
                        copy.palette_phase_offset,
                    ));
                }
            }
        }

        // Effective deflection struct for this frame
        let mut def_eff = settings.deflection.clone();
        def_eff.pitch_px = ep.beam_pitch_px;
        def_eff.width_px = ep.beam_width_px;
        def_eff.beam_gain = ep.beam_gain;
        def_eff.beam_mix = ep.beam_mix;
        def_eff.guide_px = ep.deflect_guide_px;
        def_eff.edge_px = ep.deflect_edge_px;
        def_eff.column_px = ep.deflect_column_px;
        def_eff.ripple_px = ep.deflect_ripple_px;
        def_eff.jitter_px = ep.deflect_jitter_px;

        // First pass: synthesize FG/BG/Silhouettes/Mask/SDF/Probes in parallel
        let mut base_rgb = vec![[0.0f32; 3]; n];
        let mut guide_luma_buf = vec![0.0f32; n];
        let mut sdf_px_buf = vec![0.0f32; n];
        let mut probe_rgb = if matches!(active_probe, OutputProbe::Combined | OutputProbe::BeamEmission | OutputProbe::AnalogSignal | OutputProbe::PreRescanHdr) {
            Vec::new()
        } else {
            vec![[0.0f32; 3]; n]
        };

        let inv_w = 1.0 / wi as f32;
        let inv_h = 1.0 / hi as f32;
        let need_probe_early = !probe_rgb.is_empty();

        let make_gabor_field = |br: &MaterialBranchSettings, angle: f32, time: f32| {
            if ep.texture <= 1e-4 || br.w_gabor <= 1e-4 || settings.masters.texture_directional <= 1e-4 {
                return None;
            }
            let warp = br.domain_warp_px.max(0.0);
            let anisotropy = 1.0 + br.anisotropy_mod * (TAU * time * br.anisotropy_rate_tps).sin();
            let sigma_y = (br.gabor_sigma_y_px * anisotropy.max(0.35)).max(1.0);
            GaborNoiseField::new(
                -warp,
                -warp,
                ref_w + warp,
                ref_h + warp,
                br.gabor_wavelength_px,
                br.gabor_sigma_x_px,
                sigma_y,
                angle,
                br.gabor_angle_spread_deg,
                br.gabor_impulses,
                time,
                br.gabor_rate_tps,
                scale_ref_per_out,
                settings.quality,
                br.seed.wrapping_add(53),
                SALT_GABOR,
            )
        };
        let fg_gabor_field = make_gabor_field(&settings.fg, settings.fg.gabor_angle_deg, ep.fg_t_sec);
        let bg_gabor_field = if settings.shape.enable_background {
            make_gabor_field(&settings.bg, ep.bg_gabor_angle_deg, ep.bg_t_sec)
        } else {
            None
        };

        // Parallel row evaluation
        let render_row = |y: usize,
                          row_rgb: &mut [[f32; 3]],
                          row_alpha: &mut [f32],
                          row_guide: &mut [f32],
                          row_sdf_px: &mut [f32],
                          mut row_probe: Option<&mut [[f32; 3]]>| {

                let v = (y as f32 + 0.5) * inv_h;
                let y_ref = v * ref_h;

                for x in 0..wi {
                    let idx = y * wi + x;
                    let u = (x as f32 + 0.5) * inv_w;
                    let x_ref = u * ref_w;

                    let src_px = if has_source {
                        let s = src_linear_rgba.unwrap();
                        let o = idx * 4;
                        [s[o].max(0.0), s[o + 1].max(0.0), s[o + 2].max(0.0), s[o + 3].clamp(0.0, 1.0)]
                    } else {
                        [0.0, 0.0, 0.0, 1.0]
                    };
                    let src_y = if has_source { src_luma_buf[idx] } else { 0.0 };

                    // Shape SDF & mask
                    let (mut sdf_w, mut fg_mask) = if use_source_shape {
                        let d = src_sdf_buf[idx];
                        let m = src_mask_buf[idx];
                        (d, m)
                    } else {
                        let (d, _n) = eval_analytic_sdf(u, v, aspect_h_over_w, &settings.shape, 0.0, 0.0, 1.0);
                        let m = 1.0 - smoothstep(-feather_w, feather_w, d);
                        (d, m)
                    };
                    if settings.shape.invert_mask {
                        fg_mask = 1.0 - fg_mask;
                        sdf_w = -sdf_w;
                    }
                    let sdf_px = sdf_w * ref_w;
                    row_sdf_px[x] = sdf_px;

                    // Shared Raster Weave evaluation
                    let weave_val = eval_raster_weave(
                        x_ref,
                        y_ref,
                        ep.t_sec,
                        scale_ref_per_out,
                        &settings.weave,
                        settings.fg.time_mode,
                        ep.loop_period_sec,
                    );

                    // Foreground branch (always evaluated if mask > 0 or needed by probe/silhouette)
                    let (fg_rgb, fg_phase, fg_grain, fg_qerr) = eval_material_branch(
                        &settings.fg,
                        &fg_pal,
                        None,
                        None,
                        0.0,
                        0.0,
                        u,
                        v,
                        x_ref,
                        y_ref,
                        x as u32,
                        y as u32,
                        aspect_h_over_w,
                        settings.shape.center_u,
                        settings.shape.center_v,
                        sdf_w,
                        src_y,
                        settings.shape.source_guide_phase_depth,
                        ep.fg_t_sec,
                        settings.masters.fg_phase_offset,
                        ep.texture,
                        settings.masters.texture_directional,
                        settings.fg.pit_depth,
                        settings.fg.gabor_angle_deg,
                        fg_gabor_field.as_ref(),
                        weave_val,
                        ep.weave_mix,
                        scale_ref_per_out,
                        ep.loop_period_sec,
                        settings.quality,
                        ep.fg_gain,
                    );

                    // Background branch
                    let (mut bg_rgb, _bg_phase, bg_grain, bg_qerr) = if settings.shape.enable_background {
                        eval_material_branch(
                            &settings.bg,
                            &bg_pal_a,
                            bg_pal_b.as_ref(),
                            bg_pal_c.as_ref(),
                            ep.bg_mix_b,
                            ep.bg_mix_c,
                            u,
                            v,
                            x_ref,
                            y_ref,
                            x as u32,
                            y as u32,
                            aspect_h_over_w,
                            settings.shape.center_u,
                            settings.shape.center_v,
                            sdf_w,
                            src_y,
                            0.0,
                            ep.bg_t_sec,
                            settings.masters.bg_phase_offset,
                            ep.texture,
                            settings.masters.texture_directional,
                            ep.bg_pit,
                            ep.bg_gabor_angle_deg,
                            bg_gabor_field.as_ref(),
                            weave_val,
                            ep.weave_mix,
                            scale_ref_per_out,
                            ep.loop_period_sec,
                            settings.quality,
                            settings.bg.emission_gain * ep.bg_vis,
                        )
                    } else {
                        ([0.0, 0.0, 0.0], 0.0, 0.0, 0.0)
                    };

                    // Optional BG crimson red top horizontal band (#C1282C, Table C)
                    if settings.shape.enable_background && ep.red_band_opacity > 1e-4 {
                        let dv_band = (v - settings.bg.top_band_v).abs();
                        let band_cov = 1.0
                            - smoothstep(
                                settings.bg.top_band_thickness,
                                settings.bg.top_band_thickness + settings.bg.top_band_feather.max(0.005),
                                dv_band,
                            );
                        let rb_a = (band_cov * ep.red_band_opacity * ep.bg_vis).clamp(0.0, 1.0);
                        for c in 0..3 {
                            bg_rgb[c] = bg_rgb[c] + (red_band_lin[c] - bg_rgb[c]) * rb_a;
                        }
                    }

                    // Ordered Silhouettes composited back-to-front behind FG (§9)
                    let mut comp = bg_rgb;
                    let mut sil_only = [0.0f32; 3];
                    let mut sil_alpha_acc = 0.0f32;

                    for &(dx, dy, sc, al, f_px, edge_tex, ring_only, fill_mode, col_a, col_warm, ph_off) in &sil_list {
                        if al <= 1e-4 {
                            continue;
                        }
                        let mut sd = if use_source_shape {
                            // Sample shifted/scaled source mask around center
                            let su = settings.shape.center_u + (u - settings.shape.center_u - dx) / sc.max(0.1);
                            let sv = settings.shape.center_v + (v - settings.shape.center_v - dy) / sc.max(0.1);
                            if su >= 0.0 && su <= 1.0 && sv >= 0.0 && sv <= 1.0 {
                                let sx = ((su * wi as f32).floor() as usize).min(wi - 1);
                                let sy = ((sv * hi as f32).floor() as usize).min(hi - 1);
                                src_sdf_buf[sy * wi + sx]
                            } else {
                                1.0
                            }
                        } else {
                            let (d, _) = eval_analytic_sdf(
                                u,
                                v,
                                aspect_h_over_w,
                                &settings.shape,
                                dx,
                                dy,
                                sc,
                            );
                            d
                        };
                        if edge_tex > 1e-4 && ep.texture > 1e-4 {
                            sd += bg_grain * 0.0085 * edge_tex * ep.texture.min(1.0);
                        }
                        let fw_s = (f_px / ref_w).max(0.5 * inv_w);
                        let mut s_cov = 1.0 - smoothstep(-fw_s, fw_s, sd);
                        if ring_only {
                            // Keep only crescent outside main FG shape
                            s_cov *= 1.0 - fg_mask;
                        }
                        let a_eff = (s_cov * al).clamp(0.0, 1.0);
                        if a_eff <= 1e-4 {
                            continue;
                        }
                        let s_col = match fill_mode {
                            SilhouetteFillMode::Solid => col_a,
                            SilhouetteFillMode::PaleWarmMorph => {
                                let wmix = ep.bg_mix_c.clamp(0.0, 1.0);
                                [
                                    col_a[0] + (col_warm[0] - col_a[0]) * wmix,
                                    col_a[1] + (col_warm[1] - col_a[1]) * wmix,
                                    col_a[2] + (col_warm[2] - col_a[2]) * wmix,
                                ]
                            }
                            SilhouetteFillMode::FgPaletteOffset => {
                                fg_pal.sample_linear(
                                    (fg_phase + ph_off).rem_euclid(1.0),
                                    settings.fg.interp_space,
                                    settings.fg.saturation,
                                )
                            }
                        };
                        for c in 0..3 {
                            comp[c] = comp[c] * (1.0 - a_eff) + s_col[c] * a_eff;
                            sil_only[c] = sil_only[c] * (1.0 - a_eff) + s_col[c] * a_eff;
                        }
                        sil_alpha_acc = (sil_alpha_acc + a_eff * (1.0 - sil_alpha_acc)).clamp(0.0, 1.0);
                    }

                    // Composite Foreground over (BG + Silhouettes)
                    let mut synth_rgb = [
                        comp[0] * (1.0 - fg_mask) + fg_rgb[0] * fg_mask,
                        comp[1] * (1.0 - fg_mask) + fg_rgb[1] * fg_mask,
                        comp[2] * (1.0 - fg_mask) + fg_rgb[2] * fg_mask,
                    ];

                    // Subtle Raster Weave post-mask modulation (§10.2)
                    if settings.weave.enabled && settings.weave.post_mask_amount > 1e-4 && ep.weave_mix > 1e-4 {
                        let wm = (settings.weave.post_mask_amount * ep.weave_mix * ep.texture.min(1.0)).clamp(0.0, 0.65);
                        let gain = 1.0 + wm * 0.35 * weave_val;
                        synth_rgb[0] = (synth_rgb[0] * gain).max(0.0);
                        synth_rgb[1] = (synth_rgb[1] * gain).max(0.0);
                        synth_rgb[2] = (synth_rgb[2] * gain).max(0.0);
                    }

                    // MaterialMode integration with source image / alpha (M07, M08, W13)
                    let mut final_rgb = synth_rgb;
                    let mut final_a = 1.0f32;
                    let mat_amt = settings.masters.material_amount.clamp(0.0, 1.0);

                    match settings.mode {
                        MaterialMode::Generate => {
                            if !settings.shape.enable_background {
                                final_a = (fg_mask + sil_alpha_acc * (1.0 - fg_mask)).clamp(0.0, 1.0);
                            }
                            if has_source && mat_amt < 0.999 {
                                for c in 0..3 {
                                    final_rgb[c] = src_px[c] + (synth_rgb[c] - src_px[c]) * mat_amt;
                                }
                                final_a = src_px[3] + (final_a - src_px[3]) * mat_amt;
                            }
                        }
                        MaterialMode::ReplaceFill => {
                            let src_a = if has_source { src_px[3] } else { fg_mask };
                            if settings.shape.enable_background {
                                final_rgb = synth_rgb;
                                final_a = 1.0;
                            } else {
                                // Composite silhouettes behind the object while strictly preserving transparency!
                                let mut obj_rgb = fg_rgb;
                                if has_source && mat_amt < 0.999 {
                                    for c in 0..3 {
                                        obj_rgb[c] = src_px[c] + (fg_rgb[c] - src_px[c]) * mat_amt;
                                    }
                                }
                                final_a = (src_a + sil_alpha_acc * (1.0 - src_a)).clamp(0.0, 1.0);
                                if final_a > 1e-5 {
                                    let inv_a = 1.0 / final_a;
                                    for c in 0..3 {
                                        let premul = obj_rgb[c] * src_a + sil_only[c] * (1.0 - src_a);
                                        final_rgb[c] = (premul * inv_a).max(0.0);
                                    }
                                } else {
                                    final_rgb = [0.0, 0.0, 0.0];
                                }
                            }
                        }
                        MaterialMode::Recolor => {
                            if has_source {
                                let src_a = src_px[3];
                                let mix = (settings.shape.recolor_mix * mat_amt).clamp(0.0, 1.0);
                                let sy_boost = (src_y * 1.45 + 0.08).clamp(0.0, 2.0);
                                let mut obj_rgb = [0.0f32; 3];
                                for c in 0..3 {
                                    let recolored = fg_rgb[c] * sy_boost;
                                    obj_rgb[c] = src_px[c] * (1.0 - mix) + recolored * mix;
                                }
                                if settings.shape.enable_background {
                                    // Composite recolored object over (BG + silhouettes)
                                    for c in 0..3 {
                                        final_rgb[c] = comp[c] * (1.0 - src_a) + obj_rgb[c] * src_a;
                                    }
                                    final_a = 1.0;
                                } else {
                                    // Composite silhouettes behind recolored object, preserving transparency outside!
                                    final_a = (src_a + sil_alpha_acc * (1.0 - src_a)).clamp(0.0, 1.0);
                                    if final_a > 1e-5 {
                                        let inv_a = 1.0 / final_a;
                                        for c in 0..3 {
                                            let premul = obj_rgb[c] * src_a + sil_only[c] * (1.0 - src_a);
                                            final_rgb[c] = (premul * inv_a).max(0.0);
                                        }
                                    } else {
                                        final_rgb = [0.0, 0.0, 0.0];
                                    }
                                }
                            }
                        }
                        MaterialMode::Blend => {
                            if has_source {
                                let src_a = src_px[3];
                                if settings.shape.enable_background {
                                    for c in 0..3 {
                                        final_rgb[c] = src_px[c] * (1.0 - mat_amt) + synth_rgb[c] * mat_amt;
                                    }
                                    final_a = src_a.max(mat_amt);
                                } else {
                                    let mut obj_rgb = [0.0f32; 3];
                                    for c in 0..3 {
                                        obj_rgb[c] = src_px[c] * (1.0 - mat_amt) + fg_rgb[c] * mat_amt;
                                    }
                                    final_a = (src_a + sil_alpha_acc * (1.0 - src_a)).clamp(0.0, 1.0);
                                    if final_a > 1e-5 {
                                        let inv_a = 1.0 / final_a;
                                        for c in 0..3 {
                                            let premul = obj_rgb[c] * src_a + sil_only[c] * (1.0 - src_a);
                                            final_rgb[c] = (premul * inv_a).max(0.0);
                                        }
                                    } else {
                                        final_rgb = [0.0, 0.0, 0.0];
                                    }
                                }
                            }
                        }
                    }

                    // Store guide luminance before deflection so beams bend accurately over orb/source
                    row_guide[x] = (linear_luma(final_rgb).clamp(0.0, 1.0) * 0.55 + fg_mask * 0.45).clamp(0.0, 1.0);
                    row_rgb[x] = final_rgb;
                    row_alpha[x] = final_a;

                    // Early probes
                    if let Some(probe_row) = row_probe.as_deref_mut() {
                        probe_row[x] = match active_probe {
                            OutputProbe::Foreground => fg_rgb,
                            OutputProbe::Background => bg_rgb,
                            OutputProbe::Mask => [fg_mask, fg_mask, fg_mask],
                            OutputProbe::Sdf => {
                                let d_vis = (0.5 + sdf_w * 2.5).clamp(0.0, 1.0);
                                let edge = 1.0 - smoothstep(0.0, 0.015, sdf_w.abs());
                                [
                                    if sdf_w < 0.0 { 0.25 } else { d_vis } + edge * 0.8,
                                    d_vis * 0.65 + edge * 0.8,
                                    if sdf_w < 0.0 { 1.0 - d_vis } else { 0.2 } + edge * 0.8,
                                ]
                            }
                            OutputProbe::FgPhase => [fg_phase, (fg_phase + 0.33).rem_euclid(1.0), (fg_phase + 0.67).rem_euclid(1.0)],
                            OutputProbe::Grain => {
                                let g = (0.5 + 0.5 * (fg_grain * fg_mask + bg_grain * (1.0 - fg_mask))).clamp(0.0, 1.0);
                                [g, g, g]
                            }
                            OutputProbe::QuantError => {
                                let qe = (0.5 + 3.0 * (fg_qerr * fg_mask + bg_qerr * (1.0 - fg_mask))).clamp(0.0, 1.0);
                                [qe, 1.0 - (qe - 0.5).abs() * 2.0, 1.0 - qe]
                            }
                            OutputProbe::Silhouettes => sil_only,
                            OutputProbe::RasterWeave => {
                                let wv = (0.5 + 0.5 * weave_val).clamp(0.0, 1.0);
                                [wv, wv, wv]
                            }
                            _ => final_rgb,
                        };
                    }
                }
        };

        let rows = base_rgb
            .par_chunks_exact_mut(wi)
            .zip(out_alpha.par_chunks_exact_mut(wi))
            .zip(guide_luma_buf.par_chunks_exact_mut(wi))
            .zip(sdf_px_buf.par_chunks_exact_mut(wi));
        if need_probe_early {
            rows.zip(probe_rgb.par_chunks_exact_mut(wi))
                .enumerate()
                .for_each(|(y, ((((rgb, alpha), guide), sdf), probe))| {
                    render_row(y, rgb, alpha, guide, sdf, Some(probe));
                });
        } else {
            rows.enumerate()
                .for_each(|(y, (((rgb, alpha), guide), sdf))| {
                    render_row(y, rgb, alpha, guide, sdf, None);
                });
        }

        if need_probe_early {
            let mut rgba = vec![0.0f32; n * 4];
            for i in 0..n {
                rgba[i * 4] = probe_rgb[i][0];
                rgba[i * 4 + 1] = probe_rgb[i][1];
                rgba[i * 4 + 2] = probe_rgb[i][2];
                rgba[i * 4 + 3] = 1.0;
            }
            let tel = ElectronicMaterialTelemetry {
                backend: backend_used,
                width: w,
                height: h,
                frame: ep.frame,
                total_ms: t_total_start.elapsed().as_secs_f64() * 1000.0,
                synthesis_ms: t_synth_start.elapsed().as_secs_f64() * 1000.0,
                ..Default::default()
            };
            if let Ok(mut g) = LAST_TELEMETRY.lock() {
                *g = Some(tel.clone());
            }
            return (rgba, tel);
        }

        // Emissive Raster Deflection pass (§11)
        if def_eff.enabled && def_eff.beam_mix > 1e-5 && def_eff.beam_gain > 1e-5 {
            let beam_buf: Vec<f32> = match def_eff.render_mode {
                RasterRenderMode::ForwardScanGeometry => render_raster_deflection_forward(
                    wi,
                    hi,
                    ref_w,
                    ref_h,
                    &guide_luma_buf,
                    &sdf_px_buf,
                    ep.t_sec,
                    ep.frame_idx,
                    &def_eff,
                    settings.fg.time_mode,
                    ep.loop_period_sec,
                ),
                RasterRenderMode::InversePhaseField => (0..n)
                    .into_par_iter()
                    .map(|idx| {
                        let x = idx % wi;
                        let y = idx / wi;
                        let x_ref = (x as f32 + 0.5) * inv_w * ref_w;
                        let y_ref = (y as f32 + 0.5) * inv_h * ref_h;
                        eval_raster_deflection_inverse(
                            x_ref,
                            y_ref,
                            guide_luma_buf[idx],
                            sdf_px_buf[idx],
                            ep.t_sec,
                            ep.frame_idx,
                            &def_eff,
                            settings.fg.time_mode,
                            ep.loop_period_sec,
                        )
                    })
                    .collect(),
            };

            if matches!(active_probe, OutputProbe::BeamEmission) {
                let mut rgba = vec![0.0f32; n * 4];
                for i in 0..n {
                    let b = beam_buf[i] * def_eff.beam_mix;
                    rgba[i * 4] = beam_col_lin[0] * b;
                    rgba[i * 4 + 1] = beam_col_lin[1] * b;
                    rgba[i * 4 + 2] = beam_col_lin[2] * b;
                    rgba[i * 4 + 3] = 1.0;
                }
                let tel = ElectronicMaterialTelemetry {
                    backend: backend_used,
                    width: w,
                    height: h,
                    frame: ep.frame,
                    total_ms: t_total_start.elapsed().as_secs_f64() * 1000.0,
                    synthesis_ms: t_synth_start.elapsed().as_secs_f64() * 1000.0,
                    ..Default::default()
                };
                return (rgba, tel);
            }

            let bm = def_eff.beam_mix.clamp(0.0, 1.0);
            let transparent_obj = has_source && !settings.shape.enable_background;
            base_rgb.par_iter_mut().enumerate().for_each(|(i, px)| {
                let obj_gate = if transparent_obj {
                    let near_obj = (1.0 - (sdf_px_buf[i].max(0.0) / 36.0)).clamp(0.0, 1.0);
                    out_alpha[i].max(near_obj * 0.65)
                } else {
                    1.0
                };
                let e = beam_buf[i] * bm * obj_gate;
                if e > 1e-5 {
                    px[0] += beam_col_lin[0] * e;
                    px[1] += beam_col_lin[1] * e;
                    px[2] += beam_col_lin[2] * e;
                }
            });
            if transparent_obj {
                for i in 0..n {
                    let near_obj = (1.0 - (sdf_px_buf[i].max(0.0) / 36.0)).clamp(0.0, 1.0);
                    let e = beam_buf[i] * bm * out_alpha[i].max(near_obj * 0.65);
                    if e > 1e-5 {
                        out_alpha[i] = out_alpha[i].max((e * 0.85).clamp(0.0, 1.0));
                    }
                }
            }
        } else if matches!(active_probe, OutputProbe::BeamEmission) {
            let mut rgba = vec![0.0f32; n * 4];
            for i in 0..n {
                rgba[i * 4 + 3] = 1.0;
            }
            return (rgba, ElectronicMaterialTelemetry::default());
        }

        hdr_rgb = base_rgb;
    }

    let synthesis_ms = t_synth_start.elapsed().as_secs_f64() * 1000.0;

    // -----------------------------------------------------------------------
    // Stage 2: Distributed Analog Circuit Network (§12)
    // -----------------------------------------------------------------------
    let t_analog_start = Instant::now();
    apply_analog_network(&mut hdr_rgb, wi, hi, scale_out_per_ref, &settings.analog, ep.overdrive);
    let analog_ms = t_analog_start.elapsed().as_secs_f64() * 1000.0;

    if matches!(active_probe, OutputProbe::AnalogSignal) {
        let mut rgba = vec![0.0f32; n * 4];
        for i in 0..n {
            rgba[i * 4] = hdr_rgb[i][0];
            rgba[i * 4 + 1] = hdr_rgb[i][1];
            rgba[i * 4 + 2] = hdr_rgb[i][2];
            rgba[i * 4 + 3] = out_alpha[i];
        }
        return (rgba, ElectronicMaterialTelemetry {
            backend: backend_used,
            width: w,
            height: h,
            frame: ep.frame,
            total_ms: t_total_start.elapsed().as_secs_f64() * 1000.0,
            synthesis_ms,
            analog_ms,
            ..Default::default()
        });
    }

    // -----------------------------------------------------------------------
    // Stage 3: Shared Linear HDR Optical Glare (`crate::glare::fx_glare_v3_f32`)
    // -----------------------------------------------------------------------
    let t_glare_start = Instant::now();
    let fine_str = (settings.optical.fine_strength * settings.masters.glare_amount).max(0.0);
    let wide_str = ep.wide_glare_strength.max(0.0);
    let opt_exp = (2.0f32).powf(settings.optical.exposure_ev);

    if settings.optical.enabled && (fine_str > 1e-4 || wide_str > 1e-4) {
        let transparent_obj = has_source && !settings.shape.enable_background;
        let mut rgba_in = vec![0.0f32; n * 4];
        for i in 0..n {
            let a_mul = if transparent_obj { out_alpha[i] } else { 1.0 };
            rgba_in[i * 4] = hdr_rgb[i][0] * opt_exp * a_mul;
            rgba_in[i * 4 + 1] = hdr_rgb[i][1] * opt_exp * a_mul;
            rgba_in[i * 4 + 2] = hdr_rgb[i][2] * opt_exp * a_mul;
            rgba_in[i * 4 + 3] = out_alpha[i];
        }

        let mut strs: HashMap<String, String> = HashMap::new();
        strs.insert("glare_mode".into(), "fog_glow".into());
        strs.insert("threshold_mode".into(), "max_channel".into());
        strs.insert("extract_mode".into(), "excess".into());
        strs.insert("composite_mode".into(), "add".into());
        strs.insert("preview_view".into(), "combined".into());

        // Single multiscale pass on sustained frames (when wide_str <= 0.05) cuts glare time in half;
        // dual fine + wide pass runs during HDR overload frames (f8..f45) for crisp beams + wide bloom!
        let mut glare_out = if fine_str > 1e-4 && wide_str <= 0.05 {
            strs.insert("glare_mode".into(), "multiscale".into());
            let mut nums: HashMap<String, f32> = HashMap::new();
            nums.insert("intensity".into(), (fine_str + wide_str).clamp(0.0, 5.0));
            nums.insert("threshold".into(), settings.optical.fine_threshold.max(0.0));
            nums.insert("knee".into(), 0.22);
            nums.insert("radius".into(), (settings.optical.fine_radius_px * 2.2 * scale_out_per_ref).clamp(1.0, 120.0));
            crate::glare::fx_glare_v3_f32(&rgba_in, w, h, &nums, &strs)
        } else if fine_str > 1e-4 {
            let mut nums: HashMap<String, f32> = HashMap::new();
            nums.insert("intensity".into(), fine_str.clamp(0.0, 5.0));
            nums.insert("threshold".into(), settings.optical.fine_threshold.max(0.0));
            nums.insert("knee".into(), 0.20);
            nums.insert("radius".into(), (settings.optical.fine_radius_px * scale_out_per_ref).clamp(1.0, 120.0));
            crate::glare::fx_glare_v3_f32(&rgba_in, w, h, &nums, &strs)
        } else {
            rgba_in.clone()
        };

        // Pass 3b: Wide HDR bloom during overload frames (wide_str > 0.05)
        if wide_str > 0.05 {
            strs.insert("glare_mode".into(), "multiscale".into());
            let mut nums: HashMap<String, f32> = HashMap::new();
            nums.insert("intensity".into(), wide_str.clamp(0.0, 5.0));
            nums.insert("threshold".into(), settings.optical.wide_threshold.max(0.0));
            nums.insert("knee".into(), settings.optical.wide_knee.max(0.0));
            nums.insert("radius".into(), (settings.optical.wide_radius_px * scale_out_per_ref).clamp(2.0, 240.0));
            glare_out = crate::glare::fx_glare_v3_f32(&glare_out, w, h, &nums, &strs);
        }

        for i in 0..n {
            if transparent_obj {
                let dr = (glare_out[i * 4] - rgba_in[i * 4]).max(0.0);
                let dg = (glare_out[i * 4 + 1] - rgba_in[i * 4 + 1]).max(0.0);
                let db = (glare_out[i * 4 + 2] - rgba_in[i * 4 + 2]).max(0.0);
                let glow_a = dr.max(dg).max(db).clamp(0.0, 1.0);
                let new_a = (out_alpha[i] + glow_a * (1.0 - out_alpha[i])).clamp(0.0, 1.0);
                if new_a < 1e-4 {
                    out_alpha[i] = 0.0;
                    hdr_rgb[i] = [0.0, 0.0, 0.0];
                } else {
                    out_alpha[i] = new_a;
                    let inv_a = 1.0 / new_a;
                    hdr_rgb[i] = [
                        (glare_out[i * 4] * inv_a).max(0.0),
                        (glare_out[i * 4 + 1] * inv_a).max(0.0),
                        (glare_out[i * 4 + 2] * inv_a).max(0.0),
                    ];
                }
            } else {
                hdr_rgb[i] = [glare_out[i * 4], glare_out[i * 4 + 1], glare_out[i * 4 + 2]];
            }
        }
    } else if (opt_exp - 1.0).abs() > 1e-4 {
        for px in &mut hdr_rgb {
            px[0] *= opt_exp;
            px[1] *= opt_exp;
            px[2] *= opt_exp;
        }
    }
    let glare_ms = t_glare_start.elapsed().as_secs_f64() * 1000.0;

    // Optional deterministic optical feedback (Delay(1))
    if let Some(fb_state) = feedback_state {
        fb_state.apply_and_store(&mut hdr_rgb, wi, hi, ep.frame.round() as i64, &settings.feedback);
    }

    let peak_hdr_value = hdr_rgb
        .iter()
        .fold(0.0f32, |acc, px| acc.max(px[0]).max(px[1]).max(px[2]));

    if matches!(active_probe, OutputProbe::PreRescanHdr) {
        let mut rgba = vec![0.0f32; n * 4];
        for i in 0..n {
            rgba[i * 4] = hdr_rgb[i][0];
            rgba[i * 4 + 1] = hdr_rgb[i][1];
            rgba[i * 4 + 2] = hdr_rgb[i][2];
            rgba[i * 4 + 3] = out_alpha[i];
        }
        return (rgba, ElectronicMaterialTelemetry {
            backend: backend_used,
            width: w,
            height: h,
            frame: ep.frame,
            total_ms: t_total_start.elapsed().as_secs_f64() * 1000.0,
            synthesis_ms,
            analog_ms,
            glare_ms,
            peak_hdr_value,
            gpu_fallback_reason,
            ..Default::default()
        });
    }

    // -----------------------------------------------------------------------
    // Stage 4: Virtual Display & Optical Homography Rescan (§13)
    // -----------------------------------------------------------------------
    let t_rescan_start = Instant::now();
    if settings.rescan.enabled && settings.masters.rescan_amount > 1e-4 {
        hdr_rgb = apply_virtual_display_rescan(
            &hdr_rgb,
            wi,
            hi,
            ref_w,
            ref_h,
            ep.frame_idx,
            &settings.rescan,
            settings.masters.rescan_amount,
            ep.display_mask_amount,
        );
    }
    let rescan_ms = t_rescan_start.elapsed().as_secs_f64() * 1000.0;

    // -----------------------------------------------------------------------
    // Stage 5: Terminal Vertical Scan Collapse (§14)
    // -----------------------------------------------------------------------
    let t_collapse_start = Instant::now();
    if settings.collapse.enabled
        && (ep.collapse_scale_y < 0.999
            || ep.collapse_source_vis < 0.999
            || ep.collapse_residual_gain > 1e-5)
    {
        hdr_rgb = apply_terminal_collapse(
            &hdr_rgb,
            wi,
            hi,
            ref_h,
            ep.frame_idx,
            &settings.collapse,
            ep.collapse_scale_y,
            ep.collapse_source_vis,
            ep.collapse_residual_gain,
            ep.collapse_residual_width_px,
            ep.collapse_jitter_px,
            settings.seed,
        );
    }
    let collapse_ms = t_collapse_start.elapsed().as_secs_f64() * 1000.0;

    let mut rgba = vec![0.0f32; n * 4];
    for i in 0..n {
        rgba[i * 4] = if hdr_rgb[i][0].is_finite() { hdr_rgb[i][0].max(0.0) } else { 0.0 };
        rgba[i * 4 + 1] = if hdr_rgb[i][1].is_finite() { hdr_rgb[i][1].max(0.0) } else { 0.0 };
        rgba[i * 4 + 2] = if hdr_rgb[i][2].is_finite() { hdr_rgb[i][2].max(0.0) } else { 0.0 };
        rgba[i * 4 + 3] = out_alpha[i].clamp(0.0, 1.0);
    }

    let tel = ElectronicMaterialTelemetry {
        backend: backend_used,
        adapter_name,
        zero_intermediate_readback,
        vram_bytes,
        width: w,
        height: h,
        frame: ep.frame,
        total_ms: t_total_start.elapsed().as_secs_f64() * 1000.0,
        synthesis_ms,
        analog_ms,
        glare_ms,
        rescan_ms,
        collapse_ms,
        peak_hdr_value,
        gpu_fallback_reason,
    };
    if let Ok(mut g) = LAST_TELEMETRY.lock() {
        *g = Some(tel.clone());
    }
    (rgba, tel)
}

/// Convenience RGBA8 sRGB entry point applying the single scene-level HDR -> display tone transform.
pub fn render_electronic_material_rgba8(
    src_rgba8: Option<&[u8]>,
    w: u32,
    h: u32,
    frame: f64,
    fps: f64,
    settings: &ElectronicMaterialSettings,
    is_export: bool,
    feedback_state: Option<&mut ElectronicMaterialFeedbackState>,
) -> (Vec<u8>, ElectronicMaterialTelemetry) {
    let n = (w as usize).saturating_mul(h as usize);
    let src_lin: Option<Vec<f32>> = src_rgba8.and_then(|bytes| {
        if bytes.len() < n * 4 {
            return None;
        }
        let mut lin = vec![0.0f32; n * 4];
        for i in 0..n {
            let o = i * 4;
            lin[o] = srgb_u8_to_linear(bytes[o]);
            lin[o + 1] = srgb_u8_to_linear(bytes[o + 1]);
            lin[o + 2] = srgb_u8_to_linear(bytes[o + 2]);
            lin[o + 3] = bytes[o + 3] as f32 / 255.0;
        }
        Some(lin)
    });

    let (hdr_rgba, tel) = render_electronic_material_f32(
        src_lin.as_deref(),
        w,
        h,
        frame,
        fps,
        settings,
        is_export,
        feedback_state,
    );

    let mut out = vec![0u8; n * 4];
    out.par_chunks_mut(4).enumerate().for_each(|(i, px)| {
        let o = i * 4;
        let rgba = tone_transform_to_srgb_rgba8(
            [hdr_rgba[o], hdr_rgba[o + 1], hdr_rgba[o + 2]],
            hdr_rgba[o + 3],
        );
        px.copy_from_slice(&rgba);
    });
    (out, tel)
}

/// Display-referred linear `[0, 1]` preview helper (for float-chain NLE integration when downstream expects 0..1 or HDR).
pub fn apply_tone_transform_f32_inplace(rgba: &mut [f32]) {
    rgba.par_chunks_mut(4).for_each(|px| {
        let disp = tone_transform_linear_to_display([px[0], px[1], px[2]]);
        px[0] = disp[0];
        px[1] = disp[1];
        px[2] = disp[2];
    });
}
