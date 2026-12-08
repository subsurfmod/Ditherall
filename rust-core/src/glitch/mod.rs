// SPDX-License-Identifier: GPL-3.0-or-later
//! Advanced Glitch & Signal Corruption engine for Undithered Studio (`G-001..G-030`, §§0–22).
//!
//! Architecture:
//! - True scene-linear premultiplied `f32` working buffer (`GlitchFrame`) with independent
//!   `emission` (HDR > 1.0), `signal`, `damage_mask`, `region_ids`, and `displacement` ports.
//! - Zero 8-bit quantization between modules; exact bypass when disabled, `master_mix == 0`,
//!   or no active events (`GLT-001`, `GLT-002`, `GLT-003`).
//! - Identical CPU & WGSL integer hash (`hash32`), deterministic event engine (`events`),
//!   shared reference-space region layout (`region`), and real `wgpu` compute passes (`gpu`).

pub mod channels;
pub mod codec_lab;
pub mod disintegrate;
pub mod events;
pub mod fragment;
pub mod glyphs;
pub mod gpu;
pub mod inject;
pub mod math_damage;
pub mod motion;
pub mod presets;
pub mod raster;
pub mod region;
pub mod settings;
pub mod static_fx;
pub mod stream;
pub mod temporal;
pub mod transitions;

use std::collections::HashMap;
use std::sync::OnceLock;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::audio::AudioAnalysisFrame;
use crate::glare::fx_glare_v3_f32;
use crate::layer_fx_v2::fx_glitch_slice_v2;
use crate::render_core::{srgb_to_linear as rc_srgb_to_linear, linear_to_srgb as rc_linear_to_srgb, RenderContext};
use crate::signal::{evaluate_field_binding, FieldAddress, FieldCombine, FieldSourceMap, ScalarField};
use crate::signal_fx::LayerTemporalState;

pub use events::{
    apply_event_binding, bake_track_events, eval_discrete_envelope, evaluate_failure_sequence,
    evaluate_group_events, BindingCombine, EnvelopeEasing, EventBinding, EventEvalContext,
    EventOutputField, EventTrack, FailureSequenceEval, GlitchEvent, GroupEventEval, OverlapMode,
    TrackEval, TriggerMode,
};
pub use region::{
    build_region_map, partition_axis, scale_ref_px, RegionGpu, RegionInfo, RegionLayoutKind,
    RegionLayoutParams, RegionMap, INVALID_REGION_ID,
};
pub use settings::{
    make_glitch_effect_layer, populate_module_defaults, upgrade_legacy_glitch_slice,
    validate_glitch_group, CoordSpace, EdgePolicy, EventClock, FailureStage, GlitchBlendMode,
    GlitchCapability, GlitchGroup, GlitchMacro, GlitchMacroTarget, GlitchModuleInstance,
    GlitchModuleKind, GlitchValidationReport, HolePolicy, InjectionAlphaPolicy, OutputView,
    RandomMode, SampleFilter, TimingMode, GLITCH_GROUP_SCHEMA_VERSION,
    GLITCH_MODULE_SCHEMA_VERSION,
};

// ============================================================================
// Deterministic Integer Hash & Math Primitives (CPU/WGSL Bit-Identical, §3.4)
// ============================================================================

/// Exact integer hash mirrored verbatim in `glitch/gpu.rs` WGSL (`GLT-006`).
#[inline]
pub fn hash32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// Mix a tuple of `u32` values without additive collision (§3.4).
#[inline]
pub fn mix_hash(parts: &[u32]) -> u32 {
    let mut h = 0x9E37_79B9u32;
    for &p in parts {
        h = hash32(h ^ p.wrapping_mul(0x85EB_CA6B));
        h = h.rotate_left(13).wrapping_mul(5).wrapping_add(0xE654_6B64);
    }
    hash32(h)
}

/// Deterministic unit float in `[0.0, 1.0)` with exact 24-bit mantissa matching WGSL `random01` (`GLT-006`).
#[inline]
pub fn unit_f32(x: u32) -> f32 {
    ((hash32(x) >> 8) as f32) * (1.0 / 16_777_216.0)
}

/// Deterministic signed float in `[-1.0, 1.0)`.
#[inline]
pub fn signed_f32(x: u32) -> f32 {
    unit_f32(x) * 2.0 - 1.0
}

/// Floor division for signed frames (`floor_div(-1, 4) == -1`, §3.4).
#[inline]
pub fn floor_div(a: i64, b: i64) -> i64 {
    let b = b.max(1);
    a.div_euclid(b)
}

/// Euclidean modulo (`euclid_mod(-1, 4) == 3`, §3.4).
#[inline]
pub fn euclid_mod(a: i64, b: i64) -> i64 {
    let b = b.max(1);
    a.rem_euclid(b)
}

/// Stable module namespace hash derived strictly from `module.id` (NEVER list index! `GLT-004`).
#[inline]
pub fn module_namespace_seed(group_seed: u32, module: &GlitchModuleInstance) -> u32 {
    let id_h = events::event_id_hash(&module.id);
    mix_hash(&[group_seed, id_h, module.seed_offset, 0x4D4F_4455])
}

/// Compute random epoch for a module based on `random_mode`, `hold_frames`, active event, and clock frame.
pub fn resolve_module_epoch(
    module: &GlitchModuleInstance,
    clock_frame: i64,
    active_event_id: u32,
    loop_period: u32,
) -> u32 {
    let mode = module.str_param("random_mode", "event");
    let hold = module.param("hold_frames", 2.0).round().clamp(1.0, 120.0) as i64;
    let f = if loop_period > 0 {
        euclid_mod(clock_frame, loop_period as i64)
    } else {
        clock_frame
    };
    match mode {
        "static" => 0,
        "frame" => f as u32,
        "hold" => floor_div(f, hold) as u32,
        "periodic" => {
            let p = hold.max(1);
            euclid_mod(f, p) as u32
        }
        // "event" (default): combine active event ID with hold epoch inside event
        _ => {
            if active_event_id != 0 {
                mix_hash(&[active_event_id, floor_div(f, hold) as u32])
            } else {
                floor_div(f, hold) as u32
            }
        }
    }
}

// ============================================================================
// Color & Premultiplied Linear Sampling Helpers (§2.2, §9.1)
// ============================================================================

#[inline]
fn srgb_u8_to_lin_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut t = [0.0f32; 256];
        let mut i = 0usize;
        while i < 256 {
            t[i] = rc_srgb_to_linear(i as f32 / 255.0);
            i += 1;
        }
        t
    })
}

const LIN_LUT_SIZE: usize = 16_384;

#[inline]
fn lin_to_srgb_u8_lut() -> &'static [u8; LIN_LUT_SIZE + 1] {
    static LUT: OnceLock<[u8; LIN_LUT_SIZE + 1]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut t = [0u8; LIN_LUT_SIZE + 1];
        let inv = 1.0 / (LIN_LUT_SIZE as f32);
        let mut i = 0usize;
        while i <= LIN_LUT_SIZE {
            let s = rc_linear_to_srgb(i as f32 * inv);
            t[i] = (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            i += 1;
        }
        t
    })
}

#[inline]
pub fn srgb_u8_to_linear(v: u8) -> f32 {
    srgb_u8_to_lin_lut()[v as usize]
}

#[inline]
pub fn linear_to_srgb_u8(v: f32) -> u8 {
    if !(v > 0.0) {
        return 0;
    }
    if v >= 1.0 {
        return 255;
    }
    if v <= 0.0031308 {
        return (v * 12.92 * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    }
    let idx = ((v * (LIN_LUT_SIZE as f32) + 0.5) as usize).min(LIN_LUT_SIZE);
    lin_to_srgb_u8_lut()[idx]
}

#[inline]
pub fn luma709(rgb: [f32; 3]) -> f32 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

/// Decode a human-readable `#RRGGBB` sRGB swatch into linear RGB (§2.2).
pub fn parse_hex_srgb_linear(hex: &str) -> [f32; 3] {
    let h = hex.trim().trim_start_matches('#');
    if h.len() >= 6 {
        let r = u8::from_str_radix(&h[0..2], 16).unwrap_or(36);
        let g = u8::from_str_radix(&h[2..4], 16).unwrap_or(221);
        let b = u8::from_str_radix(&h[4..6], 16).unwrap_or(235);
        return [
            srgb_u8_to_linear(r),
            srgb_u8_to_linear(g),
            srgb_u8_to_linear(b),
        ];
    }
    [0.018, 0.723, 0.831] // cyan fallback
}

/// Sample a linear palette swatch list at normalized `t in [0, 1]`.
pub fn sample_palette_linear(swatches: &[[f32; 3]], t: f32) -> [f32; 3] {
    if swatches.is_empty() {
        return [0.018, 0.723, 0.831];
    }
    if swatches.len() == 1 {
        return swatches[0];
    }
    let u = t.clamp(0.0, 1.0) * (swatches.len() - 1) as f32;
    let i0 = (u.floor() as usize).min(swatches.len() - 2);
    let f = u - i0 as f32;
    let a = swatches[i0];
    let b = swatches[i0 + 1];
    [
        a[0] + (b[0] - a[0]) * f,
        a[1] + (b[1] - a[1]) * f,
        a[2] + (b[2] - a[2]) * f,
    ]
}

#[inline]
pub fn resolve_coord(c: i32, extent: u32, policy: EdgePolicy) -> Option<u32> {
    let n = extent as i32;
    if n <= 0 {
        return None;
    }
    match policy {
        EdgePolicy::Clamp => Some(c.clamp(0, n - 1) as u32),
        EdgePolicy::Wrap => Some(c.rem_euclid(n) as u32),
        EdgePolicy::Mirror => {
            if n == 1 {
                return Some(0);
            }
            let period = 2 * (n - 1);
            let m = c.rem_euclid(period);
            let idx = if m >= n { period - m } else { m };
            Some(idx.clamp(0, n - 1) as u32)
        }
        EdgePolicy::Transparent => {
            if c < 0 || c >= n {
                None
            } else {
                Some(c as u32)
            }
        }
    }
}

/// Sample premultiplied linear `f32` RGBA buffer at pixel coordinates `(x, y)` (center convention).
#[inline]
fn sanitize_premul_texel(p: [f32; 4]) -> [f32; 4] {
    let a = if p[3].is_finite() { p[3].clamp(0.0, 1.0) } else { 0.0 };
    if a <= 1e-5 {
        [0.0, 0.0, 0.0, 0.0]
    } else {
        [
            if p[0].is_finite() { p[0] } else { 0.0 },
            if p[1].is_finite() { p[1] } else { 0.0 },
            if p[2].is_finite() { p[2] } else { 0.0 },
            a,
        ]
    }
}

pub fn sample_rgba_f32(
    buf: &[[f32; 4]],
    w: u32,
    h: u32,
    x: f32,
    y: f32,
    filter: SampleFilter,
    edge: EdgePolicy,
) -> [f32; 4] {
    if w == 0 || h == 0 || buf.is_empty() {
        return [0.0; 4];
    }
    match filter {
        SampleFilter::Nearest => {
            let ix = (x + 0.5).floor() as i32;
            let iy = (y + 0.5).floor() as i32;
            match (resolve_coord(ix, w, edge), resolve_coord(iy, h, edge)) {
                (Some(ux), Some(uy)) => sanitize_premul_texel(buf[(uy * w + ux) as usize]),
                _ => [0.0; 4],
            }
        }
        SampleFilter::Linear => {
            let x0 = x.floor() as i32;
            let y0 = y.floor() as i32;
            let fx = x - x0 as f32;
            let fy = y - y0 as f32;
            let get = |ix: i32, iy: i32| -> [f32; 4] {
                match (resolve_coord(ix, w, edge), resolve_coord(iy, h, edge)) {
                    (Some(ux), Some(uy)) => sanitize_premul_texel(buf[(uy * w + ux) as usize]),
                    _ => [0.0; 4],
                }
            };
            let c00 = get(x0, y0);
            let c10 = get(x0 + 1, y0);
            let c01 = get(x0, y0 + 1);
            let c11 = get(x0 + 1, y0 + 1);
            let mut out = [0.0f32; 4];
            for ch in 0..4 {
                let top = c00[ch] + (c10[ch] - c00[ch]) * fx;
                let bot = c01[ch] + (c11[ch] - c01[ch]) * fx;
                out[ch] = top + (bot - top) * fy;
            }
            out
        }
    }
}

pub fn parse_filter(s: &str) -> SampleFilter {
    match s {
        "linear" | "bilinear" => SampleFilter::Linear,
        _ => SampleFilter::Nearest,
    }
}

pub fn parse_edge(s: &str) -> EdgePolicy {
    match s {
        "wrap" | "repeat" => EdgePolicy::Wrap,
        "mirror" => EdgePolicy::Mirror,
        "transparent" | "zero" | "black" => EdgePolicy::Transparent,
        _ => EdgePolicy::Clamp,
    }
}

// ============================================================================
// Scene-Linear HDR Glitch Frame & Execution Context (§2.2, §3.2)
// ============================================================================

/// Working HDR scene-linear premultiplied surface carried across all modules in a `GlitchGroup`.
#[derive(Clone, Debug)]
pub struct GlitchFrame {
    pub width: u32,
    pub height: u32,
    /// Premultiplied scene-linear RGBA (`rgb` may exceed `1.0`).
    pub rgba: Vec<[f32; 4]>,
    /// Independent HDR emission contribution (`>= 0.0`, feeds Glare / emission port without double-counting).
    pub emission: Vec<[f32; 3]>,
    /// Latest generated synthetic signal buffer (for `OutputView::Signal` inspection).
    pub signal: Vec<[f32; 3]>,
    /// Accumulated normalized damage coverage mask `[0, 1]` (for `OutputView::DamageMask` / downstream Glare).
    pub damage_mask: Vec<f32>,
    /// Latest region ID map (for `OutputView::Regions`).
    pub region_ids: Vec<u32>,
    /// Accumulated displacement vector field (in pixels).
    pub displacement: Vec<[f32; 2]>,
    /// Optional block-state debug channel (`0=healthy, 1=damaged, 2=concealed, 3=recovered`).
    pub block_state: Vec<u8>,
    /// Optional optical flow debug field.
    pub flow_debug: Vec<[f32; 2]>,
}

impl GlitchFrame {
    pub fn from_u8_srgb(src_rgba: &[u8], w: u32, h: u32) -> Self {
        let n = (w as usize) * (h as usize);
        let lut = srgb_u8_to_lin_lut();
        let mut rgba = vec![[0.0f32; 4]; n];
        let valid_px = (src_rgba.len() / 4).min(n);
        rgba[..valid_px]
            .par_iter_mut()
            .zip(src_rgba[..valid_px * 4].par_chunks_exact(4))
            .for_each(|(dst, px)| {
                let a = px[3] as f32 * (1.0 / 255.0);
                // Convert straight sRGB u8 to premultiplied scene-linear f32 (guards zero-alpha RGB sentinel! `GLT-027`)
                *dst = [
                    lut[px[0] as usize] * a,
                    lut[px[1] as usize] * a,
                    lut[px[2] as usize] * a,
                    a,
                ];
            });
        Self::with_rgba(w, h, rgba)
    }

    pub fn from_f32_linear_premul(src_rgba: &[[f32; 4]], w: u32, h: u32) -> Self {
        let n = (w as usize) * (h as usize);
        let mut rgba = vec![[0.0f32; 4]; n];
        let copy_n = n.min(src_rgba.len());
        rgba[..copy_n].copy_from_slice(&src_rgba[..copy_n]);
        Self::with_rgba(w, h, rgba)
    }

    pub fn from_flat_f32_linear(src_flat: &[f32], w: u32, h: u32, premultiplied: bool) -> Self {
        let n = (w as usize) * (h as usize);
        let mut rgba = vec![[0.0f32; 4]; n];
        let avail_px = (src_flat.len() / 4).min(n);
        rgba[..avail_px]
            .par_iter_mut()
            .zip(src_flat[..avail_px * 4].par_chunks_exact(4))
            .for_each(|(dst, px)| {
                let a = px[3].clamp(0.0, 1.0);
                *dst = if premultiplied {
                    [px[0], px[1], px[2], a]
                } else {
                    [px[0] * a, px[1] * a, px[2] * a, a]
                };
            });
        Self::with_rgba(w, h, rgba)
    }

    pub fn with_rgba(w: u32, h: u32, rgba: Vec<[f32; 4]>) -> Self {
        let n = (w as usize) * (h as usize);
        Self {
            width: w,
            height: h,
            rgba,
            emission: vec![[0.0; 3]; n],
            signal: vec![[0.0; 3]; n],
            damage_mask: vec![0.0; n],
            region_ids: vec![INVALID_REGION_ID; n],
            displacement: vec![[0.0; 2]; n],
            block_state: vec![0; n],
            flow_debug: vec![[0.0; 2]; n],
        }
    }

    pub fn compute_luma_plane(&self) -> Vec<f32> {
        self.rgba
            .par_iter()
            .map(|p| luma709([p[0], p[1], p[2]]).clamp(0.0, 1.0))
            .collect()
    }

    /// Combined premultiplied HDR linear buffer (`rgba + emission` without double-counting).
    pub fn to_combined_f32_linear(&self) -> Vec<[f32; 4]> {
        let n = self.rgba.len();
        let mut out = vec![[0.0f32; 4]; n];
        out.par_iter_mut()
            .zip(self.rgba.par_iter())
            .zip(self.emission.par_iter())
            .for_each(|((dst, &p), &e)| {
                let r = (p[0] + e[0]).max(0.0);
                let g = (p[1] + e[1]).max(0.0);
                let b = (p[2] + e[2]).max(0.0);
                let em_max = e[0].max(e[1]).max(e[2]);
                let a = if em_max > 1e-4 {
                    p[3].max(em_max.min(1.0)).clamp(0.0, 1.0)
                } else {
                    p[3].clamp(0.0, 1.0)
                };
                *dst = [r, g, b, a];
            });
        out
    }

    /// Convert selected `OutputView` to straight sRGB `u8` RGBA for preview / SDR export.
    pub fn render_view_to_u8(&self, view: OutputView, flash_cap: Option<f32>) -> Vec<u8> {
        let n = (self.width as usize) * (self.height as usize);
        let mut out = vec![0u8; n * 4];
        let _ = lin_to_srgb_u8_lut();
        match view {
            OutputView::Combined => {
                out.par_chunks_exact_mut(4)
                    .zip(self.rgba.par_iter())
                    .zip(self.emission.par_iter())
                    .for_each(|((dst, &p), &e)| {
                        let mut r = (p[0] + e[0]).max(0.0);
                        let mut g = (p[1] + e[1]).max(0.0);
                        let mut b = (p[2] + e[2]).max(0.0);
                        if let Some(cap) = flash_cap {
                            let m = r.max(g).max(b);
                            if m > cap && m > 1e-5 {
                                let s = cap / m;
                                r *= s;
                                g *= s;
                                b *= s;
                            }
                        }
                        let em_max = e[0].max(e[1]).max(e[2]);
                        let a = p[3]
                            .max(if em_max > 1e-4 { em_max.min(1.0) } else { 0.0 })
                            .clamp(0.0, 1.0);
                        let (sr, sg, sb) = if a > 1e-5 {
                            let inv_a = 1.0 / a;
                            (r * inv_a, g * inv_a, b * inv_a)
                        } else {
                            (0.0, 0.0, 0.0)
                        };
                        dst[0] = linear_to_srgb_u8(sr);
                        dst[1] = linear_to_srgb_u8(sg);
                        dst[2] = linear_to_srgb_u8(sb);
                        dst[3] = (a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    });
            }
            OutputView::DamageMask => {
                out.par_chunks_exact_mut(4)
                    .zip(self.damage_mask.par_iter())
                    .for_each(|(dst, &dm)| {
                        let v = (dm.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                        dst[0] = v;
                        dst[1] = v;
                        dst[2] = v;
                        dst[3] = 255;
                    });
            }
            OutputView::Signal => {
                out.par_chunks_exact_mut(4)
                    .zip(self.signal.par_iter())
                    .for_each(|(dst, &s)| {
                        dst[0] = linear_to_srgb_u8(s[0]);
                        dst[1] = linear_to_srgb_u8(s[1]);
                        dst[2] = linear_to_srgb_u8(s[2]);
                        dst[3] = 255;
                    });
            }
            OutputView::Emission => {
                out.par_chunks_exact_mut(4)
                    .zip(self.emission.par_iter())
                    .for_each(|(dst, &e)| {
                        let map = |v: f32| v.max(0.0) / (1.0 + v.max(0.0) * 0.25);
                        dst[0] = linear_to_srgb_u8(map(e[0]));
                        dst[1] = linear_to_srgb_u8(map(e[1]));
                        dst[2] = linear_to_srgb_u8(map(e[2]));
                        dst[3] = 255;
                    });
            }
            OutputView::Regions => {
                out.par_chunks_exact_mut(4)
                    .zip(self.region_ids.par_iter())
                    .for_each(|(dst, &rid)| {
                        if rid == INVALID_REGION_ID {
                            dst[0] = 16;
                            dst[1] = 18;
                            dst[2] = 24;
                        } else {
                            dst[0] = ((hash32(rid.wrapping_mul(3) + 1) & 0xFF) as u8).max(32);
                            dst[1] = ((hash32(rid.wrapping_mul(7) + 2) & 0xFF) as u8).max(32);
                            dst[2] = ((hash32(rid.wrapping_mul(11) + 3) & 0xFF) as u8).max(32);
                        }
                        dst[3] = 255;
                    });
            }
            OutputView::BlockState => {
                out.par_chunks_exact_mut(4)
                    .zip(self.block_state.par_iter())
                    .for_each(|(dst, &bs)| {
                        match bs {
                            1 => { dst[0] = 235; dst[1] = 64; dst[2] = 74; }
                            2 => { dst[0] = 245; dst[1] = 188; dst[2] = 56; }
                            3 => { dst[0] = 56; dst[1] = 224; dst[2] = 152; }
                            _ => { dst[0] = 24; dst[1] = 36; dst[2] = 48; }
                        }
                        dst[3] = 255;
                    });
            }
            OutputView::FlowDebug => {
                out.par_chunks_exact_mut(4)
                    .zip(self.flow_debug.par_iter())
                    .for_each(|(dst, &fv)| {
                        dst[0] = ((fv[0] * 6.0 + 128.0).clamp(0.0, 255.0)) as u8;
                        dst[1] = ((fv[1] * 6.0 + 128.0).clamp(0.0, 255.0)) as u8;
                        dst[2] = (fv[0].hypot(fv[1]) * 10.0).clamp(0.0, 255.0) as u8;
                        dst[3] = 255;
                    });
            }
        }
        out
    }
}

/// Per-module runtime backend report (`GLT-080`, §16.4).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModuleExecRecord {
    pub module_id: String,
    pub kind: String,
    pub backend: String, // "gpu" | "cpu" | "bypass"
    pub elapsed_ms: f32,
    pub note: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GlitchRenderDiagnostics {
    pub bypassed: bool,
    pub active_events: usize,
    pub max_event_energy: f32,
    pub measured_coverage: f32,
    pub modules: Vec<ModuleExecRecord>,
    pub warnings: Vec<String>,
}

/// Complete execution context for a `GlitchGroup` render call.
pub struct GlitchExecContext<'a> {
    pub project_frame: i64,
    pub composition_frame: i64,
    pub clip_frame: i64,
    pub source_frame: i64,
    pub fps: f64,
    pub is_video: bool,
    pub is_export: bool,
    pub prefer_gpu: bool,
    pub marker_frames: &'a [i64],
    pub audio_timeline: Option<&'a [AudioAnalysisFrame]>,
    pub recorded_triggers: &'a [(i64, f32)],
    pub field_sources: Option<&'a FieldSourceMap<'a>>,
    pub secondary_b: Option<&'a GlitchFrame>,
    pub transition_progress: Option<f32>,
    pub temporal_state: Option<&'a mut LayerTemporalState>,
    /// Optional historical frames indexed by `frame_idx -> linear premul RGBA` (for deterministic seeking / time_fragments).
    pub history_frames: Option<&'a HashMap<i64, Vec<[f32; 4]>>>,
    /// Optional editable source text string for `GlyphDamage` (original text is NEVER mutated! `GLT-040`).
    pub source_text: Option<&'a str>,
}

impl<'a> Default for GlitchExecContext<'a> {
    fn default() -> Self {
        Self {
            project_frame: 0,
            composition_frame: 0,
            clip_frame: 0,
            source_frame: 0,
            fps: 30.0,
            is_video: false,
            is_export: false,
            prefer_gpu: true,
            marker_frames: &[],
            audio_timeline: None,
            recorded_triggers: &[],
            field_sources: None,
            secondary_b: None,
            transition_progress: None,
            temporal_state: None,
            history_frames: None,
            source_text: None,
        }
    }
}

impl<'a> GlitchExecContext<'a> {
    pub fn clock_frame(&self, clock: EventClock, preview_ref_frame: i64) -> i64 {
        if !self.is_video && self.source_frame == 0 && self.project_frame == 0 && preview_ref_frame != 0 {
            return preview_ref_frame;
        }
        match clock {
            EventClock::Source => self.source_frame,
            EventClock::ClipLocal => self.clip_frame,
            EventClock::Composition => self.composition_frame,
            EventClock::Project => self.project_frame,
        }
    }
}

/// Strip one-shot authored events and failure-sequence collapse stages from a preset group so it
/// stays continuously active across the entire clip (`TimingMode::Manual`), promoting zero-rest
/// sequence-driven parameters (`collapse` / `progress`) to visible continuous values.
pub fn make_group_continuous(grp: &mut GlitchGroup) {
    let had_sequence = !grp.failure_stages.is_empty();
    grp.timing_mode = TimingMode::Manual;
    grp.event_tracks.clear();
    grp.failure_stages.clear();
    for m in &mut grp.modules {
        m.event_binding = None;
        if had_sequence {
            match m.kind {
                GlitchModuleKind::PixelStream => {
                    if m.param("collapse", 0.0) <= 1e-4 {
                        m.params.insert("collapse".into(), 0.55);
                    }
                }
                GlitchModuleKind::Disintegrate => {
                    if m.param("progress", 0.0) <= 1e-4 {
                        m.params.insert("progress".into(), 0.35);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Evaluate effective scalar parameters for a module after applying macros, event bindings,
/// and failure sequence stage curves (§3.3, §4.3, §4.4).
pub fn resolve_effective_module(
    group: &GlitchGroup,
    module: &GlitchModuleInstance,
    events: &GroupEventEval,
) -> (GlitchModuleInstance, bool, u32) {
    let mut eff = module.clone();
    let mut active_evt_id = 0u32;

    // 1. Group macros (editable macro targets modulate module params)
    for mac in &group.macros {
        let mv = mac.value.clamp(0.0, 1.0);
        for tgt in &mac.targets {
            if tgt.module_id == module.id && !tgt.param_id.is_empty() {
                let mapped = tgt.min_val + (tgt.max_val - tgt.min_val) * mv;
                let base = eff.param(&tgt.param_id, mapped);
                let w = tgt.weight.clamp(0.0, 1.0);
                eff.params
                    .insert(tgt.param_id.clone(), base * (1.0 - w) + mapped * w);
            }
        }
    }

    // 2. Event bindings & module-level event_binding gate (`GLT-003`, §4.3)
    // In `TimingMode::Manual`, modules run continuously across the whole clip without event-track gating!
    let mut bound_by_track = false;
    let mut any_bound_track_active = false;
    if group.timing_mode != TimingMode::Manual {
        for tr in &group.event_tracks {
            let Some(te) = events.tracks.get(&tr.id) else {
                continue;
            };
            if module.event_binding.as_deref() == Some(tr.id.as_str()) {
                bound_by_track = true;
                if te.active {
                    any_bound_track_active = true;
                    active_evt_id = te.active_event_id;
                    let amt = eff.param("amount", 1.0);
                    eff.params.insert("amount".into(), amt * te.energy.max(0.0));
                    for (ok, &ov) in &te.overrides {
                        eff.params.insert(ok.clone(), ov);
                    }
                }
            }
            for b in &tr.bindings {
                if b.module_id == module.id {
                    bound_by_track = true;
                    if te.active {
                        any_bound_track_active = true;
                        active_evt_id = te.active_event_id;
                    }
                    let default_v = if module.kind == GlitchModuleKind::SourceGate && b.property == "visibility" {
                        1.0
                    } else {
                        eff.param(&b.property, 0.0)
                    };
                    let new_v = apply_event_binding(default_v, b, te);
                    eff.params.insert(b.property.clone(), new_v);
                }
            }
        }
    }

    // 3. Failure sequence macro curves (only active when not in Manual continuous mode)
    let in_sequence_mode =
        group.timing_mode == TimingMode::Sequence && !group.failure_stages.is_empty();
    let seq_driven_kind = matches!(
        module.kind,
        GlitchModuleKind::SourceGate
            | GlitchModuleKind::SignalInject
            | GlitchModuleKind::PixelStream
            | GlitchModuleKind::Disintegrate
            | GlitchModuleKind::Residual
    );
    if group.timing_mode != TimingMode::Manual && events.sequence.active {
        let seq = &events.sequence;
        match module.kind {
            GlitchModuleKind::SourceGate => {
                eff.params
                    .insert("visibility".into(), seq.source_visibility.clamp(0.0, 1.0));
            }
            GlitchModuleKind::SignalInject => {
                let g = eff.param("emission_gain", 2.5);
                eff.params
                    .insert("emission_gain".into(), g * seq.injected_gain.max(0.0));
                if seq.injected_gain <= 1e-5 {
                    eff.params.insert("amount".into(), 0.0);
                }
                if seq.coverage > 0.0 {
                    eff.params.insert("coverage_target".into(), seq.coverage);
                }
            }
            GlitchModuleKind::PixelStream => {
                eff.params
                    .insert("collapse".into(), seq.stream_collapse.clamp(0.0, 1.0));
                if seq.stream_collapse <= 1e-5 {
                    eff.params.insert("amount".into(), 0.0);
                }
            }
            GlitchModuleKind::Disintegrate => {
                eff.params
                    .insert("progress".into(), seq.dropout.clamp(0.0, 1.0));
                if seq.dropout <= 1e-5 {
                    eff.params.insert("amount".into(), 0.0);
                }
            }
            GlitchModuleKind::Residual => {
                let g = eff.param("hdr_gain", 0.3);
                eff.params
                    .insert("hdr_gain".into(), g * seq.residual_gain.max(0.0));
                if seq.residual_gain <= 1e-5 {
                    eff.params.insert("amount".into(), 0.0);
                }
            }
            _ => {}
        }
    } else if in_sequence_mode && seq_driven_kind && !any_bound_track_active {
        // Before `sequence_start_frame` in Sequence timing mode: exact clean bypass (`GLT-003`, §4.4)
        return (eff, false, active_evt_id);
    }

    // Default rule (§4.3, `GLT-003`): if bound to event track(s) and none active, module is neutral
    // (and SourceGate at visibility=1.0 with blackout_all=0 is exact identity).
    let module_active = if bound_by_track && !any_bound_track_active && !events.sequence.active {
        false
    } else if module.kind == GlitchModuleKind::SourceGate {
        eff.param("visibility", 1.0) < 0.9999 || eff.param("blackout_all", 0.0) > 0.5
    } else {
        eff.param("amount", 1.0) > 1e-5
    };

    (eff, module_active, active_evt_id)
}

/// Evaluate a `FieldBinding` across an entire `(w, h)` frame into a normalized `[0, 1]` `ScalarField` mask.
fn build_field_mask_from_binding(
    fb: &crate::signal::FieldBinding,
    frame_u8: &[u8],
    w: u32,
    h: u32,
    sources: Option<&FieldSourceMap<'_>>,
) -> ScalarField {
    let src_field = if fb.source_layer_id == 0 {
        ScalarField::from_rgba(frame_u8, w, h, fb.channel)
    } else if let Some(map) = sources {
        if let Some(&(src_rgba, sw, sh)) = map.get(&fb.source_layer_id) {
            ScalarField::from_rgba(src_rgba, sw, sh, fb.channel)
        } else {
            ScalarField::constant(w, h, 0.0)
        }
    } else {
        ScalarField::constant(w, h, 0.0)
    };
    let n = (w as usize).saturating_mul(h as usize);
    let mut data = vec![0.0f32; n];
    let base = match fb.combine {
        FieldCombine::Multiply | FieldCombine::Min | FieldCombine::Replace | FieldCombine::DivideSafe => 1.0,
        FieldCombine::Add | FieldCombine::Max | FieldCombine::Subtract | FieldCombine::Difference => 0.0,
    };
    let wu = w as usize;
    data.par_chunks_exact_mut(wu)
        .enumerate()
        .for_each(|(y_u, row)| {
            let y = y_u as u32;
            for x in 0..w {
                let raw = src_field.sample_aligned(x, y, w, h, fb.address);
                row[x as usize] = evaluate_field_binding(base, raw, fb).clamp(0.0, 1.0);
            }
        });
    ScalarField { width: w, height: h, data }
}

/// Resolve an optional per-module spatial field mask (`ScalarField`) and report missing-source warnings (`GLT-042`).
pub fn resolve_module_mask(
    module: &GlitchModuleInstance,
    frame_u8: &[u8],
    w: u32,
    h: u32,
    sources: Option<&FieldSourceMap<'_>>,
    warnings: &mut Vec<String>,
) -> Option<ScalarField> {
    let mut active_field: Option<ScalarField> = None;
    for fb in &module.fields {
        if !fb.enabled || fb.strength.abs() <= 1e-6 {
            continue;
        }
        if fb.source_layer_id > 0 {
            let found = sources.map(|s| s.contains_key(&fb.source_layer_id)).unwrap_or(false);
            if !found {
                warnings.push(format!(
                    "Module '{}' field binding '{}' references missing source layer #{}",
                    module.id, fb.param_id, fb.source_layer_id
                ));
                continue;
            }
        }
        if fb.param_id == "mask" || fb.param_id == "coverage" || fb.param_id == "amount" {
            let f = build_field_mask_from_binding(fb, frame_u8, w, h, sources);
            active_field = Some(f);
        }
    }
    active_field
}

/// Main scene-linear HDR entry point executing an entire `GlitchGroup` in editor order (§3.2).
/// Guarantees exact identity on disabled / `master_mix <= 0` / no active events (`GLT-001`, `GLT-002`, `GLT-003`).
pub fn execute_glitch_group_f32(
    input: &GlitchFrame,
    group: &GlitchGroup,
    ctx: &mut GlitchExecContext<'_>,
) -> (GlitchFrame, GlitchRenderDiagnostics) {
    // Check early bypass BEFORE cloning 920 MB frame!
    let w = input.width;
    let h = input.height;
    let mix = group.master_mix.clamp(0.0, 1.0);
    if w == 0 || h == 0 || mix <= 0.0 || group.modules.is_empty() {
        let mut diag = GlitchRenderDiagnostics::default();
        diag.bypassed = true;
        return (input.clone(), diag);
    }
    execute_glitch_group_f32_owned(input.clone(), None, group, ctx, None)
}

/// Zero-copy owned execution path used by `execute_glitch_group_u8` so high-MP images NEVER
/// double-allocate `GlitchFrame` (~920 MB saved at 5016×2823!).
fn execute_glitch_group_f32_owned(
    mut work: GlitchFrame,
    orig_u8_for_mask: Option<&[u8]>,
    group: &GlitchGroup,
    ctx: &mut GlitchExecContext<'_>,
    precomputed: Option<(Vec<String>, GroupEventEval)>,
) -> (GlitchFrame, GlitchRenderDiagnostics) {
    let mut diag = GlitchRenderDiagnostics::default();
    let w = work.width;
    let h = work.height;
    if w == 0 || h == 0 {
        diag.bypassed = true;
        return (work, diag);
    }

    let mix = group.master_mix.clamp(0.0, 1.0);
    if mix <= 0.0 || group.modules.is_empty() {
        diag.bypassed = true;
        return (work, diag);
    }

    let clock_f = ctx.clock_frame(group.clock, group.preview_ref_frame);
    let group_events = if let Some((pre_warn, pre_ev)) = precomputed {
        diag.warnings.extend(pre_warn);
        pre_ev
    } else {
        let val_rep = validate_glitch_group(group);
        diag.warnings.extend(val_rep.warnings);
        if !val_rep.ok {
            diag.warnings.extend(val_rep.errors);
            diag.bypassed = true;
            return (work, diag);
        }
        let evt_ctx = EventEvalContext {
            frame: clock_f,
            fps: ctx.fps.max(1.0),
            loop_period: group.loop_period_frames,
            marker_frames: ctx.marker_frames,
            audio_timeline: ctx.audio_timeline,
            motion_energy: None,
            transition_progress: ctx.transition_progress,
            recorded_triggers: ctx.recorded_triggers,
        };
        evaluate_group_events(group, &evt_ctx)
    };
    diag.active_events = group_events
        .tracks
        .values()
        .map(|t| t.active_count)
        .sum();
    diag.max_event_energy = group_events.max_energy;

    // Only save `orig_rgba` (NOT emission/signal/displacement/flow) when wet/dry mix or group_mask is active!
    let has_active_group_mask = group
        .group_mask
        .as_ref()
        .is_some_and(|gfb| gfb.enabled && gfb.strength.abs() > 1e-6);
    let saved_orig_rgba = if mix < 0.9999 || has_active_group_mask {
        Some(work.rgba.clone())
    } else {
        None
    };
    let group_mask_field = if has_active_group_mask {
        let gfb = group.group_mask.as_ref().unwrap();
        if let Some(u8_in) = orig_u8_for_mask {
            Some(build_field_mask_from_binding(gfb, u8_in, w, h, ctx.field_sources))
        } else {
            let in_u8 = work.render_view_to_u8(OutputView::Combined, None);
            Some(build_field_mask_from_binding(gfb, &in_u8, w, h, ctx.field_sources))
        }
    } else {
        None
    };

    // Pre-resolve every module step so contiguous GPU-eligible modules can be batched into
    // ONE VRAM upload -> N ping-pong compute passes -> ONE readback!
    enum ResolvedStep {
        Bypass {
            module_id: String,
            kind: String,
            note: String,
        },
        Active {
            module_id: String,
            kind: String,
            eff_mod: GlitchModuleInstance,
            mod_seed: u32,
            epoch: u32,
            active_evt_id: u32,
        },
    }

    let any_solo = group.modules.iter().any(|m| m.solo && m.enabled);
    let ref_h = group.reference_extent[1].max(1);
    let mut steps: Vec<ResolvedStep> = Vec::with_capacity(group.modules.len());

    for raw_mod in &group.modules {
        if !raw_mod.enabled
            || (any_solo && !raw_mod.solo)
            || raw_mod.kind == GlitchModuleKind::Unknown
        {
            let note = if raw_mod.kind == GlitchModuleKind::Unknown {
                format!(
                    "Unsupported module kind '{}' preserved as placeholder",
                    raw_mod.unknown_kind_raw.as_deref().unwrap_or("unknown")
                )
            } else {
                "Bypassed".into()
            };
            steps.push(ResolvedStep::Bypass {
                module_id: raw_mod.id.clone(),
                kind: raw_mod.kind.id().into(),
                note,
            });
            continue;
        }

        let (eff_mod, active, active_evt_id) = resolve_effective_module(group, raw_mod, &group_events);
        if !active {
            steps.push(ResolvedStep::Bypass {
                module_id: raw_mod.id.clone(),
                kind: raw_mod.kind.id().into(),
                note: "Inactive event/zero amount".into(),
            });
            continue;
        }

        let mod_seed = module_namespace_seed(group.seed, &eff_mod);
        let epoch = resolve_module_epoch(&eff_mod, clock_f, active_evt_id, group.loop_period_frames);
        steps.push(ResolvedStep::Active {
            module_id: raw_mod.id.clone(),
            kind: raw_mod.kind.id().into(),
            eff_mod,
            mod_seed,
            epoch,
            active_evt_id,
        });
    }

    let mut any_module_ran = false;
    let mut step_idx = 0usize;

    while step_idx < steps.len() {
        match &steps[step_idx] {
            ResolvedStep::Bypass {
                module_id,
                kind,
                note,
            } => {
                diag.modules.push(ModuleExecRecord {
                    module_id: module_id.clone(),
                    kind: kind.clone(),
                    backend: "bypass".into(),
                    elapsed_ms: 0.0,
                    note: note.clone(),
                });
                step_idx += 1;
                continue;
            }
            ResolvedStep::Active { eff_mod, .. } => {
                // Attempt batched GPU execution across the longest contiguous run of unmasked active modules!
                if ctx.prefer_gpu && eff_mod.fields.is_empty() {
                    let mut run_indices: Vec<usize> = Vec::new();
                    let mut scan = step_idx;
                    while scan < steps.len() {
                        match &steps[scan] {
                            ResolvedStep::Bypass { .. } => {
                                scan += 1;
                            }
                            ResolvedStep::Active { eff_mod: m, .. } => {
                                if m.fields.is_empty() {
                                    run_indices.push(scan);
                                    scan += 1;
                                } else {
                                    break;
                                }
                            }
                        }
                    }

                    let batch_items: Vec<(&GlitchModuleInstance, u32, u32, i64)> = run_indices
                        .iter()
                        .filter_map(|&si| match &steps[si] {
                            ResolvedStep::Active {
                                eff_mod: m,
                                mod_seed,
                                epoch,
                                ..
                            } => Some((m, *mod_seed, *epoch, clock_f)),
                            _ => None,
                        })
                        .collect();

                    let outcome = gpu::try_execute_batch_gpu(&mut work, &batch_items, ref_h);
                    if outcome.executed > 0 {
                        any_module_ran = true;
                        let last_exec_step = run_indices[outcome.executed - 1];
                        let mut gpu_pos = 0usize;
                        for si in step_idx..=last_exec_step {
                            match &steps[si] {
                                ResolvedStep::Bypass {
                                    module_id,
                                    kind,
                                    note,
                                } => {
                                    diag.modules.push(ModuleExecRecord {
                                        module_id: module_id.clone(),
                                        kind: kind.clone(),
                                        backend: "bypass".into(),
                                        elapsed_ms: 0.0,
                                        note: note.clone(),
                                    });
                                }
                                ResolvedStep::Active {
                                    module_id, kind, ..
                                } => {
                                    let ms = outcome
                                        .elapsed_ms
                                        .get(gpu_pos)
                                        .copied()
                                        .unwrap_or(0.0)
                                        as f32;
                                    gpu_pos += 1;
                                    diag.modules.push(ModuleExecRecord {
                                        module_id: module_id.clone(),
                                        kind: kind.clone(),
                                        backend: "gpu".into(),
                                        elapsed_ms: ms,
                                        note: String::new(),
                                    });
                                }
                            }
                        }
                        step_idx = last_exec_step + 1;
                        continue;
                    }
                }
            }
        }

        // CPU fallback / CPU-specialized module execution for `steps[step_idx]`
        let t0 = std::time::Instant::now();
        let ResolvedStep::Active {
            module_id,
            kind,
            eff_mod,
            mod_seed,
            epoch,
            active_evt_id,
        } = &steps[step_idx]
        else {
            step_idx += 1;
            continue;
        };
        let mod_seed = *mod_seed;
        let epoch = *epoch;
        let active_evt_id = *active_evt_id;

        // Resolve optional spatial field mask (only converts to u8 if field bindings actually exist)
        let mod_mask = if !eff_mod.fields.is_empty() {
            let snap_u8 = work.render_view_to_u8(OutputView::Combined, None);
            resolve_module_mask(eff_mod, &snap_u8, w, h, ctx.field_sources, &mut diag.warnings)
        } else {
            None
        };

        let before_state = if mod_mask.is_some() {
            Some((
                work.rgba.clone(),
                work.emission.clone(),
                work.signal.clone(),
                work.damage_mask.clone(),
            ))
        } else {
            None
        };

        any_module_ran = true;
        match eff_mod.kind {
            GlitchModuleKind::LegacySlice => {
                let in_u8 = work.render_view_to_u8(OutputView::Combined, None);
                let rctx = RenderContext::for_frame(clock_f.max(0) as u32, ctx.fps, w, h);
                let out_u8 = fx_glitch_slice_v2(
                    &in_u8,
                    w,
                    h,
                    &eff_mod.params,
                    &eff_mod.string_params,
                    &rctx,
                );
                let next = GlitchFrame::from_u8_srgb(&out_u8, w, h);
                work.rgba = next.rgba;
            }
            GlitchModuleKind::Fragment => {
                fragment::apply_fragment(&mut work, eff_mod, mod_seed, epoch, ref_h, mod_mask.as_ref());
            }
            GlitchModuleKind::BlockDamage => {
                fragment::apply_block_damage(
                    &mut work,
                    eff_mod,
                    mod_seed,
                    epoch,
                    ref_h,
                    clock_f,
                    ctx.history_frames,
                    &mut diag.warnings,
                );
            }
            GlitchModuleKind::SignalInject => {
                inject::apply_signal_inject(&mut work, eff_mod, mod_seed, epoch, clock_f, ctx.fps, ref_h);
            }
            GlitchModuleKind::Static => {
                static_fx::apply_static(&mut work, eff_mod, mod_seed, epoch, clock_f, ref_h);
            }
            GlitchModuleKind::ChannelDesync => {
                channels::apply_channel_desync(
                    &mut work,
                    eff_mod,
                    mod_seed,
                    epoch,
                    ref_h,
                    clock_f,
                    ctx.history_frames,
                );
            }
            GlitchModuleKind::Overload => {
                channels::apply_overload(&mut work, eff_mod, mod_seed, epoch, ref_h);
            }
            GlitchModuleKind::PixelStream => {
                stream::apply_pixel_stream(&mut work, eff_mod, mod_seed, epoch, ref_h, ctx.temporal_state.as_deref_mut());
            }
            GlitchModuleKind::PixelSort => {
                stream::apply_pixel_sort(&mut work, eff_mod, mod_seed, epoch);
            }
            GlitchModuleKind::SourceGate => {
                disintegrate::apply_source_gate(&mut work, eff_mod);
            }
            GlitchModuleKind::Disintegrate => {
                disintegrate::apply_disintegrate(&mut work, eff_mod, mod_seed, epoch, ref_h);
            }
            GlitchModuleKind::Residual => {
                disintegrate::apply_residual(&mut work, eff_mod, mod_seed, epoch, clock_f, ref_h, active_evt_id != 0 || group_events.any_event_active);
            }
            GlitchModuleKind::EventDriver | GlitchModuleKind::FailureSequence => {
                // Pure control modules already evaluated in `group_events`
            }
            GlitchModuleKind::TimeFragments => {
                temporal::apply_time_fragments(
                    &mut work,
                    eff_mod,
                    mod_seed,
                    epoch,
                    ref_h,
                    clock_f,
                    ctx.history_frames,
                    ctx.temporal_state.as_deref_mut(),
                    &mut diag.warnings,
                );
            }
            GlitchModuleKind::PacketLoss => {
                temporal::apply_packet_loss(
                    &mut work,
                    eff_mod,
                    mod_seed,
                    ref_h,
                    clock_f,
                    ctx.history_frames,
                    ctx.temporal_state.as_deref_mut(),
                    group_events.sequence.reset_temporal,
                );
            }
            GlitchModuleKind::MotionDamage => {
                motion::apply_motion_damage(
                    &mut work,
                    eff_mod,
                    mod_seed,
                    ref_h,
                    clock_f,
                    ctx.history_frames,
                    ctx.temporal_state.as_deref_mut(),
                    group_events.sequence.reset_temporal,
                );
            }
            GlitchModuleKind::Compression => {
                math_damage::apply_compression(&mut work, eff_mod, mod_seed, epoch, ref_h);
            }
            GlitchModuleKind::BitDamage => {
                math_damage::apply_bit_damage(&mut work, eff_mod, mod_seed, epoch, clock_f, ctx.history_frames);
            }
            GlitchModuleKind::SpectralDamage => {
                math_damage::apply_spectral_damage(&mut work, eff_mod, mod_seed, epoch);
            }
            GlitchModuleKind::RasterDamage => {
                raster::apply_raster_damage(&mut work, eff_mod, mod_seed, epoch, clock_f, ref_h);
            }
            GlitchModuleKind::DisplayFailure => {
                raster::apply_display_failure(&mut work, eff_mod, mod_seed, epoch, clock_f, ref_h);
            }
            GlitchModuleKind::GlyphDamage => {
                glyphs::apply_glyph_damage(&mut work, eff_mod, mod_seed, epoch, clock_f, ref_h, ctx.source_text);
            }
            GlitchModuleKind::Diagnostics => {
                glyphs::apply_diagnostics(&mut work, eff_mod, mod_seed, epoch, clock_f, ref_h);
            }
            GlitchModuleKind::FragmentReveal => {
                glyphs::apply_fragment_reveal(&mut work, eff_mod, mod_seed, epoch, clock_f, ref_h);
            }
            GlitchModuleKind::Transition => {
                if let Some(frame_b) = ctx.secondary_b {
                    let p = ctx
                        .transition_progress
                        .unwrap_or_else(|| eff_mod.param("progress", 0.5));
                    transitions::apply_glitch_transition_f32(&mut work, frame_b, eff_mod, p, mod_seed, ref_h);
                } else {
                    diag.warnings.push(format!(
                        "Transition module '{}' has no secondary input B",
                        eff_mod.id
                    ));
                }
            }
            GlitchModuleKind::CodecExperiment => {
                codec_lab::apply_codec_experiment_module(&mut work, eff_mod, &mut diag.warnings);
            }
            GlitchModuleKind::Unknown => {}
        }

        // Apply per-module spatial field mask in parallel across rgba, HDR emission, signal, and damage_mask
        if let (
            Some((orig_rgba, orig_emission, orig_signal, orig_damage)),
            Some(mask_f),
        ) = (before_state, mod_mask)
        {
            let wu = w as usize;
            work.rgba
                .par_chunks_exact_mut(wu)
                .zip(work.emission.par_chunks_exact_mut(wu))
                .zip(work.signal.par_chunks_exact_mut(wu))
                .zip(work.damage_mask.par_chunks_exact_mut(wu))
                .enumerate()
                .for_each(|(y_u, (((rgba_row, em_row), sig_row), dmg_row))| {
                    let y = y_u as u32;
                    let row = y_u * wu;
                    for x in 0..wu {
                        let i = row + x;
                        let m = mask_f
                            .sample_aligned(x as u32, y, w, h, FieldAddress::Clamp)
                            .clamp(0.0, 1.0);
                        let a = orig_rgba[i];
                        let b = rgba_row[x];
                        rgba_row[x] = [
                            a[0] + (b[0] - a[0]) * m,
                            a[1] + (b[1] - a[1]) * m,
                            a[2] + (b[2] - a[2]) * m,
                            a[3] + (b[3] - a[3]) * m,
                        ];
                        let ea = orig_emission[i];
                        let eb = em_row[x];
                        em_row[x] = [
                            ea[0] + (eb[0] - ea[0]) * m,
                            ea[1] + (eb[1] - ea[1]) * m,
                            ea[2] + (eb[2] - ea[2]) * m,
                        ];
                        let sa = orig_signal[i];
                        let sb = sig_row[x];
                        sig_row[x] = [
                            sa[0] + (sb[0] - sa[0]) * m,
                            sa[1] + (sb[1] - sa[1]) * m,
                            sa[2] + (sb[2] - sa[2]) * m,
                        ];
                        dmg_row[x] = orig_damage[i] + (dmg_row[x] - orig_damage[i]) * m;
                    }
                });
        }

        diag.modules.push(ModuleExecRecord {
            module_id: module_id.clone(),
            kind: kind.clone(),
            backend: "cpu".into(),
            elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
            note: String::new(),
        });
        step_idx += 1;
    }

    if !any_module_ran {
        diag.bypassed = true;
        return (work, diag);
    }

    // Optional shared downstream HDR Glare (reuses `glare::fx_glare_v3_f32` — NO second bloom implementation! §3.2)
    let glare_gain = if group_events.sequence.active {
        group_events.sequence.glare_gain
    } else if group.shared_glare_enabled {
        group.shared_glare_strength
    } else {
        0.0
    };
    if group.shared_glare_enabled && glare_gain > 1e-4 {
        let combined = work.to_combined_f32_linear();
        let min_thresh = (group.shared_glare_threshold - group.shared_glare_knee).max(0.0);
        let any_bright = combined
            .par_iter()
            .any(|p| p[0].max(p[1]).max(p[2]) > min_thresh);
        if any_bright {
            let flat: &[f32] = bytemuck::cast_slice(&combined);
            let mut gnums = HashMap::new();
            gnums.insert("intensity".into(), glare_gain);
            gnums.insert("threshold".into(), group.shared_glare_threshold);
            gnums.insert("knee".into(), group.shared_glare_knee);
            gnums.insert("radius".into(), group.shared_glare_med_px);
            gnums.insert("wide_weight".into(), 0.25);
            let mut gstrs = HashMap::new();
            gstrs.insert("glare_mode".into(), "multiscale".into());
            gstrs.insert("threshold_mode".into(), "max_channel".into());
            gstrs.insert("preview_view".into(), "glare_only".into());
            let glared = fx_glare_v3_f32(flat, w, h, &gnums, &gstrs);
            work.emission
                .par_iter_mut()
                .zip(glared.par_chunks_exact(4))
                .for_each(|(em, gpx)| {
                    em[0] += gpx[0].max(0.0);
                    em[1] += gpx[1].max(0.0);
                    em[2] += gpx[2].max(0.0);
                });
        }
    }

    // Group-level master_mix and optional group_mask (single wet/dry blend, never double-applied! §2.3)
    if let Some(ref orig_rgba) = saved_orig_rgba {
        let wu = w as usize;
        let gm_ref = group_mask_field.as_ref();
        work.rgba
            .par_chunks_exact_mut(wu)
            .zip(work.emission.par_chunks_exact_mut(wu))
            .zip(work.signal.par_chunks_exact_mut(wu))
            .zip(work.damage_mask.par_chunks_exact_mut(wu))
            .zip(orig_rgba.par_chunks_exact(wu))
            .enumerate()
            .for_each(|(y_u, ((((rgba_row, em_row), sig_row), dmg_row), orig_row))| {
                let y = y_u as u32;
                for x in 0..w {
                    let xi = x as usize;
                    let gm = gm_ref
                        .map(|f| f.sample_aligned(x, y, w, h, FieldAddress::Clamp).clamp(0.0, 1.0))
                        .unwrap_or(1.0);
                    let w_eff = (mix * gm).clamp(0.0, 1.0);
                    let a = orig_row[xi];
                    let b = rgba_row[xi];
                    rgba_row[xi] = [
                        a[0] + (b[0] - a[0]) * w_eff,
                        a[1] + (b[1] - a[1]) * w_eff,
                        a[2] + (b[2] - a[2]) * w_eff,
                        a[3] + (b[3] - a[3]) * w_eff,
                    ];
                    em_row[xi] = [
                        em_row[xi][0] * w_eff,
                        em_row[xi][1] * w_eff,
                        em_row[xi][2] * w_eff,
                    ];
                    sig_row[xi] = [
                        sig_row[xi][0] * w_eff,
                        sig_row[xi][1] * w_eff,
                        sig_row[xi][2] * w_eff,
                    ];
                    dmg_row[xi] *= w_eff;
                }
            });
    }

    let dmg_sum: f32 = work.damage_mask.par_iter().map(|&v| v.clamp(0.0, 1.0)).sum();
    diag.measured_coverage = dmg_sum / (work.damage_mask.len().max(1) as f32);

    (work, diag)
}

/// Standard `u8` RGBA entry point used by `nle.rs` (`apply_single_effect_layer_cpu`).
/// Preserves exact bit-for-bit input bytes when bypassed (`GLT-001`, `GLT-002`, `GLT-003`).
pub fn execute_glitch_group_u8(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    group: &GlitchGroup,
    ctx: &mut GlitchExecContext<'_>,
) -> (Vec<u8>, GlitchRenderDiagnostics) {
    if w == 0 || h == 0 || group.master_mix <= 0.0 || group.modules.is_empty() {
        let mut d = GlitchRenderDiagnostics::default();
        d.bypassed = true;
        return (src_rgba.to_vec(), d);
    }
    // Zero-allocation pre-flight bypass check: skip building a multi-hundred-MB `GlitchFrame`
    // on clean frames where no events or standalone modules are active (`GLT-003`)!
    let val_rep = validate_glitch_group(group);
    if !val_rep.ok {
        let mut d = GlitchRenderDiagnostics::default();
        d.warnings.extend(val_rep.warnings);
        d.warnings.extend(val_rep.errors);
        d.bypassed = true;
        return (src_rgba.to_vec(), d);
    }
    let clock_f = ctx.clock_frame(group.clock, group.preview_ref_frame);
    let evt_ctx = EventEvalContext {
        frame: clock_f,
        fps: ctx.fps.max(1.0),
        loop_period: group.loop_period_frames,
        marker_frames: ctx.marker_frames,
        audio_timeline: ctx.audio_timeline,
        motion_energy: None,
        transition_progress: ctx.transition_progress,
        recorded_triggers: ctx.recorded_triggers,
    };
    let pre_events = evaluate_group_events(group, &evt_ctx);
    let any_solo = group.modules.iter().any(|m| m.solo && m.enabled);
    let any_will_run = group.modules.iter().any(|raw_mod| {
        if !raw_mod.enabled || (any_solo && !raw_mod.solo) || raw_mod.kind == GlitchModuleKind::Unknown {
            return false;
        }
        let (_, active, _) = resolve_effective_module(group, raw_mod, &pre_events);
        active
    });
    if !any_will_run {
        let mut d = GlitchRenderDiagnostics::default();
        d.bypassed = true;
        return (src_rgba.to_vec(), d);
    }

    let work = GlitchFrame::from_u8_srgb(src_rgba, w, h);
    let (out_frame, diag) = execute_glitch_group_f32_owned(
        work,
        Some(src_rgba),
        group,
        ctx,
        Some((val_rep.warnings, pre_events)),
    );
    if diag.bypassed {
        return (src_rgba.to_vec(), diag);
    }
    // Preview-only flash attenuation NEVER modifies exports! (§0, §18.2)
    let cap = if !ctx.is_export && group.preview_flash_attenuate {
        Some(group.preview_flash_cap.max(0.25))
    } else {
        None
    };
    (out_frame.render_view_to_u8(group.output_view, cap), diag)
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use crate::animation::{
        normalize_channel_path_for_layer, read_layer_param_path, validate_channel_path_for_layer,
        write_layer_param_path,
    };
    use crate::config::RenderConfig;
    use crate::nle::{apply_effect_layers_v2, EffectKind, EffectLayer};
    use crate::preset_store::builtin_preset_records;
    use crate::render_core::RenderContext;
    use crate::signal::{
        apply_effect_layer_f32, effect_layer_supports_f32, ImageSurface, SurfacePrecision,
    };
    use crate::signal_fx::effect_layer_is_temporal;
    use crate::transitions::{apply_transition, ClipTransition, TransitionKind};

    #[test]
    fn engine_wiring_animation_f32_temporal_presets_and_transitions() {
        // 1. EffectLayer::new initializes glitch_group + exact bypass when master_mix == 0
        let mut layer = EffectLayer::new(10, EffectKind::AdvancedGlitch);
        assert!(layer.glitch_group.is_some());
        let w = 24u32;
        let h = 16u32;
        let src: Vec<u8> = (0..(w * h * 4) as usize)
            .map(|i| ((i * 37 + 11) % 256) as u8)
            .collect();
        let ctx = RenderContext::for_frame(0, 30.0, w, h);
        layer.glitch_group.as_mut().unwrap().master_mix = 0.0;
        let out_bypass = apply_effect_layers_v2(
            &src,
            w,
            h,
            &ctx,
            false,
            &RenderConfig::default(),
            &[layer.clone()],
            None,
            None,
        );
        assert_eq!(out_bypass, src, "master_mix=0 must be bit-identical bypass");

        // 2. Animation addressing by stable module_id survives reordering (GLT-069, GLT-071, GLT-072)
        let pa = presets::find_glitch_preset("cybernetic_interference").unwrap();
        let mut anim_layer = make_glitch_effect_layer(11, "Cyber", pa.group.clone());
        assert_eq!(normalize_channel_path_for_layer(&anim_layer, "params.master_mix"), "master_mix");
        assert_eq!(normalize_channel_path_for_layer(&anim_layer, "macro_severity"), "macro.severity");
        assert!(validate_channel_path_for_layer(&anim_layer, "master_mix").is_ok());
        assert!(validate_channel_path_for_layer(&anim_layer, "macro.severity").is_ok());
        assert!(validate_channel_path_for_layer(&anim_layer, "mod.mod_inject_01.emission_gain").is_ok());
        assert!(validate_channel_path_for_layer(&anim_layer, "evt.evt_cyber_main.peak").is_ok());

        write_layer_param_path(&mut anim_layer, "master_mix", 0.42);
        assert!((anim_layer.glitch_group.as_ref().unwrap().master_mix - 0.42).abs() < 1e-5);
        assert!((read_layer_param_path(&anim_layer, "master_mix").unwrap() - 0.42).abs() < 1e-5);

        write_layer_param_path(&mut anim_layer, "macro.severity", 0.88);
        assert!((read_layer_param_path(&anim_layer, "macro.severity").unwrap() - 0.88).abs() < 1e-5);

        write_layer_param_path(&mut anim_layer, "evt.evt_cyber_main.peak", 1.75);
        assert!((read_layer_param_path(&anim_layer, "evt.evt_cyber_main.peak").unwrap() - 1.75).abs() < 1e-5);

        // Reorder modules in reverse: mod.mod_inject_01.emission_gain still addresses the exact same module!
        anim_layer.glitch_group.as_mut().unwrap().modules.reverse();
        write_layer_param_path(&mut anim_layer, "mod.mod_inject_01.emission_gain", 4.25);
        assert!((read_layer_param_path(&anim_layer, "mod.mod_inject_01.emission_gain").unwrap() - 4.25).abs() < 1e-5);

        // 3. Temporal detection accurately reflects stateful/history modules
        let base_cfg = RenderConfig::default();
        let mut stat_layer = make_glitch_effect_layer(12, "Stateless", GlitchGroup {
            modules: vec![GlitchModuleInstance::new("m1", GlitchModuleKind::Fragment)],
            ..GlitchGroup::default()
        });
        assert!(!effect_layer_is_temporal(&stat_layer, &base_cfg));
        stat_layer
            .glitch_group
            .as_mut()
            .unwrap()
            .modules
            .push(GlitchModuleInstance::new("m2", GlitchModuleKind::PacketLoss));
        assert!(effect_layer_is_temporal(&stat_layer, &base_cfg));

        // 4. Float-native HDR pipeline preserves > 1.0 values without 8-bit clamping (GLT-021, GLT-065)
        let mut hdr_group = GlitchGroup {
            timing_mode: TimingMode::Manual,
            modules: vec![GlitchModuleInstance::new("inj", GlitchModuleKind::SignalInject)],
            ..GlitchGroup::default()
        };
        hdr_group.modules[0].params.insert("emission_gain".into(), 3.5);
        let hdr_layer = make_glitch_effect_layer(13, "HDR Glitch", hdr_group);
        assert!(effect_layer_supports_f32(&hdr_layer));
        let mut flat_hdr = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            flat_hdr.extend_from_slice(&[2.2, 0.4, 0.2, 1.0]);
        }
        let surf = ImageSurface::from_f32_linear(flat_hdr, w, h, SurfacePrecision::F32Linear);
        let out_surf = apply_effect_layer_f32(&surf, &hdr_layer, None);
        let max_rgb = out_surf
            .rgba_f32
            .chunks_exact(4)
            .fold(0.0f32, |m, p| m.max(p[0]).max(p[1]).max(p[2]));
        assert!(max_rgb > 2.0, "HDR scene-linear > 1.0 must survive f32 pipeline, got {max_rgb}");
        assert!(out_surf.emission_f32.is_some());

        // 5. Builtin preset_store includes all 28 glitch presets and propagates macros into glitch_group
        let all_builtins = builtin_preset_records();
        let glitch_records: Vec<_> = all_builtins
            .iter()
            .filter(|r| r.preset_id.starts_with("builtin:glitch_"))
            .collect();
        assert_eq!(glitch_records.len(), 28);
        let mut rec = glitch_records[0].clone();
        rec.macros[0].value = 0.25; // master_mix
        let evaluated = rec.evaluate_stages_with_macros();
        assert!(
            (evaluated[0].glitch_group.as_ref().unwrap().master_mix - 0.25).abs() < 1e-5,
            "Macro evaluation must propagate into glitch_group.master_mix"
        );

        // 6. Legacy ClipTransition JSON deserializes cleanly & all 11 glitch transitions preserve endpoints
        let legacy_tr: ClipTransition =
            serde_json::from_str(r#"{"kind":"cross_dissolve","duration_frames":12}"#).unwrap();
        assert!((legacy_tr.severity - 0.65).abs() < 1e-5);
        assert_eq!(legacy_tr.handle_policy, "freeze");
        assert!(legacy_tr.glitch_group.is_none());

        let dst: Vec<u8> = (0..(w * h * 4) as usize)
            .map(|i| ((i * 53 + 29) % 256) as u8)
            .collect();
        for &kind in TransitionKind::ALL {
            if kind.glitch_transition_id().is_some() {
                let tr = ClipTransition { kind, ..ClipTransition::default() };
                assert_eq!(apply_transition(&src, &dst, w, h, 0.0, &tr), src);
                assert_eq!(apply_transition(&src, &dst, w, h, 1.0, &tr), dst);
            }
        }
    }

    #[test]
    fn ffi_glitch_commands_preset_draft_and_transitions_work() {
        use std::ffi::{CStr, CString};

        unsafe fn take_json(ptr: *mut std::os::raw::c_char) -> serde_json::Value {
            assert!(!ptr.is_null());
            let s = CStr::from_ptr(ptr).to_string_lossy().into_owned();
            crate::ffi::ds_free_string(ptr);
            serde_json::from_str(&s).expect("valid json from FFI")
        }

        let eng = crate::ffi::ds_engine_new();
        assert!(!eng.is_null());

        // 1. ds_get_catalog_json includes all 21 transitions (10 original + 11 glitch) & AdvancedGlitch schema
        let cat = unsafe { take_json(crate::ffi::ds_get_catalog_json()) };
        assert_eq!(cat["transitions"].as_array().unwrap().len(), 21);
        assert!(cat["effect_schemas"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["kind"] == "AdvancedGlitch"));

        // 2. ds_glitch_command_json("catalog")
        let c_cat = CString::new(r#"{"op":"catalog"}"#).unwrap();
        let gcat = unsafe { take_json(crate::ffi::ds_glitch_command_json(eng, c_cat.as_ptr())) };
        assert_eq!(gcat["ok"], true);
        assert_eq!(gcat["modules"].as_array().unwrap().len(), 27);
        assert_eq!(gcat["presets"].as_array().unwrap().len(), 28);
        assert_eq!(gcat["transitions"].as_array().unwrap().len(), 11);

        // 3. ds_glitch_command_json("upgrade_glitch_slice"), ("apply_preset"), ("bake_events"), ("validate_group")
        let fx_id = {
            let e = unsafe { &mut *eng };
            let id = e.nle.alloc_id();
            e.nle.effect_layers.push(EffectLayer::new(id, EffectKind::GlitchSlice));
            id
        };
        let c_up = CString::new(format!(
            r#"{{"op":"upgrade_glitch_slice","scope":"master","effect_id":{fx_id}}}"#
        ))
        .unwrap();
        let r_up = unsafe { take_json(crate::ffi::ds_glitch_command_json(eng, c_up.as_ptr())) };
        assert_eq!(r_up["ok"], true);

        let c_ap = CString::new(format!(
            r#"{{"op":"apply_preset","scope":"master","effect_id":{fx_id},"preset_id":"cybernetic_interference"}}"#
        ))
        .unwrap();
        let r_ap = unsafe { take_json(crate::ffi::ds_glitch_command_json(eng, c_ap.as_ptr())) };
        assert_eq!(r_ap["ok"], true);

        let c_val = CString::new(format!(
            r#"{{"op":"validate_group","scope":"master","effect_id":{fx_id}}}"#
        ))
        .unwrap();
        let r_val = unsafe { take_json(crate::ffi::ds_glitch_command_json(eng, c_val.as_ptr())) };
        assert_eq!(r_val["ok"], true);

        let c_bake = CString::new(format!(
            r#"{{"op":"bake_events","scope":"master","effect_id":{fx_id},"track_id":"evt_cyber_main","start_frame":0,"end_frame":12}}"#
        ))
        .unwrap();
        let r_bake = unsafe { take_json(crate::ffi::ds_glitch_command_json(eng, c_bake.as_ptr())) };
        assert_eq!(r_bake["ok"], true);
        assert!(r_bake["baked_count"].as_u64().unwrap() >= 7);

        // 4. ds_render_preset_draft_at_frame never mutates live engine temporal_history (GLT-053)
        let hist_len_before = unsafe { (&*eng).temporal_history.layers.len() };
        let glitch_rec = presets::build_glitch_preset_v2_records()
            .into_iter()
            .find(|r| r.preset_id == "builtin:glitch_packet_loss" || r.requires_temporal)
            .unwrap();
        let rec_json = CString::new(serde_json::to_string(&glitch_rec).unwrap()).unwrap();
        let mut out_rgba = vec![0u8; 64 * 64 * 4];
        let rc = crate::ffi::ds_render_preset_draft_at_frame(
            eng,
            rec_json.as_ptr(),
            0,
            2,
            64,
            64,
            out_rgba.as_mut_ptr(),
            out_rgba.len(),
        );
        assert_eq!(rc, 1);
        let hist_len_after = unsafe { (&*eng).temporal_history.layers.len() };
        assert_eq!(
            hist_len_before, hist_len_after,
            "GLT-053: ds_render_preset_draft_at_frame must never mutate live temporal_history"
        );

        // 5. ds_nle_command_json("set_transition") & ("remove_transition")
        let clip_id = {
            let e = unsafe { &mut *eng };
            if e.nle.tracks.is_empty() {
                e.nle.add_video_track();
            }
            let cid = e.nle.alloc_id();
            e.nle.tracks[0].clips.push(crate::nle::VideoClip {
                id: cid,
                ..crate::nle::VideoClip::default()
            });
            cid
        };
        let c_st = CString::new(format!(
            r#"{{"op":"set_transition","track_idx":0,"clip_id":{clip_id},"kind":"signal_reboot","duration_frames":18,"severity":0.8,"seed":77,"angle_deg":15.0,"handle_policy":"freeze","color":[36,221,235]}}"#
        ))
        .unwrap();
        let r_st = unsafe { take_json(crate::ffi::ds_nle_command_json(eng, c_st.as_ptr())) };
        assert_eq!(r_st["ok"], true);
        {
            let e = unsafe { &*eng };
            let tr = e.nle.tracks[0].clips[0].transition_in.as_ref().unwrap();
            assert_eq!(tr.kind, TransitionKind::SignalReboot);
            assert_eq!(tr.duration_frames, 18);
            assert!((tr.severity - 0.8).abs() < 1e-5);
        }

        let c_rt = CString::new(format!(
            r#"{{"op":"remove_transition","track_idx":0,"clip_id":{clip_id}}}"#
        ))
        .unwrap();
        let r_rt = unsafe { take_json(crate::ffi::ds_nle_command_json(eng, c_rt.as_ptr())) };
        assert_eq!(r_rt["ok"], true);
        {
            let e = unsafe { &*eng };
            assert!(e.nle.tracks[0].clips[0].transition_in.is_none());
        }

        crate::ffi::ds_engine_free(eng);
    }
}
