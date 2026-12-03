use crate::color::luma_rec709;
use crate::config::{
    Algorithm, AlphaMode, DitherSettings, HalftoneShape, KritaColorMode, TemporalMode,
};
use crate::krita::{
    apply_dither, apply_krita_spread, dither_factor_bayer_16, dither_factor_bayer_2,
    dither_factor_bayer_4, dither_factor_bayer_8, dither_factor_blue_noise_64,
    dither_factor_blue_noise_temporal, krita_noise_2d, CustomThresholdPattern,
};
use crate::palette::CompiledPalette;
use rayon::prelude::*;

/// Apply the selected dithering algorithm to an RGBA8 buffer (`w * h * 4`).
pub fn apply_dithering(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    cfg: &DitherSettings,
    palette: &CompiledPalette,
    frame_idx: u32,
    custom_pattern: Option<&CustomThresholdPattern>,
) -> Vec<u8> {
    use Algorithm::*;
    match cfg.algorithm {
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

        ModulationWave => crate::signal_fx::fx_modulation_wave(
            src_rgba,
            w,
            h,
            (cfg.halftone_cell * 0.08).clamp(0.05, 2.0),
            (4.0 + cfg.spread * 14.0).clamp(1.0, 26.0),
            (0.5 + cfg.threshold_bias).clamp(0.1, 0.9),
            if cfg.halftone_angle >= 120.0 { 1.25 } else if cfg.halftone_angle >= 60.0 { 0.85 } else { 0.0 },
            frame_idx,
            Some(palette),
        ),
        RuttEtraScanline => crate::signal_fx::fx_rutt_etra(
            src_rgba,
            w,
            h,
            cfg.halftone_cell.clamp(3.0, 16.0),
            (0.65 + cfg.spread * 1.1).clamp(0.1, 2.0),
            (1.4 + cfg.threshold_bias * 2.5).clamp(0.6, 3.5),
            0.55,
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
        FmAmWaveform => crate::signal_fx::fx_fm_am_wave(
            src_rgba,
            w,
            h,
            (cfg.halftone_cell * 0.06).clamp(0.05, 1.8),
            (1.8 + cfg.spread * 3.5).clamp(0.2, 8.0),
            (0.65 + cfg.threshold_bias).clamp(0.0, 1.0),
            cfg.halftone_angle >= 45.0,
            frame_idx,
            Some(palette),
        ),
        LineEngraving => crate::signal_fx::fx_line_engraving(
            src_rgba,
            w,
            h,
            (cfg.halftone_cell * 16.0).clamp(18.0, 260.0),
            cfg.halftone_angle,
            cfg.threshold_bias > 0.12,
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
        DatamoshSmear => crate::signal_fx::fx_datamosh(
            src_rgba,
            w,
            h,
            (0.78 + cfg.spread * 0.25).clamp(0.2, 0.96),
            (cfg.halftone_cell * 3.2).clamp(6.0, 46.0),
            0.22,
            Option::None,
        ),
        SlitScanTime => crate::signal_fx::fx_slit_scan(
            src_rgba,
            w,
            h,
            (cfg.halftone_cell * 4.5).clamp(10.0, 48.0),
            if cfg.halftone_angle < 40.0 { 0 } else if cfg.halftone_angle < 110.0 { 1 } else { 2 },
            (1.8 + cfg.spread * 3.0).clamp(0.5, 8.0),
            Option::None,
        ),
    }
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
    let v = (0.067_110_56 * fx + 0.005_837_15 * fy).fract();
    (52.982_918 * v).fract()
}

#[inline]
fn halftone_spot(x: f32, y: f32, cell: f32, angle_deg: f32, shape: HalftoneShape) -> f32 {
    let rad = angle_deg.to_radians();
    let (s, c) = rad.sin_cos();
    let inv_cell = 1.0 / cell.max(2.0);
    let rx = (x * c - y * s) * inv_cell;
    let ry = (x * s + y * c) * inv_cell;
    // Cell local coords in [-1, 1]
    let u = rx.rem_euclid(1.0) * 2.0 - 1.0;
    let v = ry.rem_euclid(1.0) * 2.0 - 1.0;
    let spot = match shape {
        HalftoneShape::Circle => (u * u + v * v).sqrt() * 0.70710678,
        HalftoneShape::Diamond => (u.abs() + v.abs()) * 0.5,
        HalftoneShape::Line => v.abs(),
        HalftoneShape::Cross => u.abs().min(v.abs()),
        HalftoneShape::Ellipse => ((u * u) * 0.65 + (v * v) * 1.35).sqrt() * 0.70710678,
    };
    spot.clamp(0.0, 1.0)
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
    let mut sx = x / scale;
    let mut sy = y / scale;

    let frame_seed = match cfg.temporal_mode {
        TemporalMode::Locked => cfg.seed,
        TemporalMode::GoldenRatio => {
            sx = sx.wrapping_add(((frame_idx as f64 * 0.7548776662466927).fract() * 64.0) as i32);
            sy = sy.wrapping_add(((frame_idx as f64 * 0.5698402909980532).fract() * 64.0) as i32);
            cfg.seed
        }
        TemporalMode::AnimatedNoise => cfg.seed.wrapping_add((frame_idx as u64).wrapping_mul(0x9E37_79B9)),
    };

    let raw = match cfg.algorithm {
        Algorithm::None => 0.5,
        Algorithm::KritaBlueNoise64 => dither_factor_blue_noise_64(sx, sy),
        Algorithm::BlueNoiseTemporal => dither_factor_blue_noise_temporal(x / scale, y / scale, frame_idx),
        Algorithm::Bayer2 => dither_factor_bayer_2(sx, sy),
        Algorithm::Bayer4 => dither_factor_bayer_4(sx, sy),
        Algorithm::Bayer8 => dither_factor_bayer_8(sx, sy),
        Algorithm::Bayer16 => dither_factor_bayer_16(sx, sy),
        Algorithm::ClusteredDot4 => {
            let v = CLUSTERED_DOT_4[((sy & 3) * 4 + (sx & 3)) as usize] as f32;
            (v + 0.5) / 16.0
        }
        Algorithm::ClusteredDot8 => {
            let v = CLUSTERED_DOT_8[((sy & 7) * 8 + (sx & 7)) as usize] as f32;
            (v + 0.5) / 64.0
        }
        Algorithm::DiagonalOrdered4 => {
            let v = DIAGONAL_4[((sy & 3) * 4 + (sx & 3)) as usize] as f32;
            (v + 0.5) / 16.0
        }
        Algorithm::HorizontalLines4 => {
            let v = HORIZ_4[((sy & 3) * 4 + (sx & 3)) as usize] as f32;
            (v + 0.5) / 16.0
        }
        Algorithm::VerticalLines4 => {
            let v = VERT_4[((sy & 3) * 4 + (sx & 3)) as usize] as f32;
            (v + 0.5) / 16.0
        }
        Algorithm::Crosshatch8 => {
            let v = CROSSHATCH_8[((sy & 7) * 8 + (sx & 7)) as usize] as f32;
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
        Algorithm::HalftoneDot => {
            halftone_spot(x as f32, y as f32, cfg.halftone_cell, cfg.halftone_angle, cfg.halftone_shape)
        }
        _ => 0.5,
    };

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
                    palette.nearest_color(rgb).0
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
                            // Exact Krita KisDitherMaths::apply_dither(f, d, s)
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
                            // Krita Palettize PerChannelOffset: channel += (threshold - 0.5) * offsetScale
                            let offset = (t_raw - 0.5) * cfg.spread;
                            let dr = (rgb[0] + offset).clamp(0.0, 1.0);
                            let dg = (rgb[1] + offset).clamp(0.0, 1.0);
                            let db = (rgb[2] + offset).clamp(0.0, 1.0);
                            palette.nearest_color([dr, dg, db]).0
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
    let strength = cfg.error_strength.clamp(0.0, 1.5);
    let taps = static_kernel(cfg.algorithm);
    let frame_seed = match cfg.temporal_mode {
        TemporalMode::Locked => cfg.seed,
        _ => cfg.seed.wrapping_add((frame_idx as u64).wrapping_mul(0x9E37_79B9)),
    };

    for y in 0..hi {
        let rev = cfg.serpentine && (y & 1) == 1;
        let dir: i32 = if rev { -1 } else { 1 };

        for step in 0..wi {
            let x = if rev { wi - 1 - step } else { step };
            let idx = (y as usize) * (w as usize) + (x as usize);
            let old = buf[idx];

            // Optional jitter / Zhou-Fang threshold modulation
            let mut target = [
                old[0] + cfg.threshold_bias,
                old[1] + cfg.threshold_bias,
                old[2] + cfg.threshold_bias,
            ];

            if cfg.algorithm == Algorithm::ZhouFang {
                let luma = luma_rec709(old[0].clamp(0.0, 1.0), old[1].clamp(0.0, 1.0), old[2].clamp(0.0, 1.0));
                // Strongest modulation in midtones to dissolve midtone worms
                let mod_strength = (1.0 - (2.0 * luma - 1.0).abs()).powf(0.8) * 0.16;
                let rn = (krita_noise_2d(x, y, frame_seed) - 0.5) * 2.0 * mod_strength;
                target[0] += rn;
                target[1] += rn;
                target[2] += rn;
            } else if cfg.noise_jitter > 0.001 {
                let rn = (krita_noise_2d(x, y, frame_seed) - 0.5) * cfg.noise_jitter;
                target[0] += rn;
                target[1] += rn;
                target[2] += rn;
            }

            let clamped = [
                target[0].clamp(0.0, 1.0),
                target[1].clamp(0.0, 1.0),
                target[2].clamp(0.0, 1.0),
            ];
            let (q_u8, q_f32) = palette.nearest_color(clamped);

            let o = idx * 4;
            out[o] = q_u8[0];
            out[o + 1] = q_u8[1];
            out[o + 2] = q_u8[2];
            let alpha_t = dither_factor_blue_noise_64(x, y);
            out[o + 3] = resolve_alpha(src_rgba[o + 3], alpha_t, cfg);

            let err = [
                (old[0] - q_f32[0]) * strength,
                (old[1] - q_f32[1]) * strength,
                (old[2] - q_f32[2]) * strength,
            ];

            match cfg.algorithm {
                Algorithm::Ostromoukhov | Algorithm::ZhouFang => {
                    let luma = (luma_rec709(clamped[0], clamped[1], clamped[2]) * 255.0)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    let (w1, w2, w3) = ostromoukhov_weights(luma);
                    let pts = [
                        (x + dir, y, w1),
                        (x - dir, y + 1, w2),
                        (x, y + 1, w3),
                    ];
                    for (nx, ny, wt) in pts {
                        if nx >= 0 && nx < wi && ny < hi {
                            let ni = (ny as usize) * (w as usize) + (nx as usize);
                            buf[ni][0] += err[0] * wt;
                            buf[ni][1] += err[1] * wt;
                            buf[ni][2] += err[2] * wt;
                        }
                    }
                }
                Algorithm::StochasticErrorDiffusion => {
                    let r1 = 0.25 + krita_noise_2d(x, y, frame_seed) * 0.5;
                    let r2 = 0.15 + krita_noise_2d(x + 17, y + 31, frame_seed) * 0.5;
                    let r3 = 0.15 + krita_noise_2d(x + 53, y + 11, frame_seed) * 0.5;
                    let r4 = 0.05 + krita_noise_2d(x + 97, y + 73, frame_seed) * 0.35;
                    let inv = 1.0 / (r1 + r2 + r3 + r4);
                    let pts = [
                        (x + dir, y, r1 * inv),
                        (x - dir, y + 1, r2 * inv),
                        (x, y + 1, r3 * inv),
                        (x + dir, y + 1, r4 * inv),
                    ];
                    for (nx, ny, wt) in pts {
                        if nx >= 0 && nx < wi && ny < hi {
                            let ni = (ny as usize) * (w as usize) + (nx as usize);
                            buf[ni][0] += err[0] * wt;
                            buf[ni][1] += err[1] * wt;
                            buf[ni][2] += err[2] * wt;
                        }
                    }
                }
                _ => {
                    for tap in taps {
                        let nx = x + tap.dx * dir;
                        let ny = y + tap.dy;
                        if nx >= 0 && nx < wi && ny < hi {
                            let ni = (ny as usize) * (w as usize) + (nx as usize);
                            buf[ni][0] += err[0] * tap.w;
                            buf[ni][1] += err[1] * tap.w;
                            buf[ni][2] += err[2] * tap.w;
                        }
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
fn hilbert_d2xy(n: u32, mut d: u32) -> (u32, u32) {
    let mut x = 0u32;
    let mut y = 0u32;
    let mut s = 1u32;
    while s < n {
        let rx = 1 & (d >> 1);
        let ry = 1 & (d ^ rx);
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
    let q_len = cfg.riemersma_queue.clamp(4, 32) as usize;
    let ratio = cfg.riemersma_ratio.clamp(0.02, 0.5);
    let strength = cfg.error_strength.clamp(0.0, 1.5);

    // Precompute exponential decay weights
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
    let frame_seed = cfg.seed.wrapping_add(frame_idx as u64);

    for d in 0..total_steps {
        let (x, y) = hilbert_d2xy(dim, d as u32);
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
        let (q_u8, q_f32) = palette.nearest_color(target);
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

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let src_row = &src_rgba[y * row_bytes..(y + 1) * row_bytes];
            for x in 0..w as usize {
                let o = x * 4;
                let r = (src_row[o] as f32 / 255.0 + cfg.threshold_bias).clamp(0.0, 1.0);
                let g = (src_row[o + 1] as f32 / 255.0 + cfg.threshold_bias).clamp(0.0, 1.0);
                let b = (src_row[o + 2] as f32 / 255.0 + cfg.threshold_bias).clamp(0.0, 1.0);

                // RGB -> CMYK with gentle UCR
                let k = (1.0 - r.max(g).max(b)).clamp(0.0, 1.0);
                let inv_k = (1.0 - k).max(1e-5);
                let c = ((1.0 - r - k) / inv_k).clamp(0.0, 1.0);
                let m = ((1.0 - g - k) / inv_k).clamp(0.0, 1.0);
                let yv = ((1.0 - b - k) / inv_k).clamp(0.0, 1.0);

                let sc = halftone_spot(x as f32, y as f32, cell, 15.0 + base_angle, cfg.halftone_shape);
                let sm = halftone_spot(x as f32, y as f32, cell, 75.0 + base_angle, cfg.halftone_shape);
                let sy = halftone_spot(x as f32, y as f32, cell, 0.0 + base_angle, cfg.halftone_shape);
                let sk = halftone_spot(x as f32, y as f32, cell, 45.0 + base_angle, cfg.halftone_shape);

                let ink_c = if c > sc { 1.0 } else { 0.0 };
                let ink_m = if m > sm { 1.0 } else { 0.0 };
                let ink_y = if yv > sy { 1.0 } else { 0.0 };
                let ink_k = if k > sk { 1.0 } else { 0.0 };

                // Subtractive newsprint ink recombination (warm paper stock)
                let paper = [0.97f32, 0.96, 0.93];
                let or = paper[0] * (1.0 - 0.88 * ink_c) * (1.0 - 0.90 * ink_k);
                let og = paper[1] * (1.0 - 0.88 * ink_m) * (1.0 - 0.90 * ink_k);
                let ob = paper[2] * (1.0 - 0.88 * ink_y) * (1.0 - 0.90 * ink_k);

                dst_row[o] = (or.clamp(0.0, 1.0) * 255.0).round() as u8;
                dst_row[o + 1] = (og.clamp(0.0, 1.0) * 255.0).round() as u8;
                dst_row[o + 2] = (ob.clamp(0.0, 1.0) * 255.0).round() as u8;
                dst_row[o + 3] = resolve_alpha(src_row[o + 3], sk, cfg);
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
                let (q_u8, q_f32) = palette.nearest_color(clamped);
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
                                buf[ni][0] += err[0] * f;
                                buf[ni][1] += err[1] * f;
                                buf[ni][2] += err[2] * f;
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
            let mut sa = 0.0f32;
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
                    sa += src_rgba[o + 3] as f32;
                    cnt += 1.0;
                }
            }
            let avg = [
                (sr / cnt + cfg.threshold_bias).clamp(0.0, 1.0),
                (sg / cnt + cfg.threshold_bias).clamp(0.0, 1.0),
                (sb / cnt + cfg.threshold_bias).clamp(0.0, 1.0),
            ];
            let avg_a = (sa / cnt).round() as u8;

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
                    out[o + 3] = resolve_alpha(avg_a, 0.5, cfg);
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
    let cell = 8usize;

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
            let glyph_idx = (luma * 9.0).round().clamp(0.0, 9.0) as usize;
            let fg_col = if palette.srgb_u8.len() <= 2 {
                sorted.last().map(|&i| palette.srgb_u8[i]).unwrap_or([255, 255, 255])
            } else {
                palette.nearest_color(avg).0
            };

            let glyph = &ASCII_8X8[glyph_idx];
            for dy in 0..cell {
                let y = by + dy;
                if y >= h as usize { continue; }
                let row_bits = glyph[dy];
                for dx in 0..cell {
                    let x = bx + dx;
                    if x >= w as usize { continue; }
                    let bit = (row_bits >> (7 - dx)) & 1;
                    let col = if bit != 0 { fg_col } else { bg_col };
                    let o = (y * w as usize + x) * 4;
                    out[o] = col[0];
                    out[o + 1] = col[1];
                    out[o + 2] = col[2];
                    out[o + 3] = 255;
                }
            }
            bx += cell;
        }
        by += cell;
    }

    out
}
