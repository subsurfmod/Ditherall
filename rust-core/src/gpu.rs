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

use crate::config::{Algorithm, AlphaMode, KritaColorMode, RenderConfig, TemporalMode};
use crate::krita::KRITA_BLUE_NOISE_64;
use crate::nle::{BlendMode, EffectKind, EffectLayer};
use crate::palette::CompiledPalette;
use crate::render_core::{parse_seed_u64, RenderContext};

/// Maximum pixels processed on GPU (8K = 33.5M px, keeps peak VRAM < ~650 MiB on 4 GiB GPUs).
const MAX_GPU_PIXELS: usize = 33_554_432;
/// Minimum pixel count to use GPU (below 128x128 CPU is already <0.3ms and avoids PCIe overhead).
const MIN_GPU_PIXELS: usize = 16_384;
/// Dynamic uniform slot size (must be multiple of wgpu min_uniform_buffer_offset_alignment = 256).
const UNIFORM_SLOT_BYTES: usize = 256;
const MAX_BATCH_PASSES: usize = 64;

/// Offsets inside `extra_buf: array<u32>`:
/// [0..4096)        : Krita 64x64 Blue Noise table (u16 stored as u32)
/// [4096..12288)    : 32x32x32 RGB555 palette LUT (32768 u8 packed 4 per u32 = 8192 u32)
/// [12288..12544)   : Up to 256 palette RGB8 colors packed as 0x00BBGGRR
const EXTRA_BUF_U32S: usize = 12544;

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
    /// Padding to exact 256 bytes (uniform dynamic offset alignment)
    _pad: [u32; 32],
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
        glare_mode: u32,     // 0=legacy/multiscale, 1=fog_glow, 2=streaks, 3=starburst, 4=halation
        extract_mode: u32,   // 0=excess, 1=gated_full, 2=unthresholded
        composite_mode: u32, // 0=add, 1=lighten, 2=scatter
        tint: [f32; 3],
        source_gain: f32,
        highlight_limit: f32,
        fog_tail: f32,
        streak_count: u32,
        streak_angle_rad: f32,
        streak_length: f32,
        streak_decay: f32,
        halation_spread: f32,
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
        lut_packed: Vec<u32>,     // 8192 u32 (32768 u8 RGB555 LUT)
        palette_rgba: Vec<u32>,   // up to 256 u32 packed colors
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
            // When bloom > 0.02 and layer opacity/blend is non-default, fall back to CPU so blend applies to pre-CRT source!
            if bloom_val > 0.02 && (op < 0.999 || blend != 0) {
                return None;
            }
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
            !crate::glare::bloom_uses_glare_v3(eval_nums, strs)
                || (matches!(gm, "legacy" | "multiscale" | "fog_glow" | "streaks" | "starburst" | "halation")
                    && matches!(pv, "combined" | "final" | "glare_only"))
        } => {
            let gm_str = p_str(strs, "glare_mode", "legacy");
            let gm = match gm_str {
                "fog_glow" => 1,
                "streaks" => 2,
                "starburst" => 3,
                "halation" => 4,
                _ => 0,
            };
            let pv = p_str(strs, "preview_view", "combined");
            let nw = p_f32(eval_nums, "near_weight", 0.55).max(0.0);
            let mw = p_f32(eval_nums, "medium_weight", 0.30).max(0.0);
            let ww = p_f32(eval_nums, "wide_weight", 0.20).max(0.0);
            let aw = p_f32(eval_nums, "air_weight", 0.10).max(0.0);
            let wsum = (nw + mw + ww + aw).max(1e-5);
            let eff_wide = ((ww + aw * 1.5) / wsum).clamp(0.0, 1.5);
            let zero_weights = gm_str == "multiscale" && (nw + mw + ww + aw) <= 1e-6;
            Some(GpuOp::Bloom {
                opacity: op,
                blend,
                threshold: p_f32(eval_nums, "threshold", 0.55).clamp(0.0, 4.0),
                knee: p_f32(eval_nums, "knee", 0.20).clamp(0.0, 2.0),
                intensity: if zero_weights { 0.0 } else { p_f32(eval_nums, "intensity", 0.85).clamp(0.0, 6.0) },
                radius: p_f32(eval_nums, "radius", 5.0).clamp(0.5, 64.0),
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
                    _ => 0,
                },
                tint: [
                    p_f32(eval_nums, "tint_r", 1.0).clamp(0.0, 4.0),
                    p_f32(eval_nums, "tint_g", 1.0).clamp(0.0, 4.0),
                    p_f32(eval_nums, "tint_b", 1.0).clamp(0.0, 4.0),
                ],
                source_gain: 2.0f32.powf(p_f32(eval_nums, "source_gain_ev", 0.0).clamp(-4.0, 6.0)),
                highlight_limit: p_f32(eval_nums, "highlight_limit", 0.0).clamp(0.0, 64.0),
                fog_tail: p_f32(eval_nums, "fog_tail", 0.65).clamp(0.0, 2.0),
                streak_count: p_f32(eval_nums, "streak_count", if gm == 3 { 6.0 } else { 2.0 }).round().clamp(1.0, 12.0) as u32,
                streak_angle_rad: p_f32(eval_nums, "streak_angle_deg", 0.0).to_radians(),
                streak_length: p_f32(eval_nums, "streak_length", 64.0).clamp(2.0, 240.0),
                streak_decay: p_f32(eval_nums, "streak_decay", 0.92).clamp(0.5, 0.995),
                halation_spread: p_f32(eval_nums, "halation_spread", 18.0).clamp(1.0, 96.0),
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
                || d.exact_quant
                || d.noise_jitter > 1e-4
                || d.channel_decorrelate
                || d.halftone_softness > 1e-4
                || d.krita_color_mode != KritaColorMode::PerChannelOffset
            {
                return None;
            }
            let algo_code = algo_to_gpu_code(d.algorithm)?;
            let pal = CompiledPalette::from_settings(&layer_cfg.palette, d.color_space);
            let lut = pal.lut.as_ref()?;
            if pal.srgb_u8.is_empty() || pal.srgb_u8.len() > 256 {
                return None;
            }
            let mut lut_packed = Vec::with_capacity(8192);
            for chunk in lut.chunks_exact(4) {
                lut_packed.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
            let mut palette_rgba = vec![0u32; 256];
            for (i, c) in pal.srgb_u8.iter().enumerate() {
                palette_rgba[i] = (c[0] as u32) | ((c[1] as u32) << 8) | ((c[2] as u32) << 16) | (255u32 << 24);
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
                lut_packed,
                palette_rgba,
            })
        }
        _ => None,
    }
}

struct GpuBuffers {
    pixel_cap: usize,
    buf_a: wgpu::Buffer,
    buf_b: wgpu::Buffer,
    buf_aux1: wgpu::Buffer,
    buf_aux2: wgpu::Buffer,
    staging: wgpu::Buffer,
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
    uniform_buf: wgpu::Buffer,
    extra_buf: wgpu::Buffer,
    buffers: Option<GpuBuffers>,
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
    p_sharpen_combine: wgpu::ComputePipeline,
    p_dither_ordered: wgpu::ComputePipeline,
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
    if al.max_storage_buffer_binding_size < 64 * 1024 || al.max_buffer_size < 64 * 1024 {
        return Err("storage buffer binding limit too small".into());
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
            eprintln!("[Undithered GPU] uncaptured device error (falling back safely): {err}");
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

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("undithered_uniform_ring"),
            size: (UNIFORM_SLOT_BYTES * MAX_BATCH_PASSES) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let extra_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("undithered_extra_tables"),
            size: (EXTRA_BUF_U32S * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Upload static 64x64 Krita Blue Noise table once to [0..4096)
        let bn_u32: Vec<u32> = KRITA_BLUE_NOISE_64.iter().map(|&v| v as u32).collect();
        queue.write_buffer(&extra_buf, 0, bytemuck::cast_slice(&bn_u32));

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
        let p_sharpen_combine = mk_pipe("cs_sharpen_combine");
        let p_dither_ordered = mk_pipe("cs_dither_ordered");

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
            uniform_buf,
            extra_buf,
            buffers: None,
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
            p_sharpen_combine,
            p_dither_ordered,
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

impl GpuDeviceState {
    fn ensure_buffers(&mut self, pixels: usize) -> bool {
        let bytes = (pixels * 4) as u64;
        let max_bind = self.device.limits().max_storage_buffer_binding_size as u64;
        if bytes > max_bind {
            return false;
        }
        if let Some(ref b) = self.buffers {
            // Reallocate down if an earlier 8K render pinned >4x current working size (>64 MB wasted VRAM)
            if b.pixel_cap >= pixels && !(b.pixel_cap > pixels.saturating_mul(4) && b.pixel_cap > 4_000_000) {
                return true;
            }
        }
        let mk_storage = |label: &str, extra: wgpu::BufferUsages| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: bytes.max(64),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST | extra,
                mapped_at_creation: false,
            })
        };
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("undithered_staging"),
            size: bytes.max(64),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.buffers = Some(GpuBuffers {
            pixel_cap: pixels,
            buf_a: mk_storage("buf_a", wgpu::BufferUsages::empty()),
            buf_b: mk_storage("buf_b", wgpu::BufferUsages::empty()),
            buf_aux1: mk_storage("buf_aux1", wgpu::BufferUsages::empty()),
            buf_aux2: mk_storage("buf_aux2", wgpu::BufferUsages::empty()),
            staging,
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
/// Returns `None` if GPU is disabled/unavailable or the image is outside GPU bounds (caller runs CPU fallback).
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
    // Auto-recover ONCE if a prior Vulkan device-lost error occurred (e.g. laptop suspend/resume)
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

fn execute_gpu_batch_on_state(
    st: &mut GpuDeviceState,
    src_rgba: &[u8],
    w: u32,
    h: u32,
    ops: &[GpuOp],
) -> Option<Vec<u8>> {
    let pixels = (w as usize).checked_mul(h as usize)?;
    if !st.ensure_buffers(pixels) {
        return None;
    }

    // Reject batches with >1 DitherOrdered op (caller must split) or oversized LUT/palette slices
    let mut seen_dither = false;
    for op in ops {
        if let GpuOp::DitherOrdered { lut_packed, palette_rgba, .. } = op {
            if seen_dither || lut_packed.len() > 8192 || palette_rgba.len() > 256 {
                return None;
            }
            seen_dither = true;
            st.queue.write_buffer(&st.extra_buf, 4096 * 4, bytemuck::cast_slice(lut_packed));
            st.queue.write_buffer(&st.extra_buf, 12288 * 4, bytemuck::cast_slice(palette_rgba));
        }
    }

    let bufs = st.buffers.as_ref()?;
    let byte_len = (pixels * 4) as u64;
    st.queue.write_buffer(&bufs.buf_a, 0, src_rgba);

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
        SharpenCombine,
        DitherOrdered,
    }
    // Bind group wiring variants: (kind, src_id, dst_id, aux_id, slot, disp_w, disp_h)
    let mut passes: Vec<(PassKind, u8, u8, u8, u32, u32, u32)> = Vec::with_capacity(ops.len() * 4);
    let mut cur: u8 = 0; // 0 = buf_a, 1 = buf_b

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
        let slot = uniforms.len() as u32;
        uniforms.push(p);
        passes.push((kind, src_id, dst_id, aux_id, slot, dw, dh));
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
                let crt_op = if has_bloom { 1.0 } else { *opacity };
                let crt_bl = if has_bloom { 0 } else { *blend };
                let p = GpuParams {
                    u0: [w, h, *mask_type, crt_bl],
                    f0: [crt_op, *scanlines, *pitch, *curvature],
                    f1: [*mask_strength, *mask_pitch, *beam_width, *conv_x],
                    f2: [*conv_y, *corner_radius, *vignette, *phase_turns],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::Crt, cur, nxt, 2, p) {
                    return None;
                }
                cur = nxt;
                if has_bloom {
                    let b_nxt = 1 - cur;
                    // Half-res bloom blur on images >= 512px (8x faster GPU shader with smooth bilinear upsample!)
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
                    let cb_p = GpuParams {
                        u0: [w, h, 0, *blend], // Shoulder tonemap
                        u1: [0, 0, bw, bh],    // preserve, !glow_only, glow_w, glow_h
                        f0: [*opacity, *bloom, 1.0, 0.0],
                        ..Default::default()
                    };
                    if !push_pass_dim(&mut uniforms, &mut passes, PassKind::BloomExtract, cur, 2, 3, ext_p, bw, bh)
                        || !push_pass_dim(&mut uniforms, &mut passes, PassKind::BlurH, 2, 3, 2, bh_p, bw, bh)
                        || !push_pass_dim(&mut uniforms, &mut passes, PassKind::BlurV, 3, 2, 3, bv_p, bw, bh)
                        || !push_pass(&mut uniforms, &mut passes, PassKind::BloomCombine, cur, b_nxt, 2, cb_p)
                    {
                        return None;
                    }
                    cur = b_nxt;
                }
            }
            GpuOp::Bloom {
                opacity, blend, threshold, knee, intensity, radius, wide_weight,
                exposure_ev, threshold_mode, tonemap, alpha_policy, glow_only,
                glare_mode, extract_mode, composite_mode, tint, source_gain,
                highlight_limit, fog_tail, streak_count, streak_angle_rad,
                streak_length, streak_decay, halation_spread,
            } => {
                let res_scale = (h as f32 / 1080.0).clamp(0.25, 4.0);
                let eff_sigma = match *glare_mode {
                    1 => (radius * (1.1 + fog_tail * 0.9)).clamp(0.8, 28.0),
                    4 => (halation_spread * res_scale).clamp(1.0, 28.0),
                    _ => (radius * (0.95 + wide_weight * 1.15)).clamp(0.5, 24.0),
                };
                let half_b = w >= 512 && h >= 512 && (eff_sigma >= 2.5 || matches!(*glare_mode, 2 | 3));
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
                    [tint[0] * 1.15, tint[1] * 0.42, tint[2] * 0.12]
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
                if matches!(*glare_mode, 2 | 3) {
                    let s_len = (streak_length * res_scale * if half_b { 0.5 } else { 1.0 }).clamp(2.0, 120.0);
                    let st_p = GpuParams {
                        u0: [bw, bh, *streak_count, 0],
                        f0: [1.0, *streak_angle_rad, s_len, *streak_decay],
                        ..Default::default()
                    };
                    if !push_pass_dim(&mut uniforms, &mut passes, PassKind::BloomExtract, cur, 2, 3, ext_p, bw, bh)
                        || !push_pass_dim(&mut uniforms, &mut passes, PassKind::GlareStreaks, 2, 3, 2, st_p, bw, bh)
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
                seed, halftone_cell, halftone_angle, halftone_shape, halftone_aspect, halftone_dot_gain, ..
            } => {
                let p = GpuParams {
                    u0: [w, h, *algo_code, *blend],
                    u1: [
                        *pixel_scale,
                        *pattern_scale,
                        *frame_idx,
                        (*temporal_mode & 3) | ((if *invert { 1 } else { 0 }) << 2) | ((*halftone_shape & 7) << 3),
                    ],
                    f0: [*opacity, *spread, *threshold_bias, *offset_x as f32],
                    f1: [*offset_y as f32, *halftone_cell, halftone_angle.to_radians(), *halftone_aspect],
                    f2: [*halftone_dot_gain, (*seed as u32) as f32, ((*seed >> 16) as u32) as f32, 0.0],
                    ..Default::default()
                };
                if !push_pass(&mut uniforms, &mut passes, PassKind::DitherOrdered, cur, nxt, 2, p) {
                    return None;
                }
                cur = nxt;
            }
        }
    }

    // Write all uniform slots in ONE upload!
    st.queue.write_buffer(&st.uniform_buf, 0, bytemuck::cast_slice(&uniforms));

    // Populate any missing cached BindGroups once per (src, dst, aux) key
    let bufs_mut = st.buffers.as_mut()?;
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
                            buffer: &st.uniform_buf,
                            offset: 0,
                            size: wgpu::BufferSize::new(UNIFORM_SLOT_BYTES as u64),
                        }),
                    },
                    wgpu::BindGroupEntry { binding: 4, resource: st.extra_buf.as_entire_binding() },
                ],
            });
            bufs_mut.bind_groups.insert(key, bg);
        }
    }
    let bufs = st.buffers.as_ref()?;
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

    for (kind, src_id, dst_id, aux_id, slot, disp_w, disp_h) in passes {
        let bg = &bufs.bind_groups[&(src_id, dst_id, aux_id)];
        let pipe = match kind {
            PassKind::ColorGrade => &st.p_color_grade,
            PassKind::Vignette => &st.p_vignette,
            PassKind::Chromatic => &st.p_chromatic,
            PassKind::Crt => &st.p_crt,
            PassKind::Sobel => &st.p_sobel,
            PassKind::Pixelate => &st.p_pixelate,
            PassKind::FilmGrain => &st.p_film_grain,
            PassKind::BloomExtract => &st.p_bloom_extract,
            PassKind::BlurH => &st.p_blur_h,
            PassKind::BlurV => &st.p_blur_v,
            PassKind::BloomCombine => &st.p_bloom_combine,
            PassKind::GlareStreaks => &st.p_glare_streaks,
            PassKind::SharpenCombine => &st.p_sharpen_combine,
            PassKind::DitherOrdered => &st.p_dither_ordered,
        };
        let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: None,
            timestamp_writes: None,
        });
        cpass.set_pipeline(pipe);
        cpass.set_bind_group(0, bg, &[slot * (UNIFORM_SLOT_BYTES as u32)]);
        cpass.dispatch_workgroups((disp_w + 15) / 16, (disp_h + 15) / 16, 1);
    }

    encoder.copy_buffer_to_buffer(buf_by_id(cur), 0, &bufs.staging, 0, byte_len);
    st.queue.submit(Some(encoder.finish()));

    let slice = bufs.staging.slice(0..byte_len);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    st.device.poll(wgpu::Maintain::Wait);
    if rx.recv().ok()?.is_err() {
        st.device_lost.store(true, Ordering::Relaxed);
        return None;
    }
    let data = slice.get_mapped_range();
    let out = data.to_vec();
    drop(data);
    bufs.staging.unmap();
    Some(out)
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
    if !st.ensure_buffers(pixels) {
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
    st.queue.write_buffer(&st.uniform_buf, 0, bytemuck::bytes_of(&params));

    let bufs_mut = st.buffers.as_mut().ok_or_else(|| "Missing GPU buffers".to_string())?;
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
                    buffer: &st.uniform_buf,
                    offset: 0,
                    size: wgpu::BufferSize::new(UNIFORM_SLOT_BYTES as u64),
                }),
            },
            wgpu::BindGroupEntry { binding: 4, resource: st.extra_buf.as_entire_binding() },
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
    pad0: vec4<u32>,
    pad1: vec4<u32>,
    pad2: vec4<u32>,
    pad3: vec4<u32>,
    pad4: vec4<u32>,
    pad5: vec4<u32>,
    pad6: vec4<u32>,
    pad7: vec4<u32>,
};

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

@compute @workgroup_size(16, 16)
fn cs_glare_streaks(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let count = max(u.u0.z, 1u);
    let base_ang = u.f0.y;
    let len_px = max(u.f0.z, 2.0);
    let decay = clamp(u.f0.w, 0.5, 0.995);
    let steps = clamp(i32(round(len_px)), 4, 48);
    let step_len = max(len_px / f32(steps), 1.0);
    var acc = vec3<f32>(0.0);
    for (var k = 0u; k < count; k = k + 1u) {
        let ang = base_ang + f32(k) * 3.14159265 / f32(count);
        let dx = cos(ang) * step_len;
        let dy = sin(ang) * step_len;
        var wgt = 1.0;
        var sum = vec3<f32>(0.0);
        for (var s = 1; s <= steps; s = s + 1) {
            wgt = wgt * decay;
            let sf = f32(s);
            let x1 = i32(round(f32(gid.x) + dx * sf));
            let y1 = i32(round(f32(gid.y) + dy * sf));
            if (x1 >= 0 && x1 < w && y1 >= 0 && y1 < h) {
                sum = sum + srgb_to_lin3(unpack_rgba(src_buf[u32(y1) * u.u0.x + u32(x1)]).xyz) * wgt;
            }
            let x2 = i32(round(f32(gid.x) - dx * sf));
            let y2 = i32(round(f32(gid.y) - dy * sf));
            if (x2 >= 0 && x2 < w && y2 >= 0 && y2 < h) {
                sum = sum + srgb_to_lin3(unpack_rgba(src_buf[u32(y2) * u.u0.x + u32(x2)]).xyz) * wgt;
            }
        }
        acc = acc + sum / (f32(count) * 4.0);
    }
    dst_buf[gid.y * u.u0.x + gid.x] = pack_rgba(vec4<f32>(lin_to_srgb3(acc), 1.0));
}

@compute @workgroup_size(16, 16)
fn cs_blur_h(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    let sigma = u.f0.y;
    if (sigma < 0.2) {
        dst_buf[idx] = src_buf[idx];
        return;
    }
    let is_box = u.u0.z == 1u;
    let rad = min(i32(ceil(select(sigma * 2.5, sigma, is_box))), 28);
    let inv2s2 = 1.0 / max(2.0 * sigma * sigma, 0.01);
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    let row_off = gid.y * u.u0.x;
    for (var d = -rad; d <= rad; d = d + 1) {
        let sx = clamp(i32(gid.x) + d, 0, w - 1);
        let c = unpack_rgba(src_buf[row_off + u32(sx)]);
        let wgt = select(exp(-f32(d * d) * inv2s2), 1.0, is_box);
        let lin = srgb_to_lin3(c.xyz) * c.w;
        acc = acc + vec4<f32>(lin, c.w) * wgt;
        wsum = wsum + wgt;
    }
    acc = acc / max(wsum, 1e-6);
    if (acc.w <= 1e-4) {
        dst_buf[idx] = 0u;
    } else {
        dst_buf[idx] = pack_rgba(vec4<f32>(lin_to_srgb3(acc.xyz / acc.w), acc.w));
    }
}

@compute @workgroup_size(16, 16)
fn cs_blur_v(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x); let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }
    let idx = gid.y * u.u0.x + gid.x;
    let sigma = u.f0.y;
    let do_blend = u.f0.z > 0.5;
    var blurred: vec4<f32>;
    if (sigma < 0.2) {
        blurred = unpack_rgba(src_buf[idx]);
    } else {
        let is_box = u.u0.z == 1u;
        let rad = min(i32(ceil(select(sigma * 2.5, sigma, is_box))), 28);
        let inv2s2 = 1.0 / max(2.0 * sigma * sigma, 0.01);
        var acc = vec4<f32>(0.0);
        var wsum = 0.0;
        for (var d = -rad; d <= rad; d = d + 1) {
            let sy = clamp(i32(gid.y) + d, 0, h - 1);
            let c = unpack_rgba(src_buf[u32(sy) * u.u0.x + gid.x]);
            let wgt = select(exp(-f32(d * d) * inv2s2), 1.0, is_box);
            let lin = srgb_to_lin3(c.xyz) * c.w;
            acc = acc + vec4<f32>(lin, c.w) * wgt;
            wsum = wsum + wgt;
        }
        acc = acc / max(wsum, 1e-6);
        if (acc.w <= 1e-4) {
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
        case 5u: { return (f32(extra_buf[uy * 64u + ux]) + 0.5) / 65536.0; }
        case 6u: {
            if (tmode == 0u) { return (f32(extra_buf[uy * 64u + ux]) + 0.5) / 65536.0; }
            let fx = (ux + u32(fract(f32(frame) * 0.7548777) * 64.0)) & 63u;
            let fy = (uy + u32(fract(f32(frame) * 0.5698403) * 64.0)) & 63u;
            return (f32(extra_buf[fy * 64u + fx]) + 0.5) / 65536.0;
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
    let spread = u.f0.y;
    let bias = u.f0.z;
    let ox = i32(u.f0.w);
    let oy = i32(u.f1.x);

    // Sample downscaled block center (or box average for small pixel_scale) when pixel_scale > 1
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
        u.f1.y, u.f1.z, h_shape, u.f1.w, u.f2.x, u32(u.f2.y)
    );
    if (invert) { t = 1.0 - t; }
    let base_rgb = clamp(src_c.xyz + vec3<f32>(bias), vec3<f32>(0.0), vec3<f32>(1.0));
    let offset = (t - 0.5) * spread;
    let adj = clamp(base_rgb + vec3<f32>(offset), vec3<f32>(0.0), vec3<f32>(1.0));

    // O(1) RGB555 LUT lookup matching CompiledPalette::nearest_index exactly!
    let r5 = u32(clamp(adj.x * 31.0 + 0.5, 0.0, 31.0));
    let g5 = u32(clamp(adj.y * 31.0 + 0.5, 0.0, 31.0));
    let b5 = u32(clamp(adj.z * 31.0 + 0.5, 0.0, 31.0));
    let lut_i = (r5 << 10u) | (g5 << 5u) | b5;
    let word = extra_buf[4096u + (lut_i >> 2u)];
    let pal_idx = (word >> ((lut_i & 3u) * 8u)) & 255u;
    let pcol = unpack_rgba(extra_buf[12288u + pal_idx]);
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, vec4<f32>(pcol.xyz, src_c.w), u.f0.x, u.u0.w));
}
"#;
