// SPDX-License-Identifier: GPL-3.0-or-later
//! Mathematical & Signal-Domain Damage Modules (`G-020`, `G-021`, §13, `GLT-033..036`):
//! 1. `apply_compression` — Orthonormal 2-D DCT-II block damage (`N in {4,8,16,32}`, RGB / YCbCr
//!    with 4:4:4, 4:2:2, 4:2:0 chroma subsampling) + Closed-loop causal DPCM predictive corruption
//!    with deliberate predictor mismatch & row-reset boundaries.
//! 2. `apply_bit_damage` — Explicit integer bit-plane corruption (`8`/`10`/`16`-bit wide `u32`
//!    ops, validated shift counts, HDR clamp/scale_peak/preserve_residual, spatial & temporal
//!    bit-plane displacement, exact zero-mask bypass with zero float-to-int roundtrip).
//! 3. `apply_spectral_damage` — 2-D FFT frequency-domain corruption (reuses `gpu_fft` / `dsp`),
//!    strict Hermitian conjugate symmetry & real DC/Nyquist preservation, full-frame and
//!    normalized Hann/Rect overlap-add windowing, exact neutral roundtrip & zero-amount bypass.

use std::collections::HashMap;

use rayon::prelude::*;

use crate::dsp::{dct2_basis, enforce_hermitian_symmetry, fft_1d, C64};
use crate::gpu_fft::fft_2d_gpu_or_cpu;

use super::{
    hash32, mix_hash, parse_edge, resolve_coord, unit_f32, GlitchFrame, GlitchModuleInstance,
};

// Rec.709 linear RGB <-> YCbCr exact algebraic pair (invertible to machine epsilon in f64)
const KR: f64 = 0.2126;
const KG: f64 = 0.7152;
const KB: f64 = 0.0722;

#[inline]
fn rgb_to_ycbcr(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let y = KR * r + KG * g + KB * b;
    let cb = (b - y) / (2.0 * (1.0 - KB));
    let cr = (r - y) / (2.0 * (1.0 - KR));
    (y, cb, cr)
}

#[inline]
fn ycbcr_to_rgb(y: f64, cb: f64, cr: f64) -> (f64, f64, f64) {
    let r = y + 2.0 * (1.0 - KR) * cr;
    let b = y + 2.0 * (1.0 - KB) * cb;
    let g = (y - KR * r - KB * b) / KG;
    (r, g, b)
}

#[inline]
fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

fn build_zigzag_tables(n: usize) -> (Vec<usize>, Vec<usize>) {
    let total = n * n;
    let mut zigzag_to_raster = Vec::with_capacity(total);
    for diag in 0..(2 * n - 1) {
        let start = diag.saturating_sub(n - 1);
        let end = diag.min(n - 1);
        if diag % 2 == 0 {
            for lx in start..=end {
                let ly = diag - lx;
                zigzag_to_raster.push(ly * n + lx);
            }
        } else {
            for ly in start..=end {
                let lx = diag - ly;
                zigzag_to_raster.push(ly * n + lx);
            }
        }
    }
    let mut raster_to_zigzag = vec![0usize; total];
    for (rank, &ridx) in zigzag_to_raster.iter().enumerate() {
        raster_to_zigzag[ridx] = rank;
    }
    (zigzag_to_raster, raster_to_zigzag)
}

#[inline]
fn paeth_predict(left: f64, up: f64, ul: f64) -> f64 {
    let p = left + up - ul;
    let dl = (p - left).abs();
    let du = (p - up).abs();
    let dul = (p - ul).abs();
    if dl <= du && dl <= dul {
        left
    } else if du <= dul {
        up
    } else {
        ul
    }
}

#[inline]
fn eval_dpcm_predictor(
    pred_kind: &str,
    cur_row: &[f64],
    prev_row: &[f64],
    x: usize,
    is_reset_row: bool,
) -> f64 {
    let left = if x > 0 { cur_row[x - 1] } else { 0.0 };
    if is_reset_row {
        match pred_kind {
            "up" => 0.0,
            // For left & paeth on a reset row (up=0, ul=0 => p=left), left is causal prediction.
            _ => left,
        }
    } else {
        let up = prev_row[x];
        match pred_kind {
            "up" => up,
            "paeth" => {
                if x > 0 {
                    paeth_predict(left, up, prev_row[x - 1])
                } else {
                    up
                }
            }
            _ => left,
        }
    }
}

fn apply_dpcm_compression(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    amount: f32,
    coverage: f32,
) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w == 0 || h == 0 {
        return;
    }

    let mode = module.str_param("mode", "dpcm");
    let enc_pred = match mode {
        "dpcm_left" => "left",
        "dpcm_up" => "up",
        "dpcm_paeth" => "paeth",
        _ => module.str_param("predictor", "left"),
    };
    let recon_pred = module.str_param("recon_predictor", enc_pred);
    let res_gain = module.param("dpcm_residual_gain", 1.0).clamp(-4.0, 8.0) as f64;
    let quant = module.param("dpcm_quant", 0.0).max(0.0) as f64;
    let reset_rows = module.param("dpcm_reset_rows", 16.0).round().max(0.0) as usize;

    let is_neutral = enc_pred == recon_pred && (res_gain - 1.0).abs() <= 1e-6 && quant <= 1e-7;

    // Determine active rows according to coverage (neutral or full coverage runs everywhere;
    // partial coverage deterministically selects row bands with guaranteed >=1 band if coverage > 0).
    let mut row_active = vec![true; h];
    if !is_neutral && coverage < 0.9999 {
        let band_h = if reset_rows > 0 && reset_rows < h {
            reset_rows
        } else {
            (h / 8).max(1)
        };
        let n_bands = h.div_ceil(band_h);
        let mut band_order: Vec<(f32, usize)> = (0..n_bands)
            .map(|b| {
                (
                    unit_f32(mix_hash(&[mod_seed, epoch, b as u32, 0x4450_434D])),
                    b,
                )
            })
            .collect();
        band_order.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let keep = ((coverage * n_bands as f32).ceil() as usize).clamp(1, n_bands);
        let mut active_band = vec![false; n_bands];
        for &(_, bi) in band_order.iter().take(keep) {
            active_band[bi] = true;
        }
        for y in 0..h {
            row_active[y] = active_band[y / band_h];
        }
    }

    let orig = frame.rgba.clone();
    let ch_planes: Vec<Vec<f32>> = (0..3usize)
        .into_par_iter()
        .map(|ch| {
            let mut out_ch = vec![0.0f32; w * h];
            let mut enc_prev = vec![0.0f64; w];
            let mut enc_cur = vec![0.0f64; w];
            let mut dec_prev = vec![0.0f64; w];
            let mut dec_cur = vec![0.0f64; w];

            for y in 0..h {
                let is_reset = y == 0
                    || (reset_rows > 0 && y % reset_rows == 0)
                    || (y > 0 && !row_active[y - 1]);
                let row = y * w;

                if !row_active[y] {
                    for x in 0..w {
                        let v = orig[row + x][ch] as f64;
                        enc_cur[x] = v;
                        dec_cur[x] = v;
                        out_ch[row + x] = v as f32;
                    }
                } else {
                    for x in 0..w {
                        let src_v = orig[row + x][ch] as f64;
                        let pe = eval_dpcm_predictor(enc_pred, &enc_cur, &enc_prev, x, is_reset);
                        let raw_res = src_v - pe;
                        let q_res = if quant > 1e-7 {
                            (raw_res / quant).round() * quant
                        } else {
                            raw_res
                        };
                        let cor_res = q_res * res_gain;

                        let enc_v = pe + q_res;
                        enc_cur[x] = if is_neutral {
                            enc_v
                        } else {
                            enc_v.clamp(-16.0, 64.0)
                        };

                        let pd = eval_dpcm_predictor(recon_pred, &dec_cur, &dec_prev, x, is_reset);
                        let dec_v = pd + cor_res;
                        let dec_safe = if is_neutral {
                            dec_v
                        } else {
                            dec_v.clamp(-16.0, 64.0)
                        };
                        dec_cur[x] = dec_safe;

                        out_ch[row + x] = if is_neutral {
                            dec_safe as f32
                        } else {
                            dec_safe.max(0.0) as f32
                        };
                    }
                }
                std::mem::swap(&mut enc_prev, &mut enc_cur);
                std::mem::swap(&mut dec_prev, &mut dec_cur);
            }
            out_ch
        })
        .collect();

    let (ch0, ch1, ch2) = (&ch_planes[0], &ch_planes[1], &ch_planes[2]);
    frame
        .rgba
        .par_chunks_exact_mut(w)
        .zip(frame.damage_mask.par_chunks_exact_mut(w))
        .enumerate()
        .for_each(|(y, (rgba_row, dmg_row))| {
            if !row_active[y] {
                return;
            }
            let row = y * w;
            for x in 0..w {
                let i = row + x;
                let o = orig[i];
                let r = finite_or(ch0[i], o[0]);
                let g = finite_or(ch1[i], o[1]);
                let b = finite_or(ch2[i], o[2]);
                rgba_row[x] = [
                    o[0] + (r - o[0]) * amount,
                    o[1] + (g - o[1]) * amount,
                    o[2] + (b - o[2]) * amount,
                    o[3],
                ];
                if !is_neutral {
                    dmg_row[x] = dmg_row[x].max(amount);
                }
            }
        });
}

/// Allocation-free 2-D forward DCT-II (`out = C * block * C^T`) into caller scratch buffers.
#[inline]
fn dct2_forward_into(block: &[f64], basis: &[f64], n: usize, tmp: &mut [f64], out: &mut [f64]) {
    let nn = n * n;
    for v in &mut tmp[..nn] {
        *v = 0.0;
    }
    // tmp = C * block (cache-friendly r-k-c loop)
    for r in 0..n {
        let brow = &basis[r * n..(r + 1) * n];
        let trow = &mut tmp[r * n..(r + 1) * n];
        for k in 0..n {
            let b_rk = brow[k];
            let src_k = &block[k * n..(k + 1) * n];
            for c in 0..n {
                trow[c] += b_rk * src_k[c];
            }
        }
    }
    // out = tmp * C^T (contiguous dot products)
    for r in 0..n {
        let trow = &tmp[r * n..(r + 1) * n];
        let orow = &mut out[r * n..(r + 1) * n];
        for c in 0..n {
            let brow = &basis[c * n..(c + 1) * n];
            let mut s = 0.0;
            for k in 0..n {
                s += trow[k] * brow[k];
            }
            orow[c] = s;
        }
    }
}

/// Allocation-free 2-D inverse DCT-II (`out = C^T * coeffs * C`) into caller scratch buffers.
#[inline]
fn dct2_inverse_into(
    coeffs: &[f64],
    basis_t: &[f64],
    n: usize,
    tmp: &mut [f64],
    out: &mut [f64],
) {
    let nn = n * n;
    for v in &mut tmp[..nn] {
        *v = 0.0;
    }
    // tmp = C^T * coeffs (cache-friendly r-k-c loop)
    for r in 0..n {
        let btrow = &basis_t[r * n..(r + 1) * n];
        let trow = &mut tmp[r * n..(r + 1) * n];
        for k in 0..n {
            let b_kr = btrow[k];
            let crow = &coeffs[k * n..(k + 1) * n];
            for c in 0..n {
                trow[c] += b_kr * crow[c];
            }
        }
    }
    // out = tmp * C (contiguous dot products with basis_t rows)
    for r in 0..n {
        let trow = &tmp[r * n..(r + 1) * n];
        let orow = &mut out[r * n..(r + 1) * n];
        for c in 0..n {
            let btrow = &basis_t[c * n..(c + 1) * n];
            let mut s = 0.0;
            for k in 0..n {
                s += trow[k] * btrow[k];
            }
            orow[c] = s;
        }
    }
}

/// Apply DCT block damage (`N in {4, 8, 16, 32}`, RGB / YCbCr with optional 4:2:2 / 4:2:0
/// chroma subsampling) OR closed-loop causal DPCM predictive corruption (`G-020`, `GLT-033`, `GLT-036`).
pub fn apply_compression(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    _ref_h: u32,
) {
    let w = frame.width;
    let h = frame.height;
    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    let coverage = module.param("coverage", 0.15).clamp(0.0, 1.0);
    if w == 0 || h == 0 || amount <= 1e-6 || coverage <= 1e-6 {
        return;
    }

    let mode = module.str_param("mode", "dct_blocks");
    if mode == "dpcm" || mode == "dpcm_left" || mode == "dpcm_up" || mode == "dpcm_paeth" {
        apply_dpcm_compression(frame, module, mod_seed, epoch, amount, coverage);
        return;
    }

    let raw_bs = module.param("block_size", 8.0).round() as usize;
    let block_sz = match raw_bs {
        0..=5 => 4,
        6..=11 => 8,
        12..=23 => 16,
        _ => 32,
    };
    let dc_gain = module.param("dc_gain", 1.0).clamp(-4.0, 8.0) as f64;
    let ac_low_gain = module.param("ac_low_gain", 1.0).clamp(0.0, 8.0) as f64;
    let ac_mid_gain = module.param("ac_mid_gain", 1.0).clamp(0.0, 8.0) as f64;
    let ac_high_gain = module.param("ac_high_gain", 1.0).clamp(0.0, 8.0) as f64;
    let ac_drop_prob = module.param("ac_drop_prob", 0.30).clamp(0.0, 1.0);
    let sign_flip_prob = module.param("sign_flip_prob", 0.0).clamp(0.0, 1.0);
    let scramble = module.param("scramble", 0.0).clamp(0.0, 1.0);
    let quant_step = module.param("quant_step", 0.0).max(0.0) as f64;
    let block_swap = module.param("block_swap", 0.0).clamp(0.0, 1.0);
    let chroma_mode = module.str_param("chroma_mode", "444");
    let color_domain = module.str_param("color_domain", "auto");
    let edge = parse_edge(module.str_param("edge_mode", "clamp"));

    let use_ycbcr = color_domain == "ycbcr"
        || (color_domain != "rgb" && (chroma_mode == "420" || chroma_mode == "422"));

    let is_neutral = (dc_gain - 1.0).abs() <= 1e-6
        && (ac_low_gain - 1.0).abs() <= 1e-6
        && (ac_mid_gain - 1.0).abs() <= 1e-6
        && (ac_high_gain - 1.0).abs() <= 1e-6
        && ac_drop_prob <= 1e-6
        && sign_flip_prob <= 1e-6
        && scramble <= 1e-6
        && quant_step <= 1e-7
        && block_swap <= 1e-6
        && chroma_mode == "444";

    let wi = w as usize;
    let hi = h as usize;
    let bx_cnt = wi.div_ceil(block_sz);
    let by_cnt = hi.div_ceil(block_sz);
    let total_coeffs = block_sz * block_sz;
    let basis = dct2_basis(block_sz);
    let mut basis_t = vec![0.0f64; total_coeffs];
    for r in 0..block_sz {
        for c in 0..block_sz {
            basis_t[c * block_sz + r] = basis[r * block_sz + c];
        }
    }
    let (zigzag_to_raster, raster_to_zigzag) = build_zigzag_tables(block_sz);
    // Precompute per-coefficient gain table once per frame
    let ac_span = (total_coeffs.saturating_sub(1)).max(1) as f32;
    let mut coeff_gain = vec![1.0f64; total_coeffs];
    coeff_gain[0] = dc_gain;
    for idx in 1..total_coeffs {
        let frac = raster_to_zigzag[idx] as f32 / ac_span;
        coeff_gain[idx] = if frac <= 0.3334 {
            ac_low_gain
        } else if frac <= 0.6667 {
            ac_mid_gain
        } else {
            ac_high_gain
        };
    }

    let need_orig = block_swap > 1e-6 || (wi % block_sz != 0) || (hi % block_sz != 0);
    let orig_opt: Option<Vec<[f32; 4]>> = if need_orig {
        Some(frame.rgba.clone())
    } else {
        None
    };
    let strip_elems = block_sz * wi;

    // Process block rows in parallel directly in-place with zero per-block heap allocations
    frame
        .rgba
        .par_chunks_mut(strip_elems)
        .zip(frame.damage_mask.par_chunks_mut(strip_elems))
        .zip(frame.region_ids.par_chunks_mut(strip_elems))
        .enumerate()
        .for_each(|(by, ((rgba_strip, dmg_strip), rid_strip))| {
            let y0 = by * block_sz;
            let bh = (hi - y0).min(block_sz);

            // Stack scratch buffers (block_sz <= 32 => total_coeffs <= 1024)
            let mut planes = [[0.0f64; 1024]; 3];
            let mut rec_planes = [[0.0f64; 1024]; 3];
            let mut coeffs = [0.0f64; 1024];
            let mut dct_tmp = [0.0f64; 1024];

            for bx in 0..bx_cnt {
                let x0 = bx * block_sz;
                let bw = (wi - x0).min(block_sz);
                let rid = (by * bx_cnt + bx) as u32;
                let selected = coverage >= 0.9999
                    || unit_f32(mix_hash(&[mod_seed, epoch, bx as u32, by as u32, 0x4443_5442]))
                        < coverage;
                if !selected {
                    continue;
                }

                // Optional block swap picks coefficients from a distinct deterministic block
                let (sbx, sby) = if block_swap > 1e-6
                    && (bx_cnt * by_cnt > 1)
                    && unit_f32(mix_hash(&[mod_seed, epoch, bx as u32, by as u32, 0x5357_4150]))
                        < block_swap
                {
                    let dx = (hash32(mix_hash(&[mod_seed, epoch, bx as u32, by as u32, 0x5342_5831]))
                        % 9) as i32
                        - 4;
                    let dy = (hash32(mix_hash(&[mod_seed, epoch, bx as u32, by as u32, 0x5342_5932]))
                        % 9) as i32
                        - 4;
                    let mut tx = (bx as i32 + dx).rem_euclid(bx_cnt as i32) as usize;
                    let mut ty = (by as i32 + dy).rem_euclid(by_cnt as i32) as usize;
                    if tx == bx && ty == by {
                        if bx_cnt > 1 {
                            tx = (bx + 1) % bx_cnt;
                        } else {
                            ty = (by + 1) % by_cnt;
                        }
                    }
                    (tx, ty)
                } else {
                    (bx, by)
                };

                // Extract source block into stack planes
                if let Some(orig) = orig_opt.as_deref() {
                    let sx0 = (sbx * block_sz) as i32;
                    let sy0 = (sby * block_sz) as i32;
                    for ly in 0..block_sz {
                        let sy = resolve_coord(sy0 + ly as i32, h, edge);
                        for lx in 0..block_sz {
                            let sx = resolve_coord(sx0 + lx as i32, w, edge);
                            let px = match (sx, sy) {
                                (Some(ux), Some(uy)) => orig[(uy * w + ux) as usize],
                                _ => [0.0; 4],
                            };
                            let i = ly * block_sz + lx;
                            if use_ycbcr {
                                let (y_v, cb, cr) =
                                    rgb_to_ycbcr(px[0] as f64, px[1] as f64, px[2] as f64);
                                planes[0][i] = y_v;
                                planes[1][i] = cb;
                                planes[2][i] = cr;
                            } else {
                                planes[0][i] = px[0] as f64;
                                planes[1][i] = px[1] as f64;
                                planes[2][i] = px[2] as f64;
                            }
                        }
                    }
                } else {
                    for ly in 0..block_sz {
                        let row = ly * wi + x0;
                        for lx in 0..block_sz {
                            let px = rgba_strip[row + lx];
                            let i = ly * block_sz + lx;
                            if use_ycbcr {
                                let (y_v, cb, cr) =
                                    rgb_to_ycbcr(px[0] as f64, px[1] as f64, px[2] as f64);
                                planes[0][i] = y_v;
                                planes[1][i] = cb;
                                planes[2][i] = cr;
                            } else {
                                planes[0][i] = px[0] as f64;
                                planes[1][i] = px[1] as f64;
                                planes[2][i] = px[2] as f64;
                            }
                        }
                    }
                }

                // Optional chroma subsampling (4:2:2 horizontal 2x1 or 4:2:0 2x2) in YCbCr domain
                if use_ycbcr && (chroma_mode == "422" || chroma_mode == "420") {
                    let step_y = if chroma_mode == "420" { 2 } else { 1 };
                    for ch in 1..=2 {
                        let plane = &mut planes[ch][..total_coeffs];
                        let mut y = 0;
                        while y < block_sz {
                            let y_end = (y + step_y).min(block_sz);
                            let mut x = 0;
                            while x < block_sz {
                                let x_end = (x + 2).min(block_sz);
                                let mut sum = 0.0f64;
                                let mut cnt = 0.0f64;
                                for yy in y..y_end {
                                    for xx in x..x_end {
                                        sum += plane[yy * block_sz + xx];
                                        cnt += 1.0;
                                    }
                                }
                                let avg = sum / cnt.max(1.0);
                                for yy in y..y_end {
                                    for xx in x..x_end {
                                        plane[yy * block_sz + xx] = avg;
                                    }
                                }
                                x += 2;
                            }
                            y += step_y;
                        }
                    }
                }

                let blk_seed = mix_hash(&[mod_seed, epoch, bx as u32, by as u32, 0x4443_5443]);

                for ch in 0..3usize {
                    dct2_forward_into(
                        &planes[ch][..total_coeffs],
                        &basis,
                        block_sz,
                        &mut dct_tmp[..total_coeffs],
                        &mut coeffs[..total_coeffs],
                    );
                    if !is_neutral {
                        for idx in 0..total_coeffs {
                            coeffs[idx] *= coeff_gain[idx];
                            if idx > 0 {
                                if ac_drop_prob > 1e-6
                                    && unit_f32(mix_hash(&[blk_seed, idx as u32, ch as u32, 1]))
                                        < ac_drop_prob
                                {
                                    coeffs[idx] = 0.0;
                                }
                                if sign_flip_prob > 1e-6
                                    && unit_f32(mix_hash(&[blk_seed, idx as u32, ch as u32, 2]))
                                        < sign_flip_prob
                                {
                                    coeffs[idx] = -coeffs[idx];
                                }
                            }
                            if quant_step > 1e-7 {
                                coeffs[idx] = (coeffs[idx] / quant_step).round() * quant_step;
                            }
                        }
                        if scramble > 1e-6 && total_coeffs > 2 {
                            let ac_count = total_coeffs - 1;
                            for k in 1..total_coeffs {
                                if unit_f32(mix_hash(&[blk_seed, k as u32, ch as u32, 3]))
                                    < scramble
                                {
                                    let j = 1
                                        + (hash32(mix_hash(&[blk_seed, k as u32, ch as u32, 4]))
                                            as usize
                                            % ac_count);
                                    coeffs.swap(zigzag_to_raster[k], zigzag_to_raster[j]);
                                }
                            }
                        }
                    }
                    dct2_inverse_into(
                        &coeffs[..total_coeffs],
                        &basis_t,
                        block_sz,
                        &mut dct_tmp[..total_coeffs],
                        &mut rec_planes[ch][..total_coeffs],
                    );
                }

                // Crop cleanly back to valid (bw, bh) inside exact image extent (w, h)
                for ly in 0..bh {
                    let dst_row = ly * wi + x0;
                    for lx in 0..bw {
                        let bi = ly * block_sz + lx;
                        let (r_d, g_d, b_d) = if use_ycbcr {
                            ycbcr_to_rgb(rec_planes[0][bi], rec_planes[1][bi], rec_planes[2][bi])
                        } else {
                            (rec_planes[0][bi], rec_planes[1][bi], rec_planes[2][bi])
                        };
                        let o = rgba_strip[dst_row + lx];
                        let rf = if is_neutral {
                            finite_or(r_d as f32, o[0])
                        } else {
                            finite_or(r_d as f32, o[0]).max(0.0)
                        };
                        let gf = if is_neutral {
                            finite_or(g_d as f32, o[1])
                        } else {
                            finite_or(g_d as f32, o[1]).max(0.0)
                        };
                        let bf = if is_neutral {
                            finite_or(b_d as f32, o[2])
                        } else {
                            finite_or(b_d as f32, o[2]).max(0.0)
                        };
                        rgba_strip[dst_row + lx] = [
                            o[0] + (rf - o[0]) * amount,
                            o[1] + (gf - o[1]) * amount,
                            o[2] + (bf - o[2]) * amount,
                            o[3],
                        ];
                        if !is_neutral {
                            dmg_strip[dst_row + lx] = dmg_strip[dst_row + lx].max(amount);
                        }
                        rid_strip[dst_row + lx] = rid;
                    }
                }
            }
        });
}

/// Apply explicit integer bit-plane operation (`8`/`10`/`16`-bit wide `u32`, `GLT-034`, §13.1).
#[inline]
fn apply_bit_op_u32(
    q: u32,
    q_displaced: u32,
    op: &str,
    depth: u32,
    full_mask: u32,
    mask: u32,
    operand: u32,
    shift_bits: i32,
    swap_pair: Option<(u32, u32)>,
) -> u32 {
    let q = q & full_mask;
    let mask = mask & full_mask;
    let opv = operand & full_mask;
    let d_i = depth as i32;

    match op {
        "extract" => {
            if mask.count_ones() == 1 {
                let bit_idx = mask.trailing_zeros();
                if ((q >> bit_idx) & 1) != 0 {
                    full_mask
                } else {
                    0
                }
            } else {
                q & mask
            }
        }
        "mask" => q & mask,
        "xor" => ((q & !mask) | ((q ^ opv) & mask)) & full_mask,
        "and" => ((q & !mask) | ((q & opv) & mask)) & full_mask,
        "or" => ((q & !mask) | ((q | opv) & mask)) & full_mask,
        "invert" => (q ^ mask) & full_mask,
        "rotate" => {
            let s = shift_bits.rem_euclid(d_i) as u32;
            let rot = if s == 0 {
                q
            } else {
                ((q << s) | (q >> (depth - s))) & full_mask
            };
            ((q & !mask) | (rot & mask)) & full_mask
        }
        "shift" => {
            let shifted = if shift_bits >= d_i || shift_bits <= -d_i {
                0
            } else if shift_bits > 0 {
                (q << (shift_bits as u32)) & full_mask
            } else if shift_bits < 0 {
                (q >> ((-shift_bits) as u32)) & full_mask
            } else {
                q
            };
            ((q & !mask) | (shifted & mask)) & full_mask
        }
        "swap" => {
            if let Some((a, b)) = swap_pair {
                let pa = a.min(depth - 1);
                let pb = b.min(depth - 1);
                let ba = (q >> pa) & 1;
                let bb = (q >> pb) & 1;
                let mut res = q & !(1u32 << pa) & !(1u32 << pb);
                res |= (ba << pb) | (bb << pa);
                res & full_mask
            } else {
                // Reverse the order of all bits selected in `mask` (involution; single bit swaps with mirror bit).
                let mut bits = [0u32; 16];
                let mut cnt = 0usize;
                for k in 0..depth {
                    if ((mask >> k) & 1) != 0 {
                        bits[cnt] = k;
                        cnt += 1;
                    }
                }
                if cnt == 1 {
                    let pa = bits[0];
                    let pb = depth - 1 - pa;
                    let ba = (q >> pa) & 1;
                    let bb = (q >> pb) & 1;
                    let mut res = q & !(1u32 << pa) & !(1u32 << pb);
                    res |= (ba << pb) | (bb << pa);
                    res & full_mask
                } else {
                    let mut res = q & !mask;
                    for i in 0..cnt {
                        let src_bit = (q >> bits[i]) & 1;
                        let dst_pos = bits[cnt - 1 - i];
                        res |= src_bit << dst_pos;
                    }
                    res & full_mask
                }
            }
        }
        "displace" => ((q & !mask) | ((q_displaced & full_mask) & mask)) & full_mask,
        _ => ((q & !mask) | ((q ^ opv) & mask)) & full_mask,
    }
}

/// Apply integer bit-plane corruption (`8`/`10`/`16`-bit, HDR modes, spatial/temporal plane
/// displacement, exact zero-mask bypass without float-to-int roundtrip, `G-020`, `GLT-034`).
pub fn apply_bit_damage(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    clock_f: i64,
    history: Option<&HashMap<i64, Vec<[f32; 4]>>>,
) {
    let w = frame.width;
    let h = frame.height;
    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    let coverage = module.param("coverage", 0.25).clamp(0.0, 1.0);
    if w == 0 || h == 0 || amount <= 1e-6 || coverage <= 1e-6 {
        return;
    }

    let raw_depth = module.param("bit_depth", 8.0).round() as u32;
    let depth: u32 = match raw_depth {
        0..=8 => 8,
        9..=12 => 10,
        _ => 16,
    };
    let full_mask: u32 = (1u32 << depth) - 1;
    let plane_mask = (module.param("plane_mask", 15.0).round().max(0.0) as u32) & full_mask;
    let channel_mask = (module.param("channel_mask", 7.0).round().max(0.0) as u32) & 0x7;

    // Exact bypass on zero plane mask or zero channel mask — zero float-to-int roundtrip!
    if plane_mask == 0 || channel_mask == 0 {
        return;
    }

    let op = module.str_param("op", "xor");
    let hdr_mode = module.str_param("hdr_mode", "preserve_residual");
    let edge = parse_edge(module.str_param("edge_mode", "clamp"));
    let operand = (module.param("operand", 85.0).round().max(0.0) as u32) & full_mask;
    let shift_bits = module
        .param("shift_bits", 0.0)
        .round()
        .clamp(-(depth as f32), depth as f32) as i32;
    let displace_x = module.param("displace_x", 0.0).round() as i32;
    let displace_y = module.param("displace_y", 0.0).round() as i32;
    let delay_frames = module.param("delay_frames", 0.0).round().clamp(0.0, 120.0) as i64;
    let bw = module.param("block_w", 8.0).round().clamp(1.0, 2048.0) as u32;
    let bh = module.param("block_h", 8.0).round().clamp(1.0, 2048.0) as u32;

    let swap_pair = match (module.params.get("plane_a"), module.params.get("plane_b")) {
        (Some(&a), Some(&b)) if a.is_finite() && b.is_finite() => Some((
            a.round().clamp(0.0, (depth - 1) as f32) as u32,
            b.round().clamp(0.0, (depth - 1) as f32) as u32,
        )),
        _ => None,
    };

    let n_px = (w as usize) * (h as usize);

    // Resolve optional delayed history plane for `displace`
    let delayed_buf: Option<&[[f32; 4]]> = if op == "displace" && delay_frames > 0 {
        history.and_then(|hist| {
            let target_f = clock_f - delay_frames;
            hist.get(&target_f)
                .filter(|b| b.len() >= n_px)
                .map(|b| b.as_slice())
                .or_else(|| {
                    // Fallback to nearest available earlier frame if exact key absent
                    hist.iter()
                        .filter(|(&k, b)| k <= target_f && b.len() >= n_px)
                        .max_by_key(|(&k, _)| k)
                        .map(|(_, b)| b.as_slice())
                })
        })
    } else {
        None
    };

    // Only clone `frame.rgba` when spatial displace needs same-frame neighbor reads
    let orig_clone: Option<Vec<[f32; 4]>> = if op == "displace" && delayed_buf.is_none() {
        Some(frame.rgba.clone())
    } else {
        None
    };
    let disp_src: Option<&[[f32; 4]]> = if op == "displace" {
        delayed_buf.or(orig_clone.as_deref())
    } else {
        None
    };

    // For `scale_peak` HDR mode, measure peak linear RGB across active channels in parallel
    let scale_peak = if hdr_mode == "scale_peak" {
        frame
            .rgba
            .par_iter()
            .map(|px| {
                let mut peak = 1.0f32;
                let a = px[3];
                if a > 1e-5 {
                    let inv_a = 1.0 / a;
                    for ch in 0..3 {
                        if ((channel_mask >> ch) & 1) != 0 {
                            let straight = px[ch] * inv_a;
                            if straight.is_finite() && straight > peak {
                                peak = straight;
                            }
                        }
                    }
                }
                peak
            })
            .reduce(|| 1.0f32, f32::max)
    } else {
        1.0
    };

    let max_code_f = full_mask as f32;
    let inv_max_code = 1.0 / max_code_f;

    let encode_val = |v: f32| -> (u32, f32) {
        match hdr_mode {
            "scale_peak" => {
                let norm = (v / scale_peak).clamp(0.0, 1.0);
                let q = (norm * max_code_f + 0.5).clamp(0.0, max_code_f) as u32;
                (q, 0.0)
            }
            "clamp_code_range" => {
                let norm = v.clamp(0.0, 1.0);
                let q = (norm * max_code_f + 0.5).clamp(0.0, max_code_f) as u32;
                (q, 0.0)
            }
            // "preserve_residual": keep over-range HDR (> 1.0) or negative residual intact!
            _ => {
                let base = v.clamp(0.0, 1.0);
                let residual = v - base;
                let q = (base * max_code_f + 0.5).clamp(0.0, max_code_f) as u32;
                (q, residual)
            }
        }
    };

    let decode_val = |q: u32, residual: f32| -> f32 {
        let norm = (q & full_mask) as f32 * inv_max_code;
        match hdr_mode {
            "scale_peak" => norm * scale_peak,
            "clamp_code_range" => norm,
            _ => norm + residual,
        }
    };

    let wi = w as usize;
    let is_displace = op == "displace";

    frame
        .rgba
        .par_chunks_exact_mut(wi)
        .zip(frame.damage_mask.par_chunks_exact_mut(wi))
        .enumerate()
        .for_each(|(y, (rgba_row, dmg_row))| {
            let by = (y as u32) / bh;
            let mut last_bx = u32::MAX;
            let mut bx_sel = true;

            for x in 0..wi {
                let o = rgba_row[x];
                let bx = (x as u32) / bw;
                if bx != last_bx {
                    last_bx = bx;
                    bx_sel = coverage >= 0.9999
                        || unit_f32(mix_hash(&[mod_seed, epoch, bx, by, 0x4249_5444])) < coverage;
                }
                // Untouched pixels or transparent pixels bypass float-to-int conversion completely!
                if !bx_sel || o[3] <= 1e-5 {
                    continue;
                }

                let a = o[3];
                let inv_a = 1.0 / a;

                // Nearest-integer displaced sample for `op == "displace"`
                let dpx = if is_displace {
                    let sx = resolve_coord(x as i32 + displace_x, w, edge);
                    let sy = resolve_coord(y as i32 + displace_y, h, edge);
                    match (sx, sy, disp_src) {
                        (Some(ux), Some(uy), Some(ds)) => ds[(uy as usize) * wi + ux as usize],
                        _ => [0.0; 4],
                    }
                } else {
                    o
                };
                let da_inv = if dpx[3] > 1e-5 { 1.0 / dpx[3] } else { 0.0 };

                let mut res_px = o;
                for ch in 0..3usize {
                    if ((channel_mask >> ch) & 1) == 0 {
                        // Unaffected channel preserves exact original float!
                        continue;
                    }
                    let straight = o[ch] * inv_a;
                    let (q, residual) = encode_val(straight);
                    let q_disp = if is_displace {
                        let ds = if dpx[3] > 1e-5 { dpx[ch] * da_inv } else { 0.0 };
                        encode_val(ds).0
                    } else {
                        q
                    };
                    let q_out = apply_bit_op_u32(
                        q, q_disp, op, depth, full_mask, plane_mask, operand, shift_bits, swap_pair,
                    );
                    let straight_out = decode_val(q_out, residual);
                    let premul_out = finite_or(straight_out * a, o[ch]);
                    res_px[ch] = o[ch] + (premul_out - o[ch]) * amount;
                }
                rgba_row[x] = res_px;
                dmg_row[x] = dmg_row[x].max(amount);
            }
        });
}

#[derive(Clone, Copy, Default)]
struct C32 {
    re: f32,
    im: f32,
}

impl C32 {
    #[inline]
    fn new(re: f32, im: f32) -> Self {
        Self { re, im }
    }
    #[inline]
    fn conj(self) -> Self {
        Self {
            re: self.re,
            im: -self.im,
        }
    }
    #[inline]
    fn mul(self, o: Self) -> Self {
        Self {
            re: self.re * o.re - self.im * o.im,
            im: self.re * o.im + self.im * o.re,
        }
    }
    #[inline]
    fn scale(self, s: f32) -> Self {
        Self {
            re: self.re * s,
            im: self.im * s,
        }
    }
}

/// Precomputed radix-2 1-D FFT plan in `f32` (zero allocations per transform, L1-cache resident).
struct Radix2Plan32 {
    n: usize,
    bitrev: Vec<usize>,
    fwd_tw: Vec<C32>,
    inv_tw: Vec<C32>,
    inv_n: f32,
}

impl Radix2Plan32 {
    fn new(n: usize) -> Self {
        debug_assert!(n.is_power_of_two());
        let mut bitrev = vec![0usize; n];
        if n > 1 {
            let mut j = 0usize;
            for i in 1..n {
                let mut bit = n >> 1;
                while j & bit != 0 {
                    j ^= bit;
                    bit >>= 1;
                }
                j ^= bit;
                bitrev[i] = j;
            }
        }
        let mut fwd_tw = Vec::with_capacity(n);
        let mut inv_tw = Vec::with_capacity(n);
        let mut len = 2usize;
        while len <= n {
            let half = len >> 1;
            let step = std::f64::consts::TAU / len as f64;
            for k in 0..half {
                let (s, c) = (step * k as f64).sin_cos();
                fwd_tw.push(C32::new(c as f32, (-s) as f32));
                inv_tw.push(C32::new(c as f32, s as f32));
            }
            len <<= 1;
        }
        Self {
            n,
            bitrev,
            fwd_tw,
            inv_tw,
            inv_n: 1.0 / n.max(1) as f32,
        }
    }

    #[inline]
    fn fft_1d(&self, buf: &mut [C32], inverse: bool) {
        let n = self.n;
        if n <= 1 {
            return;
        }
        for i in 1..n {
            let j = self.bitrev[i];
            if i < j {
                buf.swap(i, j);
            }
        }
        let tws = if inverse { &self.inv_tw } else { &self.fwd_tw };
        let mut len = 2usize;
        let mut tw_off = 0usize;
        while len <= n {
            let half = len >> 1;
            let stage_tw = &tws[tw_off..tw_off + half];
            let mut i = 0usize;
            while i < n {
                for k in 0..half {
                    let u = buf[i + k];
                    let v = buf[i + k + half].mul(stage_tw[k]);
                    buf[i + k] = C32::new(u.re + v.re, u.im + v.im);
                    buf[i + k + half] = C32::new(u.re - v.re, u.im - v.im);
                }
                i += len;
            }
            tw_off += half;
            len <<= 1;
        }
        if inverse {
            let inv = self.inv_n;
            for c in buf.iter_mut() {
                c.re *= inv;
                c.im *= inv;
            }
        }
    }
}

/// Zero-allocation in-place 2-D radix-2 FFT via row FFTs + L1 transpose + contiguous column FFTs.
#[inline]
fn fft_2d_inplace_f32(
    buf: &mut [C32],
    scratch: &mut [C32],
    plan_x: &Radix2Plan32,
    plan_y: &Radix2Plan32,
    inverse: bool,
) {
    let tw = plan_x.n;
    let th = plan_y.n;
    for y in 0..th {
        plan_x.fft_1d(&mut buf[y * tw..(y + 1) * tw], inverse);
    }
    for y in 0..th {
        let row = &buf[y * tw..(y + 1) * tw];
        for x in 0..tw {
            scratch[x * th + y] = row[x];
        }
    }
    for x in 0..tw {
        plan_y.fft_1d(&mut scratch[x * th..(x + 1) * th], inverse);
    }
    for x in 0..tw {
        let col = &scratch[x * th..(x + 1) * th];
        for y in 0..th {
            buf[y * tw + x] = col[y];
        }
    }
}

/// Canonical conjugate-symmetric spectral bin pair (`idx < pair_idx`), precomputed once per frame.
struct SpectralPair {
    idx: u32,
    pair_idx: u32,
    cu: u32,
    cv: u32,
    gain: f32,
    scramble: bool,
}

/// Self-conjugate (DC / real Nyquist) spectral bin (`idx == pair_idx`), precomputed once per frame.
struct SpectralSelfBin {
    idx: u32,
    gain: f32,
}

/// Precomputed per-frame 2-D spectral corruption plan eliminating millions of redundant
/// `hypot`/`atan2`/`rem_euclid` evaluations and post-pass Hermitian rescans across tiles.
struct SpectralPlan {
    pairs: Vec<SpectralPair>,
    self_bins: Vec<SpectralSelfBin>,
    phase_scramble: f32,
    has_scramble: bool,
}

impl SpectralPlan {
    #[allow(clippy::too_many_arguments)]
    fn new(
        fw: usize,
        fh: usize,
        mode: &str,
        band_low: f64,
        band_high: f64,
        band_gain: f64,
        sector_angle_rad: f64,
        sector_half_rad: f64,
        phase_scramble: f64,
        notch_freq: f64,
    ) -> Self {
        let total = fw * fh;
        let lo = band_low.min(band_high);
        let hi = band_low.max(band_high);
        let notch_bw = 0.06f64;
        let mut raw_gain = vec![1.0f64; total];

        if mode != "neutral" && mode != "phase_scramble" {
            for v in 0..fh {
                let sv = if v <= fh / 2 {
                    v as f64
                } else {
                    v as f64 - fh as f64
                };
                let fv = sv / fh.max(1) as f64;
                for u in 0..fw {
                    if u == 0 && v == 0 {
                        continue;
                    }
                    let su = if u <= fw / 2 {
                        u as f64
                    } else {
                        u as f64 - fw as f64
                    };
                    let fu = su / fw.max(1) as f64;
                    let r = (fu.hypot(fv) / std::f64::consts::FRAC_1_SQRT_2).clamp(0.0, 1.0);
                    let idx = v * fw + u;
                    match mode {
                        "band_gain" => {
                            if r >= lo && r <= hi {
                                raw_gain[idx] = band_gain;
                            }
                        }
                        "sector_gain" => {
                            if r >= lo && r <= hi {
                                let th = fv.atan2(fu);
                                let mut da = (th - sector_angle_rad).rem_euclid(std::f64::consts::PI);
                                if da > std::f64::consts::FRAC_PI_2 {
                                    da = std::f64::consts::PI - da;
                                }
                                if da <= sector_half_rad {
                                    raw_gain[idx] = band_gain;
                                }
                            }
                        }
                        "notch" => {
                            let d = (r - notch_freq).abs();
                            if d < notch_bw {
                                let t = d / notch_bw;
                                let atten = t * t * (3.0 - 2.0 * t);
                                raw_gain[idx] = atten * band_gain.min(1.0);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        let want_scramble = mode != "neutral" && phase_scramble > 1e-6;
        let mut pairs = Vec::with_capacity(total / 2);
        let mut self_bins = Vec::with_capacity(4);
        let mut has_scramble = false;

        for v in 0..fh {
            let sv = if v <= fh / 2 {
                v as f64
            } else {
                v as f64 - fh as f64
            };
            let fv = sv / fh.max(1) as f64;
            let nv = (fh - v) % fh;
            for u in 0..fw {
                let nu = (fw - u) % fw;
                let idx = v * fw + u;
                let pair_idx = nv * fw + nu;
                if idx > pair_idx {
                    continue;
                }
                if idx == pair_idx {
                    self_bins.push(SpectralSelfBin {
                        idx: idx as u32,
                        gain: raw_gain[idx] as f32,
                    });
                } else {
                    let sym_gain = (0.5 * (raw_gain[idx] + raw_gain[pair_idx])) as f32;
                    let scramble = if want_scramble {
                        if mode == "phase_scramble" {
                            true
                        } else {
                            let su = if u <= fw / 2 {
                                u as f64
                            } else {
                                u as f64 - fw as f64
                            };
                            let fu = su / fw.max(1) as f64;
                            let r = (fu.hypot(fv) / std::f64::consts::FRAC_1_SQRT_2).clamp(0.0, 1.0);
                            r >= lo && r <= hi
                        }
                    } else {
                        false
                    };
                    if scramble {
                        has_scramble = true;
                    }
                    pairs.push(SpectralPair {
                        idx: idx as u32,
                        pair_idx: pair_idx as u32,
                        cu: u as u32,
                        cv: v as u32,
                        gain: sym_gain,
                        scramble,
                    });
                }
            }
        }

        Self {
            pairs,
            self_bins,
            phase_scramble: phase_scramble as f32,
            has_scramble,
        }
    }

    /// Corrupt a packed `R + i*G` complex 2-D spectrum in-place while enforcing exact Hermitian
    /// symmetry for both real channels simultaneously!
    #[inline]
    fn corrupt_packed_rg_f32(&self, spec_rg: &mut [C32], seed_r: u32, seed_g: u32) {
        for sb in &self.self_bins {
            let idx = sb.idx as usize;
            let z = spec_rg[idx];
            spec_rg[idx] = C32::new(z.re * sb.gain, z.im * sb.gain);
        }
        if self.has_scramble {
            let ps = self.phase_scramble;
            for p in &self.pairs {
                let idx = p.idx as usize;
                let pidx = p.pair_idx as usize;
                let a = spec_rg[idx];
                let b = spec_rg[pidx];
                let g = 0.5 * p.gain;
                let mut rc = C32::new((a.re + b.re) * g, (a.im - b.im) * g);
                let mut gc = C32::new((a.im + b.im) * g, (b.re - a.re) * g);
                if p.scramble {
                    let rnd_r = (unit_f32(mix_hash(&[seed_r, p.cu, p.cv, 0x5048_5343])) * 2.0 - 1.0)
                        * std::f32::consts::PI;
                    let (sr, cr) = (rnd_r * ps).sin_cos();
                    rc = rc.mul(C32::new(cr, sr));

                    let rnd_g = (unit_f32(mix_hash(&[seed_g, p.cu, p.cv, 0x5048_5343])) * 2.0 - 1.0)
                        * std::f32::consts::PI;
                    let (sg, cg) = (rnd_g * ps).sin_cos();
                    gc = gc.mul(C32::new(cg, sg));
                }
                spec_rg[idx] = C32::new(rc.re - gc.im, rc.im + gc.re);
                spec_rg[pidx] = C32::new(rc.re + gc.im, gc.re - rc.im);
            }
        } else {
            for p in &self.pairs {
                let idx = p.idx as usize;
                let pidx = p.pair_idx as usize;
                let a = spec_rg[idx];
                let b = spec_rg[pidx];
                let g = p.gain;
                // When no phase scramble, R and G share identical symmetric real gain `g`,
                // so Z' = g * (R + iG) = g * Z preserves exact Hermitian symmetry of both channels!
                spec_rg[idx] = a.scale(g);
                spec_rg[pidx] = b.scale(g);
            }
        }
    }

    /// Corrupt a single real channel's complex 2-D spectrum in-place with exact Hermitian symmetry.
    #[inline]
    fn corrupt_single_f32(&self, spec: &mut [C32], seed: u32) {
        for sb in &self.self_bins {
            let idx = sb.idx as usize;
            spec[idx] = C32::new(spec[idx].re * sb.gain, 0.0);
        }
        if self.has_scramble {
            let ps = self.phase_scramble;
            for p in &self.pairs {
                let idx = p.idx as usize;
                let pidx = p.pair_idx as usize;
                let a = spec[idx];
                let b = spec[pidx];
                let g = 0.5 * p.gain;
                let mut c = C32::new((a.re + b.re) * g, (a.im - b.im) * g);
                if p.scramble {
                    let rnd = (unit_f32(mix_hash(&[seed, p.cu, p.cv, 0x5048_5343])) * 2.0 - 1.0)
                        * std::f32::consts::PI;
                    let (s, cs) = (rnd * ps).sin_cos();
                    c = c.mul(C32::new(cs, s));
                }
                spec[idx] = c;
                spec[pidx] = c.conj();
            }
        } else {
            for p in &self.pairs {
                let idx = p.idx as usize;
                let pidx = p.pair_idx as usize;
                let a = spec[idx];
                let b = spec[pidx];
                let g = 0.5 * p.gain;
                let c = C32::new((a.re + b.re) * g, (a.im - b.im) * g);
                spec[idx] = c;
                spec[pidx] = c.conj();
            }
        }
    }

    /// Apply precomputed plan to an `f64` spectrum (used for non-power-of-two fallback).
    #[inline]
    fn corrupt_single_f64(&self, spec: &mut [C64], seed: u32) {
        for sb in &self.self_bins {
            let idx = sb.idx as usize;
            spec[idx] = C64::new(spec[idx].re * sb.gain as f64, 0.0);
        }
        let ps = self.phase_scramble as f64;
        for p in &self.pairs {
            let idx = p.idx as usize;
            let pidx = p.pair_idx as usize;
            let a = spec[idx];
            let b = spec[pidx];
            let g = 0.5 * p.gain as f64;
            let mut c = C64::new((a.re + b.re) * g, (a.im - b.im) * g);
            if self.has_scramble && p.scramble {
                let rnd = (unit_f32(mix_hash(&[seed, p.cu, p.cv, 0x5048_5343])) as f64 * 2.0 - 1.0)
                    * std::f64::consts::PI;
                let (s, cs) = (rnd * ps).sin_cos();
                c = c.mul(C64::new(cs, s));
            }
            spec[idx] = c;
            spec[pidx] = c.conj();
        }
    }
}

/// Apply 2-D spectral corruption to a complex spectrum plane while maintaining exact Hermitian
/// conjugate symmetry and real-valued DC / Nyquist bins (`G-021`, `GLT-035`).
#[allow(clippy::too_many_arguments)]
fn corrupt_spectrum_2d(
    spec: &mut [C64],
    fw: usize,
    fh: usize,
    mode: &str,
    band_low: f64,
    band_high: f64,
    band_gain: f64,
    sector_angle_rad: f64,
    sector_half_rad: f64,
    phase_scramble: f64,
    notch_freq: f64,
    seed: u32,
) {
    if mode == "neutral" {
        enforce_hermitian_symmetry(spec, fw, fh);
        return;
    }

    let lo = band_low.min(band_high);
    let hi = band_low.max(band_high);
    let notch_bw = 0.06f64;

    spec.par_chunks_exact_mut(fw)
        .enumerate()
        .for_each(|(v, row)| {
            let sv = if v <= fh / 2 {
                v as f64
            } else {
                v as f64 - fh as f64
            };
            let fv = sv / fh.max(1) as f64;
            let nv = (fh - v) % fh;

            for u in 0..fw {
                let su = if u <= fw / 2 {
                    u as f64
                } else {
                    u as f64 - fw as f64
                };
                let fu = su / fw.max(1) as f64;
                let nu = (fw - u) % fw;
                let idx = v * fw + u;
                let is_dc = u == 0 && v == 0;
                let is_self_conj = u == nu && v == nv;

                // Normalized radial frequency in [0, 1] (0 at DC, 1 at corner Nyquist)
                let r = (fu.hypot(fv) / std::f64::consts::FRAC_1_SQRT_2).clamp(0.0, 1.0);

                match mode {
                    "band_gain" => {
                        if !is_dc && r >= lo && r <= hi {
                            row[u] = row[u].scale(band_gain);
                        }
                    }
                    "sector_gain" => {
                        if !is_dc && r >= lo && r <= hi {
                            let th = fv.atan2(fu);
                            let mut da = (th - sector_angle_rad).rem_euclid(std::f64::consts::PI);
                            if da > std::f64::consts::FRAC_PI_2 {
                                da = std::f64::consts::PI - da;
                            }
                            if da <= sector_half_rad {
                                row[u] = row[u].scale(band_gain);
                            }
                        }
                    }
                    "notch" => {
                        if !is_dc {
                            let d = (r - notch_freq).abs();
                            if d < notch_bw {
                                let t = d / notch_bw;
                                let atten = t * t * (3.0 - 2.0 * t);
                                row[u] = row[u].scale(atten * band_gain.min(1.0));
                            }
                        }
                    }
                    "phase_scramble" => {
                        // Handled below using conjugate-symmetric canonical pairing
                    }
                    _ => {}
                }

                // Optional or primary conjugate-symmetric phase scrambling (skip DC & real Nyquist bins!)
                if phase_scramble > 1e-6 && !is_dc && !is_self_conj {
                    let in_band = mode == "phase_scramble" || (r >= lo && r <= hi);
                    if in_band {
                        let pair_idx = nv * fw + nu;
                        let (cu, cv, sgn) = if idx <= pair_idx {
                            (u as u32, v as u32, 1.0f64)
                        } else {
                            (nu as u32, nv as u32, -1.0f64)
                        };
                        let rnd = (unit_f32(mix_hash(&[seed, cu, cv, 0x5048_5343])) as f64 * 2.0
                            - 1.0)
                            * std::f64::consts::PI;
                        let (s, c) = (sgn * rnd * phase_scramble).sin_cos();
                        row[u] = row[u].mul(C64::new(c, s));
                    }
                }
            }
        });

    // Guarantee exact Hermitian symmetry F(-u,-v) = conj(F(u,v)) and real DC / Nyquist bins
    enforce_hermitian_symmetry(spec, fw, fh);
}

/// Apply 2-D frequency-domain damage using `gpu_fft::fft_2d_gpu_or_cpu` / `dsp::fft_2d`,
/// preserving Hermitian conjugate symmetry, exact neutral roundtrip, normalized Hann/Rect
/// overlap-add windowing, and complete bypass when `amount <= 0` (`G-021`, `GLT-035`).
pub fn apply_spectral_damage(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    let coverage = module.param("coverage", 1.0).clamp(0.0, 1.0);

    // Complete FFT bypass when amount == 0 or coverage == 0 (`GLT-035`)
    if w == 0 || h == 0 || amount <= 1e-6 || coverage <= 1e-6 {
        return;
    }

    let mode = module.str_param("mode", "sector_gain");
    let window = module.str_param("window", "hann");
    let band_low = module.param("band_low", 0.10).clamp(0.0, 1.0) as f64;
    let band_high = module.param("band_high", 0.65).clamp(0.0, 1.0) as f64;
    let sector_angle_rad = (module.param("sector_angle_deg", 0.0) as f64).to_radians();
    let sector_half_rad =
        (module.param("sector_width_deg", 35.0).clamp(1.0, 180.0) as f64 * 0.5).to_radians();
    let band_gain = module.param("band_gain", 0.25).clamp(0.0, 8.0) as f64;
    let raw_ps = module.param("phase_scramble", 0.0).clamp(0.0, 1.0) as f64;
    let phase_scramble = if mode == "phase_scramble" && raw_ps <= 1e-6 {
        1.0
    } else {
        raw_ps
    };
    let raw_notch = module.param("notch_freq", 0.0).clamp(0.0, 1.0) as f64;
    let notch_freq = if mode == "notch" && raw_notch <= 1e-6 {
        0.25
    } else {
        raw_notch
    };

    let n_px = w * h;
    let spec_seed = mix_hash(&[mod_seed, epoch, 0x5350_4543]);
    let is_neutral = mode == "neutral";

    // Precompute compact 16x16 coverage selection grid once per frame
    const COV_CELL: usize = 16;
    let sel_w = w.div_ceil(COV_CELL);
    let sel_h = h.div_ceil(COV_CELL);
    let sel_grid: Option<Vec<bool>> = if coverage < 0.9999 {
        let mut grid = vec![false; sel_w * sel_h];
        for by in 0..sel_h {
            let row = by * sel_w;
            for bx in 0..sel_w {
                grid[row + bx] =
                    unit_f32(mix_hash(&[mod_seed, epoch, bx as u32, by as u32, 0x5350_4356]))
                        < coverage;
            }
        }
        Some(grid)
    } else {
        None
    };

    if window == "none" {
        // Full-frame 2-D FFT across exact image dimensions `(w, h)`
        let orig = frame.rgba.clone();
        let mut rec_rgb = vec![[0.0f32; 3]; n_px];
        for ch in 0..3usize {
            let spatial: Vec<C64> = orig
                .par_iter()
                .map(|p| C64::new(p[ch] as f64, 0.0))
                .collect();
            let (mut spec, _) = fft_2d_gpu_or_cpu(&spatial, w, h, false);
            corrupt_spectrum_2d(
                &mut spec,
                w,
                h,
                mode,
                band_low,
                band_high,
                band_gain,
                sector_angle_rad,
                sector_half_rad,
                phase_scramble,
                notch_freq,
                mix_hash(&[spec_seed, ch as u32]),
            );
            let (inv, _) = fft_2d_gpu_or_cpu(&spec, w, h, true);
            rec_rgb
                .par_iter_mut()
                .zip(inv.par_iter())
                .for_each(|(dst, src)| {
                    dst[ch] = src.re as f32;
                });
        }

        frame
            .rgba
            .par_chunks_exact_mut(w)
            .zip(frame.damage_mask.par_chunks_exact_mut(w))
            .enumerate()
            .for_each(|(y, (rgba_row, dmg_row))| {
                let by = y / COV_CELL;
                let row = y * w;
                for x in 0..w {
                    if let Some(grid) = sel_grid.as_deref() {
                        if !grid[by * sel_w + (x / COV_CELL)] {
                            continue;
                        }
                    }
                    let i = row + x;
                    let o = orig[i];
                    let r = if is_neutral {
                        finite_or(rec_rgb[i][0], o[0])
                    } else {
                        finite_or(rec_rgb[i][0], o[0]).max(0.0)
                    };
                    let g = if is_neutral {
                        finite_or(rec_rgb[i][1], o[1])
                    } else {
                        finite_or(rec_rgb[i][1], o[1]).max(0.0)
                    };
                    let b = if is_neutral {
                        finite_or(rec_rgb[i][2], o[2])
                    } else {
                        finite_or(rec_rgb[i][2], o[2]).max(0.0)
                    };
                    rgba_row[x] = [
                        o[0] + (r - o[0]) * amount,
                        o[1] + (g - o[1]) * amount,
                        o[2] + (b - o[2]) * amount,
                        o[3],
                    ];
                    if !is_neutral {
                        dmg_row[x] = dmg_row[x].max(amount);
                    }
                }
            });
        return;
    }

    // Windowed Overlap-Add (`hann` or `rect`) with strictly positive normalized weights
    // so both interior and border pixels reconstruct exact identity in neutral mode!
    let use_hann = window != "rect";
    let tile_cap = 64usize;
    let tw = w.min(tile_cap);
    let th = h.min(tile_cap);
    let step_x = if use_hann { (tw / 2).max(1) } else { tw };
    let step_y = if use_hann { (th / 2).max(1) } else { th };

    // Strictly positive half-sample-shifted sine analysis/synthesis window:
    // win_a(i) = sin(pi*(i+0.5)/N) > 0 everywhere, win_a*win_s = sin^2 (exact COLA Hann!)
    let win_x: Vec<f32> = (0..tw)
        .map(|i| {
            if use_hann {
                (std::f64::consts::PI * (i as f64 + 0.5) / tw as f64).sin() as f32
            } else {
                1.0
            }
        })
        .collect();
    let win_y: Vec<f32> = (0..th)
        .map(|i| {
            if use_hann {
                (std::f64::consts::PI * (i as f64 + 0.5) / th as f64).sin() as f32
            } else {
                1.0
            }
        })
        .collect();

    let start_x = if use_hann && tw > 1 { -(tw as i32 / 2) } else { 0 };
    let start_y = if use_hann && th > 1 { -(th as i32 / 2) } else { 0 };

    let mut xs = Vec::new();
    let mut tx = start_x;
    while tx < w as i32 {
        xs.push(tx);
        tx += step_x as i32;
    }
    let mut ys = Vec::new();
    let mut ty = start_y;
    while ty < h as i32 {
        ys.push(ty);
        ty += step_y as i32;
    }

    // Separable normalization weights: wsum[y*w + x] == wsum_y[y] * wsum_x[x] (saves 16.6 MB!)
    let mut wsum_x = vec![0.0f64; w];
    for &tx0 in &xs {
        for lx in 0..tw {
            let gx = tx0 + lx as i32;
            if gx >= 0 && gx < w as i32 {
                let wx = win_x[lx] as f64;
                wsum_x[gx as usize] += wx * wx;
            }
        }
    }
    let mut wsum_y = vec![0.0f64; h];
    for &ty0 in &ys {
        for ly in 0..th {
            let gy = ty0 + ly as i32;
            if gy >= 0 && gy < h as i32 {
                let wy = win_y[ly] as f64;
                wsum_y[gy as usize] += wy * wy;
            }
        }
    }
    let inv_wsum_x: Vec<f32> = wsum_x
        .iter()
        .map(|&v| if v > 1e-12 { (1.0 / v) as f32 } else { 1.0 })
        .collect();
    let inv_wsum_y: Vec<f32> = wsum_y
        .iter()
        .map(|&v| if v > 1e-12 { (1.0 / v) as f32 } else { 1.0 })
        .collect();

    // Precompute spectral corruption plan ONCE for all tiles & channels!
    let spec_plan = SpectralPlan::new(
        tw,
        th,
        mode,
        band_low,
        band_high,
        band_gain,
        sector_angle_rad,
        sector_half_rad,
        phase_scramble,
        notch_freq,
    );

    let tile_has_selected = |tx0: i32, ty0: i32| -> bool {
        let Some(grid) = sel_grid.as_deref() else {
            return true;
        };
        let gx0 = tx0.max(0) as usize;
        let gx1 = (tx0 + tw as i32).clamp(0, w as i32) as usize;
        let gy0 = ty0.max(0) as usize;
        let gy1 = (ty0 + th as i32).clamp(0, h as i32) as usize;
        if gx0 >= gx1 || gy0 >= gy1 {
            return false;
        }
        let bx0 = gx0 / COV_CELL;
        let bx1 = (gx1 - 1) / COV_CELL;
        let by0 = gy0 / COV_CELL;
        let by1 = (gy1 - 1) / COV_CELL;
        for by in by0..=by1 {
            let row = by * sel_w;
            for bx in bx0..=bx1 {
                if grid[row + bx] {
                    return true;
                }
            }
        }
        false
    };

    let src_rgba: &[[f32; 4]] = &frame.rgba;
    let mut acc = vec![[0.0f32; 3]; n_px];
    let stride_y = if step_y >= th { 1 } else { th.div_ceil(step_y) };
    let is_pow2 = tw.is_power_of_two() && th.is_power_of_two();

    if is_pow2 {
        // Fast zero-allocation in-place f32 radix-2 2-D FFT with R+iG complex packing
        // (4 2-D FFTs per tile instead of 6, L1-cache resident, zero per-tile allocations!)
        let plan_x = Radix2Plan32::new(tw);
        let plan_y = Radix2Plan32::new(th);
        let tile_len = tw * th;

        for py in 0..stride_y {
            // Partition `acc` into strictly disjoint vertical row-bands for safe parallel OLA!
            let mut bands: Vec<(usize, i32, usize, &mut [[f32; 3]])> = Vec::new();
            let mut rest = acc.as_mut_slice();
            let mut cur_y = 0usize;
            let mut ti_y = py;
            while ti_y < ys.len() {
                let ty0 = ys[ti_y];
                let gy0 = ty0.max(0) as usize;
                let gy1 = (ty0 + th as i32).clamp(0, h as i32) as usize;
                if gy1 > gy0 {
                    let skip = (gy0 - cur_y) * w;
                    let (_, after_skip) = rest.split_at_mut(skip);
                    let take = (gy1 - gy0) * w;
                    let (band_slice, rem) = after_skip.split_at_mut(take);
                    bands.push((ti_y, ty0, gy0, band_slice));
                    rest = rem;
                    cur_y = gy1;
                }
                ti_y += stride_y;
            }

            bands.into_par_iter().for_each(|(ti_y, ty0, gy0, band)| {
                let mut buf_rg = vec![C32::default(); tile_len];
                let mut buf_b = vec![C32::default(); tile_len];
                let mut scratch = vec![C32::default(); tile_len];
                let sy_lut: Vec<usize> = (0..th)
                    .map(|ly| (ty0 + ly as i32).clamp(0, h as i32 - 1) as usize * w)
                    .collect();

                for (ti_x, &tx0) in xs.iter().enumerate() {
                    if !tile_has_selected(tx0, ty0) {
                        continue;
                    }
                    let tile_seed = mix_hash(&[spec_seed, ti_x as u32, ti_y as u32, 0x5449_4C45]);
                    let seed_r = mix_hash(&[tile_seed, 0]);
                    let seed_g = mix_hash(&[tile_seed, 1]);
                    let seed_b = mix_hash(&[tile_seed, 2]);

                    // Pack R + i*G into `buf_rg` and B into `buf_b` in one pass
                    let sx_in_bounds = tx0 >= 0 && (tx0 as usize + tw) <= w;
                    for ly in 0..th {
                        let srow = sy_lut[ly];
                        let wy = win_y[ly];
                        let trow = ly * tw;
                        if sx_in_bounds {
                            let sx0 = tx0 as usize;
                            let src_slice = &src_rgba[srow + sx0..srow + sx0 + tw];
                            for lx in 0..tw {
                                let wa = wy * win_x[lx];
                                let px = src_slice[lx];
                                buf_rg[trow + lx] = C32::new(px[0] * wa, px[1] * wa);
                                buf_b[trow + lx] = C32::new(px[2] * wa, 0.0);
                            }
                        } else {
                            for lx in 0..tw {
                                let sx = (tx0 + lx as i32).clamp(0, w as i32 - 1) as usize;
                                let wa = wy * win_x[lx];
                                let px = src_rgba[srow + sx];
                                buf_rg[trow + lx] = C32::new(px[0] * wa, px[1] * wa);
                                buf_b[trow + lx] = C32::new(px[2] * wa, 0.0);
                            }
                        }
                    }

                    // Forward + corrupt + inverse for R+iG (2 FFTs for 2 channels)
                    fft_2d_inplace_f32(&mut buf_rg, &mut scratch, &plan_x, &plan_y, false);
                    spec_plan.corrupt_packed_rg_f32(&mut buf_rg, seed_r, seed_g);
                    fft_2d_inplace_f32(&mut buf_rg, &mut scratch, &plan_x, &plan_y, true);

                    // Forward + corrupt + inverse for B
                    fft_2d_inplace_f32(&mut buf_b, &mut scratch, &plan_x, &plan_y, false);
                    spec_plan.corrupt_single_f32(&mut buf_b, seed_b);
                    fft_2d_inplace_f32(&mut buf_b, &mut scratch, &plan_x, &plan_y, true);

                    // Direct overlap-add into disjoint row-band
                    let lx_start = (-tx0).max(0) as usize;
                    let lx_end = (w as i32 - tx0).clamp(0, tw as i32) as usize;
                    for ly in 0..th {
                        let gy_i = ty0 + ly as i32;
                        if gy_i < 0 || gy_i >= h as i32 {
                            continue;
                        }
                        let wy = win_y[ly];
                        let band_row = (gy_i as usize - gy0) * w;
                        let trow = ly * tw;
                        for lx in lx_start..lx_end {
                            let gx = (tx0 + lx as i32) as usize;
                            let ws = wy * win_x[lx];
                            let rg = buf_rg[trow + lx];
                            let b = buf_b[trow + lx].re;
                            let dst = &mut band[band_row + gx];
                            dst[0] += rg.re * ws;
                            dst[1] += rg.im * ws;
                            dst[2] += b * ws;
                        }
                    }
                }
            });
        }
    } else {
        // Non-power-of-two fallback (only hit for tiny frames with w < 64 or h < 64 non-pow2)
        fn fft_2d_local_f64(data: &[C64], tw: usize, th: usize, inverse: bool) -> Vec<C64> {
            let mut tmp = vec![C64::default(); tw * th];
            for y in 0..th {
                let row = fft_1d(&data[y * tw..(y + 1) * tw], inverse);
                tmp[y * tw..(y + 1) * tw].copy_from_slice(&row);
            }
            let mut out = vec![C64::default(); tw * th];
            let mut col_in = vec![C64::default(); th];
            for x in 0..tw {
                for y in 0..th {
                    col_in[y] = tmp[y * tw + x];
                }
                let col_out = fft_1d(&col_in, inverse);
                for y in 0..th {
                    out[y * tw + x] = col_out[y];
                }
            }
            out
        }

        for py in 0..stride_y {
            let mut bands: Vec<(usize, i32, usize, &mut [[f32; 3]])> = Vec::new();
            let mut rest = acc.as_mut_slice();
            let mut cur_y = 0usize;
            let mut ti_y = py;
            while ti_y < ys.len() {
                let ty0 = ys[ti_y];
                let gy0 = ty0.max(0) as usize;
                let gy1 = (ty0 + th as i32).clamp(0, h as i32) as usize;
                if gy1 > gy0 {
                    let skip = (gy0 - cur_y) * w;
                    let (_, after_skip) = rest.split_at_mut(skip);
                    let take = (gy1 - gy0) * w;
                    let (band_slice, rem) = after_skip.split_at_mut(take);
                    bands.push((ti_y, ty0, gy0, band_slice));
                    rest = rem;
                    cur_y = gy1;
                }
                ti_y += stride_y;
            }

            bands.into_par_iter().for_each(|(ti_y, ty0, gy0, band)| {
                let mut tile_in = vec![C64::default(); tw * th];
                let mut tile_rgb = vec![[0.0f64; 3]; tw * th];
                for (ti_x, &tx0) in xs.iter().enumerate() {
                    if !tile_has_selected(tx0, ty0) {
                        continue;
                    }
                    let tile_seed = mix_hash(&[spec_seed, ti_x as u32, ti_y as u32, 0x5449_4C45]);
                    for ch in 0..3usize {
                        for ly in 0..th {
                            let sy = (ty0 + ly as i32).clamp(0, h as i32 - 1) as usize;
                            let wy = win_y[ly] as f64;
                            for lx in 0..tw {
                                let sx = (tx0 + lx as i32).clamp(0, w as i32 - 1) as usize;
                                let wa = wy * win_x[lx] as f64;
                                tile_in[ly * tw + lx] =
                                    C64::new(src_rgba[sy * w + sx][ch] as f64 * wa, 0.0);
                            }
                        }
                        let mut spec = fft_2d_local_f64(&tile_in, tw, th, false);
                        spec_plan.corrupt_single_f64(&mut spec, mix_hash(&[tile_seed, ch as u32]));
                        let inv = fft_2d_local_f64(&spec, tw, th, true);
                        for i in 0..(tw * th) {
                            tile_rgb[i][ch] = inv[i].re;
                        }
                    }
                    for ly in 0..th {
                        let gy_i = ty0 + ly as i32;
                        if gy_i < 0 || gy_i >= h as i32 {
                            continue;
                        }
                        let wy = win_y[ly] as f64;
                        let band_row = (gy_i as usize - gy0) * w;
                        for lx in 0..tw {
                            let gx_i = tx0 + lx as i32;
                            if gx_i < 0 || gx_i >= w as i32 {
                                continue;
                            }
                            let ws = wy * win_x[lx] as f64;
                            let tr = tile_rgb[ly * tw + lx];
                            let dst = &mut band[band_row + gx_i as usize];
                            dst[0] += (tr[0] * ws) as f32;
                            dst[1] += (tr[1] * ws) as f32;
                            dst[2] += (tr[2] * ws) as f32;
                        }
                    }
                }
            });
        }
    }

    // Parallel normalize + final blend directly in-place (no `rec_rgb` or `orig` clone!)
    frame
        .rgba
        .par_chunks_exact_mut(w)
        .zip(frame.damage_mask.par_chunks_exact_mut(w))
        .zip(acc.par_chunks_exact(w))
        .enumerate()
        .for_each(|(y, ((rgba_row, dmg_row), acc_row))| {
            let by = y / COV_CELL;
            let inv_wy = inv_wsum_y[y];
            for x in 0..w {
                if let Some(grid) = sel_grid.as_deref() {
                    if !grid[by * sel_w + (x / COV_CELL)] {
                        continue;
                    }
                }
                let inv_w = inv_wy * inv_wsum_x[x];
                let o = rgba_row[x];
                let a_px = acc_row[x];
                let r = if is_neutral {
                    finite_or(a_px[0] * inv_w, o[0])
                } else {
                    finite_or(a_px[0] * inv_w, o[0]).max(0.0)
                };
                let g = if is_neutral {
                    finite_or(a_px[1] * inv_w, o[1])
                } else {
                    finite_or(a_px[1] * inv_w, o[1]).max(0.0)
                };
                let b = if is_neutral {
                    finite_or(a_px[2] * inv_w, o[2])
                } else {
                    finite_or(a_px[2] * inv_w, o[2]).max(0.0)
                };
                rgba_row[x] = [
                    o[0] + (r - o[0]) * amount,
                    o[1] + (g - o[1]) * amount,
                    o[2] + (b - o[2]) * amount,
                    o[3],
                ];
                if !is_neutral {
                    dmg_row[x] = dmg_row[x].max(amount);
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glitch::settings::GlitchModuleKind;

    fn make_test_frame(w: u32, h: u32) -> GlitchFrame {
        let mut rgba = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = ((x as f32 + 0.5) / w.max(1) as f32) * 0.8 + 0.1;
                let g = ((y as f32 + 0.5) / h.max(1) as f32) * 0.7 + 0.15;
                let b = (((x + y) % 7) as f32 / 7.0) * 0.6 + 0.2;
                rgba.push([r, g, b, 1.0]);
            }
        }
        GlitchFrame::with_rgba(w, h, rgba)
    }

    #[test]
    fn glt_033_dct_neutral_identity_aligned_odd_and_tiny() {
        for &(w, h) in &[(16u32, 16u32), (13, 17), (15, 9), (1, 1)] {
            for &bs in &[4.0f32, 8.0, 16.0, 32.0] {
                for &domain in &["rgb", "ycbcr"] {
                    let orig = make_test_frame(w, h);
                    let mut frame = orig.clone();
                    let mut m = GlitchModuleInstance::new("dct_id", GlitchModuleKind::Compression);
                    m.string_params.insert("mode".into(), "dct_blocks".into());
                    m.string_params.insert("chroma_mode".into(), "444".into());
                    m.string_params.insert("color_domain".into(), domain.into());
                    m.params.insert("block_size".into(), bs);
                    m.params.insert("coverage".into(), 1.0);
                    m.params.insert("dc_gain".into(), 1.0);
                    m.params.insert("ac_low_gain".into(), 1.0);
                    m.params.insert("ac_mid_gain".into(), 1.0);
                    m.params.insert("ac_high_gain".into(), 1.0);
                    m.params.insert("ac_drop_prob".into(), 0.0);
                    m.params.insert("sign_flip_prob".into(), 0.0);
                    m.params.insert("scramble".into(), 0.0);
                    m.params.insert("quant_step".into(), 0.0);
                    m.params.insert("block_swap".into(), 0.0);

                    apply_compression(&mut frame, &m, 42, 0, h);
                    let mut max_err = 0.0f32;
                    for (a, b) in orig.rgba.iter().zip(&frame.rgba) {
                        for c in 0..4 {
                            max_err = max_err.max((a[c] - b[c]).abs());
                        }
                    }
                    assert!(
                        max_err < 1e-4,
                        "DCT neutral failed w={w} h={h} bs={bs} domain={domain}: max_err={max_err}"
                    );
                }
            }
        }
    }

    #[test]
    fn glt_033_dct_zero_amount_and_zero_quant_bypass() {
        let orig = make_test_frame(13, 11);
        let mut frame = orig.clone();
        let mut m = GlitchModuleInstance::new("dct_bp", GlitchModuleKind::Compression);
        m.params.insert("amount".into(), 0.0);
        m.params.insert("ac_drop_prob".into(), 0.9);
        apply_compression(&mut frame, &m, 7, 1, 11);
        assert_eq!(frame.rgba, orig.rgba);

        // Non-neutral chroma 420 + quant + block_swap produces finite non-NaN output
        let mut frame2 = orig.clone();
        m.params.insert("amount".into(), 1.0);
        m.params.insert("coverage".into(), 1.0);
        m.params.insert("quant_step".into(), 0.15);
        m.params.insert("block_swap".into(), 0.5);
        m.string_params.insert("chroma_mode".into(), "420".into());
        apply_compression(&mut frame2, &m, 7, 1, 11);
        assert!(frame2.rgba.iter().all(|p| p.iter().all(|v| v.is_finite())));
    }

    #[test]
    fn glt_036_dpcm_identity_mismatch_and_row_reset() {
        let orig = make_test_frame(16, 16);
        for pred in ["left", "up", "paeth"] {
            let mut f = orig.clone();
            let mut m = GlitchModuleInstance::new("dpcm_id", GlitchModuleKind::Compression);
            m.string_params.insert("mode".into(), "dpcm".into());
            m.string_params.insert("predictor".into(), pred.into());
            m.string_params.insert("recon_predictor".into(), pred.into());
            m.params.insert("coverage".into(), 1.0);
            m.params.insert("dpcm_residual_gain".into(), 1.0);
            m.params.insert("dpcm_quant".into(), 0.0);
            m.params.insert("dpcm_reset_rows".into(), 4.0);
            apply_compression(&mut f, &m, 11, 0, 16);
            let max_err = orig
                .rgba
                .iter()
                .zip(&f.rgba)
                .map(|(a, b)| (a[0] - b[0]).abs().max((a[1] - b[1]).abs()).max((a[2] - b[2]).abs()))
                .fold(0.0f32, f32::max);
            assert!(max_err < 1e-4, "DPCM neutral identity failed for {pred}: {max_err}");
        }

        // Deliberate mismatch (`left` encode vs `up` decode) diverges intentionally,
        // while row-reset boundary `(x=0, y % reset_rows == 0)` reconstructs cleanly!
        let mut f_mis = orig.clone();
        let mut m = GlitchModuleInstance::new("dpcm_mis", GlitchModuleKind::Compression);
        m.string_params.insert("mode".into(), "dpcm".into());
        m.string_params.insert("predictor".into(), "left".into());
        m.string_params.insert("recon_predictor".into(), "up".into());
        m.params.insert("coverage".into(), 1.0);
        m.params.insert("dpcm_residual_gain".into(), 1.0);
        m.params.insert("dpcm_quant".into(), 0.0);
        m.params.insert("dpcm_reset_rows".into(), 4.0);
        apply_compression(&mut f_mis, &m, 11, 0, 16);

        let diff_sum: f32 = orig
            .rgba
            .iter()
            .zip(&f_mis.rgba)
            .map(|(a, b)| (a[0] - b[0]).abs())
            .sum();
        assert!(diff_sum > 1.0, "Predictor mismatch should intentionally diverge");
        for ry in [0usize, 4, 8, 12] {
            let err = (f_mis.rgba[ry * 16][0] - orig.rgba[ry * 16][0]).abs();
            assert!(err < 1e-4, "Reset row {ry} col 0 must reset cleanly, err={err}");
        }
    }

    #[test]
    fn glt_034_bit_damage_depths_ops_hdr_and_zero_mask_bypass() {
        // Zero plane_mask => exact bit-for-bit bypass including HDR > 1.0 (zero float-to-int roundtrip!)
        let mut hdr = make_test_frame(8, 8);
        hdr.rgba[0] = [2.3456789, 1.8765432, 0.1234567, 1.0];
        let hdr_orig = hdr.clone();
        let mut m0 = GlitchModuleInstance::new("bit0", GlitchModuleKind::BitDamage);
        m0.params.insert("plane_mask".into(), 0.0);
        m0.params.insert("coverage".into(), 1.0);
        apply_bit_damage(&mut hdr, &m0, 9, 0, 0, None);
        assert_eq!(hdr.rgba[0], hdr_orig.rgba[0]);

        // Preserve residual keeps HDR over-range > 1.0 intact
        let mut hdr2 = hdr_orig.clone();
        let mut m_hdr = GlitchModuleInstance::new("bit_hdr", GlitchModuleKind::BitDamage);
        m_hdr.string_params.insert("op".into(), "xor".into());
        m_hdr.string_params.insert("hdr_mode".into(), "preserve_residual".into());
        m_hdr.params.insert("bit_depth".into(), 10.0);
        m_hdr.params.insert("plane_mask".into(), 0x3FF as f32);
        m_hdr.params.insert("operand".into(), 0x0F as f32);
        m_hdr.params.insert("coverage".into(), 1.0);
        apply_bit_damage(&mut hdr2, &m_hdr, 9, 0, 0, None);
        assert!(hdr2.rgba[0][0] > 2.0, "preserve_residual must keep HDR residual > 1.0");

        // All depths {8, 10, 16} & ops including extreme shifts never panic and XOR twice restores
        for &depth in &[8.0f32, 10.0, 16.0] {
            let full = ((1u32 << (depth as u32)) - 1) as f32;
            let orig = make_test_frame(7, 5);
            let mut f = orig.clone();
            let mut mx = GlitchModuleInstance::new("bit_xor", GlitchModuleKind::BitDamage);
            mx.string_params.insert("op".into(), "xor".into());
            mx.string_params.insert("hdr_mode".into(), "clamp_code_range".into());
            mx.params.insert("bit_depth".into(), depth);
            mx.params.insert("plane_mask".into(), full);
            mx.params.insert("operand".into(), 170.0);
            mx.params.insert("coverage".into(), 1.0);
            apply_bit_damage(&mut f, &mx, 1, 0, 0, None);
            apply_bit_damage(&mut f, &mx, 1, 0, 0, None);
            let tol = 1.0 / full + 1e-4;
            for (a, b) in orig.rgba.iter().zip(&f.rgba) {
                assert!((a[0] - b[0]).abs() <= tol, "XOR twice mismatch at depth={depth}");
            }

            // Exercise every op including displace with history and out-of-range shift_bits
            let mut hist = HashMap::new();
            hist.insert(0i64, orig.rgba.clone());
            for op in [
                "extract", "mask", "xor", "and", "or", "invert", "rotate", "shift", "swap",
                "displace",
            ] {
                let mut ff = orig.clone();
                mx.string_params.insert("op".into(), op.into());
                mx.params.insert("shift_bits".into(), 32.0);
                mx.params.insert("displace_x".into(), 2.0);
                mx.params.insert("displace_y".into(), -1.0);
                mx.params.insert("delay_frames".into(), 1.0);
                apply_bit_damage(&mut ff, &mx, 2, 0, 1, Some(&hist));
                assert!(ff.rgba.iter().all(|p| p.iter().all(|v| v.is_finite())));
            }
        }
    }

    #[test]
    fn glt_035_spectral_neutral_symmetry_and_directional_isolation() {
        // Neutral identity for window = none, hann, rect on aligned, odd, and 1x1 frames
        for &(w, h) in &[(16u32, 16u32), (13, 17), (1, 1)] {
            for win in ["none", "hann", "rect"] {
                let orig = make_test_frame(w, h);
                let mut f = orig.clone();
                let mut m = GlitchModuleInstance::new("spec_id", GlitchModuleKind::SpectralDamage);
                m.string_params.insert("mode".into(), "neutral".into());
                m.string_params.insert("window".into(), win.into());
                m.params.insert("amount".into(), 1.0);
                m.params.insert("coverage".into(), 1.0);
                apply_spectral_damage(&mut f, &m, 5, 0);
                let max_err = orig
                    .rgba
                    .iter()
                    .zip(&f.rgba)
                    .map(|(a, b)| (a[0] - b[0]).abs().max((a[1] - b[1]).abs()).max((a[2] - b[2]).abs()))
                    .fold(0.0f32, f32::max);
                assert!(
                    max_err < 1e-4,
                    "Spectral neutral failed w={w} h={h} win={win}: max_err={max_err}"
                );
            }
        }

        // Amount == 0 exact bypass
        let orig = make_test_frame(16, 16);
        let mut fb = orig.clone();
        let mut mb = GlitchModuleInstance::new("spec_bp", GlitchModuleKind::SpectralDamage);
        mb.string_params.insert("mode".into(), "phase_scramble".into());
        mb.params.insert("amount".into(), 0.0);
        apply_spectral_damage(&mut fb, &mb, 5, 0);
        assert_eq!(fb.rgba, orig.rgba);

        // Directional sinusoid isolation: horizontal wave (freq along X -> angle 0 deg) attenuated
        // by sector_angle_deg=0, while vertical wave (freq along Y -> angle 90 deg) preserved!
        let (w, h) = (32u32, 32u32);
        let mut h_wave = Vec::with_capacity((w * h) as usize);
        let mut v_wave = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let hv = 0.5 + 0.4 * (std::f32::consts::TAU * 4.0 * x as f32 / w as f32).cos();
                let vv = 0.5 + 0.4 * (std::f32::consts::TAU * 4.0 * y as f32 / h as f32).cos();
                h_wave.push([hv, hv, hv, 1.0]);
                v_wave.push([vv, vv, vv, 1.0]);
            }
        }
        let mut fh = GlitchFrame::with_rgba(w, h, h_wave);
        let mut fv = GlitchFrame::with_rgba(w, h, v_wave);
        let mut ms = GlitchModuleInstance::new("spec_sec", GlitchModuleKind::SpectralDamage);
        ms.string_params.insert("mode".into(), "sector_gain".into());
        ms.string_params.insert("window".into(), "none".into());
        ms.params.insert("band_low".into(), 0.02);
        ms.params.insert("band_high".into(), 0.95);
        ms.params.insert("sector_angle_deg".into(), 0.0);
        ms.params.insert("sector_width_deg".into(), 30.0);
        ms.params.insert("band_gain".into(), 0.0);
        ms.params.insert("coverage".into(), 1.0);

        apply_spectral_damage(&mut fh, &ms, 9, 0);
        apply_spectral_damage(&mut fv, &ms, 9, 0);

        let var = |fr: &GlitchFrame| -> f32 {
            let mean: f32 = fr.rgba.iter().map(|p| p[0]).sum::<f32>() / fr.rgba.len() as f32;
            fr.rgba.iter().map(|p| (p[0] - mean).powi(2)).sum::<f32>() / fr.rgba.len() as f32
        };
        assert!(var(&fh) < 1e-4, "Horizontal sinusoid should be attenuated to DC, var={}", var(&fh));
        assert!(var(&fv) > 0.05, "Vertical sinusoid should survive 0-deg sector cut, var={}", var(&fv));
    }
}
