// SPDX-License-Identifier: GPL-3.0-or-later
//
// Ordered dithering color modes (`KritaColorMode::PerChannelOffset`, `NearestTwo`,
// `UnbiasedDepth`) derived from Krita (`plugins/filters/palettize/palettize.cpp`,
// `libs/pigment/KisDitherMaths.h`, `libs/ui/utils/KisDitherUtil.cpp`, GPL-2.0-or-later):
//   SPDX-FileCopyrightText: 2019 Carl Olsson <carl.olsson@gmail.com>
//   SPDX-FileCopyrightText: 2021 L. E. Segovia <amy@amyspark.me>

use crate::color::luma_rec709;
use crate::config::{
    Algorithm, AlphaMode, AsciiCharset, AsciiColorMode, CmykPlatePreview, DiffusionBorderPolicy,
    DitherSettings, HalftoneShape, KritaColorMode, ScanOrder, TemporalMode,
};
use crate::krita::{
    apply_dither, apply_krita_spread, dither_factor_bayer_16, dither_factor_bayer_2,
    dither_factor_bayer_4, dither_factor_bayer_8, dither_factor_blue_noise_64,
    dither_factor_blue_noise_temporal, krita_noise_2d, CustomThresholdPattern,
};
use crate::modulation::render_spectral;
use crate::palette::CompiledPalette;
use crate::render_core::{linear_to_srgb, smoothstep, srgb_to_linear, RenderContext};
use crate::signal_fx::LayerTemporalState;
use rayon::prelude::*;
use std::collections::HashMap;

/// Legacy wrapper preserving exact call signature for callers without explicit RenderContext.
pub fn apply_dithering(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    cfg: &DitherSettings,
    palette: &CompiledPalette,
    frame_idx: u32,
    custom_pattern: Option<&CustomThresholdPattern>,
) -> Vec<u8> {
    let ctx = RenderContext::for_frame(frame_idx, 30.0, w, h);
    apply_dithering_with_ctx(src_rgba, w, h, cfg, palette, &ctx, custom_pattern, Option::None)
}

/// Context-aware dithering dispatcher shared by Image, Video, NLE layers, and CLI (Modulation Spec §7.1).
pub fn apply_dithering_with_ctx(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    cfg: &DitherSettings,
    palette: &CompiledPalette,
    ctx: &RenderContext,
    custom_pattern: Option<&CustomThresholdPattern>,
    temporal_state: Option<&mut LayerTemporalState>,
) -> Vec<u8> {
    use Algorithm::*;
    let frame_idx = ctx.frame_idx;
    let explicit_phase = if cfg.phase_override || cfg.phase_turns.abs() > 1e-7 {
        Some(cfg.phase_turns)
    } else {
        Option::None
    };
    let out = match cfg.algorithm {
        Bypass => src_rgba.to_vec(),

        SpectralPhosphor => {
            let spec = cfg.spectral.clone().unwrap_or_default();
            render_spectral(src_rgba, w, h, &spec, ctx)
        }

        None
        | KritaBlueNoise64
        | BlueNoiseTemporal
        | Bayer2
        | Bayer4
        | Bayer8
        | Bayer16
        | ClusteredDot4
        | ClusteredDot8
        | DiagonalOrdered4
        | HorizontalLines4
        | VerticalLines4
        | Crosshatch8
        | InterleavedGradientNoise
        | CustomPattern
        | WhiteNoise
        | HalftoneDot => dither_ordered_parallel(src_rgba, w, h, cfg, palette, frame_idx, custom_pattern),

        FloydSteinberg
        | FalseFloydSteinberg
        | JarvisJudiceNinke
        | Stucki
        | Atkinson
        | Burkes
        | Sierra
        | SierraTwoRow
        | SierraLite
        | StevensonArce
        | Fan
        | ShiauFan4
        | ShiauFan5
        | Ostromoukhov
        | ZhouFang
        | StochasticErrorDiffusion => dither_error_diffusion(src_rgba, w, h, cfg, palette, frame_idx),

        RiemersmaHilbert => dither_riemersma(src_rgba, w, h, cfg, palette, frame_idx),
        CmykHalftone => dither_cmyk_halftone(src_rgba, w, h, cfg, frame_idx),
        KnuthDotDiffusion => dither_knuth_dot(src_rgba, w, h, cfg, palette),
        Patterning2x2 => dither_patterning(src_rgba, w, h, cfg, palette, 2),
        Patterning3x3 => dither_patterning(src_rgba, w, h, cfg, palette, 3),
        AsciiMosaic => dither_ascii_mosaic(src_rgba, w, h, cfg, palette),

        ModulationWave => crate::signal_fx::fx_modulation_wave_ex(
            src_rgba,
            w,
            h,
            (cfg.halftone_cell * 0.08).clamp(0.05, 2.0),
            (4.0 + cfg.spread * 14.0).clamp(1.0, 26.0),
            (0.5 + cfg.threshold_bias).clamp(0.1, 0.9),
            if cfg.halftone_angle >= 120.0 { 1.25 } else if cfg.halftone_angle >= 60.0 { 0.85 } else { 0.0 },
            frame_idx,
            explicit_phase,
            Some(palette),
        ),
        RuttEtraScanline => crate::signal_fx::fx_rutt_etra_ex(
            src_rgba,
            w,
            h,
            cfg.halftone_cell.clamp(3.0, 16.0),
            (0.65 + cfg.spread * 1.1).clamp(0.1, 2.0),
            (1.4 + cfg.threshold_bias * 2.5).clamp(0.6, 3.5),
            0.55,
            explicit_phase,
            Some(palette),
        ),
        ChromaLumaDelay => crate::signal_fx::fx_chroma_delay(
            src_rgba,
            w,
            h,
            cfg.halftone_cell.clamp(2.0, 28.0),
            (cfg.halftone_cell * 0.9).clamp(2.0, 20.0),
            (1.0 + cfg.spread).clamp(0.4, 2.4),
        ),
        FmAmWaveform => crate::signal_fx::fx_fm_am_wave_ex(
            src_rgba,
            w,
            h,
            (cfg.halftone_cell * 0.06).clamp(0.05, 1.8),
            (1.8 + cfg.spread * 3.5).clamp(0.2, 8.0),
            (0.65 + cfg.threshold_bias).clamp(0.0, 1.0),
            cfg.halftone_angle >= 45.0,
            frame_idx,
            explicit_phase,
            Some(palette),
        ),
        LineEngraving => crate::signal_fx::fx_line_engraving_ex(
            src_rgba,
            w,
            h,
            (cfg.halftone_cell * 16.0).clamp(18.0, 260.0),
            cfg.halftone_angle,
            cfg.threshold_bias > 0.12,
            explicit_phase,
            Some(palette),
        ),
        VoronoiStipple => crate::signal_fx::fx_voronoi_stipple(
            src_rgba,
            w,
            h,
            cfg.halftone_cell.clamp(4.0, 32.0),
            cfg.threshold_bias <= 0.05,
            Some(palette),
        ),
        PixelSort => crate::signal_fx::fx_pixel_sort(
            src_rgba,
            w,
            h,
            (0.14 + cfg.threshold_bias * 0.5).clamp(0.02, 0.85),
            (0.90 + cfg.threshold_bias * 0.2).clamp(0.18, 0.98),
            cfg.halftone_angle >= 45.0,
            cfg.spread > 0.85,
        ),
        JpegDctBlocks => crate::signal_fx::fx_jpeg_dct(
            src_rgba,
            w,
            h,
            (cfg.halftone_cell * 0.95).clamp(0.8, 12.0),
            (1.6 + cfg.spread * 3.0).clamp(0.5, 6.0),
        ),
        BitPlaneXor => crate::signal_fx::fx_bitplane_xor(
            src_rgba,
            w,
            h,
            ((cfg.halftone_cell as u8).saturating_sub(2)) % 8,
            (1.0 + cfg.spread * 2.0).clamp(0.25, 6.0),
            if cfg.halftone_angle < 60.0 { 0 } else if cfg.halftone_angle < 120.0 { 1 } else { 2 },
            frame_idx,
        ),
        ReactionDiffusion => crate::signal_fx::fx_reaction_diffusion(
            src_rgba,
            w,
            h,
            (14.0 + cfg.halftone_cell * 1.5).round().clamp(10.0, 34.0) as u32,
            0.039,
            0.061,
            (0.8 + cfg.spread).clamp(0.1, 2.0),
            Some(palette),
        ),
        DatamoshSmear => {
            if let Some(st) = temporal_state {
                let mut nums = HashMap::new();
                nums.insert("smear".into(), (0.78 + cfg.spread * 0.18).clamp(0.2, 0.96));
                nums.insert("flow_scale".into(), (cfg.halftone_cell * 2.8).clamp(4.0, 46.0));
                nums.insert("decay".into(), 0.22);
                nums.insert("motion_only".into(), 1.0);
                crate::signal_fx_v2::fx_datamosh_v2(src_rgba, w, h, &nums, &HashMap::new(), ctx, Some(st))
            } else {
                crate::signal_fx::fx_datamosh(
                    src_rgba,
                    w,
                    h,
                    (0.78 + cfg.spread * 0.25).clamp(0.2, 0.96),
                    (cfg.halftone_cell * 3.2).clamp(6.0, 46.0),
                    0.22,
                    Option::None,
                )
            }
        }
        SlitScanTime => {
            if let Some(st) = temporal_state {
                let mut nums = HashMap::new();
                nums.insert("depth".into(), (cfg.halftone_cell * 4.0).clamp(6.0, 48.0));
                nums.insert("map_mode".into(), if cfg.halftone_angle < 40.0 { 0.0 } else if cfg.halftone_angle < 110.0 { 1.0 } else { 2.0 });
                nums.insert("freq".into(), (1.8 + cfg.spread * 3.0).clamp(0.5, 8.0));
                crate::signal_fx_v2::fx_slit_scan_v2(src_rgba, w, h, &nums, &HashMap::new(), ctx, Some(st))
            } else {
                crate::signal_fx::fx_slit_scan(
                    src_rgba,
                    w,
                    h,
                    (cfg.halftone_cell * 4.5).clamp(10.0, 48.0),
                    if cfg.halftone_angle < 40.0 { 0 } else if cfg.halftone_angle < 110.0 { 1 } else { 2 },
                    (1.8 + cfg.spread * 3.0).clamp(0.5, 8.0),
                    Option::None,
                )
            }
        }
    };
    if matches!(
        cfg.algorithm,
        ModulationWave
            | RuttEtraScanline
            | ChromaLumaDelay
            | FmAmWaveform
            | LineEngraving
            | VoronoiStipple
            | PixelSort
            | JpegDctBlocks
            | BitPlaneXor
            | ReactionDiffusion
            | DatamoshSmear
            | SlitScanTime
    ) {
        apply_alpha_policy_if_needed(out, src_rgba, w, cfg)
    } else {
        out
    }
}

/// Apply `cfg.alpha_mode` post-pass when a signal algorithm was dispatched with non-Preserve alpha mode.
#[inline]
fn apply_alpha_policy_if_needed(mut out: Vec<u8>, src_rgba: &[u8], w: u32, cfg: &DitherSettings) -> Vec<u8> {
    if cfg.alpha_mode == AlphaMode::Preserve || out.len() != src_rgba.len() {
        return out;
    }
    let wi = w.max(1) as usize;
    for (idx, px) in out.chunks_exact_mut(4).enumerate() {
        let x = (idx % wi) as i32;
        let y = (idx / wi) as i32;
        let t = dither_factor_blue_noise_64(x, y);
        px[3] = resolve_alpha(px[3], t, cfg);
    }
    out
}

// ---------------------------------------------------------------------------
// Ordered / Matrix / Halftone / Krita Palettize (Rayon Parallel)
// ---------------------------------------------------------------------------

const CLUSTERED_DOT_4: [u8; 16] = [
    12, 5, 6, 13,
    4, 0, 1, 7,
    11, 3, 2, 8,
    15, 10, 9, 14,
];

const CLUSTERED_DOT_8: [u8; 64] = [
    24, 10, 12, 26, 35, 47, 49, 37,
    8,  0,  2,  14, 45, 59, 61, 51,
    22, 6,  4,  16, 43, 57, 63, 53,
    30, 20, 18, 28, 33, 41, 55, 39,
    34, 46, 48, 36, 25, 11, 13, 27,
    44, 58, 60, 50, 9,  1,  3,  15,
    42, 56, 62, 52, 23, 7,  5,  17,
    32, 40, 54, 38, 31, 21, 19, 29,
];

const DIAGONAL_4: [u8; 16] = [
    0,  4,  8,  12,
    13, 1,  5,  9,
    10, 14, 2,  6,
    7,  11, 15, 3,
];

const HORIZ_4: [u8; 16] = [
    0,  1,  2,  3,
    8,  9,  10, 11,
    4,  5,  6,  7,
    12, 13, 14, 15,
];

const VERT_4: [u8; 16] = [
    0, 8, 4, 12,
    1, 9, 5, 13,
    2, 10, 6, 14,
    3, 11, 7, 15,
];

const CROSSHATCH_8: [u8; 64] = [
    0,  16, 32, 48, 4,  20, 36, 52,
    56, 8,  24, 40, 60, 12, 28, 44,
    40, 56, 1,  17, 44, 60, 5,  21,
    24, 48, 57, 9,  28, 52, 61, 13,
    18, 34, 50, 2,  22, 38, 54, 6,
    10, 26, 42, 58, 14, 30, 46, 62,
    3,  19, 35, 51, 7,  23, 39, 55,
    59, 11, 27, 43, 63, 15, 31, 47,
];

#[inline]
fn interleaved_gradient_noise(x: i32, y: i32, frame: u32) -> f32 {
    let fx = x as f32 + (frame % 64) as f32 * 5.588_238;
    let fy = y as f32 + (frame % 64) as f32 * 5.588_238;
    let v = (0.067_110_56 * fx + 0.005_837_15 * fy).rem_euclid(1.0);
    (52.982_918 * v).rem_euclid(1.0)
}

#[inline]
fn halftone_spot_ex(
    x: f32,
    y: f32,
    cell: f32,
    angle_deg: f32,
    shape: HalftoneShape,
    aspect: f32,
    dot_gain: f32,
) -> f32 {
    let rad = angle_deg.to_radians();
    let (s, c) = rad.sin_cos();
    let inv_cell = 1.0 / cell.max(2.0);
    let asp = aspect.clamp(0.2, 5.0);
    let rx = (x * c - y * s) * inv_cell;
    let ry = (x * s + y * c) * inv_cell / asp;
    // Cell local coords in [-1, 1]
    let u = rx.rem_euclid(1.0) * 2.0 - 1.0;
    let v = ry.rem_euclid(1.0) * 2.0 - 1.0;
    // Calibrated Euclidean area-monotonic spot functions (Audit §6.3: avoids area plateau)
    let spot = match shape {
        HalftoneShape::Circle => {
            // Exact cosine dual-spot (PostScript Euclidean dot: round dot <50%, round hole >50%)
            0.5 * (1.0 - (u * std::f32::consts::PI).cos() * (v * std::f32::consts::PI).cos())
        }
        HalftoneShape::Diamond => (u.abs() + v.abs()) * 0.5,
        HalftoneShape::Line => v.abs(),
        HalftoneShape::Cross => u.abs().min(v.abs()),
        HalftoneShape::Ellipse => ((u * u + v * v) * 0.5).clamp(0.0, 1.0),
    };
    (spot - dot_gain.clamp(-0.5, 0.5)).clamp(0.0, 1.0)
}

#[inline]
fn sample_threshold(
    x: i32,
    y: i32,
    cfg: &DitherSettings,
    frame_idx: u32,
    custom_pattern: Option<&CustomThresholdPattern>,
) -> f32 {
    let scale = cfg.pattern_scale.max(1) as i32;
    let mut sx = (x + cfg.pattern_offset_x).div_euclid(scale);
    let mut sy = (y + cfg.pattern_offset_y).div_euclid(scale);

    let frame_seed = match cfg.temporal_mode {
        TemporalMode::Locked => cfg.seed,
        TemporalMode::GoldenRatio => {
            sx = sx.wrapping_add(((frame_idx as f64 * 0.7548776662466927).fract() * 64.0) as i32);
            sy = sy.wrapping_add(((frame_idx as f64 * 0.5698402909980532).fract() * 64.0) as i32);
            cfg.seed
        }
        TemporalMode::AnimatedNoise => cfg.seed.wrapping_add((frame_idx as u64).wrapping_mul(0x9E37_79B9)),
    };

    let mut raw = match cfg.algorithm {
        Algorithm::None | Algorithm::Bypass => 0.5,
        Algorithm::KritaBlueNoise64 => dither_factor_blue_noise_64(sx.rem_euclid(64), sy.rem_euclid(64)),
        Algorithm::BlueNoiseTemporal => {
            // Audit §4: genuinely honor TemporalMode::Locked so locked mode stays stable across frames!
            if cfg.temporal_mode == TemporalMode::Locked {
                dither_factor_blue_noise_64(sx.rem_euclid(64), sy.rem_euclid(64))
            } else {
                dither_factor_blue_noise_temporal(sx.rem_euclid(64), sy.rem_euclid(64), frame_idx)
            }
        }
        Algorithm::Bayer2 => dither_factor_bayer_2(sx.rem_euclid(2), sy.rem_euclid(2)),
        Algorithm::Bayer4 => dither_factor_bayer_4(sx.rem_euclid(4), sy.rem_euclid(4)),
        Algorithm::Bayer8 => dither_factor_bayer_8(sx.rem_euclid(8), sy.rem_euclid(8)),
        Algorithm::Bayer16 => dither_factor_bayer_16(sx.rem_euclid(16), sy.rem_euclid(16)),
        Algorithm::ClusteredDot4 => {
            let v = CLUSTERED_DOT_4[((sy.rem_euclid(4)) * 4 + (sx.rem_euclid(4))) as usize] as f32;
            (v + 0.5) / 16.0
        }
        Algorithm::ClusteredDot8 => {
            let v = CLUSTERED_DOT_8[((sy.rem_euclid(8)) * 8 + (sx.rem_euclid(8))) as usize] as f32;
            (v + 0.5) / 64.0
        }
        Algorithm::DiagonalOrdered4 => {
            let v = DIAGONAL_4[((sy.rem_euclid(4)) * 4 + (sx.rem_euclid(4))) as usize] as f32;
            (v + 0.5) / 16.0
        }
        Algorithm::HorizontalLines4 => {
            let v = HORIZ_4[((sy.rem_euclid(4)) * 4 + (sx.rem_euclid(4))) as usize] as f32;
            (v + 0.5) / 16.0
        }
        Algorithm::VerticalLines4 => {
            let v = VERT_4[((sy.rem_euclid(4)) * 4 + (sx.rem_euclid(4))) as usize] as f32;
            (v + 0.5) / 16.0
        }
        Algorithm::Crosshatch8 => {
            let v = CROSSHATCH_8[((sy.rem_euclid(8)) * 8 + (sx.rem_euclid(8))) as usize] as f32;
            (v + 0.5) / 64.0
        }
        Algorithm::InterleavedGradientNoise => {
            let f = if cfg.temporal_mode == TemporalMode::Locked { 0 } else { frame_idx };
            interleaved_gradient_noise(sx, sy, f)
        }
        Algorithm::CustomPattern => {
            if let Some(pat) = custom_pattern {
                pat.sample(sx, sy, cfg.pattern_value_mode)
            } else {
                dither_factor_blue_noise_64(sx, sy)
            }
        }
        Algorithm::WhiteNoise => krita_noise_2d(sx, sy, frame_seed),
        Algorithm::HalftoneDot => halftone_spot_ex(
            x as f32,
            y as f32,
            cfg.halftone_cell,
            cfg.halftone_angle,
            cfg.halftone_shape,
            cfg.halftone_aspect,
            cfg.halftone_dot_gain,
        ),
        _ => 0.5,
    };

    if cfg.pattern_invert {
        raw = 1.0 - raw;
    }

    if cfg.noise_jitter > 0.001 {
        let j = (krita_noise_2d(x, y, frame_seed ^ 0xA5A5_5A5A) - 0.5) * cfg.noise_jitter;
        (raw + j).clamp(0.0, 1.0)
    } else {
        raw
    }
}

#[inline]
fn resolve_alpha(old_a: u8, threshold: f32, cfg: &DitherSettings) -> u8 {
    let af = old_a as f32 / 255.0;
    match cfg.alpha_mode {
        AlphaMode::Preserve => old_a,
        AlphaMode::Clip => {
            if af < cfg.alpha_clip { 0 } else { 255 }
        }
        AlphaMode::Dither => {
            if af < threshold { 0 } else { 255 }
        }
        AlphaMode::OpaqueBg => 255,
    }
}

fn dither_ordered_parallel(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    cfg: &DitherSettings,
    palette: &CompiledPalette,
    frame_idx: u32,
    custom_pattern: Option<&CustomThresholdPattern>,
) -> Vec<u8> {
    let row_bytes = (w as usize) * 4;
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let is_none = cfg.algorithm == Algorithm::None;

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let src_row = &src_rgba[y * row_bytes..(y + 1) * row_bytes];
            for x in 0..w as usize {
                let o = x * 4;
                let rgb = [
                    (src_row[o] as f32 / 255.0 + cfg.threshold_bias).clamp(0.0, 1.0),
                    (src_row[o + 1] as f32 / 255.0 + cfg.threshold_bias).clamp(0.0, 1.0),
                    (src_row[o + 2] as f32 / 255.0 + cfg.threshold_bias).clamp(0.0, 1.0),
                ];

                let t_raw = sample_threshold(x as i32, y as i32, cfg, frame_idx, custom_pattern);
                let out_rgb: [u8; 3] = if is_none {
                    if cfg.exact_quant {
                        palette.nearest_color_exact(rgb).0
                    } else {
                        palette.nearest_color(rgb).0
                    }
                } else if cfg.algorithm == Algorithm::HalftoneDot && cfg.halftone_softness > 0.01 {
                    // Antialiased continuous print halftone ink coverage mode (Audit §6.3)
                    let l = luma_rec709(rgb[0], rgb[1], rgb[2]);
                    let soft = (cfg.halftone_softness / cfg.halftone_cell.max(2.0)).clamp(0.005, 0.45);
                    let cov = smoothstep((t_raw - soft).max(0.0), (t_raw + soft).min(1.0), l);
                    let (i0, _, i1, _) = palette.nearest_two_krita(rgb);
                    let ca = palette.srgb_u8[i0];
                    let cb = palette.srgb_u8[i1];
                    let la = luma_rec709(ca[0] as f32 / 255.0, ca[1] as f32 / 255.0, ca[2] as f32 / 255.0);
                    let lb = luma_rec709(cb[0] as f32 / 255.0, cb[1] as f32 / 255.0, cb[2] as f32 / 255.0);
                    let (dark_c, light_c) = if la <= lb { (ca, cb) } else { (cb, ca) };
                    [
                        (dark_c[0] as f32 * (1.0 - cov) + light_c[0] as f32 * cov).round() as u8,
                        (dark_c[1] as f32 * (1.0 - cov) + light_c[1] as f32 * cov).round() as u8,
                        (dark_c[2] as f32 * (1.0 - cov) + light_c[2] as f32 * cov).round() as u8,
                    ]
                } else {
                    match cfg.krita_color_mode {
                        KritaColorMode::NearestTwo if !palette.work.is_empty() => {
                            let t = apply_krita_spread(t_raw, cfg.spread.clamp(0.0, 1.0));
                            let (i0, d0, i1, d1) = palette.nearest_two_krita(rgb);
                            let sum = d0 + d1;
                            let sel = if sum > 1e-6 && (d0 / sum) > t { i1 } else { i0 };
                            palette.srgb_u8[sel]
                        }
                        KritaColorMode::UnbiasedDepth => {
                            let [lr, lg, lb] = palette.uniform_levels.unwrap_or_else(|| {
                                let approx = (palette.srgb_u8.len() as f32).cbrt().round().clamp(2.0, 16.0) as u8;
                                [approx, approx, approx]
                            });
                            let sr = (1.0 / lr.max(2) as f32) * cfg.spread.max(0.05) * 2.0;
                            let sg = (1.0 / lg.max(2) as f32) * cfg.spread.max(0.05) * 2.0;
                            let sb = (1.0 / lb.max(2) as f32) * cfg.spread.max(0.05) * 2.0;
                            let dr = apply_dither(rgb[0], t_raw, sr.min(1.0)).clamp(0.0, 1.0);
                            let dg = apply_dither(rgb[1], t_raw, sg.min(1.0)).clamp(0.0, 1.0);
                            let db = apply_dither(rgb[2], t_raw, sb.min(1.0)).clamp(0.0, 1.0);
                            palette.nearest_color([dr, dg, db]).0
                        }
                        _ => {
                            if cfg.channel_decorrelate {
                                let tg = sample_threshold(x as i32 + 19, y as i32 + 7, cfg, frame_idx, custom_pattern);
                                let tb = sample_threshold(x as i32 + 41, y as i32 + 29, cfg, frame_idx, custom_pattern);
                                let dr = (rgb[0] + (t_raw - 0.5) * cfg.spread).clamp(0.0, 1.0);
                                let dg = (rgb[1] + (tg - 0.5) * cfg.spread).clamp(0.0, 1.0);
                                let db = (rgb[2] + (tb - 0.5) * cfg.spread).clamp(0.0, 1.0);
                                palette.nearest_color([dr, dg, db]).0
                            } else {
                                let offset = (t_raw - 0.5) * cfg.spread;
                                let dr = (rgb[0] + offset).clamp(0.0, 1.0);
                                let dg = (rgb[1] + offset).clamp(0.0, 1.0);
                                let db = (rgb[2] + offset).clamp(0.0, 1.0);
                                palette.nearest_color([dr, dg, db]).0
                            }
                        }
                    }
                };

                dst_row[o] = out_rgb[0];
                dst_row[o + 1] = out_rgb[1];
                dst_row[o + 2] = out_rgb[2];
                dst_row[o + 3] = resolve_alpha(src_row[o + 3], t_raw, cfg);
            }
        });

    out
}

/// Spatial field-modulated dithering (SYN-003 / R03 & R04).
/// - When no active `"spread"` / `"threshold_bias"` binding exists (or strength == 0), delegates
///   directly to `apply_dithering_with_ctx` for exact identity (`R03`) and zero overhead.
/// - For ordered / halftone / threshold algorithms, evaluates `spread` and `threshold_bias` per pixel
///   using the exact same kernel as `dither_ordered_parallel` so a constant field is bit-identical
///   to scalar uniform dithering (`R04`).
#[allow(clippy::too_many_arguments)]
pub fn apply_dithering_with_fields(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    cfg: &DitherSettings,
    palette: &CompiledPalette,
    ctx: &RenderContext,
    custom_pattern: Option<&CustomThresholdPattern>,
    temporal_state: Option<&mut LayerTemporalState>,
    bindings: &[crate::signal::FieldBinding],
    sources: Option<&crate::signal::FieldSourceMap<'_>>,
) -> Vec<u8> {
    let spread_map = crate::signal::resolve_param_field(bindings, "spread", src_rgba, w, h, sources)
        .or_else(|| crate::signal::resolve_param_field(bindings, "spread_mul", src_rgba, w, h, sources));
    let bias_map = crate::signal::resolve_param_field(bindings, "threshold_bias", src_rgba, w, h, sources)
        .or_else(|| crate::signal::resolve_param_field(bindings, "bias_add", src_rgba, w, h, sources));

    if spread_map.is_none() && bias_map.is_none() {
        return apply_dithering_with_ctx(src_rgba, w, h, cfg, palette, ctx, custom_pattern, temporal_state);
    }

    let is_ordered_path = matches!(
        cfg.algorithm,
        Algorithm::None
            | Algorithm::KritaBlueNoise64
            | Algorithm::BlueNoiseTemporal
            | Algorithm::Bayer2
            | Algorithm::Bayer4
            | Algorithm::Bayer8
            | Algorithm::Bayer16
            | Algorithm::ClusteredDot4
            | Algorithm::ClusteredDot8
            | Algorithm::DiagonalOrdered4
            | Algorithm::HorizontalLines4
            | Algorithm::VerticalLines4
            | Algorithm::Crosshatch8
            | Algorithm::InterleavedGradientNoise
            | Algorithm::CustomPattern
            | Algorithm::WhiteNoise
            | Algorithm::HalftoneDot
    );

    let frame_idx = ctx.frame_idx;
    if !is_ordered_path {
        // Modulate pre-dither luminance/threshold bias spatially before running diffusion/artistic kernel.
        let wi = w as usize;
        let row_bytes = wi * 4;
        let mut mod_buf = src_rgba.to_vec();
        mod_buf.par_chunks_exact_mut(row_bytes).enumerate().for_each(|(y, row)| {
            for x in 0..wi {
                let local_bias = if let Some((ref bf, bb)) = bias_map {
                    crate::signal::evaluate_field_binding(
                        0.0,
                        bf.sample_aligned(x as u32, y as u32, w, h, bb.address),
                        bb,
                    )
                } else {
                    0.0
                };
                let local_spread_delta = if let Some((ref sf, sb)) = spread_map {
                    let s_eff = crate::signal::evaluate_field_binding(
                        cfg.spread,
                        sf.sample_aligned(x as u32, y as u32, w, h, sb.address),
                        sb,
                    );
                    let t = sample_threshold(x as i32, y as i32, cfg, frame_idx, custom_pattern);
                    (t - 0.5) * (s_eff - cfg.spread)
                } else {
                    0.0
                };
                let delta = local_bias + local_spread_delta;
                if delta.abs() > 1e-6 {
                    let o = x * 4;
                    for c in 0..3 {
                        let v = (row[o + c] as f32 / 255.0 + delta).clamp(0.0, 1.0);
                        row[o + c] = (v * 255.0 + 0.5) as u8;
                    }
                }
            }
        });
        return apply_dithering_with_ctx(&mod_buf, w, h, cfg, palette, ctx, custom_pattern, temporal_state);
    }

    let row_bytes = (w as usize) * 4;
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let is_none = cfg.algorithm == Algorithm::None;

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let src_row = &src_rgba[y * row_bytes..(y + 1) * row_bytes];
            for x in 0..w as usize {
                let local_spread = if let Some((ref sf, sb)) = spread_map {
                    let raw = sf.sample_aligned(x as u32, y as u32, w, h, sb.address);
                    if sb.param_id == "spread_mul" {
                        (cfg.spread * crate::signal::evaluate_field_binding(1.0, raw, sb)).clamp(0.0, 2.5)
                    } else {
                        crate::signal::evaluate_field_binding(cfg.spread, raw, sb).clamp(0.0, 2.5)
                    }
                } else {
                    cfg.spread
                };
                let local_bias = if let Some((ref bf, bb)) = bias_map {
                    let raw = bf.sample_aligned(x as u32, y as u32, w, h, bb.address);
                    if bb.param_id == "bias_add" {
                        (cfg.threshold_bias + crate::signal::evaluate_field_binding(0.0, raw, bb)).clamp(-1.0, 1.0)
                    } else {
                        crate::signal::evaluate_field_binding(cfg.threshold_bias, raw, bb).clamp(-1.0, 1.0)
                    }
                } else {
                    cfg.threshold_bias
                };

                let o = x * 4;
                let rgb = [
                    (src_row[o] as f32 / 255.0 + local_bias).clamp(0.0, 1.0),
                    (src_row[o + 1] as f32 / 255.0 + local_bias).clamp(0.0, 1.0),
                    (src_row[o + 2] as f32 / 255.0 + local_bias).clamp(0.0, 1.0),
                ];

                let t_raw = sample_threshold(x as i32, y as i32, cfg, frame_idx, custom_pattern);
                let out_rgb: [u8; 3] = if is_none {
                    if cfg.exact_quant {
                        palette.nearest_color_exact(rgb).0
                    } else {
                        palette.nearest_color(rgb).0
                    }
                } else if cfg.algorithm == Algorithm::HalftoneDot && cfg.halftone_softness > 0.01 {
                    let l = luma_rec709(rgb[0], rgb[1], rgb[2]);
                    let soft = (cfg.halftone_softness / cfg.halftone_cell.max(2.0)).clamp(0.005, 0.45);
                    let cov = smoothstep((t_raw - soft).max(0.0), (t_raw + soft).min(1.0), l);
                    let (i0, _, i1, _) = palette.nearest_two_krita(rgb);
                    let ca = palette.srgb_u8[i0];
                    let cb = palette.srgb_u8[i1];
                    let la = luma_rec709(ca[0] as f32 / 255.0, ca[1] as f32 / 255.0, ca[2] as f32 / 255.0);
                    let lb = luma_rec709(cb[0] as f32 / 255.0, cb[1] as f32 / 255.0, cb[2] as f32 / 255.0);
                    let (dark_c, light_c) = if la <= lb { (ca, cb) } else { (cb, ca) };
                    [
                        (dark_c[0] as f32 * (1.0 - cov) + light_c[0] as f32 * cov).round() as u8,
                        (dark_c[1] as f32 * (1.0 - cov) + light_c[1] as f32 * cov).round() as u8,
                        (dark_c[2] as f32 * (1.0 - cov) + light_c[2] as f32 * cov).round() as u8,
                    ]
                } else {
                    match cfg.krita_color_mode {
                        KritaColorMode::NearestTwo if !palette.work.is_empty() => {
                            let t = apply_krita_spread(t_raw, local_spread.clamp(0.0, 1.0));
                            let (i0, d0, i1, d1) = palette.nearest_two_krita(rgb);
                            let sum = d0 + d1;
                            let sel = if sum > 1e-6 && (d0 / sum) > t { i1 } else { i0 };
                            palette.srgb_u8[sel]
                        }
                        KritaColorMode::UnbiasedDepth => {
                            let [lr, lg, lb] = palette.uniform_levels.unwrap_or_else(|| {
                                let approx = (palette.srgb_u8.len() as f32).cbrt().round().clamp(2.0, 16.0) as u8;
                                [approx, approx, approx]
                            });
                            let sr = (1.0 / lr.max(2) as f32) * local_spread.max(0.05) * 2.0;
                            let sg = (1.0 / lg.max(2) as f32) * local_spread.max(0.05) * 2.0;
                            let sb = (1.0 / lb.max(2) as f32) * local_spread.max(0.05) * 2.0;
                            let dr = apply_dither(rgb[0], t_raw, sr.min(1.0)).clamp(0.0, 1.0);
                            let dg = apply_dither(rgb[1], t_raw, sg.min(1.0)).clamp(0.0, 1.0);
                            let db = apply_dither(rgb[2], t_raw, sb.min(1.0)).clamp(0.0, 1.0);
                            palette.nearest_color([dr, dg, db]).0
                        }
                        _ => {
                            if cfg.channel_decorrelate {
                                let tg = sample_threshold(x as i32 + 19, y as i32 + 7, cfg, frame_idx, custom_pattern);
                                let tb = sample_threshold(x as i32 + 41, y as i32 + 29, cfg, frame_idx, custom_pattern);
                                let dr = (rgb[0] + (t_raw - 0.5) * local_spread).clamp(0.0, 1.0);
                                let dg = (rgb[1] + (tg - 0.5) * local_spread).clamp(0.0, 1.0);
                                let db = (rgb[2] + (tb - 0.5) * local_spread).clamp(0.0, 1.0);
                                palette.nearest_color([dr, dg, db]).0
                            } else {
                                let offset = (t_raw - 0.5) * local_spread;
                                let dr = (rgb[0] + offset).clamp(0.0, 1.0);
                                let dg = (rgb[1] + offset).clamp(0.0, 1.0);
                                let db = (rgb[2] + offset).clamp(0.0, 1.0);
                                palette.nearest_color([dr, dg, db]).0
                            }
                        }
                    }
                };

                dst_row[o] = out_rgb[0];
                dst_row[o + 1] = out_rgb[1];
                dst_row[o + 2] = out_rgb[2];
                dst_row[o + 3] = resolve_alpha(src_row[o + 3], t_raw, cfg);
            }
        });

    out
}

// ---------------------------------------------------------------------------
// Error Diffusion (16 Algorithms, including Ostromoukhov & Zhou-Fang)
// ---------------------------------------------------------------------------

struct KernelTap {
    dx: i32,
    dy: i32,
    w: f32,
}

fn static_kernel(algo: Algorithm) -> &'static [KernelTap] {
    use Algorithm::*;
    match algo {
        FloydSteinberg => &[
            KernelTap { dx: 1, dy: 0, w: 7.0 / 16.0 },
            KernelTap { dx: -1, dy: 1, w: 3.0 / 16.0 },
            KernelTap { dx: 0, dy: 1, w: 5.0 / 16.0 },
            KernelTap { dx: 1, dy: 1, w: 1.0 / 16.0 },
        ],
        FalseFloydSteinberg => &[
            KernelTap { dx: 1, dy: 0, w: 3.0 / 8.0 },
            KernelTap { dx: 0, dy: 1, w: 3.0 / 8.0 },
            KernelTap { dx: 1, dy: 1, w: 2.0 / 8.0 },
        ],
        JarvisJudiceNinke => &[
            KernelTap { dx: 1, dy: 0, w: 7.0 / 48.0 },
            KernelTap { dx: 2, dy: 0, w: 5.0 / 48.0 },
            KernelTap { dx: -2, dy: 1, w: 3.0 / 48.0 },
            KernelTap { dx: -1, dy: 1, w: 5.0 / 48.0 },
            KernelTap { dx: 0, dy: 1, w: 7.0 / 48.0 },
            KernelTap { dx: 1, dy: 1, w: 5.0 / 48.0 },
            KernelTap { dx: 2, dy: 1, w: 3.0 / 48.0 },
            KernelTap { dx: -2, dy: 2, w: 1.0 / 48.0 },
            KernelTap { dx: -1, dy: 2, w: 3.0 / 48.0 },
            KernelTap { dx: 0, dy: 2, w: 5.0 / 48.0 },
            KernelTap { dx: 1, dy: 2, w: 3.0 / 48.0 },
            KernelTap { dx: 2, dy: 2, w: 1.0 / 48.0 },
        ],
        Stucki => &[
            KernelTap { dx: 1, dy: 0, w: 8.0 / 42.0 },
            KernelTap { dx: 2, dy: 0, w: 4.0 / 42.0 },
            KernelTap { dx: -2, dy: 1, w: 2.0 / 42.0 },
            KernelTap { dx: -1, dy: 1, w: 4.0 / 42.0 },
            KernelTap { dx: 0, dy: 1, w: 8.0 / 42.0 },
            KernelTap { dx: 1, dy: 1, w: 4.0 / 42.0 },
            KernelTap { dx: 2, dy: 1, w: 2.0 / 42.0 },
            KernelTap { dx: -2, dy: 2, w: 1.0 / 42.0 },
            KernelTap { dx: -1, dy: 2, w: 2.0 / 42.0 },
            KernelTap { dx: 0, dy: 2, w: 4.0 / 42.0 },
            KernelTap { dx: 1, dy: 2, w: 2.0 / 42.0 },
            KernelTap { dx: 2, dy: 2, w: 1.0 / 42.0 },
        ],
        Atkinson => &[
            KernelTap { dx: 1, dy: 0, w: 1.0 / 8.0 },
            KernelTap { dx: 2, dy: 0, w: 1.0 / 8.0 },
            KernelTap { dx: -1, dy: 1, w: 1.0 / 8.0 },
            KernelTap { dx: 0, dy: 1, w: 1.0 / 8.0 },
            KernelTap { dx: 1, dy: 1, w: 1.0 / 8.0 },
            KernelTap { dx: 0, dy: 2, w: 1.0 / 8.0 },
        ],
        Burkes => &[
            KernelTap { dx: 1, dy: 0, w: 8.0 / 32.0 },
            KernelTap { dx: 2, dy: 0, w: 4.0 / 32.0 },
            KernelTap { dx: -2, dy: 1, w: 2.0 / 32.0 },
            KernelTap { dx: -1, dy: 1, w: 4.0 / 32.0 },
            KernelTap { dx: 0, dy: 1, w: 8.0 / 32.0 },
            KernelTap { dx: 1, dy: 1, w: 4.0 / 32.0 },
            KernelTap { dx: 2, dy: 1, w: 2.0 / 32.0 },
        ],
        Sierra => &[
            KernelTap { dx: 1, dy: 0, w: 5.0 / 32.0 },
            KernelTap { dx: 2, dy: 0, w: 3.0 / 32.0 },
            KernelTap { dx: -2, dy: 1, w: 2.0 / 32.0 },
            KernelTap { dx: -1, dy: 1, w: 4.0 / 32.0 },
            KernelTap { dx: 0, dy: 1, w: 5.0 / 32.0 },
            KernelTap { dx: 1, dy: 1, w: 4.0 / 32.0 },
            KernelTap { dx: 2, dy: 1, w: 2.0 / 32.0 },
            KernelTap { dx: -1, dy: 2, w: 2.0 / 32.0 },
            KernelTap { dx: 0, dy: 2, w: 3.0 / 32.0 },
            KernelTap { dx: 1, dy: 2, w: 2.0 / 32.0 },
        ],
        SierraTwoRow => &[
            KernelTap { dx: 1, dy: 0, w: 4.0 / 16.0 },
            KernelTap { dx: 2, dy: 0, w: 3.0 / 16.0 },
            KernelTap { dx: -2, dy: 1, w: 1.0 / 16.0 },
            KernelTap { dx: -1, dy: 1, w: 2.0 / 16.0 },
            KernelTap { dx: 0, dy: 1, w: 3.0 / 16.0 },
            KernelTap { dx: 1, dy: 1, w: 2.0 / 16.0 },
            KernelTap { dx: 2, dy: 1, w: 1.0 / 16.0 },
        ],
        SierraLite => &[
            KernelTap { dx: 1, dy: 0, w: 2.0 / 4.0 },
            KernelTap { dx: -1, dy: 1, w: 1.0 / 4.0 },
            KernelTap { dx: 0, dy: 1, w: 1.0 / 4.0 },
        ],
        StevensonArce => &[
            KernelTap { dx: 2, dy: 0, w: 32.0 / 200.0 },
            KernelTap { dx: -3, dy: 1, w: 12.0 / 200.0 },
            KernelTap { dx: -1, dy: 1, w: 26.0 / 200.0 },
            KernelTap { dx: 1, dy: 1, w: 30.0 / 200.0 },
            KernelTap { dx: 3, dy: 1, w: 16.0 / 200.0 },
            KernelTap { dx: -2, dy: 2, w: 12.0 / 200.0 },
            KernelTap { dx: 0, dy: 2, w: 26.0 / 200.0 },
            KernelTap { dx: 2, dy: 2, w: 12.0 / 200.0 },
            KernelTap { dx: -3, dy: 3, w: 5.0 / 200.0 },
            KernelTap { dx: -1, dy: 3, w: 12.0 / 200.0 },
            KernelTap { dx: 1, dy: 3, w: 12.0 / 200.0 },
            KernelTap { dx: 3, dy: 3, w: 5.0 / 200.0 },
        ],
        Fan => &[
            KernelTap { dx: 1, dy: 0, w: 7.0 / 16.0 },
            KernelTap { dx: -2, dy: 1, w: 1.0 / 16.0 },
            KernelTap { dx: -1, dy: 1, w: 3.0 / 16.0 },
            KernelTap { dx: 0, dy: 1, w: 5.0 / 16.0 },
        ],
        ShiauFan4 => &[
            KernelTap { dx: 1, dy: 0, w: 4.0 / 8.0 },
            KernelTap { dx: -2, dy: 1, w: 1.0 / 8.0 },
            KernelTap { dx: -1, dy: 1, w: 1.0 / 8.0 },
            KernelTap { dx: 0, dy: 1, w: 2.0 / 8.0 },
        ],
        ShiauFan5 => &[
            KernelTap { dx: 1, dy: 0, w: 8.0 / 16.0 },
            KernelTap { dx: -3, dy: 1, w: 1.0 / 16.0 },
            KernelTap { dx: -2, dy: 1, w: 1.0 / 16.0 },
            KernelTap { dx: -1, dy: 1, w: 2.0 / 16.0 },
            KernelTap { dx: 0, dy: 1, w: 4.0 / 16.0 },
        ],
        _ => &[],
    }
}

/// Ostromoukhov (SIGGRAPH 2001) symmetric 128-entry coefficient table (mirrored for 128..255).
/// Each entry `(d1, d2, d3)` distributes error to `(x+dir, y)`, `(x-dir, y+1)`, `(x, y+1)`.
const OSTROMOUKHOV_HALF: [(u16, u16, u16); 128] = [
    (13, 0, 5), (13, 0, 5), (21, 0, 10), (7, 0, 4), (8, 0, 5), (47, 3, 28), (23, 3, 13), (15, 3, 8),
    (22, 6, 11), (43, 15, 20), (7, 3, 3), (501, 224, 211), (249, 116, 103), (165, 80, 67), (123, 62, 49), (489, 256, 191),
    (81, 44, 31), (483, 272, 181), (60, 35, 22), (53, 32, 19), (237, 148, 83), (471, 304, 161), (3, 2, 1), (481, 314, 185),
    (354, 226, 155), (1389, 866, 685), (227, 138, 125), (267, 158, 163), (327, 188, 220), (61, 34, 45), (627, 338, 505), (1227, 638, 1075),
    (20, 10, 19), (1937, 1000, 1767), (977, 520, 855), (657, 360, 551), (71, 40, 57), (2005, 1160, 1539), (337, 200, 247), (2039, 1240, 1425),
    (257, 160, 171), (691, 440, 437), (1045, 680, 627), (301, 200, 171), (177, 120, 95), (2141, 1480, 1083), (1079, 760, 513), (725, 520, 323),
    (137, 100, 57), (2209, 1640, 855), (53, 40, 19), (2243, 1720, 741), (565, 440, 171), (759, 600, 209), (1147, 920, 285), (2311, 1880, 513),
    (97, 80, 19), (335, 280, 57), (1181, 1000, 171), (793, 680, 95), (599, 520, 57), (2413, 2120, 171), (405, 360, 19), (2447, 2200, 0),
    (11, 10, 0), (158, 151, 3), (178, 179, 7), (1030, 1091, 63), (248, 277, 21), (318, 375, 35), (458, 571, 63), (878, 1159, 147),
    (5, 7, 1), (172, 181, 37), (97, 76, 22), (72, 41, 17), (119, 47, 29), (4, 1, 1), (4, 1, 1), (4, 1, 1),
    (4, 1, 1), (4, 1, 1), (4, 1, 1), (4, 1, 1), (4, 1, 1), (4, 1, 1), (65, 18, 17), (95, 29, 26),
    (185, 62, 53), (30, 11, 9), (35, 14, 11), (85, 37, 28), (55, 26, 19), (80, 41, 29), (15, 8, 6), (65, 37, 28),
    (60, 37, 28), (55, 37, 28), (50, 37, 28), (45, 37, 28), (40, 37, 28), (35, 37, 28), (30, 37, 28), (25, 37, 28),
    (20, 37, 28), (15, 37, 28), (10, 37, 28), (5, 37, 28), (703, 559, 540), (705, 573, 524), (707, 587, 508), (709, 601, 492),
    (711, 615, 476), (713, 629, 460), (715, 643, 444), (717, 657, 428), (719, 671, 412), (721, 685, 396), (723, 699, 380), (725, 713, 364),
    (727, 727, 348), (729, 741, 332), (731, 755, 316), (733, 769, 300), (735, 783, 284), (737, 797, 268), (739, 811, 252), (741, 825, 236),
];

#[inline]
fn ostromoukhov_weights(level_u8: u8) -> (f32, f32, f32) {
    let idx = if level_u8 < 128 {
        level_u8 as usize
    } else {
        (255 - level_u8) as usize
    };
    let (a, b, c) = OSTROMOUKHOV_HALF[idx];
    let sum = (a as f32 + b as f32 + c as f32).max(1.0);
    (a as f32 / sum, b as f32 / sum, c as f32 / sum)
}

fn dither_error_diffusion(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    cfg: &DitherSettings,
    palette: &CompiledPalette,
    frame_idx: u32,
) -> Vec<u8> {
    let wi = w as i32;
    let hi = h as i32;
    let n = (w as usize) * (h as usize);
    let mut buf: Vec<[f32; 3]> = Vec::with_capacity(n);
    for px in src_rgba.chunks_exact(4) {
        buf.push([
            px[0] as f32 / 255.0,
            px[1] as f32 / 255.0,
            px[2] as f32 / 255.0,
        ]);
    }
    let mut out = vec![0u8; n * 4];
    let strength = cfg.error_strength.clamp(0.0, 2.0);
    let err_lim = cfg.error_limit.clamp(0.25, 4.0);
    let taps = static_kernel(cfg.algorithm);
    let renorm_border = cfg.border_policy == DiffusionBorderPolicy::Renormalize;
    let frame_seed = match cfg.temporal_mode {
        TemporalMode::Locked => cfg.seed,
        _ => cfg.seed.wrapping_add((frame_idx as u64).wrapping_mul(0x9E37_79B9)),
    };
    let effective_order = if !cfg.serpentine && cfg.scan_order == ScanOrder::Serpentine {
        ScanOrder::LeftToRight
    } else {
        cfg.scan_order
    };

    let distribute = |buf: &mut [[f32; 3]], pts: &[(i32, i32, f32)], err: [f32; 3]| {
        if renorm_border {
            let mut total_w = 0.0f32;
            let mut valid_w = 0.0f32;
            for &(nx, ny, wt) in pts {
                total_w += wt;
                if nx >= 0 && nx < wi && ny >= 0 && ny < hi {
                    valid_w += wt;
                }
            }
            if valid_w > 1e-5 {
                let scale = total_w / valid_w;
                for &(nx, ny, wt) in pts {
                    if nx >= 0 && nx < wi && ny >= 0 && ny < hi {
                        let ni = (ny as usize) * (w as usize) + (nx as usize);
                        let f = wt * scale;
                        buf[ni][0] = (buf[ni][0] + err[0] * f).clamp(-err_lim, 1.0 + err_lim);
                        buf[ni][1] = (buf[ni][1] + err[1] * f).clamp(-err_lim, 1.0 + err_lim);
                        buf[ni][2] = (buf[ni][2] + err[2] * f).clamp(-err_lim, 1.0 + err_lim);
                    }
                }
            }
        } else {
            for &(nx, ny, wt) in pts {
                if nx >= 0 && nx < wi && ny >= 0 && ny < hi {
                    let ni = (ny as usize) * (w as usize) + (nx as usize);
                    buf[ni][0] = (buf[ni][0] + err[0] * wt).clamp(-err_lim, 1.0 + err_lim);
                    buf[ni][1] = (buf[ni][1] + err[1] * wt).clamp(-err_lim, 1.0 + err_lim);
                    buf[ni][2] = (buf[ni][2] + err[2] * wt).clamp(-err_lim, 1.0 + err_lim);
                }
            }
        }
    };

    let outer_len = if effective_order == ScanOrder::Column { wi } else { hi };
    let inner_len = if effective_order == ScanOrder::Column { hi } else { wi };

    for outer in 0..outer_len {
        let rev = match effective_order {
            ScanOrder::Serpentine => (outer & 1) == 1,
            ScanOrder::RightToLeft => true,
            ScanOrder::LeftToRight | ScanOrder::Column => false,
        };
        let dir: i32 = if rev { -1 } else { 1 };

        for step in 0..inner_len {
            let (x, y) = if effective_order == ScanOrder::Column {
                (outer, step)
            } else {
                (if rev { wi - 1 - step } else { step }, outer)
            };
            let idx = (y as usize) * (w as usize) + (x as usize);
            let old = buf[idx];

            let mut target = [
                old[0] + cfg.threshold_bias,
                old[1] + cfg.threshold_bias,
                old[2] + cfg.threshold_bias,
            ];

            if cfg.algorithm == Algorithm::ZhouFang {
                let luma = luma_rec709(old[0].clamp(0.0, 1.0), old[1].clamp(0.0, 1.0), old[2].clamp(0.0, 1.0));
                let mod_strength = (1.0 - (2.0 * luma - 1.0).abs()).powf(0.8) * 0.16;
                let rn = (krita_noise_2d(x, y, frame_seed) - 0.5) * 2.0 * mod_strength;
                target[0] += rn;
                target[1] += rn;
                target[2] += rn;
            }
            if cfg.noise_jitter > 0.001 {
                let j_seed = if cfg.algorithm == Algorithm::ZhouFang {
                    frame_seed ^ 0x5A5A_A5A5
                } else {
                    frame_seed
                };
                let rn = (krita_noise_2d(x, y, j_seed) - 0.5) * cfg.noise_jitter;
                target[0] += rn;
                target[1] += rn;
                target[2] += rn;
            }

            let clamped = [
                target[0].clamp(0.0, 1.0),
                target[1].clamp(0.0, 1.0),
                target[2].clamp(0.0, 1.0),
            ];
            let (q_u8, q_f32) = if cfg.exact_quant {
                palette.nearest_color_exact(clamped)
            } else {
                palette.nearest_color(clamped)
            };

            let o = idx * 4;
            out[o] = q_u8[0];
            out[o + 1] = q_u8[1];
            out[o + 2] = q_u8[2];
            let alpha_t = if cfg.alpha_mode == AlphaMode::Dither {
                dither_factor_blue_noise_64(x, y)
            } else {
                0.5
            };
            out[o + 3] = resolve_alpha(src_rgba[o + 3], alpha_t, cfg);

            let err = [
                (old[0] - q_f32[0]) * strength,
                (old[1] - q_f32[1]) * strength,
                (old[2] - q_f32[2]) * strength,
            ];

            let map_tap = |dx: i32, dy: i32| -> (i32, i32) {
                if effective_order == ScanOrder::Column {
                    (x + dy, y + dx)
                } else {
                    (x + dx * dir, y + dy)
                }
            };

            let lo_lim = -err_lim;
            let hi_lim = 1.0 + err_lim;
            let wu = w as usize;

            match cfg.algorithm {
                Algorithm::Ostromoukhov | Algorithm::ZhouFang => {
                    let luma = (luma_rec709(clamped[0], clamped[1], clamped[2]) * 255.0)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    let (w1, w2, w3) = ostromoukhov_weights(luma);
                    let p0 = map_tap(1, 0);
                    let p1 = map_tap(-1, 1);
                    let p2 = map_tap(0, 1);
                    distribute(&mut buf, &[(p0.0, p0.1, w1), (p1.0, p1.1, w2), (p2.0, p2.1, w3)], err);
                }
                Algorithm::StochasticErrorDiffusion => {
                    let r1 = 0.25 + krita_noise_2d(x, y, frame_seed) * 0.5;
                    let r2 = 0.15 + krita_noise_2d(x + 17, y + 31, frame_seed) * 0.5;
                    let r3 = 0.15 + krita_noise_2d(x + 53, y + 11, frame_seed) * 0.5;
                    let r4 = 0.05 + krita_noise_2d(x + 97, y + 73, frame_seed) * 0.35;
                    let inv = 1.0 / (r1 + r2 + r3 + r4);
                    let p0 = map_tap(1, 0);
                    let p1 = map_tap(-1, 1);
                    let p2 = map_tap(0, 1);
                    let p3 = map_tap(1, 1);
                    distribute(
                        &mut buf,
                        &[
                            (p0.0, p0.1, r1 * inv),
                            (p1.0, p1.1, r2 * inv),
                            (p2.0, p2.1, r3 * inv),
                            (p3.0, p3.1, r4 * inv),
                        ],
                        err,
                    );
                }
                _ => {
                    // Fast interior path: zero temporary array copy & zero per-tap bounds branches on 99% of pixels!
                    if !renorm_border
                        && effective_order != ScanOrder::Column
                        && x >= 3
                        && x < wi - 3
                        && y < hi - 3
                    {
                        for tap in taps {
                            let ni = ((y + tap.dy) as usize) * wu + ((x + tap.dx * dir) as usize);
                            let wt = tap.w;
                            let p = &mut buf[ni];
                            p[0] = (p[0] + err[0] * wt).clamp(lo_lim, hi_lim);
                            p[1] = (p[1] + err[1] * wt).clamp(lo_lim, hi_lim);
                            p[2] = (p[2] + err[2] * wt).clamp(lo_lim, hi_lim);
                        }
                    } else if !renorm_border {
                        for tap in taps {
                            let (nx, ny) = map_tap(tap.dx, tap.dy);
                            if nx >= 0 && nx < wi && ny >= 0 && ny < hi {
                                let ni = (ny as usize) * wu + (nx as usize);
                                let wt = tap.w;
                                let p = &mut buf[ni];
                                p[0] = (p[0] + err[0] * wt).clamp(lo_lim, hi_lim);
                                p[1] = (p[1] + err[1] * wt).clamp(lo_lim, hi_lim);
                                p[2] = (p[2] + err[2] * wt).clamp(lo_lim, hi_lim);
                            }
                        }
                    } else {
                        let mut pts = [(0i32, 0i32, 0.0f32); 16];
                        let cnt = taps.len().min(16);
                        for i in 0..cnt {
                            let p = map_tap(taps[i].dx, taps[i].dy);
                            pts[i] = (p.0, p.1, taps[i].w);
                        }
                        distribute(&mut buf, &pts[..cnt], err);
                    }
                }
            }
        }
    }

    out
}

// ---------------------------------------------------------------------------
// Riemersma (Hilbert Space-Filling Curve) Dithering
// ---------------------------------------------------------------------------

#[inline]
fn hilbert_d2xy(n: u32, mut d: u64) -> (u32, u32) {
    let mut x = 0u32;
    let mut y = 0u32;
    let mut s = 1u32;
    while s < n {
        let rx = (1 & (d >> 1)) as u32;
        let ry = (1 & (d ^ rx as u64)) as u32;
        if ry == 0 {
            if rx == 1 {
                x = s - 1 - x;
                y = s - 1 - y;
            }
            std::mem::swap(&mut x, &mut y);
        }
        x += s * rx;
        y += s * ry;
        d >>= 2;
        s <<= 1;
    }
    (x, y)
}

fn dither_riemersma(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    cfg: &DitherSettings,
    palette: &CompiledPalette,
    frame_idx: u32,
) -> Vec<u8> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let q_len = cfg.riemersma_queue.clamp(2, 128) as usize;
    let ratio = cfg.riemersma_ratio.clamp(0.01, 0.99);
    let strength = cfg.error_strength.clamp(0.0, 2.0);

    let m = (ratio.ln() / (q_len.saturating_sub(1).max(1) as f32)).exp();
    let mut weights = vec![0.0f32; q_len];
    let mut sum_w = 0.0f32;
    let mut cur_w = 1.0f32;
    for i in 0..q_len {
        weights[q_len - 1 - i] = cur_w;
        sum_w += cur_w;
        cur_w *= m;
    }
    for wt in &mut weights {
        *wt = (*wt / sum_w) * strength;
    }

    let mut err_q: Vec<[f32; 3]> = vec![[0.0; 3]; q_len];
    let mut q_head = 0usize;

    let dim = w.max(h).next_power_of_two().max(2);
    let total_steps = (dim as u64) * (dim as u64);
    // Audit §6.1 fix: genuinely honor TemporalMode::Locked instead of always adding frame_idx!
    let frame_seed = match cfg.temporal_mode {
        TemporalMode::Locked => cfg.seed,
        _ => cfg.seed.wrapping_add((frame_idx as u64).wrapping_mul(0x9E37_79B9)),
    };

    for d in 0..total_steps {
        let (x, y) = hilbert_d2xy(dim, d);
        if x >= w || y >= h {
            continue;
        }
        let idx = (y as usize) * (w as usize) + (x as usize);
        let o = idx * 4;

        let mut acc = [0.0f32; 3];
        for i in 0..q_len {
            let qi = (q_head + i) % q_len;
            let wt = weights[i];
            acc[0] += err_q[qi][0] * wt;
            acc[1] += err_q[qi][1] * wt;
            acc[2] += err_q[qi][2] * wt;
        }

        let j = if cfg.noise_jitter > 0.001 {
            (krita_noise_2d(x as i32, y as i32, frame_seed) - 0.5) * cfg.noise_jitter
        } else {
            0.0
        };

        let orig = [
            src_rgba[o] as f32 / 255.0,
            src_rgba[o + 1] as f32 / 255.0,
            src_rgba[o + 2] as f32 / 255.0,
        ];
        let target = [
            (orig[0] + acc[0] + cfg.threshold_bias + j).clamp(0.0, 1.0),
            (orig[1] + acc[1] + cfg.threshold_bias + j).clamp(0.0, 1.0),
            (orig[2] + acc[2] + cfg.threshold_bias + j).clamp(0.0, 1.0),
        ];
        let (q_u8, q_f32) = if cfg.exact_quant {
            palette.nearest_color_exact(target)
        } else {
            palette.nearest_color(target)
        };
        out[o] = q_u8[0];
        out[o + 1] = q_u8[1];
        out[o + 2] = q_u8[2];
        out[o + 3] = resolve_alpha(src_rgba[o + 3], dither_factor_blue_noise_64(x as i32, y as i32), cfg);

        err_q[q_head] = [orig[0] - q_f32[0], orig[1] - q_f32[1], orig[2] - q_f32[2]];
        q_head = (q_head + 1) % q_len;
    }

    out
}

// ---------------------------------------------------------------------------
// CMYK 4-Plate Rotated Halftone (Offset Newsprint)
// ---------------------------------------------------------------------------

fn dither_cmyk_halftone(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    cfg: &DitherSettings,
    _frame_idx: u32,
) -> Vec<u8> {
    let row_bytes = (w as usize) * 4;
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let cell = cfg.halftone_cell.max(2.0);
    let base_angle = cfg.halftone_angle - 45.0; // 45° default maps to classic C15/M75/Y0/K45
    let gcr = cfg.cmyk_gcr.clamp(0.0, 1.0);
    let ink_limit = cfg.cmyk_ink_limit.clamp(0.5, 4.0);
    let off_x = cfg.cmyk_offset_x.clamp(-32.0, 32.0);
    let off_y = cfg.cmyk_offset_y.clamp(-32.0, 32.0);
    let soft = (cfg.halftone_softness / cell).clamp(0.0, 0.35);
    let wi = w as i32;
    let hi = h as i32;

    let sample_rgb = |sx: f32, sy: f32| -> [f32; 3] {
        let cx = (sx.round() as i32).clamp(0, wi - 1) as usize;
        let cy = (sy.round() as i32).clamp(0, hi - 1) as usize;
        let o = (cy * w as usize + cx) * 4;
        [
            (src_rgba[o] as f32 / 255.0 + cfg.threshold_bias).clamp(0.0, 1.0),
            (src_rgba[o + 1] as f32 / 255.0 + cfg.threshold_bias).clamp(0.0, 1.0),
            (src_rgba[o + 2] as f32 / 255.0 + cfg.threshold_bias).clamp(0.0, 1.0),
        ]
    };

    let sep_cmyk = |rgb: [f32; 3]| -> (f32, f32, f32, f32) {
        let c0 = 1.0 - rgb[0];
        let m0 = 1.0 - rgb[1];
        let y0 = 1.0 - rgb[2];
        let k_raw = c0.min(m0).min(y0);
        let k = (k_raw * gcr).clamp(0.0, 1.0);
        let inv = (1.0 - k).max(1e-5);
        let mut c = ((c0 - k) / inv).clamp(0.0, 1.0);
        let mut m = ((m0 - k) / inv).clamp(0.0, 1.0);
        let mut yv = ((y0 - k) / inv).clamp(0.0, 1.0);
        let sum = c + m + yv + k;
        if sum > ink_limit && (c + m + yv) > 1e-5 {
            let scale = ((ink_limit - k).max(0.0) / (c + m + yv)).clamp(0.0, 1.0);
            c *= scale;
            m *= scale;
            yv *= scale;
        }
        (c, m, yv, k)
    };

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let yf = y as f32;
            for x in 0..w as usize {
                let xf = x as f32;
                let o = x * 4;

                // Spatial plate registration offsets per ink plate (Audit §6.4!)
                let (c, _, _, _) = sep_cmyk(sample_rgb(xf - off_x, yf - off_y * 0.5));
                let (_, m, _, _) = sep_cmyk(sample_rgb(xf + off_x * 0.7, yf + off_y));
                let (_, _, yv, _) = sep_cmyk(sample_rgb(xf - off_x * 0.4, yf + off_y * 0.7));
                let (_, _, _, k) = sep_cmyk(sample_rgb(xf, yf));

                let sc = halftone_spot_ex(xf - off_x, yf - off_y * 0.5, cell, 15.0 + base_angle, cfg.halftone_shape, cfg.halftone_aspect, cfg.halftone_dot_gain);
                let sm = halftone_spot_ex(xf + off_x * 0.7, yf + off_y, cell, 75.0 + base_angle, cfg.halftone_shape, cfg.halftone_aspect, cfg.halftone_dot_gain);
                let sy = halftone_spot_ex(xf - off_x * 0.4, yf + off_y * 0.7, cell, 0.0 + base_angle, cfg.halftone_shape, cfg.halftone_aspect, cfg.halftone_dot_gain);
                let sk = halftone_spot_ex(xf, yf, cell, 45.0 + base_angle, cfg.halftone_shape, cfg.halftone_aspect, cfg.halftone_dot_gain);

                let dot = |val: f32, spot: f32| -> f32 {
                    if soft <= 0.005 {
                        if val > spot { 1.0 } else { 0.0 }
                    } else {
                        smoothstep((spot - soft).max(0.0), (spot + soft).min(1.0), val)
                    }
                };
                let ink_c = dot(c, sc);
                let ink_m = dot(m, sm);
                let ink_y = dot(yv, sy);
                let ink_k = dot(k, sk);

                let (or, og, ob) = match cfg.cmyk_plate_preview {
                    CmykPlatePreview::Cyan => (1.0 - ink_c, 1.0, 1.0),
                    CmykPlatePreview::Magenta => (1.0, 1.0 - ink_m, 1.0),
                    CmykPlatePreview::Yellow => (1.0, 1.0, 1.0 - ink_y),
                    CmykPlatePreview::Black => {
                        let v = 1.0 - ink_k;
                        (v, v, v)
                    }
                    CmykPlatePreview::TotalInk => {
                        let t = ((c + m + yv + k) / 4.0).clamp(0.0, 1.0);
                        (t, (1.0 - (t - 0.5).abs() * 2.0).max(0.0), 1.0 - t)
                    }
                    CmykPlatePreview::Composite => {
                        // Linear optical-density subtractive model: paper * exp(-sum density * cov) (Audit §6.4!)
                        let paper = [srgb_to_linear(0.97), srgb_to_linear(0.96), srgb_to_linear(0.93)];
                        let dr = 2.15 * ink_c + 0.12 * ink_m + 0.04 * ink_y + 2.60 * ink_k;
                        let dg = 0.22 * ink_c + 2.15 * ink_m + 0.10 * ink_y + 2.60 * ink_k;
                        let db = 0.10 * ink_c + 0.25 * ink_m + 2.25 * ink_y + 2.60 * ink_k;
                        (
                            linear_to_srgb(paper[0] * (-dr).exp()),
                            linear_to_srgb(paper[1] * (-dg).exp()),
                            linear_to_srgb(paper[2] * (-db).exp()),
                        )
                    }
                };

                dst_row[o] = (or.clamp(0.0, 1.0) * 255.0).round() as u8;
                dst_row[o + 1] = (og.clamp(0.0, 1.0) * 255.0).round() as u8;
                dst_row[o + 2] = (ob.clamp(0.0, 1.0) * 255.0).round() as u8;
                dst_row[o + 3] = resolve_alpha(src_rgba[(y * w as usize + x) * 4 + 3], sk, cfg);
            }
        });

    out
}

// ---------------------------------------------------------------------------
// Donald Knuth's 8x8 Class-Matrix Dot Diffusion
// ---------------------------------------------------------------------------

const KNUTH_CLASS_8: [u8; 64] = [
    34, 48, 40, 32, 29, 15, 23, 31,
    42, 58, 56, 53, 21,  5,  7, 10,
    50, 62, 61, 45, 13,  1,  2, 18,
    38, 46, 54, 37, 25, 17,  9, 26,
    28, 14, 22, 30, 35, 49, 41, 33,
    20,  4,  6, 11, 43, 59, 57, 52,
    12,  0,  3, 19, 51, 63, 60, 44,
    24, 16,  8, 27, 39, 47, 55, 36,
];

fn dither_knuth_dot(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    cfg: &DitherSettings,
    palette: &CompiledPalette,
) -> Vec<u8> {
    let wi = w as i32;
    let hi = h as i32;
    let n = (w as usize) * (h as usize);
    let mut buf: Vec<[f32; 3]> = src_rgba
        .chunks_exact(4)
        .map(|px| [px[0] as f32 / 255.0, px[1] as f32 / 255.0, px[2] as f32 / 255.0])
        .collect();
    let mut out = vec![0u8; n * 4];
    let strength = cfg.error_strength.clamp(0.0, 1.5);
    let err_lim = cfg.error_limit.clamp(0.25, 4.0);

    // Pre-index each class's (dx, dy) within an 8x8 tile
    let mut class_pos = [(0i32, 0i32); 64];
    for ty in 0..8 {
        for tx in 0..8 {
            let c = KNUTH_CLASS_8[ty * 8 + tx] as usize;
            class_pos[c] = (tx as i32, ty as i32);
        }
    }

    const NEIGHBORS: [(i32, i32, f32); 8] = [
        (-1, -1, 1.0), (0, -1, 2.0), (1, -1, 1.0),
        (-1,  0, 2.0),               (1,  0, 2.0),
        (-1,  1, 1.0), (0,  1, 2.0), (1,  1, 1.0),
    ];

    for c in 0..64u8 {
        let (ox, oy) = class_pos[c as usize];
        let mut y = oy;
        while y < hi {
            let mut x = ox;
            while x < wi {
                let idx = (y as usize) * (w as usize) + (x as usize);
                let old = buf[idx];
                let clamped = [
                    (old[0] + cfg.threshold_bias).clamp(0.0, 1.0),
                    (old[1] + cfg.threshold_bias).clamp(0.0, 1.0),
                    (old[2] + cfg.threshold_bias).clamp(0.0, 1.0),
                ];
                let (q_u8, q_f32) = if cfg.exact_quant {
                    palette.nearest_color_exact(clamped)
                } else {
                    palette.nearest_color(clamped)
                };
                let o = idx * 4;
                out[o] = q_u8[0];
                out[o + 1] = q_u8[1];
                out[o + 2] = q_u8[2];
                out[o + 3] = resolve_alpha(src_rgba[o + 3], (c as f32 + 0.5) / 64.0, cfg);

                let err = [
                    (old[0] - q_f32[0]) * strength,
                    (old[1] - q_f32[1]) * strength,
                    (old[2] - q_f32[2]) * strength,
                ];

                // Distribute error only to 8-neighbors with strictly higher class number
                let mut w_sum = 0.0f32;
                for &(dx, dy, wt) in &NEIGHBORS {
                    let nx = x + dx;
                    let ny = y + dy;
                    if nx >= 0 && nx < wi && ny >= 0 && ny < hi {
                        let nc = KNUTH_CLASS_8[((ny & 7) * 8 + (nx & 7)) as usize];
                        if nc > c {
                            w_sum += wt;
                        }
                    }
                }
                if w_sum > 0.0 {
                    let inv = 1.0 / w_sum;
                    for &(dx, dy, wt) in &NEIGHBORS {
                        let nx = x + dx;
                        let ny = y + dy;
                        if nx >= 0 && nx < wi && ny >= 0 && ny < hi {
                            let nc = KNUTH_CLASS_8[((ny & 7) * 8 + (nx & 7)) as usize];
                            if nc > c {
                                let ni = (ny as usize) * (w as usize) + (nx as usize);
                                let f = wt * inv;
                                buf[ni][0] = (buf[ni][0] + err[0] * f).clamp(-err_lim, 1.0 + err_lim);
                                buf[ni][1] = (buf[ni][1] + err[1] * f).clamp(-err_lim, 1.0 + err_lim);
                                buf[ni][2] = (buf[ni][2] + err[2] * f).clamp(-err_lim, 1.0 + err_lim);
                            }
                        }
                    }
                }

                x += 8;
            }
            y += 8;
        }
    }

    out
}

// ---------------------------------------------------------------------------
// Classic Subpixel Stipple Patterning (2x2 & 3x3)
// ---------------------------------------------------------------------------

const PAT_2X2: [[u8; 4]; 5] = [
    [0, 0, 0, 0],
    [1, 0, 0, 0],
    [1, 0, 0, 1],
    [1, 1, 0, 1],
    [1, 1, 1, 1],
];

const PAT_3X3: [[u8; 9]; 10] = [
    [0, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 0, 0, 0, 1, 0, 0, 0, 0],
    [1, 0, 0, 0, 1, 0, 0, 0, 0],
    [1, 0, 0, 0, 1, 0, 0, 0, 1],
    [1, 0, 1, 0, 1, 0, 0, 0, 1],
    [1, 0, 1, 0, 1, 0, 1, 0, 1],
    [1, 1, 1, 0, 1, 0, 1, 0, 1],
    [1, 1, 1, 0, 1, 1, 1, 0, 1],
    [1, 1, 1, 1, 1, 1, 1, 0, 1],
    [1, 1, 1, 1, 1, 1, 1, 1, 1],
];

fn dither_patterning(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    cfg: &DitherSettings,
    palette: &CompiledPalette,
    block: usize,
) -> Vec<u8> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let sorted = palette.luma_sorted_indices();
    let dark_c = sorted.first().map(|&i| palette.srgb_u8[i]).unwrap_or([0, 0, 0]);
    let light_c = sorted.last().map(|&i| palette.srgb_u8[i]).unwrap_or([255, 255, 255]);

    let mut by = 0usize;
    while by < h as usize {
        let mut bx = 0usize;
        while bx < w as usize {
            let mut sr = 0.0f32;
            let mut sg = 0.0f32;
            let mut sb = 0.0f32;
            let mut cnt = 0.0f32;
            for dy in 0..block {
                let y = by + dy;
                if y >= h as usize { continue; }
                for dx in 0..block {
                    let x = bx + dx;
                    if x >= w as usize { continue; }
                    let o = (y * w as usize + x) * 4;
                    sr += src_rgba[o] as f32 / 255.0;
                    sg += src_rgba[o + 1] as f32 / 255.0;
                    sb += src_rgba[o + 2] as f32 / 255.0;
                    cnt += 1.0;
                }
            }
            let avg = [
                (sr / cnt + cfg.threshold_bias).clamp(0.0, 1.0),
                (sg / cnt + cfg.threshold_bias).clamp(0.0, 1.0),
                (sb / cnt + cfg.threshold_bias).clamp(0.0, 1.0),
            ];

            // Choose dark/light pair either from nearest-2 palette colors or global dark/light
            let (c0, c1, frac) = if palette.work.len() > 2 {
                let (i0, d0, i1, d1) = palette.nearest_two_krita(avg);
                let ca = palette.srgb_f32[i0];
                let cb = palette.srgb_f32[i1];
                let la = luma_rec709(ca[0], ca[1], ca[2]);
                let lb = luma_rec709(cb[0], cb[1], cb[2]);
                let sum = (d0 + d1).max(1e-5);
                if la <= lb {
                    (palette.srgb_u8[i0], palette.srgb_u8[i1], (d0 / sum).clamp(0.0, 1.0))
                } else {
                    (palette.srgb_u8[i1], palette.srgb_u8[i0], (d1 / sum).clamp(0.0, 1.0))
                }
            } else {
                let l = luma_rec709(avg[0], avg[1], avg[2]);
                (dark_c, light_c, l)
            };

            let levels = block * block;
            let lvl = (frac * levels as f32).round().clamp(0.0, levels as f32) as usize;

            for dy in 0..block {
                let y = by + dy;
                if y >= h as usize { continue; }
                for dx in 0..block {
                    let x = bx + dx;
                    if x >= w as usize { continue; }
                    let on = if block == 2 {
                        PAT_2X2[lvl][dy * 2 + dx] != 0
                    } else {
                        PAT_3X3[lvl][dy * 3 + dx] != 0
                    };
                    let col = if on { c1 } else { c0 };
                    let o = (y * w as usize + x) * 4;
                    out[o] = col[0];
                    out[o + 1] = col[1];
                    out[o + 2] = col[2];
                    // QA-007: preserve exact per-pixel source alpha rather than block-averaged alpha!
                    out[o + 3] = resolve_alpha(src_rgba[o + 3], 0.5, cfg);
                }
            }
            bx += block;
        }
        by += block;
    }

    out
}

// ---------------------------------------------------------------------------
// ASCII 8x8 Bitmap Glyph Mosaic Dither
// ---------------------------------------------------------------------------

/// 10 classic 8x8 bitmap glyphs ordered by ink density: ' ', '.', ':', '-', '=', '+', '*', '#', '%', '@'
const ASCII_8X8: [[u8; 8]; 10] = [
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], // ' '
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x00], // '.'
    [0x00, 0x18, 0x18, 0x00, 0x00, 0x18, 0x18, 0x00], // ':'
    [0x00, 0x00, 0x00, 0x7E, 0x00, 0x00, 0x00, 0x00], // '-'
    [0x00, 0x00, 0x7E, 0x00, 0x7E, 0x00, 0x00, 0x00], // '='
    [0x00, 0x18, 0x18, 0x7E, 0x18, 0x18, 0x00, 0x00], // '+'
    [0x00, 0x5A, 0x3C, 0x7E, 0x3C, 0x5A, 0x00, 0x00], // '*'
    [0x24, 0x24, 0x7E, 0x24, 0x7E, 0x24, 0x24, 0x00], // '#'
    [0x62, 0x64, 0x08, 0x10, 0x26, 0x46, 0x00, 0x00], // '%'
    [0x3C, 0x66, 0x6E, 0x6A, 0x6E, 0x60, 0x3E, 0x00], // '@'
];

const BLOCKS_8X8: [[u8; 8]; 5] = [
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], // ' '
    [0x88, 0x22, 0x88, 0x22, 0x88, 0x22, 0x88, 0x22], // '░'
    [0xAA, 0x55, 0xAA, 0x55, 0xAA, 0x55, 0xAA, 0x55], // '▒'
    [0xEE, 0xBB, 0xEE, 0xBB, 0xEE, 0xBB, 0xEE, 0xBB], // '▓'
    [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF], // '█'
];

const DENSE_16_8X8: [[u8; 8]; 16] = [
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], // ' '
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x00], // '.'
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x30], // ','
    [0x00, 0x18, 0x18, 0x00, 0x00, 0x18, 0x18, 0x00], // ':'
    [0x00, 0x18, 0x18, 0x00, 0x00, 0x18, 0x18, 0x30], // ';'
    [0x00, 0x00, 0x00, 0x7E, 0x00, 0x00, 0x00, 0x00], // '-'
    [0x00, 0x00, 0x7E, 0x00, 0x7E, 0x00, 0x00, 0x00], // '='
    [0x00, 0x18, 0x18, 0x7E, 0x18, 0x18, 0x00, 0x00], // '+'
    [0x00, 0x06, 0x0C, 0x18, 0x30, 0x60, 0x00, 0x00], // '/'
    [0x00, 0x66, 0x3C, 0x18, 0x3C, 0x66, 0x00, 0x00], // 'x'
    [0x00, 0x5A, 0x3C, 0x7E, 0x3C, 0x5A, 0x00, 0x00], // '*'
    [0x3C, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00], // 'O'
    [0x24, 0x24, 0x7E, 0x24, 0x7E, 0x24, 0x24, 0x00], // '#'
    [0x62, 0x64, 0x08, 0x10, 0x26, 0x46, 0x00, 0x00], // '%'
    [0x3C, 0x66, 0x6E, 0x6A, 0x6E, 0x60, 0x3E, 0x00], // '@'
    [0x7E, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7E], // solid
];

fn dither_ascii_mosaic(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    cfg: &DitherSettings,
    palette: &CompiledPalette,
) -> Vec<u8> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let sorted = palette.luma_sorted_indices();
    let bg_col = sorted.first().map(|&i| palette.srgb_u8[i]).unwrap_or([8, 8, 12]);
    let hi_col = sorted.last().map(|&i| palette.srgb_u8[i]).unwrap_or([255, 255, 255]);
    let cell = cfg.ascii_cell_size.clamp(4, 24) as usize;
    let glyphs: &[[u8; 8]] = match cfg.ascii_charset {
        AsciiCharset::Classic10 => &ASCII_8X8,
        AsciiCharset::Dense16 => &DENSE_16_8X8,
        AsciiCharset::Blocks => &BLOCKS_8X8,
        AsciiCharset::Minimal => &ASCII_8X8[0..6],
    };
    let g_max = glyphs.len().saturating_sub(1);

    let mut by = 0usize;
    while by < h as usize {
        let mut bx = 0usize;
        while bx < w as usize {
            let mut sr = 0.0f32;
            let mut sg = 0.0f32;
            let mut sb = 0.0f32;
            let mut cnt = 0.0f32;
            for dy in 0..cell {
                let y = by + dy;
                if y >= h as usize { continue; }
                for dx in 0..cell {
                    let x = bx + dx;
                    if x >= w as usize { continue; }
                    let o = (y * w as usize + x) * 4;
                    sr += src_rgba[o] as f32 / 255.0;
                    sg += src_rgba[o + 1] as f32 / 255.0;
                    sb += src_rgba[o + 2] as f32 / 255.0;
                    cnt += 1.0;
                }
            }
            let avg = [
                (sr / cnt + cfg.threshold_bias).clamp(0.0, 1.0),
                (sg / cnt + cfg.threshold_bias).clamp(0.0, 1.0),
                (sb / cnt + cfg.threshold_bias).clamp(0.0, 1.0),
            ];
            let luma = luma_rec709(avg[0], avg[1], avg[2]);
            let glyph_idx = (luma * g_max as f32).round().clamp(0.0, g_max as f32) as usize;
            let fg_col = match cfg.ascii_color_mode {
                AsciiColorMode::SourceRgb => [
                    (avg[0] * 255.0).round() as u8,
                    (avg[1] * 255.0).round() as u8,
                    (avg[2] * 255.0).round() as u8,
                ],
                AsciiColorMode::Monochrome => hi_col,
                AsciiColorMode::Palette => {
                    if palette.srgb_u8.len() <= 2 {
                        hi_col
                    } else {
                        palette.nearest_color(avg).0
                    }
                }
            };

            let glyph = &glyphs[glyph_idx];
            for dy in 0..cell {
                let y = by + dy;
                if y >= h as usize { continue; }
                let gy = (dy * 8 / cell).min(7);
                let row_bits = glyph[gy];
                for dx in 0..cell {
                    let x = bx + dx;
                    if x >= w as usize { continue; }
                    let gx = (dx * 8 / cell).min(7);
                    let bit = (row_bits >> (7 - gx)) & 1;
                    let col = if bit != 0 { fg_col } else { bg_col };
                    let o = (y * w as usize + x) * 4;
                    out[o] = col[0];
                    out[o + 1] = col[1];
                    out[o + 2] = col[2];
                    // QA-007: preserve exact per-pixel source alpha rather than block-averaged alpha!
                    out[o + 3] = resolve_alpha(src_rgba[o + 3], 0.5, cfg);
                }
            }
            bx += cell;
        }
        by += cell;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ColorSpace, PaletteSettings};
    use crate::effects::generate_test_image;

    fn diff_pixel_count(a: &[u8], b: &[u8]) -> usize {
        assert_eq!(a.len(), b.len());
        a.chunks_exact(4)
            .zip(b.chunks_exact(4))
            .filter(|(pa, pb)| pa != pb)
            .count()
    }

    #[test]
    fn v1_008_explicit_zero_phase_override_closes_loops_bit_identically() {
        let w = 96u32;
        let h = 64u32;
        let src = generate_test_image(w, h);
        let pal = CompiledPalette::from_settings(&PaletteSettings::default(), ColorSpace::OkLab);
        let total_px = (w * h) as usize;

        for algo in [Algorithm::FmAmWaveform, Algorithm::ModulationWave] {
            // 1. Legacy default (`phase_override = false, phase_turns = 0.0`) preserves automatic frame motion!
            let mut legacy_cfg = DitherSettings::default();
            legacy_cfg.algorithm = algo;
            legacy_cfg.phase_override = false;
            legacy_cfg.phase_turns = 0.0;
            let leg_f0 = apply_dithering_with_ctx(
                &src, w, h, &legacy_cfg, &pal, &RenderContext::for_frame(0, 30.0, w, h), None, None,
            );
            let leg_f30 = apply_dithering_with_ctx(
                &src, w, h, &legacy_cfg, &pal, &RenderContext::for_frame(30, 30.0, w, h), None, None,
            );
            assert!(
                diff_pixel_count(&leg_f0, &leg_f30) > total_px / 5,
                "{algo:?}: legacy un-overridden phase_turns=0.0 must preserve automatic frame motion"
            );

            // 2. Explicit `phase_override = true` + `phase_turns = 0.0` suppresses ALL frame drift
            //    and matches frame 30, frame 120, and `phase_turns = 1.0` 100% bit-identically!
            let mut ovr0 = DitherSettings::default();
            ovr0.algorithm = algo;
            ovr0.phase_override = true;
            ovr0.phase_turns = 0.0;
            let out_f0 = apply_dithering_with_ctx(
                &src, w, h, &ovr0, &pal, &RenderContext::for_frame(0, 30.0, w, h), None, None,
            );
            let out_f30 = apply_dithering_with_ctx(
                &src, w, h, &ovr0, &pal, &RenderContext::for_frame(30, 30.0, w, h), None, None,
            );
            let out_f120 = apply_dithering_with_ctx(
                &src, w, h, &ovr0, &pal, &RenderContext::for_frame(120, 30.0, w, h), None, None,
            );
            assert_eq!(diff_pixel_count(&out_f0, &out_f30), 0, "{algo:?}: f0 vs f30 must have 0 differing pixels");
            assert_eq!(diff_pixel_count(&out_f0, &out_f120), 0, "{algo:?}: f0 vs f120 must have 0 differing pixels");

            let mut ovr1 = ovr0.clone();
            ovr1.phase_turns = 1.0;
            let out_p1 = apply_dithering_with_ctx(
                &src, w, h, &ovr1, &pal, &RenderContext::for_frame(120, 30.0, w, h), None, None,
            );
            assert_eq!(diff_pixel_count(&out_f0, &out_p1), 0, "{algo:?}: phase 0.0 vs 1.0 must have 0 differing pixels");

            // Quarter-cycle `phase_turns = 0.25` must change >30% of pixels!
            let mut ovr_q = ovr0.clone();
            ovr_q.phase_turns = 0.25;
            let out_pq = apply_dithering_with_ctx(
                &src, w, h, &ovr_q, &pal, &RenderContext::for_frame(30, 30.0, w, h), None, None,
            );
            let q_diff = diff_pixel_count(&out_f0, &out_pq);
            assert!(
                q_diff * 100 > total_px * 30,
                "{algo:?}: quarter-turn phase=0.25 changed only {q_diff}/{total_px} pixels (expected >30%)"
            );
        }
    }

    #[test]
    fn bayer4_and_blue_noise_negative_pattern_offsets_wrap_seamlessly() {
        let w = 64u32;
        let h = 48u32;
        let src = generate_test_image(w, h);
        let pal = CompiledPalette::from_settings(&PaletteSettings::default(), ColorSpace::OkLab);
        let ctx = RenderContext::for_frame(0, 30.0, w, h);

        for (algo, period) in [(Algorithm::Bayer4, 4i32), (Algorithm::KritaBlueNoise64, 64i32)] {
            let mut c0 = DitherSettings::default();
            c0.algorithm = algo;
            c0.pattern_scale = 2;
            let tile_px = period * (c0.pattern_scale as i32);

            let base = apply_dithering_with_ctx(&src, w, h, &c0, &pal, &ctx, None, None);

            let mut c_neg = c0.clone();
            c_neg.pattern_offset_x = -tile_px * 3;
            c_neg.pattern_offset_y = -tile_px * 2;
            let out_neg = apply_dithering_with_ctx(&src, w, h, &c_neg, &pal, &ctx, None, None);
            assert_eq!(base, out_neg, "{algo:?}: negative full-period pattern offset must wrap bit-identically");

            let mut c_shift = c0.clone();
            c_shift.pattern_offset_x = -(c0.pattern_scale as i32);
            let out_shift = apply_dithering_with_ctx(&src, w, h, &c_shift, &pal, &ctx, None, None);
            assert_ne!(base, out_shift, "{algo:?}: sub-period negative offset must translate pattern");
        }
    }

    #[test]
    fn halftone_dot_and_cmyk_halftone_aspect_elongates_dots() {
        let w = 96u32;
        let h = 64u32;
        let src = generate_test_image(w, h);
        let pal = CompiledPalette::from_settings(&PaletteSettings::default(), ColorSpace::OkLab);
        let ctx = RenderContext::for_frame(0, 30.0, w, h);

        for algo in [Algorithm::HalftoneDot, Algorithm::CmykHalftone] {
            let mut c1 = DitherSettings::default();
            c1.algorithm = algo;
            c1.halftone_aspect = 1.0;
            let mut c3 = c1.clone();
            c3.halftone_aspect = 3.1375;

            let out1 = apply_dithering_with_ctx(&src, w, h, &c1, &pal, &ctx, None, None);
            let out3 = apply_dithering_with_ctx(&src, w, h, &c3, &pal, &ctx, None, None);
            let diff = diff_pixel_count(&out1, &out3);
            assert!(
                diff > (w * h) as usize / 10,
                "{algo:?}: halftone_aspect 1.0 -> 3.1375 must change >10% of pixels (got {diff})"
            );
        }
    }

    #[test]
    fn algorithm_capability_metadata_matches_all_53_algorithms() {
        assert_eq!(Algorithm::ALL.len(), 53);
        let fs = Algorithm::FloydSteinberg.info();
        assert!(!fs.uses_spread, "FloydSteinberg does not consume spread");
        assert!(fs.uses_error_strength && fs.uses_error_clamp && fs.uses_jitter);

        let bayer = Algorithm::Bayer4.info();
        assert!(bayer.uses_spread && bayer.uses_pattern_offset && bayer.uses_jitter);
        assert!(!bayer.uses_error_strength && !bayer.uses_wave_phase);

        let fmam = Algorithm::FmAmWaveform.info();
        assert!(fmam.uses_wave_phase && fmam.uses_spread && !fmam.uses_jitter);
    }
}
