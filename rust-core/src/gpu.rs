// SPDX-License-Identifier: GPL-3.0-or-later
//
// WGSL Bayer bit-interleave math and 64x64 blue-noise lookup derived from Krita's
// `libs/pigment/KisDitherMaths.h` (MIT + GPL-2.0-or-later; see `src/krita.rs` for full
// Pixman and Krita copyright notices):
//   SPDX-FileCopyrightText: 2021 L. E. Segovia <amy@amyspark.me>
//
//! Cross-platform GPU compute acceleration via `wgpu` (Vulkan on Linux/Windows, DX12 on Windows 10+).
//! - Enumerates all real GPU adapters (e.g. NVIDIA RTX 3050, AMD Radeon) with live switching & Software CPU fallback.
//! - Chains consecutive GPU-capable effects inside ONE command submission in VRAM (1 upload -> N compute passes -> 1 readback).
//! - Falls back transparently to CPU (`rayon`) for unsupported effects, masked layers, or when Software mode is chosen.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};

use bytemuck::{Pod, Zeroable};
use serde::{Deserialize, Serialize};

use crate::config::{Algorithm, AlphaMode, ColorSpace, KritaColorMode, RenderConfig, TemporalMode};
use crate::krita::{krita_noise_2d, KRITA_BLUE_NOISE_64};
use crate::nle::{BlendMode, EffectKind, EffectLayer};
use crate::palette::CompiledPalette;
use crate::render_core::{
    floral_spectral_stops, parse_seed_u64, CompiledGradient, GradientInterp, GradientStop, RenderContext,
};

/// Maximum pixels processed on GPU (8K = 33.5M px, dynamically checked against `device.limits()`).
const MAX_GPU_PIXELS: usize = 33_554_432;
/// Minimum pixel count to use GPU (below 128x128 CPU is already <0.3ms and avoids PCIe overhead).
const MIN_GPU_PIXELS: usize = 16_384;
/// Dynamic uniform slot size (must be multiple of wgpu min_uniform_buffer_offset_alignment = 256).
const UNIFORM_SLOT_BYTES: usize = 256;
const MAX_BATCH_PASSES: usize = 128;

/// Offsets inside per-slot `extra_buf: array<u32>`:
/// [0..4096)        : Krita 64x64 Blue Noise table (u16 stored as u32)
/// [4096..12288)    : 32x32x32 RGB555 palette LUT (32768 u8 packed 4 per u32 = 8192 u32)
/// [12288..12544)   : Up to 256 palette RGB8 colors packed as 0xFFBBGGRR
/// [12544..13312)   : Up to 256 palette working-space coords (3 f32 bitcast to u32 per color)
/// [13312..16384)   : DuotoneMap slot 0 — 1024-entry linear RGB LUT (3 f32 bitcast to u32 each)
/// [16384..19456)   : DuotoneMap slot 1 — 1024-entry linear RGB LUT (3 f32 bitcast to u32 each)
/// [19456..21504)   : ScreenShake multi-sample / rolling-shutter RowInvMat table (up to 256 mats * 8 f32)
const EXTRA_BUF_U32S: usize = 21_504;
const EXTRA_OFF_LUT: u64 = 4096 * 4;
const EXTRA_OFF_PAL_RGBA: u64 = 12288 * 4;
const EXTRA_OFF_PAL_WORK: u64 = 12544 * 4;
const EXTRA_OFF_DUOTONE_0: u64 = 13312 * 4;
const EXTRA_OFF_DUOTONE_1: u64 = 16384 * 4;
const EXTRA_OFF_SHAKE_MATS: u64 = 19456 * 4;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GpuAdapterInfo {
    pub index: usize,
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub vendor: u32,
    pub is_hardware: bool,
    #[serde(default)]
    pub driver: String,
    #[serde(default)]
    pub driver_info: String,
    #[serde(default)]
    pub compute_capable: bool,
    #[serde(default)]
    pub init_error: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GpuStatusInfo {
    pub configured_backend: String, // "auto" | "gpu" | "software"
    pub configured_adapter: String, // "auto" or adapter name
    pub active_backend: String,     // "gpu" | "software"
    pub active_adapter: String,     // e.g. "NVIDIA GeForce RTX 3050 Laptop GPU" or "CPU (Rayon)"
    pub active_api: String,         // "Vulkan" | "Dx12" | "Metal" | "Gl" | "CPU"
    pub adapters: Vec<GpuAdapterInfo>,
    #[serde(default)]
    pub diagnostics: String,
}

/// Shared verified `wgpu` device handle reused by both main FX (`crate::gpu`) and
/// Advanced Glitch (`crate::glitch::gpu`) so the entire app shares ONE GPU context cleanly.
#[derive(Clone)]
pub struct SharedGpuDevice {
    pub device: Arc<wgpu::Device>,
    pub queue: Arc<wgpu::Queue>,
    pub adapter_name: String,
    pub backend_name: String,
    pub limits: wgpu::Limits,
    pub generation: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuParams {
    /// [w, h, op_flags, blend_mode]
    u0: [u32; 4],
    /// [seed_lo, seed_hi, aux_u0, aux_u1]
    u1: [u32; 4],
    /// [opacity, p0, p1, p2]
    f0: [f32; 4],
    /// [p3, p4, p5, p6]
    f1: [f32; 4],
    /// [p7, p8, p9, p10]
    f2: [f32; 4],
    /// [p11, p12, p13, p14]
    f3: [f32; 4],
    /// [p15, p16, p17, p18]
    f4: [f32; 4],
    /// [p19, p20, p21, p22]
    f5: [f32; 4],
    /// [p23, p24, p25, p26]
    f6: [f32; 4],
    /// [p27, p28, p29, p30]
    f7: [f32; 4],
    /// Padding to exact 256 bytes (uniform dynamic offset alignment)
    _pad: [u32; 24],
}

impl Default for GpuParams {
    fn default() -> Self {
        Self::zeroed()
    }
}

#[derive(Clone)]
pub enum GpuOp {
    ColorGrade {
        opacity: f32,
        blend: u32,
        exposure: f32,
        brightness: f32,
        contrast: f32,
        gamma: f32,
        saturation: f32,
        hue_shift: f32,
        temperature: f32,
        tint: f32,
        vibrance: f32,
        black_point: f32,
        white_point: f32,
        shadows: f32,
        highlights: f32,
        posterize: u32,
    },
    Vignette {
        opacity: f32,
        blend: u32,
        strength: f32,
        feather: f32,
        roundness: f32,
        center_x: f32,
        center_y: f32,
        radius: f32,
    },
    Chromatic {
        opacity: f32,
        blend: u32,
        amount: f32,
        green_offset: f32,
        angle_deg: f32,
        center_x: f32,
        center_y: f32,
        mode: u32,   // 0=linear, 1=radial, 2=tangential
        border: u32, // 0=clamp, 1=black, 2=transparent, 3=mirror, 4=wrap
    },
    Crt {
        opacity: f32,
        blend: u32,
        scanlines: f32,
        pitch: f32,
        curvature: f32,
        bloom: f32,
        mask_type: u32, // 0=none, 1=aperture, 2=slot, 3=shadow
        mask_strength: f32,
        mask_pitch: f32,
        beam_width: f32,
        conv_x: f32,
        conv_y: f32,
        corner_radius: f32,
        vignette: f32,
        phase_turns: f32,
    },
    Bloom {
        opacity: f32,
        blend: u32,
        threshold: f32,
        knee: f32,
        intensity: f32,
        radius: f32,
        wide_weight: f32,
        exposure_ev: f32,
        threshold_mode: u32, // 0=max_channel, 1=luma, 2=unthresholded, 3=channel_independent
        tonemap: u32,        // 0=shoulder, 1=peak_preserving, 2=legacy_clip
        alpha_policy: u32,   // 0=preserve, 1=expanded_glow, 2=opaque_canvas
        glow_only: bool,
        glare_mode: u32,     // 0=legacy/multiscale, 1=fog_glow, 2=streaks, 3=starburst, 4=halation, 5=phosphor, 6=sun_beams, 7=ghosts, 8=simple_star
        extract_mode: u32,   // 0=excess, 1=gated_full, 2=unthresholded
        composite_mode: u32, // 0=add, 1=lighten, 2=scatter, 3=screen
        tint: [f32; 3],
        source_gain: f32,
        highlight_limit: f32,
        fog_tail: f32,
        streak_count: u32,
        streak_angle_rad: f32,
        streak_length: f32,
        streak_decay: f32,
        halation_spread: f32,
        center_x: f32,
        center_y: f32,
        ghost_count: u32,
        chroma_spread: f32,
    },
    Sharpen {
        opacity: f32,
        blend: u32,
        amount: f32,
        radius: f32,
        threshold: f32,
        halo_limit: f32,
        luma_only: bool,
    },
    Blur {
        opacity: f32,
        blend: u32,
        radius_x: f32,
        radius_y: f32,
        is_box: bool,
    },
    Sobel {
        opacity: f32,
        blend: u32,
        strength: f32,
        threshold: f32,
        pre_blur: f32,
        operator: u32, // 0=sobel, 1=scharr, 2=prewitt, 3=laplacian
        display: u32,  // 0=ink_overlay, 1=white_on_black, 2=black_on_white, 3=direction_rgb
        invert: bool,
    },
    FilmGrain {
        opacity: f32,
        blend: u32,
        amount: f32,
        size_px: f32,
        chroma_mix: f32,
        shadow_protect: f32,
        seed: u64,
    },
    Pixelate {
        opacity: f32,
        blend: u32,
        cell_w: u32,
        cell_h: u32,
        grid_outline: f32,
        shape: u32, // 0=square, 1=hex, 2=diamond
    },
    DitherOrdered {
        opacity: f32,
        blend: u32,
        algo_code: u32,
        pixel_scale: u32,
        spread: f32,
        threshold_bias: f32,
        pattern_scale: u32,
        offset_x: i32,
        offset_y: i32,
        invert: bool,
        frame_idx: u32,
        temporal_mode: u32,
        seed: u64,
        halftone_cell: f32,
        halftone_angle: f32,
        halftone_shape: u32,
        halftone_aspect: f32,
        halftone_dot_gain: f32,
        krita_color_mode: u32,    // 0=PerChannelOffset, 1=NearestTwo
        color_space: u32,         // 0=OkLab, 1=CieLab, 2=LinearRgb, 3=Srgb, 4=Redmean
        exact_quant: bool,
        channel_decorrelate: bool,
        noise_jitter: f32,
        pal_len: u32,
        lut_packed: Vec<u32>,     // 8192 u32 (32768 u8 RGB555 LUT)
        palette_rgba: Vec<u32>,   // up to 256 u32 packed colors
        palette_work: Vec<u32>,   // up to 256 * 3 f32 bitcast as u32
    },
    Blackwall {
        opacity: f32,
        blend: u32,
        params: crate::blackwall::BlackwallParams,
    },
    Transform {
        opacity: f32,
        blend: u32,
        sx_m: f32,
        sy_m: f32,
        rotation_deg: f32,
        pan_x: f32,
        pan_y: f32,
        flip_h: bool,
        flip_v: bool,
        crop_l: f32,
        crop_r: f32,
        crop_t: f32,
        crop_b: f32,
        filter: u32, // 0=nearest, 1=bilinear, 2=bicubic
        border: u32, // 0=clamp, 1=black, 2=transparent, 3=mirror, 4=wrap
        is_identity: bool,
    },
    DuotoneMap {
        opacity: f32,
        blend: u32,
        contrast: f32,
        invert: bool,
        dither_mix: f32,
        guide_source: u32, // 0=luma709, 1=luma_linear, 2=red, 3=green, 4=blue, 5=edge_mag
        lut_linear_bits: Vec<u32>, // 1024 * 3 f32 bitcast as u32
    },
    VhsWarp {
        opacity: f32,
        blend: u32,
        wave_amp: f32,
        wave_freq: f32,
        tracking: f32,
        chroma_bleed: f32,
        chroma_blur: f32,
        magnetic_decay: f32,
        luma_soften: f32,
        print_through: f32,
        ghost_shift: f32,
        head_switch: f32,
        dropouts: f32,
        band_speed: f32,
        top_flagging: f32,
        scanline_jitter: f32,
        mold_bursts: f32,
        head_clog: f32,
        stray_magnet: f32,
        magnet_hz: f32,
        flecks: f32,
        color_loss: f32,
        rgb_split: f32,
        rolling_lines: f32,
        ripple_smear: f32,
        damaged_tape: f32,
        bad_tracking: f32,
        warped_distortion: f32,
        gaussian_lines: f32,
        frame_jitter: f32,
        severe_rgb_bars: f32,
        seed: u64,
        time_sec: f32,
        is_identity: bool,
    },
    ChromaDelay {
        opacity: f32,
        blend: u32,
        shift: f32,
        shift_y: f32,
        cr_dx: f32,
        luma_dx: f32,
        blur_h: f32,
        blur_v: f32,
        luma_blur: f32,
        gain: f32,
        hue_rad: f32,
        sub_x: u32,
        sub_y: u32,
        bt601: bool,
        is_identity: bool,
    },
    GlitchSlice {
        opacity: f32,
        blend: u32,
        intensity: f32,
        slices: u32,
        rgb_split: f32,
        direction: u32, // 0=horizontal, 1=vertical, 2=blocks
        slice_op: u32,  // 0=shift, 1=repeat, 2=swap
        seed: u64,
    },
    ScreenShake {
        opacity: f32,
        blend: u32,
        mode: u8, // 0=handheld, 1=cinematic_float, 2=harmonic, 3=impact, 4=earthquake
        edge_mode: u8, // 0=mirror, 1=clamp, 2=wrap, 3=black, 4=auto_zoom
        intensity: f32,
        sway_hz: f64,
        micro_jitter: f64,
        fps: f64,
        time_seconds: f64,
        phase_turns: f64,
        loop_period_sec: f64,
        amp_x_base: f32,
        amp_y_base: f32,
        bias_x_base: f32,
        bias_y_base: f32,
        rot_deg: f32,
        zoom_punch: f32,
        pivot_x_norm: f32,
        pivot_y_norm: f32,
        skew_x_deg: f32,
        skew_y_deg: f32,
        skew_bias_x_deg: f32,
        skew_bias_y_deg: f32,
        skew_vel_link: f32,
        persp_tilt: f32,
        rolling_shutter: f32,
        motion_blur: f32,
        blur_samples: u32,
        chroma_split_base: f32,
        seed: u32,
        is_identity: bool,
    },
    BitPlaneXor {
        opacity: f32,
        blend: u32,
        bit: u32,
        scale: f32,
        op_code: u32,  // 0=extract, 1=xor, 2=and, 3=or, 4=not, 5=rol, 6=add_mod, 7=sub_mod
        channel: u32,  // 0=all, 1=r, 2=g, 3=b, 4=luma
        pattern: u32,  // 0=coord_xor, 1=checker, 2=constant, 3=noise
        bit_mask: u32,
        rot_bits: u32,
        seed: u64,
        f_off: u32,
    },
    JpegDct {
        opacity: f32,
        blend: u32,
        y_scale: f32,
        c_scale: f32,
        sub_x: u32,
        sub_y: u32,
        hf_cutoff: f32,
        ringing: f32,
        ox: u32,
        oy: u32,
        drop_prob: f32,
        seed: u64,
    },
}

#[inline]
fn blend_to_u32(m: BlendMode) -> u32 {
    match m {
        BlendMode::Normal => 0,
        BlendMode::Add => 1,
        BlendMode::Screen => 2,
        BlendMode::Multiply => 3,
        BlendMode::Overlay => 4,
        BlendMode::Lighten => 5,
        BlendMode::Darken => 6,
        BlendMode::Difference => 7,
        BlendMode::Subtract => 8,
        BlendMode::SoftLight => 9,
        BlendMode::HardLight => 10,
        BlendMode::ColorDodge => 11,
        BlendMode::ColorBurn => 12,
    }
}

#[inline]
fn p_f32(nums: &HashMap<String, f32>, k: &str, def: f32) -> f32 {
    nums.get(k).copied().filter(|v| v.is_finite()).unwrap_or(def)
}

#[inline]
fn p_str<'a>(strs: &'a HashMap<String, String>, k: &str, def: &'a str) -> &'a str {
    strs.get(k).map(|s| s.as_str()).unwrap_or(def)
}

fn algo_to_gpu_code(algo: Algorithm) -> Option<u32> {
    use Algorithm::*;
    Some(match algo {
        None => 0,
        Bayer2 => 1,
        Bayer4 => 2,
        Bayer8 => 3,
        Bayer16 => 4,
        KritaBlueNoise64 => 5,
        BlueNoiseTemporal => 6,
        ClusteredDot4 => 7,
        ClusteredDot8 => 8,
        DiagonalOrdered4 => 9,
        HorizontalLines4 => 10,
        VerticalLines4 => 11,
        Crosshatch8 => 12,
        InterleavedGradientNoise => 13,
        WhiteNoise => 14,
        HalftoneDot => 15,
        _ => return Option::None,
    })
}

/// Convert an `EffectLayer` into a `GpuOp` if it can run faithfully on GPU compute.
/// Returns `None` for masked layers, CPU-only effects (e.g. serial error diffusion, temporal FX),
/// or edge-case parameter combinations so the caller falls back cleanly to CPU.
pub fn try_build_gpu_op(
    layer: &EffectLayer,
    eval_nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    op: f32,
    ctx: &RenderContext,
    eval_base: &RenderConfig,
) -> Option<GpuOp> {
    if layer.mask.is_active() || layer.has_active_field_bindings() {
        return None;
    }
    let blend = blend_to_u32(layer.blend_mode);
    match layer.kind {
        EffectKind::ColorGrade => Some(GpuOp::ColorGrade {
            opacity: op,
            blend,
            exposure: p_f32(eval_nums, "exposure", 0.0).clamp(-4.0, 4.0),
            brightness: p_f32(eval_nums, "brightness", 0.0).clamp(-1.0, 1.0),
            contrast: p_f32(eval_nums, "contrast", 0.0).clamp(-1.0, 2.0),
            gamma: p_f32(eval_nums, "gamma", 1.0).clamp(0.2, 4.0),
            saturation: p_f32(eval_nums, "saturation", 0.0).clamp(-1.0, 2.5),
            hue_shift: p_f32(eval_nums, "hue_shift", 0.0).clamp(-180.0, 180.0),
            temperature: p_f32(eval_nums, "temperature", 0.0).clamp(-1.0, 1.0),
            tint: p_f32(eval_nums, "tint", 0.0).clamp(-1.0, 1.0),
            vibrance: p_f32(eval_nums, "vibrance", 0.0).clamp(-1.0, 2.0),
            black_point: p_f32(eval_nums, "black_point", 0.0).clamp(0.0, 0.95),
            white_point: p_f32(eval_nums, "white_point", 1.0).clamp(0.02, 1.0),
            shadows: p_f32(eval_nums, "shadows", 0.0).clamp(-1.0, 1.0),
            highlights: p_f32(eval_nums, "highlights", 0.0).clamp(-1.0, 1.0),
            posterize: p_f32(eval_nums, "posterize", 0.0).round().clamp(0.0, 64.0) as u32,
        }),
        EffectKind::Vignette => Some(GpuOp::Vignette {
            opacity: op,
            blend,
            strength: p_f32(eval_nums, "strength", 0.45).clamp(-2.0, 2.0),
            feather: p_f32(eval_nums, "feather", 0.55).clamp(0.05, 1.5),
            roundness: p_f32(eval_nums, "roundness", 2.0).clamp(1.0, 6.0),
            center_x: p_f32(eval_nums, "center_x", 0.5).clamp(0.0, 1.0),
            center_y: p_f32(eval_nums, "center_y", 0.5).clamp(0.0, 1.0),
            radius: p_f32(eval_nums, "radius", 0.80).clamp(0.10, 1.8),
        }),
        EffectKind::ChromaticAberration => Some(GpuOp::Chromatic {
            opacity: op,
            blend,
            amount: p_f32(eval_nums, "amount", 4.0).clamp(-48.0, 48.0),
            green_offset: p_f32(eval_nums, "green_offset", 0.0).clamp(-24.0, 24.0),
            angle_deg: p_f32(eval_nums, "angle_deg", 0.0),
            center_x: p_f32(eval_nums, "center_x", 0.5).clamp(0.0, 1.0),
            center_y: p_f32(eval_nums, "center_y", 0.5).clamp(0.0, 1.0),
            mode: match p_str(strs, "mode", "linear") {
                "radial" => 1,
                "tangential" => 2,
                _ => 0,
            },
            border: match p_str(strs, "border", "clamp") {
                "black" => 1,
                "transparent" => 2,
                "mirror" => 3,
                "wrap" => 4,
                _ => 0,
            },
        }),
        EffectKind::CrtScanlines => {
            let bloom_val = p_f32(eval_nums, "bloom", 0.35).clamp(0.0, 2.5);
            Some(GpuOp::Crt {
                opacity: op,
                blend,
                scanlines: p_f32(eval_nums, "scanlines", 0.45).clamp(0.0, 1.0),
                pitch: p_f32(eval_nums, "pitch", 3.0).clamp(1.5, 12.0),
                curvature: p_f32(eval_nums, "curvature", 0.12).clamp(0.0, 0.70),
                bloom: bloom_val,
                mask_type: match p_str(strs, "mask_type", "aperture_grille") {
                    "none" => 0,
                    "slot_mask" => 2,
                    "shadow_dot" => 3,
                    _ => 1,
                },
                mask_strength: p_f32(eval_nums, "mask_strength", 0.22).clamp(0.0, 1.0),
                mask_pitch: p_f32(eval_nums, "mask_pitch", 3.0).clamp(2.0, 12.0),
                beam_width: p_f32(eval_nums, "beam_width", 0.72).clamp(0.25, 1.5),
                conv_x: p_f32(eval_nums, "convergence_x", 0.6).clamp(-8.0, 8.0),
                conv_y: p_f32(eval_nums, "convergence_y", 0.0).clamp(-8.0, 8.0),
                corner_radius: p_f32(eval_nums, "corner_radius", 0.04).clamp(0.0, 0.25),
                vignette: p_f32(eval_nums, "vignette", 0.25).clamp(0.0, 1.0),
                phase_turns: p_f32(eval_nums, "phase_turns", 0.0).rem_euclid(1.0),
            })
        }
        EffectKind::Bloom if {
            let gm = p_str(strs, "glare_mode", "legacy");
            let pv = p_str(strs, "preview_view", "combined");
            let persistence = p_f32(eval_nums, "persistence", 0.0);
            !crate::glare::bloom_uses_glare_v3(eval_nums, strs)
                || (matches!(
                    gm,
                    "legacy"
                        | "multiscale"
                        | "phosphor"
                        | "fog_glow"
                        | "streaks"
                        | "starburst"
                        | "simple_star"
                        | "halation"
                        | "sun_beams"
                        | "ghosts"
                ) && matches!(pv, "combined" | "final" | "glare_only")
                    && !(gm == "phosphor" && persistence > 1e-4))
        } => {
            let gm_str = p_str(strs, "glare_mode", "legacy");
            let gm = match gm_str {
                "fog_glow" => 1,
                "streaks" => 2,
                "starburst" => 3,
                "halation" => 4,
                "phosphor" => 5,
                "sun_beams" => 6,
                "ghosts" => 7,
                "simple_star" => 8,
                _ => 0,
            };
            let pv = p_str(strs, "preview_view", "combined");
            let nw = p_f32(eval_nums, "near_weight", 0.55).max(0.0);
            let mw = p_f32(eval_nums, "medium_weight", 0.30).max(0.0);
            let ww = p_f32(eval_nums, "wide_weight", 0.20).max(0.0);
            let aw = p_f32(eval_nums, "air_weight", 0.10).max(0.0);
            let wsum = (nw + mw + ww + aw).max(1e-5);
            let eff_wide = ((ww + aw * 1.5) / wsum).clamp(0.0, 1.5);
            let zero_weights =
                matches!(gm_str, "multiscale" | "phosphor") && (nw + mw + ww + aw) <= 1e-6;
            let radius = p_f32(eval_nums, "radius", 5.0).clamp(0.5, 96.0);
            let streak_count = eval_nums
                .get("ray_count")
                .or_else(|| eval_nums.get("streak_count"))
                .copied()
                .filter(|v| v.is_finite())
                .unwrap_or(if gm == 3 {
                    6.0
                } else if gm == 8 {
                    2.0
                } else {
                    1.0
                })
                .round()
                .clamp(1.0, 12.0) as u32;
            let streak_angle_deg = eval_nums
                .get("ray_angle_deg")
                .or_else(|| eval_nums.get("streak_angle_deg"))
                .copied()
                .filter(|v| v.is_finite())
                .unwrap_or(0.0);
            let streak_length = eval_nums
                .get("ray_length")
                .or_else(|| eval_nums.get("streak_length"))
                .copied()
                .filter(|v| v.is_finite())
                .unwrap_or(64.0)
                .clamp(2.0, 240.0);
            let streak_decay = eval_nums
                .get("ray_decay")
                .or_else(|| eval_nums.get("streak_decay"))
                .copied()
                .filter(|v| v.is_finite())
                .unwrap_or(0.65)
                .clamp(0.1, 0.995);
            let halation_spread = eval_nums
                .get("halation_spread")
                .copied()
                .filter(|v| v.is_finite())
                .unwrap_or(radius)
                .clamp(1.0, 96.0);
            Some(GpuOp::Bloom {
                opacity: op,
                blend,
                threshold: p_f32(eval_nums, "threshold", 0.55).clamp(0.0, 32.0),
                knee: p_f32(eval_nums, "knee", 0.20).clamp(0.0, 4.0),
                intensity: if zero_weights {
                    0.0
                } else {
                    p_f32(eval_nums, "intensity", 0.85).clamp(0.0, 8.0)
                },
                radius,
                wide_weight: eff_wide,
                exposure_ev: p_f32(eval_nums, "exposure_ev", 0.0).clamp(-4.0, 4.0),
                threshold_mode: match p_str(strs, "threshold_mode", "max_channel") {
                    "luma" => 1,
                    "unthresholded" => 2,
                    "channel_independent" => 3,
                    _ => 0,
                },
                tonemap: match p_str(strs, "tonemap", "shoulder") {
                    "peak_preserving" => 1,
                    "legacy_clip" => 2,
                    _ => 0,
                },
                alpha_policy: match p_str(strs, "alpha_policy", "preserve") {
                    "expanded_glow" => 1,
                    "opaque_canvas" => 2,
                    _ => 0,
                },
                glow_only: p_f32(eval_nums, "glow_only", 0.0) >= 0.5 || pv == "glare_only",
                glare_mode: gm,
                extract_mode: match p_str(strs, "extract_mode", "excess") {
                    "gated_full" => 1,
                    "unthresholded" => 2,
                    _ => 0,
                },
                composite_mode: match p_str(strs, "composite_mode", "add") {
                    "lighten" => 1,
                    "scatter" => 2,
                    "screen" => 3,
                    _ => 0,
                },
                tint: [
                    p_f32(eval_nums, "tint_r", 1.0).clamp(0.0, 4.0),
                    p_f32(eval_nums, "tint_g", 1.0).clamp(0.0, 4.0),
                    p_f32(eval_nums, "tint_b", 1.0).clamp(0.0, 4.0),
                ],
                source_gain: 2.0f32.powf(p_f32(eval_nums, "source_gain_ev", 0.0).clamp(-8.0, 8.0)),
                highlight_limit: p_f32(eval_nums, "highlight_limit", 0.0).clamp(0.0, 128.0),
                fog_tail: p_f32(eval_nums, "fog_tail", 0.65).clamp(0.0, 2.0),
                streak_count,
                streak_angle_rad: streak_angle_deg.to_radians(),
                streak_length,
                streak_decay,
                halation_spread,
                center_x: p_f32(eval_nums, "center_x", 0.5).clamp(-0.5, 1.5),
                center_y: p_f32(eval_nums, "center_y", 0.5).clamp(-0.5, 1.5),
                ghost_count: p_f32(eval_nums, "ghost_count", 4.0).round().clamp(1.0, 8.0) as u32,
                chroma_spread: p_f32(eval_nums, "chroma_spread", 0.0).clamp(0.0, 1.0),
            })
        }
        EffectKind::Sharpen => Some(GpuOp::Sharpen {
            opacity: op,
            blend,
            amount: p_f32(eval_nums, "amount", 0.8).clamp(0.0, 4.0),
            radius: p_f32(eval_nums, "radius", 1.2).clamp(0.3, 12.0),
            threshold: p_f32(eval_nums, "threshold", 0.02).clamp(0.0, 0.5),
            halo_limit: p_f32(eval_nums, "halo_limit", 0.35).clamp(0.01, 1.0),
            luma_only: p_f32(eval_nums, "luma_only", 1.0) >= 0.5,
        }),
        EffectKind::Blur => {
            let kernel = p_str(strs, "kernel", "gaussian");
            if kernel != "gaussian" && kernel != "box" {
                return None;
            }
            let r = p_f32(eval_nums, "radius", 2.0).clamp(0.0, 32.0);
            let aniso = if kernel == "gaussian" {
                p_f32(eval_nums, "anisotropy", 1.0).clamp(0.1, 4.0)
            } else {
                1.0
            };
            Some(GpuOp::Blur {
                opacity: op,
                blend,
                radius_x: (r * aniso).clamp(0.0, 32.0),
                radius_y: (r / aniso.max(0.1)).clamp(0.0, 32.0),
                is_box: kernel == "box",
            })
        }
        EffectKind::SobelEdge => Some(GpuOp::Sobel {
            opacity: op,
            blend,
            strength: p_f32(eval_nums, "strength", 0.65).clamp(0.0, 1.0),
            threshold: p_f32(eval_nums, "threshold", 0.10).clamp(0.0, 0.95),
            pre_blur: p_f32(eval_nums, "pre_blur", 0.0).clamp(0.0, 8.0),
            operator: match p_str(strs, "operator", "sobel") {
                "scharr" => 1,
                "prewitt" => 2,
                "laplacian" => 3,
                _ => 0,
            },
            display: match p_str(strs, "display", "ink_overlay") {
                "white_on_black" => 1,
                "black_on_white" => 2,
                "direction_rgb" => 3,
                _ => 0,
            },
            invert: p_f32(eval_nums, "invert", 0.0) >= 0.5,
        }),
        EffectKind::FilmGrain => {
            let motion = strs
                .get("cadence")
                .or_else(|| strs.get("motion"))
                .map(|s| s.as_str())
                .unwrap_or("cadence24");
            let loop_period = p_f32(eval_nums, "loop_period_frames", 150.0)
                .round()
                .clamp(2.0, 36000.0) as u64;
            let base_seed = parse_seed_u64(p_str(strs, "seed", "35"), 35);
            let tick: u64 = match motion {
                "locked" => 0,
                "periodic" => (ctx.frame_idx as u64) % loop_period,
                "every_frame" => ctx.frame_idx as u64,
                _ => (ctx.time_seconds * 24.0 + 1e-6).floor() as i64 as u64,
            };
            Some(GpuOp::FilmGrain {
                opacity: op,
                blend,
                amount: p_f32(eval_nums, "amount", 0.18).clamp(0.0, 0.8),
                size_px: p_f32(eval_nums, "size_px", 1.2).clamp(0.5, 8.0),
                chroma_mix: p_f32(eval_nums, "chroma_mix", 0.15).clamp(0.0, 1.0),
                shadow_protect: p_f32(eval_nums, "shadow_protect", 0.25).clamp(0.0, 1.0),
                seed: base_seed ^ tick.wrapping_mul(0x9E37_79B9_7F4A_7C15),
            })
        }
        EffectKind::Pixelate => {
            // Only accelerate nearest / hex / diamond (square area-mean is exact on CPU in ~8ms)
            let shape_s = p_str(strs, "shape", "square");
            let sample_s = p_str(strs, "sample_mode", "mean");
            if shape_s == "square" && sample_s != "nearest" {
                return None;
            }
            let cell_w = p_f32(eval_nums, "scale", 4.0).round().clamp(1.0, 96.0) as u32;
            let aspect = p_f32(eval_nums, "aspect", 1.0).clamp(0.25, 4.0);
            let cell_h = ((cell_w as f32 * aspect).round() as u32).clamp(1, 128);
            Some(GpuOp::Pixelate {
                opacity: op,
                blend,
                cell_w,
                cell_h,
                grid_outline: p_f32(eval_nums, "grid_outline", 0.0).clamp(0.0, 1.0),
                shape: match shape_s {
                    "hex" => 1,
                    "diamond" => 2,
                    _ => 0,
                },
            })
        }
        EffectKind::Dither => {
            let layer_cfg = match layer.dither_config {
                Some(ref lc) => crate::keyframes::evaluate_config_at_frame(lc, ctx.frame_idx),
                None => eval_base.clone(),
            };
            // Only run on GPU when no hidden pre-dither tonal/filter adjust or legacy post-effects exist
            let adj = &layer_cfg.adjust;
            let mut adj_no_scale = adj.clone();
            adj_no_scale.pixel_scale = 1;
            if !crate::adjust::is_adjust_identity(&adj_no_scale) || !layer_cfg.effects.is_identity() {
                return None;
            }
            let d = &layer_cfg.dither;
            if d.alpha_mode != AlphaMode::Preserve
                || d.halftone_softness > 1e-4
                || !matches!(
                    d.krita_color_mode,
                    KritaColorMode::PerChannelOffset | KritaColorMode::NearestTwo
                )
            {
                return None;
            }
            let algo_code = algo_to_gpu_code(d.algorithm)?;
            let pal = CompiledPalette::from_settings(&layer_cfg.palette, d.color_space);
            let lut = pal.lut.as_ref()?;
            if pal.srgb_u8.is_empty() || pal.srgb_u8.len() > 256 || pal.work.len() != pal.srgb_u8.len() {
                return None;
            }
            let mut lut_packed = Vec::with_capacity(8192);
            for chunk in lut.chunks_exact(4) {
                lut_packed.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
            let mut palette_rgba = vec![0u32; 256];
            for (i, c) in pal.srgb_u8.iter().enumerate() {
                palette_rgba[i] =
                    (c[0] as u32) | ((c[1] as u32) << 8) | ((c[2] as u32) << 16) | (255u32 << 24);
            }
            let mut palette_work = Vec::with_capacity(pal.work.len() * 3);
            for pw in &pal.work {
                palette_work.push(pw[0].to_bits());
                palette_work.push(pw[1].to_bits());
                palette_work.push(pw[2].to_bits());
            }
            let spread = d.spread * p_f32(eval_nums, "spread_mul", 1.0);
            let bias = d.threshold_bias + p_f32(eval_nums, "bias_add", 0.0);
            Some(GpuOp::DitherOrdered {
                opacity: op,
                blend,
                algo_code,
                pixel_scale: adj.pixel_scale.clamp(1, 16),
                spread,
                threshold_bias: bias,
                pattern_scale: d.pattern_scale.max(1),
                offset_x: d.pattern_offset_x,
                offset_y: d.pattern_offset_y,
                invert: d.pattern_invert,
                frame_idx: ctx.frame_idx,
                temporal_mode: match d.temporal_mode {
                    TemporalMode::Locked => 0,
                    TemporalMode::GoldenRatio => 1,
                    TemporalMode::AnimatedNoise => 2,
                },
                seed: d.seed,
                halftone_cell: d.halftone_cell,
                halftone_angle: d.halftone_angle,
                halftone_shape: match d.halftone_shape {
                    crate::config::HalftoneShape::Circle => 0,
                    crate::config::HalftoneShape::Diamond => 1,
                    crate::config::HalftoneShape::Line => 2,
                    crate::config::HalftoneShape::Cross => 3,
                    crate::config::HalftoneShape::Ellipse => 4,
                },
                halftone_aspect: d.halftone_aspect,
                halftone_dot_gain: d.halftone_dot_gain,
                krita_color_mode: match d.krita_color_mode {
                    KritaColorMode::NearestTwo => 1,
                    _ => 0,
                },
                color_space: match d.color_space {
                    ColorSpace::OkLab => 0,
                    ColorSpace::CieLab => 1,
                    ColorSpace::LinearRgb => 2,
                    ColorSpace::Srgb => 3,
                    ColorSpace::Redmean => 4,
                    // Extended perceptual/atlas color systems (NCS, Munsell, Ostwald, PCCS, DIN 6164,
                    // OSA-UCS, CIELUV, JzAzBz, CAM16-UCS, HSLuv, ICtCp, RYB, YCbCr) evaluate via
                    // exact CompiledPalette 32x32x32 RGB555 LUT on CPU for bit-accurate matching.
                    _ => return None,
                },
                exact_quant: d.exact_quant,
                channel_decorrelate: d.channel_decorrelate,
                noise_jitter: d.noise_jitter.clamp(0.0, 1.0),
                pal_len: pal.srgb_u8.len() as u32,
                lut_packed,
                palette_rgba,
                palette_work,
            })
        }
        EffectKind::Blackwall => Some(GpuOp::Blackwall {
            opacity: op,
            blend,
            params: crate::blackwall::BlackwallParams::from_layer(eval_nums, strs, ctx),
        }),
        EffectKind::Transform => {
            let scale = p_f32(eval_nums, "scale", 1.0).clamp(0.05, 16.0);
            let sx_m = p_f32(eval_nums, "scale_x", 1.0).clamp(0.05, 8.0) * scale;
            let sy_m = p_f32(eval_nums, "scale_y", 1.0).clamp(0.05, 8.0) * scale;
            let rotation_deg = p_f32(eval_nums, "rotation_deg", 0.0);
            let pan_x = p_f32(eval_nums, "pan_x", 0.0);
            let pan_y = p_f32(eval_nums, "pan_y", 0.0);
            let flip_h = p_f32(eval_nums, "flip_h", 0.0) >= 0.5;
            let flip_v = p_f32(eval_nums, "flip_v", 0.0) >= 0.5;
            let crop_l = p_f32(eval_nums, "crop_l", 0.0).clamp(0.0, 0.45);
            let crop_r = p_f32(eval_nums, "crop_r", 0.0).clamp(0.0, 0.45);
            let crop_t = p_f32(eval_nums, "crop_t", 0.0).clamp(0.0, 0.45);
            let crop_b = p_f32(eval_nums, "crop_b", 0.0).clamp(0.0, 0.45);
            let is_identity = (sx_m - 1.0).abs() < 1e-4
                && (sy_m - 1.0).abs() < 1e-4
                && rotation_deg.abs() < 1e-4
                && pan_x.abs() < 1e-4
                && pan_y.abs() < 1e-4
                && !flip_h
                && !flip_v
                && crop_l < 1e-4
                && crop_r < 1e-4
                && crop_t < 1e-4
                && crop_b < 1e-4;
            Some(GpuOp::Transform {
                opacity: op,
                blend,
                sx_m,
                sy_m,
                rotation_deg,
                pan_x,
                pan_y,
                flip_h,
                flip_v,
                crop_l,
                crop_r,
                crop_t,
                crop_b,
                filter: match p_str(strs, "filter", "bilinear") {
                    "nearest" => 0,
                    "bicubic" => 2,
                    _ => 1,
                },
                border: match p_str(strs, "border", "transparent") {
                    "clamp" => 0,
                    "black" => 1,
                    "mirror" => 3,
                    "wrap" => 4,
                    _ => 2, // "transparent"
                },
                is_identity,
            })
        }
        EffectKind::DuotoneMap => {
            let contrast = p_f32(eval_nums, "contrast", 0.20).clamp(-0.8, 2.0);
            let use_grad_v = p_f32(eval_nums, "use_gradient", 0.0);
            let use_grad = use_grad_v >= 0.5 && !layer.gradient.is_empty();
            let invert = p_f32(eval_nums, "invert", 0.0) >= 0.5;
            let dither_mix = p_f32(eval_nums, "dither_mix", 0.0).clamp(0.0, 1.0);
            let interp = match p_str(strs, "interp", "ok_lab") {
                "linear_rgb" => GradientInterp::LinearRgb,
                "stepped" => GradientInterp::Stepped,
                _ => GradientInterp::OkLab,
            };
            let guide_source = match p_str(strs, "guide_source", "luma709") {
                "luma_linear" => 1,
                "red" => 2,
                "green" => 3,
                "blue" => 4,
                "edge_mag" => 5,
                _ => 0,
            };
            let stops = if use_grad || (!layer.gradient.is_empty() && use_grad_v > 0.0) {
                layer.gradient.clone()
            } else {
                vec![
                    GradientStop { position: 0.0, srgb: layer.color_a },
                    GradientStop { position: 1.0, srgb: layer.color_b },
                ]
            };
            let default_stops = floral_spectral_stops();
            let compiled = CompiledGradient::compile(
                if stops.is_empty() { &default_stops } else { &stops },
                interp,
            );
            let mut lut_linear_bits = Vec::with_capacity(1024 * 3);
            for i in 0..1024usize {
                let c = compiled.sample_linear(i as f32 / 1023.0);
                lut_linear_bits.push(c[0].to_bits());
                lut_linear_bits.push(c[1].to_bits());
                lut_linear_bits.push(c[2].to_bits());
            }
            Some(GpuOp::DuotoneMap {
                opacity: op,
                blend,
                contrast,
                invert,
                dither_mix,
                guide_source,
                lut_linear_bits,
            })
        }
        EffectKind::VhsWarp => {
            let wave_amp = p_f32(eval_nums, "wave_amp", 3.5).clamp(0.0, 40.0);
            let wave_freq = p_f32(eval_nums, "wave_freq", 0.04).clamp(0.002, 0.35);
            let tracking = p_f32(eval_nums, "tracking", 0.35).clamp(0.0, 1.0);
            let chroma_bleed = p_f32(eval_nums, "chroma_bleed", 4.5).clamp(0.0, 24.0);
            let chroma_blur = p_f32(eval_nums, "chroma_blur", 10.0).clamp(0.0, 32.0);
            let magnetic_decay = p_f32(eval_nums, "magnetic_decay", 0.45).clamp(0.0, 1.0);
            let luma_soften = p_f32(eval_nums, "luma_soften", 0.35).clamp(0.0, 1.0);
            let print_through = p_f32(eval_nums, "print_through", 0.12).clamp(0.0, 0.45);
            let ghost_shift = p_f32(eval_nums, "ghost_shift", 22.0).clamp(-80.0, 80.0);
            let head_switch = p_f32(eval_nums, "head_switch", 0.38).clamp(0.0, 1.0);
            let dropouts = p_f32(eval_nums, "dropouts", 0.28).clamp(0.0, 1.0);
            let band_speed = p_f32(eval_nums, "band_speed", 0.18).clamp(-2.0, 2.0);
            let top_flagging = p_f32(eval_nums, "top_flagging", 0.42).clamp(0.0, 1.0);
            let scanline_jitter = p_f32(eval_nums, "scanline_jitter", 1.8).clamp(0.0, 10.0);
            let mold_bursts = p_f32(eval_nums, "mold_bursts", 0.22).clamp(0.0, 1.0);
            let head_clog = p_f32(eval_nums, "head_clog", 0.18).clamp(0.0, 1.0);
            let stray_magnet = p_f32(eval_nums, "stray_magnet", 0.25).clamp(0.0, 1.0);
            let magnet_hz = p_f32(eval_nums, "magnet_hz", 0.45).clamp(0.1, 2.0);
            let flecks = p_f32(eval_nums, "flecks", 0.0).clamp(0.0, 1.0);
            let color_loss = p_f32(eval_nums, "color_loss", 0.0).clamp(0.0, 1.0);
            let rgb_split = p_f32(eval_nums, "rgb_split", 0.0).clamp(0.0, 20.0);
            let rolling_lines = p_f32(eval_nums, "rolling_lines", 0.0).clamp(0.0, 1.0);
            let ripple_smear = p_f32(eval_nums, "ripple_smear", 0.0).clamp(0.0, 1.0);
            let damaged_tape = p_f32(eval_nums, "damaged_tape", 0.0).clamp(0.0, 1.0);
            let bad_tracking = p_f32(eval_nums, "bad_tracking", 0.0).clamp(0.0, 1.0);
            let warped_distortion = p_f32(eval_nums, "warped_distortion", 0.0).clamp(0.0, 1.0);
            let gaussian_lines = p_f32(eval_nums, "gaussian_lines", 0.0).clamp(0.0, 1.0);
            let frame_jitter = p_f32(eval_nums, "frame_jitter", 0.0).clamp(0.0, 1.0);
            let severe_rgb_bars = p_f32(eval_nums, "severe_rgb_bars", 0.0).clamp(0.0, 1.0);
            let seed = parse_seed_u64(p_str(strs, "seed", "1989"), 1989);
            let is_identity = wave_amp < 1e-4
                && tracking < 1e-4
                && chroma_bleed < 1e-4
                && chroma_blur < 1e-4
                && magnetic_decay < 1e-4
                && luma_soften < 1e-4
                && print_through < 1e-4
                && head_switch < 1e-4
                && dropouts < 1e-4
                && top_flagging < 1e-4
                && scanline_jitter < 1e-4
                && mold_bursts < 1e-4
                && head_clog < 1e-4
                && stray_magnet < 1e-4
                && flecks < 1e-4
                && color_loss < 1e-4
                && rgb_split < 1e-4
                && rolling_lines < 1e-4
                && ripple_smear < 1e-4
                && damaged_tape < 1e-4
                && bad_tracking < 1e-4
                && warped_distortion < 1e-4
                && gaussian_lines < 1e-4
                && frame_jitter < 1e-4
                && severe_rgb_bars < 1e-4;
            Some(GpuOp::VhsWarp {
                opacity: op,
                blend,
                wave_amp,
                wave_freq,
                tracking,
                chroma_bleed,
                chroma_blur,
                magnetic_decay,
                luma_soften,
                print_through,
                ghost_shift,
                head_switch,
                dropouts,
                band_speed,
                top_flagging,
                scanline_jitter,
                mold_bursts,
                head_clog,
                stray_magnet,
                magnet_hz,
                flecks,
                color_loss,
                rgb_split,
                rolling_lines,
                ripple_smear,
                damaged_tape,
                bad_tracking,
                warped_distortion,
                gaussian_lines,
                frame_jitter,
                severe_rgb_bars,
                seed,
                time_sec: ctx.time_seconds as f32,
                is_identity,
            })
        }
        EffectKind::ChromaDelay => {
            let shift = p_f32(eval_nums, "shift", 8.0).clamp(-64.0, 64.0);
            let shift_y = p_f32(eval_nums, "shift_y", 0.0).clamp(-32.0, 32.0);
            let cr_dx = p_f32(eval_nums, "cr_offset_x", 0.0).clamp(-32.0, 32.0);
            let luma_dx = p_f32(eval_nums, "luma_shift_x", 0.0).clamp(-32.0, 32.0);
            let blur_h = p_f32(eval_nums, "blur", 8.0).clamp(0.0, 32.0);
            let blur_v = p_f32(eval_nums, "blur_v", 0.0).clamp(0.0, 16.0);
            let luma_blur = p_f32(eval_nums, "luma_blur", 0.0).clamp(0.0, 12.0);
            let gain = p_f32(eval_nums, "chroma_gain", 1.25).clamp(0.0, 3.0);
            let hue_rad = p_f32(eval_nums, "hue_rot_deg", 0.0).clamp(-180.0, 180.0).to_radians();
            let sub = p_str(strs, "subsampling", "444");
            let (sub_x, sub_y) = match sub {
                "422" => (2u32, 1u32),
                "420" => (2u32, 2u32),
                "411" => (4u32, 1u32),
                _ => (1u32, 1u32),
            };
            let bt601 = p_str(strs, "matrix", "bt709") == "bt601";
            let is_identity = shift.abs() < 1e-4
                && shift_y.abs() < 1e-4
                && cr_dx.abs() < 1e-4
                && luma_dx.abs() < 1e-4
                && blur_h < 0.05
                && blur_v < 0.05
                && luma_blur < 0.05
                && hue_rad.abs() < 1e-4
                && (gain - 1.0).abs() < 1e-4
                && sub_x == 1
                && sub_y == 1;
            Some(GpuOp::ChromaDelay {
                opacity: op,
                blend,
                shift,
                shift_y,
                cr_dx,
                luma_dx,
                blur_h,
                blur_v,
                luma_blur,
                gain,
                hue_rad,
                sub_x,
                sub_y,
                bt601,
                is_identity,
            })
        }
        EffectKind::GlitchSlice => {
            let intensity = p_f32(eval_nums, "intensity", 0.45).clamp(0.0, 1.0);
            let slices = p_f32(eval_nums, "slices", 18.0).round().clamp(2.0, 128.0) as u32;
            let rgb_split = p_f32(eval_nums, "rgb_split", 6.0).clamp(0.0, 48.0);
            let direction = match p_str(strs, "direction", "horizontal") {
                "vertical" => 1,
                "blocks" => 2,
                _ => 0,
            };
            let slice_op = match p_str(strs, "slice_op", "shift") {
                "repeat" => 1,
                "swap" => 2,
                _ => 0,
            };
            let lock_seed = p_f32(eval_nums, "lock_seed", 0.0) >= 0.5
                || p_f32(eval_nums, "seed_lock", 0.0) >= 0.5;
            let base_seed = parse_seed_u64(p_str(strs, "seed", "77"), 77);
            let seed = if lock_seed {
                base_seed
            } else {
                base_seed ^ (ctx.frame_idx as u64).wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            };
            Some(GpuOp::GlitchSlice {
                opacity: op,
                blend,
                intensity,
                slices,
                rgb_split,
                direction,
                slice_op,
                seed,
            })
        }
        EffectKind::ScreenShake => {
            let mode_s = strs.get("mode").map(|s| s.as_str()).filter(|s| !s.is_empty()).unwrap_or("handheld");
            let edge_s = strs.get("edge_mode").map(|s| s.as_str()).filter(|s| !s.is_empty()).unwrap_or("auto_zoom");
            let intensity = p_f32(eval_nums, "intensity", 1.0).clamp(0.0, 3.0);
            let sway_hz = eval_nums
                .get("sway_speed")
                .or_else(|| eval_nums.get("frequency"))
                .copied()
                .filter(|v| v.is_finite())
                .unwrap_or(0.85)
                .clamp(0.05, 12.0) as f64;
            let micro_jitter = p_f32(eval_nums, "micro_jitter", 0.20).clamp(0.0, 1.0) as f64;
            let phase_turns = p_f32(eval_nums, "phase_offset", 0.0) as f64;
            let loop_period_sec = p_f32(eval_nums, "loop_period_sec", 0.0).clamp(0.0, 60.0) as f64;
            let amp_x_base = p_f32(eval_nums, "amp_x", 14.0).clamp(0.0, 240.0);
            let amp_y_base = p_f32(eval_nums, "amp_y", 10.0).clamp(0.0, 240.0);
            let bias_x_base = p_f32(eval_nums, "bias_x", 0.0).clamp(-240.0, 240.0);
            let bias_y_base = p_f32(eval_nums, "bias_y", 0.0).clamp(-240.0, 240.0);
            let rot_deg = p_f32(eval_nums, "rotation_deg", 1.6).clamp(0.0, 45.0);
            let zoom_punch = p_f32(eval_nums, "zoom_punch", 0.015).clamp(-0.5, 0.5);
            let pivot_x_norm = p_f32(eval_nums, "pivot_x", 0.5).clamp(0.0, 1.0);
            let pivot_y_norm = p_f32(eval_nums, "pivot_y", 0.5).clamp(0.0, 1.0);
            let skew_x_deg = p_f32(eval_nums, "skew_x_deg", 0.0).clamp(0.0, 45.0);
            let skew_y_deg = p_f32(eval_nums, "skew_y_deg", 0.0).clamp(0.0, 45.0);
            let skew_bias_x_deg = p_f32(eval_nums, "skew_bias_x", 0.0).clamp(-45.0, 45.0);
            let skew_bias_y_deg = p_f32(eval_nums, "skew_bias_y", 0.0).clamp(-45.0, 45.0);
            let skew_vel_link = p_f32(eval_nums, "skew_velocity_link", 0.0).clamp(0.0, 1.0);
            let persp_tilt = p_f32(eval_nums, "perspective_tilt", 0.0).clamp(0.0, 1.5);
            let rolling_shutter = p_f32(eval_nums, "rolling_shutter", 0.0).clamp(0.0, 1.0);
            let motion_blur = p_f32(eval_nums, "motion_blur", 0.0).clamp(0.0, 1.0);
            let blur_samples = if motion_blur > 1e-3 {
                p_f32(eval_nums, "blur_samples", 4.0).round().clamp(2.0, 12.0) as u32
            } else {
                1
            };
            let chroma_split_base = p_f32(eval_nums, "chroma_split", 0.0).clamp(0.0, 16.0);
            let seed: u32 = strs
                .get("seed")
                .and_then(|s| s.parse::<u32>().ok())
                .or_else(|| eval_nums.get("seed").map(|&v| v as u32))
                .unwrap_or(707);
            let is_identity = intensity <= 1e-6
                && bias_x_base.abs() <= 1e-4
                && bias_y_base.abs() <= 1e-4
                && skew_bias_x_deg.abs() <= 1e-4
                && skew_bias_y_deg.abs() <= 1e-4;
            Some(GpuOp::ScreenShake {
                opacity: op,
                blend,
                mode: match mode_s {
                    "cinematic_float" => 1,
                    "harmonic" => 2,
                    "impact" => 3,
                    "earthquake" => 4,
                    _ => 0,
                },
                edge_mode: match edge_s {
                    "clamp" => 1,
                    "wrap" => 2,
                    "black" => 3,
                    "auto_zoom" => 4,
                    _ => 0, // "mirror"
                },
                intensity,
                sway_hz,
                micro_jitter,
                fps: ctx.fps.max(12.0),
                time_seconds: ctx.time_seconds,
                phase_turns,
                loop_period_sec,
                amp_x_base,
                amp_y_base,
                bias_x_base,
                bias_y_base,
                rot_deg,
                zoom_punch,
                pivot_x_norm,
                pivot_y_norm,
                skew_x_deg,
                skew_y_deg,
                skew_bias_x_deg,
                skew_bias_y_deg,
                skew_vel_link,
                persp_tilt,
                rolling_shutter,
                motion_blur,
                blur_samples,
                chroma_split_base,
                seed,
                is_identity,
            })
        }
        EffectKind::BitPlaneXor => {
            let bit = p_f32(eval_nums, "bit_plane", 5.0).round().clamp(0.0, 7.0) as u32;
            let scale = p_f32(eval_nums, "xor_scale", 1.0).clamp(0.25, 8.0);
            let legacy_mode = p_f32(eval_nums, "mode", 1.0).round() as i32;
            let default_op = match legacy_mode {
                0 => "extract",
                2 => "and",
                _ => "xor",
            };
            let op_code = match p_str(strs, "op", default_op) {
                "extract" => 0,
                "and" => 2,
                "or" => 3,
                "not" => 4,
                "rol" => 5,
                "add_mod" => 6,
                "sub_mod" => 7,
                _ => 1, // "xor"
            };
            let channel = match p_str(strs, "channel", "all") {
                "r" => 1,
                "g" => 2,
                "b" => 3,
                "luma" => 4,
                _ => 0,
            };
            let pattern = match p_str(strs, "pattern", "coord_xor") {
                "checker" => 1,
                "constant" => 2,
                "noise" => 3,
                _ => 0,
            };
            let bit_mask = p_f32(eval_nums, "bit_mask", 255.0).round().clamp(0.0, 255.0) as u32;
            let rot_bits = p_f32(eval_nums, "rot_bits", 2.0).round().clamp(0.0, 7.0) as u32;
            let seed = parse_seed_u64(p_str(strs, "seed", "255"), 255);
            Some(GpuOp::BitPlaneXor {
                opacity: op,
                blend,
                bit,
                scale,
                op_code,
                channel,
                pattern,
                bit_mask,
                rot_bits,
                seed,
                f_off: ctx.frame_idx.wrapping_mul(3),
            })
        }
        EffectKind::JpegDct => {
            if p_str(strs, "block_size", "8") != "8" {
                return None;
            }
            let quant = p_f32(eval_nums, "quant", 3.2).clamp(0.0, 20.0);
            let chroma_q = p_f32(eval_nums, "chroma_sub", 2.5).clamp(0.0, 16.0);
            let (sub_x, sub_y) = match p_str(strs, "subsampling", "420") {
                "422" => (2u32, 1u32),
                "420" => (2u32, 2u32),
                _ => (1u32, 1u32),
            };
            let hf_cutoff = p_f32(eval_nums, "hf_cutoff", 1.0).clamp(0.05, 1.0);
            let ringing = p_f32(eval_nums, "ringing_boost", 0.0).clamp(0.0, 2.0);
            let ox = p_f32(eval_nums, "grid_offset_x", 0.0).round().clamp(0.0, 7.0) as u32;
            let oy = p_f32(eval_nums, "grid_offset_y", 0.0).round().clamp(0.0, 7.0) as u32;
            let drop_prob = p_f32(eval_nums, "block_dropout", 0.0).clamp(0.0, 0.5);
            let seed = parse_seed_u64(p_str(strs, "seed", "2001"), 2001);
            let y_scale = quant * 0.45;
            let c_scale = if quant <= 1e-4 && chroma_q <= 1e-4 {
                0.0
            } else {
                (quant * 0.45) * (1.0 + chroma_q * 0.85) + chroma_q * 0.35
            };
            Some(GpuOp::JpegDct {
                opacity: op,
                blend,
                y_scale,
                c_scale,
                sub_x,
                sub_y,
                hf_cutoff,
                ringing,
                ox,
                oy,
                drop_prob,
                seed,
            })
        }
        _ => None,
    }
}

struct GpuBuffers {
    pixel_cap: usize,
    buf_src: wgpu::Buffer,
    buf_a: wgpu::Buffer,
    buf_b: wgpu::Buffer,
    buf_aux1: wgpu::Buffer,
    buf_aux2: wgpu::Buffer,
    staging: wgpu::Buffer,
    uniform_buf: wgpu::Buffer,
    extra_buf: wgpu::Buffer,
    last_src_fp: Option<u64>,
    last_src_dims: (u32, u32),
    last_dither_fp: Option<u64>,
    last_duotone_fp: [Option<u64>; 2],
    bind_groups: HashMap<(u8, u8, u8), wgpu::BindGroup>,
}

struct GpuDeviceState {
    adapter_name: String,
    api_name: String,
    driver: String,
    driver_info: String,
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    limits: wgpu::Limits,
    device_lost: Arc<AtomicBool>,
    bgl: wgpu::BindGroupLayout,
    ring: [Option<GpuBuffers>; 2],
    // Compiled compute pipelines (once per device init)
    p_color_grade: wgpu::ComputePipeline,
    p_vignette: wgpu::ComputePipeline,
    p_chromatic: wgpu::ComputePipeline,
    p_crt: wgpu::ComputePipeline,
    p_sobel: wgpu::ComputePipeline,
    p_pixelate: wgpu::ComputePipeline,
    p_film_grain: wgpu::ComputePipeline,
    p_bloom_extract: wgpu::ComputePipeline,
    p_blur_h: wgpu::ComputePipeline,
    p_blur_v: wgpu::ComputePipeline,
    p_bloom_combine: wgpu::ComputePipeline,
    p_glare_streaks: wgpu::ComputePipeline,
    p_glare_sun_beams: wgpu::ComputePipeline,
    p_glare_ghosts: wgpu::ComputePipeline,
    p_sharpen_combine: wgpu::ComputePipeline,
    p_dither_ordered: wgpu::ComputePipeline,
    p_blackwall_mask: wgpu::ComputePipeline,
    p_blackwall_composite: wgpu::ComputePipeline,
    p_layer_blend: wgpu::ComputePipeline,
    p_transform: wgpu::ComputePipeline,
    p_duotone_map: wgpu::ComputePipeline,
    p_vhs_displace: wgpu::ComputePipeline,
    p_vhs_composite: wgpu::ComputePipeline,
    p_chroma_prep: wgpu::ComputePipeline,
    p_chroma_blur_h: wgpu::ComputePipeline,
    p_chroma_blur_v: wgpu::ComputePipeline,
    p_chroma_combine: wgpu::ComputePipeline,
    p_glitch_slice: wgpu::ComputePipeline,
    p_screen_shake: wgpu::ComputePipeline,
    p_bitplane_xor: wgpu::ComputePipeline,
    p_jpeg_dct: wgpu::ComputePipeline,
}

enum GlWorkerReq {
    RunBatch {
        src_rgba: Vec<u8>,
        w: u32,
        h: u32,
        ops: Vec<GpuOp>,
        reply: mpsc::Sender<Option<Vec<u8>>>,
    },
    CustomWgsl {
        src_rgba: Vec<u8>,
        w: u32,
        h: u32,
        pkg_id: String,
        entry_point: String,
        wgsl_source: String,
        user_params: Vec<f32>,
        reply: mpsc::Sender<Result<Vec<u8>, String>>,
    },
}

struct GlWorkerClient {
    adapter_name: String,
    api_name: String,
    driver: String,
    driver_info: String,
    tx: mpsc::Sender<GlWorkerReq>,
}

enum ActiveGpu {
    Direct(GpuDeviceState),
    GlWorker(GlWorkerClient),
}

impl ActiveGpu {
    fn adapter_name(&self) -> &str {
        match self {
            ActiveGpu::Direct(st) => &st.adapter_name,
            ActiveGpu::GlWorker(cl) => &cl.adapter_name,
        }
    }

    fn api_name(&self) -> &str {
        match self {
            ActiveGpu::Direct(st) => &st.api_name,
            ActiveGpu::GlWorker(cl) => &cl.api_name,
        }
    }

    fn driver_summary(&self) -> String {
        let (drv, info) = match self {
            ActiveGpu::Direct(st) => (st.driver.as_str(), st.driver_info.as_str()),
            ActiveGpu::GlWorker(cl) => (cl.driver.as_str(), cl.driver_info.as_str()),
        };
        match (drv.trim().is_empty(), info.trim().is_empty()) {
            (false, false) if !info.contains(drv) => format!("{} ({})", drv.trim(), info.trim()),
            (_, false) => info.trim().to_string(),
            (false, true) => drv.trim().to_string(),
            (true, true) => String::new(),
        }
    }
}

fn is_software_adapter(info: &wgpu::AdapterInfo) -> bool {
    if info.device_type == wgpu::DeviceType::Cpu {
        return true;
    }
    let name = info.name.to_ascii_lowercase();
    let drv = info.driver.to_ascii_lowercase();
    const SW_NEEDLES: &[&str] = &[
        "llvmpipe",
        "lavapipe",
        "softpipe",
        "swiftshader",
        "microsoft basic render",
        "basic render driver",
        "mesa offscreen",
    ];
    SW_NEEDLES.iter().any(|k| name.contains(k) || drv.contains(k))
}

fn device_type_label(info: &wgpu::AdapterInfo) -> &'static str {
    if is_software_adapter(info) {
        return "Software Rasterizer";
    }
    match info.device_type {
        wgpu::DeviceType::DiscreteGpu => "Discrete GPU",
        wgpu::DeviceType::IntegratedGpu => "Integrated GPU",
        wgpu::DeviceType::VirtualGpu => "Virtual GPU",
        wgpu::DeviceType::Other => "Hardware GPU",
        wgpu::DeviceType::Cpu => "Software Rasterizer",
    }
}

fn check_compute_caps(al: &wgpu::Limits) -> Result<(), String> {
    if al.max_storage_buffers_per_shader_stage < 4 {
        return Err(format!(
            "only {} storage buffers/stage (need >= 4)",
            al.max_storage_buffers_per_shader_stage
        ));
    }
    if al.max_dynamic_uniform_buffers_per_pipeline_layout < 1 {
        return Err("no dynamic uniform buffer support".into());
    }
    if al.max_compute_workgroup_size_x < 16
        || al.max_compute_workgroup_size_y < 16
        || al.max_compute_invocations_per_workgroup < 256
    {
        return Err(format!(
            "workgroup limits too small ({}x{}, inv={})",
            al.max_compute_workgroup_size_x,
            al.max_compute_workgroup_size_y,
            al.max_compute_invocations_per_workgroup
        ));
    }
    if al.max_storage_buffer_binding_size < 128 * 1024 || al.max_buffer_size < 128 * 1024 {
        return Err("storage buffer binding limit too small".into());
    }
    if al.max_compute_workgroup_storage_size < 16 * 1024 {
        return Err(format!(
            "workgroup shared memory too small ({} B, need >= 16384 B)",
            al.max_compute_workgroup_storage_size
        ));
    }
    Ok(())
}

fn preferred_match_score(info: &wgpu::AdapterInfo, preferred: &str) -> u8 {
    let pref = preferred.trim();
    if pref.is_empty() || pref.eq_ignore_ascii_case("auto") {
        return 0;
    }
    if info.name.eq_ignore_ascii_case(pref) {
        return 2;
    }
    if info.name.to_ascii_lowercase().contains(&pref.to_ascii_lowercase()) {
        return 1;
    }
    0
}

fn adapter_rank(info: &wgpu::AdapterInfo, al: &wgpu::Limits, preferred: &str) -> (u8, u8, u8, u8, u8) {
    let pref_score = preferred_match_score(info, preferred);
    let hw_tier = if is_software_adapter(info) {
        0
    } else {
        match info.device_type {
            wgpu::DeviceType::DiscreteGpu => 4,
            wgpu::DeviceType::IntegratedGpu => 3,
            wgpu::DeviceType::VirtualGpu => 2,
            wgpu::DeviceType::Other => 1,
            wgpu::DeviceType::Cpu => 0,
        }
    };
    let drv_low = info.driver.to_ascii_lowercase();
    let name_low = info.name.to_ascii_lowercase();
    // Prefer mature/proprietary drivers over experimental translators when both expose the same GPU,
    // while still keeping NVK/Nouveau fully eligible as DiscreteGpu (hw_tier=4 > iGPU=3).
    let driver_tier = if drv_low.contains("nvk")
        || drv_low.contains("nouveau")
        || name_low.contains("nvk")
        || drv_low.contains("zink")
        || drv_low.contains("dzn")
    {
        1
    } else {
        2
    };
    let api_tier = match info.backend {
        wgpu::Backend::Vulkan | wgpu::Backend::Metal => 3,
        wgpu::Backend::Dx12 => 2,
        wgpu::Backend::Gl => 1,
        _ => 0,
    };
    let storage_tier = if al.max_storage_buffers_per_shader_stage >= 6 { 1 } else { 0 };
    (pref_score, hw_tier, driver_tier, api_tier, storage_tier)
}

fn adapter_to_info(index: usize, adapter: &wgpu::Adapter) -> GpuAdapterInfo {
    let info = adapter.get_info();
    let al = adapter.limits();
    let is_hw = !is_software_adapter(&info);
    let cap_res = check_compute_caps(&al);
    GpuAdapterInfo {
        index,
        name: info.name.clone(),
        backend: format!("{:?}", info.backend),
        device_type: device_type_label(&info).into(),
        vendor: info.vendor,
        is_hardware: is_hw,
        driver: info.driver.clone(),
        driver_info: info.driver_info.clone(),
        compute_capable: cap_res.is_ok(),
        init_error: cap_res.err().unwrap_or_default(),
    }
}

fn enumerate_primary_adapters() -> Vec<wgpu::Adapter> {
    let primary = wgpu::Backends::VULKAN | wgpu::Backends::DX12 | wgpu::Backends::METAL;
    // ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER ensures Fedora/Linux Mesa NVK (e.g. Turing RTX 2060
    // on Nouveau/NVK) and older Vulkan drivers with conformance_version 0.0.0.0 are NEVER silently hidden!
    let flags = wgpu::InstanceFlags::ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER;
    let instance = match catch_unwind(AssertUnwindSafe(|| {
        wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: primary,
            flags,
            ..Default::default()
        })
    })) {
        Ok(inst) => inst,
        Err(_) => return Vec::new(),
    };

    let mut raw = catch_unwind(AssertUnwindSafe(|| instance.enumerate_adapters(primary)))
        .unwrap_or_default();

    // Rescue path: some loaders/drivers only surface a GPU via `request_adapter(HighPerformance)`.
    if !raw.iter().any(|a| !is_software_adapter(&a.get_info())) {
        if let Ok(Some(ad)) = catch_unwind(AssertUnwindSafe(|| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface: None,
            }))
        })) {
            let ad_info = ad.get_info();
            let already = raw.iter().any(|r| {
                let ri = r.get_info();
                ri.name == ad_info.name && ri.backend == ad_info.backend && ri.vendor == ad_info.vendor
            });
            if !already {
                raw.push(ad);
            }
        }
    }
    raw
}

fn try_init_device_from_adapter(adapter: &wgpu::Adapter) -> Result<GpuDeviceState, String> {
    let info = adapter.get_info();
    let al = adapter.limits();
    check_compute_caps(&al)?;

    // Request the adapter's exact advertised limits — guaranteed <= adapter.limits() on EVERY GPU/driver
    // (eliminates silent `RequestDeviceError` from downlevel_defaults() alignment/limit mismatches!).
    let req = catch_unwind(AssertUnwindSafe(|| {
        pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("undithered_gpu_device"),
                required_features: wgpu::Features::empty(),
                required_limits: al.clone(),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        ))
    }))
    .map_err(|_| "request_device panicked inside driver".to_string())?;

    let (device, queue) = req.map_err(|e| format!("request_device failed: {e}"))?;
    let device_lost = Arc::new(AtomicBool::new(false));
    {
        let lost_flag = Arc::clone(&device_lost);
        device.on_uncaptured_error(Box::new(move |err| {
            lost_flag.store(true, Ordering::Relaxed);
            eprintln!("[Ditherall GPU] uncaptured device error (falling back safely): {err}");
        }));
    }

    let build_res = catch_unwind(AssertUnwindSafe(|| -> Result<GpuDeviceState, String> {
        device.push_error_scope(wgpu::ErrorFilter::Validation);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("undithered_effects_wgsl"),
            source: wgpu::ShaderSource::Wgsl(EFFECTS_WGSL.into()),
        });

        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("undithered_bgl"),
            entries: &[
                // 0: src_buf
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                // 1: dst_buf
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                // 2: aux_buf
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
                // 3: uniform params (dynamic offset!)
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(UNIFORM_SLOT_BYTES as u64),
                    },
                    count: None,
                },
                // 4: extra_buf (Blue Noise + RGB555 LUT + 256 palette colors)
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let pl_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("undithered_pl"),
            bind_group_layouts: &[&bgl],
            push_constant_ranges: &[],
        });
        let mk_pipe = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pl_layout),
                module: &shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };

        let p_color_grade = mk_pipe("cs_color_grade");
        let p_vignette = mk_pipe("cs_vignette");
        let p_chromatic = mk_pipe("cs_chromatic");
        let p_crt = mk_pipe("cs_crt");
        let p_sobel = mk_pipe("cs_sobel");
        let p_pixelate = mk_pipe("cs_pixelate");
        let p_film_grain = mk_pipe("cs_film_grain");
        let p_bloom_extract = mk_pipe("cs_bloom_extract");
        let p_blur_h = mk_pipe("cs_blur_h");
        let p_blur_v = mk_pipe("cs_blur_v");
        let p_bloom_combine = mk_pipe("cs_bloom_combine");
        let p_glare_streaks = mk_pipe("cs_glare_streaks");
        let p_glare_sun_beams = mk_pipe("cs_glare_sun_beams");
        let p_glare_ghosts = mk_pipe("cs_glare_ghosts");
        let p_sharpen_combine = mk_pipe("cs_sharpen_combine");
        let p_dither_ordered = mk_pipe("cs_dither_ordered");
        let p_blackwall_mask = mk_pipe("cs_blackwall_mask_opt");
        let p_blackwall_composite = mk_pipe("cs_blackwall_composite_opt");
        let p_layer_blend = mk_pipe("cs_layer_blend");
        let p_transform = mk_pipe("cs_transform");
        let p_duotone_map = mk_pipe("cs_duotone_map");
        let p_vhs_displace = mk_pipe("cs_vhs_displace");
        let p_vhs_composite = mk_pipe("cs_vhs_composite");
        let p_chroma_prep = mk_pipe("cs_chroma_prep");
        let p_chroma_blur_h = mk_pipe("cs_chroma_blur_h");
        let p_chroma_blur_v = mk_pipe("cs_chroma_blur_v");
        let p_chroma_combine = mk_pipe("cs_chroma_combine");
        let p_glitch_slice = mk_pipe("cs_glitch_slice");
        let p_screen_shake = mk_pipe("cs_screen_shake");
        let p_bitplane_xor = mk_pipe("cs_bitplane_xor");
        let p_jpeg_dct = mk_pipe("cs_jpeg_dct");

        if let Some(err) = pollster::block_on(device.pop_error_scope()) {
            return Err(format!("shader/pipeline validation failed: {err}"));
        }

        let dev_limits = device.limits();
        Ok(GpuDeviceState {
            adapter_name: info.name,
            api_name: format!("{:?}", info.backend),
            driver: info.driver,
            driver_info: info.driver_info,
            device: Arc::new(device),
            queue: Arc::new(queue),
            limits: dev_limits,
            device_lost,
            bgl,
            ring: [None, None],
            p_color_grade,
            p_vignette,
            p_chromatic,
            p_crt,
            p_sobel,
            p_pixelate,
            p_film_grain,
            p_bloom_extract,
            p_blur_h,
            p_blur_v,
            p_bloom_combine,
            p_glare_streaks,
            p_glare_sun_beams,
            p_glare_ghosts,
            p_sharpen_combine,
            p_dither_ordered,
            p_blackwall_mask,
            p_blackwall_composite,
            p_layer_blend,
            p_transform,
            p_duotone_map,
            p_vhs_displace,
            p_vhs_composite,
            p_chroma_prep,
            p_chroma_blur_h,
            p_chroma_blur_v,
            p_chroma_combine,
            p_glitch_slice,
            p_screen_shake,
            p_bitplane_xor,
            p_jpeg_dct,
        })
    }))
    .map_err(|_| "pipeline creation panicked inside driver".to_string())?;

    build_res
}

/// Thread-isolated OpenGL/GLES compute fallback used ONLY when Vulkan/DX12/Metal finds 0 usable
/// hardware GPUs (e.g. Linux machine with NVIDIA OpenGL driver installed but missing Vulkan ICD).
/// Running on a dedicated worker thread ensures EGL `make_current`/`unmake_current` NEVER touches
/// LÖVE 2D's main-thread OpenGL context!
fn spawn_gl_fallback_worker(
    preferred: String,
    index_offset: usize,
) -> (Option<GlWorkerClient>, Vec<GpuAdapterInfo>, String) {
    let (init_tx, init_rx) = mpsc::channel::<(
        Option<(String, String, String, String, mpsc::Sender<GlWorkerReq>)>,
        Vec<GpuAdapterInfo>,
        String,
    )>();

    let spawn_res = std::thread::Builder::new()
        .name("undithered-gl-compute".into())
        .spawn(move || {
            let probe = catch_unwind(AssertUnwindSafe(|| {
                let mut all_infos: Vec<GpuAdapterInfo> = Vec::new();
                let mut last_err = String::new();
                // Try GLES 3.2 / 3.1 first (gives full compute shaders on NVIDIA proprietary EGL,
                // where Automatic asks for OpenGL 3.3 without compute!), then Automatic (Mesa GL 4.6).
                for gles_ver in [
                    wgpu::Gles3MinorVersion::Version2,
                    wgpu::Gles3MinorVersion::Version1,
                    wgpu::Gles3MinorVersion::Automatic,
                ] {
                    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                        backends: wgpu::Backends::GL,
                        flags: wgpu::InstanceFlags::ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER,
                        gles_minor_version: gles_ver,
                        ..Default::default()
                    });
                    let mut raw = instance.enumerate_adapters(wgpu::Backends::GL);
                    if raw.is_empty() {
                        if let Some(ad) = pollster::block_on(instance.request_adapter(
                            &wgpu::RequestAdapterOptions {
                                power_preference: wgpu::PowerPreference::HighPerformance,
                                force_fallback_adapter: false,
                                compatible_surface: None,
                            },
                        )) {
                            raw.push(ad);
                        }
                    }
                    let mut infos: Vec<GpuAdapterInfo> = raw
                        .iter()
                        .enumerate()
                        .map(|(i, ad)| adapter_to_info(index_offset + i, ad))
                        .collect();

                    let mut order: Vec<usize> = (0..raw.len()).collect();
                    order.sort_by(|&a, &b| {
                        let ra = adapter_rank(&raw[a].get_info(), &raw[a].limits(), &preferred);
                        let rb = adapter_rank(&raw[b].get_info(), &raw[b].limits(), &preferred);
                        rb.cmp(&ra)
                    });

                    for idx in order {
                        let info = raw[idx].get_info();
                        let explicit = preferred_match_score(&info, &preferred) > 0;
                        if is_software_adapter(&info) && !explicit {
                            continue;
                        }
                        match try_init_device_from_adapter(&raw[idx]) {
                            Ok(st) => return (Some(st), infos, String::new()),
                            Err(e) => {
                                infos[idx].init_error = e.clone();
                                last_err = format!("{} (GL): {}", info.name, e);
                            }
                        }
                    }
                    if all_infos.is_empty() {
                        all_infos = infos;
                    }
                }
                (None, all_infos, last_err)
            }));

            match probe {
                Ok((Some(mut st), infos, _)) => {
                    let (req_tx, req_rx) = mpsc::channel::<GlWorkerReq>();
                    let _ = init_tx.send((
                        Some((
                            st.adapter_name.clone(),
                            st.api_name.clone(),
                            st.driver.clone(),
                            st.driver_info.clone(),
                            req_tx,
                        )),
                        infos,
                        String::new(),
                    ));
                    while let Ok(req) = req_rx.recv() {
                        match req {
                            GlWorkerReq::RunBatch { src_rgba, w, h, ops, reply } => {
                                let res = if st.device_lost.load(Ordering::Relaxed) {
                                    None
                                } else {
                                    execute_gpu_batch_on_state(&mut st, &src_rgba, w, h, &ops)
                                };
                                let _ = reply.send(res);
                            }
                            GlWorkerReq::CustomWgsl {
                                src_rgba, w, h, pkg_id, entry_point, wgsl_source, user_params, reply,
                            } => {
                                let res = execute_custom_wgsl_on_state(
                                    &mut st, &src_rgba, w, h, &pkg_id, &entry_point, &wgsl_source, &user_params,
                                );
                                let _ = reply.send(res);
                            }
                        }
                    }
                }
                Ok((None, infos, err)) => {
                    let _ = init_tx.send((None, infos, err));
                }
                Err(_) => {
                    let _ = init_tx.send((None, Vec::new(), "OpenGL/EGL compute probe panicked".into()));
                }
            }
        });

    if spawn_res.is_err() {
        return (None, Vec::new(), "failed to spawn GL compute fallback thread".into());
    }

    match init_rx.recv() {
        Ok((Some((adapter_name, api_name, driver, driver_info, tx)), infos, err)) => (
            Some(GlWorkerClient { adapter_name, api_name, driver, driver_info, tx }),
            infos,
            err,
        ),
        Ok((None, infos, err)) => (None, infos, err),
        Err(_) => (None, Vec::new(), "GL compute worker exited during init".into()),
    }
}

fn build_no_gpu_diagnostic(adapters: &[GpuAdapterInfo], errors: &[String]) -> String {
    if !errors.is_empty() {
        return format!("GPU init failed ({}). Running on multi-threaded CPU.", errors.join("; "));
    }
    let hw_count = adapters.iter().filter(|a| a.is_hardware).count();
    let sw_count = adapters.iter().filter(|a| !a.is_hardware).count();
    if hw_count == 0 {
        #[cfg(target_os = "linux")]
        {
            let has_nv_proc = std::path::Path::new("/proc/driver/nvidia/version").exists();
            let has_vk_icd = std::path::Path::new("/usr/share/vulkan/icd.d").exists()
                || std::path::Path::new("/etc/vulkan/icd.d").exists();
            let has_nv_icd = std::path::Path::new("/usr/share/vulkan/icd.d/nvidia_icd.x86_64.json").exists()
                || std::path::Path::new("/etc/vulkan/icd.d/nvidia_icd.json").exists();
            let mesa_sel = std::env::var("MESA_VK_DEVICE_SELECT").ok().unwrap_or_default();
            if !mesa_sel.is_empty() {
                return format!(
                    "No hardware Vulkan GPU visible (MESA_VK_DEVICE_SELECT='{}' may be filtering your GPU; try NODEVICE_SELECT=1).",
                    mesa_sel
                );
            }
            if has_nv_proc && !has_nv_icd {
                return "NVIDIA driver detected, but Vulkan ICD (nvidia_icd.x86_64.json) is missing. Install vulkan-loader + xorg-x11-drv-nvidia-libs (Fedora RPM Fusion).".into();
            }
            if !has_vk_icd {
                return "No Vulkan ICDs found on this system. Install vulkan-loader and your GPU Vulkan driver (mesa-vulkan-drivers / NVIDIA Vulkan).".into();
            }
            if sw_count > 0 {
                return "Only software Vulkan rasterizer (llvmpipe) detected; install GPU Vulkan drivers (mesa-vulkan-drivers / NVIDIA Vulkan) or check PRIME offload.".into();
            }
            return "No hardware GPU detected via Vulkan or OpenGL compute (check vulkan-loader and GPU driver installation).".into();
        }
        #[cfg(not(target_os = "linux"))]
        {
            if sw_count > 0 {
                return "Only software rasterizer detected; update GPU graphics drivers for Vulkan/DX12/Metal compute.".into();
            }
            return "No hardware GPU detected via Vulkan/DX12/Metal/OpenGL.".into();
        }
    }
    "Hardware GPU detected but compute initialization failed; running on CPU.".into()
}

fn source_fingerprint(src_rgba: &[u8], w: u32, h: u32) -> u64 {
    let mut h_acc: u64 = 0xcbf2_9ce4_8422_2325u64
        ^ ((w as u64) << 32)
        ^ (h as u64)
        ^ (src_rgba.len() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    #[inline]
    fn mix64(acc: &mut u64, v: u64) {
        *acc ^= v;
        *acc = acc.wrapping_mul(0x1000_0000_01b3);
    }
    let words = src_rgba.len() / 8;
    if words == 0 {
        for &b in src_rgba {
            mix64(&mut h_acc, b as u64);
        }
        return h_acc;
    }
    let read_w = |wi: usize| -> u64 {
        let off = wi * 8;
        u64::from_le_bytes([
            src_rgba[off],
            src_rgba[off + 1],
            src_rgba[off + 2],
            src_rgba[off + 3],
            src_rgba[off + 4],
            src_rgba[off + 5],
            src_rgba[off + 6],
            src_rgba[off + 7],
        ])
    };
    if words <= 65_536 {
        // <= 512 KiB (up to ~362x362, covers all unit tests): exact full-buffer hash (~15 us)
        for wi in 0..words {
            mix64(&mut h_acc, read_w(wi));
        }
    } else {
        // Large HD/4K/8K frames: corners + exact center + 2048 strided 8-byte words (~5 us)
        for wi in 0..4usize {
            mix64(&mut h_acc, read_w(wi));
            mix64(&mut h_acc, read_w(words - 1 - wi));
        }
        let center_w = ((h as usize / 2) * (w as usize) + (w as usize / 2)) / 2;
        if center_w + 1 < words {
            mix64(&mut h_acc, read_w(center_w));
            mix64(&mut h_acc, read_w(center_w + 1));
        }
        let step = (words / 2048).max(1);
        let mut wi = 0usize;
        while wi < words {
            mix64(&mut h_acc, read_w(wi));
            wi += step;
        }
    }
    let rem_off = words * 8;
    for &b in &src_rgba[rem_off..] {
        mix64(&mut h_acc, b as u64);
    }
    h_acc ^= h_acc >> 33;
    h_acc = h_acc.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h_acc ^= h_acc >> 33;
    h_acc
}

fn slice_u32_fingerprint(a: &[u32], b: &[u32], c: &[u32]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325u64
        ^ (a.len() as u64).wrapping_mul(0x9E37_79B9)
        ^ (b.len() as u64).wrapping_mul(0xBF58_476D)
        ^ (c.len() as u64).wrapping_mul(0x94D0_49BB);
    #[inline]
    fn fold_slice(h: &mut u64, s: &[u32]) {
        let step = (s.len() / 256).max(1);
        let mut i = 0usize;
        while i < s.len() {
            *h ^= s[i] as u64;
            *h = h.wrapping_mul(0x1000_0000_01b3);
            i += step;
        }
        if let Some(&last) = s.last() {
            *h ^= last as u64;
            *h = h.wrapping_mul(0x1000_0000_01b3);
        }
    }
    fold_slice(&mut h, a);
    fold_slice(&mut h, b);
    fold_slice(&mut h, c);
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h
}

// --- ScreenShake CPU pose math (mirrors crate::screen_shake for exact GPU parity) ---

#[inline]
fn shake_hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    x
}

#[inline]
fn shake_hash_grad(i: i32, seed: u32) -> f64 {
    let h = shake_hash_u32((i as u32).wrapping_mul(374_761_393) ^ seed.wrapping_mul(668_265_263));
    ((h & 0x00FF_FFFF) as f64 / 16_777_215.0) * 2.0 - 1.0
}

#[inline]
fn shake_quintic(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn shake_perlin_1d(x: f64, seed: u32) -> f64 {
    let i0 = x.floor() as i32;
    let f = x - x.floor();
    let g0 = shake_hash_grad(i0, seed);
    let g1 = shake_hash_grad(i0.wrapping_add(1), seed);
    let d0 = g0 * f;
    let d1 = g1 * (f - 1.0);
    let u = shake_quintic(f);
    ((d0 + (d1 - d0) * u) * 2.25).clamp(-1.0, 1.0)
}

fn shake_perlin_1d_periodic(x: f64, period_cells: i32, seed: u32) -> f64 {
    let p = period_cells.max(2);
    let i0 = (x.floor() as i32).rem_euclid(p);
    let i1 = (i0 + 1) % p;
    let f = x - x.floor();
    let g0 = shake_hash_grad(i0, seed);
    let g1 = shake_hash_grad(i1, seed);
    let d0 = g0 * f;
    let d1 = g1 * (f - 1.0);
    let u = shake_quintic(f);
    ((d0 + (d1 - d0) * u) * 2.25).clamp(-1.0, 1.0)
}

#[allow(clippy::too_many_arguments)]
fn shake_eval_channel(
    mode: u8,
    t_sec: f64,
    sway_hz: f64,
    micro_jitter: f64,
    fps: f64,
    phase_turns: f64,
    loop_period_sec: f64,
    seed: u32,
    ch_id: u32,
) -> f64 {
    let nyquist_cap = (fps.max(12.0) * 0.28).max(3.5);
    let slow_hz = sway_hz.clamp(0.05, nyquist_cap * 0.5);
    let fast_hz = (slow_hz * 3.15).min(nyquist_cap);
    let s_slow = seed.wrapping_add(ch_id.wrapping_mul(0x517C_C1B7));
    let s_fast = seed.wrapping_add(ch_id.wrapping_mul(0x9E37_79B9) ^ 0xA5A5_5A5A);
    let ch_off = phase_turns * 3.0 + (ch_id as f64) * 1.7321;

    let sample_perlin = |hz: f64, s: u32, off: f64| -> f64 {
        if loop_period_sec > 1e-3 {
            let pc = (loop_period_sec * hz).round().max(2.0) as i32;
            let frac = (t_sec / loop_period_sec).rem_euclid(1.0);
            shake_perlin_1d_periodic(frac * (pc as f64) + off, pc, s)
        } else {
            shake_perlin_1d(t_sec * hz + off, s)
        }
    };

    match mode {
        1 => {
            let w0 = sample_perlin(slow_hz * 0.65, s_slow, ch_off);
            let w1 = sample_perlin(slow_hz * 1.30, s_fast, ch_off + 4.1);
            (w0 * 0.80 + w1 * 0.20).clamp(-1.0, 1.0)
        }
        2 => {
            let u = if loop_period_sec > 1e-3 {
                (t_sec / loop_period_sec).rem_euclid(1.0) * (loop_period_sec * slow_hz).round().max(1.0)
            } else {
                t_sec * slow_hz
            };
            let a1 = std::f64::consts::TAU * (u + phase_turns + ch_id as f64 * 0.19);
            let a2 = std::f64::consts::TAU * (u * 2.0 + phase_turns * 1.5 + ch_id as f64 * 0.37);
            (a1.sin() * (1.0 - micro_jitter * 0.35) + a2.cos() * (micro_jitter * 0.35)).clamp(-1.0, 1.0)
        }
        3 => {
            let period = if loop_period_sec > 1e-3 {
                loop_period_sec
            } else {
                (1.0 / slow_hz.max(0.25)).clamp(0.35, 4.0)
            };
            let u = (t_sec / period + phase_turns).rem_euclid(1.0);
            let cycle_idx = (t_sec / period + phase_turns).floor() as i32;
            let env = (u * 28.0).min(1.0) * (-u * 5.2).exp();
            let ring_hz = (3.5 + (ch_id % 3) as f64 * 0.7).min(nyquist_cap * period);
            let ring = (std::f64::consts::TAU * u * ring_hz).sin();
            let dir = if shake_hash_grad(cycle_idx, s_slow) >= 0.0 { 1.0 } else { -1.0 };
            let drift = sample_perlin(slow_hz, s_fast, ch_off) * 0.22;
            (dir * env * ring * 0.95 + drift).clamp(-1.0, 1.0)
        }
        4 => {
            let slow = sample_perlin(slow_hz * 1.35, s_slow, ch_off);
            let fast = sample_perlin((fast_hz * 1.35).min(nyquist_cap), s_fast, ch_off + 7.3);
            let mix = (0.35 + micro_jitter * 0.45).clamp(0.25, 0.75);
            (slow * (1.0 - mix) + fast * mix * 1.25).clamp(-1.0, 1.0)
        }
        _ => {
            let slow = sample_perlin(slow_hz, s_slow, ch_off);
            let micro = sample_perlin(fast_hz, s_fast, ch_off + 5.7);
            let mj = micro_jitter.clamp(0.0, 1.0) * 0.42;
            (slow * (1.0 - mj * 0.35) + micro * mj).clamp(-1.0, 1.0)
        }
    }
}

#[derive(Clone, Copy)]
struct ShakeEvalCtx {
    mode: u8,
    intensity: f32,
    sway_hz: f64,
    micro_jitter: f64,
    fps: f64,
    phase_turns: f64,
    loop_period_sec: f64,
    amp_x: f32,
    amp_y: f32,
    bias_x: f32,
    bias_y: f32,
    rot_deg: f32,
    zoom_punch: f32,
    skew_x_deg: f32,
    skew_y_deg: f32,
    skew_bias_x_deg: f32,
    skew_bias_y_deg: f32,
    skew_vel_link: f32,
    persp_tilt: f32,
    auto_zoom_mul: f32,
    seed: u32,
}

#[derive(Clone, Copy)]
struct ShakePoseGpu {
    tx: f32,
    ty: f32,
    rot_rad: f32,
    skew_x: f32,
    skew_y: f32,
    persp_x: f32,
    persp_y: f32,
    scale: f32,
}

#[derive(Clone, Copy)]
struct ShakeRowInvMat {
    a00: f32,
    a01: f32,
    a10: f32,
    a11: f32,
    tx: f32,
    ty: f32,
    px: f32,
    py: f32,
}

fn shake_eval_pose(p: &ShakeEvalCtx, t_sec: f64) -> ShakePoseGpu {
    let ch = |id: u32, t: f64| -> f32 {
        shake_eval_channel(
            p.mode, t, p.sway_hz, p.micro_jitter, p.fps, p.phase_turns, p.loop_period_sec, p.seed, id,
        ) as f32
    };
    let nx = ch(0, t_sec);
    let ny = ch(1, t_sec);
    let nr = ch(2, t_sec);
    let nkx = ch(3, t_sec);
    let nky = ch(4, t_sec);
    let nz = ch(5, t_sec);
    let (vx_norm, vy_norm) = if p.skew_vel_link > 1e-4 {
        let dt = (0.06 / p.sway_hz.max(0.25)).clamp(0.01, 0.08);
        let vx = (ch(0, t_sec + dt) - ch(0, t_sec - dt))
            / (2.0 * dt as f32 * p.sway_hz.max(0.25) as f32 * 2.8);
        let vy = (ch(1, t_sec + dt) - ch(1, t_sec - dt))
            / (2.0 * dt as f32 * p.sway_hz.max(0.25) as f32 * 2.8);
        (vx.clamp(-1.25, 1.25), vy.clamp(-1.25, 1.25))
    } else {
        (0.0, 0.0)
    };
    let k = p.intensity;
    let tx = p.bias_x + nx * p.amp_x * k;
    let ty = p.bias_y + ny * p.amp_y * k;
    let rot_rad = (nr * p.rot_deg * k).to_radians();
    let dyn_kx = (1.0 - p.skew_vel_link) * nkx + p.skew_vel_link * vx_norm;
    let dyn_ky = (1.0 - p.skew_vel_link) * nky + p.skew_vel_link * vy_norm;
    let kx_deg = (p.skew_bias_x_deg + dyn_kx * p.skew_x_deg * k).clamp(-55.0, 55.0);
    let ky_deg = (p.skew_bias_y_deg + dyn_ky * p.skew_y_deg * k).clamp(-55.0, 55.0);
    let skew_x = kx_deg.to_radians().tan();
    let skew_y = ky_deg.to_radians().tan();
    let persp_x = nx * p.persp_tilt * k * 0.085;
    let persp_y = ny * p.persp_tilt * k * 0.085;
    let scale = (1.0 + nz * p.zoom_punch * k).clamp(0.4, 3.0) * p.auto_zoom_mul;
    ShakePoseGpu { tx, ty, rot_rad, skew_x, skew_y, persp_x, persp_y, scale }
}

impl ShakeRowInvMat {
    #[inline]
    fn from_pose(pose: &ShakePoseGpu, inv_w: f32, inv_h: f32) -> Self {
        let inv_s = 1.0 / pose.scale.max(1e-4);
        let c = pose.rot_rad.cos() * inv_s;
        let s = pose.rot_rad.sin() * inv_s;
        let det = 1.0 - pose.skew_x * pose.skew_y;
        let inv_det = if det.abs() < 0.08 {
            if det >= 0.0 { 1.0 / 0.08 } else { -1.0 / 0.08 }
        } else {
            1.0 / det
        };
        Self {
            a00: (c + pose.skew_x * s) * inv_det,
            a01: (s - pose.skew_x * c) * inv_det,
            a10: (-pose.skew_y * c - s) * inv_det,
            a11: (-pose.skew_y * s + c) * inv_det,
            tx: pose.tx,
            ty: pose.ty,
            px: pose.persp_x * inv_w,
            py: pose.persp_y * inv_h,
        }
    }
}

impl GpuDeviceState {
    fn ensure_slot_buffers(&mut self, slot: usize, pixels: usize) -> bool {
        if slot >= 2 {
            return false;
        }
        let bytes = (pixels as u64).saturating_mul(4);
        let max_bind = self.limits.max_storage_buffer_binding_size as u64;
        let max_buf = self.limits.max_buffer_size;
        if bytes > max_bind || bytes > max_buf {
            return false;
        }
        if let Some(ref b) = self.ring[slot] {
            // Reallocate down if an earlier 8K render pinned >4x current working size
            if b.pixel_cap >= pixels && !(b.pixel_cap > pixels.saturating_mul(4) && b.pixel_cap > 4_000_000) {
                return true;
            }
        }
        let mk_storage = |label: &str| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: bytes.max(64),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let buf_src = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("undithered_buf_src"),
            size: bytes.max(64),
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("undithered_staging"),
            size: bytes.max(64),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("undithered_uniform_ring"),
            size: (UNIFORM_SLOT_BYTES * MAX_BATCH_PASSES) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let extra_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("undithered_extra_tables"),
            size: (EXTRA_BUF_U32S * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Upload static 64x64 Krita Blue Noise table once per slot to [0..4096)
        let bn_u32: Vec<u32> = KRITA_BLUE_NOISE_64.iter().map(|&v| v as u32).collect();
        self.queue.write_buffer(&extra_buf, 0, bytemuck::cast_slice(&bn_u32));

        self.ring[slot] = Some(GpuBuffers {
            pixel_cap: pixels,
            buf_src,
            buf_a: mk_storage("buf_a"),
            buf_b: mk_storage("buf_b"),
            buf_aux1: mk_storage("buf_aux1"),
            buf_aux2: mk_storage("buf_aux2"),
            staging,
            uniform_buf,
            extra_buf,
            last_src_fp: None,
            last_src_dims: (0, 0),
            last_dither_fp: None,
            last_duotone_fp: [None, None],
            bind_groups: HashMap::with_capacity(16),
        });
        true
    }
}

struct GpuManager {
    configured_backend: String, // "auto" | "gpu" | "software"
    configured_adapter: String, // "auto" or adapter name
    adapters: Vec<GpuAdapterInfo>,
    active: Option<ActiveGpu>,
    diagnostics: String,
    generation: u64,
    initialized: bool,
    recovery_attempted: bool,
}

impl GpuManager {
    fn new() -> Self {
        Self {
            configured_backend: "auto".into(),
            configured_adapter: "auto".into(),
            adapters: Vec::new(),
            active: None,
            diagnostics: String::new(),
            generation: 0,
            initialized: false,
            recovery_attempted: false,
        }
    }

    fn init_device(&mut self) {
        self.initialized = true;
        self.active = None;
        self.recovery_attempted = false;
        self.generation = self.generation.wrapping_add(1);

        let raw = enumerate_primary_adapters();
        let mut infos: Vec<GpuAdapterInfo> = raw
            .iter()
            .enumerate()
            .map(|(i, ad)| adapter_to_info(i, ad))
            .collect();

        if self.configured_backend == "software" || self.configured_backend == "cpu" {
            self.adapters = infos;
            self.diagnostics = "Software (CPU) compute selected in Preferences.".into();
            return;
        }

        let preferred = self.configured_adapter.clone();
        let pref_is_named = !preferred.is_empty() && !preferred.eq_ignore_ascii_case("auto");

        // Sort all adapters deterministically: preferred match -> Discrete -> Integrated -> Virtual -> Other
        // -> mature driver -> native API -> >=6 storage buffers.
        let mut order: Vec<usize> = (0..raw.len()).collect();
        order.sort_by(|&a, &b| {
            let ra = adapter_rank(&raw[a].get_info(), &raw[a].limits(), &preferred);
            let rb = adapter_rank(&raw[b].get_info(), &raw[b].limits(), &preferred);
            rb.cmp(&ra)
        });

        let mut init_errors: Vec<String> = Vec::new();
        let mut chosen_note = String::new();
        let mut pref_found = !pref_is_named;

        // Try EVERY ranked candidate until one initializes cleanly!
        // Never allow llvmpipe/software rasterizer unless explicitly selected by name.
        for &idx in &order {
            let info = raw[idx].get_info();
            let is_explicit = preferred_match_score(&info, &preferred) > 0;
            if is_explicit {
                pref_found = true;
            }
            if is_software_adapter(&info) && !is_explicit {
                continue;
            }
            match try_init_device_from_adapter(&raw[idx]) {
                Ok(st) => {
                    if pref_is_named && !is_explicit {
                        chosen_note = format!(
                            "Configured adapter '{}' unavailable; auto-selected {} ({}).",
                            preferred, st.adapter_name, st.api_name
                        );
                    }
                    let hw_n = infos.iter().filter(|a| a.is_hardware).count();
                    let drv_s = if st.driver_info.trim().is_empty() {
                        st.driver.trim().to_string()
                    } else {
                        st.driver_info.trim().to_string()
                    };
                    if chosen_note.is_empty() {
                        chosen_note = if drv_s.is_empty() {
                            format!("{} active ({} hardware GPU{} detected).", st.api_name, hw_n, if hw_n == 1 { "" } else { "s" })
                        } else {
                            format!("{} · {} ({} hardware GPU{} detected).", st.api_name, drv_s, hw_n, if hw_n == 1 { "" } else { "s" })
                        };
                    }
                    self.adapters = infos;
                    self.diagnostics = chosen_note;
                    self.active = Some(ActiveGpu::Direct(st));
                    return;
                }
                Err(err) => {
                    infos[idx].init_error = err.clone();
                    init_errors.push(format!("{} ({:?}): {}", info.name, info.backend, err));
                }
            }
        }

        // Thread-isolated OpenGL/GLES compute fallback when Vulkan/DX12/Metal found 0 working hardware GPUs!
        let (gl_client, gl_infos, gl_err) = spawn_gl_fallback_worker(preferred.clone(), infos.len());
        infos.extend(gl_infos);
        if let Some(cl) = gl_client {
            let drv_s = if cl.driver_info.trim().is_empty() {
                cl.driver.trim().to_string()
            } else {
                cl.driver_info.trim().to_string()
            };
            self.diagnostics = if drv_s.is_empty() {
                "Active via OpenGL/EGL compute fallback (Vulkan hardware GPU unavailable).".into()
            } else {
                format!("Active via OpenGL/EGL compute fallback ({drv_s}); Vulkan hardware GPU unavailable.")
            };
            self.adapters = infos;
            self.active = Some(ActiveGpu::GlWorker(cl));
            return;
        }
        if !gl_err.is_empty() {
            init_errors.push(gl_err);
        }
        if pref_is_named && !pref_found {
            init_errors.push(format!("saved adapter '{}' not found on this machine", preferred));
        }

        self.diagnostics = build_no_gpu_diagnostic(&infos, &init_errors);
        self.adapters = infos;
    }
}

static GPU_MGR: OnceLock<Mutex<GpuManager>> = OnceLock::new();

fn mgr() -> &'static Mutex<GpuManager> {
    GPU_MGR.get_or_init(|| Mutex::new(GpuManager::new()))
}

/// Configure active render backend (`"auto"` | `"gpu"` | `"software"`) and preferred GPU adapter live.
pub fn configure_gpu(backend: &str, adapter_name: &str) -> GpuStatusInfo {
    let mut g = mgr().lock().unwrap_or_else(|e| e.into_inner());
    let b = match backend.to_lowercase().as_str() {
        "cpu" | "software" => "software",
        "gpu" => "gpu",
        _ => "auto",
    }
    .to_string();
    let a = if adapter_name.trim().is_empty() {
        "auto".to_string()
    } else {
        adapter_name.trim().to_string()
    };
    if !g.initialized || g.configured_backend != b || g.configured_adapter != a {
        g.configured_backend = b;
        g.configured_adapter = a;
        g.init_device();
    }
    status_from_locked(&g)
}

/// Force a fresh re-scan of all GPU adapters & re-initialize the compute device cleanly.
pub fn rescan_gpu() -> GpuStatusInfo {
    let mut g = mgr().lock().unwrap_or_else(|e| e.into_inner());
    g.init_device();
    status_from_locked(&g)
}

/// Clone the single active direct Vulkan/DX12/Metal `wgpu::Device` & `wgpu::Queue` for reuse
/// by Advanced Glitch compute shaders (`crate::glitch::gpu`) so the entire app shares one GPU device.
pub fn clone_shared_device() -> Option<SharedGpuDevice> {
    let mut g = mgr().lock().unwrap_or_else(|e| e.into_inner());
    if !g.initialized {
        g.init_device();
    }
    if g.configured_backend == "software" || g.configured_backend == "cpu" {
        return None;
    }
    match g.active {
        Some(ActiveGpu::Direct(ref st)) if !st.device_lost.load(Ordering::Relaxed) => {
            Some(SharedGpuDevice {
                device: Arc::clone(&st.device),
                queue: Arc::clone(&st.queue),
                adapter_name: st.adapter_name.clone(),
                backend_name: st.api_name.clone(),
                limits: st.limits.clone(),
                generation: g.generation,
            })
        }
        _ => None,
    }
}

pub fn get_gpu_status() -> GpuStatusInfo {
    let mut g = mgr().lock().unwrap_or_else(|e| e.into_inner());
    if !g.initialized {
        g.init_device();
    }
    status_from_locked(&g)
}

pub fn is_gpu_active() -> bool {
    let mut g = mgr().lock().unwrap_or_else(|e| e.into_inner());
    if !g.initialized {
        g.init_device();
    }
    match g.active {
        Some(ActiveGpu::Direct(ref st)) => !st.device_lost.load(Ordering::Relaxed),
        Some(ActiveGpu::GlWorker(_)) => true,
        None => false,
    }
}

fn status_from_locked(g: &GpuManager) -> GpuStatusInfo {
    let (active_backend, active_adapter, active_api) = match g.active {
        Some(ref ag) => {
            let _ = ag.driver_summary();
            ("gpu".to_string(), ag.adapter_name().to_string(), ag.api_name().to_string())
        }
        None => ("software".to_string(), "CPU (Multi-Threaded Rayon)".to_string(), "CPU".to_string()),
    };
    GpuStatusInfo {
        configured_backend: g.configured_backend.clone(),
        configured_adapter: g.configured_adapter.clone(),
        active_backend,
        active_adapter,
        active_api,
        adapters: g.adapters.clone(),
        diagnostics: g.diagnostics.clone(),
    }
}

/// Execute a contiguous chain of GPU operations inside ONE GPU submission (1 upload -> N passes -> 1 readback).
/// Uses a VRAM-cached source buffer (`buf_src` + 64-bit source fingerprint) so repeated live edits on the
/// same image skip redundant PCIe uploads. Returns `None` if GPU is unavailable (caller runs CPU fallback).
pub fn run_gpu_batch(src_rgba: &[u8], w: u32, h: u32, ops: &[GpuOp]) -> Option<Vec<u8>> {
    if ops.is_empty() || w == 0 || h == 0 {
        return None;
    }
    let pixels = (w as usize).checked_mul(h as usize)?;
    if pixels < MIN_GPU_PIXELS || pixels > MAX_GPU_PIXELS || src_rgba.len() != pixels * 4 {
        return None;
    }
    let mut guard = mgr().lock().ok()?;
    if !guard.initialized {
        guard.init_device();
    }
    // Auto-recover ONCE if a prior Vulkan/DX12/Metal device-lost error occurred (e.g. laptop suspend/resume)
    if let Some(ActiveGpu::Direct(ref st)) = guard.active {
        if st.device_lost.load(Ordering::Relaxed) {
            if !guard.recovery_attempted {
                guard.init_device();
                guard.recovery_attempted = true;
            } else {
                guard.active = None;
                return None;
            }
        }
    }
    match guard.active.as_mut()? {
        ActiveGpu::Direct(st) => {
            let out = execute_gpu_batch_on_state(st, src_rgba, w, h, ops);
            if out.is_none() && st.device_lost.load(Ordering::Relaxed) {
                guard.diagnostics = "GPU device lost at runtime; switched safely to CPU fallback.".into();
            }
            out
        }
        ActiveGpu::GlWorker(cl) => {
            let (reply_tx, reply_rx) = mpsc::channel();
            if cl
                .tx
                .send(GlWorkerReq::RunBatch {
                    src_rgba: src_rgba.to_vec(),
                    w,
                    h,
                    ops: ops.to_vec(),
                    reply: reply_tx,
                })
                .is_err()
            {
                guard.active = None;
                return None;
            }
            reply_rx.recv().ok().flatten()
        }
    }
}

/// 2-slot pipelined GPU batch executor for multi-frame video export & timeline caching:
/// submits frame `i+1` onto ring slot `(i+1)%2` BEFORE polling/reading back slot `i%2`,
/// eliminating GPU idle bubbles between PCIe readbacks on all Vulkan/DX12/Metal GPUs.
pub fn run_gpu_batches_pipelined(
    frames: Vec<(Vec<u8>, u32, u32, Vec<GpuOp>)>,
) -> Vec<Option<Vec<u8>>> {
    if frames.is_empty() {
        return Vec::new();
    }
    if frames.len() == 1 {
        let (src, w, h, ops) = &frames[0];
        return vec![run_gpu_batch(src, *w, *h, ops)];
    }
    let mut results: Vec<Option<Vec<u8>>> = vec![None; frames.len()];
    let Ok(mut guard) = mgr().lock() else {
        return results;
    };
    if !guard.initialized {
        guard.init_device();
    }
    if let Some(ActiveGpu::Direct(ref st)) = guard.active {
        if st.device_lost.load(Ordering::Relaxed) {
            if !guard.recovery_attempted {
                guard.init_device();
                guard.recovery_attempted = true;
            } else {
                guard.active = None;
                return results;
            }
        }
    }
    match guard.active.as_mut() {
        Some(ActiveGpu::Direct(st)) => {
            let mut in_flight: Option<InFlightBatch> = None;
            let mut next_slot: usize = 0;

            for (idx, (src_rgba, w, h, ops)) in frames.iter().enumerate() {
                if st.device_lost.load(Ordering::Relaxed) {
                    break;
                }
                let pixels = (*w as usize).saturating_mul(*h as usize);
                // Keep 2-slot pipelining bounded by device buffer limits; for ultra-large >4K frames,
                // drain previous frame and reuse slot 0 to avoid doubling massive allocations.
                let use_single_slot = pixels > 8_847_360;
                if use_single_slot {
                    if let Some(prev) = in_flight.take() {
                        let fi = prev.frame_idx;
                        results[fi] = finish_gpu_batch_on_slot(st, prev);
                    }
                    results[idx] = execute_gpu_batch_on_state(st, src_rgba, *w, *h, ops);
                    continue;
                }

                let slot = next_slot;
                let submitted = submit_gpu_batch_on_slot(st, slot, src_rgba, *w, *h, ops);
                if let Some(prev) = in_flight.take() {
                    let fi = prev.frame_idx;
                    results[fi] = finish_gpu_batch_on_slot(st, prev);
                }
                if let Some((byte_len, sub_idx, rx)) = submitted {
                    in_flight = Some(InFlightBatch {
                        frame_idx: idx,
                        slot,
                        byte_len,
                        sub_idx,
                        rx,
                    });
                    next_slot = 1 - next_slot;
                }
            }
            if let Some(last) = in_flight.take() {
                let fi = last.frame_idx;
                results[fi] = finish_gpu_batch_on_slot(st, last);
            }
            if st.device_lost.load(Ordering::Relaxed) {
                guard.diagnostics = "GPU device lost at runtime; switched safely to CPU fallback.".into();
            }
        }
        Some(ActiveGpu::GlWorker(cl)) => {
            for (idx, (src_rgba, w, h, ops)) in frames.into_iter().enumerate() {
                let (reply_tx, reply_rx) = mpsc::channel();
                if cl
                    .tx
                    .send(GlWorkerReq::RunBatch {
                        src_rgba,
                        w,
                        h,
                        ops,
                        reply: reply_tx,
                    })
                    .is_err()
                {
                    guard.active = None;
                    break;
                }
                results[idx] = reply_rx.recv().ok().flatten();
            }
        }
        None => {}
    }
    results
}

struct InFlightBatch {
    frame_idx: usize,
    slot: usize,
    byte_len: u64,
    sub_idx: wgpu::SubmissionIndex,
    rx: mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
}

fn execute_gpu_batch_on_state(
    st: &mut GpuDeviceState,
    src_rgba: &[u8],
    w: u32,
    h: u32,
    ops: &[GpuOp],
) -> Option<Vec<u8>> {
    let (byte_len, sub_idx, rx) = submit_gpu_batch_on_slot(st, 0, src_rgba, w, h, ops)?;
    finish_gpu_batch_on_slot(
        st,
        InFlightBatch {
            frame_idx: 0,
            slot: 0,
            byte_len,
            sub_idx,
            rx,
        },
    )
}

fn finish_gpu_batch_on_slot(st: &mut GpuDeviceState, batch: InFlightBatch) -> Option<Vec<u8>> {
    st.device.poll(wgpu::Maintain::WaitForSubmissionIndex(batch.sub_idx));
    let map_res = match batch.rx.try_recv() {
        Ok(r) => r,
        Err(mpsc::TryRecvError::Empty) => {
            st.device.poll(wgpu::Maintain::Wait);
            batch.rx.recv().ok()?
        }
        Err(mpsc::TryRecvError::Disconnected) => return None,
    };
    if map_res.is_err() {
        st.device_lost.store(true, Ordering::Relaxed);
        return None;
    }
    let bufs = st.ring[batch.slot].as_ref()?;
    let slice = bufs.staging.slice(0..batch.byte_len);
    let data = slice.get_mapped_range();
    let out = data.to_vec();
    drop(data);
    bufs.staging.unmap();
    Some(out)
}

fn submit_gpu_batch_on_slot(
    st: &mut GpuDeviceState,
    slot: usize,
    src_rgba: &[u8],
    w: u32,
    h: u32,
    ops: &[GpuOp],
) -> Option<(u64, wgpu::SubmissionIndex, mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>)> {
    if ops.is_empty() || w == 0 || h == 0 {
        return None;
    }
    let pixels = (w as usize).checked_mul(h as usize)?;
    if pixels < MIN_GPU_PIXELS || pixels > MAX_GPU_PIXELS || src_rgba.len() != pixels * 4 {
        return None;
    }
    if !st.ensure_slot_buffers(slot, pixels) {
        return None;
    }

    // Validate per-batch extra_buf resource budgets BEFORE mutating GPU buffers
    let mut seen_dither = false;
    let mut duotone_count = 0usize;
    let mut seen_shake_extra = false;
    let mut dither_upload: Option<(u64, &[u32], &[u32], &[u32])> = None;
    let mut duotone_uploads: [Option<(u64, &[u32])>; 2] = [None, None];
    let mut shake_extra_upload: Option<Vec<u32>> = None;

    for op in ops {
        match op {
            GpuOp::DitherOrdered {
                lut_packed,
                palette_rgba,
                palette_work,
                ..
            } => {
                if seen_dither
                    || lut_packed.len() > 8192
                    || palette_rgba.len() > 256
                    || palette_work.len() > 768
                {
                    return None;
                }
                seen_dither = true;
                let fp = slice_u32_fingerprint(lut_packed, palette_rgba, palette_work);
                dither_upload = Some((fp, lut_packed.as_slice(), palette_rgba.as_slice(), palette_work.as_slice()));
            }
            GpuOp::DuotoneMap { lut_linear_bits, .. } => {
                if duotone_count >= 2 || lut_linear_bits.len() != 3072 {
                    return None;
                }
                let fp = slice_u32_fingerprint(lut_linear_bits, &[], &[]);
                duotone_uploads[duotone_count] = Some((fp, lut_linear_bits.as_slice()));
                duotone_count += 1;
            }
            GpuOp::ScreenShake {
                is_identity,
                blur_samples,
                rolling_shutter,
                ..
            } => {
                if !*is_identity && (*blur_samples > 1 || *rolling_shutter > 1e-4) {
                    if seen_shake_extra {
                        return None;
                    }
                    seen_shake_extra = true;
                }
            }
            _ => {}
        }
    }

    // Pre-build uniform slots & pass dispatch list
    let mut uniforms: Vec<GpuParams> = Vec::with_capacity(ops.len() * 4);
    enum PassKind {
        ColorGrade,
        Vignette,
        Chromatic,
        Crt,
        Sobel,
        Pixelate,
        FilmGrain,
        BloomExtract,
        BlurH,
        BlurV,
        BloomCombine,
        GlareStreaks,
        GlareSunBeams,
        GlareGhosts,
        SharpenCombine,
        DitherOrdered,
        BlackwallMask,
        BlackwallComposite,
        LayerBlend,
        Transform,
        DuotoneMap,
        VhsDisplace,
        VhsComposite,
        ChromaPrep,
        ChromaBlurH,
        ChromaBlurV,
        ChromaCombine,
        GlitchSlice,
        ScreenShake,
        BitPlaneXor,
        JpegDct,
    }
    // Bind group wiring variants: (kind, src_id, dst_id, aux_id, u_slot, disp_w, disp_h)
    let mut passes: Vec<(PassKind, u8, u8, u8, u32, u32, u32)> = Vec::with_capacity(ops.len() * 4);
    let mut cur: u8 = 0; // 0 = buf_a, 1 = buf_b
    let mut duotone_slot_idx: u32 = 0;

    let push_pass_dim = |uniforms: &mut Vec<GpuParams>,
                         passes: &mut Vec<(PassKind, u8, u8, u8, u32, u32, u32)>,
                         kind: PassKind,
                         src_id: u8,
                         dst_id: u8,
                         aux_id: u8,
                         p: GpuParams,
                         dw: u32,
                         dh: u32| -> bool {
        if uniforms.len() >= MAX_BATCH_PASSES {
            return false;
        }
        let u_slot = uniforms.len() as u32;
        uniforms.push(p);
        passes.push((kind, src_id, dst_id, aux_id, u_slot, dw, dh));
        true
    };
    let push_pass = |uniforms: &mut Vec<GpuParams>,
                     passes: &mut Vec<(PassKind, u8, u8, u8, u32, u32, u32)>,
                     kind: PassKind,
                     src_id: u8,
                     dst_id: u8,
                     aux_id: u8,
                     p: GpuParams| -> bool {
        push_pass_dim(uniforms, passes, kind, src_id, dst_id, aux_id, p, w, h)
    };
    let push_identity_blend = |uniforms: &mut Vec<GpuParams>,
                               passes: &mut Vec<(PassKind, u8, u8, u8, u32, u32, u32)>,
                               cur: &mut u8,
                               opacity: f32,
                               blend: u32| -> bool {
        if opacity >= 0.999 && blend == 0 {
            return true;
        }
        let nxt = 1 - *cur;
        let p = GpuParams {
            u0: [w, h, 0, blend],
            f0: [opacity, 0.0, 0.0, 0.0],
            ..Default::default()
        };
        if !push_pass(uniforms, passes, PassKind::LayerBlend, *cur, nxt, *cur, p) {
            return false;
        }
        *cur = nxt;
        true
    };

    for op in ops {
        let nxt = 1 - cur;
        match op {
            GpuOp::ColorGrade {
                opacity, blend, exposure, brightness, contrast, gamma,
                saturation, hue_shift, temperature, tint, vibrance,
                black_point, white_point, shadows, highlights, posterize,
            } => {
                let p = GpuParams {
                    u0: [w, h, *posterize, *blend],
                    u1: [0; 4],
                    f0: [*opacity, *exposure, *brightness, *contrast],
                    f1: [*gamma, *saturation, *hue_shift, *temperature],
                    f2: [*tint, *vibrance, *black_point, *white_point],
                    f3: [*shadows, *highlights, 0.0, 0.0],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::ColorGrade, cur, nxt, 2, p) {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::Vignette { opacity, blend, strength, feather, roundness, center_x, center_y, radius } => {
                let p = GpuParams {
                    u0: [w, h, 0, *blend],
                    f0: [*opacity, *strength, *feather, *roundness],
                    f1: [*center_x, *center_y, *radius, 0.0],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::Vignette, cur, nxt, 2, p) {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::Chromatic { opacity, blend, amount, green_offset, angle_deg, center_x, center_y, mode, border } => {
                let p = GpuParams {
                    u0: [w, h, *mode, *blend],
                    u1: [*border, 0, 0, 0],
                    f0: [*opacity, *amount, *green_offset, angle_deg.to_radians()],
                    f1: [*center_x, *center_y, 0.0, 0.0],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::Chromatic, cur, nxt, 2, p) {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::Crt {
                opacity, blend, scanlines, pitch, curvature, bloom,
                mask_type, mask_strength, mask_pitch, beam_width,
                conv_x, conv_y, corner_radius, vignette, phase_turns,
            } => {
                let has_bloom = *bloom > 0.02;
                let needs_post_blend = has_bloom && (*opacity < 0.999 || *blend != 0);
                let crt_op = if has_bloom { 1.0 } else { *opacity };
                let crt_bl = if has_bloom { 0 } else { *blend };
                let p = GpuParams {
                    u0: [w, h, *mask_type, crt_bl],
                    f0: [crt_op, *scanlines, *pitch, *curvature],
                    f1: [*mask_strength, *mask_pitch, *beam_width, *conv_x],
                    f2: [*conv_y, *corner_radius, *vignette, *phase_turns],
                    ..Default::default()
                };
                // Note: `cur` stays untouched as pre-CRT original while CRT writes to `nxt`!
                if !push_pass(&mut uniforms, &mut passes, PassKind::Crt, cur, nxt, 2, p) {
                    return None;
                }
                if !has_bloom {
                    cur = nxt;
                } else {
                    let half_b = w >= 512 && h >= 512;
                    let (bw, bh, bsig) = if half_b {
                        (((w + 1) / 2).max(2), ((h + 1) / 2).max(2), 3.0f32)
                    } else {
                        (w, h, 6.0f32)
                    };
                    let ext_p = GpuParams {
                        u0: [bw, bh, 0, 0], // MaxChannel, Preserve
                        u1: [w, h, 0, 0],
                        f0: [1.0, 0.30, 0.25, 0.0],
                        ..Default::default()
                    };
                    let bh_p = GpuParams { u0: [bw, bh, 0, 0], f0: [1.0, bsig, 0.0, 0.0], ..Default::default() };
                    let bv_p = GpuParams { u0: [bw, bh, 0, 0], f0: [1.0, bsig, 0.0, 0.0], ..Default::default() };
                    if needs_post_blend {
                        // Combine CRT(`nxt`) + Glow(`aux1`) -> `aux2`, then blend against pristine pre-CRT(`cur`) -> `nxt`!
                        let cb_p = GpuParams {
                            u0: [w, h, 0, 0],
                            u1: [0, 0, bw, bh],
                            f0: [1.0, *bloom, 1.0, 0.0],
                            ..Default::default()
                        };
                        let bl_p = GpuParams {
                            u0: [w, h, 0, *blend],
                            f0: [*opacity, 0.0, 0.0, 0.0],
                            ..Default::default()
                        };
                        if !push_pass_dim(&mut uniforms, &mut passes, PassKind::BloomExtract, nxt, 2, 3, ext_p, bw, bh)
                            || !push_pass_dim(&mut uniforms, &mut passes, PassKind::BlurH, 2, 3, 2, bh_p, bw, bh)
                            || !push_pass_dim(&mut uniforms, &mut passes, PassKind::BlurV, 3, 2, 3, bv_p, bw, bh)
                            || !push_pass(&mut uniforms, &mut passes, PassKind::BloomCombine, nxt, 3, 2, cb_p)
                            || !push_pass(&mut uniforms, &mut passes, PassKind::LayerBlend, cur, nxt, 3, bl_p)
                        {
                            return None;
                        }
                        cur = nxt;
                    } else {
                        let cb_p = GpuParams {
                            u0: [w, h, 0, 0],
                            u1: [0, 0, bw, bh],
                            f0: [1.0, *bloom, 1.0, 0.0],
                            ..Default::default()
                        };
                        if !push_pass_dim(&mut uniforms, &mut passes, PassKind::BloomExtract, nxt, 2, 3, ext_p, bw, bh)
                            || !push_pass_dim(&mut uniforms, &mut passes, PassKind::BlurH, 2, 3, 2, bh_p, bw, bh)
                            || !push_pass_dim(&mut uniforms, &mut passes, PassKind::BlurV, 3, 2, 3, bv_p, bw, bh)
                            || !push_pass(&mut uniforms, &mut passes, PassKind::BloomCombine, nxt, cur, 2, cb_p)
                        {
                            return None;
                        }
                        // Result was written into `cur`, so `cur` stays `cur`!
                    }
                }
            }
            GpuOp::Bloom {
                opacity, blend, threshold, knee, intensity, radius, wide_weight,
                exposure_ev, threshold_mode, tonemap, alpha_policy, glow_only,
                glare_mode, extract_mode, composite_mode, tint, source_gain,
                highlight_limit, fog_tail, streak_count, streak_angle_rad,
                streak_length, streak_decay, halation_spread,
                center_x, center_y, ghost_count, chroma_spread,
            } => {
                if *intensity <= 1e-6 && exposure_ev.abs() <= 1e-5 && !*glow_only && *alpha_policy == 0 {
                    if !push_identity_blend(&mut uniforms, &mut passes, &mut cur, *opacity, *blend) {
                        return None;
                    }
                    continue;
                }
                let res_scale = (h as f32 / 1080.0).clamp(0.25, 4.0);
                let eff_sigma = match *glare_mode {
                    1 => (radius * res_scale * (1.0 + fog_tail * 0.85)).clamp(0.8, 28.0),
                    4 => (halation_spread * res_scale).clamp(1.0, 28.0),
                    5 => (radius * res_scale * (0.45 + wide_weight * 0.95)).clamp(0.5, 22.0),
                    7 => (radius * res_scale * 0.45).clamp(1.0, 14.0),
                    _ => (radius * res_scale * (0.85 + wide_weight * 1.15)).clamp(0.5, 24.0),
                };
                let half_b = w >= 512 && h >= 512 && (eff_sigma >= 2.2 || matches!(*glare_mode, 2 | 3 | 6 | 7 | 8));
                let (bw, bh, bsig) = if half_b {
                    (((w + 1) / 2).max(2), ((h + 1) / 2).max(2), eff_sigma * 0.5)
                } else {
                    (w, h, eff_sigma)
                };
                let ext_p = GpuParams {
                    u0: [bw, bh, *threshold_mode, *alpha_policy],
                    u1: [w, h, *extract_mode, 0],
                    f0: [1.0, *threshold, *knee, *source_gain],
                    f1: [*highlight_limit, 0.0, 0.0, 0.0],
                    ..Default::default()
                };
                let combine_tint = if *glare_mode == 4 {
                    [tint[0] * 1.25, tint[1] * 0.45, tint[2] * 0.14]
                } else {
                    *tint
                };
                let cb_p = GpuParams {
                    u0: [w, h, *tonemap, *blend],
                    u1: [*alpha_policy, (if *glow_only { 1 } else { 0 }) | ((*composite_mode & 3) << 1), bw, bh],
                    f0: [*opacity, *intensity, 2.0f32.powf(*exposure_ev), 0.0],
                    f1: [combine_tint[0], combine_tint[1], combine_tint[2], 0.0],
                    ..Default::default()
                };
                if matches!(*glare_mode, 2 | 3 | 8) {
                    let s_len = (streak_length * res_scale * if half_b { 0.5 } else { 1.0 }).clamp(2.0, 120.0);
                    let unidir = if *glare_mode == 3 { 1u32 } else { 0u32 };
                    let s_cnt = if *glare_mode == 8 { 2u32 } else { *streak_count };
                    let st_p = GpuParams {
                        u0: [bw, bh, s_cnt, unidir],
                        f0: [*chroma_spread, *streak_angle_rad, s_len, *streak_decay],
                        ..Default::default()
                    };
                    if !push_pass_dim(&mut uniforms, &mut passes, PassKind::BloomExtract, cur, 2, 3, ext_p, bw, bh)
                        || !push_pass_dim(&mut uniforms, &mut passes, PassKind::GlareStreaks, 2, 3, 2, st_p, bw, bh)
                        || !push_pass(&mut uniforms, &mut passes, PassKind::BloomCombine, cur, nxt, 3, cb_p)
                    {
                        return None;
                    }
                } else if *glare_mode == 6 {
                    // Radial Light Shafts (sun_beams)
                    let sb_p = GpuParams {
                        u0: [bw, bh, 0, 0],
                        f0: [*center_x, *center_y, *streak_length, *streak_decay],
                        ..Default::default()
                    };
                    if !push_pass_dim(&mut uniforms, &mut passes, PassKind::BloomExtract, cur, 2, 3, ext_p, bw, bh)
                        || !push_pass_dim(&mut uniforms, &mut passes, PassKind::GlareSunBeams, 2, 3, 2, sb_p, bw, bh)
                        || !push_pass(&mut uniforms, &mut passes, PassKind::BloomCombine, cur, nxt, 3, cb_p)
                    {
                        return None;
                    }
                } else if *glare_mode == 7 {
                    // Reflected Lens Ghosts (ghosts)
                    let bh_p = GpuParams { u0: [bw, bh, 0, 0], f0: [1.0, bsig, 0.0, 0.0], ..Default::default() };
                    let bv_p = GpuParams { u0: [bw, bh, 0, 0], f0: [1.0, bsig, 0.0, 0.0], ..Default::default() };
                    let gh_p = GpuParams {
                        u0: [bw, bh, *ghost_count, 0],
                        f0: [*center_x, *center_y, *chroma_spread, 0.0],
                        ..Default::default()
                    };
                    if !push_pass_dim(&mut uniforms, &mut passes, PassKind::BloomExtract, cur, 2, 3, ext_p, bw, bh)
                        || !push_pass_dim(&mut uniforms, &mut passes, PassKind::BlurH, 2, 3, 2, bh_p, bw, bh)
                        || !push_pass_dim(&mut uniforms, &mut passes, PassKind::BlurV, 3, 2, 3, bv_p, bw, bh)
                        || !push_pass_dim(&mut uniforms, &mut passes, PassKind::GlareGhosts, 2, 3, 2, gh_p, bw, bh)
                        || !push_pass(&mut uniforms, &mut passes, PassKind::BloomCombine, cur, nxt, 3, cb_p)
                    {
                        return None;
                    }
                } else {
                    let bh_p = GpuParams { u0: [bw, bh, 0, 0], f0: [1.0, bsig, 0.0, 0.0], ..Default::default() };
                    let bv_p = GpuParams { u0: [bw, bh, 0, 0], f0: [1.0, bsig, 0.0, 0.0], ..Default::default() };
                    if !push_pass_dim(&mut uniforms, &mut passes, PassKind::BloomExtract, cur, 2, 3, ext_p, bw, bh)
                        || !push_pass_dim(&mut uniforms, &mut passes, PassKind::BlurH, 2, 3, 2, bh_p, bw, bh)
                        || !push_pass_dim(&mut uniforms, &mut passes, PassKind::BlurV, 3, 2, 3, bv_p, bw, bh)
                        || !push_pass(&mut uniforms, &mut passes, PassKind::BloomCombine, cur, nxt, 2, cb_p)
                    {
                        return None;
                    }
                }
                cur = nxt;
            }
            GpuOp::Sharpen { opacity, blend, amount, radius, threshold, halo_limit, luma_only } => {
                let bh_p = GpuParams { u0: [w, h, 0, 0], f0: [1.0, *radius, 0.0, 0.0], ..Default::default() };
                let bv_p = GpuParams { u0: [w, h, 0, 0], f0: [1.0, *radius, 0.0, 0.0], ..Default::default() };
                let sh_p = GpuParams {
                    u0: [w, h, if *luma_only { 1 } else { 0 }, *blend],
                    f0: [*opacity, *amount, *threshold, *halo_limit],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::BlurH, cur, 3, 2, bh_p)
                    || !push_pass(&mut uniforms, &mut passes, PassKind::BlurV, 3, 2, 3, bv_p)
                    || !push_pass(&mut uniforms, &mut passes, PassKind::SharpenCombine, cur, nxt, 2, sh_p)
                {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::Blur { opacity, blend, radius_x, radius_y, is_box } => {
                let flags = if *is_box { 1 } else { 0 };
                let bh_p = GpuParams { u0: [w, h, flags, 0], f0: [1.0, *radius_x, 0.0, 0.0], ..Default::default() };
                let bv_p = GpuParams { u0: [w, h, flags, *blend], f0: [*opacity, *radius_y, 1.0, 0.0], ..Default::default() };
                if !push_pass(&mut uniforms, &mut passes, PassKind::BlurH, cur, 2, 3, bh_p)
                    || !push_pass(&mut uniforms, &mut passes, PassKind::BlurV, 2, nxt, cur, bv_p)
                {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::Sobel { opacity, blend, strength, threshold, pre_blur, operator, display, invert } => {
                let src_for_sobel = if *pre_blur >= 0.25 {
                    let bh_p = GpuParams { u0: [w, h, 0, 0], f0: [1.0, *pre_blur, 0.0, 0.0], ..Default::default() };
                    let bv_p = GpuParams { u0: [w, h, 0, 0], f0: [1.0, *pre_blur, 0.0, 0.0], ..Default::default() };
                    if !push_pass(&mut uniforms, &mut passes, PassKind::BlurH, cur, 3, 2, bh_p)
                        || !push_pass(&mut uniforms, &mut passes, PassKind::BlurV, 3, 2, 3, bv_p)
                    {
                        return None;
                    }
                    2u8
                } else {
                    cur
                };
                let sp = GpuParams {
                    u0: [w, h, *operator, *blend],
                    u1: [*display, if *invert { 1 } else { 0 }, 0, 0],
                    f0: [*opacity, *strength, *threshold, 0.0],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::Sobel, src_for_sobel, nxt, cur, sp) {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::FilmGrain { opacity, blend, amount, size_px, chroma_mix, shadow_protect, seed } => {
                let p = GpuParams {
                    u0: [w, h, 0, *blend],
                    u1: [*seed as u32, (*seed >> 32) as u32, 0, 0],
                    f0: [*opacity, *amount, *size_px, *chroma_mix],
                    f1: [*shadow_protect, 0.0, 0.0, 0.0],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::FilmGrain, cur, nxt, 2, p) {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::Pixelate { opacity, blend, cell_w, cell_h, grid_outline, shape } => {
                let p = GpuParams {
                    u0: [w, h, *shape, *blend],
                    u1: [*cell_w, *cell_h, 0, 0],
                    f0: [*opacity, *grid_outline, 0.0, 0.0],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::Pixelate, cur, nxt, 2, p) {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::DitherOrdered {
                opacity, blend, algo_code, pixel_scale, spread, threshold_bias,
                pattern_scale, offset_x, offset_y, invert, frame_idx, temporal_mode,
                seed, halftone_cell, halftone_angle, halftone_shape, halftone_aspect, halftone_dot_gain,
                krita_color_mode, color_space, exact_quant, channel_decorrelate, noise_jitter, pal_len, ..
            } => {
                let packed_flags = (*temporal_mode & 3)
                    | ((if *invert { 1 } else { 0 }) << 2)
                    | ((*halftone_shape & 7) << 3)
                    | ((*krita_color_mode & 3) << 6)
                    | ((*color_space & 7) << 8)
                    | ((if *exact_quant { 1 } else { 0 }) << 11)
                    | ((if *channel_decorrelate { 1 } else { 0 }) << 12)
                    | ((*pal_len & 511) << 16);
                let s_lo = *seed as u32;
                let p = GpuParams {
                    u0: [w, h, *algo_code, *blend],
                    u1: [*pixel_scale, *pattern_scale, *frame_idx, packed_flags],
                    f0: [*opacity, *spread, *threshold_bias, *offset_x as f32],
                    f1: [*offset_y as f32, *halftone_cell, halftone_angle.to_radians(), *halftone_aspect],
                    f2: [
                        *halftone_dot_gain,
                        *noise_jitter,
                        (s_lo & 0xFFFF) as f32,
                        ((s_lo >> 16) & 0xFFFF) as f32,
                    ],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::DitherOrdered, cur, nxt, 2, p) {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::Blackwall { opacity, blend, params: bw } => {
                if bw.intensity <= 1e-4 {
                    if !push_identity_blend(&mut uniforms, &mut passes, &mut cur, *opacity, *blend) {
                        return None;
                    }
                    continue;
                }
                let sc = (w as f32 / 1920.0).clamp(0.45, 2.5);
                // Quarter-res smooth subject mask at >=720p keeps aux_buf L2-resident across all GPUs
                // while preserving identical effective full-res Gaussian blur radius (12px at 1080p)!
                let use_qtr = w >= 1280 || h >= 720;
                let (mw, mh, bsig) = if use_qtr {
                    ((w / 4).max(1), (h / 4).max(1), (3.0 * sc).clamp(1.5, 6.0))
                } else {
                    ((w / 2).max(1), (h / 2).max(1), (6.0 * sc).clamp(2.0, 10.0))
                };
                let mask_p = GpuParams {
                    u0: [mw, mh, bw.target_mode as u32, 0],
                    u1: [w, h, bw.seed, 0],
                    f0: [bw.subject_x, bw.subject_y, bw.subject_radius, bw.edge_sensitivity],
                    ..Default::default()
                };
                // u0.z = 2 => linear mask blur (skips redundant sRGB<->linear pow() calls!)
                let bh_p = GpuParams { u0: [mw, mh, 2, 0], f0: [1.0, bsig, 0.0, 0.0], ..Default::default() };
                let bv_p = GpuParams { u0: [mw, mh, 2, 0], f0: [1.0, bsig, 0.0, 0.0], ..Default::default() };
                let comp_p = GpuParams {
                    u0: [w, h, bw.step_idx, *blend],
                    u1: [mw, mh, bw.seed, 0],
                    f0: [*opacity, bw.intensity, bw.prism_dispersion, bw.prism_curl],
                    f1: [bw.side_tear, bw.border_breach, bw.border_depth, bw.magenta_surge],
                    f2: [bw.side_pillars, bw.subject_corrupt, bw.subject_char, bw.firewall_spires],
                    f3: [bw.plasma_fire, bw.beam_strike, bw.block_scale, bw.time_sec],
                    f4: [bw.subject_x, bw.subject_y, bw.subject_radius, 0.0],
                    ..Default::default()
                };
                if !push_pass_dim(&mut uniforms, &mut passes, PassKind::BlackwallMask, cur, 2, 3, mask_p, mw, mh)
                    || !push_pass_dim(&mut uniforms, &mut passes, PassKind::BlurH, 2, 3, 2, bh_p, mw, mh)
                    || !push_pass_dim(&mut uniforms, &mut passes, PassKind::BlurV, 3, 2, 3, bv_p, mw, mh)
                    || !push_pass(&mut uniforms, &mut passes, PassKind::BlackwallComposite, cur, nxt, 2, comp_p)
                {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::Transform {
                opacity, blend, sx_m, sy_m, rotation_deg, pan_x, pan_y,
                flip_h, flip_v, crop_l, crop_r, crop_t, crop_b, filter, border, is_identity,
            } => {
                if *is_identity {
                    if !push_identity_blend(&mut uniforms, &mut passes, &mut cur, *opacity, *blend) {
                        return None;
                    }
                    continue;
                }
                let inv_sx = (if *flip_h { -1.0f32 } else { 1.0f32 }) / sx_m.max(1e-4);
                let inv_sy = (if *flip_v { -1.0f32 } else { 1.0f32 }) / sy_m.max(1e-4);
                let (sr, cr_a) = (-rotation_deg.to_radians()).sin_cos();
                let fw = w as f32;
                let fh = h as f32;
                let x_min = (fw * *crop_l) as u32;
                let x_max = (fw * (1.0 - *crop_r)) as u32;
                let y_min = (fh * *crop_t) as u32;
                let y_max = (fh * (1.0 - *crop_b)) as u32;
                let p = GpuParams {
                    u0: [w, h, (*filter & 3) | ((*border & 7) << 2), *blend],
                    u1: [x_min, x_max, y_min, y_max],
                    f0: [*opacity, inv_sx, inv_sy, sr],
                    f1: [cr_a, *pan_x, *pan_y, 0.0],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::Transform, cur, nxt, 2, p) {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::DuotoneMap { opacity, blend, contrast, invert, dither_mix, guide_source, .. } => {
                let dslot = duotone_slot_idx;
                duotone_slot_idx += 1;
                let p = GpuParams {
                    u0: [w, h, (*guide_source & 7) | ((if *invert { 1 } else { 0 }) << 3) | ((dslot & 1) << 4), *blend],
                    f0: [*opacity, *contrast, *dither_mix, 0.0],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::DuotoneMap, cur, nxt, 2, p) {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::VhsWarp {
                opacity, blend, wave_amp, wave_freq, tracking, chroma_bleed, chroma_blur,
                magnetic_decay, luma_soften, print_through, ghost_shift, head_switch,
                dropouts, band_speed, top_flagging, scanline_jitter, mold_bursts, head_clog,
                stray_magnet, magnet_hz, flecks, color_loss, rgb_split, rolling_lines,
                ripple_smear, damaged_tape, bad_tracking, warped_distortion, gaussian_lines,
                frame_jitter, severe_rgb_bars, seed, time_sec, is_identity,
            } => {
                if *is_identity {
                    if !push_identity_blend(&mut uniforms, &mut passes, &mut cur, *opacity, *blend) {
                        return None;
                    }
                    continue;
                }
                let t = *time_sec;
                let wf = w as f32;
                let hf = h as f32;
                let res_scale = (wf / 640.0).clamp(0.4, 3.0);
                let track_pos = (t * *band_speed).rem_euclid(1.0) * hf;
                let track_pos2 = (t * *band_speed * -0.53 + 0.61).rem_euclid(1.0) * hf;
                let phase = t * 4.4;
                let frame_idx_24 = (t * 24.0).floor() as i64;
                let frame_salt = *seed ^ (frame_idx_24 as u64).wrapping_mul(0xBF58_476D);

                let (fj_dx, fj_dy, fj_field_dx) = if *frame_jitter > 1e-4 {
                    let jf = (t * 30.0).floor() as i32;
                    let hop_y = (krita_noise_2d(jf, 19, *seed ^ 0xF177) * 2.0 - 1.0) * 18.0 * *frame_jitter * res_scale;
                    let hop_x = (krita_noise_2d(jf, 53, *seed ^ 0xF178) * 2.0 - 1.0) * 12.0 * *frame_jitter * res_scale;
                    let field_x = (krita_noise_2d(jf, 97, *seed ^ 0xF179) * 2.0 - 1.0) * 5.0 * *frame_jitter * res_scale;
                    (hop_x, hop_y, field_x)
                } else {
                    (0.0, 0.0, 0.0)
                };
                let smear_h = (hf * (0.16 + 0.14 * *ripple_smear)).max(12.0);
                let smear_top = ((t * 0.26).rem_euclid(1.0) * (hf + smear_h) - smear_h * 0.85)
                    .clamp(0.0, (hf - smear_h * 0.5).max(0.0));
                let roll_line_y0 = (t * 0.34 + 0.30).rem_euclid(1.0) * hf;
                let roll_line_y1 = (t * 0.34 + 0.54).rem_euclid(1.0) * hf;
                let roll_line_y2 = (t * 0.21 + 0.78).rem_euclid(1.0) * hf;
                let color_loss_global = if *color_loss > 1e-4 {
                    let pulse = 0.5 + 0.5 * (t * 5.5 + (*seed % 11) as f32).sin();
                    let drop_gate = if krita_noise_2d(frame_idx_24 as i32, 7, *seed ^ 0xC010) < *color_loss * 0.72 {
                        1.0
                    } else {
                        pulse * 0.85
                    };
                    (*color_loss * (0.65 + 0.35 * drop_gate)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let rgb_bar_center = (0.58 + 0.06 * (t * 1.4).sin()) * hf;
                let rgb_bar_h = (hf * (0.042 + 0.025 * *severe_rgb_bars)).max(6.0);
                let mag_wave = if *stray_magnet > 1e-4 {
                    let s = 0.5 + 0.5 * (std::f32::consts::TAU * t * *magnet_hz + (*seed % 31) as f32 * 0.2).sin();
                    s * s * s.sqrt() * *stray_magnet
                } else {
                    0.0
                };
                let clog_env = if *head_clog > 1e-4 {
                    let cycle = (t / 3.2 + 0.62 + (*seed % 19) as f32 * 0.012).rem_euclid(1.0);
                    let ramp = if cycle < 0.88 {
                        (cycle / 0.88).powf(2.2)
                    } else {
                        (1.0 - (cycle - 0.88) / 0.12).max(0.0) * 0.15
                    };
                    ramp * *head_clog
                } else {
                    0.0
                };
                let eff_decay = (*magnetic_decay + mag_wave * 0.55).clamp(0.0, 1.0);
                let eff_chroma_r = ((*chroma_blur * res_scale) * (0.45 + 0.55 * eff_decay.max(0.4))).round().clamp(0.0, 48.0) as u32;
                let eff_chroma_shift = (*chroma_bleed * res_scale).round() as i32;
                let eff_luma_r = ((*luma_soften * 2.5 + clog_env * 6.0 + *damaged_tape * 2.2) * res_scale).round().clamp(0.0, 32.0) as u32;
                let ghost_dx = (*ghost_shift * res_scale).round() as i32;
                let eff_jitter = (*scanline_jitter + mag_wave * 3.2 + *damaged_tape * 2.5) * res_scale;
                let clog_darken = 1.0 - clog_env * 0.34;
                let black_floor = eff_decay * 0.068;
                let white_ceil = 1.0 - eff_decay * 0.085;
                let base_chroma_sat = (1.0 - eff_decay * 0.42 - mag_wave * 0.35 - *damaged_tape * 0.35).clamp(0.12, 1.0);
                let eff_rgb_split = *rgb_split * res_scale;
                let luma_mix = (*luma_soften * 0.55 + clog_env * 0.75 + *damaged_tape * 0.35).clamp(0.0, 0.92);
                let hpf_rad = (3.0 * res_scale).round().clamp(2.0, 16.0) as u32;

                let disp_p = GpuParams {
                    u0: [w, h, (*seed % 19) as u32, (t * 30.0).floor() as i32 as u32],
                    u1: [*seed as u32, frame_salt as u32, (frame_salt >> 32) as u32, (*seed >> 32) as u32],
                    f0: [t, res_scale, *wave_amp * res_scale, *wave_freq],
                    f1: [phase, fj_dx, fj_dy, fj_field_dx],
                    f2: [*ripple_smear, smear_top, smear_h, *warped_distortion],
                    f3: [*top_flagging, eff_jitter, *head_switch, *bad_tracking],
                    f4: [*tracking, track_pos, track_pos2, *damaged_tape],
                    f5: [*severe_rgb_bars, eff_rgb_split, *frame_jitter, mag_wave],
                    ..Default::default()
                };
                let comp_p = GpuParams {
                    u0: [w, h, (eff_luma_r & 255) | ((eff_chroma_r & 255) << 8) | ((hpf_rad & 255) << 16), *blend],
                    u1: [frame_salt as u32, (frame_salt >> 32) as u32, eff_chroma_shift as u32, ghost_dx as u32],
                    f0: [*opacity, t, res_scale, luma_mix],
                    f1: [black_floor, white_ceil, clog_darken, base_chroma_sat],
                    f2: [color_loss_global, *print_through, *gaussian_lines, mag_wave],
                    f3: [eff_decay, *flecks, *rolling_lines, roll_line_y0],
                    f4: [roll_line_y1, roll_line_y2, *bad_tracking, *damaged_tape],
                    f5: [*tracking, track_pos, track_pos2, *head_switch],
                    f6: [*mold_bursts, *dropouts, *severe_rgb_bars, rgb_bar_center],
                    f7: [rgb_bar_h, 0.0, 0.0, 0.0],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::VhsDisplace, cur, 2, 3, disp_p)
                    || !push_pass(&mut uniforms, &mut passes, PassKind::VhsComposite, 2, nxt, cur, comp_p)
                {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::ChromaDelay {
                opacity, blend, shift, shift_y, cr_dx, luma_dx, blur_h, blur_v,
                luma_blur, gain, hue_rad, sub_x, sub_y, bt601, is_identity,
            } => {
                if *is_identity {
                    if !push_identity_blend(&mut uniforms, &mut passes, &mut cur, *opacity, *blend) {
                        return None;
                    }
                    continue;
                }
                let prep_p = GpuParams {
                    u0: [w, h, (*sub_x & 7) | ((*sub_y & 7) << 3) | ((if *bt601 { 1 } else { 0 }) << 6), 0],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::ChromaPrep, cur, 2, 3, prep_p) {
                    return None;
                }
                let mut plane_buf: u8 = 2;
                if *luma_blur >= 0.25 || *blur_h >= 0.25 {
                    let dst_b = if plane_buf == 2 { 3 } else { 2 };
                    let cbh_p = GpuParams {
                        u0: [w, h, 0, 0],
                        f0: [1.0, *luma_blur * 0.5, *blur_h * 0.45, 0.0],
                        ..Default::default()
                    };
                    if !push_pass(&mut uniforms, &mut passes, PassKind::ChromaBlurH, plane_buf, dst_b, plane_buf, cbh_p) {
                        return None;
                    }
                    plane_buf = dst_b;
                }
                if *blur_v >= 0.25 {
                    let dst_b = if plane_buf == 2 { 3 } else { 2 };
                    let cbv_p = GpuParams {
                        u0: [w, h, 0, 0],
                        f0: [1.0, *blur_v * 0.5, 0.0, 0.0],
                        ..Default::default()
                    };
                    if !push_pass(&mut uniforms, &mut passes, PassKind::ChromaBlurV, plane_buf, dst_b, plane_buf, cbv_p) {
                        return None;
                    }
                    plane_buf = dst_b;
                }
                let (sin_h, cos_h) = hue_rad.sin_cos();
                let comb_p = GpuParams {
                    u0: [w, h, if *bt601 { 1 } else { 0 }, *blend],
                    f0: [*opacity, *shift, *shift_y, *cr_dx],
                    f1: [*luma_dx, *gain, cos_h, sin_h],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::ChromaCombine, plane_buf, nxt, cur, comb_p) {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::GlitchSlice { opacity, blend, intensity, slices, rgb_split, direction, slice_op, seed } => {
                if *intensity <= 0.002 {
                    if !push_identity_blend(&mut uniforms, &mut passes, &mut cur, *opacity, *blend) {
                        return None;
                    }
                    continue;
                }
                let max_shift = (w.max(h) as f32 * 0.18 * *intensity).max(2.0);
                let p = GpuParams {
                    u0: [w, h, (*direction & 3) | ((*slice_op & 3) << 2) | ((*slices & 255) << 4), *blend],
                    u1: [*seed as u32, (*seed >> 32) as u32, 0, 0],
                    f0: [*opacity, *intensity, max_shift, *rgb_split],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::GlitchSlice, cur, nxt, 2, p) {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::ScreenShake {
                opacity, blend, mode, edge_mode, intensity, sway_hz, micro_jitter, fps,
                time_seconds, phase_turns, loop_period_sec, amp_x_base, amp_y_base,
                bias_x_base, bias_y_base, rot_deg, zoom_punch, pivot_x_norm, pivot_y_norm,
                skew_x_deg, skew_y_deg, skew_bias_x_deg, skew_bias_y_deg, skew_vel_link,
                persp_tilt, rolling_shutter, motion_blur, blur_samples, chroma_split_base,
                seed, is_identity,
            } => {
                if *is_identity {
                    if !push_identity_blend(&mut uniforms, &mut passes, &mut cur, *opacity, *blend) {
                        return None;
                    }
                    continue;
                }
                let res_scale = (w as f32 / 960.0).clamp(0.25, 4.0);
                let amp_x = *amp_x_base * res_scale;
                let amp_y = *amp_y_base * res_scale;
                let bias_x = *bias_x_base * res_scale;
                let bias_y = *bias_y_base * res_scale;
                let chroma_split = *chroma_split_base * res_scale;
                let pivot_x = *pivot_x_norm * w as f32;
                let pivot_y = *pivot_y_norm * h as f32;
                let auto_zoom_mul = if *edge_mode == 4 {
                    let max_tx = (amp_x * *intensity + bias_x.abs()) / (w as f32).max(1.0);
                    let max_ty = (amp_y * *intensity + bias_y.abs()) / (h as f32).max(1.0);
                    let max_rot = (*rot_deg * *intensity).to_radians().sin().abs() * 0.58;
                    let max_sk = ((*skew_x_deg * *intensity + skew_bias_x_deg.abs())
                        .max(*skew_y_deg * *intensity + skew_bias_y_deg.abs()))
                        .clamp(0.0, 45.0)
                        .to_radians()
                        .tan()
                        * 0.48;
                    let max_persp = *persp_tilt * *intensity * 0.06;
                    let max_zp = (zoom_punch.abs() * *intensity).min(0.35);
                    (1.0 + max_tx * 2.0 + max_ty * 2.0 + max_rot + max_sk + max_persp + max_zp).clamp(1.0, 2.2)
                } else {
                    1.0
                };
                // Map ScreenShake edge_mode to gpu.rs border codes: 0=clamp, 2=transparent black, 3=mirror, 4=wrap
                let border_code: u32 = match *edge_mode {
                    1 | 4 => 0, // clamp / auto_zoom
                    2 => 4,     // wrap
                    3 => 2,     // black -> [0,0,0,0] matching screen_shake.rs:355
                    _ => 3,     // mirror
                };
                let sp = ShakeEvalCtx {
                    mode: *mode,
                    intensity: *intensity,
                    sway_hz: *sway_hz,
                    micro_jitter: *micro_jitter,
                    fps: *fps,
                    phase_turns: *phase_turns,
                    loop_period_sec: *loop_period_sec,
                    amp_x,
                    amp_y,
                    bias_x,
                    bias_y,
                    rot_deg: *rot_deg,
                    zoom_punch: *zoom_punch,
                    skew_x_deg: *skew_x_deg,
                    skew_y_deg: *skew_y_deg,
                    skew_bias_x_deg: *skew_bias_x_deg,
                    skew_bias_y_deg: *skew_bias_y_deg,
                    skew_vel_link: *skew_vel_link,
                    persp_tilt: *persp_tilt,
                    auto_zoom_mul,
                    seed: *seed,
                };
                let frame_dur = 1.0 / fps.max(1.0);
                let shutter_dur = frame_dur * (*motion_blur as f64) * 0.75;
                let rs_window = frame_dur * (*rolling_shutter as f64) * 0.90;
                let inv_w = 1.0 / (w as f32).max(1.0);
                let inv_h = 1.0 / (h as f32).max(1.0);
                let samples = (*blur_samples).max(1) as usize;

                let (chr_dx, chr_dy, has_chroma) = if chroma_split > 1e-3 && *intensity > 1e-4 {
                    let pa = shake_eval_pose(&sp, *time_seconds - frame_dur * 0.35);
                    let pb = shake_eval_pose(&sp, *time_seconds + frame_dur * 0.35);
                    let vdx = pb.tx - pa.tx;
                    let vdy = pb.ty - pa.ty;
                    let vmag = vdx.hypot(vdy);
                    let strength = (vmag / amp_x.max(amp_y).max(4.0)).clamp(0.25, 1.5) * chroma_split;
                    let (dx, dy) = if vmag > 1e-3 {
                        (vdx / vmag * strength, vdy / vmag * strength)
                    } else {
                        (chroma_split * 0.5 * intensity.min(1.0), 0.0)
                    };
                    (dx, dy, dx.abs() + dy.abs() > 0.15)
                } else {
                    (0.0, 0.0, false)
                };

                let p = if samples == 1 && rs_window <= 1e-6 {
                    let m = ShakeRowInvMat::from_pose(&shake_eval_pose(&sp, *time_seconds), inv_w, inv_h);
                    let flags = (border_code & 15)
                        | (1u32 << 4)
                        | (1u32 << 12)
                        | if has_chroma { 1u32 << 24 } else { 0 };
                    GpuParams {
                        u0: [w, h, flags, *blend],
                        f0: [*opacity, pivot_x, pivot_y, chr_dx],
                        f1: [m.a00, m.a01, m.a10, m.a11],
                        f2: [m.tx, m.ty, m.px, m.py],
                        f3: [chr_dy, 0.0, 0.0, 0.0],
                        ..Default::default()
                    }
                } else {
                    let n_rows = if rs_window <= 1e-6 {
                        1usize
                    } else {
                        17usize.min((256 / samples).max(1))
                    };
                    let mut mats_u32 = Vec::with_capacity(n_rows * samples * 8);
                    for r in 0..n_rows {
                        let row_frac = if n_rows <= 1 {
                            0.0
                        } else {
                            (r as f64 / (n_rows - 1) as f64) - 0.5
                        };
                        let t_row = *time_seconds + row_frac * rs_window;
                        for s in 0..samples {
                            let st_f = if samples == 1 {
                                0.0
                            } else {
                                (s as f64 / (samples - 1) as f64) - 0.5
                            };
                            let m = ShakeRowInvMat::from_pose(
                                &shake_eval_pose(&sp, t_row + st_f * shutter_dur),
                                inv_w,
                                inv_h,
                            );
                            mats_u32.push(m.a00.to_bits());
                            mats_u32.push(m.a01.to_bits());
                            mats_u32.push(m.a10.to_bits());
                            mats_u32.push(m.a11.to_bits());
                            mats_u32.push(m.tx.to_bits());
                            mats_u32.push(m.ty.to_bits());
                            mats_u32.push(m.px.to_bits());
                            mats_u32.push(m.py.to_bits());
                        }
                    }
                    shake_extra_upload = Some(mats_u32);
                    let flags = (border_code & 15)
                        | (((samples as u32) & 255) << 4)
                        | (((n_rows as u32) & 4095) << 12)
                        | (if has_chroma { 1u32 << 24 } else { 0 })
                        | (1u32 << 25); // use_extra
                    GpuParams {
                        u0: [w, h, flags, *blend],
                        f0: [*opacity, pivot_x, pivot_y, chr_dx],
                        f3: [chr_dy, 0.0, 0.0, 0.0],
                        ..Default::default()
                    }
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::ScreenShake, cur, nxt, 2, p) {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::BitPlaneXor { opacity, blend, bit, scale, op_code, channel, pattern, bit_mask, rot_bits, seed, f_off } => {
                let flags = (*op_code & 15)
                    | ((*channel & 7) << 4)
                    | ((*pattern & 7) << 7)
                    | ((*bit & 7) << 10)
                    | ((*rot_bits & 7) << 13)
                    | ((*bit_mask & 255) << 16);
                let p = GpuParams {
                    u0: [w, h, flags, *blend],
                    u1: [*seed as u32, (*seed >> 32) as u32, *f_off, 0],
                    f0: [*opacity, *scale, 0.0, 0.0],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::BitPlaneXor, cur, nxt, 2, p) {
                    return None;
                }
                cur = nxt;
            }
            GpuOp::JpegDct { opacity, blend, y_scale, c_scale, sub_x, sub_y, hf_cutoff, ringing, ox, oy, drop_prob, seed } => {
                let bx_cnt = (w + *ox + 7) / 8;
                let by_cnt = (h + *oy + 7) / 8;
                let flags = (*ox & 7)
                    | ((*oy & 7) << 3)
                    | ((*sub_x & 3) << 6)
                    | ((*sub_y & 3) << 8);
                let p = GpuParams {
                    u0: [w, h, flags, *blend],
                    u1: [*seed as u32, (*seed >> 32) as u32, bx_cnt, by_cnt],
                    f0: [*opacity, *y_scale, *c_scale, *hf_cutoff],
                    f1: [*ringing, *drop_prob, 0.0, 0.0],
                    ..Default::default()
                };
                if !push_pass_dim(&mut uniforms, &mut passes, PassKind::JpegDct, cur, nxt, 2, p, bx_cnt, by_cnt) {
                    return None;
                }
                cur = nxt;
            }
        }
    }

    // Verify all computed workgroup dispatch dimensions against device limits (cross-vendor safety!)
    let max_wg = st.limits.max_compute_workgroups_per_dimension;
    for &(ref kind, _, _, _, _, dw, dh) in &passes {
        let (gx, gy) = match kind {
            PassKind::BlurH | PassKind::ChromaBlurH => ((dw + 15) / 16, (dh + 7) / 8),
            PassKind::BlurV | PassKind::ChromaBlurV => ((dw + 7) / 8, (dh + 15) / 16),
            PassKind::JpegDct => (dw, dh),
            _ => ((dw + 15) / 16, (dh + 15) / 16),
        };
        if gx == 0 || gy == 0 || gx > max_wg || gy > max_wg {
            return None;
        }
    }

    // Compute source fingerprint & skip PCIe upload on cache hit (live slider drags!)
    let src_fp = source_fingerprint(src_rgba, w, h);
    let byte_len = (pixels * 4) as u64;
    let bufs_mut = st.ring[slot].as_mut()?;
    let src_cache_hit = bufs_mut.last_src_fp == Some(src_fp) && bufs_mut.last_src_dims == (w, h);
    if !src_cache_hit {
        st.queue.write_buffer(&bufs_mut.buf_src, 0, src_rgba);
        bufs_mut.last_src_fp = Some(src_fp);
        bufs_mut.last_src_dims = (w, h);
    }

    // Upload per-slot extra tables ONLY when their fingerprint changed!
    if let Some((fp, lut, pal_rgba, pal_work)) = dither_upload {
        if bufs_mut.last_dither_fp != Some(fp) {
            st.queue.write_buffer(&bufs_mut.extra_buf, EXTRA_OFF_LUT, bytemuck::cast_slice(lut));
            st.queue.write_buffer(&bufs_mut.extra_buf, EXTRA_OFF_PAL_RGBA, bytemuck::cast_slice(pal_rgba));
            if !pal_work.is_empty() {
                st.queue.write_buffer(&bufs_mut.extra_buf, EXTRA_OFF_PAL_WORK, bytemuck::cast_slice(pal_work));
            }
            bufs_mut.last_dither_fp = Some(fp);
        }
    }
    for (di, item) in duotone_uploads.iter().enumerate() {
        if let Some((fp, lut_bits)) = item {
            if bufs_mut.last_duotone_fp[di] != Some(*fp) {
                let off = if di == 0 { EXTRA_OFF_DUOTONE_0 } else { EXTRA_OFF_DUOTONE_1 };
                st.queue.write_buffer(&bufs_mut.extra_buf, off, bytemuck::cast_slice(lut_bits));
                bufs_mut.last_duotone_fp[di] = Some(*fp);
            }
        }
    }
    if let Some(ref mats_u32) = shake_extra_upload {
        st.queue.write_buffer(&bufs_mut.extra_buf, EXTRA_OFF_SHAKE_MATS, bytemuck::cast_slice(mats_u32));
    }

    // Write all uniform slots in ONE upload!
    if !uniforms.is_empty() {
        st.queue.write_buffer(&bufs_mut.uniform_buf, 0, bytemuck::cast_slice(&uniforms));
    }

    // Populate any missing cached BindGroups once per (src, dst, aux) key on this slot
    for &(_, src_id, dst_id, aux_id, _, _, _) in &passes {
        let key = (src_id, dst_id, aux_id);
        if !bufs_mut.bind_groups.contains_key(&key) {
            let get_b = |id: u8| -> &wgpu::Buffer {
                match id {
                    0 => &bufs_mut.buf_a,
                    1 => &bufs_mut.buf_b,
                    2 => &bufs_mut.buf_aux1,
                    _ => &bufs_mut.buf_aux2,
                }
            };
            let bg = st.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &st.bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: get_b(src_id).as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: get_b(dst_id).as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: get_b(aux_id).as_entire_binding() },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &bufs_mut.uniform_buf,
                            offset: 0,
                            size: wgpu::BufferSize::new(UNIFORM_SLOT_BYTES as u64),
                        }),
                    },
                    wgpu::BindGroupEntry { binding: 4, resource: bufs_mut.extra_buf.as_entire_binding() },
                ],
            });
            bufs_mut.bind_groups.insert(key, bg);
        }
    }

    let bufs = st.ring[slot].as_ref()?;
    let buf_by_id = |id: u8| -> &wgpu::Buffer {
        match id {
            0 => &bufs.buf_a,
            1 => &bufs.buf_b,
            2 => &bufs.buf_aux1,
            _ => &bufs.buf_aux2,
        }
    };

    let mut encoder = st.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("undithered_batch_enc"),
    });
    // GPU-side VRAM copy buf_src -> buf_a (0.08ms at 1080p, preserves read-only cached source!)
    encoder.copy_buffer_to_buffer(&bufs.buf_src, 0, &bufs.buf_a, 0, byte_len);

    for (kind, src_id, dst_id, aux_id, u_slot, disp_w, disp_h) in passes {
        let bg = &bufs.bind_groups[&(src_id, dst_id, aux_id)];
        let (pipe, gx, gy) = match kind {
            PassKind::ColorGrade => (&st.p_color_grade, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::Vignette => (&st.p_vignette, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::Chromatic => (&st.p_chromatic, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::Crt => (&st.p_crt, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::Sobel => (&st.p_sobel, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::Pixelate => (&st.p_pixelate, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::FilmGrain => (&st.p_film_grain, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::BloomExtract => (&st.p_bloom_extract, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::BlurH => (&st.p_blur_h, (disp_w + 15) / 16, (disp_h + 7) / 8),
            PassKind::BlurV => (&st.p_blur_v, (disp_w + 7) / 8, (disp_h + 15) / 16),
            PassKind::BloomCombine => (&st.p_bloom_combine, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::GlareStreaks => (&st.p_glare_streaks, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::GlareSunBeams => (&st.p_glare_sun_beams, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::GlareGhosts => (&st.p_glare_ghosts, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::SharpenCombine => (&st.p_sharpen_combine, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::DitherOrdered => (&st.p_dither_ordered, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::BlackwallMask => (&st.p_blackwall_mask, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::BlackwallComposite => (&st.p_blackwall_composite, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::LayerBlend => (&st.p_layer_blend, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::Transform => (&st.p_transform, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::DuotoneMap => (&st.p_duotone_map, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::VhsDisplace => (&st.p_vhs_displace, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::VhsComposite => (&st.p_vhs_composite, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::ChromaPrep => (&st.p_chroma_prep, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::ChromaBlurH => (&st.p_chroma_blur_h, (disp_w + 15) / 16, (disp_h + 7) / 8),
            PassKind::ChromaBlurV => (&st.p_chroma_blur_v, (disp_w + 7) / 8, (disp_h + 15) / 16),
            PassKind::ChromaCombine => (&st.p_chroma_combine, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::GlitchSlice => (&st.p_glitch_slice, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::ScreenShake => (&st.p_screen_shake, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::BitPlaneXor => (&st.p_bitplane_xor, (disp_w + 15) / 16, (disp_h + 15) / 16),
            PassKind::JpegDct => (&st.p_jpeg_dct, disp_w, disp_h),
        };
        let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: None,
            timestamp_writes: None,
        });
        cpass.set_pipeline(pipe);
        cpass.set_bind_group(0, bg, &[u_slot * (UNIFORM_SLOT_BYTES as u32)]);
        cpass.dispatch_workgroups(gx, gy, 1);
    }

    encoder.copy_buffer_to_buffer(buf_by_id(cur), 0, &bufs.staging, 0, byte_len);
    let sub_idx = st.queue.submit(Some(encoder.finish()));

    let slice = bufs.staging.slice(0..byte_len);
    let (tx, rx) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    Some((byte_len, sub_idx, rx))
}

/// Report which backend (`"gpu"` vs `"cpu"`) will execute a given `EffectLayer` (IMP-003 diagnostics).
pub fn effect_layer_gpu_backend(layer: &EffectLayer, base_cfg: &RenderConfig, ctx: &RenderContext) -> &'static str {
    if is_gpu_active() && try_build_gpu_op(layer, &layer.params, &layer.string_params, layer.opacity, ctx, base_cfg).is_some() {
        "gpu"
    } else {
        "cpu"
    }
}

/// Opt-in, Naga-validated custom WGSL compute shader execution on the shared wgpu device (BUG-009 / A35).
/// Expects bindings `@group(0) @binding(0)` src_buf (`array<u32>`), `@binding(1)` dst_buf (`array<u32>`),
/// `@binding(2)` aux_buf (`array<u32>`), `@binding(3)` uniform `GpuParams`, `@binding(4)` extra_buf.
pub fn execute_custom_wgsl_shader(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    raw_pkg_json: &str,
    user_params: &[f32],
) -> Result<Vec<u8>, String> {
    let report = crate::graph::validate_custom_shader_package_json(raw_pkg_json);
    if !report.valid {
        return Err(format!("Custom shader rejected: {}", report.errors.join("; ")));
    }
    let pkg: crate::graph::CustomShaderPackage =
        serde_json::from_str(raw_pkg_json).map_err(|e| format!("Manifest parse error: {e}"))?;
    let pixels = (w as usize).checked_mul(h as usize).ok_or_else(|| "Image dimensions overflow".to_string())?;
    if pixels == 0 || pixels > MAX_GPU_PIXELS || src_rgba.len() != pixels * 4 {
        return Err("Invalid image dimensions or buffer size for custom shader".into());
    }
    let mut g = mgr().lock().unwrap_or_else(|e| e.into_inner());
    if !g.initialized {
        g.init_device();
    }
    match g.active.as_mut() {
        Some(ActiveGpu::Direct(st)) => execute_custom_wgsl_on_state(
            st,
            src_rgba,
            w,
            h,
            &pkg.id,
            pkg.entry_point.trim(),
            &pkg.wgsl_source,
            user_params,
        ),
        Some(ActiveGpu::GlWorker(cl)) => {
            let (reply_tx, reply_rx) = mpsc::channel();
            cl.tx
                .send(GlWorkerReq::CustomWgsl {
                    src_rgba: src_rgba.to_vec(),
                    w,
                    h,
                    pkg_id: pkg.id,
                    entry_point: pkg.entry_point.trim().to_string(),
                    wgsl_source: pkg.wgsl_source,
                    user_params: user_params.to_vec(),
                    reply: reply_tx,
                })
                .map_err(|_| "GL compute worker stopped".to_string())?;
            reply_rx
                .recv()
                .map_err(|_| "GL compute worker dropped reply".to_string())?
        }
        None => Err("No hardware GPU adapter active for custom WGSL execution".into()),
    }
}

fn execute_custom_wgsl_on_state(
    st: &mut GpuDeviceState,
    src_rgba: &[u8],
    w: u32,
    h: u32,
    pkg_id: &str,
    entry_point: &str,
    wgsl_source: &str,
    user_params: &[f32],
) -> Result<Vec<u8>, String> {
    let pixels = (w as usize).checked_mul(h as usize).ok_or_else(|| "Image dimensions overflow".to_string())?;
    if !st.ensure_slot_buffers(0, pixels) {
        return Err("Image exceeds GPU storage buffer limits".into());
    }
    st.device.push_error_scope(wgpu::ErrorFilter::Validation);
    let module = st.device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(pkg_id),
        source: wgpu::ShaderSource::Wgsl(wgsl_source.into()),
    });
    let pl_layout = st.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("custom_wgsl_pl"),
        bind_group_layouts: &[&st.bgl],
        push_constant_ranges: &[],
    });
    let pipe = st.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(pkg_id),
        layout: Some(&pl_layout),
        module: &module,
        entry_point: Some(entry_point),
        compilation_options: Default::default(),
        cache: None,
    });
    if let Some(err) = pollster::block_on(st.device.pop_error_scope()) {
        return Err(format!("GPU pipeline validation failed: {err}"));
    }

    let mut params = GpuParams::default();
    params.u0 = [w, h, user_params.len() as u32, 0];
    let p_at = |i: usize| user_params.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
    params.f0 = [1.0, p_at(0), p_at(1), p_at(2)];
    params.f1 = [p_at(3), p_at(4), p_at(5), p_at(6)];

    let bufs_mut = st.ring[0].as_mut().ok_or_else(|| "Missing GPU buffers".to_string())?;
    st.queue.write_buffer(&bufs_mut.uniform_buf, 0, bytemuck::bytes_of(&params));
    let byte_len = (pixels * 4) as u64;
    st.queue.write_buffer(&bufs_mut.buf_a, 0, src_rgba);
    let bg = st.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("custom_wgsl_bg"),
        layout: &st.bgl,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: bufs_mut.buf_a.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: bufs_mut.buf_b.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: bufs_mut.buf_aux1.as_entire_binding() },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &bufs_mut.uniform_buf,
                    offset: 0,
                    size: wgpu::BufferSize::new(UNIFORM_SLOT_BYTES as u64),
                }),
            },
            wgpu::BindGroupEntry { binding: 4, resource: bufs_mut.extra_buf.as_entire_binding() },
        ],
    });
    let mut encoder = st.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("custom_wgsl_enc"),
    });
    {
        let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        cpass.set_pipeline(&pipe);
        cpass.set_bind_group(0, &bg, &[0]);
        cpass.dispatch_workgroups((w + 7) / 8, (h + 7) / 8, 1);
    }
    encoder.copy_buffer_to_buffer(&bufs_mut.buf_b, 0, &bufs_mut.staging, 0, byte_len);
    st.queue.submit(Some(encoder.finish()));

    let slice = bufs_mut.staging.slice(0..byte_len);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    st.device.poll(wgpu::Maintain::Wait);
    rx.recv()
        .map_err(|_| "GPU readback channel dropped".to_string())?
        .map_err(|e| format!("GPU readback map error: {e}"))?;
    let out = slice.get_mapped_range().to_vec();
    bufs_mut.staging.unmap();
    Ok(out)
}

const EFFECTS_WGSL: &str = r#"
struct GpuParams {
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
    pad0: vec4<u32>,
    pad1: vec4<u32>,
    pad2: vec4<u32>,
    pad3: vec4<u32>,
    pad4: vec4<u32>,
    pad5: vec4<u32>,
};

var<workgroup> blur_tile: array<vec4<f32>, 576>;
var<workgroup> dct_y: array<f32, 64>;
var<workgroup> dct_cb: array<f32, 64>;
var<workgroup> dct_cr: array<f32, 64>;
var<workgroup> dct_ty: array<f32, 64>;
var<workgroup> dct_tcb: array<f32, 64>;
var<workgroup> dct_tcr: array<f32, 64>;

@group(0) @binding(0) var<storage, read> src_buf: array<u32>;
@group(0) @binding(1) var<storage, read_write> dst_buf: array<u32>;
@group(0) @binding(2) var<storage, read> aux_buf: array<u32>;
@group(0) @binding(3) var<uniform> u: GpuParams;
@group(0) @binding(4) var<storage, read> extra_buf: array<u32>;

fn unpack_rgba(p: u32) -> vec4<f32> {
    return vec4<f32>(
        f32(p & 255u) * (1.0 / 255.0),
        f32((p >> 8u) & 255u) * (1.0 / 255.0),
        f32((p >> 16u) & 255u) * (1.0 / 255.0),
        f32((p >> 24u) & 255u) * (1.0 / 255.0)
    );
}

fn pack_rgba(c: vec4<f32>) -> u32 {
    let cl = clamp(c, vec4<f32>(0.0), vec4<f32>(1.0));
    let r = u32(round(cl.x * 255.0));
    let g = u32(round(cl.y * 255.0));
    let b = u32(round(cl.z * 255.0));
    let a = u32(round(cl.w * 255.0));
    return r | (g << 8u) | (b << 16u) | (a << 24u);
}

fn srgb_to_lin(c: f32) -> f32 {
    let x = clamp(c, 0.0, 1.0);
    if (x <= 0.04045) { return x / 12.92; }
    return pow((x + 0.055) / 1.055, 2.4);
}

fn lin_to_srgb(c: f32) -> f32 {
    let x = max(c, 0.0);
    if (x <= 0.0031308) { return clamp(12.92 * x, 0.0, 1.0); }
    return clamp(1.055 * pow(x, 1.0 / 2.4) - 0.055, 0.0, 1.0);
}

fn srgb_to_lin3(v: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(srgb_to_lin(v.x), srgb_to_lin(v.y), srgb_to_lin(v.z));
}

fn lin_to_srgb3(v: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(lin_to_srgb(v.x), lin_to_srgb(v.y), lin_to_srgb(v.z));
}

fn luma709(v: vec3<f32>) -> f32 {
    return 0.2126 * v.x + 0.7152 * v.y + 0.0722 * v.z;
}

fn blend_ch(df: f32, sf: f32, mode: u32) -> f32 {
    switch (mode) {
        case 1u: { return min(df + sf, 1.0); }
        case 2u: { return 1.0 - (1.0 - df) * (1.0 - sf); }
        case 3u: { return df * sf; }
        case 4u: { return select(1.0 - 2.0 * (1.0 - df) * (1.0 - sf), 2.0 * df * sf, df < 0.5); }
        case 5u: { return max(df, sf); }
        case 6u: { return min(df, sf); }
        case 7u: { return abs(df - sf); }
        case 8u: { return max(df - sf, 0.0); }
        case 9u: {
            if (sf <= 0.5) {
                return df - (1.0 - 2.0 * sf) * df * (1.0 - df);
            }
            let d = select(sqrt(max(df, 0.0)), ((16.0 * df - 12.0) * df + 4.0) * df, df <= 0.25);
            return df + (2.0 * sf - 1.0) * (d - df);
        }
        case 10u: { return select(1.0 - 2.0 * (1.0 - df) * (1.0 - sf), 2.0 * df * sf, sf < 0.5); }
        case 11u: { return select(min(df / max(1.0 - sf, 0.001), 1.0), 1.0, sf >= 0.999); }
        case 12u: { return select(1.0 - min((1.0 - df) / max(sf, 0.001), 1.0), 0.0, sf <= 0.001); }
        default: { return sf; }
    }
}

fn apply_layer_blend(orig: vec4<f32>, proc_c: vec4<f32>, opacity: f32, mode: u32) -> vec4<f32> {
    if (opacity >= 0.9999 && mode == 0u) {
        return proc_c;
    }
    let sa = clamp(proc_c.w * opacity, 0.0, 1.0);
    if (sa <= 1e-4) { return orig; }
    let da = clamp(orig.w, 0.0, 1.0);
    let ao = clamp(sa + da * (1.0 - sa), 0.0, 1.0);
    if (ao <= 1e-4) { return vec4<f32>(0.0, 0.0, 0.0, 0.0); }
    let inv_ao = 1.0 / ao;
    let dst_w = da * (1.0 - sa);
    let cr = (1.0 - da) * proc_c.x + da * blend_ch(orig.x, proc_c.x, mode);
    let cg = (1.0 - da) * proc_c.y + da * blend_ch(orig.y, proc_c.y, mode);
    let cb = (1.0 - da) * proc_c.z + da * blend_ch(orig.z, proc_c.z, mode);
    let r = (sa * cr + dst_w * orig.x) * inv_ao;
    let g = (sa * cg + dst_w * orig.y) * inv_ao;
    let b = (sa * cb + dst_w * orig.z) * inv_ao;
    return vec4<f32>(clamp(r, 0.0, 1.0), clamp(g, 0.0, 1.0), clamp(b, 0.0, 1.0), ao);
}

fn map_coord(v: i32, len: i32, border: u32) -> i32 {
    if (border == 1u || border == 2u) {
        if (v < 0 || v >= len) { return -1; }
        return v;
    }
    if (border == 4u) {
        return ((v % len) + len) % len;
    }
    if (border == 3u) {
        if (len <= 1) { return 0; }
        let per = (len - 1) * 2;
        let m = ((v % per) + per) % per;
        return select(per - m, m, m < len);
    }
    return clamp(v, 0, len - 1);
}

fn sample_src_nearest(xi: i32, yi: i32, w: i32, h: i32, border: u32) -> vec4<f32> {
    let sx = map_coord(xi, w, border);
    let sy = map_coord(yi, h, border);
    if (sx < 0 || sy < 0) {
        return select(vec4<f32>(0.0), vec4<f32>(0.0, 0.0, 0.0, 1.0), border == 1u);
    }
    return unpack_rgba(src_buf[u32(sy) * u32(w) + u32(sx)]);
}

fn sample_src_bilinear(x: f32, y: f32, w: i32, h: i32, border: u32) -> vec4<f32> {
    let x0 = i32(floor(x));
    let y0 = i32(floor(y));
    let fx = x - f32(x0);
    let fy = y - f32(y0);
    let c00 = sample_src_nearest(x0, y0, w, h, border);
    let c10 = sample_src_nearest(x0 + 1, y0, w, h, border);
    let c01 = sample_src_nearest(x0, y0 + 1, w, h, border);
    let c11 = sample_src_nearest(x0 + 1, y0 + 1, w, h, border);
    return mix(mix(c00, c10, fx), mix(c01, c11, fx), fy);
}

fn cubic_weight(t: f32) -> f32 {
    let x = abs(t);
    if (x < 1.0) {
        return 1.5 * x * x * x - 2.5 * x * x + 1.0;
    }
    if (x < 2.0) {
        return -0.5 * x * x * x + 2.5 * x * x - 4.0 * x + 2.0;
    }
    return 0.0;
}

fn sample_src_bicubic(x: f32, y: f32, w: i32, h: i32, border: u32) -> vec4<f32> {
    let xi = i32(floor(x));
    let yi = i32(floor(y));
    let fx = x - f32(xi);
    let fy = y - f32(yi);
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    for (var j = -1; j <= 2; j = j + 1) {
        let wy = cubic_weight(fy - f32(j));
        for (var i = -1; i <= 2; i = i + 1) {
            let wx = cubic_weight(fx - f32(i));
            let wgt = wx * wy;
            acc = acc + sample_src_nearest(xi + i, yi + j, w, h, border) * wgt;
            wsum = wsum + wgt;
        }
    }
    let inv = select(1.0, 1.0 / wsum, abs(wsum) > 1e-6);
    return clamp(acc * inv, vec4<f32>(0.0), vec4<f32>(1.0));
}

fn sample_src_lin_black(x: f32, y: f32, w: i32, h: i32) -> vec3<f32> {
    if (x < -0.5 || y < -0.5 || x > f32(w) - 0.5 || y > f32(h) - 0.5) {
        return vec3<f32>(0.0);
    }
    let x0 = i32(floor(x));
    let y0 = i32(floor(y));
    let fx = clamp(x - f32(x0), 0.0, 1.0);
    let fy = clamp(y - f32(y0), 0.0, 1.0);
    var c00 = vec3<f32>(0.0);
    var c10 = vec3<f32>(0.0);
    var c01 = vec3<f32>(0.0);
    var c11 = vec3<f32>(0.0);
    if (x0 >= 0 && x0 < w && y0 >= 0 && y0 < h) {
        c00 = srgb_to_lin3(unpack_rgba(src_buf[u32(y0) * u32(w) + u32(x0)]).xyz);
    }
    if (x0 + 1 >= 0 && x0 + 1 < w && y0 >= 0 && y0 < h) {
        c10 = srgb_to_lin3(unpack_rgba(src_buf[u32(y0) * u32(w) + u32(x0 + 1)]).xyz);
    }
    if (x0 >= 0 && x0 < w && y0 + 1 >= 0 && y0 + 1 < h) {
        c01 = srgb_to_lin3(unpack_rgba(src_buf[u32(y0 + 1) * u32(w) + u32(x0)]).xyz);
    }
    if (x0 + 1 >= 0 && x0 + 1 < w && y0 + 1 >= 0 && y0 + 1 < h) {
        c11 = srgb_to_lin3(unpack_rgba(src_buf[u32(y0 + 1) * u32(w) + u32(x0 + 1)]).xyz);
    }
    return mix(mix(c00, c10, fx), mix(c01, c11, fx), fy);
}

fn hash_u32(x: i32, y: i32, s0: u32, s1: u32) -> f32 {
    var h = (bitcast<u32>(x) * 374761393u) ^ (bitcast<u32>(y) * 668265263u) ^ s0 ^ (s1 * 2246822519u);
    h = (h ^ (h >> 13u)) * 1274126177u;
    h = h ^ (h >> 16u);
    return f32(h & 0x00FFFFFFu) * (1.0 / 16777215.0);
}

fn smooth_noise_2d(fx: f32, fy: f32, s0: u32, s1: u32) -> f32 {
    let xi = i32(floor(fx));
    let yi = i32(floor(fy));
    let tx = fx - f32(xi);
    let ty = fy - f32(yi);
    let ux = tx * tx * (3.0 - 2.0 * tx);
    let uy = ty * ty * (3.0 - 2.0 * ty);
    let n00 = hash_u32(xi, yi, s0, s1) * 2.0 - 1.0;
    let n10 = hash_u32(xi + 1, yi, s0, s1) * 2.0 - 1.0;
    let n01 = hash_u32(xi, yi + 1, s0, s1) * 2.0 - 1.0;
    let n11 = hash_u32(xi + 1, yi + 1, s0, s1) * 2.0 - 1.0;
    return mix(mix(n00, n10, ux), mix(n01, n11, ux), uy);
}

// 1. Color Grade
@compute @workgroup_size(16, 16)
fn cs_color_grade(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = u.u0.x; let h = u.u0.y;
    if (gid.x >= w || gid.y >= h) { return; }
    let idx = gid.y * w + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    var rgb = orig.xyz;
    let exposure = u.f0.y; let brightness = u.f0.z; let contrast = u.f0.w;
    let gamma = u.f1.x; let saturation = u.f1.y; let hue_shift = u.f1.z; let temp = u.f1.w;
    let tint = u.f2.x; let vibrance = u.f2.y; let black_pt = u.f2.z; let white_pt = u.f2.w;
    let shadows = u.f3.x; let highlights = u.f3.y; let posterize = u.u0.z;

    if (abs(exposure) > 1e-4) {
        rgb = lin_to_srgb3(srgb_to_lin3(rgb) * pow(2.0, exposure));
    }
    if (black_pt > 1e-4 || white_pt < 0.9999) {
        let inv_span = 1.0 / max(white_pt - black_pt, 0.01);
        rgb = clamp((rgb - vec3<f32>(black_pt)) * inv_span, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    let c_mul = max(1.0 + contrast, 0.05);
    rgb = clamp((rgb + vec3<f32>(brightness - 0.5)) * c_mul + vec3<f32>(0.5), vec3<f32>(0.0), vec3<f32>(1.0));
    if (abs(gamma - 1.0) > 1e-4) {
        let ig = 1.0 / gamma;
        rgb = vec3<f32>(pow(rgb.x, ig), pow(rgb.y, ig), pow(rgb.z, ig));
    }
    if (abs(shadows) > 1e-4 || abs(highlights) > 1e-4) {
        let l = luma709(rgb);
        let sw = (1.0 - l) * (1.0 - l);
        let hw = l * l;
        rgb = clamp(rgb + vec3<f32>(shadows * 0.38 * sw + highlights * 0.38 * hw), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    if (abs(temp) > 1e-4 || abs(tint) > 1e-4) {
        rgb = clamp(vec3<f32>(rgb.x + temp * 0.14 + tint * 0.08, rgb.y - tint * 0.10, rgb.z - temp * 0.14 + tint * 0.08), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    if (abs(hue_shift) > 1e-3) {
        let rad = hue_shift * 0.0174532925;
        let ch = cos(rad); let sh = sin(rad);
        let k = 1.0 / 3.0; let sq = 0.57735027;
        let nr = rgb.x * (ch + k * (1.0 - ch)) + rgb.y * (k * (1.0 - ch) - sq * sh) + rgb.z * (k * (1.0 - ch) + sq * sh);
        let ng = rgb.x * (k * (1.0 - ch) + sq * sh) + rgb.y * (ch + k * (1.0 - ch)) + rgb.z * (k * (1.0 - ch) - sq * sh);
        let nb = rgb.x * (k * (1.0 - ch) - sq * sh) + rgb.y * (k * (1.0 - ch) + sq * sh) + rgb.z * (ch + k * (1.0 - ch));
        rgb = clamp(vec3<f32>(nr, ng, nb), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    if (abs(saturation) > 1e-4 || abs(vibrance) > 1e-4) {
        let l = luma709(rgb);
        let cur_sat = max(rgb.x, max(rgb.y, rgb.z)) - min(rgb.x, min(rgb.y, rgb.z));
        let sat_mul = max(1.0 + saturation + vibrance * (1.0 - cur_sat), 0.0);
        rgb = clamp(vec3<f32>(l) + (rgb - vec3<f32>(l)) * sat_mul, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    if (posterize >= 2u) {
        let st = f32(posterize - 1u);
        rgb = round(rgb * st) / st;
    }
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(rgb, orig.w), u.f0.x, u.u0.w));
}

// 2. Vignette
@compute @workgroup_size(16, 16)
fn cs_vignette(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = u.u0.x; let h = u.u0.y;
    if (gid.x >= w || gid.y >= h) { return; }
    let idx = gid.y * w + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    let strength = u.f0.y; let feather = u.f0.z; let roundness = u.f0.w;
    let cx = u.f1.x; let cy = u.f1.y; let radius = u.f1.z;
    let nx = ((f32(gid.x) + 0.5) / f32(w) - cx) * 2.0;
    let ny = ((f32(gid.y) + 0.5) / f32(h) - cy) * 2.0;
    var d: f32;
    if (abs(roundness - 2.0) < 1e-4) {
        d = sqrt(nx * nx + ny * ny);
    } else {
        d = pow(pow(abs(nx), roundness) + pow(abs(ny), roundness), 1.0 / roundness);
    }
    let m = smoothstep(radius - feather * 0.5, radius + feather, d);
    let gain = pow(2.0, -strength * 2.4 * m);
    let rgb = lin_to_srgb3(srgb_to_lin3(orig.xyz) * gain);
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(rgb, orig.w), u.f0.x, u.u0.w));
}

// 3. Chromatic Shift
@compute @workgroup_size(16, 16)
fn cs_chromatic(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    let mode = u.u0.z; let border = u.u1.x;
    let amount = u.f0.y; let g_off = u.f0.z; let ang = u.f0.w;
    let cx = u.f1.x * f32(w); let cy = u.f1.y * f32(h);
    let xf = f32(gid.x); let yf = f32(gid.y);
    let max_r = sqrt(f32(w * w + h * h)) * 0.5;
    var dx: f32; var dy: f32; var gdx: f32; var gdy: f32;
    if (mode == 1u) {
        let vx = xf - cx; let vy = yf - cy;
        let len = max(sqrt(vx * vx + vy * vy), 1e-4);
        let rn = clamp(len / max(max_r, 1.0), 0.0, 1.5);
        let f_rb = amount * rn * rn * 2.2 / len;
        let f_g = g_off * rn * rn * 2.2 / len;
        dx = vx * f_rb; dy = vy * f_rb; gdx = vx * f_g; gdy = vy * f_g;
    } else if (mode == 2u) {
        let vx = xf - cx; let vy = yf - cy;
        let len = max(sqrt(vx * vx + vy * vy), 1e-4);
        let rn = clamp(len / max(max_r, 1.0), 0.0, 1.5);
        let f_rb = amount * rn * 1.8 / len;
        let f_g = g_off * rn * 1.8 / len;
        dx = -vy * f_rb; dy = vx * f_rb; gdx = -vy * f_g; gdy = vx * f_g;
    } else {
        let ca = cos(ang); let sa = sin(ang);
        dx = amount * ca; dy = amount * sa; gdx = g_off * ca; gdy = g_off * sa;
    }
    let cr = sample_src_bilinear(xf + dx, yf + dy, w, h, border);
    let cb = sample_src_bilinear(xf - dx, yf - dy, w, h, border);
    var cg_val = orig.y;
    if (abs(g_off) >= 1e-4) {
        cg_val = sample_src_bilinear(xf + gdx, yf + gdy, w, h, border).y;
    }
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(cr.x, cg_val, cb.z, orig.w), u.f0.x, u.u0.w));
}

// 4. CRT & Scanlines
@compute @workgroup_size(16, 16)
fn cs_crt(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    let fw = f32(w); let fh = f32(h);
    let nx = (f32(gid.x) + 0.5) / fw * 2.0 - 1.0;
    let ny = (f32(gid.y) + 0.5) / fh * 2.0 - 1.0;
    let scanlines = u.f0.y; let pitch = u.f0.z; let curvature = u.f0.w;
    let mask_type = u.u0.z; let mask_str = u.f1.x; let mask_pitch = u.f1.y; let beam_w = u.f1.z;
    let conv_x = u.f1.w; let conv_y = u.f2.x; let corner_r = u.f2.y; let vig_s = u.f2.z; let phase_turns = u.f2.w;

    let r2 = nx * nx + ny * ny;
    let k = 1.0 + curvature * 0.42 * r2;
    let uu = (nx * k) * 0.5 + 0.5;
    let vv = (ny * k) * 0.5 + 0.5;
    if (uu < 0.0 || uu > 1.0 || vv < 0.0 || vv > 1.0) {
        dst_buf[idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(0.0, 0.0, 0.0, 1.0), u.f0.x, u.u0.w));
        return;
    }
    var bezel = 1.0;
    if (corner_r > 1e-4) {
        let bx = max(abs(uu - 0.5) - (0.5 - corner_r), 0.0);
        let by = max(abs(vv - 0.5) - (0.5 - corner_r), 0.0);
        let dist_c = sqrt(bx * bx + by * by) - corner_r;
        bezel = 1.0 - smoothstep(-0.008, 0.004, dist_c);
    }
    let sx = uu * (fw - 1.0);
    let sy = vv * (fh - 1.0);
    var rgb: vec3<f32>;
    var out_a: f32;
    if (abs(conv_x) < 1e-3 && abs(conv_y) < 1e-3) {
        let c = sample_src_bilinear(sx, sy, w, h, 0u);
        rgb = srgb_to_lin3(c.xyz);
        out_a = c.w;
    } else {
        let cr = sample_src_bilinear(sx - conv_x, sy - conv_y, w, h, 0u);
        let cg = sample_src_bilinear(sx, sy, w, h, 0u);
        let cb = sample_src_bilinear(sx + conv_x, sy + conv_y, w, h, 0u);
        rgb = vec3<f32>(srgb_to_lin(cr.x), srgb_to_lin(cg.y), srgb_to_lin(cb.z));
        out_a = cg.w;
    }
    if (scanlines > 1e-4) {
        let ph = fract(sy / pitch - phase_turns) - 0.5;
        let lum = luma709(rgb);
        let sig = (0.18 + 0.24 * sqrt(max(lum, 0.0))) * beam_w;
        let q = ph / max(sig, 0.06);
        let beam = exp(-0.5 * q * q);
        let sm = (1.0 - scanlines) + scanlines * min(beam * 1.25, 1.25);
        rgb = rgb * sm;
    }
    if (mask_type != 0u && mask_str > 1e-4) {
        let tri = u32(floor(fract(f32(gid.x) / mask_pitch) * 3.0)) % 3u;
        var mr = vec3<f32>(1.0 - mask_str);
        if (mask_type == 2u) {
            let stg = select(0.0, 0.5, (u32(floor(f32(gid.x) / mask_pitch)) & 1u) != 0u);
            let slot_y = fract(f32(gid.y) / (mask_pitch * 1.5) + stg);
            let gap = select(1.0, 1.0 - mask_str * 0.85, slot_y < 0.18);
            if (tri == 0u) { mr.x = 1.0 + mask_str * 0.45; }
            else if (tri == 1u) { mr.y = 1.0 + mask_str * 0.45; }
            else { mr.z = 1.0 + mask_str * 0.45; }
            mr = mr * gap;
        } else if (mask_type == 3u) {
            let rstg = select(0.0, 1.5, (u32(floor(f32(gid.y) / mask_pitch)) & 1u) != 0u);
            let td = u32(floor(fract((f32(gid.x) + rstg) / mask_pitch) * 3.0)) % 3u;
            let vy = fract(f32(gid.y) / mask_pitch) - 0.5;
            let dv = clamp(1.0 - abs(vy) * 1.4, 0.35, 1.0);
            if (td == 0u) { mr.x = (1.0 + mask_str * 0.55) * dv; }
            else if (td == 1u) { mr.y = (1.0 + mask_str * 0.55) * dv; }
            else { mr.z = (1.0 + mask_str * 0.55) * dv; }
        } else {
            if (tri == 0u) { mr.x = 1.0 + mask_str * 0.50; }
            else if (tri == 1u) { mr.y = 1.0 + mask_str * 0.50; }
            else { mr.z = 1.0 + mask_str * 0.50; }
        }
        rgb = rgb * mr;
    }
    let vig = select(1.0, clamp(1.0 - vig_s * 0.55 * r2, 0.15, 1.0), vig_s > 1e-4);
    let out_rgb = lin_to_srgb3(rgb * (vig * bezel));
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(out_rgb, out_a), u.f0.x, u.u0.w));
}

// 5. Bloom / Glare v3 Extract (with optional 2x linear box downsample) + Blur / Streaks + Combine
fn soft_knee_excess(v: f32, thresh: f32, knee: f32) -> f32 {
    if (knee <= 1e-5) {
        return max(v - thresh, 0.0);
    }
    let s = clamp(v - thresh + knee, 0.0, 2.0 * knee);
    return max(max(v - thresh, s * s / (4.0 * knee)), 0.0);
}

fn bloom_extract_pixel(c: vec4<f32>, tmode: u32, apol: u32, emode: u32, thresh: f32, knee: f32, src_gain: f32, hl_lim: f32) -> vec3<f32> {
    var lin = srgb_to_lin3(c.xyz) * max(src_gain, 0.0);
    if (apol != 2u) { lin = lin * c.w; }
    var res: vec3<f32>;
    if (tmode == 2u || emode == 2u) {
        res = lin;
    } else if (tmode == 3u) {
        // channel_independent soft knee (exact CPU parity)
        let rx = soft_knee_excess(lin.x, thresh, knee);
        let ry = soft_knee_excess(lin.y, thresh, knee);
        let rz = soft_knee_excess(lin.z, thresh, knee);
        if (emode == 1u) {
            let sx = select(0.0, clamp(rx / max(lin.x - thresh + knee, 1e-5), 0.0, 1.0), lin.x > thresh - knee);
            let sy = select(0.0, clamp(ry / max(lin.y - thresh + knee, 1e-5), 0.0, 1.0), lin.y > thresh - knee);
            let sz = select(0.0, clamp(rz / max(lin.z - thresh + knee, 1e-5), 0.0, 1.0), lin.z > thresh - knee);
            res = vec3<f32>(lin.x * sx, lin.y * sy, lin.z * sz);
        } else {
            res = vec3<f32>(rx, ry, rz);
        }
    } else {
        let b = select(luma709(lin), max(lin.x, max(lin.y, lin.z)), tmode == 0u);
        let contrib = soft_knee_excess(b, thresh, knee);
        let sc = select(clamp(contrib / max(b, 1e-6), 0.0, 1.0), select(0.0, clamp(contrib / max(b - thresh + knee, 1e-5), 0.0, 1.0), b > thresh - knee), emode == 1u);
        res = lin * sc;
    }
    if (hl_lim > 1e-4) {
        res = min(res, vec3<f32>(hl_lim));
    }
    return res;
}

@compute @workgroup_size(16, 16)
fn cs_bloom_extract(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dw = u.u0.x; let dh = u.u0.y;
    if (gid.x >= dw || gid.y >= dh) { return; }
    let sw = select(dw, u.u1.x, u.u1.x > 0u);
    let sh = select(dh, u.u1.y, u.u1.y > 0u);
    let tmode = u.u0.z; let apol = u.u0.w; let emode = u.u1.z;
    let thresh = u.f0.y; let knee = u.f0.z;
    let src_gain = select(1.0, u.f0.w, u.f0.w > 1e-5);
    let hl_lim = u.f1.x;
    var out_lin: vec3<f32>;
    if (sw == dw && sh == dh) {
        let c = unpack_rgba(src_buf[gid.y * sw + gid.x]);
        out_lin = bloom_extract_pixel(c, tmode, apol, emode, thresh, knee, src_gain, hl_lim);
    } else {
        let sx0 = min(gid.x * 2u, sw - 1u);
        let sx1 = min(sx0 + 1u, sw - 1u);
        let sy0 = min(gid.y * 2u, sh - 1u);
        let sy1 = min(sy0 + 1u, sh - 1u);
        let e00 = bloom_extract_pixel(unpack_rgba(src_buf[sy0 * sw + sx0]), tmode, apol, emode, thresh, knee, src_gain, hl_lim);
        let e10 = bloom_extract_pixel(unpack_rgba(src_buf[sy0 * sw + sx1]), tmode, apol, emode, thresh, knee, src_gain, hl_lim);
        let e01 = bloom_extract_pixel(unpack_rgba(src_buf[sy1 * sw + sx0]), tmode, apol, emode, thresh, knee, src_gain, hl_lim);
        let e11 = bloom_extract_pixel(unpack_rgba(src_buf[sy1 * sw + sx1]), tmode, apol, emode, thresh, knee, src_gain, hl_lim);
        out_lin = (e00 + e10 + e01 + e11) * 0.25;
    }
    dst_buf[gid.y * dw + gid.x] = pack_rgba(vec4<f32>(lin_to_srgb3(out_lin), 1.0));
}

fn srgb_to_lin3_fast(c: vec3<f32>) -> vec3<f32> {
    let x = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    return x * (x * (x * 0.305306011 + 0.682171111) + 0.012522878);
}

fn sample_src_lin_fast_black(fx: f32, fy: f32, w: i32, h: i32) -> vec3<f32> {
    if (fx < -0.5 || fy < -0.5 || fx > f32(w) - 0.5 || fy > f32(h) - 0.5) {
        return vec3<f32>(0.0);
    }
    let ix = clamp(i32(round(fx)), 0, w - 1);
    let iy = clamp(i32(round(fy)), 0, h - 1);
    return srgb_to_lin3_fast(unpack_rgba(src_buf[u32(iy) * u32(w) + u32(ix)]).xyz);
}

@compute @workgroup_size(16, 16)
fn cs_glare_streaks(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let count = max(u.u0.z, 1u);
    let unidir = (u.u0.w & 1u) != 0u;
    let chroma = clamp(u.f0.x, 0.0, 1.0);
    let base_ang = u.f0.y;
    let len_px = max(u.f0.z, 2.0);
    let decay = clamp(u.f0.w, 0.1, 0.995);
    let steps = clamp(i32(round(len_px * 0.35)), 6, 28);
    let exp_rate = max(3.5 - decay * 2.5, 0.15);
    var sum = vec3<f32>(0.0);
    var w_tot = 0.0;
    let fx0 = f32(gid.x);
    let fy0 = f32(gid.y);
    for (var k = 0u; k < count; k = k + 1u) {
        var ang: f32;
        if (unidir) {
            ang = base_ang + f32(k) * 6.28318530 / f32(count);
        } else {
            ang = base_ang + f32(k) * 1.57079633;
        }
        let dx = cos(ang);
        let dy = sin(ang);
        for (var s = 1; s <= steps; s = s + 1) {
            let t = f32(s) / f32(steps);
            let wgt = exp(-t * exp_rate);
            let dist = t * len_px;
            if (chroma > 1e-3) {
                let dr = dist * (1.0 + chroma * 0.2);
                let db = dist * (1.0 - chroma * 0.2);
                let pr = sample_src_lin_fast_black(fx0 + dx * dr, fy0 + dy * dr, w, h);
                let pg = sample_src_lin_fast_black(fx0 + dx * dist, fy0 + dy * dist, w, h);
                let pb = sample_src_lin_fast_black(fx0 + dx * db, fy0 + dy * db, w, h);
                sum = sum + vec3<f32>(pr.x, pg.y, pb.z) * wgt;
                w_tot = w_tot + wgt;
                if (!unidir) {
                    let pr2 = sample_src_lin_fast_black(fx0 - dx * dr, fy0 - dy * dr, w, h);
                    let pg2 = sample_src_lin_fast_black(fx0 - dx * dist, fy0 - dy * dist, w, h);
                    let pb2 = sample_src_lin_fast_black(fx0 - dx * db, fy0 - dy * db, w, h);
                    sum = sum + vec3<f32>(pr2.x, pg2.y, pb2.z) * wgt;
                    w_tot = w_tot + wgt;
                }
            } else {
                sum = sum + sample_src_lin_fast_black(fx0 + dx * dist, fy0 + dy * dist, w, h) * wgt;
                w_tot = w_tot + wgt;
                if (!unidir) {
                    sum = sum + sample_src_lin_fast_black(fx0 - dx * dist, fy0 - dy * dist, w, h) * wgt;
                    w_tot = w_tot + wgt;
                }
            }
        }
    }
    let core = srgb_to_lin3_fast(unpack_rgba(src_buf[gid.y * u.u0.x + gid.x]).xyz);
    let acc = sum * (2.4 / max(w_tot, 1e-5)) * 0.85 + core * 0.25;
    dst_buf[gid.y * u.u0.x + gid.x] = pack_rgba(vec4<f32>(lin_to_srgb3(acc), 1.0));
}

@compute @workgroup_size(16, 16)
fn cs_glare_sun_beams(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let cx = u.f0.x * f32(w);
    let cy = u.f0.y * f32(h);
    let frac_len = clamp(u.f0.z / 240.0, 0.05, 0.75);
    let step_decay = 0.90 + clamp(u.f0.w, 0.1, 0.96) * 0.08;
    let fx0 = f32(gid.x);
    let fy0 = f32(gid.y);
    let vx = cx - fx0;
    let vy = cy - fy0;
    var acc = vec3<f32>(0.0);
    var w_tot = 0.0;
    var wgt = 1.0;
    for (var s = 0; s < 28; s = s + 1) {
        let t = (f32(s) * (1.0 / 28.0)) * frac_len;
        acc = acc + sample_src_lin_black(fx0 + vx * t, fy0 + vy * t, w, h) * wgt;
        w_tot = w_tot + wgt;
        wgt = wgt * step_decay;
    }
    let inv = 1.45 / max(w_tot, 1e-5);
    dst_buf[gid.y * u.u0.x + gid.x] = pack_rgba(vec4<f32>(lin_to_srgb3(acc * inv), 1.0));
}

const GHOST_SCALES = array<f32, 8>(-0.55, -1.15, -0.28, 0.62, -1.65, -0.82, 0.35, -2.10);
const GHOST_TINTS = array<vec3<f32>, 8>(
    vec3<f32>(0.85, 1.00, 1.25),
    vec3<f32>(1.25, 0.85, 0.65),
    vec3<f32>(0.65, 1.25, 0.95),
    vec3<f32>(1.15, 0.70, 1.20),
    vec3<f32>(0.75, 0.95, 1.30),
    vec3<f32>(1.30, 1.05, 0.60),
    vec3<f32>(0.80, 1.20, 1.15),
    vec3<f32>(1.10, 0.75, 0.95)
);

@compute @workgroup_size(16, 16)
fn cs_glare_ghosts(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let gcnt = clamp(u.u0.z, 1u, 8u);
    let cx = u.f0.x * f32(w);
    let cy = u.f0.y * f32(h);
    let disp = 1.0 + clamp(u.f0.z, 0.0, 1.0) * 0.14;
    let inv_disp = 1.0 / disp;
    let dx = f32(gid.x) - cx;
    let dy = f32(gid.y) - cy;
    var acc = vec3<f32>(0.0);
    for (var gi = 0u; gi < gcnt; gi = gi + 1u) {
        let sc_g = GHOST_SCALES[gi];
        let gt = GHOST_TINTS[gi];
        let pr = sample_src_lin_black(cx + dx * sc_g * disp, cy + dy * sc_g * disp, w, h);
        let pg = sample_src_lin_black(cx + dx * sc_g, cy + dy * sc_g, w, h);
        let pb = sample_src_lin_black(cx + dx * sc_g * inv_disp, cy + dy * sc_g * inv_disp, w, h);
        let att = 0.55 / (f32(gi) * 0.35 + 1.0);
        acc = acc + vec3<f32>(pr.x * gt.x, pg.y * gt.y, pb.z * gt.z) * att;
    }
    dst_buf[gid.y * u.u0.x + gid.x] = pack_rgba(vec4<f32>(lin_to_srgb3(acc), 1.0));
}

// Shared-memory separable horizontal Gaussian/Box/Linear-Mask blur (16x8 workgroup, 9 KiB tile)
@compute @workgroup_size(16, 8)
fn cs_blur_h(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wg_id: vec3<u32>,
) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    let mode = u.u0.z; // 0=Gaussian sRGB-lin, 1=Box sRGB-lin, 2=Gaussian raw linear (masks)
    let is_box = mode == 1u;
    let is_raw_lin = mode == 2u;
    let sigma = u.f0.y;
    let rad = select(min(i32(ceil(select(sigma * 2.5, sigma, is_box))), 28), 0, sigma < 0.2);
    let tile_w = 16 + 2 * rad;
    let row_y = clamp(i32(wg_id.y * 8u + lid.y), 0, max(h - 1, 0));
    let row_off = u32(row_y) * u.u0.x;
    let base_x = i32(wg_id.x * 16u) - rad;
    let row_tile = lid.y * 72u;

    for (var tx = i32(lid.x); tx < tile_w; tx = tx + 16) {
        let sx = clamp(base_x + tx, 0, max(w - 1, 0));
        let c = unpack_rgba(src_buf[row_off + u32(sx)]);
        var v: vec4<f32>;
        if (is_raw_lin) {
            v = c;
        } else {
            v = vec4<f32>(srgb_to_lin3(c.xyz) * c.w, c.w);
        }
        blur_tile[row_tile + u32(tx)] = v;
    }
    workgroupBarrier();

    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    if (rad == 0) {
        dst_buf[idx] = src_buf[idx];
        return;
    }
    let cx = i32(lid.x) + rad;
    var acc = blur_tile[row_tile + u32(cx)];
    var wsum = 1.0;
    if (is_box) {
        for (var d = 1; d <= rad; d = d + 1) {
            acc = acc + blur_tile[row_tile + u32(cx - d)] + blur_tile[row_tile + u32(cx + d)];
            wsum = wsum + 2.0;
        }
    } else {
        let inv2s2 = 1.0 / max(2.0 * sigma * sigma, 0.01);
        let g0 = exp(-inv2s2);
        let g1 = g0 * g0;
        var wgt = 1.0;
        var sw = g0;
        for (var d = 1; d <= rad; d = d + 1) {
            wgt = wgt * sw;
            sw = sw * g1;
            acc = acc + (blur_tile[row_tile + u32(cx - d)] + blur_tile[row_tile + u32(cx + d)]) * wgt;
            wsum = wsum + 2.0 * wgt;
        }
    }
    acc = acc / max(wsum, 1e-6);
    if (is_raw_lin) {
        dst_buf[idx] = pack_rgba(acc);
    } else if (acc.w <= 1e-4) {
        dst_buf[idx] = 0u;
    } else {
        dst_buf[idx] = pack_rgba(vec4<f32>(lin_to_srgb3(acc.xyz / acc.w), acc.w));
    }
}

// Shared-memory separable vertical Gaussian/Box/Linear-Mask blur (8x16 workgroup, 9 KiB tile)
@compute @workgroup_size(8, 16)
fn cs_blur_v(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wg_id: vec3<u32>,
) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    let mode = u.u0.z;
    let is_box = mode == 1u;
    let is_raw_lin = mode == 2u;
    let sigma = u.f0.y;
    let do_blend = u.f0.z > 0.5;
    let rad = select(min(i32(ceil(select(sigma * 2.5, sigma, is_box))), 28), 0, sigma < 0.2);
    let tile_h = 16 + 2 * rad;
    let col_x = clamp(i32(wg_id.x * 8u + lid.x), 0, max(w - 1, 0));
    let base_y = i32(wg_id.y * 16u) - rad;

    for (var ty = i32(lid.y); ty < tile_h; ty = ty + 16) {
        let sy = clamp(base_y + ty, 0, max(h - 1, 0));
        let c = unpack_rgba(src_buf[u32(sy) * u.u0.x + u32(col_x)]);
        var v: vec4<f32>;
        if (is_raw_lin) {
            v = c;
        } else {
            v = vec4<f32>(srgb_to_lin3(c.xyz) * c.w, c.w);
        }
        blur_tile[u32(ty) * 8u + lid.x] = v;
    }
    workgroupBarrier();

    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    var blurred: vec4<f32>;
    if (rad == 0) {
        blurred = unpack_rgba(src_buf[idx]);
    } else {
        let cy = i32(lid.y) + rad;
        var acc = blur_tile[u32(cy) * 8u + lid.x];
        var wsum = 1.0;
        if (is_box) {
            for (var d = 1; d <= rad; d = d + 1) {
                acc = acc + blur_tile[u32(cy - d) * 8u + lid.x] + blur_tile[u32(cy + d) * 8u + lid.x];
                wsum = wsum + 2.0;
            }
        } else {
            let inv2s2 = 1.0 / max(2.0 * sigma * sigma, 0.01);
            let g0 = exp(-inv2s2);
            let g1 = g0 * g0;
            var wgt = 1.0;
            var sw = g0;
            for (var d = 1; d <= rad; d = d + 1) {
                wgt = wgt * sw;
                sw = sw * g1;
                acc = acc + (blur_tile[u32(cy - d) * 8u + lid.x] + blur_tile[u32(cy + d) * 8u + lid.x]) * wgt;
                wsum = wsum + 2.0 * wgt;
            }
        }
        acc = acc / max(wsum, 1e-6);
        if (is_raw_lin) {
            blurred = acc;
        } else if (acc.w <= 1e-4) {
            blurred = vec4<f32>(0.0);
        } else {
            blurred = vec4<f32>(lin_to_srgb3(acc.xyz / acc.w), acc.w);
        }
    }
    if (do_blend) {
        let orig = unpack_rgba(aux_buf[idx]);
        dst_buf[idx] = pack_rgba(apply_layer_blend(orig, blurred, u.f0.x, u.u0.w));
    } else {
        dst_buf[idx] = pack_rgba(blurred);
    }
}

fn tonemap_vec(e: vec3<f32>, gain: f32, mode: u32) -> vec3<f32> {
    let c = max(e * gain, vec3<f32>(0.0));
    if (mode == 2u) { return min(c, vec3<f32>(1.0)); }
    if (mode == 1u) {
        let m = max(c.x, max(c.y, c.z));
        if (m <= 1e-6) { return vec3<f32>(0.0); }
        return c / (1.0 + m);
    }
    let knee = 0.80; let span = 0.20;
    let rx = select(knee + span * ((c.x - knee) / (span + c.x - knee)), c.x, c.x <= knee);
    let ry = select(knee + span * ((c.y - knee) / (span + c.y - knee)), c.y, c.y <= knee);
    let rz = select(knee + span * ((c.z - knee) / (span + c.z - knee)), c.z, c.z <= knee);
    return vec3<f32>(rx, ry, rz);
}

@compute @workgroup_size(16, 16)
fn cs_bloom_combine(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = u.u0.x; let h = u.u0.y;
    if (gid.x >= w || gid.y >= h) { return; }
    let idx = gid.y * w + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    let gw = select(w, u.u1.z, u.u1.z > 0u);
    let gh = select(h, u.u1.w, u.u1.w > 0u);
    var g: vec3<f32>;
    if (gw == w && gh == h) {
        g = srgb_to_lin3(unpack_rgba(aux_buf[idx]).xyz);
    } else {
        // Bilinear linear-light upsample from half-res glow buffer
        let fx = (f32(gid.x) + 0.5) * (f32(gw) / f32(w)) - 0.5;
        let fy = (f32(gid.y) + 0.5) * (f32(gh) / f32(h)) - 0.5;
        let x0 = i32(floor(fx)); let y0 = i32(floor(fy));
        let tx = fx - f32(x0); let ty = fy - f32(y0);
        let cx0 = u32(clamp(x0, 0, i32(gw) - 1));
        let cx1 = u32(clamp(x0 + 1, 0, i32(gw) - 1));
        let cy0 = u32(clamp(y0, 0, i32(gh) - 1));
        let cy1 = u32(clamp(y0 + 1, 0, i32(gh) - 1));
        let c00 = srgb_to_lin3(unpack_rgba(aux_buf[cy0 * gw + cx0]).xyz);
        let c10 = srgb_to_lin3(unpack_rgba(aux_buf[cy0 * gw + cx1]).xyz);
        let c01 = srgb_to_lin3(unpack_rgba(aux_buf[cy1 * gw + cx0]).xyz);
        let c11 = srgb_to_lin3(unpack_rgba(aux_buf[cy1 * gw + cx1]).xyz);
        g = mix(mix(c00, c10, tx), mix(c01, c11, tx), ty);
    }
    let tmap = u.u0.z; let apol = u.u1.x;
    let glow_only = (u.u1.y & 1u) != 0u;
    let comp_mode = (u.u1.y >> 1u) & 3u;
    let intensity = u.f0.y; let gain = u.f0.z;
    let tint_sum = u.f1.x + u.f1.y + u.f1.z;
    let tint = select(vec3<f32>(1.0), u.f1.xyz, tint_sum > 1e-4);
    if (!glow_only && intensity <= 1e-6 && abs(gain - 1.0) <= 1e-5 && apol == 0u) {
        dst_buf[idx] = pack_rgba(apply_layer_blend(orig, orig, u.f0.x, u.u0.w));
        return;
    }
    if (apol == 0u && orig.w <= 1e-4) {
        dst_buf[idx] = 0u;
        return;
    }
    let e = srgb_to_lin3(orig.xyz);
    let gt = g * intensity * tint;
    var lin: vec3<f32>;
    if (glow_only) {
        lin = gt;
    } else if (comp_mode == 1u) {
        lin = max(e, gt);
    } else if (comp_mode == 2u) {
        let f = clamp(intensity, 0.0, 1.0);
        lin = max(e * (1.0 - f * 0.25) + gt, vec3<f32>(0.0));
    } else if (comp_mode == 3u) {
        lin = vec3<f32>(1.0) - (vec3<f32>(1.0) - min(e, vec3<f32>(1.0))) * (vec3<f32>(1.0) - min(gt, vec3<f32>(1.0)));
    } else {
        lin = e + gt;
    }
    let mapped = tonemap_vec(lin, gain, tmap);
    var out_a = orig.w;
    if (apol == 2u) { out_a = 1.0; }
    else if (apol == 1u) {
        let ga = clamp(max(gt.x, max(gt.y, gt.z)), 0.0, 1.0);
        out_a = max(orig.w, ga);
    }
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(lin_to_srgb3(mapped), out_a), u.f0.x, u.u0.w));
}

// 6. Sharpen Combine
@compute @workgroup_size(16, 16)
fn cs_sharpen_combine(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = u.u0.x; let h = u.u0.y;
    if (gid.x >= w || gid.y >= h) { return; }
    let idx = gid.y * w + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    let bl = unpack_rgba(aux_buf[idx]);
    let luma_only = u.u0.z != 0u;
    let gain = u.f0.y * 1.65;
    let thresh = u.f0.z;
    let limit = clamp(u.f0.w * 0.45, 0.005, 1.0);
    var rgb = orig.xyz;
    if (luma_only) {
        let diff = luma709(orig.xyz) - luma709(bl.xyz);
        if (abs(diff) > thresh) {
            rgb = clamp(orig.xyz + vec3<f32>(clamp(diff * gain, -limit, limit)), vec3<f32>(0.0), vec3<f32>(1.0));
        }
    } else {
        let diff = orig.xyz - bl.xyz;
        let dr = select(0.0, clamp(diff.x * gain, -limit, limit), abs(diff.x) > thresh);
        let dg = select(0.0, clamp(diff.y * gain, -limit, limit), abs(diff.y) > thresh);
        let db = select(0.0, clamp(diff.z * gain, -limit, limit), abs(diff.z) > thresh);
        rgb = clamp(orig.xyz + vec3<f32>(dr, dg, db), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(rgb, orig.w), u.f0.x, u.u0.w));
}

// 7. Sobel / Scharr / Prewitt / Laplacian Edge
fn luma_at(x: i32, y: i32, w: i32, h: i32) -> f32 {
    let sx = clamp(x, 0, w - 1);
    let sy = clamp(y, 0, h - 1);
    return luma709(unpack_rgba(src_buf[u32(sy) * u32(w) + u32(sx)]).xyz);
}

@compute @workgroup_size(16, 16)
fn cs_sobel(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    let orig = unpack_rgba(aux_buf[idx]);
    let xi = i32(gid.x); let yi = i32(gid.y);
    let op = u.u0.z; let disp = u.u1.x; let inv = u.u1.y != 0u;
    let strength = u.f0.y; let thresh = u.f0.z;
    let tl = luma_at(xi - 1, yi - 1, w, h); let tc = luma_at(xi, yi - 1, w, h); let tr = luma_at(xi + 1, yi - 1, w, h);
    let ml = luma_at(xi - 1, yi, w, h);     let mc = luma_at(xi, yi, w, h);     let mr = luma_at(xi + 1, yi, w, h);
    let bl = luma_at(xi - 1, yi + 1, w, h); let bc = luma_at(xi, yi + 1, w, h); let br = luma_at(xi + 1, yi + 1, w, h);
    var gx = 0.0; var gy = 0.0; var mag = 0.0;
    if (op == 1u) {
        gx = (-3.0 * tl - 10.0 * ml - 3.0 * bl + 3.0 * tr + 10.0 * mr + 3.0 * br) / 16.0;
        gy = (-3.0 * tl - 10.0 * tc - 3.0 * tr + 3.0 * bl + 10.0 * bc + 3.0 * br) / 16.0;
        mag = sqrt(gx * gx + gy * gy) * 2.2;
    } else if (op == 2u) {
        gx = (-tl - ml - bl + tr + mr + br) / 3.0;
        gy = (-tl - tc - tr + bl + bc + br) / 3.0;
        mag = sqrt(gx * gx + gy * gy) * 2.0;
    } else if (op == 3u) {
        mag = abs(-4.0 * mc + ml + mr + tc + bc) * 2.5;
    } else {
        gx = (-tl - 2.0 * ml - bl + tr + 2.0 * mr + br) / 4.0;
        gy = (-tl - 2.0 * tc - tr + bl + 2.0 * bc + br) / 4.0;
        mag = sqrt(gx * gx + gy * gy) * 2.0;
    }
    var e = clamp((mag - thresh) / max(1.0 - thresh, 0.05), 0.0, 1.0);
    if (inv) { e = 1.0 - e; }
    var rgb: vec3<f32>;
    if (disp == 1u) { rgb = vec3<f32>(e * strength); }
    else if (disp == 2u) { rgb = vec3<f32>(1.0 - e * strength); }
    else if (disp == 3u) {
        let ang = atan2(gy, gx);
        rgb = vec3<f32>(0.5 + 0.5 * cos(ang), 0.5 + 0.5 * sin(ang), 1.0 - 0.5 * cos(ang)) * (e * strength);
    } else {
        rgb = orig.xyz * (1.0 - e * strength);
    }
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(rgb, orig.w), u.f0.x, u.u0.w));
}

// 8. Film Grain
@compute @workgroup_size(16, 16)
fn cs_film_grain(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = u.u0.x; let h = u.u0.y;
    if (gid.x >= w || gid.y >= h) { return; }
    let idx = gid.y * w + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    let amount = u.f0.y; let inv_sz = 1.0 / max(u.f0.z, 0.5);
    let chroma_mix = u.f0.w; let guard = u.f1.x;
    let s0 = u.u1.x; let s1 = u.u1.y;
    let l = luma709(orig.xyz);
    let resp = (1.0 - guard) + guard * (4.0 * l * (1.0 - l));
    let fx = f32(gid.x) * inv_sz; let fy = f32(gid.y) * inv_sz;
    let mono = smooth_noise_2d(fx, fy, s0, s1);
    var nr = mono; var ng = mono; var nb = mono;
    if (chroma_mix > 0.01) {
        nr = mix(mono, smooth_noise_2d(fx + 19.3, fy + 7.1, s0 ^ 0x111u, s1), chroma_mix);
        ng = mix(mono, smooth_noise_2d(fx + 43.7, fy + 29.5, s0 ^ 0x222u, s1), chroma_mix);
        nb = mix(mono, smooth_noise_2d(fx + 71.1, fy + 53.9, s0 ^ 0x333u, s1), chroma_mix);
    }
    let amp = amount * resp;
    let rgb = clamp(orig.xyz + vec3<f32>(nr, ng, nb) * amp, vec3<f32>(0.0), vec3<f32>(1.0));
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(rgb, orig.w), u.f0.x, u.u0.w));
}

// 9. Pixelate (Square nearest / Hex / Diamond + LCD Grid Outline)
@compute @workgroup_size(16, 16)
fn cs_pixelate(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    let shape = u.u0.z; let cw = max(u.u1.x, 1u); let ch = max(u.u1.y, 1u);
    let outline = u.f0.y;
    var c: vec4<f32>;
    var dim = 1.0;
    if (shape == 1u) {
        let r = max(f32(cw) * 0.62, 2.0);
        let dxs = r * 1.5; let dys = r * 1.7320508;
        let col = round(f32(gid.x) / dxs);
        let y_off = select(0.0, dys * 0.5, (i32(col) & 1) != 0);
        let row_i = round((f32(gid.y) - y_off) / dys);
        let cx = clamp(col * dxs, 0.0, f32(w - 1));
        let cy = clamp(row_i * dys + y_off, 0.0, f32(h - 1));
        c = sample_src_nearest(i32(cx), i32(cy), w, h, 0u);
        let dist = sqrt((f32(gid.x) - cx) * (f32(gid.x) - cx) + (f32(gid.y) - cy) * (f32(gid.y) - cy));
        if (outline > 0.01 && dist > r * 0.80) { dim = 1.0 - outline * 0.85; }
    } else if (shape == 2u) {
        let s = max(f32(cw), 2.0);
        let uu = (f32(gid.x) + f32(gid.y)) / s;
        let vv = (f32(gid.x) - f32(gid.y)) / s;
        let cu = floor(uu) + 0.5; let cv = floor(vv) + 0.5;
        let cx = clamp((cu + cv) * 0.5 * s, 0.0, f32(w - 1));
        let cy = clamp((cu - cv) * 0.5 * s, 0.0, f32(h - 1));
        c = sample_src_nearest(i32(cx), i32(cy), w, h, 0u);
        let edge = max(abs(uu - cu), abs(vv - cv));
        if (outline > 0.01 && edge > 0.42) { dim = 1.0 - outline * 0.85; }
    } else {
        let bx = (gid.x / cw) * cw + cw / 2u;
        let by = (gid.y / ch) * ch + ch / 2u;
        c = sample_src_nearest(i32(bx), i32(by), w, h, 0u);
        if (outline > 0.01 && ((cw >= 3u && (gid.x % cw) == 0u) || (ch >= 3u && (gid.y % ch) == 0u))) {
            dim = 1.0 - outline * 0.85;
        }
    }
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(c.xyz * dim, c.w), u.f0.x, u.u0.w));
}

// 10. Ordered / Matrix / Blue Noise / Halftone Dithering (RGB555 LUT Quantization + Pixel Scale!)
const CLUSTERED_DOT_4 = array<u32, 16>(
    12u, 5u, 6u, 13u,
    4u, 0u, 1u, 7u,
    11u, 3u, 2u, 8u,
    15u, 10u, 9u, 14u
);
const CLUSTERED_DOT_8 = array<u32, 64>(
    24u, 10u, 12u, 26u, 35u, 47u, 49u, 37u,
    8u, 0u, 2u, 14u, 45u, 59u, 61u, 51u,
    22u, 6u, 4u, 16u, 43u, 57u, 63u, 53u,
    30u, 20u, 18u, 28u, 33u, 41u, 55u, 39u,
    34u, 46u, 48u, 36u, 25u, 11u, 13u, 27u,
    44u, 58u, 60u, 50u, 9u, 1u, 3u, 15u,
    42u, 56u, 62u, 52u, 23u, 7u, 5u, 17u,
    32u, 40u, 54u, 38u, 31u, 21u, 19u, 29u
);
const DIAGONAL_4 = array<u32, 16>(
    0u, 4u, 8u, 12u,
    13u, 1u, 5u, 9u,
    10u, 14u, 2u, 6u,
    7u, 11u, 15u, 3u
);
const HORIZ_4 = array<u32, 16>(
    0u, 1u, 2u, 3u,
    8u, 9u, 10u, 11u,
    4u, 5u, 6u, 7u,
    12u, 13u, 14u, 15u
);
const VERT_4 = array<u32, 16>(
    0u, 8u, 4u, 12u,
    1u, 9u, 5u, 13u,
    2u, 10u, 6u, 14u,
    3u, 11u, 7u, 15u
);
const CROSSHATCH_8 = array<u32, 64>(
    0u, 16u, 32u, 48u, 4u, 20u, 36u, 52u,
    56u, 8u, 24u, 40u, 60u, 12u, 28u, 44u,
    40u, 56u, 1u, 17u, 44u, 60u, 5u, 21u,
    24u, 48u, 57u, 9u, 28u, 52u, 61u, 13u,
    18u, 34u, 50u, 2u, 22u, 38u, 54u, 6u,
    10u, 26u, 42u, 58u, 14u, 30u, 46u, 62u,
    3u, 19u, 35u, 51u, 7u, 23u, 39u, 55u,
    59u, 11u, 27u, 43u, 63u, 15u, 31u, 47u
);

fn bayer_rec(x: u32, y: u32, bits: u32) -> f32 {
    let yx = y ^ x;
    var m = 0u;
    for (var i = 0u; i < bits; i = i + 1u) {
        let by = (yx >> i) & 1u;
        let bx = (x >> i) & 1u;
        m = (m << 2u) | (by << 1u) | bx;
    }
    let total = f32(1u << (bits * 2u));
    return (f32(m) + 0.5) / total;
}

fn sample_dither_threshold(px: i32, py: i32, algo: u32, pscale: i32, ox: i32, oy: i32, frame: u32, tmode: u32, h_cell: f32, h_ang: f32, h_shape: u32, h_asp: f32, h_gain: f32, s0: u32) -> f32 {
    var sx = (px + ox) / max(pscale, 1);
    var sy = (py + oy) / max(pscale, 1);
    var fseed = s0;
    if (tmode == 1u) {
        sx = sx + i32(fract(f32(frame) * 0.7548777) * 64.0);
        sy = sy + i32(fract(f32(frame) * 0.5698403) * 64.0);
    } else if (tmode == 2u) {
        fseed = fseed + frame * 2654435761u;
    }
    let ux = u32(((sx % 64) + 64) % 64);
    let uy = u32(((sy % 64) + 64) % 64);
    switch (algo) {
        case 0u: { return 0.5; }
        case 1u: { return bayer_rec(ux & 1u, uy & 1u, 1u); }
        case 2u: { return bayer_rec(ux & 3u, uy & 3u, 2u); }
        case 3u: { return bayer_rec(ux & 7u, uy & 7u, 3u); }
        case 4u: { return bayer_rec(ux & 15u, uy & 15u, 4u); }
        case 5u: { return (f32(extra_buf[uy * 64u + ux]) + 0.5) * (1.0 / 4096.0); }
        case 6u: {
            if (tmode == 0u) { return (f32(extra_buf[uy * 64u + ux]) + 0.5) * (1.0 / 4096.0); }
            let fx = (ux + u32(fract(f32(frame) * 0.7548777) * 64.0)) & 63u;
            let fy = (uy + u32(fract(f32(frame) * 0.5698403) * 64.0)) & 63u;
            return (f32(extra_buf[fy * 64u + fx]) + 0.5) * (1.0 / 4096.0);
        }
        case 7u: { return (f32(CLUSTERED_DOT_4[(uy & 3u) * 4u + (ux & 3u)]) + 0.5) / 16.0; }
        case 8u: { return (f32(CLUSTERED_DOT_8[(uy & 7u) * 8u + (ux & 7u)]) + 0.5) / 64.0; }
        case 9u: { return (f32(DIAGONAL_4[(uy & 3u) * 4u + (ux & 3u)]) + 0.5) / 16.0; }
        case 10u: { return (f32(HORIZ_4[(uy & 3u) * 4u + (ux & 3u)]) + 0.5) / 16.0; }
        case 11u: { return (f32(VERT_4[(uy & 3u) * 4u + (ux & 3u)]) + 0.5) / 16.0; }
        case 12u: { return (f32(CROSSHATCH_8[(uy & 7u) * 8u + (ux & 7u)]) + 0.5) / 64.0; }
        case 13u: {
            let fxf = f32(sx) + f32(frame % 64u) * 5.588238;
            let fyf = f32(sy) + f32(frame % 64u) * 5.588238;
            return fract(52.982918 * fract(0.06711056 * fxf + 0.00583715 * fyf));
        }
        case 14u: { return hash_u32(sx, sy, fseed, 0x9E3779B9u); }
        case 15u: {
            let ca = cos(h_ang); let sa = sin(h_ang);
            let inv_c = 1.0 / max(h_cell, 2.0);
            let rx = (f32(px) * ca - f32(py) * sa) * inv_c;
            let ry = (f32(px) * sa + f32(py) * ca) * inv_c / clamp(h_asp, 0.2, 5.0);
            let uu = fract(rx) * 2.0 - 1.0;
            let vv = fract(ry) * 2.0 - 1.0;
            var sp = 0.5 * (1.0 - cos(uu * 3.14159265) * cos(vv * 3.14159265));
            if (h_shape == 1u) { sp = (abs(uu) + abs(vv)) * 0.5; }
            else if (h_shape == 2u) { sp = abs(vv); }
            else if (h_shape == 3u) { sp = min(abs(uu), abs(vv)); }
            else if (h_shape == 4u) { sp = clamp((uu * uu + vv * vv) * 0.5, 0.0, 1.0); }
            return clamp(sp - clamp(h_gain, -0.5, 0.5), 0.0, 1.0);
        }
        default: {
            // ClusteredDot / Diagonal / Lines / Crosshatch fallback via Bayer4/8-equivalent crisp threshold
            return bayer_rec(ux & 7u, uy & 7u, 3u);
        }
    }
}

fn srgb_to_oklab(rgb: vec3<f32>) -> vec3<f32> {
    let lin = srgb_to_lin3(rgb);
    let l = 0.41222147 * lin.x + 0.53633254 * lin.y + 0.05144599 * lin.z;
    let m = 0.21190350 * lin.x + 0.68069955 * lin.y + 0.10739696 * lin.z;
    let s = 0.08830246 * lin.x + 0.28171884 * lin.y + 0.62997870 * lin.z;
    let l_ = pow(max(l, 0.0), 1.0 / 3.0);
    let m_ = pow(max(m, 0.0), 1.0 / 3.0);
    let s_ = pow(max(s, 0.0), 1.0 / 3.0);
    return vec3<f32>(
        0.21045426 * l_ + 0.79361779 * m_ - 0.00407205 * s_,
        1.97799850 * l_ - 2.42859221 * m_ + 0.45059371 * s_,
        0.02590404 * l_ + 0.78277177 * m_ - 0.80867577 * s_
    );
}

fn cielab_f(t: f32) -> f32 {
    let tv = max(t, 0.0);
    if (tv > 0.00885645168) {
        return pow(tv, 1.0 / 3.0);
    }
    return (903.296296 * tv + 16.0) * (1.0 / 116.0);
}

fn srgb_to_cielab(rgb: vec3<f32>) -> vec3<f32> {
    let lin = srgb_to_lin3(rgb);
    let x = (0.4124564 * lin.x + 0.3575761 * lin.y + 0.1804375 * lin.z) / 0.95047;
    let y = 0.2126729 * lin.x + 0.7151522 * lin.y + 0.0721750 * lin.z;
    let z = (0.0193339 * lin.x + 0.1191920 * lin.y + 0.9503041 * lin.z) / 1.08883;
    let fx = cielab_f(x);
    let fy = cielab_f(y);
    let fz = cielab_f(z);
    return vec3<f32>(1.16 * fy - 0.16, 5.0 * (fx - fy), 2.0 * (fy - fz));
}

fn to_work_space(rgb: vec3<f32>, cspace: u32) -> vec3<f32> {
    switch (cspace) {
        case 0u: { return srgb_to_oklab(rgb); }
        case 1u: { return srgb_to_cielab(rgb); }
        case 2u: { return srgb_to_lin3(rgb); }
        default: { return rgb; }
    }
}

fn color_dist_sq(a: vec3<f32>, b: vec3<f32>, cspace: u32) -> f32 {
    let d = a - b;
    if (cspace == 4u) {
        let rm = 0.5 * (a.x + b.x);
        return (2.0 + rm) * d.x * d.x + 4.0 * d.y * d.y + (3.0 - rm) * d.z * d.z;
    }
    return dot(d, d);
}

fn dither_lut_idx(adj: vec3<f32>) -> u32 {
    let r5 = u32(clamp(adj.x * 31.0 + 0.5, 0.0, 31.0));
    let g5 = u32(clamp(adj.y * 31.0 + 0.5, 0.0, 31.0));
    let b5 = u32(clamp(adj.z * 31.0 + 0.5, 0.0, 31.0));
    let lut_i = (r5 << 10u) | (g5 << 5u) | b5;
    let word = extra_buf[4096u + (lut_i >> 2u)];
    return (word >> ((lut_i & 3u) * 8u)) & 255u;
}

fn dither_exact_idx(rgb: vec3<f32>, cspace: u32, pal_len: u32) -> u32 {
    let w = to_work_space(rgb, cspace);
    var best_i = 0u;
    var best_d = 1e30;
    for (var i = 0u; i < pal_len; i = i + 1u) {
        let off = 12544u + i * 3u;
        let pw = vec3<f32>(
            bitcast<f32>(extra_buf[off]),
            bitcast<f32>(extra_buf[off + 1u]),
            bitcast<f32>(extra_buf[off + 2u])
        );
        let d = color_dist_sq(w, pw, cspace);
        if (d < best_d) {
            best_d = d;
            best_i = i;
        }
    }
    return best_i;
}

@compute @workgroup_size(16, 16)
fn cs_dither_ordered(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = u.u0.x; let h = u.u0.y;
    if (gid.x >= w || gid.y >= h) { return; }
    let idx = gid.y * w + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    let algo = u.u0.z;
    let pscale = max(u.u1.x, 1u);
    let pat_scale = i32(max(u.u1.y, 1u));
    let frame = u.u1.z;
    let flags = u.u1.w;
    let tmode = flags & 3u;
    let invert = ((flags >> 2u) & 1u) != 0u;
    let h_shape = (flags >> 3u) & 7u;
    let kmode = (flags >> 6u) & 3u;
    let cspace = (flags >> 8u) & 7u;
    let exact_q = ((flags >> 11u) & 1u) != 0u;
    let decorr = ((flags >> 12u) & 1u) != 0u;
    let pal_len = clamp((flags >> 16u) & 511u, 1u, 256u);
    let spread = u.f0.y;
    let bias = u.f0.z;
    let ox = i32(u.f0.w);
    let oy = i32(u.f1.x);
    let noise_jit = u.f2.y;
    let s0 = u32(u.f2.z) | (u32(u.f2.w) << 16u);

    // Sample downscaled block box-average when pixel_scale > 1 (exact adjust::downsample_box parity!)
    let dx = gid.x / pscale;
    let dy = gid.y / pscale;
    var src_c: vec4<f32>;
    if (pscale == 1u) {
        src_c = orig;
    } else {
        let bx0 = dx * pscale;
        let by0 = dy * pscale;
        let bx1 = min(bx0 + pscale, w);
        let by1 = min(by0 + pscale, h);
        var sum = vec4<f32>(0.0);
        var cnt = 0.0;
        for (var yy = by0; yy < by1; yy = yy + 1u) {
            for (var xx = bx0; xx < bx1; xx = xx + 1u) {
                sum = sum + unpack_rgba(src_buf[yy * w + xx]);
                cnt = cnt + 1.0;
            }
        }
        src_c = sum / max(cnt, 1.0);
    }

    var t = sample_dither_threshold(
        i32(dx), i32(dy), algo, pat_scale, ox, oy, frame, tmode,
        u.f1.y, u.f1.z, h_shape, u.f1.w, u.f2.x, s0
    );
    if (invert) { t = 1.0 - t; }
    if (noise_jit > 0.001) {
        var jseed = s0 ^ 0xA5A55A5Au;
        if (tmode == 2u) { jseed = jseed + frame * 2654435761u; }
        let j = (hash_u32(i32(dx), i32(dy), jseed, 0x13579BDFu) - 0.5) * noise_jit;
        t = clamp(t + j, 0.0, 1.0);
    }
    let base_rgb = clamp(src_c.xyz + vec3<f32>(bias), vec3<f32>(0.0), vec3<f32>(1.0));

    var pal_idx = 0u;
    if (algo == 0u) {
        if (exact_q) {
            pal_idx = dither_exact_idx(base_rgb, cspace, pal_len);
        } else {
            pal_idx = dither_lut_idx(base_rgb);
        }
    } else if (kmode == 1u && pal_len > 1u) {
        // Krita palettize.cpp Nearest-2 perceptual color search (exact CIELAB / OkLab / Linear / Redmean / sRGB!)
        let wc = to_work_space(base_rgb, cspace);
        var i0 = 0u;
        var d0 = 1e30;
        var i1 = 0u;
        var d1 = 1e30;
        for (var i = 0u; i < pal_len; i = i + 1u) {
            let off = 12544u + i * 3u;
            let pw = vec3<f32>(
                bitcast<f32>(extra_buf[off]),
                bitcast<f32>(extra_buf[off + 1u]),
                bitcast<f32>(extra_buf[off + 2u])
            );
            let d = color_dist_sq(wc, pw, cspace);
            if (d < d0) {
                d1 = d0; i1 = i0;
                d0 = d;  i0 = i;
            } else if (d < d1) {
                d1 = d;  i1 = i;
            }
        }
        var dist0 = sqrt(max(d0, 0.0));
        var dist1 = sqrt(max(d1, 0.0));
        if (i0 > i1) {
            let ti = i0; i0 = i1; i1 = ti;
            let td = dist0; dist0 = dist1; dist1 = td;
        }
        let sp = clamp(spread, 0.0, 1.0);
        let tk = clamp(0.5 - sp * 0.5 + t * sp, 0.0, 1.0);
        let sum_d = dist0 + dist1;
        pal_idx = select(i0, i1, sum_d > 1e-6 && (dist0 / sum_d) > tk);
    } else {
        var adj: vec3<f32>;
        if (decorr) {
            var tg = sample_dither_threshold(
                i32(dx) + 19, i32(dy) + 7, algo, pat_scale, ox, oy, frame, tmode,
                u.f1.y, u.f1.z, h_shape, u.f1.w, u.f2.x, s0
            );
            var tb = sample_dither_threshold(
                i32(dx) + 41, i32(dy) + 29, algo, pat_scale, ox, oy, frame, tmode,
                u.f1.y, u.f1.z, h_shape, u.f1.w, u.f2.x, s0
            );
            if (invert) { tg = 1.0 - tg; tb = 1.0 - tb; }
            adj = clamp(base_rgb + vec3<f32>((t - 0.5) * spread, (tg - 0.5) * spread, (tb - 0.5) * spread), vec3<f32>(0.0), vec3<f32>(1.0));
        } else {
            let offset = (t - 0.5) * spread;
            adj = clamp(base_rgb + vec3<f32>(offset), vec3<f32>(0.0), vec3<f32>(1.0));
        }
        if (exact_q) {
            pal_idx = dither_exact_idx(adj, cspace, pal_len);
        } else {
            pal_idx = dither_lut_idx(adj);
        }
    }

    let pcol = unpack_rgba(extra_buf[12288u + pal_idx]);
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(pcol.xyz, src_c.w), u.f0.x, u.u0.w));
}

// 11. Generic Layer Blend Pass (used for CRT+Bloom non-default opacity/blend & identity blends)
@compute @workgroup_size(16, 16)
fn cs_layer_blend(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = u.u0.x; let h = u.u0.y;
    if (gid.x >= w || gid.y >= h) { return; }
    let idx = gid.y * w + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    let proc_c = unpack_rgba(aux_buf[idx]);
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, proc_c, u.f0.x, u.u0.w));
}

// 12. Optimized Blackwall Gateway Shaders (quarter-res L2-resident mask + precomputed adaptive spectral prism)
fn bw_hash_u(n_in: u32) -> u32 {
    var x = n_in;
    x = (x ^ 61u) ^ (x >> 16u);
    x = x + (x << 3u);
    x = x ^ (x >> 4u);
    x = x * 0x27d4eb2du;
    x = x ^ (x >> 15u);
    return x;
}

fn bw_hash1(a: u32, b: u32, c: u32) -> f32 {
    let h = bw_hash_u(a ^ bw_hash_u(b * 374761393u + c * 668265263u));
    return f32(h & 0x00ffffffu) * (1.0 / 16777216.0);
}

fn bw_vnoise(px: f32, py: f32, seed: u32) -> f32 {
    let ix = i32(floor(px));
    let iy = i32(floor(py));
    let fx = px - f32(ix);
    let fy = py - f32(iy);
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);
    let x0 = bitcast<u32>(ix) + 0x40000000u;
    let y0 = bitcast<u32>(iy) + 0x40000000u;
    let x1 = x0 + 1u;
    let y1 = y0 + 1u;
    let a = bw_hash1(x0, y0, seed);
    let b = bw_hash1(x1, y0, seed);
    let c = bw_hash1(x0, y1, seed);
    let d = bw_hash1(x1, y1, seed);
    return mix(mix(a, b, ux), mix(c, d, ux), uy);
}

fn bw_fbm(px_in: f32, py_in: f32, seed: u32) -> f32 {
    var sum = 0.0;
    var amp = 0.54;
    var fx = px_in;
    var fy = py_in;
    for (var oct = 0u; oct < 3u; oct = oct + 1u) {
        sum = sum + bw_vnoise(fx, fy, seed + oct * 97u) * amp;
        fx = fx * 2.03 + 11.7;
        fy = fy * 2.01 + 7.3;
        amp = amp * 0.5;
    }
    return sum * (1.0 / 0.945);
}

fn bw_fetch_src(w: i32, h: i32, x: i32, y: i32) -> vec3<f32> {
    let cx = clamp(x, 0, w - 1);
    let cy = clamp(y, 0, h - 1);
    return unpack_rgba(src_buf[u32(cy) * u32(w) + u32(cx)]).xyz;
}

fn bw_sample_src_bi(w: i32, h: i32, fx: f32, fy: f32) -> vec3<f32> {
    let x0 = i32(floor(fx));
    let y0 = i32(floor(fy));
    let tx = clamp(fx - f32(x0), 0.0, 1.0);
    let ty = clamp(fy - f32(y0), 0.0, 1.0);
    let cx0 = u32(clamp(x0, 0, w - 1));
    let cx1 = u32(clamp(x0 + 1, 0, w - 1));
    let cy0 = u32(clamp(y0, 0, h - 1)) * u32(w);
    let cy1 = u32(clamp(y0 + 1, 0, h - 1)) * u32(w);
    let c00 = unpack_rgba(src_buf[cy0 + cx0]).xyz;
    let c10 = unpack_rgba(src_buf[cy0 + cx1]).xyz;
    let c01 = unpack_rgba(src_buf[cy1 + cx0]).xyz;
    let c11 = unpack_rgba(src_buf[cy1 + cx1]).xyz;
    return mix(mix(c00, c10, tx), mix(c01, c11, tx), ty);
}

fn bw_sample_aux_bi(mw: i32, mh: i32, fx: f32, fy: f32) -> vec3<f32> {
    let x0 = i32(floor(fx));
    let y0 = i32(floor(fy));
    let tx = clamp(fx - f32(x0), 0.0, 1.0);
    let ty = clamp(fy - f32(y0), 0.0, 1.0);
    let cx0 = u32(clamp(x0, 0, mw - 1));
    let cx1 = u32(clamp(x0 + 1, 0, mw - 1));
    let cy0 = u32(clamp(y0, 0, mh - 1)) * u32(mw);
    let cy1 = u32(clamp(y0 + 1, 0, mh - 1)) * u32(mw);
    let c00 = unpack_rgba(aux_buf[cy0 + cx0]).xyz;
    let c10 = unpack_rgba(aux_buf[cy0 + cx1]).xyz;
    let c01 = unpack_rgba(aux_buf[cy1 + cx0]).xyz;
    let c11 = unpack_rgba(aux_buf[cy1 + cx1]).xyz;
    return mix(mix(c00, c10, tx), mix(c01, c11, tx), ty);
}

fn bw_aux_x_near(mw: i32, mh: i32, cx: u32, fy: f32) -> f32 {
    let cy = u32(clamp(i32(round(fy)), 0, mh - 1));
    return f32(aux_buf[cy * u32(mw) + cx] & 255u) * (1.0 / 255.0);
}

fn bw_aux_y_near(mw: i32, mh: i32, cx: u32, fy: f32) -> f32 {
    let cy = u32(clamp(i32(round(fy)), 0, mh - 1));
    return f32((aux_buf[cy * u32(mw) + cx] >> 8u) & 255u) * (1.0 / 255.0);
}

const BW_BELL_5 = array<vec3<f32>, 5>(
    vec3<f32>(0.438892, 0.000725, 0.000000),
    vec3<f32>(0.540237, 0.130564, 0.000025),
    vec3<f32>(0.020846, 0.737423, 0.020846),
    vec3<f32>(0.000025, 0.130564, 0.540237),
    vec3<f32>(0.000000, 0.000725, 0.438892)
);

const BW_BELL_9 = array<vec3<f32>, 9>(
    vec3<f32>(0.229141, 0.000365, 0.000000),
    vec3<f32>(0.391913, 0.007548, 0.000000),
    vec3<f32>(0.282053, 0.065719, 0.000013),
    vec3<f32>(0.085413, 0.240777, 0.000584),
    vec3<f32>(0.010883, 0.371183, 0.010883),
    vec3<f32>(0.000584, 0.240777, 0.085413),
    vec3<f32>(0.000013, 0.065719, 0.282053),
    vec3<f32>(0.000000, 0.007548, 0.391913),
    vec3<f32>(0.000000, 0.000365, 0.229141)
);

const BW_BELL_11 = array<vec3<f32>, 11>(
    vec3<f32>(0.186279, 0.000292, 0.000000),
    vec3<f32>(0.306697, 0.003530, 0.000000),
    vec3<f32>(0.290168, 0.024545, 0.000002),
    vec3<f32>(0.157755, 0.098055, 0.000054),
    vec3<f32>(0.049284, 0.225103, 0.000913),
    vec3<f32>(0.008848, 0.296950, 0.008848),
    vec3<f32>(0.000913, 0.225103, 0.049284),
    vec3<f32>(0.000054, 0.098055, 0.157755),
    vec3<f32>(0.000002, 0.024545, 0.290168),
    vec3<f32>(0.000000, 0.003530, 0.306697),
    vec3<f32>(0.000000, 0.000292, 0.186279)
);

fn bw_fire_ramp(h: f32) -> vec3<f32> {
    let t = clamp(h, 0.0, 1.0);
    if (t < 0.30) {
        let k = t * (1.0 / 0.30);
        return vec3<f32>(0.24 + 0.64 * k, 0.01 + 0.02 * k, 0.04 + 0.06 * k);
    }
    if (t < 0.66) {
        let k = (t - 0.30) * (1.0 / 0.36);
        return vec3<f32>(0.88 + 0.12 * k, 0.03 + 0.32 * k, 0.10 - 0.07 * k);
    }
    if (t < 0.90) {
        let k = (t - 0.66) * (1.0 / 0.24);
        return vec3<f32>(1.0, 0.35 + 0.46 * k, 0.03 + 0.30 * k);
    }
    let k = (t - 0.90) * 10.0;
    return vec3<f32>(1.0, 0.81 + 0.16 * k, 0.33 + 0.58 * k);
}

fn bw_hdr_shoulder(v: f32) -> f32 {
    if (v <= 0.86) { return max(v, 0.0); }
    let ex = v - 0.86;
    return clamp(0.86 + 0.14 * (ex / (ex + 0.30)), 0.0, 1.0);
}

@compute @workgroup_size(16, 16)
fn cs_blackwall_mask_opt(@builtin(global_invocation_id) gid: vec3<u32>) {
    let mw = i32(u.u0.x);
    let mh = i32(u.u0.y);
    if (i32(gid.x) >= mw || i32(gid.y) >= mh) { return; }

    let w = i32(u.u1.x);
    let h = i32(u.u1.y);
    let seed = u.u1.z;
    let mode = u.u0.z;
    let subj_x = u.f0.x;
    let subj_y = u.f0.y;
    let subj_r = u.f0.z;
    let edge_sens = u.f0.w;

    let sc = clamp(f32(w) / 1920.0, 0.45, 2.5);
    let u_n = (f32(gid.x) + 0.5) / f32(mw);
    let v_n = (f32(gid.y) + 0.5) / f32(mh);
    let fx = clamp(i32(u_n * f32(w)), 0, w - 1);
    let fy = clamp(i32(v_n * f32(h)), 0, h - 1);

    let c0 = bw_fetch_src(w, h, fx, fy);
    let l0 = luma709(c0);

    let d1 = max(i32(round(2.5 * sc)), 1);
    let d2 = max(i32(round(7.0 * sc)), 2);
    let d3 = max(i32(round(15.0 * sc)), 4);
    let r_ring = max(i32(round(44.0 * sc)), 12);
    let r_diag = max(i32(round(f32(r_ring) * 0.7071)), 8);

    let g1 = 1.40 * length(bw_fetch_src(w, h, fx + d1, fy) - bw_fetch_src(w, h, fx - d1, fy))
           + 0.72 * length(bw_fetch_src(w, h, fx, fy + d1) - bw_fetch_src(w, h, fx, fy - d1));
    let g2 = 1.40 * length(bw_fetch_src(w, h, fx + d2, fy) - bw_fetch_src(w, h, fx - d2, fy))
           + 0.72 * length(bw_fetch_src(w, h, fx, fy + d2) - bw_fetch_src(w, h, fx, fy - d2));
    let g3 = 1.25 * length(bw_fetch_src(w, h, fx + d3, fy) - bw_fetch_src(w, h, fx - d3, fy))
           + 0.70 * length(bw_fetch_src(w, h, fx, fy + d3) - bw_fetch_src(w, h, fx, fy - d3));
    let raw_edge = smoothstep(0.14, 0.58, 0.40 * g1 + 0.48 * g2 + 0.30 * g3);

    let ring_avg = (
        bw_fetch_src(w, h, fx + r_ring, fy) + bw_fetch_src(w, h, fx - r_ring, fy) +
        bw_fetch_src(w, h, fx, fy + r_ring) + bw_fetch_src(w, h, fx, fy - r_ring) +
        bw_fetch_src(w, h, fx + r_diag, fy + r_diag) + bw_fetch_src(w, h, fx - r_diag, fy + r_diag) +
        bw_fetch_src(w, h, fx + r_diag, fy - r_diag) + bw_fetch_src(w, h, fx - r_diag, fy - r_diag)
    ) * 0.125;
    let sal_diff = length(c0 - ring_avg);
    let dark_contrast = max(luma709(ring_avg) - l0, 0.0);
    let raw_body = clamp(
        smoothstep(0.10, 0.40, sal_diff) * 0.78 +
        smoothstep(0.05, 0.28, dark_contrast) * 0.48 +
        raw_edge * 0.38,
        0.0, 1.0
    );

    let rx = max(subj_r * 0.58, 0.05);
    let ry = max(subj_r * 0.96, 0.08);
    let eu = (u_n - subj_x) / rx;
    let ev = (v_n - subj_y) / ry;
    let ed = sqrt(eu * eu + ev * ev);
    var focus = 0.0;
    if ((mode == 0u || mode == 4u) && ed < 1.32) {
        let wobble = bw_fbm(u_n * 6.5, v_n * 6.5, seed + 41u);
        focus = 1.0 - smoothstep(0.55, 1.15, ed + (wobble - 0.5) * 0.24);
    }

    let safe_v = smoothstep(0.14, 0.24, v_n) * (1.0 - smoothstep(0.84, 0.90, v_n));
    let mid_gate = smoothstep(0.24, 0.32, u_n)
                 * (1.0 - smoothstep(0.68, 0.76, u_n))
                 * safe_v;

    var m_body = 0.0;
    var m_edge = 0.0;
    switch (mode) {
        case 1u: {
            let es = 0.35 + edge_sens * 1.30;
            m_body = clamp(raw_body * es, 0.0, 1.0);
            m_edge = clamp(raw_edge * es * 1.15, 0.0, 1.0);
        }
        case 2u: {
            let dw = 1.0 - smoothstep(0.14, 0.52, l0);
            m_body = clamp(dw * (0.45 + 0.65 * raw_body), 0.0, 1.0);
            m_edge = clamp(raw_edge * (0.35 + 0.75 * dw), 0.0, 1.0);
        }
        case 3u: {
            let hw = smoothstep(0.32, 0.78, l0);
            m_body = clamp(hw * (0.45 + 0.65 * raw_body), 0.0, 1.0);
            m_edge = clamp(raw_edge * (0.35 + 0.75 * hw), 0.0, 1.0);
        }
        case 4u: {
            let ring = smoothstep(0.50, 0.85, ed) * (1.0 - smoothstep(0.85, 1.18, ed));
            m_body = clamp(focus * (0.72 + 0.35 * raw_body), 0.0, 1.0);
            m_edge = clamp(max(raw_edge * focus, ring * 0.85), 0.0, 1.0);
        }
        case 5u: {
            m_body = clamp(0.68 + 0.32 * raw_body, 0.0, 1.0);
            m_edge = clamp(raw_edge * 0.85 + 0.25, 0.0, 1.0);
        }
        default: {
            let gate = clamp(focus * safe_v * 1.15 + mid_gate * edge_sens * 0.78, 0.0, 1.0);
            m_body = clamp(raw_body * gate + focus * safe_v * 0.20 * smoothstep(0.07, 0.34, sal_diff + raw_edge), 0.0, 1.0);
            m_edge = clamp(raw_edge * clamp(focus * safe_v * 1.25 + mid_gate * edge_sens * 0.85, 0.0, 1.0), 0.0, 1.0);
        }
    }
    dst_buf[gid.y * u.u0.x + gid.x] = pack_rgba(vec4<f32>(m_body, m_edge, l0, 1.0));
}

@compute @workgroup_size(16, 16)
fn cs_blackwall_composite_opt(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x);
    let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }

    let idx = gid.y * u.u0.x + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    let master = u.f0.y;
    if (master <= 1e-4) {
        dst_buf[idx] = src_buf[idx];
        return;
    }

    let bw_step = u.u0.z;
    let blend_mode = u.u0.w;
    let mw = i32(u.u1.x);
    let mh = i32(u.u1.y);
    let seed = u.u1.z;

    let opacity = u.f0.x;
    let prism_disp = u.f0.z;
    let prism_curl = u.f0.w;
    let side_tear = u.f1.x;
    let border_breach = u.f1.y;
    let border_depth = u.f1.z;
    let magenta_surge = u.f1.w;
    let side_pillars = u.f2.x;
    let subj_corrupt = u.f2.y;
    let subj_char = u.f2.z;
    let spires = u.f2.w;
    let plasma_fire = u.f3.x;
    let beam_strike = u.f3.y;
    let block_scale = u.f3.z;
    let tsec = u.f3.w;
    let subj_x = u.f4.x;

    let wf = f32(w);
    let hf = f32(h);
    let xf = f32(gid.x);
    let yf = f32(gid.y);
    let u_n = (xf + 0.5) / wf;
    let v_n = (yf + 0.5) / hf;
    let dx = (u_n - 0.5) * 2.0;
    let dy = (v_n - 0.5) * 2.0;
    let sc = clamp(wf / 1920.0, 0.45, 2.5);
    let bscale = block_scale * sc;

    // A. Adaptive Precomputed-Bell Spectral Radial Prism + Curved Side Warp + Tears
    var col = orig.xyz;
    {
        let r_edge = sqrt(dx * dx + (dy * 0.90) * (dy * 0.90));
        let w_prism = pow(smoothstep(0.24, 0.92, r_edge), 1.55);
        let side_w = pow(smoothstep(0.38, 0.96, abs(dx)), 1.45);
        let yq = u32(floor(yf / max(1.6 * sc, 1.0)));

        var tear_px = 0.0;
        var tear_dust = 0.0;
        if (side_tear > 0.01 && side_w > 0.01) {
            let tear_trig = bw_hash1(yq, bw_step, seed + 17u);
            if (tear_trig > 0.84) {
                let tear_dir = bw_hash1(yq, bw_step + 3u, seed + 29u) * 2.0 - 1.0;
                let burst = (tear_trig - 0.84) * (1.0 / 0.16);
                tear_px = tear_dir * 28.0 * sc * side_w * side_tear * master * burst;
                if (tear_trig > 0.945) {
                    let dh = bw_hash1(u32(floor(xf / max(2.5 * sc, 1.0))), yq, bw_step + seed);
                    if (dh > 0.40) {
                        tear_dust = (dh - 0.40) * 0.78 * side_w * side_tear * master;
                    }
                }
            }
        }

        if (prism_disp * master > 0.005 && w_prism > 0.002) {
            let barrel_y = prism_curl * master * side_w * side_w * (dy * 18.0 * sc - 14.0 * sc * sin(v_n * 9.0 + tsec * 1.5) * 0.35);
            let span_px = 68.0 * sc * prism_disp * master * w_prism;
            let curl_y = 0.48 * prism_curl + 0.28 * prism_curl * sin(v_n * 11.0 + tsec * 2.5) * side_w;
            let vdir = vec2<f32>(-dx * 0.92, -dy * 0.56 + curl_y);
            let dir = vdir / max(length(vdir), 1e-4);
            let base_x = xf + tear_px;
            var pr = vec3<f32>(0.0);
            if (span_px < 12.0) {
                for (var k = 0; k < 5; k = k + 1) {
                    let t_lam = f32(k) * 0.25;
                    let s_off = (0.46 - t_lam) * span_px;
                    let s = bw_sample_src_bi(w, h, base_x + dir.x * s_off, yf + barrel_y * (t_lam - 0.46) * 0.55 + dir.y * s_off);
                    pr = pr + s * BW_BELL_5[k];
                }
            } else if (span_px < 36.0) {
                for (var k = 0; k < 9; k = k + 1) {
                    let t_lam = f32(k) * 0.125;
                    let s_off = (0.46 - t_lam) * span_px;
                    let s = bw_sample_src_bi(w, h, base_x + dir.x * s_off, yf + barrel_y * (t_lam - 0.46) * 0.55 + dir.y * s_off);
                    pr = pr + s * BW_BELL_9[k];
                }
            } else {
                for (var k = 0; k < 11; k = k + 1) {
                    let t_lam = f32(k) * 0.1;
                    let s_off = (0.46 - t_lam) * span_px;
                    let s = bw_sample_src_bi(w, h, base_x + dir.x * s_off, yf + barrel_y * (t_lam - 0.46) * 0.55 + dir.y * s_off);
                    pr = pr + s * BW_BELL_11[k];
                }
            }
            let lum_p = luma709(pr);
            let sat_boost = 1.0 + 0.28 * w_prism * min(prism_disp, 1.2);
            col = max(vec3<f32>(lum_p) + (pr - vec3<f32>(lum_p)) * sat_boost, vec3<f32>(0.0));
        } else if (abs(tear_px) > 0.05) {
            col = bw_sample_src_bi(w, h, xf + tear_px, yf);
        }
        if (tear_dust > 0.001) {
            col = col + vec3<f32>(tear_dust * 0.85, tear_dust * 0.92, tear_dust);
        }
    }

    // Blurred subject mask lookup (quarter-res L2-resident!) + pixel-tight silhouette lock
    let mwf = f32(mw);
    let mhf = f32(mh);
    let mx = u_n * mwf - 0.5;
    let my = v_n * mhf - 0.5;
    let sm = bw_sample_aux_bi(mw, mh, mx, my);
    let body_s = sm.x;
    let aura_s = sm.y;
    let bg_luma = sm.z;
    let mx_u = u32(clamp(i32(round(mx)), 0, mw - 1));

    let e_step = max(i32(round(2.0 * sc)), 1);
    let ix = i32(gid.x);
    let iy = i32(gid.y);
    let local_edge = smoothstep(
        0.10, 0.45,
        length(bw_fetch_src(w, h, ix - e_step, iy) - bw_fetch_src(w, h, ix + e_step, iy)) +
        length(bw_fetch_src(w, h, ix, iy - e_step) - bw_fetch_src(w, h, ix, iy + e_step))
    );
    let orig_luma = luma709(orig.xyz);
    let fg_diff = abs(orig_luma - bg_luma) + local_edge * 0.55;
    let crisp_fg = max(smoothstep(0.035, 0.17, fg_diff), smoothstep(0.46, 0.72, body_s));
    let subj_tight = clamp(smoothstep(0.18, 0.58, body_s) * crisp_fg, 0.0, 1.0);

    // B. Subject Neural Char + 2-Scale Crimson/Black Corruption Matrix
    if (subj_tight > 0.02) {
        let char_w = clamp(subj_tight * subj_char * master * 0.72, 0.0, 0.85);
        col = mix(col, col * vec3<f32>(0.24, 0.18, 0.38), char_w);

        if (subj_corrupt > 0.01) {
            let cw = max(9.0 * bscale, 2.0);
            let ch = max(18.0 * bscale, 3.0);
            let col_id = u32(floor(xf / cw));
            let col_yoff = bw_hash1(col_id, 19u, seed) * ch;
            let row_id = u32(floor((yf + col_yoff) / ch));
            let hb = bw_hash1(col_id, row_id, bw_step * 13u + seed);
            let prob_hi = clamp(subj_tight * subj_corrupt * master * 0.52, 0.0, 0.78);
            if (hb < prob_hi) {
                let cl = bw_fbm(xf / (44.0 * bscale), yf / (56.0 * bscale), seed + bw_step * 7u);
                let prob = clamp(subj_tight * subj_corrupt * master * (0.26 + 0.74 * cl) * 0.52, 0.0, 0.78);
                if (hb < prob) {
                    let bx = xf - floor(xf / cw) * cw;
                    let by = (yf + col_yoff) - floor((yf + col_yoff) / ch) * ch;
                    let is_rim = bx < (1.2 * sc) || by < (1.2 * sc);
                    let sub_x = u32(floor(bx / max(2.0 * bscale, 1.0)));
                    let sub_y = u32(floor(yf / max(2.0 * bscale, 1.0)));
                    let slit = bw_hash1(col_id * 5u + sub_x, sub_y, bw_step + seed);
                    let variant = bw_hash1(col_id + 31u, row_id + 73u, bw_step + seed);
                    if (variant < 0.26) {
                        if (is_rim) {
                            col = vec3<f32>(1.0, 0.04, 0.15);
                        } else {
                            col = col * vec3<f32>(0.09, 0.03, 0.08);
                        }
                    } else if (slit > 0.22) {
                        let hot = (slit - 0.22) * (1.0 / 0.78);
                        let br = (0.85 + 0.45 * hot) * min(subj_corrupt, 1.3);
                        let bg = 0.02 + 0.09 * hot * hot;
                        let bb = 0.08 + 0.20 * hot;
                        let bk = clamp(0.80 * subj_tight + 0.16, 0.0, 0.94);
                        col.x = max(mix(col.x, br, bk), col.x + br * 0.40);
                        col.y = mix(col.y, bg, bk);
                        col.z = mix(col.z, bb, bk);
                    }
                }
            }

            let tw = max(2.8 * bscale, 1.5);
            let th = max(19.0 * bscale, 6.0);
            let tcol = u32(floor(xf / tw));
            let t_drift = tsec * 165.0 * sc + bw_hash1(tcol, 71u, seed) * 240.0;
            let ty_pos = yf - t_drift;
            let trow = bitcast<u32>(i32(floor(ty_pos / th)));
            let ty_frac = (ty_pos - floor(ty_pos / th) * th) / th;
            let ht = bw_hash1(tcol, trow, bw_step * 3u + seed + 53u);
            let rain_prob = clamp(subj_tight * subj_corrupt * master * 0.42, 0.0, 0.76);
            if (ht < rain_prob && ty_frac > 0.16 && ty_frac < 0.78) {
                let tip = smoothstep(0.56, 0.78, ty_frac);
                let amp = (0.72 + 0.65 * tip) * (0.45 + 0.55 * subj_tight);
                col = col + vec3<f32>(1.08, 0.03 + 0.16 * tip, 0.12 + 0.08 * tip) * amp;
            }
        }
    }

    // C. Rising Vertical Crimson Firewall Spires (single-texel L2 reads on blurred mask)
    if (spires > 0.01) {
        let sc_hf = sc / hf;
        var spire_env = smoothstep(0.18, 0.62, body_s);
        spire_env = max(spire_env, smoothstep(0.18, 0.62, bw_aux_x_near(mw, mh, mx_u, clamp(v_n + 26.0 * sc_hf, 0.0, 1.0) * mhf - 0.5)) * 0.92);
        spire_env = max(spire_env, smoothstep(0.18, 0.62, bw_aux_x_near(mw, mh, mx_u, clamp(v_n + 62.0 * sc_hf, 0.0, 1.0) * mhf - 0.5)) * 0.80);
        spire_env = max(spire_env, smoothstep(0.18, 0.62, bw_aux_x_near(mw, mh, mx_u, clamp(v_n + 110.0 * sc_hf, 0.0, 1.0) * mhf - 0.5)) * 0.64);
        spire_env = max(spire_env, smoothstep(0.18, 0.62, bw_aux_x_near(mw, mh, mx_u, clamp(v_n + 170.0 * sc_hf, 0.0, 1.0) * mhf - 0.5)) * 0.46);
        spire_env = max(spire_env, smoothstep(0.18, 0.62, bw_aux_x_near(mw, mh, mx_u, clamp(v_n + 245.0 * sc_hf, 0.0, 1.0) * mhf - 0.5)) * 0.28);
        spire_env = max(spire_env, smoothstep(0.18, 0.62, bw_aux_x_near(mw, mh, mx_u, clamp(v_n - 30.0 * sc_hf, 0.0, 1.0) * mhf - 0.5)) * 0.58);

        if (spire_env > 0.06) {
            let nx1 = u32(floor(xf / max(2.4 * bscale, 1.2)));
            let nx2 = u32(floor(xf / max(1.2 * bscale, 1.0)));
            let c1 = bw_hash1(nx1, bw_step, seed + 101u);
            let c2 = bw_hash1(nx2, bw_step + 5u, seed + 109u);
            let seg = bw_vnoise(xf / (14.0 * bscale), yf / (28.0 * bscale) + tsec * 4.5, seed + 131u);
            let needle1 = smoothstep(0.52, 0.92, spire_env * (0.34 + 0.98 * c1));
            let needle2 = smoothstep(0.64, 0.95, spire_env * (0.24 + 1.06 * c2)) * 0.68;
            let interior_fade = 0.44 + 0.56 * (1.0 - subj_tight);
            let n_amp = (needle1 + needle2) * (0.36 + 0.64 * seg) * interior_fade * spires * master;
            col = col + vec3<f32>(0.96, 0.02, 0.13) * n_amp;
        }
        if (body_s > 0.16) {
            let cy_id = u32(floor(yf / max(1.4 * sc, 1.0)));
            let ch_trig = bw_hash1(cy_id, bw_step, seed + 173u);
            if (ch_trig > 0.984) {
                let x_seg = bw_vnoise(xf / (125.0 * sc), f32(cy_id) * 0.37, seed + 181u);
                let a = smoothstep(0.30, 0.72, x_seg) * smoothstep(0.16, 0.45, body_s) * spires * master;
                col = col + vec3<f32>(1.15, 0.06, 0.20) * a;
            }
        }
    }

    // D. Rim-Locked Molten Plasma Fire + Velocity-Streaked Sparks + Straight Beam
    if (plasma_fire > 0.01) {
        let aura_low = bw_aux_y_near(mw, mh, mx_u, clamp(v_n + 20.0 * sc / hf, 0.0, 1.0) * mhf - 0.5);
        let interior_suppress = 1.0 - smoothstep(0.45, 0.78, body_s) * 0.65;
        let rim_base = clamp(aura_s * 2.20 - body_s * 0.56, 0.0, 1.0);
        let rim_up = clamp(max(rim_base, aura_low * 1.65 - body_s * 0.44), 0.0, 1.0);
        let rim = clamp((rim_up + local_edge * body_s * 0.58) * interior_suppress, 0.0, 1.0);
        // Mathematical exact short-circuit: rim <= 0.132 guarantees rim * (0.46 + 1.20*1.0) <= 0.22 -> heat == 0!
        if (rim > 0.132) {
            let wx = bw_fbm(xf / (52.0 * sc), yf / (52.0 * sc) + tsec * 2.2, seed + 211u) - 0.5;
            let wy = bw_fbm(xf / (52.0 * sc) + 17.3, yf / (52.0 * sc) + tsec * 2.8, seed + 223u) - 0.5;
            let nf = bw_fbm(
                (xf + wx * 38.0 * sc) / (28.0 * sc),
                (yf + wy * 44.0 * sc) / (32.0 * sc) + tsec * 4.6,
                seed + 239u
            );
            let heat = smoothstep(0.22, 0.80, rim * (0.46 + 1.20 * nf)) * plasma_fire * master;
            if (heat > 0.005) {
                let fc = bw_fire_ramp(heat);
                let gain = min(heat * 1.15, 1.25);
                col = col + fc * vec3<f32>(0.96, 0.86, 0.68) * gain;
            }
        }

        let spark_zone = max(smoothstep(0.14, 0.55, aura_s), smoothstep(0.22, 0.65, body_s) * 0.65);
        if (spark_zone > 0.05) {
            let sp_cell = max(30.0 * sc, 12.0);
            let sp_y_adv = yf + tsec * 135.0 * sc;
            let sx_i = bitcast<u32>(i32(floor(xf / sp_cell)));
            let sy_i = bitcast<u32>(i32(floor(sp_y_adv / sp_cell)));
            let sh = bw_hash1(sx_i, sy_i, bw_step + seed + 251u);
            if (sh > 1.0 - 0.24 * spark_zone * min(plasma_fire, 1.2)) {
                let px_c = (f32(i32(sx_i)) + 0.2 + 0.6 * bw_hash1(sx_i, sy_i, seed + 257u)) * sp_cell;
                let py_c = (f32(i32(sy_i)) + 0.2 + 0.6 * bw_hash1(sx_i, sy_i, seed + 263u)) * sp_cell;
                let svec = vec2<f32>((u_n - subj_x) * 1.4, -1.0);
                let sdir = svec / max(length(svec), 1e-4);
                let rp = vec2<f32>(xf - px_c, sp_y_adv - py_c);
                let along = dot(rp, sdir) / (6.8 * sc);
                let perp = (-rp.x * sdir.y + rp.y * sdir.x) / (1.35 * sc);
                let d2 = along * along + perp * perp;
                if (d2 < 2.4) {
                    let sg = exp(-d2 * 1.6) * spark_zone * plasma_fire * master * 1.25;
                    col = col + vec3<f32>(sg * 1.15, sg * 0.44, sg * 0.10);
                }
            }
        }
    }

    if (beam_strike > 0.01) {
        let micro_j = (bw_vnoise(0.5, yf / (90.0 * sc) + tsec * 12.0, seed + 277u) - 0.5) * 0.0018;
        let bx = abs(u_n - (subj_x + micro_j));
        let bs = beam_strike * master;
        let core = exp(-(bx / 0.0075) * (bx / 0.0075)) * bs * 1.75;
        let side_shafts = exp(-(abs(bx - 0.014) / 0.0028) * (abs(bx - 0.014) / 0.0028)) * bs * 0.95;
        let strand_h = bw_hash1(u32(floor(xf / max(2.2 * sc, 1.0))), bw_step, seed + 283u);
        let strands = exp(-bx / 0.028) * smoothstep(0.30, 0.92, strand_h) * bs * 1.15;
        let halo = exp(-bx / 0.14) * bs * 0.65;
        col = col + vec3<f32>(
            core + side_shafts * 1.2 + strands * 1.10 + halo * 1.05,
            core * 0.92 + side_shafts * 0.65 + strands * 0.12 + halo * 0.06,
            core * 0.96 + side_shafts * 0.78 + strands * 0.28 + halo * 0.22
        );
    }

    // E. Perimeter Breach Field (Airy Crimson Micro-Dashes + Segmented Magenta Surges)
    let edge_v = 1.0 - 2.0 * min(v_n, 1.0 - v_n);
    let b_env = pow(smoothstep(1.0 - clamp(border_depth * 1.9, 0.12, 1.0), 1.0, edge_v), 2.05);
    if (border_breach > 0.01 && b_env > 0.005) {
        let vig = b_env * border_breach * master * 0.16;
        col = col + vec3<f32>(0.44, 0.01, 0.06) * vig;
        let scan_row = u32(floor(yf / max(1.6 * sc, 1.0)));
        let scan_row_h = bw_hash1(scan_row, bw_step, seed + 307u);
        if (scan_row_h < b_env * 0.58) {
            let seg_c = bw_hash1(u32(floor(xf / max(110.0 * sc, 8.0))), scan_row, bw_step + seed);
            let seg_m = bw_hash1(u32(floor(xf / max(26.0 * sc, 3.0))), scan_row * 3u, bw_step + seed + 5u);
            let seg_f = bw_hash1(u32(floor(xf / max(2.4 * sc, 1.0))), scan_row * 7u, bw_step + seed + 11u);
            let gate = smoothstep(0.40, 0.80, seg_c * 0.52 + seg_m * 0.48);
            if (gate > 0.08 && seg_f > 0.28) {
                let a = gate * (0.45 + 0.55 * seg_f) * (0.35 + 0.65 * b_env) * border_breach * master;
                let pm = smoothstep(0.78, 0.98, seg_m);
                col = col + vec3<f32>(0.98 + 0.14 * pm, 0.02 + 0.12 * pm, 0.14 + 0.48 * pm) * a;
            }
        }
    }

    if (magenta_surge > 0.01 && edge_v > 0.66) {
        var mag_glow = 0.0;
        var mag_core = 0.0;
        for (var si = 0u; si < 4u; si = si + 1u) {
            let s_on = bw_hash1(si, bw_step, seed + 353u);
            if (s_on > 0.62) { continue; }
            let band_off = 0.018 + 0.095 * bw_hash1(si + 11u, bw_step, seed + 359u);
            let sy_u = select(band_off, 1.0 - band_off, si >= 2u);
            let x_chunk = u32(floor(xf / max(160.0 * sc, 16.0)));
            let y_step = (bw_hash1(x_chunk, si + bw_step * 5u, seed + 389u) - 0.5) * 4.5 * sc;
            let dy_px = abs(yf - (sy_u * hf + y_step));
            let sig = (1.0 + 1.25 * bw_hash1(si + 23u, bw_step, seed + 367u)) * sc;
            if (dy_px < sig * 4.5) {
                let sx_c = 0.18 + 0.64 * bw_hash1(si + 37u, bw_step, seed + 373u);
                let slen = 0.18 + 0.36 * bw_hash1(si + 47u, bw_step, seed + 379u);
                let hx = abs(u_n - sx_c) / slen;
                if (hx < 1.0) {
                    let gh = smoothstep(1.0, 0.14, hx);
                    let seg_drop = smoothstep(0.24, 0.64, bw_vnoise(xf / (58.0 * sc), f32(si) * 5.3, bw_step + seed));
                    let gv_wide = exp(-(dy_px / (sig * 2.0)) * (dy_px / (sig * 2.0)));
                    let gv_core = exp(-(dy_px / (sig * 0.68)) * (dy_px / (sig * 0.68)));
                    mag_glow = mag_glow + gv_wide * gh * seg_drop;
                    mag_core = mag_core + gv_core * gh * seg_drop;
                }
            }
        }
        if (mag_glow > 0.003) {
            let ms = magenta_surge * master;
            col = col + vec3<f32>(
                (mag_glow * 0.92 + mag_core * 1.15) * ms,
                (mag_glow * 0.08 + mag_core * 0.84) * ms,
                (mag_glow * 0.84 + mag_core * 1.14) * ms
            );
        }
    }

    if (side_pillars > 0.01) {
        let sp_env = pow(smoothstep(0.56, 0.99, abs(dx)), 1.65);
        if (sp_env > 0.01) {
            let px_col = u32(floor(xf / max(2.2 * bscale, 1.0)));
            let ph = bw_hash1(px_col, bw_step, seed + 401u);
            let py_cell = u32(floor(yf / max(2.6 * bscale, 1.0)));
            let p_erode = bw_hash1(px_col * 3u, py_cell, bw_step + seed + 409u);
            if (ph < sp_env * 0.68 && p_erode > 0.34) {
                let pa = sp_env * (0.45 + 0.55 * p_erode) * side_pillars * master;
                col = col + vec3<f32>(0.96, 0.02, 0.18) * pa;
            }
        }
    }

    let out_c = vec4<f32>(
        bw_hdr_shoulder(col.x),
        bw_hdr_shoulder(col.y),
        bw_hdr_shoulder(col.z),
        orig.w
    );
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, out_c, opacity, blend_mode));
}

// 13. Transform & Crop (Scale X/Y, Rotation, Pan, Flips, Crop, Nearest/Bilinear/Bicubic, 5 Border Modes)
@compute @workgroup_size(16, 16)
fn cs_transform(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    let flt_mode = u.u0.z & 3u;
    let border = (u.u0.z >> 2u) & 7u;
    let x_min = u.u1.x; let x_max = u.u1.y;
    let y_min = u.u1.z; let y_max = u.u1.w;

    var proc_c: vec4<f32>;
    if (gid.x < x_min || gid.x >= x_max || gid.y < y_min || gid.y >= y_max) {
        proc_c = vec4<f32>(0.0, 0.0, 0.0, select(1.0, 0.0, border == 2u));
    } else {
        let fw = f32(w); let fh = f32(h);
        let cx = fw * 0.5; let cy = fh * 0.5;
        let inv_sx = u.f0.y; let inv_sy = u.f0.z;
        let sr = u.f0.w; let cr_a = u.f1.x;
        let dx = (f32(gid.x) + 0.5) - cx - u.f1.y * fw;
        let dy = (f32(gid.y) + 0.5) - cy - u.f1.z * fh;
        let rx = (dx * cr_a - dy * sr) * inv_sx + cx - 0.5;
        let ry = (dx * sr + dy * cr_a) * inv_sy + cy - 0.5;
        if (flt_mode == 0u) {
            proc_c = sample_src_nearest(i32(floor(rx + 0.5)), i32(floor(ry + 0.5)), w, h, border);
        } else if (flt_mode == 2u) {
            proc_c = sample_src_bicubic(rx, ry, w, h, border);
        } else {
            proc_c = sample_src_bilinear(rx, ry, w, h, border);
        }
    }
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, proc_c, u.f0.x, u.u0.w));
}

// 14. Multi-Stop Gradient / Duotone Remap (1024-entry Linear RGB LUT from extra_buf)
fn duo_luma_inv(x: i32, y: i32, w: i32, h: i32, inv: bool) -> f32 {
    let l = luma_at(x, y, w, h);
    return select(l, 1.0 - l, inv);
}

@compute @workgroup_size(16, 16)
fn cs_duotone_map(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    let flags = u.u0.z;
    let guide_src = flags & 7u;
    let inv = ((flags >> 3u) & 1u) != 0u;
    let dslot = (flags >> 4u) & 1u;
    let contrast = u.f0.y;
    let dither_mix = u.f0.z;

    var g = 0.0;
    if (guide_src == 5u) {
        let xi = i32(gid.x); let yi = i32(gid.y);
        let tl = duo_luma_inv(xi - 1, yi - 1, w, h, inv);
        let tc = duo_luma_inv(xi,     yi - 1, w, h, inv);
        let tr = duo_luma_inv(xi + 1, yi - 1, w, h, inv);
        let ml = duo_luma_inv(xi - 1, yi,     w, h, inv);
        let mr = duo_luma_inv(xi + 1, yi,     w, h, inv);
        let bl = duo_luma_inv(xi - 1, yi + 1, w, h, inv);
        let bc = duo_luma_inv(xi,     yi + 1, w, h, inv);
        let br = duo_luma_inv(xi + 1, yi + 1, w, h, inv);
        let gx = -tl - 2.0 * ml - bl + tr + 2.0 * mr + br;
        let gy = -tl - 2.0 * tc - tr + bl + 2.0 * bc + br;
        g = clamp(sqrt(gx * gx + gy * gy) * 0.5, 0.0, 1.0);
    } else {
        if (guide_src == 1u) { g = luma709(srgb_to_lin3(orig.xyz)); }
        else if (guide_src == 2u) { g = orig.x; }
        else if (guide_src == 3u) { g = orig.y; }
        else if (guide_src == 4u) { g = orig.z; }
        else { g = luma709(orig.xyz); }
        if (inv) { g = 1.0 - g; }
    }

    let cm = max(1.0 + contrast, 0.1);
    var t = clamp((g - 0.5) * cm + 0.5, 0.0, 1.0);
    if (dither_mix > 0.01) {
        let b = (bayer_rec(gid.x & 7u, gid.y & 7u, 3u) - 0.5) * 0.045 * dither_mix;
        t = clamp(t + b, 0.0, 1.0);
    }
    let tc = t * 1023.0;
    let i0 = min(u32(floor(tc)), 1023u);
    let i1 = min(i0 + 1u, 1023u);
    let frac = tc - f32(i0);
    let base_off = select(13312u, 16384u, dslot != 0u);
    let o0 = base_off + i0 * 3u;
    let o1 = base_off + i1 * 3u;
    let c0 = vec3<f32>(bitcast<f32>(extra_buf[o0]), bitcast<f32>(extra_buf[o0 + 1u]), bitcast<f32>(extra_buf[o0 + 2u]));
    let c1 = vec3<f32>(bitcast<f32>(extra_buf[o1]), bitcast<f32>(extra_buf[o1 + 1u]), bitcast<f32>(extra_buf[o1 + 2u]));
    let rgb = lin_to_srgb3(mix(c0, c1, frac));
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(rgb, orig.w), u.f0.x, u.u0.w));
}

// 15. VHS Analog Warp (2-Pass Physical Magnetic Tape Engine: Pass 1 Displace->YIQ, Pass 2 Blur+Artifacts->RGB)
fn vhs_rgb_to_yiq(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        0.299 * c.x + 0.587 * c.y + 0.114 * c.z,
        0.595716 * c.x - 0.274453 * c.y - 0.321263 * c.z,
        0.211456 * c.x - 0.522591 * c.y + 0.311135 * c.z
    );
}

fn vhs_yiq_to_rgb(y: f32, i: f32, q: f32) -> vec3<f32> {
    return clamp(vec3<f32>(
        y + 0.9563 * i + 0.6210 * q,
        y - 0.2721 * i - 0.6474 * q,
        y - 1.1070 * i + 1.7046 * q
    ), vec3<f32>(0.0), vec3<f32>(1.0));
}

@compute @workgroup_size(16, 16)
fn cs_vhs_displace(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let seed_mod19 = f32(u.u0.z);
    let jt30 = bitcast<i32>(u.u0.w);
    let seed_lo = u.u1.x; let salt_lo = u.u1.y; let salt_hi = u.u1.z; let seed_hi = u.u1.w;

    let t = u.f0.x; let res_scale = u.f0.y; let wave_amp_s = u.f0.z; let wave_freq = u.f0.w;
    let phase = u.f1.x; let fj_dx = u.f1.y; let fj_dy = u.f1.z; let fj_field_dx = u.f1.w;
    let ripple_smear = u.f2.x; let smear_top = u.f2.y; let smear_h = u.f2.z; let warped_dist = u.f2.w;
    let top_flagging = u.f3.x; let eff_jitter = u.f3.y; let head_switch = u.f3.z; let bad_tracking = u.f3.w;
    let tracking = u.f4.x; let track_pos = u.f4.y; let track_pos2 = u.f4.z; let damaged_tape = u.f4.w;
    let severe_rgb_bars = u.f5.x; let eff_rgb_split = u.f5.y; let frame_jitter = u.f5.z; let mag_wave = u.f5.w;

    let yf = f32(gid.y);
    let hf = max(f32(h), 1.0);
    let wf = max(f32(w), 1.0);
    let y_norm = yf / hf;
    let yi = i32(gid.y);

    var dx = sin(yf * wave_freq + phase) * wave_amp_s + fj_dx;
    if (frame_jitter > 1e-4 && (gid.y & 1u) == 1u) {
        dx = dx + fj_field_dx;
    }
    var sample_y = clamp(yf + fj_dy, 0.0, f32(h - 1));

    let smear_bot = min(smear_top + smear_h, f32(h - 1));
    if (ripple_smear > 1e-4 && yf >= smear_top && yf <= smear_bot) {
        let sm_t = clamp((yf - smear_top) / max(smear_h, 1.0), 0.0, 1.0);
        sample_y = clamp(smear_bot + (sm_t - 1.0) * 2.0, 0.0, f32(h - 1));
        let rip = sin(yf * 0.085 + t * 5.2) * 14.0 + cos(yf * 0.21 - t * 3.7) * 6.0;
        dx = dx + rip * (1.0 - sm_t * 0.35) * ripple_smear * res_scale;
    }

    if (warped_dist > 1e-4) {
        let w1 = sin(y_norm * 7.5 + t * 2.2) * 24.0;
        let w2 = cos(y_norm * 17.0 - t * 4.1) * 10.0;
        let w3 = (smooth_noise_2d(t * 0.8, y_norm * 5.0, seed_lo ^ 0x7A99u, seed_hi) * 0.5) * 32.0;
        dx = dx + (w1 + w2 + w3) * warped_dist * res_scale;
        let wy = cos(y_norm * 6.0 + t * 1.9) * 8.0 * warped_dist * res_scale;
        sample_y = clamp(sample_y + wy, 0.0, f32(h - 1));
    }

    if (top_flagging > 1e-4 && y_norm < 0.22) {
        let env = exp(-y_norm * 19.0);
        let fw_wave = sin(t * 3.8 + seed_mod19) * 0.72 + cos(t * 7.1 + 1.3) * 0.28;
        dx = dx + fw_wave * env * top_flagging * 34.0 * res_scale;
    }

    if (eff_jitter > 1e-3) {
        let jn = hash_u32(yi, jt30, salt_lo ^ 0x4A17u, salt_hi) * 2.0 - 1.0;
        dx = dx + jn * eff_jitter;
    }

    let head_zone = clamp(0.032 + 0.022 * head_switch, 0.03, 0.055);
    let bottom_frac = clamp((y_norm - (1.0 - head_zone)) / head_zone, 0.0, 1.0);
    if (head_switch > 0.01 && bottom_frac > 0.0) {
        let hs_j = (hash_u32(yi, 71, salt_lo ^ 0x5EEDu, salt_hi) - 0.35) * 24.0;
        dx = dx + (bottom_frac * bottom_frac * 36.0 + hs_j * bottom_frac) * head_switch * res_scale;
    }

    if (bad_tracking > 1e-4) {
        let cy_bt = 0.88 + 0.025 * sin(t * 2.7);
        let hh_bt = 0.045 + 0.055 * bad_tracking;
        let b_bt = clamp(1.0 - abs(y_norm - cy_bt) / hh_bt, 0.0, 1.0);
        let env_bt = b_bt * b_bt * (3.0 - 2.0 * b_bt) * bad_tracking;
        if (env_bt > 0.04) {
            dx = dx + (hash_u32(yi, 131, salt_lo ^ 0xBAADu, salt_hi) - 0.5) * 32.0 * res_scale * env_bt;
        }
    }

    if (tracking > 0.01) {
        let band_h = max(hf * 0.055 * tracking, 2.0);
        let r1 = abs(yf - track_pos); let d1 = min(r1, hf - r1);
        let r2 = abs(yf - track_pos2); let d2 = min(r2, hf - r2);
        let e1 = clamp(1.0 - d1 / band_h, 0.0, 1.0);
        let e2 = clamp(1.0 - d2 / (band_h * 0.65), 0.0, 1.0) * 0.7;
        let t_env = max(e1, e2) * tracking;
        if (t_env > 0.02) {
            dx = dx + (hash_u32(yi, 3, salt_lo, salt_hi) - 0.5) * 40.0 * res_scale * t_env;
        }
    }

    if (damaged_tape > 1e-4 || severe_rgb_bars > 1e-4) {
        let eff_d = max(damaged_tape, severe_rgb_bars * 0.95);
        let tw = clamp(1.0 - y_norm / (0.24 + 0.10 * eff_d), 0.0, 1.0);
        let bw = clamp((y_norm - (0.90 - 0.05 * eff_d)) / (0.10 + 0.05 * eff_d), 0.0, 1.0);
        let d_env = max(tw, bw * 0.85) * eff_d;
        if (d_env > 0.05) {
            dx = dx + (hash_u32(yi / 2, 199, salt_lo ^ 0xDA4Au, salt_hi) - 0.5) * 42.0 * res_scale * d_env;
        }
    }

    var row_flicker = 1.0;
    if (top_flagging > 1e-4 || eff_jitter > 1e-3 || frame_jitter > 1e-4) {
        row_flicker = 1.0 + (hash_u32(yi / 2, 13, salt_lo, salt_hi) - 0.5)
            * (0.04 * top_flagging + 0.04 * mag_wave + 0.06 * frame_jitter);
    }

    var sx_f = f32(gid.x) + dx;
    if (warped_dist > 1e-4) {
        let x_norm = f32(gid.x) / wf;
        sx_f = sx_f + sin(x_norm * 3.14159265) * sin(y_norm * 9.0 - t * 2.5) * 10.0 * warped_dist * res_scale;
    }

    var p: vec4<f32>;
    if (eff_rgb_split > 0.1) {
        let pr = sample_src_bilinear(sx_f - eff_rgb_split, sample_y, w, h, 0u);
        let pg = sample_src_bilinear(sx_f, sample_y, w, h, 0u);
        let pb = sample_src_bilinear(sx_f + eff_rgb_split, sample_y, w, h, 0u);
        p = vec4<f32>(pr.x, pg.y, pb.z, pg.w);
    } else {
        p = sample_src_bilinear(sx_f, sample_y, w, h, 0u);
    }
    let yiq = vhs_rgb_to_yiq(p.xyz);
    let packed = vec4<f32>(
        clamp(yiq.x * row_flicker, 0.0, 1.0),
        clamp(yiq.y * 0.8 + 0.5, 0.0, 1.0),
        clamp(yiq.z * 0.8 + 0.5, 0.0, 1.0),
        p.w
    );
    dst_buf[gid.y * u.u0.x + gid.x] = pack_rgba(packed);
}

@compute @workgroup_size(16, 16)
fn cs_vhs_composite(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    let row_off = gid.y * u.u0.x;
    let orig = unpack_rgba(aux_buf[idx]);

    let eff_luma_r = i32(u.u0.z & 255u);
    let eff_chroma_r = i32((u.u0.z >> 8u) & 255u);
    let hpf_rad = i32((u.u0.z >> 16u) & 255u);
    let salt_lo = u.u1.x; let salt_hi = u.u1.y;
    let eff_chroma_shift = bitcast<i32>(u.u1.z);
    let ghost_dx = bitcast<i32>(u.u1.w);

    let opacity = u.f0.x; let t = u.f0.y; let res_scale = u.f0.z; let luma_mix = u.f0.w;
    let black_floor = u.f1.x; let white_ceil = u.f1.y; let clog_darken = u.f1.z; let base_chroma_sat = u.f1.w;
    let color_loss_g = u.f2.x; let print_through = u.f2.y; let gaussian_lines = u.f2.z; let mag_wave = u.f2.w;
    let eff_decay = u.f3.x; let flecks = u.f3.y; let rolling_lines = u.f3.z; let roll_y0 = u.f3.w;
    let roll_y1 = u.f4.x; let roll_y2 = u.f4.y; let bad_tracking = u.f4.z; let damaged_tape = u.f4.w;
    let tracking = u.f5.x; let track_pos = u.f5.y; let track_pos2 = u.f5.z; let head_switch = u.f5.w;
    let mold_bursts = u.f6.x; let dropouts = u.f6.y; let severe_rgb_bars = u.f6.z; let rgb_bar_center = u.f6.w;
    let rgb_bar_h = u.f7.x;

    let xi = i32(gid.x); let yi = i32(gid.y);
    let xf = f32(gid.x); let yf = f32(gid.y);
    let hf = max(f32(h), 1.0);
    let y_norm = yf / hf;

    let cur_p = unpack_rgba(src_buf[idx]);
    var y_raw = cur_p.x;
    if (eff_luma_r > 0) {
        let stp = select(1, 2, eff_luma_r > 12);
        var ys = 0.0; var yc = 0.0;
        for (var d = -eff_luma_r; d <= eff_luma_r; d = d + stp) {
            let sx = clamp(xi + d, 0, w - 1);
            ys = ys + f32(src_buf[row_off + u32(sx)] & 255u) * (1.0 / 255.0);
            yc = yc + 1.0;
        }
        y_raw = mix(y_raw, ys / max(yc, 1.0), luma_mix);
    }
    var yy = (black_floor + clamp(y_raw, 0.0, 1.0) * (white_ceil - black_floor)) * clog_darken;

    let cx = xi - eff_chroma_shift;
    var ii = 0.0; var qq = 0.0;
    if (eff_chroma_r > 0) {
        let stp = select(1, 2, eff_chroma_r > 14);
        var isum = 0.0; var qsum = 0.0; var cc = 0.0;
        for (var d = -eff_chroma_r; d <= eff_chroma_r; d = d + stp) {
            let sx = clamp(cx + d, 0, w - 1);
            let sv = unpack_rgba(src_buf[row_off + u32(sx)]);
            isum = isum + (sv.y - 0.5) * 1.25;
            qsum = qsum + (sv.z - 0.5) * 1.25;
            cc = cc + 1.0;
        }
        ii = isum / max(cc, 1.0);
        qq = qsum / max(cc, 1.0);
    } else {
        let sv = unpack_rgba(src_buf[row_off + u32(clamp(cx, 0, w - 1))]);
        ii = (sv.y - 0.5) * 1.25;
        qq = (sv.z - 0.5) * 1.25;
    }

    var row_chroma_sat = base_chroma_sat;
    if (color_loss_g > 1e-4) {
        let band_drop = 0.5 + 0.5 * sin(y_norm * 9.0 + t * 3.1);
        let loss = clamp(color_loss_g * (0.72 + 0.28 * band_drop), 0.0, 1.0);
        row_chroma_sat = base_chroma_sat * (1.0 - loss);
    }
    ii = ii * row_chroma_sat;
    qq = qq * row_chroma_sat;

    if (print_through > 1e-4) {
        let gx = clamp(xi - ghost_dx, 0, w - 1);
        let gy_val = f32(src_buf[row_off + u32(gx)] & 255u) * (1.0 / 255.0);
        var gsum = 0.0; var gcnt = 0.0;
        let hr = max(hpf_rad, 2);
        for (var d = -hr; d <= hr; d = d + 1) {
            let sx = clamp(gx + d, 0, w - 1);
            gsum = gsum + f32(src_buf[row_off + u32(sx)] & 255u) * (1.0 / 255.0);
            gcnt = gcnt + 1.0;
        }
        let edge_hi = max(gy_val - gsum / max(gcnt, 1.0), 0.0);
        let bright_gate = clamp((gy_val - 0.25) / 0.75, 0.0, 1.0);
        let ghost = clamp((edge_hi * 2.6 + bright_gate * 0.45) * print_through, 0.0, 0.85);
        yy = 1.0 - (1.0 - clamp(yy, 0.0, 1.0)) * (1.0 - ghost);
    }

    if (gaussian_lines > 1e-4) {
        let bend = sin(y_norm * 5.2 + t * 1.3) * 14.0 * res_scale;
        let diag = (xf * 0.94 + yf * 0.34 + bend) / (4.2 * res_scale);
        let wave = sin(diag * 6.2831853 + t * 3.5);
        yy = clamp(yy + wave * 0.22 * gaussian_lines, 0.0, 1.0);
        ii = ii + wave * 0.055 * gaussian_lines;
        qq = qq - wave * 0.045 * gaussian_lines;
    }

    if (mag_wave > 0.02 || eff_decay > 0.1) {
        let ln = (hash_u32(xi, yi, salt_lo ^ 0x7711u, salt_hi) - 0.5) * (mag_wave * 0.34 + eff_decay * 0.07);
        yy = clamp(yy + ln, 0.0, 1.0);
    }

    if (flecks > 1e-4 && (gid.y & 1u) == 0u) {
        let cell = xi / 14;
        let fl = hash_u32(cell, yi / 2, salt_lo ^ 0xF1ECu, salt_hi);
        if (fl > (1.0 - flecks * 0.026)) {
            let sub_x = f32(gid.x % 14u) * (1.0 / 14.0);
            let sub_len = 0.22 + hash_u32(cell, yi + 5, salt_lo, salt_hi) * 0.68;
            if (sub_x < sub_len) {
                let bright = hash_u32(cell, yi + 13, salt_lo, salt_hi) > 0.30;
                let k = 0.65 + 0.35 * flecks;
                if (bright) {
                    yy = mix(yy, 0.96, k); ii = ii * (1.0 - k); qq = qq * (1.0 - k);
                } else {
                    yy = yy * (1.0 - k * 0.85);
                }
            }
        }
    }

    if (rolling_lines > 1e-4) {
        if (abs(yf - roll_y0) < 1.25 || abs(yf - roll_y1) < 1.15 || abs(yf - roll_y2) < 1.0) {
            let dash = hash_u32(xi / 7, yi, salt_lo ^ 0x7011u, salt_hi);
            if (dash > (0.62 - rolling_lines * 0.42)) {
                let k = min(0.55 + 0.45 * rolling_lines, 1.0);
                yy = mix(yy, 0.97, k); ii = ii * (1.0 - k); qq = qq * (1.0 - k);
            }
        }
    }

    if (bad_tracking > 1e-4) {
        let cy_bt = 0.88 + 0.025 * sin(t * 2.7);
        let hh_bt = 0.045 + 0.055 * bad_tracking;
        let b_bt = clamp(1.0 - abs(y_norm - cy_bt) / hh_bt, 0.0, 1.0);
        let bad_env = b_bt * b_bt * (3.0 - 2.0 * b_bt) * bad_tracking;
        if (bad_env > 0.04) {
            let spk1 = hash_u32(xi / 5, yi, salt_lo ^ 0xBA55u, salt_hi);
            let spk2 = hash_u32(xi, yi, salt_lo ^ 0xBA77u, salt_hi);
            if (spk1 > (0.86 - bad_env * 0.62)) {
                let k = (0.60 + 0.40 * spk2) * bad_env;
                yy = mix(yy, 0.98, k); ii = ii * (1.0 - k); qq = qq * (1.0 - k);
            } else if (spk1 < bad_env * 0.14) {
                yy = yy * (1.0 - bad_env * 0.72);
            }
        }
    }

    if (damaged_tape > 1e-4 || severe_rgb_bars > 1e-4) {
        let eff_d = max(damaged_tape, severe_rgb_bars * 0.95);
        let tw = clamp(1.0 - y_norm / (0.24 + 0.10 * eff_d), 0.0, 1.0);
        let bw = clamp((y_norm - (0.90 - 0.05 * eff_d)) / (0.10 + 0.05 * eff_d), 0.0, 1.0);
        let d_env = max(tw, bw * 0.85) * eff_d;
        if (d_env > 0.04) {
            let st_l = hash_u32(xi / 16, yi, salt_lo ^ 0xD901u, salt_hi);
            let st_s = hash_u32(xi / 4, yi, salt_lo ^ 0xD902u, salt_hi);
            let row_g = hash_u32(yi, 307, salt_lo ^ 0xD903u, salt_hi);
            if (st_l > (0.84 - d_env * 0.64) && row_g > 0.18) {
                let k = (0.55 + 0.45 * st_s) * min(d_env, 1.0);
                yy = mix(yy, 0.97, k); ii = ii * (1.0 - k); qq = qq * (1.0 - k);
            } else if (st_l < d_env * 0.18) {
                yy = yy * (1.0 - d_env * 0.78);
            }
        }
    }
    if (damaged_tape > 0.15) {
        let mid_st = hash_u32(xi / 12, yi, salt_lo ^ 0xD911u, salt_hi);
        let mid_row = hash_u32(yi / 2, 419, salt_lo ^ 0xD912u, salt_hi);
        if (mid_row > (0.86 - damaged_tape * 0.45) && mid_st > (0.88 - damaged_tape * 0.35)) {
            yy = 0.96; ii = ii * 0.15; qq = qq * 0.15;
        }
    }

    if (tracking > 0.01) {
        let band_h = max(hf * 0.055 * tracking, 2.0);
        let r1 = abs(yf - track_pos); let d1 = min(r1, hf - r1);
        let r2 = abs(yf - track_pos2); let d2 = min(r2, hf - r2);
        let t_env = max(clamp(1.0 - d1 / band_h, 0.0, 1.0), clamp(1.0 - d2 / (band_h * 0.65), 0.0, 1.0) * 0.7) * tracking;
        if (t_env > 0.05) {
            let spk = hash_u32(xi / 2, yi, salt_lo ^ 0x33AAu, salt_hi);
            if (spk > (0.94 - t_env * 0.42)) {
                yy = 0.96; ii = ii * 0.2; qq = qq * 0.2;
            } else if (spk < t_env * 0.14) {
                yy = 0.04;
            }
        }
    }

    let head_zone = clamp(0.032 + 0.022 * head_switch, 0.03, 0.055);
    let bottom_frac = clamp((y_norm - (1.0 - head_zone)) / head_zone, 0.0, 1.0);
    if (head_switch > 0.01 && bottom_frac > 0.25) {
        let hsp = hash_u32(xi, yi, salt_lo ^ 0x1234u, salt_hi);
        if (hsp > (1.0 - bottom_frac * head_switch * 0.55)) {
            yy = min(yy + hsp * 0.85, 1.0);
            ii = (hsp - 0.5) * 0.35;
            qq = (0.5 - hsp) * 0.35;
        }
    }

    if (mold_bursts > 0.01) {
        let mold_y = yf / (2.4 * res_scale) + t * 0.35;
        let mold_thresh = 0.84 - mold_bursts * 0.26;
        let mx_m = xf / (46.0 * res_scale);
        let clump = smooth_noise_2d(mx_m, mold_y, salt_lo ^ 0x4D01u, salt_hi) * 0.5 + 0.5;
        if (clump > mold_thresh) {
            let str_m = clamp((clump - mold_thresh) / max(1.0 - mold_thresh, 0.05), 0.0, 1.0);
            let grain = hash_u32(xi, yi, salt_lo ^ 0x9988u, salt_hi);
            if (grain > 0.22) {
                let sy_m = 0.65 + grain * 0.35;
                yy = mix(yy, sy_m, str_m); ii = ii * (1.0 - str_m); qq = qq * (1.0 - str_m);
            } else {
                yy = yy * (1.0 - str_m * 0.85);
            }
        }
    }

    let drop_chance = clamp(dropouts * 0.075 + mag_wave * 0.04 + damaged_tape * 0.14, 0.0, 0.45);
    if (drop_chance > 0.002 && hash_u32(yi, 91, salt_lo ^ 0xD00Du, salt_hi) > (1.0 - drop_chance)) {
        let dx0 = i32(hash_u32(yi, 11, salt_lo, salt_hi) * f32(w));
        if (xi >= dx0) {
            let dw_len = max(i32((10.0 + hash_u32(yi, 23, salt_lo, salt_hi) * 140.0 * max(max(dropouts, damaged_tape), 0.2)) * res_scale), 1);
            let db_len = clamp(dw_len / 3, 6, 42);
            let dd = xi - dx0;
            if (dd < dw_len) {
                let f = 1.0 - (f32(dd) / f32(dw_len)) * 0.25;
                yy = max(yy, f); ii = ii * 0.1; qq = qq * 0.1;
            } else if (dd < dw_len + db_len) {
                let tb = f32(dd - dw_len) / f32(db_len);
                yy = yy * tb * tb; ii = ii * tb; qq = qq * tb;
            }
        }
    }
    if ((dropouts > 0.45 || damaged_tape > 0.35)
        && hash_u32(yi, 173, salt_lo ^ 0xBEEFu, salt_hi) > (1.0 - max(dropouts, damaged_tape) * 0.065)) {
        let d2x0 = i32(hash_u32(yi, 37, salt_lo, salt_hi) * f32(w));
        if (xi >= d2x0) {
            let d2w = max(i32((8.0 + hash_u32(yi, 41, salt_lo, salt_hi) * 65.0) * res_scale), 1);
            let d2b = clamp(d2w / 3, 4, 24);
            let dd = xi - d2x0;
            if (dd < d2w) {
                yy = 0.98; ii = ii * 0.1; qq = qq * 0.1;
            } else if (dd < d2w + d2b) {
                yy = yy * (f32(dd - d2w) / f32(d2b));
            }
        }
    }

    var rgb = vhs_yiq_to_rgb(clamp(yy, 0.0, 1.0), ii, qq);

    if (severe_rgb_bars > 1e-4) {
        let rel = (yf - rgb_bar_center) / max(rgb_bar_h, 1.0);
        var smode = 0u;
        var sstr = 0.0;
        if (rel >= -2.5 && rel < -1.45) { smode = 1u; sstr = severe_rgb_bars; }
        else if (rel >= -1.45 && rel < -0.15) { smode = 4u; sstr = severe_rgb_bars; }
        else if (rel >= -0.15 && rel < 0.90) { smode = 2u; sstr = severe_rgb_bars; }
        else if (rel >= 0.90 && rel < 1.35) { smode = 4u; sstr = severe_rgb_bars * 0.85; }
        else if (rel >= 1.35 && rel < 2.45) { smode = 3u; sstr = severe_rgb_bars; }
        if (smode != 0u) {
            let s_line = hash_u32(xi / 14, yi, salt_lo ^ 0x5E77u, salt_hi);
            let s_fine = hash_u32(xi, yi, salt_lo ^ 0x5E88u, salt_hi);
            let k = clamp(sstr * (0.72 + 0.28 * s_line), 0.0, 0.97);
            var bar_c: vec3<f32>;
            if (smode == 1u) { bar_c = vec3<f32>(0.85 + 0.15 * s_fine, 0.08 + 0.18 * s_line, 0.08 + 0.10 * s_fine); }
            else if (smode == 2u) { bar_c = vec3<f32>(0.10 + 0.15 * s_fine, 0.80 + 0.20 * s_line, 0.14 + 0.15 * s_fine); }
            else if (smode == 3u) { bar_c = vec3<f32>(0.10 + 0.12 * s_fine, 0.16 + 0.18 * s_line, 0.86 + 0.14 * s_fine); }
            else { let vv = select(0.03 + 0.05 * s_fine, 0.85 * s_fine, s_line > 0.88); bar_c = vec3<f32>(vv); }
            rgb = mix(rgb, bar_c, k);
        }
    }

    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(rgb, cur_p.w), opacity, u.u0.w));
}

// 16. Chroma Delay & YCbCr Bandwidth (4:4:4 / 4:2:2 / 4:2:0 / 4:1:1 + Shared-Memory Luma/Chroma Blur + Hue)
fn chroma_block_cbcr(bx: u32, by: u32, sx: u32, sy: u32, w: u32, h: u32, kr: f32, kg: f32, kb: f32, inv_cb: f32, inv_cr: f32) -> vec2<f32> {
    let x0 = bx * sx;
    let y0 = by * sy;
    let x1 = min(x0 + sx, w);
    let y1 = min(y0 + sy, h);
    var acc = vec2<f32>(0.0);
    var cnt = 0.0;
    for (var yy = y0; yy < y1; yy = yy + 1u) {
        for (var xx = x0; xx < x1; xx = xx + 1u) {
            let c = unpack_rgba(src_buf[yy * w + xx]).xyz;
            let yv = kr * c.x + kg * c.y + kb * c.z;
            acc = acc + vec2<f32>((c.z - yv) * inv_cb, (c.x - yv) * inv_cr);
            cnt = cnt + 1.0;
        }
    }
    return acc / max(cnt, 1.0);
}

@compute @workgroup_size(16, 16)
fn cs_chroma_prep(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = u.u0.x; let h = u.u0.y;
    if (gid.x >= w || gid.y >= h) { return; }
    let flags = u.u0.z;
    let sx = max(flags & 7u, 1u);
    let sy = max((flags >> 3u) & 7u, 1u);
    let bt601 = ((flags >> 6u) & 1u) != 0u;
    let kr = select(0.2126, 0.299, bt601);
    let kb = select(0.0722, 0.114, bt601);
    let kg = 1.0 - kr - kb;
    let inv_cb = 0.5 / (1.0 - kb);
    let inv_cr = 0.5 / (1.0 - kr);

    let idx = gid.y * w + gid.x;
    let c = unpack_rgba(src_buf[idx]);
    let yv = kr * c.x + kg * c.y + kb * c.z;
    var cbcr: vec2<f32>;
    if (sx == 1u && sy == 1u) {
        cbcr = vec2<f32>((c.z - yv) * inv_cb, (c.x - yv) * inv_cr);
    } else {
        let sw = (w + sx - 1u) / sx;
        let sh = (h + sy - 1u) / sy;
        let fx = clamp((f32(gid.x) + 0.5) / f32(sx) - 0.5, 0.0, f32(sw - 1u));
        let fy = clamp((f32(gid.y) + 0.5) / f32(sy) - 0.5, 0.0, f32(sh - 1u));
        let bx0 = u32(floor(fx)); let by0 = u32(floor(fy));
        let bx1 = min(bx0 + 1u, sw - 1u); let by1 = min(by0 + 1u, sh - 1u);
        let wx = fx - f32(bx0); let wy = fy - f32(by0);
        let v00 = chroma_block_cbcr(bx0, by0, sx, sy, w, h, kr, kg, kb, inv_cb, inv_cr);
        let v10 = chroma_block_cbcr(bx1, by0, sx, sy, w, h, kr, kg, kb, inv_cb, inv_cr);
        let v01 = chroma_block_cbcr(bx0, by1, sx, sy, w, h, kr, kg, kb, inv_cb, inv_cr);
        let v11 = chroma_block_cbcr(bx1, by1, sx, sy, w, h, kr, kg, kb, inv_cb, inv_cr);
        cbcr = mix(mix(v00, v10, wx), mix(v01, v11, wx), wy);
    }
    dst_buf[idx] = pack_rgba(vec4<f32>(clamp(yv, 0.0, 1.0), clamp(cbcr.x + 0.5, 0.0, 1.0), clamp(cbcr.y + 0.5, 0.0, 1.0), c.w));
}

@compute @workgroup_size(16, 8)
fn cs_chroma_blur_h(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wg_id: vec3<u32>,
) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    let sig_y = u.f0.y;
    let sig_c = u.f0.z;
    let ry = select(min(i32(ceil(sig_y * 2.5)), 28), 0, sig_y < 0.25);
    let rc = select(min(i32(ceil(sig_c * 2.5)), 28), 0, sig_c < 0.25);
    let rad = max(ry, rc);
    let tile_w = 16 + 2 * rad;
    let row_y = clamp(i32(wg_id.y * 8u + lid.y), 0, max(h - 1, 0));
    let row_off = u32(row_y) * u.u0.x;
    let base_x = i32(wg_id.x * 16u) - rad;
    let row_tile = lid.y * 72u;

    for (var tx = i32(lid.x); tx < tile_w; tx = tx + 16) {
        let sx = clamp(base_x + tx, 0, max(w - 1, 0));
        blur_tile[row_tile + u32(tx)] = unpack_rgba(src_buf[row_off + u32(sx)]);
    }
    workgroupBarrier();

    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    let cx = i32(lid.x) + rad;
    let center = blur_tile[row_tile + u32(cx)];
    var out_y = center.x;
    var out_cbcr = center.yz;
    if (ry > 0) {
        let inv2 = 1.0 / max(2.0 * sig_y * sig_y, 0.01);
        let g0 = exp(-inv2); let g1 = g0 * g0;
        var wgt = 1.0; var sw = g0; var acc = center.x; var wsum = 1.0;
        for (var d = 1; d <= ry; d = d + 1) {
            wgt = wgt * sw; sw = sw * g1;
            acc = acc + (blur_tile[row_tile + u32(cx - d)].x + blur_tile[row_tile + u32(cx + d)].x) * wgt;
            wsum = wsum + 2.0 * wgt;
        }
        out_y = acc / max(wsum, 1e-6);
    }
    if (rc > 0) {
        let inv2 = 1.0 / max(2.0 * sig_c * sig_c, 0.01);
        let g0 = exp(-inv2); let g1 = g0 * g0;
        var wgt = 1.0; var sw = g0; var acc = center.yz; var wsum = 1.0;
        for (var d = 1; d <= rc; d = d + 1) {
            wgt = wgt * sw; sw = sw * g1;
            acc = acc + (blur_tile[row_tile + u32(cx - d)].yz + blur_tile[row_tile + u32(cx + d)].yz) * wgt;
            wsum = wsum + 2.0 * wgt;
        }
        out_cbcr = acc / max(wsum, 1e-6);
    }
    dst_buf[idx] = pack_rgba(vec4<f32>(out_y, out_cbcr.x, out_cbcr.y, center.w));
}

@compute @workgroup_size(8, 16)
fn cs_chroma_blur_v(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wg_id: vec3<u32>,
) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    let sig_v = u.f0.y;
    let rad = select(min(i32(ceil(sig_v * 2.5)), 28), 0, sig_v < 0.25);
    let tile_h = 16 + 2 * rad;
    let col_x = clamp(i32(wg_id.x * 8u + lid.x), 0, max(w - 1, 0));
    let base_y = i32(wg_id.y * 16u) - rad;

    for (var ty = i32(lid.y); ty < tile_h; ty = ty + 16) {
        let sy = clamp(base_y + ty, 0, max(h - 1, 0));
        blur_tile[u32(ty) * 8u + lid.x] = unpack_rgba(src_buf[u32(sy) * u.u0.x + u32(col_x)]);
    }
    workgroupBarrier();

    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    let cy = i32(lid.y) + rad;
    let center = blur_tile[u32(cy) * 8u + lid.x];
    var out_cbcr = center.yz;
    if (rad > 0) {
        let inv2 = 1.0 / max(2.0 * sig_v * sig_v, 0.01);
        let g0 = exp(-inv2); let g1 = g0 * g0;
        var wgt = 1.0; var sw = g0; var acc = center.yz; var wsum = 1.0;
        for (var d = 1; d <= rad; d = d + 1) {
            wgt = wgt * sw; sw = sw * g1;
            acc = acc + (blur_tile[u32(cy - d) * 8u + lid.x].yz + blur_tile[u32(cy + d) * 8u + lid.x].yz) * wgt;
            wsum = wsum + 2.0 * wgt;
        }
        out_cbcr = acc / max(wsum, 1e-6);
    }
    dst_buf[idx] = pack_rgba(vec4<f32>(center.x, out_cbcr.x, out_cbcr.y, center.w));
}

@compute @workgroup_size(16, 16)
fn cs_chroma_combine(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    let orig = unpack_rgba(aux_buf[idx]);
    let bt601 = u.u0.z != 0u;
    let kr = select(0.2126, 0.299, bt601);
    let kb = select(0.0722, 0.114, bt601);
    let kg = 1.0 - kr - kb;

    let shift = u.f0.y; let shift_y = u.f0.z; let cr_dx = u.f0.w;
    let luma_dx = u.f1.x; let gain = u.f1.y; let cos_h = u.f1.z; let sin_h = u.f1.w;
    let xf = f32(gid.x); let yf = f32(gid.y);

    let yv = sample_src_bilinear(xf - luma_dx, yf, w, h, 0u).x;
    let cb0 = (sample_src_bilinear(xf - shift, yf - shift_y, w, h, 0u).y - 0.5) * gain;
    let cr0 = (sample_src_bilinear(xf - shift - cr_dx, yf - shift_y, w, h, 0u).z - 0.5) * gain;
    let cb = cb0 * cos_h - cr0 * sin_h;
    let cr = cb0 * sin_h + cr0 * cos_h;

    let r = clamp(yv + 2.0 * (1.0 - kr) * cr, 0.0, 1.0);
    let b = clamp(yv + 2.0 * (1.0 - kb) * cb, 0.0, 1.0);
    let g = clamp((yv - kr * r - kb * b) / kg, 0.0, 1.0);
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(r, g, b, orig.w), u.f0.x, u.u0.w));
}

// 17. Glitch Slice (Horizontal / Vertical / 2D Blocks + Shift / Repeat / Swap + RGB Split)
@compute @workgroup_size(16, 16)
fn cs_glitch_slice(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    let flags = u.u0.z;
    let dir_m = flags & 3u;
    let sop = (flags >> 2u) & 3u;
    let slices = max((flags >> 4u) & 255u, 2u);
    let s0 = u.u1.x; let s1 = u.u1.y;
    let intensity = u.f0.y; let max_shift = u.f0.z; let rgb_split = u.f0.w;

    var band_id = 0;
    var sec_id = 0;
    if (dir_m == 1u) {
        band_id = i32((gid.x * slices) / max(u.u0.x, 1u));
    } else if (dir_m == 2u) {
        band_id = i32((gid.y * slices) / max(u.u0.y, 1u));
        sec_id = i32((gid.x * max(slices / 2u, 2u)) / max(u.u0.x, 1u));
    } else {
        band_id = i32((gid.y * slices) / max(u.u0.y, 1u));
    }
    let trigger = hash_u32(band_id, sec_id, s0, s1);
    var proc_c = orig;
    if (trigger > (1.0 - intensity * 0.72)) {
        let shift = (hash_u32(band_id + 17, sec_id + 31, s0 ^ 0x55AAu, s1) - 0.5) * 2.0 * max_shift;
        let split = (hash_u32(band_id + 53, sec_id + 7, s0 ^ 0xAA55u, s1) - 0.5) * 2.0 * rgb_split;
        let xf = f32(gid.x); let yf = f32(gid.y);
        var sx = xf; var sy = yf;
        if (dir_m == 1u) {
            if (sop == 1u) { sy = f32((gid.y / 8u) * 8u); }
            else if (sop == 2u) { sx = xf + shift * 2.0; }
            else { sy = yf + shift; }
        } else {
            if (sop == 1u) { sx = f32((gid.x / 12u) * 12u) + shift * 0.25; }
            else if (sop == 2u) { sx = xf + shift * 0.5; sy = yf + shift; }
            else { sx = xf + shift; }
        }
        let cr = sample_src_nearest(i32(floor(sx + split)), i32(floor(sy)), w, h, 4u);
        let cg = sample_src_nearest(i32(floor(sx)), i32(floor(sy)), w, h, 4u);
        let cb = sample_src_nearest(i32(floor(sx - split)), i32(floor(sy)), w, h, 4u);
        proc_c = vec4<f32>(cr.x, cg.y, cb.z, cg.w);
    }
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, proc_c, u.f0.x, u.u0.w));
}

// 18. Screen Shake & Handheld Camera (Single-Sample Fast Path + Multi-Sample Motion Blur + Rolling Shutter)
fn shake_load_mat(idx_m: u32) -> array<f32, 8> {
    let off = 19456u + idx_m * 8u;
    return array<f32, 8>(
        bitcast<f32>(extra_buf[off]),
        bitcast<f32>(extra_buf[off + 1u]),
        bitcast<f32>(extra_buf[off + 2u]),
        bitcast<f32>(extra_buf[off + 3u]),
        bitcast<f32>(extra_buf[off + 4u]),
        bitcast<f32>(extra_buf[off + 5u]),
        bitcast<f32>(extra_buf[off + 6u]),
        bitcast<f32>(extra_buf[off + 7u])
    );
}

fn shake_map_uv(x: f32, y: f32, piv_x: f32, piv_y: f32, m0: vec4<f32>, m1: vec4<f32>) -> vec2<f32> {
    let dx = x - piv_x - m1.x;
    let dy = y - piv_y - m1.y;
    let iw = 1.0 / max(1.0 + m1.z * dx + m1.w * dy, 0.45);
    return vec2<f32>(
        (m0.x * dx + m0.y * dy) * iw + piv_x,
        (m0.z * dx + m0.w * dy) * iw + piv_y
    );
}

@compute @workgroup_size(16, 16)
fn cs_screen_shake(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    let flags = u.u0.z;
    let border = flags & 15u;
    let samples = max((flags >> 4u) & 255u, 1u);
    let n_rows = max((flags >> 12u) & 4095u, 1u);
    let has_chroma = ((flags >> 24u) & 1u) != 0u;
    let use_extra = ((flags >> 25u) & 1u) != 0u;

    let piv_x = u.f0.y; let piv_y = u.f0.z;
    let chr_dx = u.f0.w; let chr_dy = u.f3.x;
    let xf = f32(gid.x); let yf = f32(gid.y);

    var out_c: vec4<f32>;
    if (!use_extra) {
        let uv = shake_map_uv(xf, yf, piv_x, piv_y, u.f1, u.f2);
        if (has_chroma) {
            let pr = sample_src_bilinear(uv.x + chr_dx, uv.y + chr_dy, w, h, border);
            let pg = sample_src_bilinear(uv.x, uv.y, w, h, border);
            let pb = sample_src_bilinear(uv.x - chr_dx, uv.y - chr_dy, w, h, border);
            out_c = vec4<f32>(pr.x, pg.y, pb.z, pg.w);
        } else {
            out_c = sample_src_bilinear(uv.x, uv.y, w, h, border);
        }
    } else {
        let rf = select(0.0, (yf / max(f32(h - 1), 1.0)) * f32(n_rows - 1u), n_rows > 1u);
        let r0 = min(u32(floor(rf)), n_rows - 1u);
        let r1 = min(r0 + 1u, n_rows - 1u);
        let rt = rf - f32(r0);
        var acc = vec4<f32>(0.0);
        for (var s = 0u; s < samples; s = s + 1u) {
            let a = shake_load_mat(r0 * samples + s);
            var m0 = vec4<f32>(a[0], a[1], a[2], a[3]);
            var m1 = vec4<f32>(a[4], a[5], a[6], a[7]);
            if (r1 != r0) {
                let b = shake_load_mat(r1 * samples + s);
                m0 = mix(m0, vec4<f32>(b[0], b[1], b[2], b[3]), rt);
                m1 = mix(m1, vec4<f32>(b[4], b[5], b[6], b[7]), rt);
            }
            let uv = shake_map_uv(xf, yf, piv_x, piv_y, m0, m1);
            if (has_chroma) {
                let pr = sample_src_bilinear(uv.x + chr_dx, uv.y + chr_dy, w, h, border);
                let pg = sample_src_bilinear(uv.x, uv.y, w, h, border);
                let pb = sample_src_bilinear(uv.x - chr_dx, uv.y - chr_dy, w, h, border);
                acc = acc + vec4<f32>(pr.x, pg.y, pb.z, pg.w);
            } else {
                acc = acc + sample_src_bilinear(uv.x, uv.y, w, h, border);
            }
        }
        out_c = acc / f32(samples);
    }
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, out_c, u.f0.x, u.u0.w));
}

// 19. Bit-Plane Slicing & Byte-Domain Bitwise Operations
fn rotl8(v: u32, r: u32) -> u32 {
    let k = r & 7u;
    let x = v & 255u;
    if (k == 0u) { return x; }
    return ((x << k) | (x >> (8u - k))) & 255u;
}

fn apply_bitwise_byte_u(val: u32, operand: u32, op_code: u32, bit: u32, bmask: u32, rot: u32) -> u32 {
    if (op_code == 0u) {
        return select(0u, 255u, (val & (1u << min(bit, 7u))) != 0u);
    }
    var raw = (val ^ operand) & 255u;
    switch (op_code) {
        case 2u: { raw = val & operand; }
        case 3u: { raw = (val | operand) & 255u; }
        case 4u: { raw = (~val) & 255u; }
        case 5u: { raw = rotl8(val, rot); }
        case 6u: { raw = (val + operand) & 255u; }
        case 7u: { raw = (val + 256u - (operand & 255u)) & 255u; }
        default: { raw = (val ^ operand) & 255u; }
    }
    return (raw & bmask) | (val & ((~bmask) & 255u));
}

@compute @workgroup_size(16, 16)
fn cs_bitplane_xor(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = u.u0.x; let h = u.u0.y;
    if (gid.x >= w || gid.y >= h) { return; }
    let idx = gid.y * w + gid.x;
    let packed = src_buf[idx];
    let orig = unpack_rgba(packed);
    let flags = u.u0.z;
    let op_code = flags & 15u;
    let ch = (flags >> 4u) & 7u;
    let pat = (flags >> 7u) & 7u;
    let bit = (flags >> 10u) & 7u;
    let rot_bits = (flags >> 13u) & 7u;
    let bmask = (flags >> 16u) & 255u;
    let s0 = u.u1.x; let s1 = u.u1.y; let f_off = u.u1.z;
    let scale = u.f0.y;

    let xs = u32(f32(gid.x) * scale);
    let ys = u32(f32(gid.y) * scale) + f_off;
    var op_byte = 0u;
    if (pat == 1u) {
        op_byte = select(0u, bmask, (((xs >> 3u) ^ (ys >> 3u)) & 1u) != 0u);
    } else if (pat == 2u) {
        op_byte = bmask;
    } else if (pat == 3u) {
        op_byte = u32(clamp(hash_u32(i32(xs), i32(ys), s0, s1) * 255.0, 0.0, 255.0));
    } else {
        op_byte = rotl8((xs ^ ys) & 255u, bit);
    }

    let r0 = packed & 255u;
    let g0 = (packed >> 8u) & 255u;
    let b0 = (packed >> 16u) & 255u;
    var rr = r0; var gg = g0; var bb = b0;
    if (ch == 1u) {
        rr = apply_bitwise_byte_u(r0, op_byte, op_code, bit, bmask, rot_bits);
    } else if (ch == 2u) {
        gg = apply_bitwise_byte_u(g0, op_byte, op_code, bit, bmask, rot_bits);
    } else if (ch == 3u) {
        bb = apply_bitwise_byte_u(b0, op_byte, op_code, bit, bmask, rot_bits);
    } else if (ch == 4u) {
        let lv_in = u32(round(0.2126 * f32(r0) + 0.7152 * f32(g0) + 0.0722 * f32(b0)));
        let lv = apply_bitwise_byte_u(lv_in, op_byte, op_code, bit, bmask, rot_bits);
        rr = lv; gg = lv; bb = lv;
    } else {
        rr = apply_bitwise_byte_u(r0, op_byte, op_code, bit, bmask, rot_bits);
        gg = apply_bitwise_byte_u(g0, (op_byte * 3u) & 255u, op_code, bit, bmask, rot_bits);
        bb = apply_bitwise_byte_u(b0, (op_byte * 5u) & 255u, op_code, bit, bmask, rot_bits);
    }
    let proc_c = vec4<f32>(f32(rr) * (1.0 / 255.0), f32(gg) * (1.0 / 255.0), f32(bb) * (1.0 / 255.0), orig.w);
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, proc_c, u.f0.x, u.u0.w));
}

// 20. 8x8 Block 2D Orthonormal DCT-II + Quantization + Ringing + IDCT-II (1.5 KiB Shared Memory)
const DCT8 = array<f32, 64>(
    0.3535534, 0.3535534, 0.3535534, 0.3535534, 0.3535534, 0.3535534, 0.3535534, 0.3535534,
    0.4903926, 0.4157348, 0.2777851, 0.0975452, -0.0975452, -0.2777851, -0.4157348, -0.4903926,
    0.4619398, 0.1913417, -0.1913417, -0.4619398, -0.4619398, -0.1913417, 0.1913417, 0.4619398,
    0.4157348, -0.0975452, -0.4903926, -0.2777851, 0.2777851, 0.4903926, 0.0975452, -0.4157348,
    0.3535534, -0.3535534, -0.3535534, 0.3535534, 0.3535534, -0.3535534, -0.3535534, 0.3535534,
    0.2777851, -0.4903926, 0.0975452, 0.4157348, -0.4157348, -0.0975452, 0.4903926, -0.2777851,
    0.1913417, -0.4619398, 0.4619398, -0.1913417, -0.1913417, 0.4619398, -0.4619398, 0.1913417,
    0.0975452, -0.2777851, 0.4157348, -0.4903926, 0.4903926, -0.4157348, 0.2777851, -0.0975452
);

fn jpeg_quant_coeff(c_in: f32, u_idx: u32, v_idx: u32, q_scale: f32, hf_cut: f32, ring: f32, drop_blk: bool) -> f32 {
    if (drop_blk) {
        return select(0.0, c_in, u_idx == 0u && v_idx == 0u);
    }
    var c = c_in;
    let freq_norm = f32(u_idx + v_idx) * (1.0 / 14.0);
    if (freq_norm > hf_cut) { return 0.0; }
    if (q_scale > 1e-4) {
        let q = max((8.0 + freq_norm * 88.0) * q_scale, 1.0);
        c = round(c / q) * q;
    }
    if (ring > 1e-4 && (u_idx > 0u || v_idx > 0u) && freq_norm > 0.25) {
        c = c * (1.0 + ring * 0.45 * freq_norm);
    }
    return c;
}

@compute @workgroup_size(8, 8)
fn cs_jpeg_dct(
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wg_id: vec3<u32>,
) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    let flags = u.u0.z;
    let ox = i32(flags & 7u);
    let oy = i32((flags >> 3u) & 7u);
    let sub_x = max((flags >> 6u) & 3u, 1u);
    let sub_y = max((flags >> 8u) & 3u, 1u);
    let s0 = u.u1.x; let s1 = u.u1.y;
    let y_scale = u.f0.y; let c_scale = u.f0.z; let hf_cut = u.f0.w;
    let ring = u.f1.x; let drop_prob = u.f1.y;

    let lx = lid.x; let ly = lid.y;
    let li = ly * 8u + lx;
    let px_i = i32(wg_id.x * 8u + lx) - ox;
    let py_i = i32(wg_id.y * 8u + ly) - oy;
    let sx = clamp(px_i, 0, max(w - 1, 0));
    let sy = clamp(py_i, 0, max(h - 1, 0));

    let p0 = unpack_rgba(src_buf[u32(sy) * u.u0.x + u32(sx)]);
    let r0 = p0.x * 255.0; let g0 = p0.y * 255.0; let b0 = p0.z * 255.0;
    dct_y[li] = 0.299 * r0 + 0.587 * g0 + 0.114 * b0 - 128.0;

    if (sub_x == 1u && sub_y == 1u) {
        dct_cb[li] = -0.168736 * r0 - 0.331264 * g0 + 0.5 * b0;
        dct_cr[li] = 0.5 * r0 - 0.418688 * g0 - 0.081312 * b0;
    } else {
        let cx0 = (u32(sx) / sub_x) * sub_x;
        let cy0 = (u32(sy) / sub_y) * sub_y;
        let cx1 = min(cx0 + sub_x, u.u0.x);
        let cy1 = min(cy0 + sub_y, u.u0.y);
        var cb_s = 0.0; var cr_s = 0.0; var cnt = 0.0;
        for (var yy = cy0; yy < cy1; yy = yy + 1u) {
            for (var xx = cx0; xx < cx1; xx = xx + 1u) {
                let pc = unpack_rgba(src_buf[yy * u.u0.x + xx]);
                let rc = pc.x * 255.0; let gc = pc.y * 255.0; let bc = pc.z * 255.0;
                cb_s = cb_s + (-0.168736 * rc - 0.331264 * gc + 0.5 * bc);
                cr_s = cr_s + (0.5 * rc - 0.418688 * gc - 0.081312 * bc);
                cnt = cnt + 1.0;
            }
        }
        let inv_c = 1.0 / max(cnt, 1.0);
        dct_cb[li] = cb_s * inv_c;
        dct_cr[li] = cr_s * inv_c;
    }
    workgroupBarrier();

    // Forward 1D Row DCT: tmp[ly, lx] = sum_k blk[ly, k] * DCT8[lx, k]
    var sy_f = 0.0; var scb_f = 0.0; var scr_f = 0.0;
    let r_base = ly * 8u;
    let c_base = lx * 8u;
    for (var k = 0u; k < 8u; k = k + 1u) {
        let w_c = DCT8[c_base + k];
        sy_f = sy_f + dct_y[r_base + k] * w_c;
        scb_f = scb_f + dct_cb[r_base + k] * w_c;
        scr_f = scr_f + dct_cr[r_base + k] * w_c;
    }
    dct_ty[li] = sy_f;
    dct_tcb[li] = scb_f;
    dct_tcr[li] = scr_f;
    workgroupBarrier();

    // Forward 1D Col DCT + Quantize + HF Cutoff + Ringing + Block Dropout
    var cy_f = 0.0; var ccb_f = 0.0; var ccr_f = 0.0;
    let v_base = ly * 8u;
    for (var k = 0u; k < 8u; k = k + 1u) {
        let w_c = DCT8[v_base + k];
        let ti = k * 8u + lx;
        cy_f = cy_f + w_c * dct_ty[ti];
        ccb_f = ccb_f + w_c * dct_tcb[ti];
        ccr_f = ccr_f + w_c * dct_tcr[ti];
    }
    let drop_blk = drop_prob > 1e-4 && hash_u32(i32(wg_id.x), i32(wg_id.y), s0, s1) < drop_prob;
    dct_y[li] = jpeg_quant_coeff(cy_f, lx, ly, y_scale, hf_cut, ring, drop_blk);
    dct_cb[li] = jpeg_quant_coeff(ccb_f, lx, ly, c_scale, hf_cut, ring, drop_blk);
    dct_cr[li] = jpeg_quant_coeff(ccr_f, lx, ly, c_scale, hf_cut, ring, drop_blk);
    workgroupBarrier();

    // Inverse 1D Row IDCT: tmp[ly, lx] = sum_uk coeff[ly, uk] * DCT8[uk, lx]
    var iy_r = 0.0; var icb_r = 0.0; var icr_r = 0.0;
    for (var uk = 0u; uk < 8u; uk = uk + 1u) {
        let w_c = DCT8[uk * 8u + lx];
        let bi = r_base + uk;
        iy_r = iy_r + dct_y[bi] * w_c;
        icb_r = icb_r + dct_cb[bi] * w_c;
        icr_r = icr_r + dct_cr[bi] * w_c;
    }
    dct_ty[li] = iy_r;
    dct_tcb[li] = icb_r;
    dct_tcr[li] = icr_r;
    workgroupBarrier();

    // Inverse 1D Col IDCT + YCbCr -> RGB + Layer Blend (post-barrier bounds check!)
    if (px_i < 0 || px_i >= w || py_i < 0 || py_i >= h) { return; }
    var oy_f = 0.0; var ocb_f = 0.0; var ocr_f = 0.0;
    for (var vk = 0u; vk < 8u; vk = vk + 1u) {
        let w_c = DCT8[vk * 8u + ly];
        let ti = vk * 8u + lx;
        oy_f = oy_f + w_c * dct_ty[ti];
        ocb_f = ocb_f + w_c * dct_tcb[ti];
        ocr_f = ocr_f + w_c * dct_tcr[ti];
    }
    let yv = oy_f + 128.0;
    let rr = clamp((yv + 1.402 * ocr_f) * (1.0 / 255.0), 0.0, 1.0);
    let gg = clamp((yv - 0.344136 * ocb_f - 0.714136 * ocr_f) * (1.0 / 255.0), 0.0, 1.0);
    let bb = clamp((yv + 1.772 * ocb_f) * (1.0 / 255.0), 0.0, 1.0);
    let out_idx = u32(py_i) * u.u0.x + u32(px_i);
    let orig = unpack_rgba(src_buf[out_idx]);
    dst_buf[out_idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(rr, gg, bb, orig.w), u.f0.x, u.u0.w));
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_wgsl_passes_naga_validation() {
        let module = wgpu::naga::front::wgsl::parse_str(EFFECTS_WGSL)
            .unwrap_or_else(|e| panic!("EFFECTS_WGSL parse error: {}", e.emit_to_string(EFFECTS_WGSL)));
        let mut validator = wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            wgpu::naga::valid::Capabilities::empty(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("EFFECTS_WGSL validation error: {e:?}"));
    }

    #[test]
    fn gpu_pipelined_ring_matches_single_batch_and_caches_source() {
        if !is_gpu_active() {
            return;
        }
        let (w, h) = (256u32, 144u32); // >= MIN_GPU_PIXELS (16384)
        let mut img = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                img[i] = ((x * 2) & 255) as u8;
                img[i + 1] = ((y * 2) & 255) as u8;
                img[i + 2] = (((x + y) * 3) & 255) as u8;
                img[i + 3] = 255;
            }
        }
        let op = GpuOp::ColorGrade {
            opacity: 1.0,
            blend: 0,
            exposure: 0.25,
            brightness: 0.0,
            contrast: 0.15,
            gamma: 1.0,
            saturation: 0.2,
            hue_shift: 12.0,
            temperature: 0.1,
            tint: 0.0,
            vibrance: 0.0,
            black_point: 0.0,
            white_point: 1.0,
            shadows: 0.0,
            highlights: 0.0,
            posterize: 0,
        };
        let single_1 = run_gpu_batch(&img, w, h, std::slice::from_ref(&op)).expect("gpu batch 1");
        assert_ne!(single_1, img, "ColorGrade must modify pixels");
        // Second call with identical source exercises VRAM source cache hit
        let single_2 = run_gpu_batch(&img, w, h, std::slice::from_ref(&op)).expect("gpu batch 2");
        assert_eq!(single_1, single_2);

        // Pipelined 4-frame batch across both ring slots must match exact single-frame output
        let jobs = (0..4)
            .map(|_| (img.clone(), w, h, vec![op.clone()]))
            .collect();
        let piped = run_gpu_batches_pipelined(jobs);
        assert_eq!(piped.len(), 4);
        for (idx, out) in piped.into_iter().enumerate() {
            let bytes = out.unwrap_or_else(|| panic!("pipelined frame {idx} failed"));
            assert_eq!(bytes, single_1, "pipelined frame {idx} diverged from single batch");
        }
    }
}
