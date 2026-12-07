// SPDX-License-Identifier: GPL-3.0-or-later
//! Correlated Electronic Static — 10 distinct mathematical noise/interference synthesis modes
//! (`G-007`, §10.1, `GLT-029`).

use rayon::prelude::*;

use super::{
    hash32, mix_hash, parse_hex_srgb_linear, sample_palette_linear, scale_ref_px, signed_f32,
    unit_f32, GlitchFrame, GlitchModuleInstance,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StaticMode {
    White,
    Impulse,
    Scanline,
    VerticalColumn,
    Block,
    BandLimited,
    Gabor,
    ClusteredSpeckle,
    RasterInterference,
    ResidualElectronic,
}

impl StaticMode {
    fn from_str(s: &str) -> Self {
        match s {
            "white" => Self::White,
            "impulse" => Self::Impulse,
            "scanline" => Self::Scanline,
            "vertical_column" | "vertical" | "column" => Self::VerticalColumn,
            "block" => Self::Block,
            "band_limited" | "bandlimited" => Self::BandLimited,
            "gabor" | "anisotropic" => Self::Gabor,
            "raster_interference" | "raster" => Self::RasterInterference,
            "residual_electronic" | "residual" => Self::ResidualElectronic,
            _ => Self::ClusteredSpeckle,
        }
    }
}

#[inline]
fn to_out_px(module: &GlitchModuleInstance, v: f32, out_h: u32, ref_h: u32) -> f32 {
    match module.str_param("size_units", "reference_px") {
        "absolute_px" | "px" | "output_px" => v,
        "normalized" | "uv" => v * out_h.max(1) as f32,
        _ => scale_ref_px(v, out_h, ref_h),
    }
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let span = (edge1 - edge0).max(1e-6);
    let t = ((x - edge0) / span).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Smooth 2D Hermite-interpolated lattice value noise in `[0, 1]`.
#[inline]
fn value_noise_2d(fx: f32, fy: f32, seed: u32) -> f32 {
    let x0 = fx.floor() as i32;
    let y0 = fy.floor() as i32;
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let ux = tx * tx * (3.0 - 2.0 * tx);
    let uy = ty * ty * (3.0 - 2.0 * ty);

    let v00 = unit_f32(mix_hash(&[seed, x0 as u32, y0 as u32, 0x564E_0001]));
    let v10 = unit_f32(mix_hash(&[seed, (x0 + 1) as u32, y0 as u32, 0x564E_0001]));
    let v01 = unit_f32(mix_hash(&[seed, x0 as u32, (y0 + 1) as u32, 0x564E_0001]));
    let v11 = unit_f32(mix_hash(&[seed, (x0 + 1) as u32, (y0 + 1) as u32, 0x564E_0001]));

    let top = v00 + (v10 - v00) * ux;
    let bot = v01 + (v11 - v01) * ux;
    top + (bot - top) * uy
}

/// Two-octave fractional Brownian motion in `[0, 1]` for low-frequency density field `D(p, t)`.
#[inline]
fn fbm2(fx: f32, fy: f32, seed: u32) -> f32 {
    let n1 = value_noise_2d(fx, fy, seed);
    let n2 = value_noise_2d(fx * 2.03 + 17.1, fy * 2.03 - 9.7, mix_hash(&[seed, 2]));
    n1 * 0.67 + n2 * 0.33
}

/// Oriented anisotropic low-frequency density field `D(p, t)` in `[0, 1]`.
#[inline]
fn eval_density_field(
    px: f32,
    py: f32,
    cos_t: f32,
    sin_t: f32,
    coarse_px: f32,
    anisotropy: f32,
    correlation: f32,
    seed: u32,
) -> (f32, f32) {
    let along = px * cos_t + py * sin_t;
    let across = -px * sin_t + py * cos_t;
    let stretch = 1.0 + anisotropy * 5.5;
    let squeeze = 1.0 / (1.0 + anisotropy * 1.35);
    let u = along / (coarse_px * stretch).max(1.0);
    let v = across / (coarse_px * squeeze).max(1.0);
    let raw = fbm2(u, v, seed);
    let shaped = smoothstep(0.22, 0.78, raw);
    let d = 1.0 * (1.0 - correlation) + shaped * correlation;
    (d.clamp(0.0, 1.0), raw)
}

/// Separable parallel O(W*H) 2D box blur with clamp boundary, used to construct true band-limited noise.
fn box_blur_2d(src: &[f32], w: usize, h: usize, rx: usize, ry: usize) -> Vec<f32> {
    let n = w * h;
    if n == 0 || (rx == 0 && ry == 0) {
        return src.to_vec();
    }

    // Horizontal pass (parallel per row)
    let mut tmp = vec![0.0f32; n];
    if rx == 0 {
        tmp.copy_from_slice(src);
    } else {
        let win_x = (2 * rx + 1) as f32;
        let inv_x = 1.0 / win_x;
        tmp.par_chunks_exact_mut(w)
            .zip(src.par_chunks_exact(w))
            .for_each(|(dst_row, src_row)| {
                let mut sum = 0.0f32;
                for k in -(rx as isize)..=(rx as isize) {
                    let cx = k.clamp(0, w as isize - 1) as usize;
                    sum += src_row[cx];
                }
                for x in 0..w {
                    dst_row[x] = sum * inv_x;
                    let rem = (x as isize - rx as isize).clamp(0, w as isize - 1) as usize;
                    let add = (x as isize + rx as isize + 1).clamp(0, w as isize - 1) as usize;
                    sum += src_row[add] - src_row[rem];
                }
            });
    }

    // Vertical pass (row-major cache-friendly parallel sliding bands)
    if ry == 0 {
        return tmp;
    }
    let mut out = vec![0.0f32; n];
    let win_y = (2 * ry + 1) as f32;
    let inv_y = 1.0 / win_y;
    let band_h = h.div_ceil(16).max(1);
    out.par_chunks_mut(band_h * w)
        .enumerate()
        .for_each(|(bi, out_band)| {
            let y0 = bi * band_h;
            let bh = out_band.len() / w;
            let mut col_sum = vec![0.0f32; w];
            for k in -(ry as isize)..=(ry as isize) {
                let cy = (y0 as isize + k).clamp(0, h as isize - 1) as usize;
                let trow = &tmp[cy * w..(cy + 1) * w];
                for x in 0..w {
                    col_sum[x] += trow[x];
                }
            }
            for ly in 0..bh {
                let y = y0 + ly;
                let orow = &mut out_band[ly * w..(ly + 1) * w];
                for x in 0..w {
                    orow[x] = col_sum[x] * inv_y;
                }
                if ly + 1 < bh {
                    let rem = (y as isize - ry as isize).clamp(0, h as isize - 1) as usize;
                    let add = (y as isize + ry as isize + 1).clamp(0, h as isize - 1) as usize;
                    let rrow = &tmp[rem * w..(rem + 1) * w];
                    let arow = &tmp[add * w..(add + 1) * w];
                    for x in 0..w {
                        col_sum[x] += arow[x] - rrow[x];
                    }
                }
            }
        });
    out
}

/// Evaluate true band-limited (band-pass) anisotropic noise plane in `[-1, 1]` (§10.1).
fn build_band_limited_plane(
    w: u32,
    h: u32,
    seed: u32,
    fine_px: f32,
    coarse_px: f32,
    anisotropy: f32,
    direction_deg: f32,
) -> Vec<f32> {
    let wu = w as usize;
    let hu = h as usize;
    let n = wu * hu;
    let mut raw = vec![0.0f32; n];
    raw.par_chunks_mut(wu).enumerate().for_each(|(y, row)| {
        for x in 0..wu {
            row[x] = signed_f32(mix_hash(&[seed, x as u32, y as u32, 0x424C_5257]));
        }
    });

    // Align X/Y filter radii with dominant direction and anisotropy
    let rad = direction_deg.to_radians();
    let horiz_bias = rad.cos().abs();
    let vert_bias = rad.sin().abs();
    let stretch_x = 1.0 + anisotropy * (2.5 * horiz_bias);
    let stretch_y = 1.0 + anisotropy * (2.5 * vert_bias);

    let r_fine_x = (fine_px * stretch_x).round().clamp(1.0, 12.0) as usize;
    let r_fine_y = (fine_px * stretch_y).round().clamp(1.0, 12.0) as usize;
    let r_coarse_x = ((coarse_px * 0.35 * stretch_x).round() as usize).clamp(r_fine_x + 1, 24);
    let r_coarse_y = ((coarse_px * 0.35 * stretch_y).round() as usize).clamp(r_fine_y + 1, 24);

    let lp_hi = box_blur_2d(&raw, wu, hu, r_fine_x, r_fine_y);
    let lp_lo = box_blur_2d(&raw, wu, hu, r_coarse_x, r_coarse_y);

    // Variance normalization (box blur of white noise scales std by 1/sqrt(area))
    let area_hi = ((2 * r_fine_x + 1) * (2 * r_fine_y + 1)) as f32;
    let norm = area_hi.sqrt().min(8.0);
    let mut band = vec![0.0f32; n];
    for i in 0..n {
        band[i] = ((lp_hi[i] - lp_lo[i]) * norm).clamp(-1.0, 1.0);
    }
    band
}

/// Build sparse discrete `residual_electronic` plane (points, short ticks, micro-streaks, tiny chips) (§10.1).
fn build_residual_electronic_plane(
    w: u32,
    h: u32,
    mod_seed: u32,
    epoch: u32,
    density: f32,
    coarse_px: f32,
    anisotropy: f32,
    direction_deg: f32,
    tail_epochs: u32,
) -> (Vec<f32>, Vec<f32>) {
    let wu = w as usize;
    let hu = h as usize;
    let n = wu * hu;
    let mut val_buf = vec![0.0f32; n];
    let mut pal_buf = vec![0.5f32; n];

    let wf = w as f32;
    let hf = h as f32;
    let prefer_vert = direction_deg.to_radians().sin().abs() > 0.5;
    let n_marks = ((density * 360.0).round() as u32).clamp(4, 512);
    let max_k = tail_epochs.min(10);

    for k in 0..=max_k {
        let ep = epoch.wrapping_sub(k);
        let decay = if k == 0 {
            1.0f32
        } else {
            (-(k as f32) / (tail_epochs as f32 * 0.45).max(1.0)).exp()
        };
        if decay < 0.05 {
            break;
        }
        let ep_seed = mix_hash(&[mod_seed, ep, 0x5245_5345]);

        // 4 spatial clusters so residual marks are sparse and grouped rather than uniform haze
        let mut clusters = [(0.5f32, 0.5f32); 4];
        for ci in 0..4 {
            clusters[ci] = (
                unit_f32(mix_hash(&[ep_seed, ci as u32, 1])),
                unit_f32(mix_hash(&[ep_seed, ci as u32, 2])),
            );
        }

        for mi in 0..n_marks {
            let mseed = mix_hash(&[ep_seed, mi, 0x4D41_524B]);
            let cl = clusters[(mi as usize) & 3];
            let jx = signed_f32(mix_hash(&[mseed, 1])) * 0.28;
            let jy = signed_f32(mix_hash(&[mseed, 2])) * 0.28;
            let cx = ((cl.0 + jx).clamp(0.0, 0.9999) * wf) as i32;
            let cy = ((cl.1 + jy).clamp(0.0, 0.9999) * hf) as i32;

            let kind_u = unit_f32(mix_hash(&[mseed, 3]));
            let (mw, mh) = if kind_u < 0.40 {
                // Bright point (1x1..2x2)
                let s = 1 + (hash32(mix_hash(&[mseed, 4])) & 1) as i32;
                (s, s)
            } else if kind_u < 0.78 {
                // Short thin tick / micro-streak oriented by direction & anisotropy
                let len = (3.0 + unit_f32(mix_hash(&[mseed, 5])) * coarse_px * (0.4 + 0.8 * anisotropy))
                    .round()
                    .clamp(2.0, 96.0) as i32;
                let th = 1 + (hash32(mix_hash(&[mseed, 6])) % 2) as i32;
                let is_vert = if prefer_vert {
                    unit_f32(mix_hash(&[mseed, 7])) < 0.75
                } else {
                    unit_f32(mix_hash(&[mseed, 7])) < 0.25
                };
                if is_vert { (th, len) } else { (len, th) }
            } else {
                // Tiny electronic data chip (2x2..6x4)
                let cw = 2 + (hash32(mix_hash(&[mseed, 8])) % 5) as i32;
                let ch = 2 + (hash32(mix_hash(&[mseed, 9])) % 3) as i32;
                (cw, ch)
            };

            let strength = (0.45 + 0.55 * unit_f32(mix_hash(&[mseed, 10]))) * decay;
            let pal_t = unit_f32(mix_hash(&[mseed, 11]));

            let x0 = (cx - mw / 2).clamp(0, w as i32 - 1) as usize;
            let x1 = (cx + (mw - mw / 2)).clamp(1, w as i32) as usize;
            let y0 = (cy - mh / 2).clamp(0, h as i32 - 1) as usize;
            let y1 = (cy + (mh - mh / 2)).clamp(1, h as i32) as usize;

            for y in y0..y1 {
                let row = y * wu;
                for x in x0..x1 {
                    let idx = row + x;
                    if strength > val_buf[idx] {
                        val_buf[idx] = strength;
                        pal_buf[idx] = pal_t;
                    }
                }
            }
        }
    }

    (val_buf, pal_buf)
}

/// Evaluate true oriented anisotropic Gabor noise at `(px, py)` in `[-1, 1]` (§10.1).
#[inline]
fn eval_gabor_sample(
    px: f32,
    py: f32,
    cell_sz: f32,
    fine_px: f32,
    theta: f32,
    anisotropy: f32,
    seed: u32,
) -> f32 {
    let cs = cell_sz.max(4.0);
    let gx = (px / cs).floor() as i32;
    let gy = (py / cs).floor() as i32;

    let sigma_along = (cs * 0.45 * (0.7 + anisotropy * 1.1)).max(1.5);
    let sigma_across = (cs * 0.45 / (1.0 + anisotropy * 1.35)).max(1.0);
    let inv_2sa2 = 0.5 / (sigma_along * sigma_along);
    let inv_2sc2 = 0.5 / (sigma_across * sigma_across);
    let freq0 = 1.0 / (fine_px * 2.6).max(2.0);
    let ang_spread = (1.0 - anisotropy) * std::f32::consts::FRAC_PI_2;

    let mut sum = 0.0f32;
    const KERNELS_PER_CELL: u32 = 3;

    for dy in -1..=1 {
        for dx in -1..=1 {
            let cx = gx + dx;
            let cy = gy + dy;
            let cseed = mix_hash(&[seed, cx as u32, cy as u32, 0x4741_424F]);
            for k in 0..KERNELS_PER_CELL {
                let kseed = mix_hash(&[cseed, k]);
                let kx = (cx as f32 + unit_f32(mix_hash(&[kseed, 1]))) * cs;
                let ky = (cy as f32 + unit_f32(mix_hash(&[kseed, 2]))) * cs;
                let rx = px - kx;
                let ry = py - ky;
                if rx * rx + ry * ry > (cs * 1.8) * (cs * 1.8) {
                    continue;
                }
                let ang = theta + signed_f32(mix_hash(&[kseed, 3])) * ang_spread;
                let (sa, ca) = ang.sin_cos();
                let u = rx * ca + ry * sa;
                let v = -rx * sa + ry * ca;
                let env = (-(u * u * inv_2sa2 + v * v * inv_2sc2)).exp();
                let phase = unit_f32(mix_hash(&[kseed, 4])) * std::f32::consts::TAU;
                let f = freq0 * (0.85 + 0.30 * unit_f32(mix_hash(&[kseed, 5])));
                sum += env * (std::f32::consts::TAU * f * v + phase).cos();
            }
        }
    }

    (sum * 0.42).clamp(-1.0, 1.0)
}

/// Apply Correlated Electronic Static across all 10 mathematical synthesis modes (`G-007`, §10.1, `GLT-029`).
pub fn apply_static(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    clock_f: i64,
    ref_h: u32,
) {
    let _ = clock_f; // Spatial layout is strictly driven by `(mod_seed, epoch)` for exact `GLT-029` hold stability!

    let w = frame.width;
    let h = frame.height;
    let n_px = (w as usize).saturating_mul(h as usize);
    if w == 0 || h == 0 || frame.rgba.len() < n_px {
        return;
    }

    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    let density = module.param("density", 0.10).clamp(0.0, 1.0);
    let amplitude = module.param("amplitude", 0.20).clamp(0.0, 8.0);
    if amount <= 0.0 || density <= 0.0 || amplitude <= 0.0 {
        return;
    }

    let mode = StaticMode::from_str(module.str_param("mode", "clustered_speckle"));
    let placement = module.str_param("placement", "overlay");
    let alpha_policy = module.str_param("alpha_policy", "respect_source_alpha");
    let gen_cov = alpha_policy == "generate_coverage";

    let coarse_px = to_out_px(module, module.param("coarse_scale", 32.0).clamp(1.0, 1024.0), h, ref_h).max(1.0);
    let fine_px = to_out_px(module, module.param("fine_scale", 1.0).clamp(0.5, 64.0), h, ref_h).max(0.5);
    let correlation = module.param("correlation", 0.60).clamp(0.0, 1.0);
    let anisotropy = module.param("anisotropy", 0.70).clamp(0.0, 1.0);
    let direction_deg = module.param("direction_deg", 90.0);
    let channel_corr = module.param("channel_corr", 0.80).clamp(0.0, 1.0);
    let impulse_tail = module.param("impulse_tail", 0.0).clamp(0.0, 30.0);
    let tail_epochs = impulse_tail.round() as u32;

    let mut use_dmg = module.param("use_damage_mask", 0.0).clamp(0.0, 1.0);
    if placement == "inside_injection" {
        use_dmg = 1.0;
    }

    let palette_lin: Vec<[f32; 3]> = if module.palette_srgb.is_empty() {
        vec![
            parse_hex_srgb_linear("#FFFFFF"),
            parse_hex_srgb_linear("#3BF0FF"),
            parse_hex_srgb_linear("#7B5CFF"),
        ]
    } else {
        module
            .palette_srgb
            .iter()
            .map(|hex| parse_hex_srgb_linear(hex))
            .collect()
    };

    let theta = direction_deg.to_radians();
    let (sin_t, cos_t) = theta.sin_cos();

    // Normalized variance factor for linear blending of correlated vs independent terms (§10.1)
    let corr_norm = (correlation * correlation + (1.0 - correlation) * (1.0 - correlation))
        .sqrt()
        .max(1e-4);
    let ch_norm = (channel_corr * channel_corr + (1.0 - channel_corr) * (1.0 - channel_corr))
        .sqrt()
        .max(1e-4);

    let ep_seed = mix_hash(&[mod_seed, epoch, 0x5354_4154]);
    let dens_seed = mix_hash(&[ep_seed, 0x4445_4E53]);

    // Precompute full-frame modes that need spatial filtering or discrete mark rasterization
    let band_limited_plane = if mode == StaticMode::BandLimited {
        Some(build_band_limited_plane(
            w,
            h,
            ep_seed,
            fine_px,
            coarse_px,
            anisotropy,
            direction_deg,
        ))
    } else {
        None
    };

    let residual_planes = if mode == StaticMode::ResidualElectronic {
        Some(build_residual_electronic_plane(
            w,
            h,
            mod_seed,
            epoch,
            density,
            coarse_px,
            anisotropy,
            direction_deg,
            tail_epochs,
        ))
    } else {
        None
    };

    // Precompute scanline / column metadata once per axis for exact correlated line/column modes
    let row_step = fine_px.max(1.0);
    let n_rows_q = ((h as f32 / row_step).ceil() as usize).max(1);
    let mut scanline_vals = Vec::new();
    let mut scanline_active = Vec::new();
    if mode == StaticMode::Scanline {
        scanline_vals.resize(n_rows_q, 0.0f32);
        scanline_active.resize(n_rows_q, false);
        for r in 0..n_rows_q {
            let py = (r as f32 + 0.5) * row_step;
            let (d_row, _) = eval_density_field(w as f32 * 0.5, py, cos_t, sin_t, coarse_px, anisotropy, correlation, dens_seed);
            let h_sel = unit_f32(mix_hash(&[ep_seed, r as u32, 0x5343_4C31]));
            scanline_active[r] = h_sel < (density * (0.35 + 1.35 * d_row)).clamp(0.0, 1.0);
            scanline_vals[r] = signed_f32(mix_hash(&[ep_seed, r as u32, 0x5343_4C32]));
        }
    }

    let n_cols_q = ((w as f32 / row_step).ceil() as usize).max(1);
    let mut col_meta: Vec<(bool, f32, f32, f32)> = Vec::new();
    if mode == StaticMode::VerticalColumn {
        col_meta.resize(n_cols_q, (false, 0.0, 0.0, 0.0));
        let hf = h as f32;
        for c in 0..n_cols_q {
            let px = (c as f32 + 0.5) * row_step;
            let (d_col, _) = eval_density_field(px, hf * 0.5, cos_t, sin_t, coarse_px, anisotropy, correlation, dens_seed);
            let h_sel = unit_f32(mix_hash(&[ep_seed, c as u32, 0x5643_4F31]));
            let active = h_sel < (density * (0.35 + 1.35 * d_col)).clamp(0.0, 1.0);
            let seg_center = unit_f32(mix_hash(&[ep_seed, c as u32, 0x5643_4F32])) * hf;
            let seg_half = (coarse_px * (0.6 + 2.4 * anisotropy) * (0.4 + 0.9 * unit_f32(mix_hash(&[ep_seed, c as u32, 0x5643_4F33]))))
                .max(2.0);
            let val = signed_f32(mix_hash(&[ep_seed, c as u32, 0x5643_4F34]));
            col_meta[c] = (active, seg_center, seg_half, val);
        }
    }

    // Parallel in-place per-pixel synthesis + composite (eliminates 33 MB `out_static` + serial loop!)
    let w_usize = w as usize;
    let bl_ref = band_limited_plane.as_deref();
    let res_ref = residual_planes.as_ref();

    let blk_w = (coarse_px * (0.65 + 0.85 * anisotropy)).max(2.0);
    let blk_h = (coarse_px / (1.0 + 0.65 * anisotropy)).max(2.0);
    let sub_sz = (fine_px * 2.0).max(1.0);
    let p1 = (fine_px * 4.0).max(2.0);
    let p2 = (fine_px * 5.3 + coarse_px * 0.12).max(2.5);
    let theta2 = theta + (18.0 + 35.0 * (1.0 - anisotropy)).to_radians();
    let (sin_t2, cos_t2) = theta2.sin_cos();

    frame.rgba[..n_px]
        .par_chunks_exact_mut(w_usize)
        .zip(frame.emission[..n_px].par_chunks_exact_mut(w_usize))
        .zip(frame.signal[..n_px].par_chunks_exact_mut(w_usize))
        .zip(frame.damage_mask[..n_px].par_chunks_exact_mut(w_usize))
        .enumerate()
        .for_each(|(y_u, (((rgba_row, em_row), sig_row), dmg_row))| {
            let y = y_u as u32;
            let py = y as f32 + 0.5;
            let row_off = y_u * w_usize;
            let rq = ((y as f32 / row_step).floor() as usize).min(n_rows_q - 1);

            for x in 0..w {
                let xu = x as usize;
                let idx = row_off + xu;
                let src_a = rgba_row[xu][3].clamp(0.0, 1.0);
                let alpha_gate = if gen_cov { 1.0 } else { src_a };
                if alpha_gate <= 1e-5 {
                    continue;
                }

                let dmg_gate = if use_dmg > 1e-4 {
                    let dm = dmg_row[xu].clamp(0.0, 1.0);
                    1.0 * (1.0 - use_dmg) + dm * use_dmg
                } else {
                    1.0
                };
                if dmg_gate <= 1e-5 {
                    continue;
                }

                let px = x as f32 + 0.5;
                let (d_field, d_raw) = eval_density_field(
                    px,
                    py,
                    cos_t,
                    sin_t,
                    coarse_px,
                    anisotropy,
                    correlation,
                    dens_seed,
                );

                let gx = (px / fine_px).floor() as i32;
                let gy = (py / fine_px).floor() as i32;

                // Evaluate mode-specific `(signed_or_pos_carrier, active_cov, palette_t)`
                let (mut carrier_n, mut cov, mut pal_t) = match mode {
                    StaticMode::White => {
                        let p_hit = (density * (0.4 + 1.2 * d_field)).clamp(0.0, 1.0);
                        let h_sel = unit_f32(mix_hash(&[ep_seed, gx as u32, gy as u32, 0x5748_3031]));
                        if h_sel < p_hit {
                            let n_w = signed_f32(mix_hash(&[ep_seed, gx as u32, gy as u32, 0x5748_3032]));
                            let pt = unit_f32(mix_hash(&[ep_seed, gx as u32, gy as u32, 0x5748_3033]));
                            (n_w, 1.0, pt)
                        } else {
                            (0.0, 0.0, 0.5)
                        }
                    }
                    StaticMode::Impulse => {
                        // Sparse Bernoulli spikes with heavy-tailed amplitudes + optional epoch/spatial tail
                        let max_k = tail_epochs.min(8);
                        let mut best_v = 0.0f32;
                        let mut best_c = 0.0f32;
                        let mut best_pt = 0.5f32;
                        let p_spike = (density * d_field * 0.65).clamp(0.0, 0.95);

                        for k in 0..=max_k {
                            let ep_k = epoch.wrapping_sub(k);
                            let decay = if k == 0 {
                                1.0
                            } else {
                                (-(k as f32) / (tail_epochs as f32 * 0.4).max(1.0)).exp()
                            };
                            if decay < 0.05 {
                                break;
                            }
                            let s_k = mix_hash(&[mod_seed, ep_k, 0x494D_5053]);
                            let h_sel = unit_f32(mix_hash(&[s_k, gx as u32, gy as u32, 1]));
                            if h_sel < p_spike {
                                let mag = unit_f32(mix_hash(&[s_k, gx as u32, gy as u32, 2])).powf(0.35);
                                let sign = if (hash32(mix_hash(&[s_k, gx as u32, gy as u32, 3])) & 3) == 0 {
                                    -0.65
                                } else {
                                    1.0
                                };
                                let v = sign * mag * decay;
                                if v.abs() > best_v.abs() {
                                    best_v = v;
                                    best_c = decay;
                                    best_pt = unit_f32(mix_hash(&[s_k, gx as u32, gy as u32, 4]));
                                }
                            }
                        }

                        // Optional short directional streak tail along `direction_deg` when `impulse_tail > 0`
                        if tail_epochs > 0 && best_c < 0.5 {
                            let streak_len = ((impulse_tail * 0.35).ceil() as i32).clamp(1, 8);
                            for step in 1..=streak_len {
                                let tx = (gx as f32 - cos_t * step as f32).round() as i32;
                                let ty = (gy as f32 - sin_t * step as f32).round() as i32;
                                let s0 = mix_hash(&[mod_seed, epoch, 0x494D_5053]);
                                if unit_f32(mix_hash(&[s0, tx as u32, ty as u32, 1])) < p_spike {
                                    let td = 1.0 - (step as f32 / (streak_len as f32 + 1.0));
                                    let mag = unit_f32(mix_hash(&[s0, tx as u32, ty as u32, 2])).powf(0.35) * td;
                                    if mag > best_v.abs() {
                                        best_v = mag;
                                        best_c = td;
                                        best_pt = unit_f32(mix_hash(&[s0, tx as u32, ty as u32, 4]));
                                    }
                                    break;
                                }
                            }
                        }
                        (best_v, best_c, best_pt)
                    }
                    StaticMode::Scanline => {
                        if scanline_active[rq] {
                            let n_line = scanline_vals[rq];
                            let n_px = signed_f32(mix_hash(&[ep_seed, rq as u32, gx as u32, 0x5343_4C33]));
                            let n_mix = (n_line * correlation + n_px * (1.0 - correlation)) / corr_norm;
                            let seg_gate = smoothstep(0.15, 0.55, d_field);
                            let pt = unit_f32(mix_hash(&[ep_seed, rq as u32, 0x5343_4C34]));
                            (n_mix, seg_gate.max(0.25), pt)
                        } else {
                            (0.0, 0.0, 0.5)
                        }
                    }
                    StaticMode::VerticalColumn => {
                        let cq = ((x as f32 / row_step).floor() as usize).min(n_cols_q - 1);
                        let (active, seg_c, seg_h, col_val) = col_meta[cq];
                        if active && (py - seg_c).abs() <= seg_h {
                            let n_py = signed_f32(mix_hash(&[ep_seed, cq as u32, gy as u32, 0x5643_4F35]));
                            let n_mix = (col_val * correlation + n_py * (1.0 - correlation)) / corr_norm;
                            let edge_t = 1.0 - ((py - seg_c).abs() / seg_h).powf(4.0);
                            let pt = unit_f32(mix_hash(&[ep_seed, cq as u32, 0x5643_4F36]));
                            (n_mix, edge_t.clamp(0.0, 1.0), pt)
                        } else {
                            (0.0, 0.0, 0.5)
                        }
                    }
                    StaticMode::Block => {
                        let bx = (px / blk_w).floor() as i32;
                        let by = (py / blk_h).floor() as i32;
                        let h_sel = unit_f32(mix_hash(&[ep_seed, bx as u32, by as u32, 0x424B_3031]));
                        let p_blk = (density * (0.45 + 1.15 * d_field)).clamp(0.0, 1.0);
                        if h_sel < p_blk {
                            let n_blk = signed_f32(mix_hash(&[ep_seed, bx as u32, by as u32, 0x424B_3032]));
                            let sx = (px / sub_sz).floor() as i32;
                            let sy = (py / sub_sz).floor() as i32;
                            let n_sub = signed_f32(mix_hash(&[ep_seed, sx as u32, sy as u32, 0x424B_3033]));
                            let n_mix = (n_blk * correlation + n_sub * (1.0 - correlation)) / corr_norm;
                            let pt = unit_f32(mix_hash(&[ep_seed, bx as u32, by as u32, 0x424B_3034]));
                            (n_mix, 1.0, pt)
                        } else {
                            (0.0, 0.0, 0.5)
                        }
                    }
                    StaticMode::BandLimited => {
                        let v_bl: f32 = bl_ref.map(|b| b[idx]).unwrap_or(0.0);
                        let gate = (density * (0.35 + 1.35 * d_field)).clamp(0.0, 1.0);
                        let pt = (0.5f32 + 0.5f32 * v_bl).clamp(0.0, 1.0);
                        (v_bl, gate, pt)
                    }
                    StaticMode::Gabor => {
                        let g_val = eval_gabor_sample(px, py, coarse_px, fine_px, theta, anisotropy, ep_seed);
                        let gate = (density * (0.35 + 1.35 * d_field)).clamp(0.0, 1.0);
                        let pt = (0.5 + 0.5 * g_val).clamp(0.0, 1.0);
                        (g_val, gate, pt)
                    }
                    StaticMode::ClusteredSpeckle => {
                        // Low-frequency clustered density field `D(p,t)` gates high-frequency impulses (§10.1)
                        let shaped_d = d_field.powf(1.0 + 2.0 * correlation);
                        let p_px = (density * shaped_d * 2.4).clamp(0.0, 1.0);
                        let h_sel = unit_f32(mix_hash(&[ep_seed, gx as u32, gy as u32, 0x4353_3031]));
                        if h_sel < p_px {
                            let mag = 0.35 + 0.65 * unit_f32(mix_hash(&[ep_seed, gx as u32, gy as u32, 0x4353_3032]));
                            let sign = if (hash32(mix_hash(&[ep_seed, gx as u32, gy as u32, 0x4353_3033])) & 7) == 0 {
                                -0.55
                            } else {
                                1.0
                            };
                            let pt = (d_raw * 0.6 + unit_f32(mix_hash(&[ep_seed, gx as u32, gy as u32, 0x4353_3034])) * 0.4)
                                .clamp(0.0, 1.0);
                            (sign * mag, 1.0, pt)
                        } else {
                            (0.0, 0.0, 0.5)
                        }
                    }
                    StaticMode::RasterInterference => {
                        // Dual interfering RF/Moire carrier grids modulated by noise along coordinates
                        let c1 = px * cos_t + py * sin_t;
                        let c2 = px * cos_t2 + py * sin_t2;
                        let ph1 = std::f32::consts::TAU * (c1 / p1 + 0.42 * d_raw);
                        let ph2 = std::f32::consts::TAU * (c2 / p2 - 0.31 * d_raw);
                        let beat = ph1.sin() * ph2.cos();
                        let jitter = signed_f32(mix_hash(&[ep_seed, gx as u32, gy as u32, 0x5249_3031]));
                        let n_mix = (beat * (0.45 + 0.55 * correlation) + jitter * 0.35 * (1.0 - correlation))
                            .clamp(-1.0, 1.0);
                        let gate = (density * (0.45 + 1.10 * d_field)).clamp(0.0, 1.0);
                        let pt = (0.5 + 0.5 * beat).clamp(0.0, 1.0);
                        (n_mix, gate, pt)
                    }
                    StaticMode::ResidualElectronic => {
                        if let Some((vbuf, pbuf)) = res_ref {
                            let rv = vbuf[idx];
                            if rv > 1e-4 {
                                (rv, rv.clamp(0.0, 1.0), pbuf[idx])
                            } else {
                                (0.0, 0.0, 0.5)
                            }
                        } else {
                            (0.0, 0.0, 0.5)
                        }
                    }
                };

                // Optional epoch-persistence trail for non-impulse/non-residual modes when `impulse_tail > 0`
                if tail_epochs > 0
                    && !matches!(mode, StaticMode::Impulse | StaticMode::ResidualElectronic)
                    && cov < 0.05
                {
                    let prev_ep = epoch.wrapping_sub(1);
                    let prev_s = mix_hash(&[mod_seed, prev_ep, 0x5441_494C]);
                    if unit_f32(mix_hash(&[prev_s, gx as u32, gy as u32, 1])) < density * d_field * 0.35 {
                        carrier_n = signed_f32(mix_hash(&[prev_s, gx as u32, gy as u32, 2])) * 0.45;
                        cov = 0.45;
                        pal_t = unit_f32(mix_hash(&[prev_s, gx as u32, gy as u32, 3]));
                    }
                }

                if cov <= 1e-5 || carrier_n.abs() <= 1e-6 {
                    continue;
                }

                // Channel correlation & palette mapping (§10.1)
                let swatch = sample_palette_linear(&palette_lin, pal_t);
                let nr = signed_f32(mix_hash(&[ep_seed, gx as u32, gy as u32, 0x4348_0001]));
                let ng = signed_f32(mix_hash(&[ep_seed, gx as u32, gy as u32, 0x4348_0002]));
                let nb = signed_f32(mix_hash(&[ep_seed, gx as u32, gy as u32, 0x4348_0003]));

                let scale = amplitude * amount * cov * alpha_gate * dmg_gate;
                let cr = ((carrier_n * channel_corr + nr * (1.0 - channel_corr)) / ch_norm) * swatch[0] * scale;
                let cg = ((carrier_n * channel_corr + ng * (1.0 - channel_corr)) / ch_norm) * swatch[1] * scale;
                let cb = ((carrier_n * channel_corr + nb * (1.0 - channel_corr)) / ch_norm) * swatch[2] * scale;

                let eff_cov = (cov * amount * alpha_gate * dmg_gate).clamp(0.0, 1.0);
                if eff_cov <= 1e-6 {
                    continue;
                }

                let st_rgb = [cr, cg, cb];
                let pos_sig = [st_rgb[0].max(0.0), st_rgb[1].max(0.0), st_rgb[2].max(0.0)];
                sig_row[xu][0] += pos_sig[0];
                sig_row[xu][1] += pos_sig[1];
                sig_row[xu][2] += pos_sig[2];
                dmg_row[xu] = dmg_row[xu].max(eff_cov).clamp(0.0, 1.0);

                match placement {
                    "separate_emission" => {
                        em_row[xu][0] = (em_row[xu][0] + pos_sig[0]).min(64.0);
                        em_row[xu][1] = (em_row[xu][1] + pos_sig[1]).min(64.0);
                        em_row[xu][2] = (em_row[xu][2] + pos_sig[2]).min(64.0);
                    }
                    "replace" => {
                        let inv_c = 1.0 - eff_cov;
                        for ch in 0..3 {
                            let sdr = pos_sig[ch].min(eff_cov);
                            let hdr = (pos_sig[ch] - sdr).max(0.0);
                            rgba_row[xu][ch] = rgba_row[xu][ch] * inv_c + sdr;
                            em_row[xu][ch] = (em_row[xu][ch] * inv_c + hdr).min(64.0);
                        }
                        if gen_cov {
                            rgba_row[xu][3] = (rgba_row[xu][3] * inv_c + eff_cov).clamp(0.0, 1.0);
                        }
                    }
                    _ => {
                        for ch in 0..3 {
                            let v = (rgba_row[xu][ch] + st_rgb[ch]).max(0.0);
                            if v > 1.0 && rgba_row[xu][ch] <= 1.0 {
                                rgba_row[xu][ch] = 1.0;
                                em_row[xu][ch] = (em_row[xu][ch] + (v - 1.0)).min(64.0);
                            } else {
                                rgba_row[xu][ch] = v;
                            }
                        }
                        if gen_cov {
                            let peak = pos_sig[0].max(pos_sig[1]).max(pos_sig[2]).min(1.0);
                            rgba_row[xu][3] = rgba_row[xu][3]
                                .max(eff_cov.min(peak.max(eff_cov * 0.5)))
                                .clamp(0.0, 1.0);
                        }
                    }
                }
            }
        });
}
