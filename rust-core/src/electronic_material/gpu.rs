//! Native wgpu/Vulkan WGSL compute backend for Procedural Electronic Material Synthesis (EM-18).
//!
//! Shares the studio's existing `crate::gpu::clone_shared_device()`, caches the compiled
//! compute pipelines and staging buffers across frames, mirrors the CPU hash/noise/quantizer
//! math bit-for-bit, and returns linear HDR `[f32; 3]` pixels for downstream analog/glare/rescan.

use std::sync::Mutex;

use bytemuck::{Pod, Zeroable};

use super::operators::{
    solve_quad_to_unit_homography, srgb_rgb_to_linear, CompiledPalette,
};
use super::render::EvaluatedFrameParams;
use super::settings::{
    AliasMode, CoordFieldKind, ElectronicMaterialSettings, MaterialBranchSettings, NoiseTimeMode,
    QualityTier, RepeatMode, ShapeKind, ShaperKind, SilhouetteFillMode, WeaveInterference,
};

const PAL_LUT_LEN: usize = 256;
const MAX_SILHOUETTES: usize = 8;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuBranchParams {
    // [field_kind, repeat_mode, shaper, time_mode]
    u0: [u32; 4],
    // [seed, warp_seed, gabor_impulses, quant_levels]
    u1: [u32; 4],
    // [angle_rad, frequency, phase0_eff, rate_tps]
    f0: [f32; 4],
    // [sec_freq, sec_phase0, sec_rate_tps, sec_pm_depth]
    f1: [f32; 4],
    // [third_freq, third_phase0, third_rate_tps, third_pm_depth]
    f2: [f32; 4],
    // [carrier_pm1, carrier_pm2, low_warp_px, low_warp_scale_px]
    f3: [f32; 4],
    // [fold_gain, fold_mix, emission_gain, t_sec]
    f4: [f32; 4],
    // [coarse_scale_px, mid_scale_px, fine_scale_px, gabor_wavelength_px]
    f5: [f32; 4],
    // [gabor_sigma_x_px, gabor_sigma_y_eff, gabor_angle_deg, gabor_angle_spread_deg]
    f6: [f32; 4],
    // [gabor_phase_turns, w_coarse, w_mid, w_gabor]
    f7: [f32; 4],
    // [w_fine, domain_warp_px, coarse_rate_hz, mid_rate_hz]
    f8: [f32; 4],
    // [fine_rate_hz, fine_locked_mix, pre_phase_noise, pre_q_noise]
    f9: [f32; 4],
    // [quant_mix, threshold_weave_depth, threshold_corr_mix, weave_phase_depth]
    f10: [f32; 4],
    // [spark_threshold, spark_softness, spark_intensity, spark_palette_mix]
    f11: [f32; 4],
    // [pit_threshold, pit_softness, pit_depth_eff, chroma_noise_mix]
    f12: [f32; 4],
    // [post_grain, grain_scale, mix_b, mix_c]
    f13: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuSilParams {
    // [dx, dy, scale, alpha]
    f0: [f32; 4],
    // [feather_px, edge_texture, palette_phase_offset, fill_mode_flags]
    f1: [f32; 4],
    // [col_a.r, col_a.g, col_a.b, ring_only]
    c0: [f32; 4],
    // [col_warm.r, col_warm.g, col_warm.b, pad]
    c1: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuEmUniforms {
    // [w, h, shape_kind, sil_count]
    u0: [u32; 4],
    // [weave_enabled, weave_interference, weave_alias_mode, weave_seed]
    u1: [u32; 4],
    // [def_enabled, def_const_out_w, def_guide_steps, def_seed]
    u2: [u32; 4],
    // [frame_idx, quality_tier, enable_bg, invert_mask]
    u3: [u32; 4],
    // [def_invert_guide, def_sync_line_hold, pad, pad]
    u4: [u32; 4],

    // [ref_w, ref_h, aspect_h_over_w, scale_ref_per_out]
    g0: [f32; 4],
    // [center_u, center_v, radius_width, shape_aspect]
    g1: [f32; 4],
    // [shape_rot_rad, ring_inner_ratio, feather_w, t_sec]
    g2: [f32; 4],
    // [loop_period_sec, texture_env, directional_master, weave_mix_eff]
    g3: [f32; 4],
    // [weave_post_mask, bg_mix_c, red_band_v, red_band_thick]
    g4: [f32; 4],
    // [red_band_feather, red_band_opacity_eff, red_r, red_g]
    g5: [f32; 4],
    // [red_b, pad, pad, pad]
    g6: [f32; 4],

    // Weave params
    // [grid_a_pitch, grid_a_angle_rad, grid_a_phase, grid_b_pitch]
    w0: [f32; 4],
    // [grid_b_angle_rad, grid_b_phase, cross_pitch, cross_angle_rad]
    w1: [f32; 4],
    // [cross_phase, duty, softness, domain_warp_px]
    w2: [f32; 4],

    // Deflection params
    // [pitch_px, width_px, angle_rad, phase_total]
    d0: [f32; 4],
    // [beam_gain, beam_mix, guide_px, edge_px]
    d1: [f32; 4],
    // [column_px, column_scale_px, ripple_px, ripple_pitch_px]
    d2: [f32; 4],
    // [jitter_px, edge_width_px, step_mix, pad]
    d3: [f32; 4],
    // [beam_r, beam_g, beam_b, pad]
    d4: [f32; 4],

    fg: GpuBranchParams,
    bg: GpuBranchParams,
    sils: [GpuSilParams; MAX_SILHOUETTES],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuPostUniforms {
    // [w, h, bw, bh]
    u0: [u32; 4],
    // [analog_en, glare_en, rescan_en, collapse_en]
    u1: [u32; 4],
    // [frame_idx, rescan_seed, collapse_seed, border_enabled]
    u2: [u32; 4],
    // [overdrive_mix, overdrive_gain, shoulder_k, ringing_gain]
    a0: [f32; 4],
    // [ring_wl_px, ring_decay_px, bw_radius_px, crosstalk]
    a1: [f32; 4],
    // [fine_strength, fine_threshold, fine_radius_half, wide_strength]
    g0: [f32; 4],
    // [wide_threshold, wide_knee, wide_radius_half, opt_exp]
    g1: [f32; 4],
    // Inverse homography H (rows 0, 1, 2)
    h0: [f32; 4], // [h00, h01, h02, ref_w]
    h1: [f32; 4], // [h10, h11, h12, ref_h]
    h2: [f32; 4], // [h20, h21, h22, rescan_amount]
    // [sa, ca, blur_uv_x, blur_uv_y]
    r0: [f32; 4],
    // [triad_pitch, mask_amt, scan_amt, sensor_phase_x]
    r1: [f32; 4],
    // [sensor_phase_y, exposure, noise_amt, border_r]
    r2: [f32; 4],
    // [border_g, border_b, scale_y, center_y]
    r3: [f32; 4],
    // [source_vis, residual_gain, res_half_v, horiz_jitter_px]
    c0: [f32; 4],
    // [res_r, res_g, res_b, res_chroma_noise]
    c1: [f32; 4],
    // [disp_w, disp_h, sens_w, sens_h]
    r4: [f32; 4],
    // [duty_exp, 0.0, 0.0, 0.0]
    r5: [f32; 4],
}

struct CachedEmGpu {
    generation: u64,
    adapter_name: String,
    pipeline: wgpu::ComputePipeline,
    hash_pipeline: wgpu::ComputePipeline,
    analog_pipeline: wgpu::ComputePipeline,
    glare_ext_pipeline: wgpu::ComputePipeline,
    glare_bh_pipeline: wgpu::ComputePipeline,
    glare_bv_pipeline: wgpu::ComputePipeline,
    rescan_col_pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    hash_bgl: wgpu::BindGroupLayout,
    post_bgl: wgpu::BindGroupLayout,
    uniform_buf: wgpu::Buffer,
    post_uniform_buf: wgpu::Buffer,
    lut_buf: wgpu::Buffer,
    blue_buf: wgpu::Buffer,
    out_buf: Option<wgpu::Buffer>,
    aux_buf: Option<wgpu::Buffer>,
    bloom_a_buf: Option<wgpu::Buffer>,
    bloom_b_buf: Option<wgpu::Buffer>,
    readback_buf: Option<wgpu::Buffer>,
    out_capacity_pixels: usize,
    bloom_capacity_pixels: usize,
    vram_bytes: u64,
}

static EM_GPU_CACHE: Mutex<Option<CachedEmGpu>> = Mutex::new(None);

const EM_WGSL: &str = r#"
const PI: f32 = 3.141592653589793;
const TAU: f32 = 6.283185307179586;

struct BranchParams {
    u0: vec4<u32>,
    u1: vec4<u32>,
    f0: vec4<f32>,
    f1: vec4<f32>,
    f2: vec4<f32>,
    f3: vec4<f32>,
    f4: vec4<f32>,
    f5: vec4<f32>,
    f6: vec4<f32>,
    f7: vec4<f32>,
    f8: vec4<f32>,
    f9: vec4<f32>,
    f10: vec4<f32>,
    f11: vec4<f32>,
    f12: vec4<f32>,
    f13: vec4<f32>,
};

struct SilParams {
    f0: vec4<f32>,
    f1: vec4<f32>,
    c0: vec4<f32>,
    c1: vec4<f32>,
};

struct EmUniforms {
    u0: vec4<u32>,
    u1: vec4<u32>,
    u2: vec4<u32>,
    u3: vec4<u32>,
    u4: vec4<u32>,

    g0: vec4<f32>,
    g1: vec4<f32>,
    g2: vec4<f32>,
    g3: vec4<f32>,
    g4: vec4<f32>,
    g5: vec4<f32>,
    g6: vec4<f32>,

    w0: vec4<f32>,
    w1: vec4<f32>,
    w2: vec4<f32>,

    d0: vec4<f32>,
    d1: vec4<f32>,
    d2: vec4<f32>,
    d3: vec4<f32>,
    d4: vec4<f32>,

    fg: BranchParams,
    bg: BranchParams,
    sils: array<SilParams, 8>,
};

@group(0) @binding(0) var<uniform> U: EmUniforms;
// 4 palettes * 256 entries = 1024 vec4<f32> (0: FG, 1: BG_A, 2: BG_B, 3: BG_C)
@group(0) @binding(1) var<storage, read> PAL_LUTS: array<vec4<f32>>;
// 64x64 blue noise table (4096 f32)
@group(0) @binding(2) var<storage, read> BLUE64: array<f32>;
@group(0) @binding(3) var<storage, read_write> OUT_RGB: array<vec4<f32>>;

// Bit-exact CPU-mirrored Murmur/SplitMix integer hashes (matching noise.rs)
fn hash32(x_in: u32) -> u32 {
    var x: u32 = x_in;
    x = x ^ (x >> 16u);
    x = x * 0x7feb352du;
    x = x ^ (x >> 15u);
    x = x * 0x846ca68bu;
    return x ^ (x >> 16u);
}

fn lattice_hash(ix: i32, iy: i32, seed: u32, salt: u32) -> u32 {
    let a = bitcast<u32>(ix) * 0x9e3779b9u;
    let b = bitcast<u32>(iy) * 0x85ebca6bu;
    return hash32(a ^ b ^ hash32(seed ^ salt));
}

fn lattice_hash3(ix: i32, iy: i32, iz: i32, seed: u32, salt: u32) -> u32 {
    let a = bitcast<u32>(ix) * 0x9e3779b9u;
    let b = bitcast<u32>(iy) * 0x85ebca6bu;
    let c = bitcast<u32>(iz) * 0xc2b2ae35u;
    return hash32(a ^ b ^ c ^ hash32(seed ^ salt));
}

fn random01(h: u32) -> f32 {
    return f32(h >> 8u) * (1.0 / 16777216.0);
}

fn fade5(t: f32) -> f32 {
    return t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
}

fn rem1(x: f32) -> f32 {
    return x - floor(x);
}

// Signed smooth value noise in [-1, +1] (exact mirror of noise.rs::value_noise_2d)
fn value_noise_2d(x: f32, y: f32, seed: u32, salt: u32) -> f32 {
    let ix = i32(floor(x));
    let iy = i32(floor(y));
    let ux = fade5(x - f32(ix));
    let uy = fade5(y - f32(iy));

    let v00 = random01(lattice_hash(ix, iy, seed, salt));
    let v10 = random01(lattice_hash(ix + 1, iy, seed, salt));
    let v01 = random01(lattice_hash(ix, iy + 1, seed, salt));
    let v11 = random01(lattice_hash(ix + 1, iy + 1, seed, salt));

    let a = v00 + (v10 - v00) * ux;
    let b = v01 + (v11 - v01) * ux;
    return 2.0 * (a + (b - a) * uy) - 1.0;
}

// Variance-preserving smooth temporal value noise (exact mirror of noise.rs::evolving_value_noise)
fn evolving_value_noise(
    x: f32,
    y: f32,
    t_sec: f32,
    rate_hz: f32,
    time_mode: u32,
    loop_period_sec: f32,
    seed: u32,
    salt: u32
) -> f32 {
    if (time_mode == 0u) {
        return value_noise_2d(x, y, seed, salt);
    } else if (time_mode == 1u) {
        let d = t_sec * rate_hz;
        return value_noise_2d(x + d * 0.73, y - d * 0.51, seed, salt);
    } else if (time_mode == 2u) {
        let u = t_sec * rate_hz;
        let k = i32(floor(u));
        let a = fade5(u - floor(u));
        let s0 = hash32(seed ^ (bitcast<u32>(k) * 0x9e3779b9u));
        let s1 = hash32(seed ^ (bitcast<u32>(k + 1) * 0x9e3779b9u));
        let n0 = value_noise_2d(x, y, s0, salt);
        let n1 = value_noise_2d(x, y, s1, salt);
        let norm = max(sqrt((1.0 - a) * (1.0 - a) + a * a), 1e-4);
        return ((1.0 - a) * n0 + a * n1) / norm;
    } else if (time_mode == 3u) {
        let lp = max(loop_period_sec, 0.05);
        let cycles = max(round(rate_hz * lp), 1.0);
        let ang = TAU * cycles * (t_sec / lp);
        let n0 = value_noise_2d(x, y, seed, salt);
        let n1 = value_noise_2d(x, y, seed + 0x51f15e7du, salt ^ 0xa5a55a5au);
        return cos(ang) * n0 + sin(ang) * n1;
    } else {
        let fi = i32(round(t_sec * 30.0));
        let s = hash32(seed ^ (bitcast<u32>(fi) * 0x9e3779b9u));
        return value_noise_2d(x, y, s, salt);
    }
}

fn fbm_2d(
    x: f32,
    y: f32,
    octaves: u32,
    t_sec: f32,
    rate_hz: f32,
    time_mode: u32,
    loop_period_sec: f32,
    seed: u32,
    salt: u32
) -> f32 {
    var sum: f32 = 0.0;
    var w2: f32 = 0.0;
    var amp: f32 = 1.0;
    var freq: f32 = 1.0;
    for (var o: u32 = 0u; o < octaves; o = o + 1u) {
        sum = sum + amp * evolving_value_noise(
            x * freq,
            y * freq,
            t_sec,
            rate_hz * (1.0 + 0.25 * f32(o)),
            time_mode,
            loop_period_sec,
            seed + o * 977u,
            salt
        );
        w2 = w2 + amp * amp;
        amp = amp * 0.5;
        freq = freq * 2.0;
    }
    return sum / max(sqrt(w2), 1e-6);
}

fn domain_warp_vec(
    x_ref: f32,
    y_ref: f32,
    scale_px: f32,
    amp_px: f32,
    t_sec: f32,
    rate_hz: f32,
    time_mode: u32,
    loop_period_sec: f32,
    seed: u32
) -> vec2<f32> {
    if (amp_px <= 1e-5) {
        return vec2<f32>(0.0, 0.0);
    }
    let inv_s = 1.0 / max(scale_px, 1.0);
    let nx = evolving_value_noise(x_ref * inv_s, y_ref * inv_s, t_sec, rate_hz, time_mode, loop_period_sec, seed, 0x5E6F7081u);
    let ny = evolving_value_noise(x_ref * inv_s + 13.7, y_ref * inv_s - 7.3, t_sec, rate_hz, time_mode, loop_period_sec, seed, 0x6F708192u);
    return vec2<f32>(nx * amp_px, ny * amp_px);
}

fn gabor_noise_2d(
    x_ref: f32,
    y_ref: f32,
    wavelength_px: f32,
    sigma_x_px: f32,
    sigma_y_px: f32,
    angle_deg: f32,
    angle_spread_deg: f32,
    impulses_per_cell: u32,
    phase_turns: f32,
    scale_ref_per_out: f32,
    seed: u32,
    draft_mode: bool
) -> f32 {
    let wl = max(wavelength_px, 1.0);
    let nyq_ratio = scale_ref_per_out / wl;
    let nyq_atten = exp(-0.5 * (PI * nyq_ratio * 0.85) * (PI * nyq_ratio * 0.85));
    if (nyq_atten <= 1e-4) {
        return 0.0;
    }

    let base_rad = radians(angle_deg);
    let spread_rad = radians(clamp(angle_spread_deg, 0.0, 180.0));
    let f0 = 1.0 / wl;

    if (draft_mode) {
        let s = sin(base_rad);
        let c = cos(base_rad);
        let xr = (x_ref * c + y_ref * s) / max(sigma_x_px, 1.0);
        let yr = (-x_ref * s + y_ref * c) / max(sigma_y_px, 1.0);
        let env = value_noise_2d(xr * 0.65, yr * 0.65, seed, 0x3C4D5E6Fu);
        let ph = TAU * ((x_ref * c + y_ref * s) / wl + phase_turns + 0.35 * env);
        return clamp(env * cos(ph) * 1.45 * nyq_atten, -2.5, 2.5);
    }

    let sx = max(sigma_x_px, 0.5);
    let sy = max(sigma_y_px, 0.5);
    let cutoff_r = 3.0 * max(sx, sy);
    let cell = max(1.65 * max(sx, sy), 1.0);
    let inv_cell = 1.0 / cell;
    let cx = i32(floor(x_ref * inv_cell));
    let cy = i32(floor(y_ref * inv_cell));
    let imp = clamp(impulses_per_cell, 1u, 4u);
    let inv_2sx2 = 0.5 / (sx * sx);
    let inv_2sy2 = 0.5 / (sy * sy);
    let cutoff_r2 = cutoff_r * cutoff_r;

    var acc: f32 = 0.0;
    for (var dy: i32 = -1; dy <= 1; dy = dy + 1) {
        for (var dx: i32 = -1; dx <= 1; dx = dx + 1) {
            let ix = cx + dx;
            let iy = cy + dy;
            for (var k: u32 = 0u; k < imp; k = k + 1u) {
                let h0 = lattice_hash3(ix, iy, i32(k), seed, 0x3C4D5E6Fu);
                let h1 = hash32(h0 ^ 0x27d4eb2du);
                let h2 = hash32(h1 ^ 0x165667b1u);
                let h3 = hash32(h2 ^ 0x85ebca6bu);
                let ox = random01(h0);
                let oy = random01(h1);
                let oa = random01(h2) - 0.5;
                let op = random01(h3);
                let sign_v = select(-1.0, 1.0, (h3 & 1u) == 0u);

                let px = (f32(ix) + ox) * cell;
                let py = (f32(iy) + oy) * cell;
                let rx = x_ref - px;
                let ry = y_ref - py;
                let r2 = rx * rx + ry * ry;
                if (r2 >= cutoff_r2) { continue; }
                let ang = base_rad + oa * spread_rad;
                let sa = sin(ang);
                let ca = cos(ang);
                let lx = rx * ca + ry * sa;
                let ly = -rx * sa + ry * ca;
                let taper = 1.0 - smoothstep(0.65, 1.0, sqrt(r2) / cutoff_r);
                let env = exp(-(lx * lx * inv_2sx2 + ly * ly * inv_2sy2)) * taper;
                if (env > 1e-4) {
                    acc = acc + sign_v * env * cos(TAU * (f0 * lx + op + phase_turns));
                }
            }
        }
    }
    let norm = 1.0 / sqrt(f32(imp) * 0.55);
    return clamp(acc * norm * nyq_atten, -2.5, 2.5);
}

fn sample_pal(pal_idx: u32, phase: f32) -> vec3<f32> {
    let p = rem1(phase) * 255.0;
    let i0 = u32(floor(p)) & 255u;
    let i1 = (i0 + 1u) & 255u;
    let frac = p - floor(p);
    let base = pal_idx * 256u;
    let a = PAL_LUTS[base + i0].xyz;
    let b = PAL_LUTS[base + i1].xyz;
    return mix(a, b, frac);
}

fn eval_sdf(u: f32, v: f32, off_u: f32, off_v: f32, scale_mult: f32) -> f32 {
    var dx = u - (U.g1.x + off_u);
    var dy = (v - (U.g1.y + off_v)) * U.g0.z;
    if (abs(U.g2.x) > 1e-4) {
        let s = sin(U.g2.x);
        let c = cos(U.g2.x);
        let rx = dx * c + dy * s;
        let ry = -dx * s + dy * c;
        dx = rx;
        dy = ry;
    }
    let rad = max(U.g1.z * scale_mult, 1e-4);
    let kind = U.u0.z;
    if (kind == 0u) {
        return sqrt(dx * dx + dy * dy) - rad;
    } else if (kind == 1u) {
        let bx = rad;
        let by = max(rad * U.g1.w, 1e-4);
        let cr = max(min(bx, by) * 0.22, 1e-4);
        let qx = abs(dx) - (bx - cr);
        let qy = abs(dy) - (by - cr);
        return sqrt(max(qx, 0.0) * max(qx, 0.0) + max(qy, 0.0) * max(qy, 0.0)) + min(max(qx, qy), 0.0) - cr;
    } else if (kind == 2u) {
        let a = rad;
        let b = max(rad * U.g1.w, 1e-4);
        let k0 = sqrt((dx / a) * (dx / a) + (dy / b) * (dy / b));
        let k1 = max(sqrt((dx / (a * a)) * (dx / (a * a)) + (dy / (b * b)) * (dy / (b * b))), 1e-6);
        return select(-min(a, b), k0 * (k0 - 1.0) / k1, k0 > 1e-6);
    } else {
        let len = sqrt(dx * dx + dy * dy);
        let r_inner = rad * clamp(U.g2.y, 0.05, 0.95);
        let r_mid = 0.5 * (rad + r_inner);
        let half_t = 0.5 * (rad - r_inner);
        return abs(len - r_mid) - half_t;
    }
}

fn sinc_f(x: f32) -> f32 {
    if (abs(x) < 1e-4) { return 1.0; }
    let px = PI * x;
    return sin(px) / px;
}

fn eval_grid_wave(x_ref: f32, y_ref: f32, pitch_px: f32, angle_rad: f32, phase_turns: f32, duty: f32, softness: f32, alias_mode: u32) -> vec2<f32> {
    let pitch = max(pitch_px, 1.0);
    let u = (x_ref * cos(angle_rad) + y_ref * sin(angle_rad)) / pitch + phase_turns;
    let cyc = rem1(u);
    let cyc_px = max(U.g0.w / pitch, 0.0);
    var fw: f32 = cyc_px * 1.35;
    if (alias_mode == 1u) { fw = cyc_px * 0.70; }
    else if (alias_mode == 2u) { fw = 0.0; }
    let soft = clamp(clamp(softness, 0.02, 0.49) + fw * 0.5, 0.02, 0.49);
    let d = clamp(duty, 0.10, 0.90);
    let edge = smoothstep(0.0, soft, cyc) - smoothstep(d, min(d + soft, 1.0), cyc);
    let raw = edge * 2.0 - 1.0;
    let atten = select(max(sinc_f(fw * 1.15), 0.0), 1.0, alias_mode == 2u);
    return vec2<f32>(raw * atten, u);
}

fn eval_raster_weave(x_ref: f32, y_ref: f32) -> f32 {
    if (U.u1.x == 0u) { return 0.0; }
    var wx = x_ref;
    var wy = y_ref;
    if (U.w2.w > 1e-4) {
        let dw = domain_warp_vec(x_ref, y_ref, 26.0, U.w2.w, U.g2.w, 0.35, U.fg.u0.w, U.g3.x, U.u1.w + 19u);
        wx = wx + dw.x;
        wy = wy + dw.y;
    }
    let ga = eval_grid_wave(wx, wy, U.w0.x, U.w0.y, U.w0.z, U.w2.y, U.w2.z, U.u1.z);
    let gb = eval_grid_wave(wx, wy, U.w0.w, U.w1.x, U.w1.y, U.w2.y, U.w2.z, U.u1.z);
    let gc = eval_grid_wave(wx, wy, U.w1.z, U.w1.w, U.w2.x, U.w2.y, U.w2.z, U.u1.z);
    let mode = U.u1.y;
    if (mode == 0u) {
        return clamp(0.45 * ga.x + 0.35 * gb.x + 0.20 * gc.x, -1.0, 1.0);
    } else if (mode == 1u) {
        return clamp(ga.x * gb.x * 0.72 + gc.x * 0.28, -1.0, 1.0);
    } else if (mode == 2u) {
        return clamp((ga.x - gb.x) * 0.55 + gc.x * 0.20, -1.0, 1.0);
    } else if (mode == 3u) {
        let pm = eval_grid_wave(wx, wy, U.w0.x, U.w0.y, U.w0.z + 0.22 * gb.x, U.w2.y, U.w2.z, U.u1.z);
        return clamp(pm.x * 0.75 + gc.x * 0.25, -1.0, 1.0);
    } else if (mode == 4u) {
        let parity = (i32(floor(ga.y)) + i32(floor(gc.y))) & 1;
        let sa = 0.5 + 0.5 * ga.x;
        let sc = 0.5 + 0.5 * gc.x;
        let over = select(max(sc, sa * 0.55), max(sa, sc * 0.55), parity == 0);
        return clamp(over * 2.0 - 1.0, -1.0, 1.0);
    } else {
        let beat = cos((ga.y - gb.y) * TAU);
        return clamp(0.5 * (ga.x + gb.x) * (0.55 + 0.45 * beat) + 0.20 * gc.x, -1.0, 1.0);
    }
}

fn eval_coord_field(kind: u32, u: f32, v: f32, angle_rad: f32, sdf_w: f32) -> vec2<f32> {
    let sa = sin(angle_rad);
    let ca = cos(angle_rad);
    let dx = u - U.g1.x;
    let dy = (v - U.g1.y) * U.g0.z;
    if (kind == 0u) {
        return vec2<f32>(u * ca + v * sa, -u * sa + v * ca);
    } else if (kind == 1u) {
        let r = sqrt(dx * dx + dy * dy);
        return vec2<f32>(r * 2.0, atan2(dy, dx) / TAU + 0.5);
    } else if (kind == 2u) {
        let r = sqrt(dx * dx + dy * dy);
        return vec2<f32>((atan2(dy, dx) + angle_rad) / TAU + 0.5, r * 2.0);
    } else if (kind == 3u) {
        let rx = dx * ca + dy * sa;
        let ry = -dx * sa + dy * ca;
        return vec2<f32>(abs(rx) + abs(ry), rx - ry);
    } else if (kind == 4u) {
        let r = sqrt(dx * dx + dy * dy);
        let a = (atan2(dy, dx) + angle_rad) / TAU;
        return vec2<f32>(r * 2.5 + a, r * 2.5 - a);
    } else {
        return vec2<f32>(sdf_w * 2.5, dx * ca + dy * sa);
    }
}

fn apply_repeat(mode: u32, phase: f32) -> f32 {
    if (mode == 0u) {
        return rem1(phase);
    } else if (mode == 1u) {
        let p = phase - 2.0 * floor(phase * 0.5);
        return select(2.0 - p, p, p <= 1.0);
    } else if (mode == 2u) {
        return clamp(phase, 0.0, 1.0);
    } else {
        let c = clamp(phase, 0.0, 1.0);
        return c * c * (3.0 - 2.0 * c);
    }
}

fn apply_shaper(kind: u32, z: f32, fold_gain: f32, fold_mix: f32) -> f32 {
    if (kind == 0u || fold_mix <= 1e-5) { return rem1(z); }
    let x = (rem1(z) * 2.0 - 1.0) * max(fold_gain, 0.01);
    var sh: f32 = x;
    if (kind == 1u) { sh = tanh(x); }
    else if (kind == 2u) { sh = clamp(x, -1.0, 1.0); }
    else if (kind == 3u) {
        let t = (x + 1.0) - 4.0 * floor((x + 1.0) * 0.25);
        sh = select(3.0 - t, t - 1.0, t <= 2.0);
    } else if (kind == 4u) {
        sh = (x + 1.0) - 2.0 * floor((x + 1.0) * 0.5) - 1.0;
    } else {
        sh = min(abs(x), 1.0) * 2.0 - 1.0;
    }
    let zs = clamp(sh * 0.5 + 0.5, 0.0, 1.0);
    let z0 = rem1(z);
    let delta = rem1(zs - z0 + 0.5) - 0.5;
    return rem1(z0 + clamp(fold_mix, 0.0, 1.0) * delta);
}

struct BranchOut {
    rgb: vec3<f32>,
    phase: f32,
    grain: f32,
};

fn eval_branch(
    br: BranchParams,
    is_bg: bool,
    u: f32,
    v: f32,
    x_ref: f32,
    y_ref: f32,
    px: u32,
    py: u32,
    sdf_w: f32,
    weave_val: f32
) -> BranchOut {
    let time_mode = br.u0.w;
    let tex_act = clamp(U.g3.y, 0.0, 2.0);
    let tex_01 = clamp(tex_act, 0.0, 1.0);
    let t_sec = br.f4.w;

    var wu = u;
    var wv = v;
    if (br.f3.z > 1e-4) {
        let dw = domain_warp_vec(x_ref, y_ref, max(br.f3.w, 4.0), br.f3.z, t_sec, br.f8.z, time_mode, U.g3.x, br.u1.y);
        wu = wu + dw.x / 1080.0;
        wv = wv + dw.y / 1920.0;
    }

    let cc = eval_coord_field(br.u0.x, wu, wv, br.f0.x, sdf_w);
    let p0 = cc.x * br.f0.y + br.f0.z + t_sec * br.f0.w;
    let p1 = cc.y * br.f1.x + br.f1.y + t_sec * br.f1.z + br.f3.x * sin(TAU * p0);
    let p2 = (cc.x + cc.y) * br.f2.x + br.f2.y + t_sec * br.f2.z + br.f3.y * sin(TAU * p1);
    let z_raw = p0 + br.f1.w * sin(TAU * p1) + br.f2.w * sin(TAU * p2);
    let z_clean = apply_shaper(br.u0.z, apply_repeat(br.u0.y, z_raw), br.f4.x, br.f4.y);

    var pal_a_idx: u32 = 0u;
    if (is_bg) { pal_a_idx = 1u; }

    var clean_col = sample_pal(pal_a_idx, z_clean);
    if (is_bg) {
        if (br.f13.z > 1e-4) {
            clean_col = mix(clean_col, sample_pal(2u, z_clean), br.f13.z);
        }
        if (br.f13.w > 1e-4) {
            clean_col = mix(clean_col, sample_pal(3u, z_clean), br.f13.w);
        }
    }

    if (tex_act <= 1e-4) {
        return BranchOut(clean_col * br.f4.z, z_clean, 0.0);
    }

    var nx_ref = x_ref;
    var ny_ref = y_ref;
    if (br.f8.y > 1e-4) {
        let dw = domain_warp_vec(x_ref, y_ref, max(br.f5.x, 4.0) * 0.65, br.f8.y * tex_01, t_sec, br.f8.w * 0.5, time_mode, U.g3.x, br.u1.x + 7u);
        nx_ref = nx_ref + dw.x;
        ny_ref = ny_ref + dw.y;
    }

    let octs = select(2u, 3u, U.u3.y == 2u);
    let n_coarse = fbm_2d(nx_ref / max(br.f5.x, 2.0), ny_ref / max(br.f5.x, 2.0), octs, t_sec, br.f8.z, time_mode, U.g3.x, br.u1.x + 13u, 0x1A2B3C4Du);
    let n_mid = evolving_value_noise(nx_ref / max(br.f5.y, 1.0), ny_ref / max(br.f5.y, 1.0), t_sec, br.f8.w, time_mode, U.g3.x, br.u1.x + 29u, 0x2B3C4D5Eu);

    var n_gabor: f32 = 0.0;
    if (br.f7.w > 1e-4 && U.g3.z > 1e-4) {
        n_gabor = gabor_noise_2d(
            nx_ref,
            ny_ref,
            br.f5.w,
            br.f6.x,
            br.f6.y,
            br.f6.z,
            br.f6.w,
            br.u1.z,
            br.f7.x,
            U.g0.w,
            br.u1.x + 53u,
            U.u3.y == 0u
        ) * clamp(U.g3.z, 0.0, 2.0);
    }

    let n_fine_lock = value_noise_2d(x_ref / max(br.f5.z, 0.75), y_ref / max(br.f5.z, 0.75), br.u1.x + 89u, 0x4D5E6F70u);
    let n_fine_dyn = evolving_value_noise(nx_ref / max(br.f5.z, 0.75), ny_ref / max(br.f5.z, 0.75), t_sec, br.f9.x, time_mode, U.g3.x, br.u1.x + 131u, 0x4D5E6F70u);
    let n_fine = n_fine_lock * br.f9.y + n_fine_dyn * (1.0 - br.f9.y);

    let w_sum = max(br.f7.y + br.f7.z + br.f7.w + br.f8.x, 1e-4);
    let grain = ((br.f7.y * n_coarse + br.f7.z * n_mid + br.f7.w * n_gabor + br.f8.x * n_fine) / w_sum) * br.f13.y;

    let bn_seed = br.u1.x + 173u;
    let bx = (px + (hash32(bn_seed) & 63u)) & 63u;
    let by = (py + (hash32(bn_seed ^ 0x632be59bu) & 63u)) & 63u;
    let bn = BLUE64[by * 64u + bx] - 0.5;

    let thresh_noise = ((1.0 - br.f10.z) * bn + br.f10.z * grain * 0.5) + br.f10.y * weave_val * U.g3.w;
    let z_noisy = rem1(z_clean + tex_act * (br.f9.z * grain + br.f10.w * weave_val * U.g3.w) + tex_act * br.f9.w * bn);

    let l = f32(max(br.u1.w, 2u));
    let q = rem1(floor(z_noisy * l + thresh_noise * tex_01) / l);
    let q_delta = rem1(q - z_noisy + 0.5) - 0.5;
    let q_ph = rem1(z_noisy + clamp(br.f10.x * tex_01, 0.0, 1.0) * q_delta);

    var col = sample_pal(pal_a_idx, q_ph);
    if (is_bg) {
        if (br.f13.z > 1e-4) { col = mix(col, sample_pal(2u, q_ph), br.f13.z); }
        if (br.f13.w > 1e-4) { col = mix(col, sample_pal(3u, q_ph), br.f13.w); }
    }

    // Pits
    let pit_sig = max(0.55 * (-n_gabor) + 0.35 * (-n_mid) + 0.25 * (-n_coarse), 0.0);
    let pit_mask = smoothstep(br.f12.x, min(br.f12.x + max(br.f12.y, 0.02), 1.5), pit_sig);
    let pit_atten = 1.0 - clamp(br.f12.z * tex_01, 0.0, 0.96) * pit_mask;
    col = col * pit_atten;

    // Sparkles
    let sp_sig = 0.55 * max(n_fine, 0.0) + 0.35 * max(n_mid, 0.0) + 0.25 * max(n_gabor, 0.0);
    let sp_mask = smoothstep(br.f11.x, min(br.f11.x + max(br.f11.y, 0.02), 1.5), sp_sig);
    if (sp_mask > 1e-4 && br.f11.z > 1e-4) {
        let sp_ph = rem1(q_ph + 0.28 + 0.17 * n_fine);
        var sp_col = sample_pal(pal_a_idx, sp_ph);
        if (is_bg) {
            if (br.f13.z > 1e-4) { sp_col = mix(sp_col, sample_pal(2u, sp_ph), br.f13.z); }
            if (br.f13.w > 1e-4) { sp_col = mix(sp_col, sample_pal(3u, sp_ph), br.f13.w); }
        }
        let sp_target = mix(vec3<f32>(1.0), sp_col, br.f11.w);
        col = col + sp_target * (sp_mask * br.f11.z * tex_01);
    }

    // Chroma noise + post grain
    if (br.f12.w > 1e-4 || br.f13.x > 1e-4) {
        let cn = br.f12.w * tex_01 * 0.08;
        let pg = br.f13.x * tex_01;
        let nr = n_fine;
        let ng = n_mid * 0.7 - n_fine * 0.3;
        let nb = -n_fine * 0.6 + n_gabor * 0.4;
        col = max(col + cn * vec3<f32>(nr, ng, nb) * (vec3<f32>(0.3) + col) + vec3<f32>(pg * grain), vec3<f32>(0.0));
    }

    if (tex_act < 0.999) {
        col = mix(clean_col, col, tex_01);
    }
    return BranchOut(max(col * br.f4.z, vec3<f32>(0.0)), q_ph, grain);
}

fn eval_deflection_px(x_ref: f32, y_ref: f32, guide_luma: f32, sdf_px: f32) -> f32 {
    var g = clamp(guide_luma, 0.0, 1.0);
    if (U.u4.x != 0u) { g = 1.0 - g; }
    if (U.u2.z >= 2u && U.d3.z > 1e-4) {
        let st = f32(U.u2.z);
        let q = clamp(floor(g * st) / max(st - 1.0, 1.0), 0.0, 1.0);
        g = mix(g, q, clamp(U.d3.z, 0.0, 1.0));
    }
    let d_guide = U.d1.z * (g - 0.35);
    let ew = max(U.d3.y, 1.0);
    let edge_bell = exp(-0.5 * (sdf_px / ew) * (sdf_px / ew));
    let d_edge = U.d1.w * edge_bell * select(-1.0, 1.0, sdf_px >= 0.0);

    let col_sc = max(U.d2.y, 2.0);
    let col_noise = evolving_value_noise(x_ref / col_sc, y_ref / (col_sc * 2.2), U.g2.w, 1.8, U.fg.u0.w, U.g3.x, U.u2.w + 101u, 0xD6E7F809u);
    let flank = 0.45 + 0.85 * smoothstep(0.0, 1.0, clamp(sdf_px / 95.0, 0.0, 1.0));
    let d_column = U.d2.x * col_noise * flank;

    let rp = max(U.d2.w, 2.0);
    let r_arg = x_ref / rp + U.g2.w * 1.4;
    let saw = rem1(r_arg) * 2.0 - 1.0;
    let ripple_flank = 0.25 + 1.15 * smoothstep(0.0, 1.0, clamp(sdf_px / 95.0, 0.0, 1.0));
    let d_ripple = U.d2.z * (0.65 * sin(r_arg * TAU) + 0.35 * saw) * ripple_flank;

    let line_id = i32(floor(y_ref / max(U.d0.x, 2.0)));
    let hold_div = i32(max(U.u4.y, 1u));
    let hold_id = u32(line_id / hold_div);
    let jit = random01(hash32(hold_id ^ (U.u3.x * 0x9e3779b1u) ^ (U.u2.w + 307u))) * 2.0 - 1.0;
    return d_guide + d_edge + d_column + d_ripple + U.d3.x * jit;
}

@compute @workgroup_size(16, 16, 1)
fn main_em(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = U.u0.x;
    let h = U.u0.y;
    if (gid.x >= w || gid.y >= h) { return; }

    let u = (f32(gid.x) + 0.5) / f32(w);
    let v = (f32(gid.y) + 0.5) / f32(h);
    let x_ref = u * U.g0.x;
    let y_ref = v * U.g0.y;

    var sdf_w = eval_sdf(u, v, 0.0, 0.0, 1.0);
    var fg_mask = 1.0 - smoothstep(-U.g2.z, U.g2.z, sdf_w);
    if (U.u3.w != 0u) {
        fg_mask = 1.0 - fg_mask;
        sdf_w = -sdf_w;
    }
    let sdf_px = sdf_w * U.g0.x;

    let weave_val = eval_raster_weave(x_ref, y_ref);
    let fg_out = eval_branch(U.fg, false, u, v, x_ref, y_ref, gid.x, gid.y, sdf_w, weave_val);

    var bg_rgb = vec3<f32>(0.0);
    var bg_grain: f32 = 0.0;
    if (U.u3.z != 0u) {
        let bg_out = eval_branch(U.bg, true, u, v, x_ref, y_ref, gid.x, gid.y, sdf_w, weave_val);
        bg_rgb = bg_out.rgb;
        bg_grain = bg_out.grain;

        if (U.g5.y > 1e-4) {
            let dv_b = abs(v - U.g4.z);
            let b_cov = 1.0 - smoothstep(U.g4.w, U.g4.w + max(U.g5.x, 0.005), dv_b);
            let rb_a = clamp(b_cov * U.g5.y, 0.0, 1.0);
            let red_col = vec3<f32>(U.g5.z, U.g5.w, U.g6.x);
            bg_rgb = mix(bg_rgb, red_col, rb_a);
        }
    }

    // Back-to-front ordered silhouettes
    var comp = bg_rgb;
    let sil_n = min(U.u0.w, 8u);
    let inv_w = 1.0 / f32(w);
    for (var si: u32 = 0u; si < sil_n; si = si + 1u) {
        let s = U.sils[si];
        let al = s.f0.w;
        if (al <= 1e-4) { continue; }
        var sd = eval_sdf(u, v, s.f0.x, s.f0.y, s.f0.z);
        if (s.f1.y > 1e-4 && U.g3.y > 1e-4) {
            sd = sd + bg_grain * 0.0085 * s.f1.y * min(U.g3.y, 1.0);
        }
        let fw_s = max(s.f1.x / U.g0.x, 0.5 * inv_w);
        var s_cov = 1.0 - smoothstep(-fw_s, fw_s, sd);
        if (s.c0.w > 0.5) {
            s_cov = s_cov * (1.0 - fg_mask);
        }
        let a_eff = clamp(s_cov * al, 0.0, 1.0);
        if (a_eff <= 1e-4) { continue; }
        let mode_f = u32(round(s.f1.w));
        var s_col = s.c0.xyz;
        if (mode_f == 1u) {
            s_col = sample_pal(0u, rem1(fg_out.phase + s.f1.z));
        } else if (mode_f == 2u) {
            s_col = mix(s.c0.xyz, s.c1.xyz, clamp(U.g4.y, 0.0, 1.0));
        }
        comp = comp * (1.0 - a_eff) + s_col * a_eff;
    }

    var rgb = mix(comp, fg_out.rgb, fg_mask);

    // Raster Weave post mask
    if (U.u1.x != 0u && U.g4.x > 1e-4 && U.g3.w > 1e-4) {
        let wm = clamp(U.g4.x * U.g3.w * min(U.g3.y, 1.0), 0.0, 0.65);
        rgb = max(rgb * (1.0 + wm * 0.35 * weave_val), vec3<f32>(0.0));
    }

    // Emissive Raster Deflection (Inverse Phase-Field)
    if (U.u2.x != 0u && U.d1.y > 1e-5 && U.d1.x > 1e-5) {
        let luma = clamp(0.2126 * rgb.x + 0.7152 * rgb.y + 0.0722 * rgb.z, 0.0, 1.0);
        let guide_y = clamp(luma * 0.55 + fg_mask * 0.45, 0.0, 1.0);
        let pitch = max(U.d0.x, 2.0);
        let sa = sin(U.d0.z);
        let ca = cos(U.d0.z);
        let s_coord = x_ref * ca + y_ref * sa;
        let d0 = eval_deflection_px(x_ref, y_ref, guide_y, sdf_px);
        let phase = (s_coord - d0) / pitch + U.d0.w;
        let dist_cyc = abs(phase - round(phase));
        var dist_px = dist_cyc * pitch;
        if (U.u2.y != 0u) {
            let dx = eval_deflection_px(x_ref + 1.0, y_ref, guide_y, sdf_px);
            let dy = eval_deflection_px(x_ref, y_ref + 1.0, guide_y, sdf_px);
            let gpx = (ca - (dx - d0)) / pitch;
            let gpy = (sa - (dy - d0)) / pitch;
            dist_px = dist_cyc / max(sqrt(gpx * gpx + gpy * gpy), 1e-4);
        }
        let half_w = max(U.d0.y * 0.5, 0.45);
        let core = 1.0 - smoothstep(half_w * 0.35, half_w * 1.45, dist_px);
        let halo = 0.22 * exp(-0.5 * (dist_px / (half_w * 2.2)) * (dist_px / (half_w * 2.2)));
        let e = max(core + halo, 0.0) * U.d1.x * clamp(U.d1.y, 0.0, 1.0);
        rgb = rgb + U.d4.xyz * e;
    }

    OUT_RGB[gid.y * w + gid.x] = vec4<f32>(rgb, 1.0);
}
"#;

const HASH_PARITY_WGSL: &str = r#"
@group(0) @binding(0) var<storage, read_write> OUT_HASH: array<u32>;

fn hash32(x_in: u32) -> u32 {
    var x: u32 = x_in;
    x = x ^ (x >> 16u);
    x = x * 0x7feb352du;
    x = x ^ (x >> 15u);
    x = x * 0x846ca68bu;
    return x ^ (x >> 16u);
}

fn lattice_hash(ix: i32, iy: i32, seed: u32, salt: u32) -> u32 {
    let a = bitcast<u32>(ix) * 0x9e3779b9u;
    let b = bitcast<u32>(iy) * 0x85ebca6bu;
    return hash32(a ^ b ^ hash32(seed ^ salt));
}

@compute @workgroup_size(64, 1, 1)
fn main_hash(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= 64u) { return; }
    let ix = i32(i) - 32;
    let iy = i32(i * 3u) - 48;
    OUT_HASH[i] = lattice_hash(ix, iy, 871263u, 0x1A2B3C4Du);
}
"#;

const POST_WGSL: &str = r#"
const TAU: f32 = 6.283185307179586;

struct PostUniforms {
    u0: vec4<u32>,
    u1: vec4<u32>,
    u2: vec4<u32>,
    a0: vec4<f32>,
    a1: vec4<f32>,
    g0: vec4<f32>,
    g1: vec4<f32>,
    h0: vec4<f32>,
    h1: vec4<f32>,
    h2: vec4<f32>,
    r0: vec4<f32>,
    r1: vec4<f32>,
    r2: vec4<f32>,
    r3: vec4<f32>,
    c0: vec4<f32>,
    c1: vec4<f32>,
    r4: vec4<f32>,
    r5: vec4<f32>,
};

@group(0) @binding(0) var<uniform> P: PostUniforms;
@group(0) @binding(1) var<storage, read> BLUE64: array<f32>;
@group(0) @binding(2) var<storage, read_write> BUF_A: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read_write> BUF_B: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read_write> BLOOM_A: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read_write> BLOOM_B: array<vec4<f32>>;

fn hash32(x_in: u32) -> u32 {
    var x: u32 = x_in;
    x = x ^ (x >> 16u);
    x = x * 0x7feb352du;
    x = x ^ (x >> 15u);
    x = x * 0x846ca68bu;
    return x ^ (x >> 16u);
}

fn random01(h: u32) -> f32 {
    return f32(h >> 8u) * (1.0 / 16777216.0);
}

fn rem1(x: f32) -> f32 {
    return x - floor(x);
}

fn overdrive_px(c_in: vec3<f32>) -> vec3<f32> {
    let od = clamp(P.a0.x, 0.0, 1.0);
    if (od <= 1e-5) { return max(c_in, vec3<f32>(0.0)); }
    let gain = 1.0 + (max(P.a0.y, 1.0) - 1.0) * od;
    let k = clamp(P.a0.z, 0.0, 2.0) * od;
    let x = max(c_in, vec3<f32>(0.0)) * gain;
    if (k > 1e-5) {
        return x / (vec3<f32>(1.0) + k * max(x - vec3<f32>(1.0), vec3<f32>(0.0)));
    }
    return x;
}

// Pass 2: Distributed Analog Network (BUF_A -> BUF_B)
@compute @workgroup_size(16, 16, 1)
fn main_analog(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = P.u0.x;
    let h = P.u0.y;
    if (gid.x >= w || gid.y >= h) { return; }
    let idx = gid.y * w + gid.x;
    let src = BUF_A[idx];
    if (P.u1.x == 0u) {
        BUF_B[idx] = src;
        return;
    }

    let od = clamp(P.a0.x, 0.0, 1.0);
    var c = overdrive_px(src.xyz);

    // Zero-DC damped oscillatory directional ringing
    let ring_amp = P.a0.w * od;
    if (ring_amp > 1e-4) {
        let wl = max(P.a1.x, 2.0);
        let dec = max(P.a1.y, 1.0);
        let taps = clamp(i32(ceil(dec * 3.0)), 3, 14);
        var sum_w: f32 = 0.0;
        for (var k: i32 = 1; k <= taps; k = k + 1) {
            let kf = f32(k);
            sum_w = sum_w + exp(-kf / dec) * sin(TAU * kf / wl);
        }
        let mean_w = sum_w / f32(taps);
        var acc = vec3<f32>(0.0);
        for (var k: i32 = 1; k <= taps; k = k + 1) {
            let kf = f32(k);
            let wk = exp(-kf / dec) * sin(TAU * kf / wl) - mean_w;
            let sx = u32(max(i32(gid.x) - k, 0));
            acc = acc + overdrive_px(BUF_A[gid.y * w + sx].xyz) * wk;
        }
        c = max(c + ring_amp * acc, vec3<f32>(0.0));
    }

    // Horizontal bandwidth low-pass
    let bw = P.a1.z;
    if (bw > 0.15) {
        let rad = clamp(i32(ceil(bw)), 1, 5);
        let sig = max(bw, 0.35);
        var acc = vec3<f32>(0.0);
        var ksum: f32 = 0.0;
        for (var d: i32 = -rad; d <= rad; d = d + 1) {
            let kv = exp(-0.5 * (f32(d) / sig) * (f32(d) / sig));
            let sx = u32(clamp(i32(gid.x) + d, 0, i32(w) - 1));
            acc = acc + overdrive_px(BUF_A[gid.y * w + sx].xyz) * kv;
            ksum = ksum + kv;
        }
        c = mix(c, acc / max(ksum, 1e-6), 0.75);
    }

    // Channel cross-talk
    let xt = clamp(P.a1.w * od, 0.0, 0.45);
    if (xt > 1e-4) {
        let sw = 1.0 - xt;
        let cw = xt * 0.5;
        c = max(vec3<f32>(
            sw * c.x + cw * (c.y + c.z),
            sw * c.y + cw * (c.x + c.z),
            sw * c.z + cw * (c.x + c.y)
        ), vec3<f32>(0.0));
    }

    BUF_B[idx] = vec4<f32>(c * P.g1.w, src.w);
}

// Pass 3a: Linear HDR excess threshold extraction into half-res BLOOM_A
@compute @workgroup_size(16, 16, 1)
fn main_glare_extract(@builtin(global_invocation_id) gid: vec3<u32>) {
    let bw = P.u0.z;
    let bh = P.u0.w;
    if (gid.x >= bw || gid.y >= bh) { return; }
    let w = P.u0.x;
    let h = P.u0.y;
    let x0 = min(gid.x * 2u, w - 1u);
    let y0 = min(gid.y * 2u, h - 1u);
    let x1 = min(x0 + 1u, w - 1u);
    let y1 = min(y0 + 1u, h - 1u);

    let c00 = BUF_B[y0 * w + x0].xyz;
    let c10 = BUF_B[y0 * w + x1].xyz;
    let c01 = BUF_B[y1 * w + x0].xyz;
    let c11 = BUF_B[y1 * w + x1].xyz;
    let avg = 0.25 * (c00 + c10 + c01 + c11);
    let peak = max(avg.x, max(avg.y, avg.z));

    var fine_e = vec3<f32>(0.0);
    if (P.g0.x > 1e-4 && peak > 1e-5) {
        let thr = P.g0.y;
        let knee = 0.20;
        let soft = clamp(peak - thr + knee, 0.0, 2.0 * knee);
        let contrib = max(peak - thr, (soft * soft) / max(4.0 * knee, 1e-5));
        fine_e = avg * (contrib / peak) * P.g0.x;
    }

    var wide_e = vec3<f32>(0.0);
    if (P.g0.w > 1e-4 && peak > 1e-5) {
        let thr = P.g1.x;
        let knee = max(P.g1.y, 0.05);
        let soft = clamp(peak - thr + knee, 0.0, 2.0 * knee);
        let contrib = max(peak - thr, (soft * soft) / max(4.0 * knee, 1e-5));
        wide_e = avg * (contrib / peak) * P.g0.w;
    }

    // Store combined HDR excess energy in BLOOM_A (.xyz), peak indicator in .w
    BLOOM_A[gid.y * bw + gid.x] = vec4<f32>(fine_e + wide_e * 1.35, peak);
}

// Pass 3b: Separable Horizontal Gaussian Blur (BLOOM_A -> BLOOM_B)
@compute @workgroup_size(16, 16, 1)
fn main_glare_blur_h(@builtin(global_invocation_id) gid: vec3<u32>) {
    let bw = P.u0.z;
    let bh = P.u0.w;
    if (gid.x >= bw || gid.y >= bh) { return; }
    let rad_f = select(P.g0.z, P.g1.z, P.g0.w > 0.05);
    let sig = max(rad_f * 0.45, 0.85);
    let taps = clamp(i32(ceil(sig * 2.5)), 2, 16);
    var acc = vec3<f32>(0.0);
    var wsum: f32 = 0.0;
    for (var d: i32 = -taps; d <= taps; d = d + 1) {
        let wt = exp(-0.5 * (f32(d) / sig) * (f32(d) / sig));
        let sx = u32(clamp(i32(gid.x) + d, 0, i32(bw) - 1));
        acc = acc + BLOOM_A[gid.y * bw + sx].xyz * wt;
        wsum = wsum + wt;
    }
    BLOOM_B[gid.y * bw + gid.x] = vec4<f32>(acc / max(wsum, 1e-6), 1.0);
}

// Pass 3c: Separable Vertical Gaussian Blur + Additive HDR Composite (BUF_B + BLOOM_B -> BUF_A)
@compute @workgroup_size(16, 16, 1)
fn main_glare_blur_v_comp(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = P.u0.x;
    let h = P.u0.y;
    if (gid.x >= w || gid.y >= h) { return; }
    let idx = gid.y * w + gid.x;
    let base = BUF_B[idx];
    if (P.u1.y == 0u) {
        BUF_A[idx] = base;
        return;
    }
    let bw = P.u0.z;
    let bh = P.u0.w;
    let bx_f = clamp((f32(gid.x) + 0.5) * 0.5 - 0.5, 0.0, f32(bw - 1u));
    let by_f = clamp((f32(gid.y) + 0.5) * 0.5 - 0.5, 0.0, f32(bh - 1u));
    let bx0 = u32(floor(bx_f));
    let bx1 = min(bx0 + 1u, bw - 1u);
    let fx = bx_f - f32(bx0);
    let by_c = i32(round(by_f));

    let rad_f = select(P.g0.z, P.g1.z, P.g0.w > 0.05);
    let sig = max(rad_f * 0.45, 0.85);
    let taps = clamp(i32(ceil(sig * 2.5)), 2, 16);
    var acc = vec3<f32>(0.0);
    var wsum: f32 = 0.0;
    for (var d: i32 = -taps; d <= taps; d = d + 1) {
        let wt = exp(-0.5 * (f32(d) / sig) * (f32(d) / sig));
        let sy = u32(clamp(by_c + d, 0, i32(bh) - 1));
        let row_s = mix(BLOOM_B[sy * bw + bx0].xyz, BLOOM_B[sy * bw + bx1].xyz, fx);
        acc = acc + row_s * wt;
        wsum = wsum + wt;
    }
    let glare = acc / max(wsum, 1e-6);
    BUF_A[idx] = vec4<f32>(max(base.xyz + glare, vec3<f32>(0.0)), base.w);
}

fn sample_buf_a_bilinear(u: f32, v: f32) -> vec3<f32> {
    let w = P.u0.x;
    let h = P.u0.y;
    let fx = clamp(u * f32(w) - 0.5, 0.0, f32(w - 1u));
    let fy = clamp(v * f32(h) - 0.5, 0.0, f32(h - 1u));
    let x0 = u32(floor(fx));
    let y0 = u32(floor(fy));
    let x1 = min(x0 + 1u, w - 1u);
    let y1 = min(y0 + 1u, h - 1u);
    let tx = fx - f32(x0);
    let ty = fy - f32(y0);
    let c00 = BUF_A[y0 * w + x0].xyz;
    let c10 = BUF_A[y0 * w + x1].xyz;
    let c01 = BUF_A[y1 * w + x0].xyz;
    let c11 = BUF_A[y1 * w + x1].xyz;
    return mix(mix(c00, c10, tx), mix(c01, c11, tx), ty);
}

fn eval_rescan_at(u_out: f32, v_out: f32, px: u32, py: u32) -> vec3<f32> {
    let w = P.u0.x;
    let h = P.u0.y;
    if (P.u1.z == 0u || P.h2.w <= 1e-4) {
        return sample_buf_a_bilinear(u_out, v_out);
    }
    let border_lin = vec3<f32>(P.r2.w, P.r3.x, P.r3.y);
    let du = u_out - 0.5;
    let dv = v_out - 0.5;
    let u_rot = 0.5 + du * P.r0.y - dv * P.r0.x;
    let v_rot = 0.5 + du * P.r0.x + dv * P.r0.y;

    let qz = P.h2.x * u_rot + P.h2.y * v_rot + P.h2.z;
    if (abs(qz) < 1e-6) { return border_lin; }
    let su = (P.h0.x * u_rot + P.h0.y * v_rot + P.h0.z) / qz;
    let sv = (P.h1.x * u_rot + P.h1.y * v_rot + P.h1.z) / qz;

    if (su < 0.0 || su > 1.0 || sv < 0.0 || sv > 1.0) {
        let dx = select(select(0.0, su - 1.0, su > 1.0), -su, su < 0.0);
        let dy = select(select(0.0, sv - 1.0, sv > 1.0), -sv, sv < 0.0);
        if (max(dx * f32(w), dy * f32(h)) > 1.5) {
            return border_lin;
        }
    }
    let edge_in = min(min(su, 1.0 - su) * f32(w), min(sv, 1.0 - sv) * f32(h));
    let inside_cov = smoothstep(-0.75, 0.75, edge_in);

    let su_c = clamp(su, 0.0, 1.0);
    let sv_c = clamp(sv, 0.0, 1.0);
    let bx = P.r0.z;
    let by = P.r0.w;
    var col = sample_buf_a_bilinear(su_c, sv_c);
    if (bx > 1e-4 || by > 1e-4) {
        let c1 = sample_buf_a_bilinear(clamp(su_c + bx, 0.0, 1.0), sv_c);
        let c2 = sample_buf_a_bilinear(clamp(su_c - bx, 0.0, 1.0), sv_c);
        let c3 = sample_buf_a_bilinear(su_c, clamp(sv_c + by, 0.0, 1.0));
        let c4 = sample_buf_a_bilinear(su_c, clamp(sv_c - by, 0.0, 1.0));
        col = 0.44 * col + 0.14 * (c1 + c2 + c3 + c4);
    }

    let disp_w = max(P.r4.x, 64.0);
    let disp_h = max(P.r4.y, 64.0);
    let sens_w = max(P.r4.z, 64.0);
    let sens_h = max(P.r4.w, 64.0);
    let duty_exp = max(P.r5.x, 0.35);
    let diff_w = abs(disp_w - sens_w);
    let diff_h = abs(disp_h - sens_h);

    let mask_amt = P.r1.y;
    if (mask_amt > 1e-4) {
        let triad_p = max(P.r1.x, 1.5);
        let ph = rem1((su_c * disp_w + P.r1.w) / triad_p);
        var dr = abs(ph - 1.0 / 6.0); if (dr > 0.5) { dr = 1.0 - dr; }
        var dg = abs(ph - 0.5);       if (dg > 0.5) { dg = 1.0 - dg; }
        var db = abs(ph - 5.0 / 6.0); if (db > 0.5) { db = 1.0 - db; }
        let mr = 0.65 + 0.60 * exp(-0.5 * (dr / 0.22) * (dr / 0.22));
        let mg = 0.65 + 0.60 * exp(-0.5 * (dg / 0.22) * (dg / 0.22));
        let mb = 0.65 + 0.60 * exp(-0.5 * (db / 0.22) * (db / 0.22));
        var beat_x: f32 = 1.0;
        if (diff_w > 0.5) {
            let bx_c = 0.5 + 0.5 * cos((su_c * diff_w / triad_p + P.r1.w) * TAU);
            beat_x = 1.0 - (mask_amt * 0.12) * (1.0 - bx_c);
        }
        col = col * (vec3<f32>(1.0) + mask_amt * (vec3<f32>(mr, mg, mb) - vec3<f32>(1.0))) * beat_x;
    }

    let scan_amt = P.r1.z;
    if (scan_amt > 1e-4) {
        let scan_raw = max(0.5 + 0.5 * cos(((sv_c * disp_h + P.r2.x) / 3.0) * TAU), 0.0);
        let scan = pow(scan_raw, duty_exp);
        var beat_y: f32 = 1.0;
        if (diff_h > 0.5) {
            let by_c = 0.5 + 0.5 * cos((sv_c * diff_h / 3.0 + P.r2.x) * TAU);
            beat_y = 1.0 - (scan_amt * 0.25) * (1.0 - by_c);
        }
        col = col * (1.0 - scan_amt * (1.0 - scan)) * beat_y;
    }

    let noise_amt = P.r2.z;
    if (noise_amt > 1e-5) {
        let s = P.u2.y ^ (P.u2.x * 2654435761u);
        let bnx = (px + (hash32(s) & 63u)) & 63u;
        let bny = (py + (hash32(s ^ 0x632be59bu) & 63u)) & 63u;
        let n0 = (BLUE64[bny * 64u + bnx] - 0.5) * 2.0 * noise_amt;
        col = max(col * P.r2.y + vec3<f32>(n0, n0 * 0.95, n0 * 1.05), vec3<f32>(0.0));
    } else {
        col = max(col * P.r2.y, vec3<f32>(0.0));
    }
    return mix(border_lin, col, inside_cov);
}

// Pass 4: Projective Homography Virtual Display Rescan + Terminal Scan Collapse (BUF_A -> BUF_B)
@compute @workgroup_size(16, 16, 1)
fn main_rescan_collapse(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = P.u0.x;
    let h = P.u0.y;
    if (gid.x >= w || gid.y >= h) { return; }
    let inv_w = 1.0 / f32(w);
    let inv_h = 1.0 / f32(h);
    let u = (f32(gid.x) + 0.5) * inv_w;
    let v = (f32(gid.y) + 0.5) * inv_h;

    if (P.u1.w == 0u) {
        let rgb = eval_rescan_at(u, v, gid.x, gid.y);
        BUF_B[gid.y * w + gid.x] = vec4<f32>(max(rgb, vec3<f32>(0.0)), 1.0);
        return;
    }

    let sy = clamp(P.r3.z, 0.0, 1.0);
    let cy = clamp(P.r3.w, 0.0, 1.0);
    let src_vis = clamp(P.c0.x, 0.0, 1.0);
    let res_gain = max(P.c0.y, 0.0);
    let res_half_v = max(P.c0.z, 1e-4);
    let hjit_px = max(P.c0.w, 0.0);
    let dv = v - cy;

    var line_jit: f32 = 0.0;
    if (hjit_px > 1e-4) {
        let r = random01(hash32(gid.y ^ (P.u2.x * 0x85ebca6bu) ^ (P.u2.z + 911u))) * 2.0 - 1.0;
        line_jit = r * hjit_px * inv_w;
    }

    var acc = vec3<f32>(0.0);
    let half_band = 0.5 * max(sy, 0.002);
    if (abs(dv) <= half_band + 1.5 * inv_h && src_vis > 1e-5) {
        let uj = clamp(u + line_jit, 0.0, 1.0);
        let edge_cov = 1.0 - smoothstep(half_band - inv_h, half_band + inv_h, abs(dv));
        var sample = vec3<f32>(0.0);
        if (sy >= 0.03) {
            let v_src = clamp(0.5 + dv / sy, 0.0, 1.0);
            if (sy < 0.35) {
                let st = min(0.5 * inv_h / sy, 0.25);
                let c0 = eval_rescan_at(uj, v_src, gid.x, gid.y);
                let c1 = eval_rescan_at(uj, clamp(v_src - st, 0.0, 1.0), gid.x, gid.y);
                let c2 = eval_rescan_at(uj, clamp(v_src + st, 0.0, 1.0), gid.x, gid.y);
                sample = (c0 + c1 + c2) * (1.0 / 3.0);
            } else {
                sample = eval_rescan_at(uj, v_src, gid.x, gid.y);
            }
        } else {
            // Safe thin-band limit: average 5 vertical taps (no 1/0 blowup!)
            for (var k: u32 = 0u; k < 5u; k = k + 1u) {
                sample = sample + eval_rescan_at(uj, (f32(k) + 0.5) * 0.2, gid.x, gid.y) * 0.2;
            }
        }
        let conc = min(1.0 / sqrt(max(sy, 0.22)), 1.65);
        acc = acc + sample * (src_vis * edge_cov * conc);
    }

    if (res_gain > 1e-5) {
        let res_env = exp(-0.5 * (dv / res_half_v) * (dv / res_half_v));
        if (res_env > 1e-4) {
            let seg = 0.55 + 0.45 * (0.5 + 0.5 * sin(u * 28.0 + f32(P.u2.x) * 0.37));
            let ef = smoothstep(0.01, 0.14, u) * smoothstep(0.01, 0.14, 1.0 - u);
            let cn = P.c1.w;
            let nr = 1.0 + cn * (random01(hash32((gid.x ^ P.u2.x) ^ (P.u2.z + 1u))) - 0.5);
            let ng = 1.0 + cn * (random01(hash32((gid.x ^ P.u2.x) ^ (P.u2.z + 2u))) - 0.5);
            let nb = 1.0 + cn * (random01(hash32((gid.x ^ P.u2.x) ^ (P.u2.z + 3u))) - 0.5);
            acc = acc + P.c1.xyz * vec3<f32>(nr, ng, nb) * (res_gain * res_env * seg * ef);
        }
    }

    BUF_B[gid.y * w + gid.x] = vec4<f32>(max(acc, vec3<f32>(0.0)), 1.0);
}
"#;

fn shape_kind_u32(k: ShapeKind) -> u32 {
    match k {
        ShapeKind::CircleSdf => 0,
        ShapeKind::RoundedRectSdf => 1,
        ShapeKind::EllipseSdf => 2,
        ShapeKind::RingSdf => 3,
        _ => 0,
    }
}

fn coord_kind_u32(k: CoordFieldKind) -> u32 {
    match k {
        CoordFieldKind::Linear => 0,
        CoordFieldKind::Radial => 1,
        CoordFieldKind::Angular => 2,
        CoordFieldKind::Diamond => 3,
        CoordFieldKind::Spiral => 4,
        CoordFieldKind::DistanceDriven | CoordFieldKind::SourceDriven => 5,
    }
}

fn repeat_mode_u32(m: RepeatMode) -> u32 {
    match m {
        RepeatMode::Repeat => 0,
        RepeatMode::Mirror => 1,
        RepeatMode::Clamp => 2,
        RepeatMode::Extend => 3,
    }
}

fn shaper_u32(s: ShaperKind) -> u32 {
    match s {
        ShaperKind::None => 0,
        ShaperKind::Soft => 1,
        ShaperKind::Clip => 2,
        ShaperKind::Fold => 3,
        ShaperKind::Wrap => 4,
        ShaperKind::Rectify => 5,
    }
}

fn time_mode_u32(t: NoiseTimeMode) -> u32 {
    match t {
        NoiseTimeMode::Locked => 0,
        NoiseTimeMode::Drift => 1,
        NoiseTimeMode::Evolve => 2,
        NoiseTimeMode::PeriodicQuadrature => 3,
        NoiseTimeMode::FrameStatic => 4,
    }
}

fn weave_intf_u32(w: WeaveInterference) -> u32 {
    match w {
        WeaveInterference::Add => 0,
        WeaveInterference::Multiply => 1,
        WeaveInterference::Difference => 2,
        WeaveInterference::CrossPm => 3,
        WeaveInterference::Weave => 4,
        WeaveInterference::Beat => 5,
    }
}

fn alias_mode_u32(a: AliasMode) -> u32 {
    match a {
        AliasMode::Clean => 0,
        AliasMode::Optical => 1,
        AliasMode::RawAlias => 2,
    }
}

fn pack_branch(
    br: &MaterialBranchSettings,
    t_sec: f32,
    phase_offset_master: f32,
    emission_gain_eff: f32,
    pit_depth_eff: f32,
    gabor_angle_eff: f32,
    mix_b: f32,
    mix_c: f32,
) -> GpuBranchParams {
    let aniso_mod = 1.0 + br.anisotropy_mod * (std::f32::consts::TAU * t_sec * br.anisotropy_rate_tps).sin();
    let sigma_y = (br.gabor_sigma_y_px * aniso_mod.max(0.35)).max(1.0);
    GpuBranchParams {
        u0: [
            coord_kind_u32(br.field_kind),
            repeat_mode_u32(br.repeat_mode),
            shaper_u32(br.shaper),
            time_mode_u32(br.time_mode),
        ],
        u1: [br.seed, br.warp_seed, br.gabor_impulses.clamp(1, 3), br.quant_levels.clamp(2, 256)],
        f0: [br.angle_deg.to_radians(), br.frequency, br.phase0 + phase_offset_master, br.rate_tps],
        f1: [br.sec_freq, br.sec_phase0, br.sec_rate_tps, br.sec_pm_depth],
        f2: [br.third_freq, br.third_phase0, br.third_rate_tps, br.third_pm_depth],
        f3: [br.carrier_pm1, br.carrier_pm2, br.low_warp_px, br.low_warp_scale_px],
        f4: [br.fold_gain, br.fold_mix, emission_gain_eff, t_sec],
        f5: [br.coarse_scale_px, br.mid_scale_px, br.fine_scale_px, br.gabor_wavelength_px],
        f6: [br.gabor_sigma_x_px, sigma_y, gabor_angle_eff, br.gabor_angle_spread_deg],
        f7: [t_sec * br.gabor_rate_tps, br.w_coarse, br.w_mid, br.w_gabor],
        f8: [br.w_fine, br.domain_warp_px, br.coarse_rate_hz, br.mid_rate_hz],
        f9: [br.fine_rate_hz, br.fine_locked_mix, br.pre_phase_noise, br.pre_q_noise],
        f10: [br.quant_mix, br.threshold_weave_depth, br.threshold_corr_mix, br.weave_phase_depth],
        f11: [br.spark_threshold, br.spark_softness, br.spark_intensity, br.spark_palette_mix],
        f12: [br.pit_threshold, br.pit_softness, pit_depth_eff, br.chroma_noise_mix],
        f13: [br.post_grain, br.grain_scale, mix_b, mix_c],
    }
}

fn init_cached_gpu(shared: &crate::gpu::SharedGpuDevice) -> Result<CachedEmGpu, String> {
    let device = &shared.device;
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("em_synthesis_wgsl"),
        source: wgpu::ShaderSource::Wgsl(EM_WGSL.into()),
    });
    let hash_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("em_hash_parity_wgsl"),
        source: wgpu::ShaderSource::Wgsl(HASH_PARITY_WGSL.into()),
    });
    let post_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("em_post_wgsl"),
        source: wgpu::ShaderSource::Wgsl(POST_WGSL.into()),
    });

    let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("em_bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });

    let hash_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("em_hash_bgl"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });

    let pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("em_pipe_layout"),
        bind_group_layouts: &[&bind_group_layout],
        push_constant_ranges: &[],
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("em_compute_pipeline"),
        layout: Some(&pipe_layout),
        module: &shader,
        entry_point: Some("main_em"),
        compilation_options: Default::default(),
        cache: None,
    });

    let hash_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("em_hash_pl"),
        bind_group_layouts: &[&hash_bgl],
        push_constant_ranges: &[],
    });
    let hash_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("em_hash_pipeline"),
        layout: Some(&hash_pl),
        module: &hash_shader,
        entry_point: Some("main_hash"),
        compilation_options: Default::default(),
        cache: None,
    });

    let post_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("em_post_bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 5,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });
    let post_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("em_post_pl"),
        bind_group_layouts: &[&post_bgl],
        push_constant_ranges: &[],
    });
    let mk_post_pipe = |label: &str, entry: &str| {
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(label),
            layout: Some(&post_pl),
            module: &post_shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        })
    };
    let analog_pipeline = mk_post_pipe("em_analog_pipe", "main_analog");
    let glare_ext_pipeline = mk_post_pipe("em_glare_ext_pipe", "main_glare_extract");
    let glare_bh_pipeline = mk_post_pipe("em_glare_bh_pipe", "main_glare_blur_h");
    let glare_bv_pipeline = mk_post_pipe("em_glare_bv_pipe", "main_glare_blur_v_comp");
    let rescan_col_pipeline = mk_post_pipe("em_rescan_col_pipe", "main_rescan_collapse");

    let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("em_uniforms"),
        size: std::mem::size_of::<GpuEmUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let post_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("em_post_uniforms"),
        size: std::mem::size_of::<GpuPostUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let lut_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("em_pal_luts"),
        size: (4 * PAL_LUT_LEN * 16) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    // Upload 64x64 blue noise table once
    let mut blue_data = vec![0.0f32; 64 * 64];
    for y in 0..64i32 {
        for x in 0..64i32 {
            blue_data[(y * 64 + x) as usize] = crate::krita::dither_factor_blue_noise_64(x, y);
        }
    }
    let blue_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("em_blue64"),
        size: (64 * 64 * 4) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    shared.queue.write_buffer(&blue_buf, 0, bytemuck::cast_slice(&blue_data));

    Ok(CachedEmGpu {
        generation: shared.generation,
        adapter_name: format!("{} ({})", shared.adapter_name, shared.backend_name),
        pipeline,
        hash_pipeline,
        analog_pipeline,
        glare_ext_pipeline,
        glare_bh_pipeline,
        glare_bv_pipeline,
        rescan_col_pipeline,
        bind_group_layout,
        hash_bgl,
        post_bgl,
        uniform_buf,
        post_uniform_buf,
        lut_buf,
        blue_buf,
        out_buf: None,
        aux_buf: None,
        bloom_a_buf: None,
        bloom_b_buf: None,
        readback_buf: None,
        out_capacity_pixels: 0,
        bloom_capacity_pixels: 0,
        vram_bytes: 0,
    })
}

pub struct GpuRenderOutput {
    pub rgb: Vec<[f32; 3]>,
    pub full_pipeline_completed: bool,
    pub vram_bytes: u64,
    pub adapter_name: String,
}

/// Dispatch primary synthesis (and full zero-intermediate-readback post pipeline when `run_full_pipeline` is true)
/// on the native RTX 3050 Vulkan GPU.
#[allow(clippy::too_many_arguments)]
pub fn try_render_gpu_pipeline(
    w: usize,
    h: usize,
    settings: &ElectronicMaterialSettings,
    ep: &EvaluatedFrameParams,
    fg_pal: &CompiledPalette,
    bg_pal_a: &CompiledPalette,
    bg_pal_b: Option<&CompiledPalette>,
    bg_pal_c: Option<&CompiledPalette>,
    run_full_pipeline: bool,
) -> Result<GpuRenderOutput, String> {
    let shared = crate::gpu::clone_shared_device()
        .ok_or_else(|| "shared wgpu device unavailable".to_string())?;

    let mut guard = EM_GPU_CACHE
        .lock()
        .map_err(|_| "em gpu mutex poisoned".to_string())?;
    let need_init = match guard.as_ref() {
        Some(c) => c.generation != shared.generation,
        None => true,
    };
    if need_init {
        *guard = Some(init_cached_gpu(&shared)?);
    }
    let cache = guard.as_mut().unwrap();

    let n = w.saturating_mul(h);
    if n == 0 {
        return Ok(GpuRenderOutput {
            rgb: Vec::new(),
            full_pipeline_completed: run_full_pipeline,
            vram_bytes: cache.vram_bytes,
            adapter_name: cache.adapter_name.clone(),
        });
    }
    let bw = ((w + 1) / 2).max(1);
    let bh = ((h + 1) / 2).max(1);
    let bn = bw * bh;
    let out_bytes = (n * 16) as u64;
    let bloom_bytes = (bn * 16) as u64;

    if cache.out_capacity_pixels < n || cache.out_buf.is_none() || cache.aux_buf.is_none() {
        cache.out_buf = Some(shared.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("em_buf_a"),
            size: out_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        }));
        cache.aux_buf = Some(shared.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("em_buf_b"),
            size: out_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        }));
        cache.readback_buf = Some(shared.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("em_readback"),
            size: out_bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
        cache.out_capacity_pixels = n;
    }
    if cache.bloom_capacity_pixels < bn || cache.bloom_a_buf.is_none() || cache.bloom_b_buf.is_none() {
        cache.bloom_a_buf = Some(shared.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("em_bloom_a"),
            size: bloom_bytes,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        }));
        cache.bloom_b_buf = Some(shared.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("em_bloom_b"),
            size: bloom_bytes,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        }));
        cache.bloom_capacity_pixels = bn;
    }
    cache.vram_bytes = (cache.out_capacity_pixels * 16 * 3 + cache.bloom_capacity_pixels * 16 * 2) as u64
        + (4 * PAL_LUT_LEN * 16 + 64 * 64 * 4) as u64;

    // Build 4x256 linear palette LUTs
    let mut luts = vec![[0.0f32; 4]; 4 * PAL_LUT_LEN];
    let fill_lut = |slot: usize, pal: &CompiledPalette, br: &MaterialBranchSettings, dst: &mut [[f32; 4]]| {
        for i in 0..PAL_LUT_LEN {
            let ph = i as f32 / (PAL_LUT_LEN - 1) as f32;
            let c = pal.sample_linear(ph, br.interp_space, br.saturation);
            dst[slot * PAL_LUT_LEN + i] = [c[0], c[1], c[2], 1.0];
        }
    };
    fill_lut(0, fg_pal, &settings.fg, &mut luts);
    fill_lut(1, bg_pal_a, &settings.bg, &mut luts);
    fill_lut(2, bg_pal_b.unwrap_or(bg_pal_a), &settings.bg, &mut luts);
    fill_lut(3, bg_pal_c.unwrap_or(bg_pal_a), &settings.bg, &mut luts);
    shared.queue.write_buffer(&cache.lut_buf, 0, bytemuck::cast_slice(&luts));

    // Pack silhouettes
    let mut sils = [GpuSilParams::zeroed(); MAX_SILHOUETTES];
    let mut sil_count = 0u32;
    if settings.silhouette.enabled && ep.rim_vis > 1e-4 {
        let dist_mult = settings.masters.silhouette_distance.max(0.0);
        for (ci, copy) in settings.silhouette.copies.iter().take(MAX_SILHOUETTES).enumerate() {
            if !copy.enabled {
                continue;
            }
            let ang = std::f32::consts::TAU * (copy.orbit_phase0 + ep.t_sec * copy.orbit_rate_tps);
            let dx = (copy.base_dx + copy.orbit_rx * ang.cos()) * dist_mult;
            let dy = (copy.base_dy + copy.orbit_ry * ang.sin()) * dist_mult;
            let alpha_base = if ci == 1 && settings.envelopes.use_envelopes && !settings.envelopes.pale_alpha.is_empty() {
                ep.pale_alpha
            } else {
                copy.alpha
            };
            let mode_f = match copy.fill_mode {
                SilhouetteFillMode::Solid => 0.0,
                SilhouetteFillMode::FgPaletteOffset => 1.0,
                SilhouetteFillMode::PaleWarmMorph => 2.0,
            };
            let ca = srgb_rgb_to_linear(copy.color_srgb);
            let cw = srgb_rgb_to_linear(copy.color_warm_srgb);
            sils[sil_count as usize] = GpuSilParams {
                f0: [dx, dy, copy.scale, (alpha_base * ep.rim_vis).clamp(0.0, 1.0)],
                f1: [copy.feather_px.max(0.5), copy.edge_texture, copy.palette_phase_offset, mode_f],
                c0: [ca[0], ca[1], ca[2], if copy.ring_only { 1.0 } else { 0.0 }],
                c1: [cw[0], cw[1], cw[2], 0.0],
            };
            sil_count += 1;
        }
    }

    let ref_w = settings.ref_width.max(64) as f32;
    let ref_h = settings.ref_height.max(64) as f32;
    let aspect_h_over_w = h as f32 / (w as f32).max(1.0);
    let scale_ref_per_out = ref_w / (w as f32).max(1.0);
    let feather_w = (settings.shape.feather_ref_px / ref_w).max(0.5 / (w as f32).max(1.0));
    let red_lin = srgb_rgb_to_linear(settings.bg.top_band_color);
    let beam_lin = srgb_rgb_to_linear(settings.deflection.beam_color_srgb);

    let qual_u = match settings.quality {
        QualityTier::Draft => 0,
        QualityTier::Normal => 1,
        QualityTier::High => 2,
    };

    let uniforms = GpuEmUniforms {
        u0: [w as u32, h as u32, shape_kind_u32(settings.shape.kind), sil_count],
        u1: [
            if settings.weave.enabled { 1 } else { 0 },
            weave_intf_u32(settings.weave.interference),
            alias_mode_u32(settings.weave.alias_mode),
            settings.weave.seed,
        ],
        u2: [
            if settings.deflection.enabled { 1 } else { 0 },
            if settings.deflection.constant_output_width { 1 } else { 0 },
            settings.deflection.guide_steps,
            settings.deflection.seed,
        ],
        u3: [
            ep.frame_idx,
            qual_u,
            if settings.shape.enable_background { 1 } else { 0 },
            if settings.shape.invert_mask { 1 } else { 0 },
        ],
        u4: [
            if settings.deflection.invert_guide { 1 } else { 0 },
            settings.deflection.sync_line_hold.max(1),
            0,
            0,
        ],
        g0: [ref_w, ref_h, aspect_h_over_w, scale_ref_per_out],
        g1: [settings.shape.center_u, settings.shape.center_v, settings.shape.radius_width, settings.shape.aspect],
        g2: [settings.shape.rotation_deg.to_radians(), settings.shape.ring_inner_ratio, feather_w, ep.t_sec],
        g3: [ep.loop_period_sec, ep.texture, settings.masters.texture_directional, ep.weave_mix],
        g4: [settings.weave.post_mask_amount, ep.bg_mix_c, settings.bg.top_band_v, settings.bg.top_band_thickness],
        g5: [settings.bg.top_band_feather, ep.red_band_opacity * ep.bg_vis, red_lin[0], red_lin[1]],
        g6: [red_lin[2], 0.0, 0.0, 0.0],
        w0: [
            settings.weave.grid_a_pitch_px,
            settings.weave.grid_a_angle_deg.to_radians(),
            ep.t_sec * settings.weave.grid_a_rate_tps,
            settings.weave.grid_b_pitch_px,
        ],
        w1: [
            settings.weave.grid_b_angle_deg.to_radians(),
            ep.t_sec * settings.weave.grid_b_rate_tps,
            settings.weave.cross_pitch_px,
            settings.weave.cross_angle_deg.to_radians(),
        ],
        w2: [
            ep.t_sec * settings.weave.cross_rate_tps,
            settings.weave.duty,
            settings.weave.softness,
            settings.weave.domain_warp_px,
        ],
        d0: [
            ep.beam_pitch_px,
            ep.beam_width_px,
            settings.deflection.angle_deg.to_radians(),
            settings.deflection.phase_turns + settings.deflection.sync_roll_turns + ep.t_sec * settings.deflection.rate_tps,
        ],
        d1: [ep.beam_gain, ep.beam_mix, ep.deflect_guide_px, ep.deflect_edge_px],
        d2: [ep.deflect_column_px, settings.deflection.column_scale_px, ep.deflect_ripple_px, settings.deflection.ripple_pitch_px],
        d3: [ep.deflect_jitter_px, settings.deflection.edge_width_px, settings.deflection.step_mix, 0.0],
        d4: [beam_lin[0], beam_lin[1], beam_lin[2], 0.0],
        fg: pack_branch(
            &settings.fg,
            ep.fg_t_sec,
            settings.masters.fg_phase_offset,
            ep.fg_gain,
            settings.fg.pit_depth,
            settings.fg.gabor_angle_deg,
            0.0,
            0.0,
        ),
        bg: pack_branch(
            &settings.bg,
            ep.bg_t_sec,
            settings.masters.bg_phase_offset,
            settings.bg.emission_gain * ep.bg_vis,
            ep.bg_pit,
            ep.bg_gabor_angle_deg,
            ep.bg_mix_b,
            ep.bg_mix_c,
        ),
        sils,
    };

    shared.queue.write_buffer(&cache.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

    let out_buf = cache.out_buf.as_ref().unwrap();
    let aux_buf = cache.aux_buf.as_ref().unwrap();
    let bloom_a = cache.bloom_a_buf.as_ref().unwrap();
    let bloom_b = cache.bloom_b_buf.as_ref().unwrap();
    let readback_buf = cache.readback_buf.as_ref().unwrap();

    let bg = shared.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("em_bg"),
        layout: &cache.bind_group_layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: cache.uniform_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: cache.lut_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: cache.blue_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 3, resource: out_buf.as_entire_binding() },
        ],
    });

    let mut encoder = shared.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("em_encoder"),
    });
    let wg_x = (w as u32 + 15) / 16;
    let wg_y = (h as u32 + 15) / 16;
    {
        let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("em_pass_synth"),
            timestamp_writes: None,
        });
        cpass.set_pipeline(&cache.pipeline);
        cpass.set_bind_group(0, &bg, &[]);
        cpass.dispatch_workgroups(wg_x, wg_y, 1);
    }

    if run_full_pipeline {
        let scale_out_per_ref = (w as f32) / ref_w.max(1.0);
        let fine_str = (settings.optical.fine_strength * settings.masters.glare_amount).max(0.0);
        let wide_str = ep.wide_glare_strength.max(0.0);
        let glare_en = settings.optical.enabled && (fine_str > 1e-4 || wide_str > 1e-4);
        let opt_exp = (2.0f32).powf(settings.optical.exposure_ev);

        let amount = settings.masters.rescan_amount.clamp(0.0, 1.0);
        let rescan_en = settings.rescan.enabled && amount > 1e-4;
        let id_corners = [[0.0f32, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let mut corners = [[0.0f32; 2]; 4];
        for i in 0..4 {
            if settings.rescan.border_enabled {
                corners[i][0] = id_corners[i][0] + (settings.rescan.corners_uv[i][0] - id_corners[i][0]) * amount;
                corners[i][1] = id_corners[i][1] + (settings.rescan.corners_uv[i][1] - id_corners[i][1]) * amount;
            } else {
                corners[i] = id_corners[i];
            }
        }
        let hom = solve_quad_to_unit_homography(&corners);
        let border_lin = srgb_rgb_to_linear(settings.rescan.border_color_srgb);
        let (sa, ca) = (settings.rescan.sensor_angle_deg * amount).to_radians().sin_cos();
        let exposure = (2.0f32).powf(settings.rescan.camera_exposure_ev * amount)
            * (1.0 + (settings.rescan.camera_gain - 1.0) * amount);
        let collapse_en = settings.collapse.enabled
            && (ep.collapse_scale_y < 0.999
                || ep.collapse_source_vis < 0.999
                || ep.collapse_residual_gain > 1e-5);
        let res_col = srgb_rgb_to_linear(settings.collapse.residual_color_srgb);

        let post_u = GpuPostUniforms {
            u0: [w as u32, h as u32, bw as u32, bh as u32],
            u1: [
                if settings.analog.enabled { 1 } else { 0 },
                if glare_en { 1 } else { 0 },
                if rescan_en { 1 } else { 0 },
                if collapse_en { 1 } else { 0 },
            ],
            u2: [
                ep.frame_idx,
                settings.rescan.seed,
                settings.seed,
                if settings.rescan.border_enabled { 1 } else { 0 },
            ],
            a0: [
                ep.overdrive,
                settings.analog.overdrive_gain,
                settings.analog.shoulder_k,
                settings.analog.ringing_gain,
            ],
            a1: [
                (settings.analog.ringing_wavelength_px * scale_out_per_ref).max(2.0),
                (settings.analog.ringing_decay_px * scale_out_per_ref).max(1.0),
                settings.analog.bandwidth_radius_px * scale_out_per_ref,
                settings.analog.crosstalk,
            ],
            g0: [
                fine_str,
                settings.optical.fine_threshold.max(0.0),
                (settings.optical.fine_radius_px * scale_out_per_ref * 0.5).clamp(1.0, 24.0),
                wide_str,
            ],
            g1: [
                settings.optical.wide_threshold.max(0.0),
                settings.optical.wide_knee.max(0.05),
                (settings.optical.wide_radius_px * scale_out_per_ref * 0.5).clamp(2.0, 32.0),
                opt_exp,
            ],
            h0: [hom[0] as f32, hom[1] as f32, hom[2] as f32, ref_w],
            h1: [hom[3] as f32, hom[4] as f32, hom[5] as f32, ref_h],
            h2: [hom[6] as f32, hom[7] as f32, hom[8] as f32, amount],
            r0: [
                sa,
                ca,
                (settings.rescan.optical_blur_px * amount) / (settings.rescan.sensor_width.max(64) as f32),
                (settings.rescan.optical_blur_px * amount) / (settings.rescan.sensor_height.max(64) as f32),
            ],
            r1: [
                settings.rescan.triad_pitch_px.max(1.5),
                (ep.display_mask_amount * amount).clamp(0.0, 1.0),
                (settings.rescan.scan_strength * amount).clamp(0.0, 1.0),
                settings.rescan.sensor_phase_x,
            ],
            r2: [
                settings.rescan.sensor_phase_y,
                exposure,
                settings.rescan.sensor_noise * amount,
                border_lin[0],
            ],
            r3: [
                border_lin[1],
                border_lin[2],
                ep.collapse_scale_y.clamp(0.0, 1.0),
                settings.collapse.center_y.clamp(0.0, 1.0),
            ],
            c0: [
                ep.collapse_source_vis.clamp(0.0, 1.0),
                ep.collapse_residual_gain.max(0.0),
                (ep.collapse_residual_width_px.max(0.8) * 0.5) / ref_h.max(1.0),
                ep.collapse_jitter_px.max(0.0),
            ],
            c1: [res_col[0], res_col[1], res_col[2], settings.collapse.residual_chroma_noise],
            r4: [
                settings.rescan.display_width.max(64) as f32,
                settings.rescan.display_height.max(64) as f32,
                settings.rescan.sensor_width.max(64) as f32,
                settings.rescan.sensor_height.max(64) as f32,
            ],
            r5: [
                (0.75 / settings.rescan.beam_duty.clamp(0.15, 0.98)).clamp(0.35, 4.0),
                0.0,
                0.0,
                0.0,
            ],
        };
        shared.queue.write_buffer(&cache.post_uniform_buf, 0, bytemuck::bytes_of(&post_u));

        let post_bg = shared.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("em_post_bg"),
            layout: &cache.post_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: cache.post_uniform_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: cache.blue_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: out_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: aux_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: bloom_a.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: bloom_b.as_entire_binding() },
            ],
        });

        let bwg_x = (bw as u32 + 15) / 16;
        let bwg_y = (bh as u32 + 15) / 16;
        {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("em_pass_analog"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(&cache.analog_pipeline);
            cpass.set_bind_group(0, &post_bg, &[]);
            cpass.dispatch_workgroups(wg_x, wg_y, 1);
        }
        if glare_en {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("em_pass_glare"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(&cache.glare_ext_pipeline);
            cpass.set_bind_group(0, &post_bg, &[]);
            cpass.dispatch_workgroups(bwg_x, bwg_y, 1);

            cpass.set_pipeline(&cache.glare_bh_pipeline);
            cpass.set_bind_group(0, &post_bg, &[]);
            cpass.dispatch_workgroups(bwg_x, bwg_y, 1);
        }
        {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("em_pass_glare_comp"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(&cache.glare_bv_pipeline);
            cpass.set_bind_group(0, &post_bg, &[]);
            cpass.dispatch_workgroups(wg_x, wg_y, 1);
        }
        {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("em_pass_rescan_collapse"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(&cache.rescan_col_pipeline);
            cpass.set_bind_group(0, &post_bg, &[]);
            cpass.dispatch_workgroups(wg_x, wg_y, 1);
        }
        encoder.copy_buffer_to_buffer(aux_buf, 0, readback_buf, 0, out_bytes);
    } else {
        encoder.copy_buffer_to_buffer(out_buf, 0, readback_buf, 0, out_bytes);
    }
    shared.queue.submit(Some(encoder.finish()));

    let slice = readback_buf.slice(0..out_bytes);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    shared.device.poll(wgpu::Maintain::Wait);
    rx.recv()
        .map_err(|_| "gpu map recv failed".to_string())?
        .map_err(|e| format!("gpu map error: {e:?}"))?;

    let mapped = slice.get_mapped_range();
    let vec4s: &[[f32; 4]] = bytemuck::cast_slice(&mapped);
    let mut rgb = Vec::with_capacity(n);
    for px in vec4s {
        rgb.push([px[0], px[1], px[2]]);
    }
    drop(mapped);
    readback_buf.unmap();
    Ok(GpuRenderOutput {
        rgb,
        full_pipeline_completed: run_full_pipeline,
        vram_bytes: cache.vram_bytes,
        adapter_name: cache.adapter_name.clone(),
    })
}

/// Verify bit-exact GPU WGSL vs CPU `lattice_hash` parity (EM-18 golden hash test).
pub fn verify_gpu_hash_parity() -> Result<bool, String> {
    let shared = crate::gpu::clone_shared_device()
        .ok_or_else(|| "shared wgpu device unavailable".to_string())?;
    let mut guard = EM_GPU_CACHE
        .lock()
        .map_err(|_| "em gpu mutex poisoned".to_string())?;
    let need_init = match guard.as_ref() {
        Some(c) => c.generation != shared.generation,
        None => true,
    };
    if need_init {
        *guard = Some(init_cached_gpu(&shared)?);
    }
    let cache = guard.as_ref().unwrap();

    let byte_len = (64 * 4) as u64;
    let gpu_buf = shared.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("em_hash_out"),
        size: byte_len,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let rb_buf = shared.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("em_hash_rb"),
        size: byte_len,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bg = shared.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("em_hash_bg"),
        layout: &cache.hash_bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: gpu_buf.as_entire_binding(),
        }],
    });
    let mut encoder = shared.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("em_hash_enc"),
    });
    {
        let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("em_hash_pass"),
            timestamp_writes: None,
        });
        cpass.set_pipeline(&cache.hash_pipeline);
        cpass.set_bind_group(0, &bg, &[]);
        cpass.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&gpu_buf, 0, &rb_buf, 0, byte_len);
    shared.queue.submit(Some(encoder.finish()));

    let slice = rb_buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    shared.device.poll(wgpu::Maintain::Wait);
    rx.recv()
        .map_err(|_| "hash map recv failed".to_string())?
        .map_err(|e| format!("hash map err: {e:?}"))?;

    let mapped = slice.get_mapped_range();
    let gpu_hashes: &[u32] = bytemuck::cast_slice(&mapped);
    let mut all_match = true;
    for i in 0..64u32 {
        let ix = i as i32 - 32;
        let iy = (i * 3) as i32 - 48;
        let cpu_h = super::noise::lattice_hash(ix, iy, 871263, super::noise::SALT_COARSE);
        if gpu_hashes[i as usize] != cpu_h {
            all_match = false;
            break;
        }
    }
    drop(mapped);
    rb_buf.unmap();
    Ok(all_match)
}
