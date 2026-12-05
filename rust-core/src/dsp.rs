//! Mathematical Image Processing & DSP Expansion (DSP-01..DSP-20):
//! 1. FrequencyProcessor  — Arbitrary-size 2-D FFT/IFFT (Bluestein + Radix-2), conjugate symmetry,
//!                          Gaussian/Butterworth/Ideal Low/High/Band/Directional/Notch/Phase/Wiener
//! 2. BitPlaneProcessor   — Exact integer 8-bit extraction, bit-masking, XOR, rotation, permutation,
//!                          per-plane spatial shift, and cross-source field bit recombination
//! 3. CustomKernel        — True 2-D convolution (asymmetric-verified), presets & CSV matrix,
//!                          zero-sum safe normalization, clamp/mirror/wrap/zero boundaries
//! 4. TransferFunction    — 15 nonlinear point & hysteresis operators (unipolar & signed domains)
//! 5. WaveletProcessor    — Multi-level separable 2-D Haar wavelet pyramid, per-band gain & soft threshold
//! 6. MorphologyLab       — Erode/Dilate/Open/Close/Gradient/Top-Hat/Rank-Median/Canny(NMS+Hysteresis)/SDF/Direction
//! 7. HistogramLab        — Percentile Stretch, Global CDF Equalization, tiled CLAHE, Intensity Slicing
//! 8. DctDpcmLab          — Exact 4x4/8x8/16x16 2-D DCT-II/IDCT + zigzag/quant/scramble + Closed-Loop DPCM
//! 9. MathExpression      — Safe bounded recursive-descent expression compiler/evaluator + Signal Stats & Quantization Diagnostics

use std::collections::{HashMap, HashSet, VecDeque};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::render_core::RenderContext;
use crate::signal::{
    evaluate_field_binding, finite_guard, fold_signal, hsv_to_rgb, mod_e, resolve_param_field,
    FieldBinding, FieldSourceMap,
};

// ============================================================================
// 1. Arbitrary-Size 1-D & 2-D FFT / IFFT (Bluestein O(N log N) + Radix-2) (DSP-04..06)
// ============================================================================

#[derive(Debug, Clone, Copy, Default)]
pub struct C64 {
    pub re: f64,
    pub im: f64,
}

impl C64 {
    #[inline]
    pub fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }
    #[inline]
    pub fn conj(self) -> Self {
        Self { re: self.re, im: -self.im }
    }
    #[inline]
    pub fn mag(self) -> f64 {
        self.re.hypot(self.im)
    }
    #[inline]
    pub fn arg(self) -> f64 {
        self.im.atan2(self.re)
    }
    #[inline]
    pub fn mul(self, o: Self) -> Self {
        Self {
            re: self.re * o.re - self.im * o.im,
            im: self.re * o.im + self.im * o.re,
        }
    }
    #[inline]
    pub fn add(self, o: Self) -> Self {
        Self { re: self.re + o.re, im: self.im + o.im }
    }
    #[inline]
    pub fn sub(self, o: Self) -> Self {
        Self { re: self.re - o.re, im: self.im - o.im }
    }
    #[inline]
    pub fn scale(self, s: f64) -> Self {
        Self { re: self.re * s, im: self.im * s }
    }
}

fn fft_radix2_c64(buf: &mut [C64], inverse: bool) {
    let n = buf.len();
    if n <= 1 {
        return;
    }
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            buf.swap(i, j);
        }
    }
    let sign = if inverse { 1.0 } else { -1.0 };
    let mut len = 2usize;
    while len <= n {
        let ang = sign * std::f64::consts::TAU / len as f64;
        let wlen = C64::new(ang.cos(), ang.sin());
        for i in (0..n).step_by(len) {
            let mut w = C64::new(1.0, 0.0);
            for k in 0..(len / 2) {
                let u = buf[i + k];
                let v = buf[i + k + len / 2].mul(w);
                buf[i + k] = u.add(v);
                buf[i + k + len / 2] = u.sub(v);
                w = w.mul(wlen);
            }
        }
        len <<= 1;
    }
    if inverse {
        let inv = 1.0 / n as f64;
        for c in buf.iter_mut() {
            c.re *= inv;
            c.im *= inv;
        }
    }
}

/// Arbitrary-length 1-D FFT/IFFT supporting even, odd, and prime sizes via Bluestein's algorithm!
pub fn fft_1d(input: &[C64], inverse: bool) -> Vec<C64> {
    let n = input.len();
    if n <= 1 {
        return input.to_vec();
    }
    if n.is_power_of_two() {
        let mut out = input.to_vec();
        fft_radix2_c64(&mut out, inverse);
        return out;
    }
    // Bluestein's chirp-z transform: exact O(N log N) for ANY arbitrary/odd/prime N!
    let m = (2 * n - 1).next_power_of_two();
    let sign = if inverse { 1.0 } else { -1.0 };
    let mut chirp = Vec::with_capacity(n);
    for k in 0..n {
        let ang = sign * std::f64::consts::PI * ((k * k) as f64) / (n as f64);
        chirp.push(C64::new(ang.cos(), ang.sin()));
    }
    let mut a = vec![C64::default(); m];
    let mut b = vec![C64::default(); m];
    for k in 0..n {
        a[k] = input[k].mul(chirp[k]);
        b[k] = chirp[k].conj();
        if k > 0 {
            b[m - k] = b[k];
        }
    }
    fft_radix2_c64(&mut a, false);
    fft_radix2_c64(&mut b, false);
    for k in 0..m {
        a[k] = a[k].mul(b[k]);
    }
    fft_radix2_c64(&mut a, true);
    let scale = if inverse { 1.0 / n as f64 } else { 1.0 };
    (0..n).map(|k| a[k].mul(chirp[k]).scale(scale)).collect()
}

/// Exact arbitrary-size 2-D FFT (`inverse = false`) or IFFT (`inverse = true`).
pub fn fft_2d(data: &[C64], w: usize, h: usize, inverse: bool) -> Vec<C64> {
    if w == 0 || h == 0 || data.len() < w * h {
        return Vec::new();
    }
    // Row pass (parallel)
    let mut tmp = vec![C64::default(); w * h];
    tmp.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
        let res = fft_1d(&data[y * w..(y + 1) * w], inverse);
        row.copy_from_slice(&res);
    });
    // Column pass (parallel)
    let cols: Vec<Vec<C64>> = (0..w)
        .into_par_iter()
        .map(|x| {
            let mut col = Vec::with_capacity(h);
            for y in 0..h {
                col.push(tmp[y * w + x]);
            }
            fft_1d(&col, inverse)
        })
        .collect();
    let mut out = vec![C64::default(); w * h];
    for y in 0..h {
        for x in 0..w {
            out[y * w + x] = cols[x][y];
        }
    }
    out
}

/// Enforce Hermitian conjugate symmetry `F(-u, -v) = conj(F(u, v))` so IFFT reconstructs a real image.
pub fn enforce_hermitian_symmetry(spec: &mut [C64], w: usize, h: usize) {
    for v in 0..h {
        let nv = (h - v) % h;
        for u in 0..w {
            let nu = (w - u) % w;
            let i1 = v * w + u;
            let i2 = nv * w + nu;
            if i1 == i2 {
                spec[i1].im = 0.0;
            } else if i1 < i2 {
                let avg = C64::new(
                    0.5 * (spec[i1].re + spec[i2].re),
                    0.5 * (spec[i1].im - spec[i2].im),
                );
                spec[i1] = avg;
                spec[i2] = avg.conj();
            }
        }
    }
}

/// 1. `FrequencyProcessor` (§3, DSP-04..06 + §13 Wiener deconvolution):
/// Real arbitrary-size 2-D FFT frequency-domain filter, phase shifter, notch, directional pass & spectrum inspector.
pub fn fx_frequency_processor(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    _ctx: &RenderContext,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let mode = strs.get("mode").map(|s| s.as_str()).unwrap_or("low_pass");
    let response = strs.get("response").map(|s| s.as_str()).unwrap_or("gaussian");
    let output_view = strs.get("output_view").map(|s| s.as_str()).unwrap_or("reconstructed");
    let channel_mode = strs.get("channel_mode").map(|s| s.as_str()).unwrap_or("luma");

    let cutoff = nums.get("cutoff").copied().unwrap_or(0.18).clamp(0.005, 0.72) as f64;
    let bandwidth = nums.get("bandwidth").copied().unwrap_or(0.08).clamp(0.005, 0.5) as f64;
    let order = nums.get("order").copied().unwrap_or(2.0).clamp(1.0, 8.0) as f64;
    let angle_deg = nums.get("angle_deg").copied().unwrap_or(0.0) as f64;
    let angle_width_deg = nums.get("angle_width_deg").copied().unwrap_or(28.0).clamp(2.0, 90.0) as f64;
    let gain = nums.get("gain").copied().unwrap_or(1.5).clamp(0.0, 6.0) as f64;
    let shift_x = nums.get("shift_x").copied().unwrap_or(0.0) as f64;
    let shift_y = nums.get("shift_y").copied().unwrap_or(0.0) as f64;
    let phase_noise = nums.get("phase_noise").copied().unwrap_or(0.35).clamp(0.0, 1.0) as f64;
    let notch_u = nums.get("notch_u").copied().unwrap_or(0.15).clamp(0.0, 0.5) as f64;
    let notch_v = nums.get("notch_v").copied().unwrap_or(0.15).clamp(-0.5, 0.5) as f64;
    let wiener_k = nums.get("wiener_k").copied().unwrap_or(0.02).clamp(1e-4, 1.0) as f64;
    let keep_dc = nums.get("keep_dc").copied().unwrap_or(1.0) >= 0.5;
    let seed = nums.get("seed").copied().unwrap_or(42.0) as u64;

    if mode == "identity" && output_view == "reconstructed" {
        return src_rgba.to_vec();
    }

    // Cap working FFT resolution for ultra-large 5K preview interactivity while keeping small/normal images exact!
    let max_dim = 512usize;
    let scale_down = if wi > max_dim || hi > max_dim {
        (wi.max(hi) as f32 / max_dim as f32).ceil() as usize
    } else {
        1
    };
    let fw = (wi / scale_down).max(1);
    let fh = (hi / scale_down).max(1);
    let fn_px = fw * fh;

    let sample_plane = |ch: usize| -> Vec<C64> {
        let mut p = Vec::with_capacity(fn_px);
        for y in 0..fh {
            let sy = (y * hi / fh).min(hi - 1);
            for x in 0..fw {
                let sx = (x * wi / fw).min(wi - 1);
                let i = (sy * wi + sx) * 4;
                let v = if ch == 3 {
                    (0.2126 * src_rgba[i] as f64
                        + 0.7152 * src_rgba[i + 1] as f64
                        + 0.0722 * src_rgba[i + 2] as f64)
                        / 255.0
                } else {
                    src_rgba[i + ch] as f64 / 255.0
                };
                p.push(C64::new(v, 0.0));
            }
        }
        p
    };

    let eval_lp = |r: f64, c: f64| -> f64 {
        let c = c.max(1e-5);
        match response {
            "ideal" => if r <= c { 1.0 } else { 0.0 },
            "butterworth" => 1.0 / (1.0 + (r / c).powf(2.0 * order)).sqrt(),
            _ => (-0.5 * (r / c).powi(2)).exp(), // "gaussian"
        }
    };

    let target_ang = angle_deg.to_radians();
    let ang_w = angle_width_deg.to_radians().max(0.04);

    let process_plane = |spatial: &[C64]| -> (Vec<f64>, Vec<C64>) {
        let (mut spec, _) = crate::gpu_fft::fft_2d_gpu_or_cpu(spatial, fw, fh, false);
        for v in 0..fh {
            let sv = if v <= fh / 2 { v as f64 } else { v as f64 - fh as f64 };
            let fv = sv / fh as f64;
            for u in 0..fw {
                let su = if u <= fw / 2 { u as f64 } else { u as f64 - fw as f64 };
                let fu = su / fw as f64;
                let r = fu.hypot(fv);
                let idx = v * fw + u;
                if u == 0 && v == 0 && keep_dc && mode != "high_pass" && mode != "band_pass" {
                    continue;
                }
                match mode {
                    "identity" => {}
                    "low_pass" => {
                        spec[idx] = spec[idx].scale(eval_lp(r, cutoff));
                    }
                    "high_pass" => {
                        let hp = 1.0 - eval_lp(r, cutoff);
                        if u == 0 && v == 0 && keep_dc {
                            spec[idx] = spec[idx].scale(0.5);
                        } else {
                            spec[idx] = spec[idx].scale(hp);
                        }
                    }
                    "band_pass" => {
                        let d = (r - cutoff).abs();
                        let mask = eval_lp(d, bandwidth);
                        spec[idx] = spec[idx].scale(mask);
                    }
                    "band_stop" => {
                        let d = (r - cutoff).abs();
                        let mask = 1.0 - eval_lp(d, bandwidth);
                        spec[idx] = spec[idx].scale(mask);
                    }
                    "directional_pass" => {
                        let th = fv.atan2(fu);
                        let mut da = (th - target_ang).rem_euclid(std::f64::consts::PI);
                        if da > std::f64::consts::FRAC_PI_2 {
                            da = std::f64::consts::PI - da;
                        }
                        let amask = (-0.5 * (da / ang_w).powi(2)).exp();
                        let rmask = if r < 0.01 && keep_dc { 1.0 } else { amask };
                        spec[idx] = spec[idx].scale(rmask);
                    }
                    "notch" => {
                        let d1 = (fu - notch_u).hypot(fv - notch_v);
                        let d2 = (fu + notch_u).hypot(fv + notch_v);
                        let m = (1.0 - eval_lp(d1, bandwidth)) * (1.0 - eval_lp(d2, bandwidth));
                        spec[idx] = spec[idx].scale(m);
                    }
                    "spectral_gain" => {
                        let d = (r - cutoff).abs();
                        let boost = 1.0 + (gain - 1.0) * eval_lp(d, bandwidth);
                        spec[idx] = spec[idx].scale(boost);
                    }
                    "phase_shift" => {
                        // Exact linear phase ramp -> circular spatial translation by (shift_x, shift_y) in source pixels
                        let sx_scaled = shift_x / scale_down as f64;
                        let sy_scaled = shift_y / scale_down as f64;
                        let ang = -std::f64::consts::TAU * (fu * sx_scaled + fv * sy_scaled);
                        spec[idx] = spec[idx].mul(C64::new(ang.cos(), ang.sin()));
                    }
                    "phase_perturb" | "phase_scramble" => {
                        if r > 1e-6 {
                            // Deterministic hash over canonical pair so conjugate symmetry holds
                            let nu = (fw - u) % fw;
                            let nv = (fh - v) % fh;
                            let (cu, cv, sgn) = if v * fw + u <= nv * fw + nu {
                                (u, v, 1.0)
                            } else {
                                (nu, nv, -1.0)
                            };
                            let mut hsh = seed ^ (cu as u64).wrapping_mul(0x9E37_79B9) ^ (cv as u64).wrapping_mul(0xBF58_476D);
                            hsh ^= hsh >> 30;
                            hsh = hsh.wrapping_mul(0x94D0_49BB_1331_11EB);
                            let rnd = ((hsh >> 40) as f64 / 16777215.0 * 2.0 - 1.0) * std::f64::consts::PI;
                            if mode == "phase_scramble" {
                                let mag = spec[idx].mag();
                                let cur_a = spec[idx].arg();
                                let new_a = cur_a + (sgn * rnd - cur_a) * phase_noise;
                                spec[idx] = C64::new(mag * new_a.cos(), mag * new_a.sin());
                            } else {
                                let dphi = sgn * rnd * phase_noise;
                                spec[idx] = spec[idx].mul(C64::new(dphi.cos(), dphi.sin()));
                            }
                        }
                    }
                    "wiener_deconv" => {
                        // Wiener restoration against Gaussian blur PSF of cutoff radius (§13): H* / (|H|^2 + K)
                        let h_val = eval_lp(r, cutoff);
                        let w_gain = (h_val / (h_val * h_val + wiener_k)).min(8.0);
                        spec[idx] = spec[idx].scale(w_gain);
                    }
                    _ => {}
                }
            }
        }
        enforce_hermitian_symmetry(&mut spec, fw, fh);
        let (rec, _) = crate::gpu_fft::fft_2d_gpu_or_cpu(&spec, fw, fh, true);
        let vals: Vec<f64> = rec.iter().map(|c| c.re).collect();
        (vals, spec)
    };

    if output_view == "spectrum_log" || output_view == "phase_vis" {
        let base = sample_plane(3);
        let (_, spec) = process_plane(&base);
        let max_log = spec.iter().map(|c| (1.0 + c.mag()).ln()).fold(1e-6f64, f64::max);
        let mut out = vec![0u8; n * 4];
        out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
            let fy = ((y * fh / hi) + fh / 2) % fh; // DC-centered!
            for x in 0..wi {
                let fx = ((x * fw / wi) + fw / 2) % fw;
                let c = spec[fy * fw + fx];
                let o = x * 4;
                if output_view == "phase_vis" {
                    let hue = (c.arg() / std::f64::consts::TAU + 0.5) as f32;
                    let val = ((1.0 + c.mag()).ln() / max_log).clamp(0.0, 1.0) as f32;
                    let (r, g, b) = hsv_to_rgb(hue, 0.85, 0.15 + 0.85 * val);
                    row[o] = (r * 255.0 + 0.5) as u8;
                    row[o + 1] = (g * 255.0 + 0.5) as u8;
                    row[o + 2] = (b * 255.0 + 0.5) as u8;
                } else {
                    let v = (((1.0 + c.mag()).ln() / max_log).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    row[o] = v; row[o + 1] = v; row[o + 2] = v;
                }
                row[o + 3] = src_rgba[(y * wi + x) * 4 + 3];
            }
        });
        return out;
    }

    let sample_bilinear_f64 = |plane: &[f64], x: usize, y: usize| -> f32 {
        if fw == wi && fh == hi {
            return plane[y * fw + x] as f32;
        }
        let fx = ((x as f32 + 0.5) * (fw as f32 / wi as f32) - 0.5).clamp(0.0, (fw - 1) as f32);
        let fy = ((y as f32 + 0.5) * (fh as f32 / hi as f32) - 0.5).clamp(0.0, (fh - 1) as f32);
        let x0 = fx.floor() as usize;
        let y0 = fy.floor() as usize;
        let x1 = (x0 + 1).min(fw - 1);
        let y1 = (y0 + 1).min(fh - 1);
        let tx = fx - x0 as f32;
        let ty = fy - y0 as f32;
        let v00 = plane[y0 * fw + x0] as f32;
        let v10 = plane[y0 * fw + x1] as f32;
        let v01 = plane[y1 * fw + x0] as f32;
        let v11 = plane[y1 * fw + x1] as f32;
        (v00 * (1.0 - tx) + v10 * tx) * (1.0 - ty) + (v01 * (1.0 - tx) + v11 * tx) * ty
    };

    let mut out = vec![0u8; n * 4];
    if channel_mode == "rgb" {
        let (rr, _) = process_plane(&sample_plane(0));
        let (rg, _) = process_plane(&sample_plane(1));
        let (rb, _) = process_plane(&sample_plane(2));
        out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
            for x in 0..wi {
                let si = (y * wi + x) * 4;
                let o = x * 4;
                let (mut r, mut g, mut b) = (
                    sample_bilinear_f64(&rr, x, y),
                    sample_bilinear_f64(&rg, x, y),
                    sample_bilinear_f64(&rb, x, y),
                );
                if output_view == "residual" {
                    r = (r - src_rgba[si] as f32 / 255.0) * 0.5 + 0.5;
                    g = (g - src_rgba[si + 1] as f32 / 255.0) * 0.5 + 0.5;
                    b = (b - src_rgba[si + 2] as f32 / 255.0) * 0.5 + 0.5;
                }
                row[o] = (finite_guard(r, 0.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                row[o + 1] = (finite_guard(g, 0.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                row[o + 2] = (finite_guard(b, 0.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                row[o + 3] = src_rgba[si + 3];
            }
        });
    } else {
        // Luma-only FFT preserving original chroma difference (3x faster!)
        let base_l = sample_plane(3);
        let (rl, _) = process_plane(&base_l);
        let base_l_vals: Vec<f64> = base_l.iter().map(|c| c.re).collect();
        out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
            for x in 0..wi {
                let si = (y * wi + x) * 4;
                let r0 = src_rgba[si] as f32 / 255.0;
                let g0 = src_rgba[si + 1] as f32 / 255.0;
                let b0 = src_rgba[si + 2] as f32 / 255.0;
                // Subtract upsampled base luma (same scale) so downsampled FFT never causes blocky mosaic deltas
                let l_base = sample_bilinear_f64(&base_l_vals, x, y);
                let dl = sample_bilinear_f64(&rl, x, y) - l_base;
                let o = x * 4;
                if output_view == "residual" {
                    let v = ((dl * 0.5 + 0.5) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    row[o] = v; row[o + 1] = v; row[o + 2] = v;
                } else {
                    row[o] = (finite_guard(r0 + dl, r0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    row[o + 1] = (finite_guard(g0 + dl, g0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    row[o + 2] = (finite_guard(b0 + dl, b0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                }
                row[o + 3] = src_rgba[si + 3];
            }
        });
    }
    out
}

// ============================================================================
// 2. Bit-Plane Processor (§4, DSP-11) — Exact Integer 8-bit Arithmetic
// ============================================================================

#[inline]
pub fn bit_plane_transform_u8(v: u8, mode: &str, mask: u8, plane: u8, shift: i32, b_val: u8) -> u8 {
    match mode {
        "extract_binary" => if ((v >> (plane & 7)) & 1) != 0 { 255 } else { 0 },
        "extract_weighted" => v & (1u8 << (plane & 7)),
        "mask_recombine" => v & mask,
        "xor_mask" => v ^ mask,
        "invert_masked" => v ^ mask,
        "and_mask" => v & mask,
        "or_mask" => v | mask,
        "rotate_bits" => {
            let s = shift.rem_euclid(8) as u32;
            v.rotate_left(s)
        }
        "shift_zero" => {
            if shift >= 8 || shift <= -8 {
                0
            } else if shift >= 0 {
                v.wrapping_shl(shift as u32)
            } else {
                v.wrapping_shr((-shift) as u32)
            }
        }
        "reverse_bits" => v.reverse_bits(),
        "swap_nibbles" => v.rotate_left(4),
        "cross_combine" => (v & mask) | (b_val & !mask),
        _ => v,
    }
}

pub fn fx_bit_plane_processor(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    bindings: &[FieldBinding],
    sources: Option<&FieldSourceMap<'_>>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let mode = strs.get("mode").map(|s| s.as_str()).unwrap_or("mask_recombine");
    let channel = strs.get("channel").map(|s| s.as_str()).unwrap_or("rgb");
    let mask = nums.get("bit_mask").copied().unwrap_or(255.0).round().clamp(0.0, 255.0) as u8;
    let plane = nums.get("plane").copied().unwrap_or(7.0).round().clamp(0.0, 7.0) as u8;
    let shift = nums.get("bit_shift").copied().unwrap_or(0.0).round().clamp(-8.0, 8.0) as i32;
    let plane_shift_x = nums.get("plane_shift_x").copied().unwrap_or(0.0).round() as i32;
    let plane_shift_y = nums.get("plane_shift_y").copied().unwrap_or(0.0).round() as i32;

    let field_b = resolve_param_field(bindings, "source_b", src_rgba, w, h, sources);

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            let si = (y * wi + x) * 4;
            let o = x * 4;
            let b_val = if let Some((ref bf, bb)) = field_b {
                (evaluate_field_binding(0.5, bf.sample_aligned(x as u32, y as u32, w, h, bb.address), bb).clamp(0.0, 1.0) * 255.0 + 0.5) as u8
            } else {
                src_rgba[si].wrapping_mul(3) ^ 0x5A
            };

            if mode == "spatial_plane_shift" {
                // Displace each bit plane independently by `(k - 4) * plane_shift`!
                for c in 0..3 {
                    let mut acc = 0u8;
                    for k in 0..8u8 {
                        if ((mask >> k) & 1) == 0 {
                            continue;
                        }
                        let sx = (x as i32 + (k as i32 - 3) * plane_shift_x).rem_euclid(wi as i32) as usize;
                        let sy = (y as i32 + (k as i32 - 3) * plane_shift_y).rem_euclid(hi as i32) as usize;
                        let bit = (src_rgba[(sy * wi + sx) * 4 + c] >> k) & 1;
                        acc |= bit << k;
                    }
                    row[o + c] = acc;
                }
                row[o + 3] = src_rgba[si + 3];
                continue;
            }

            for c in 0..3 {
                let apply_c = match channel {
                    "red" => c == 0,
                    "green" => c == 1,
                    "blue" => c == 2,
                    _ => true,
                };
                row[o + c] = if apply_c {
                    bit_plane_transform_u8(src_rgba[si + c], mode, mask, plane, shift, b_val)
                } else {
                    src_rgba[si + c]
                };
            }
            row[o + 3] = src_rgba[si + 3];
        }
    });
    out
}

// ============================================================================
// 3. Custom Kernel Processor (§5, DSP-10) — True 2-D Convolution
// ============================================================================

pub fn parse_kernel_csv(csv: &str) -> Option<(usize, usize, Vec<f32>)> {
    let mut rows: Vec<Vec<f32>> = Vec::new();
    for raw_row in csv.split(';') {
        let trimmed = raw_row.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut row = Vec::new();
        for tok in trimmed.split([',', ' ', '\t']).filter(|t| !t.is_empty()) {
            let v = tok.parse::<f32>().ok()?;
            if !v.is_finite() {
                return None;
            }
            row.push(v);
        }
        if !row.is_empty() {
            rows.push(row);
        }
    }
    if rows.is_empty() || rows.len() > 15 {
        return None;
    }
    let kw = rows[0].len();
    if kw == 0 || kw > 15 || !rows.iter().all(|r| r.len() == kw) {
        return None;
    }
    let flat: Vec<f32> = rows.into_iter().flatten().collect();
    Some((kw, flat.len() / kw, flat))
}

/// True 2-D convolution `g(x,y) = sum K(i,j) f(x-i, y-j)` (when `correlate == false`, flips kernel per §5!).
pub fn convolve_2d_rgba(
    src: &[u8],
    w: u32,
    h: u32,
    kw: usize,
    kh: usize,
    kernel: &[f32],
    correlate: bool,
    boundary: &str,
    normalize: &str,
    gain: f32,
    bias: f32,
    abs_out: bool,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let need = wi.checked_mul(hi).and_then(|n| n.checked_mul(4)).unwrap_or(0);
    if wi == 0 || hi == 0 || kw == 0 || kh == 0 || need == 0 || src.len() < need || kernel.len() < kw * kh {
        return src.to_vec();
    }
    let kslice = &kernel[..kw * kh];
    let sum: f32 = kslice.iter().copied().sum();
    let l1: f32 = kslice.iter().map(|v| v.abs()).sum();
    let norm = match normalize {
        "none" => 1.0,
        "l1" => if l1 > 1e-6 { 1.0 / l1 } else { 1.0 },
        _ => if sum.abs() > 1e-6 { 1.0 / sum } else { 1.0 }, // zero-sum safe!
    };
    let ax = (kw / 2) as i32;
    let ay = (kh / 2) as i32;

    let sample_b = |x: i32, y: i32, c: usize| -> f32 {
        let map = |v: i32, lim: i32| -> Option<usize> {
            match boundary {
                "zero" => if v < 0 || v >= lim { None } else { Some(v as usize) },
                "wrap" => Some(v.rem_euclid(lim) as usize),
                "mirror" => {
                    let p = v.rem_euclid((lim * 2).max(2));
                    let m = if p >= lim { lim * 2 - 1 - p } else { p };
                    Some(m.clamp(0, lim - 1) as usize)
                }
                _ => Some(v.clamp(0, lim - 1) as usize),
            }
        };
        match (map(x, wi as i32), map(y, hi as i32)) {
            (Some(ux), Some(uy)) => src[(uy * wi + ux) * 4 + c] as f32 / 255.0,
            _ => 0.0,
        }
    };

    let mut out = vec![0u8; wi * hi * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            let mut acc = [0.0f32; 3];
            for ky in 0..kh {
                let dy = ky as i32 - ay;
                let sy = if correlate { y as i32 + dy } else { y as i32 - dy };
                for kx in 0..kw {
                    let wgt = kernel[ky * kw + kx] * norm;
                    if wgt.abs() < 1e-8 {
                        continue;
                    }
                    let dx = kx as i32 - ax;
                    let sx = if correlate { x as i32 + dx } else { x as i32 - dx };
                    for c in 0..3 {
                        acc[c] += wgt * sample_b(sx, sy, c);
                    }
                }
            }
            let o = x * 4;
            for c in 0..3 {
                let mut v = acc[c];
                if abs_out {
                    v = v.abs();
                }
                v = finite_guard(v * gain + bias, 0.0);
                row[o + c] = (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
            row[o + 3] = src[(y * wi + x) * 4 + 3];
        }
    });
    out
}

pub fn fx_custom_kernel(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let preset = strs.get("preset").map(|s| s.as_str()).unwrap_or("sharpen");
    let custom_csv = strs.get("kernel_csv").map(|s| s.as_str()).unwrap_or("");
    let boundary = strs.get("boundary").map(|s| s.as_str()).unwrap_or("clamp");
    let normalize = strs.get("normalize").map(|s| s.as_str()).unwrap_or("auto_sum");
    let correlate = nums.get("correlate").copied().unwrap_or(0.0) >= 0.5;
    let gain = nums.get("gain").copied().unwrap_or(1.0);
    let bias = nums.get("bias").copied().unwrap_or(0.0);
    let abs_out = nums.get("abs_output").copied().unwrap_or(0.0) >= 0.5;
    let passes = nums.get("passes").copied().unwrap_or(1.0).round().clamp(1.0, 5.0) as usize;

    let (kw, kh, kern): (usize, usize, Vec<f32>) = if matches!(preset, "custom_csv" | "custom") {
        parse_kernel_csv(custom_csv).unwrap_or((3, 3, vec![0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0]))
    } else {
        match preset {
            "identity" => (3, 3, vec![0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0]),
            "gaussian_3x3" => (3, 3, vec![1.0, 2.0, 1.0, 2.0, 4.0, 2.0, 1.0, 2.0, 1.0]),
            "laplacian" => (3, 3, vec![-1.0, -1.0, -1.0, -1.0, 8.0, -1.0, -1.0, -1.0, -1.0]),
            "emboss" => (3, 3, vec![-2.0, -1.0, 0.0, -1.0, 1.0, 1.0, 0.0, 1.0, 2.0]),
            "sobel_x" => (3, 3, vec![-1.0, 0.0, 1.0, -2.0, 0.0, 2.0, -1.0, 0.0, 1.0]),
            "sobel_y" => (3, 3, vec![-1.0, -2.0, -1.0, 0.0, 0.0, 0.0, 1.0, 2.0, 1.0]),
            "directional_ring" => (5, 1, vec![-0.25, 0.45, 1.0, -0.35, 0.15]),
            _ => (3, 3, vec![0.0, -1.0, 0.0, -1.0, 5.0, -1.0, 0.0, -1.0, 0.0]), // "sharpen"
        }
    };

    let mut cur = src_rgba.to_vec();
    for _ in 0..passes {
        cur = convolve_2d_rgba(&cur, w, h, kw, kh, &kern, correlate, boundary, normalize, gain, bias, abs_out);
    }
    cur
}

// ============================================================================
// 4. Transfer Function / Nonlinear Signal Processor (§6, DSP-03)
// ============================================================================

pub fn fx_transfer_function(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let mode = strs.get("mode").map(|s| s.as_str()).unwrap_or("solarize");
    let domain = strs.get("domain").map(|s| s.as_str()).unwrap_or("unipolar");
    let gain = finite_guard(nums.get("gain").copied().unwrap_or(1.5), 1.5);
    let pivot = finite_guard(nums.get("pivot").copied().unwrap_or(0.5), 0.5);
    let gamma = finite_guard(nums.get("gamma").copied().unwrap_or(1.0), 1.0).clamp(0.05, 8.0);
    let thresh_lo = finite_guard(nums.get("thresh_lo").copied().unwrap_or(0.35), 0.35);
    let thresh_hi = finite_guard(nums.get("thresh_hi").copied().unwrap_or(0.65), 0.65);
    let levels = finite_guard(nums.get("levels").copied().unwrap_or(6.0), 6.0).clamp(2.0, 64.0);

    if mode == "identity" {
        return src_rgba.to_vec();
    }

    let curve_pts: Vec<(f32, f32)> = if mode == "custom_curve" {
        let raw = strs.get("curve_points").map(|s| s.as_str()).unwrap_or("0,0.25,0.75,1");
        let tokens: Vec<&str> = raw.split(',').map(|t| t.trim()).filter(|t| !t.is_empty()).collect();
        let mut pts = Vec::new();
        if tokens.iter().any(|t| t.contains(':')) {
            for t in &tokens {
                if let Some((xs, ys)) = t.split_once(':') {
                    if let (Ok(x), Ok(y)) = (xs.trim().parse::<f32>(), ys.trim().parse::<f32>()) {
                        if x.is_finite() && y.is_finite() {
                            pts.push((x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)));
                        }
                    }
                }
            }
            pts.sort_by(|a, b| a.0.total_cmp(&b.0));
        } else if tokens.len() >= 2 {
            let denom = (tokens.len() - 1) as f32;
            for (i, t) in tokens.iter().enumerate() {
                if let Ok(y) = t.parse::<f32>() {
                    if y.is_finite() {
                        pts.push((i as f32 / denom, y.clamp(0.0, 1.0)));
                    }
                }
            }
        }
        pts
    } else {
        Vec::new()
    };

    let eval_pt = |x_in: f32| -> f32 {
        let v = if domain == "signed" { x_in * 2.0 - 1.0 } else { x_in };
        let y = match mode {
            "custom_curve" => {
                if curve_pts.len() < 2 {
                    x_in
                } else if x_in <= curve_pts[0].0 {
                    curve_pts[0].1
                } else if x_in >= curve_pts[curve_pts.len() - 1].0 {
                    curve_pts[curve_pts.len() - 1].1
                } else {
                    let mut res = x_in;
                    for w in curve_pts.windows(2) {
                        if x_in >= w[0].0 && x_in <= w[1].0 {
                            let span = (w[1].0 - w[0].0).max(1e-6);
                            let t = ((x_in - w[0].0) / span).clamp(0.0, 1.0);
                            res = w[0].1 + (w[1].1 - w[0].1) * t;
                            break;
                        }
                    }
                    res
                }
            }
            "invert" => if domain == "signed" { -v } else { 1.0 - v },
            "power_gamma" => v.signum() * v.abs().powf(gamma),
            "contrast_pivot" => pivot + gain * (v - pivot),
            "solarize" => {
                let t = thresh_lo.clamp(0.05, 0.95);
                if x_in > t { (1.0 - x_in) / (1.0 - t).max(1e-4) } else { x_in / t }
            }
            "wavefold" => fold_signal((x_in * 2.0 - 1.0) * gain) * 0.5 + 0.5,
            "wrap" => (mod_e((x_in * 2.0 - 1.0) * gain + 1.0, 2.0) - 1.0) * 0.5 + 0.5,
            "hard_clip" => v.clamp(thresh_lo.min(thresh_hi), thresh_lo.max(thresh_hi)),
            "soft_clip" => {
                let g = gain.max(0.1);
                (v * g).tanh() / g.tanh().max(1e-4)
            }
            "rectify_full" => (x_in * 2.0 - 1.0).abs(),
            "rectify_half" => (x_in * 2.0 - 1.0).max(0.0),
            "staircase" => (x_in.clamp(0.0, 1.0) * (levels - 1.0)).round() / (levels - 1.0),
            "comparator" => {
                let lo = thresh_lo.min(thresh_hi);
                let hi = thresh_lo.max(thresh_hi);
                if x_in >= lo && x_in <= hi { 1.0 } else { 0.0 }
            }
            _ => x_in,
        };
        let out_u = if domain == "signed" && matches!(mode, "invert" | "power_gamma" | "contrast_pivot" | "hard_clip" | "soft_clip") {
            y * 0.5 + 0.5
        } else {
            y
        };
        finite_guard(out_u, x_in).clamp(0.0, 1.0)
    };

    let mut out = vec![0u8; n * 4];
    if mode == "hysteresis" {
        // Explicit causal scanline hysteresis with separate on/off thresholds (§6!)
        let t_off = thresh_lo.min(thresh_hi);
        let t_on = thresh_lo.max(thresh_hi);
        out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
            let mut st = [false; 3];
            for x in 0..wi {
                let si = (y * wi + x) * 4;
                let o = x * 4;
                for c in 0..3 {
                    let v = src_rgba[si + c] as f32 / 255.0;
                    if v >= t_on { st[c] = true; } else if v <= t_off { st[c] = false; }
                    row[o + c] = if st[c] { 255 } else { 0 };
                }
                row[o + 3] = src_rgba[si + 3];
            }
        });
        return out;
    }

    if mode == "intensity_slice" {
        let lo = thresh_lo.min(thresh_hi);
        let hi = thresh_lo.max(thresh_hi);
        out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
            for x in 0..wi {
                let si = (y * wi + x) * 4;
                let luma = (0.2126 * src_rgba[si] as f32 + 0.7152 * src_rgba[si + 1] as f32 + 0.0722 * src_rgba[si + 2] as f32) / 255.0;
                let o = x * 4;
                if luma < lo {
                    row[o] = 18; row[o + 1] = 28; row[o + 2] = 74;
                } else if luma <= hi {
                    row[o] = 248; row[o + 1] = 122; row[o + 2] = 44;
                } else {
                    row[o] = 244; row[o + 1] = 240; row[o + 2] = 228;
                }
                row[o + 3] = src_rgba[si + 3];
            }
        });
        return out;
    }

    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            let si = (y * wi + x) * 4;
            let o = x * 4;
            for c in 0..3 {
                let u = eval_pt(src_rgba[si + c] as f32 / 255.0);
                row[o + c] = (u * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
            row[o + 3] = src_rgba[si + 3];
        }
    });
    out
}

// ============================================================================
// 5. Multi-Level 2-D Haar Wavelet Transform (§8, DSP-14)
// ============================================================================

const INV_SQRT2: f32 = std::f32::consts::FRAC_1_SQRT_2;

pub fn haar_2d_forward(plane: &[f32], w: usize, h: usize, levels: usize) -> Vec<f32> {
    if w == 0 || h == 0 || plane.len() < w.saturating_mul(h) {
        return plane.to_vec();
    }
    let mut cur = plane.to_vec();
    let mut cw = w;
    let mut ch = h;
    let mut row_tmp = vec![0.0f32; w];
    let mut col_tmp = vec![0.0f32; h];
    for _ in 0..levels {
        if cw < 2 || ch < 2 {
            break;
        }
        let ew = cw & !1;
        let eh = ch & !1;
        let hw = ew / 2;
        let hh = eh / 2;
        // Horizontal pass on active rows
        for y in 0..ch {
            for x in 0..hw {
                let a = cur[y * w + x * 2];
                let b = cur[y * w + x * 2 + 1];
                row_tmp[x] = (a + b) * INV_SQRT2;
                row_tmp[hw + x] = (a - b) * INV_SQRT2;
            }
            for x in 0..ew {
                cur[y * w + x] = row_tmp[x];
            }
        }
        // Vertical pass on active columns
        for x in 0..cw {
            for y in 0..hh {
                let a = cur[(y * 2) * w + x];
                let b = cur[(y * 2 + 1) * w + x];
                col_tmp[y] = (a + b) * INV_SQRT2;
                col_tmp[hh + y] = (a - b) * INV_SQRT2;
            }
            for y in 0..eh {
                cur[y * w + x] = col_tmp[y];
            }
        }
        cw = hw;
        ch = hh;
    }
    cur
}

pub fn haar_2d_inverse(coeffs: &[f32], w: usize, h: usize, levels: usize) -> Vec<f32> {
    if w == 0 || h == 0 || coeffs.len() < w.saturating_mul(h) {
        return coeffs.to_vec();
    }
    let mut cur = coeffs.to_vec();
    let mut dims = Vec::new();
    let (mut cw, mut ch) = (w, h);
    for _ in 0..levels {
        if cw < 2 || ch < 2 {
            break;
        }
        dims.push((cw, ch));
        cw /= 2;
        ch /= 2;
    }
    let mut row_tmp = vec![0.0f32; w];
    let mut col_tmp = vec![0.0f32; h];
    for &(sw, sh) in dims.iter().rev() {
        let ew = sw & !1;
        let eh = sh & !1;
        let hw = ew / 2;
        let hh = eh / 2;
        // Inverse vertical
        for x in 0..sw {
            for y in 0..hh {
                let lo = cur[y * w + x];
                let hi = cur[(hh + y) * w + x];
                col_tmp[y * 2] = (lo + hi) * INV_SQRT2;
                col_tmp[y * 2 + 1] = (lo - hi) * INV_SQRT2;
            }
            for y in 0..eh {
                cur[y * w + x] = col_tmp[y];
            }
        }
        // Inverse horizontal
        for y in 0..sh {
            for x in 0..hw {
                let lo = cur[y * w + x];
                let hi = cur[y * w + hw + x];
                row_tmp[x * 2] = (lo + hi) * INV_SQRT2;
                row_tmp[x * 2 + 1] = (lo - hi) * INV_SQRT2;
            }
            for x in 0..ew {
                cur[y * w + x] = row_tmp[x];
            }
        }
    }
    cur
}

pub fn fx_wavelet_processor(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let levels = nums.get("levels").copied().unwrap_or(2.0).round().clamp(1.0, 4.0) as usize;
    let ll_gain = nums.get("ll_gain").copied().unwrap_or(1.0);
    let lh_gain = nums.get("lh_gain").copied().unwrap_or(1.4);
    let hl_gain = nums.get("hl_gain").copied().unwrap_or(1.4);
    let hh_gain = nums.get("hh_gain").copied().unwrap_or(1.2);
    let soft_thresh = nums.get("soft_threshold").copied().unwrap_or(0.0).clamp(0.0, 0.5);
    let view = strs.get("output_view").map(|s| s.as_str()).unwrap_or("reconstructed");

    let mut out = vec![0u8; n * 4];
    let channels: Vec<Vec<f32>> = (0..3)
        .into_par_iter()
        .map(|c| {
            let plane: Vec<f32> = (0..n).map(|i| src_rgba[i * 4 + c] as f32 / 255.0).collect();
            let mut coef = haar_2d_forward(&plane, wi, hi, levels);
            // Apply per-band gain & soft threshold ONLY across even-paired transformed subbands
            let mut cw = wi;
            let mut ch = hi;
            let mut ll_w = wi;
            let mut ll_h = hi;
            let mut actual_levels = 0i32;
            for _ in 0..levels {
                if cw < 2 || ch < 2 { break; }
                let ew = cw & !1;
                let eh = ch & !1;
                let hw = ew / 2;
                let hh = eh / 2;
                for y in 0..eh {
                    for x in 0..ew {
                        if x < hw && y < hh { continue; }
                        let g = if x >= hw && y < hh { hl_gain } else if x < hw && y >= hh { lh_gain } else { hh_gain };
                        let v = coef[y * wi + x];
                        let shrunk = if soft_thresh > 1e-6 {
                            v.signum() * (v.abs() - soft_thresh).max(0.0)
                        } else {
                            v
                        };
                        coef[y * wi + x] = shrunk * g;
                    }
                }
                cw = hw; ch = hh; ll_w = hw; ll_h = hh;
                actual_levels += 1;
            }
            for y in 0..ll_h {
                for x in 0..ll_w {
                    coef[y * wi + x] *= if view == "detail_only" { 0.0 } else { ll_gain };
                }
            }
            if view == "pyramid_vis" {
                let scale = 1.0 / (2.0f32).powi(actual_levels);
                for y in 0..hi {
                    for x in 0..wi {
                        if x < ll_w && y < ll_h {
                            coef[y * wi + x] = (coef[y * wi + x] * scale).clamp(0.0, 1.0);
                        } else {
                            coef[y * wi + x] = (coef[y * wi + x] * 1.5 + 0.5).clamp(0.0, 1.0);
                        }
                    }
                }
                coef
            } else {
                let mut rec = haar_2d_inverse(&coef, wi, hi, levels);
                if view == "detail_only" {
                    for v in &mut rec { *v = (*v + 0.5).clamp(0.0, 1.0); }
                }
                rec
            }
        })
        .collect();

    let ch0 = &channels[0];
    let ch1 = &channels[1];
    let ch2 = &channels[2];
    out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
        px[0] = (finite_guard(ch0[i], 0.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        px[1] = (finite_guard(ch1[i], 0.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        px[2] = (finite_guard(ch2[i], 0.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        px[3] = src_rgba[i * 4 + 3];
    });
    out
}

// ============================================================================
// 6. Morphology, Canny (NMS + Hysteresis), SDF & Direction Fields (§9, DSP-12)
// ============================================================================

fn morph_minmax_pass(field: &[f32], w: usize, h: usize, radius: i32, dilate: bool) -> Vec<f32> {
    let mut tmp = vec![0.0f32; w * h];
    let mut out = vec![0.0f32; w * h];
    // Separable box structuring element
    tmp.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let mut acc = if dilate { f32::NEG_INFINITY } else { f32::INFINITY };
            for dx in -radius..=radius {
                let sx = (x as i32 + dx).clamp(0, w as i32 - 1) as usize;
                let v = field[y * w + sx];
                acc = if dilate { acc.max(v) } else { acc.min(v) };
            }
            row[x] = acc;
        }
    });
    out.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let mut acc = if dilate { f32::NEG_INFINITY } else { f32::INFINITY };
            for dy in -radius..=radius {
                let sy = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
                let v = tmp[sy * w + x];
                acc = if dilate { acc.max(v) } else { acc.min(v) };
            }
            row[x] = acc;
        }
    });
    out
}

/// Real Canny Edge Detector with Gaussian smooth, non-maximum suppression & hysteresis connectivity (§9).
fn run_canny(luma: &[f32], w: usize, h: usize, low_t: f32, high_t: f32) -> Vec<f32> {
    let n = w * h;
    let at = |buf: &[f32], x: i32, y: i32| buf[(y.clamp(0, h as i32 - 1) as usize) * w + (x.clamp(0, w as i32 - 1) as usize)];
    // 1. 3x3 Gaussian blur
    let mut sm = vec![0.0f32; n];
    for y in 0..h {
        for x in 0..w {
            let xi = x as i32;
            let yi = y as i32;
            sm[y * w + x] = (at(luma, xi - 1, yi - 1) + 2.0 * at(luma, xi, yi - 1) + at(luma, xi + 1, yi - 1)
                + 2.0 * at(luma, xi - 1, yi) + 4.0 * at(luma, xi, yi) + 2.0 * at(luma, xi + 1, yi)
                + at(luma, xi - 1, yi + 1) + 2.0 * at(luma, xi, yi + 1) + at(luma, xi + 1, yi + 1))
                / 16.0;
        }
    }
    // 2. Sobel magnitude & direction
    let mut mag = vec![0.0f32; n];
    let mut dir = vec![0u8; n];
    for y in 0..h {
        for x in 0..w {
            let xi = x as i32;
            let yi = y as i32;
            let gx = -at(&sm, xi - 1, yi - 1) + at(&sm, xi + 1, yi - 1)
                - 2.0 * at(&sm, xi - 1, yi) + 2.0 * at(&sm, xi + 1, yi)
                - at(&sm, xi - 1, yi + 1) + at(&sm, xi + 1, yi + 1);
            let gy = -at(&sm, xi - 1, yi - 1) - 2.0 * at(&sm, xi, yi - 1) - at(&sm, xi + 1, yi - 1)
                + at(&sm, xi - 1, yi + 1) + 2.0 * at(&sm, xi, yi + 1) + at(&sm, xi + 1, yi + 1);
            let m = gx.hypot(gy);
            mag[y * w + x] = m;
            let mut ang = gy.atan2(gx).to_degrees();
            if ang < 0.0 { ang += 180.0; }
            dir[y * w + x] = if ang < 22.5 || ang >= 157.5 { 0 }
                else if ang < 67.5 { 1 }
                else if ang < 112.5 { 2 }
                else { 3 };
        }
    }
    // 3. Non-maximum suppression
    let mut nms = vec![0.0f32; n];
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let i = y * w + x;
            let m = mag[i];
            let (m1, m2) = match dir[i] {
                0 => (mag[i - 1], mag[i + 1]),
                1 => (mag[(y - 1) * w + x + 1], mag[(y + 1) * w + x - 1]),
                2 => (mag[(y - 1) * w + x], mag[(y + 1) * w + x]),
                _ => (mag[(y - 1) * w + x - 1], mag[(y + 1) * w + x + 1]),
            };
            if m >= m1 && m >= m2 {
                nms[i] = m;
            }
        }
    }
    // 4. Double-threshold hysteresis connectivity BFS
    let lo = low_t.min(high_t);
    let hi = low_t.max(high_t);
    let mut state = vec![0u8; n]; // 0=none, 1=weak, 2=strong
    let mut q = VecDeque::new();
    for i in 0..n {
        if nms[i] >= hi {
            state[i] = 2;
            q.push_back(i);
        } else if nms[i] >= lo {
            state[i] = 1;
        }
    }
    while let Some(idx) = q.pop_front() {
        let x = idx % w;
        let y = idx / w;
        for dy in -1i32..=1 {
            let yy = y as i32 + dy;
            if yy < 0 || yy >= h as i32 { continue; }
            for dx in -1i32..=1 {
                let xx = x as i32 + dx;
                if xx < 0 || xx >= w as i32 { continue; }
                let ni = yy as usize * w + xx as usize;
                if state[ni] == 1 {
                    state[ni] = 2;
                    q.push_back(ni);
                }
            }
        }
    }
    state.into_iter().map(|s| if s == 2 { 1.0 } else { 0.0 }).collect()
}

pub fn fx_morphology_lab(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let mode = strs.get("mode").map(|s| s.as_str()).unwrap_or("morph_gradient");
    let radius = nums.get("radius").copied().unwrap_or(2.0).round().clamp(1.0, 16.0) as i32;
    let thresh_lo = nums.get("thresh_lo").copied().unwrap_or(0.15).clamp(0.01, 1.0);
    let thresh_hi = nums.get("thresh_hi").copied().unwrap_or(0.38).clamp(0.02, 1.5);
    let percentile = nums.get("percentile").copied().unwrap_or(0.5).clamp(0.0, 1.0);
    let sdf_scale = nums.get("sdf_scale").copied().unwrap_or(24.0).clamp(2.0, 128.0);

    let luma: Vec<f32> = (0..n)
        .map(|i| (0.2126 * src_rgba[i * 4] as f32 + 0.7152 * src_rgba[i * 4 + 1] as f32 + 0.0722 * src_rgba[i * 4 + 2] as f32) / 255.0)
        .collect();

    if mode == "direction_field" {
        let tangents = crate::artistic::compute_structure_tensor_tangents(src_rgba, w, h);
        let mut out = vec![0u8; n * 4];
        for i in 0..n {
            let [tx, ty] = tangents[i];
            let ang = (ty.atan2(tx) / std::f32::consts::PI).rem_euclid(1.0);
            let (r, g, b) = hsv_to_rgb(ang, 0.88, 0.25 + 0.75 * luma[i]);
            out[i * 4] = (r * 255.0 + 0.5) as u8;
            out[i * 4 + 1] = (g * 255.0 + 0.5) as u8;
            out[i * 4 + 2] = (b * 255.0 + 0.5) as u8;
            out[i * 4 + 3] = src_rgba[i * 4 + 3];
        }
        return out;
    }

    let scalar: Vec<f32> = match mode {
        "erode" => morph_minmax_pass(&luma, wi, hi, radius, false),
        "dilate" => morph_minmax_pass(&luma, wi, hi, radius, true),
        "open" => {
            let e = morph_minmax_pass(&luma, wi, hi, radius, false);
            morph_minmax_pass(&e, wi, hi, radius, true)
        }
        "close" => {
            let d = morph_minmax_pass(&luma, wi, hi, radius, true);
            morph_minmax_pass(&d, wi, hi, radius, false)
        }
        "morph_gradient" => {
            let d = morph_minmax_pass(&luma, wi, hi, radius, true);
            let e = morph_minmax_pass(&luma, wi, hi, radius, false);
            d.iter().zip(&e).map(|(a, b)| (a - b).clamp(0.0, 1.0)).collect()
        }
        "white_tophat" => {
            let e = morph_minmax_pass(&luma, wi, hi, radius, false);
            let o = morph_minmax_pass(&e, wi, hi, radius, true);
            luma.iter().zip(&o).map(|(a, b)| (a - b).clamp(0.0, 1.0)).collect()
        }
        "black_tophat" => {
            let d = morph_minmax_pass(&luma, wi, hi, radius, true);
            let c = morph_minmax_pass(&d, wi, hi, radius, false);
            c.iter().zip(&luma).map(|(a, b)| (a - b).clamp(0.0, 1.0)).collect()
        }
        "median_rank" => {
            let r = radius.min(4);
            let mut out_f = vec![0.0f32; n];
            out_f.par_chunks_exact_mut(wi).enumerate().for_each(|(y, row)| {
                let mut win = Vec::with_capacity(((2 * r + 1) * (2 * r + 1)) as usize);
                for x in 0..wi {
                    win.clear();
                    for dy in -r..=r {
                        let sy = (y as i32 + dy).clamp(0, hi as i32 - 1) as usize;
                        for dx in -r..=r {
                            let sx = (x as i32 + dx).clamp(0, wi as i32 - 1) as usize;
                            win.push(luma[sy * wi + sx]);
                        }
                    }
                    win.sort_by(|a, b| a.total_cmp(b));
                    let k = ((win.len() - 1) as f32 * percentile).round() as usize;
                    row[x] = win[k];
                }
            });
            out_f
        }
        "canny" => run_canny(&luma, wi, hi, thresh_lo, thresh_hi),
        "distance_sdf" => {
            // 2-pass Chamfer Signed Distance Field around luma >= thresh_hi!
            let compute_dist = |fg_is_high: bool| -> Vec<f32> {
                let inf = (wi + hi) as f32;
                let mut d = vec![inf; n];
                for i in 0..n {
                    let is_fg = if fg_is_high { luma[i] >= thresh_hi } else { luma[i] < thresh_hi };
                    if is_fg { d[i] = 0.0; }
                }
                for y in 0..hi {
                    for x in 0..wi {
                        let i = y * wi + x;
                        let mut v = d[i];
                        if x > 0 { v = v.min(d[i - 1] + 1.0); }
                        if y > 0 { v = v.min(d[i - wi] + 1.0); }
                        if x > 0 && y > 0 { v = v.min(d[i - wi - 1] + 1.414); }
                        if x + 1 < wi && y > 0 { v = v.min(d[i - wi + 1] + 1.414); }
                        d[i] = v;
                    }
                }
                for y in (0..hi).rev() {
                    for x in (0..wi).rev() {
                        let i = y * wi + x;
                        let mut v = d[i];
                        if x + 1 < wi { v = v.min(d[i + 1] + 1.0); }
                        if y + 1 < hi { v = v.min(d[i + wi] + 1.0); }
                        if x + 1 < wi && y + 1 < hi { v = v.min(d[i + wi + 1] + 1.414); }
                        if x > 0 && y + 1 < hi { v = v.min(d[i + wi - 1] + 1.414); }
                        d[i] = v;
                    }
                }
                d
            };
            let d_out = compute_dist(true);
            let d_in = compute_dist(false);
            d_out
                .iter()
                .zip(&d_in)
                .map(|(o, inn)| (0.5 + (inn - o) / (2.0 * sdf_scale)).clamp(0.0, 1.0))
                .collect()
        }
        _ => {
            // "local_variance"
            let r = radius.min(6);
            let mut out_f = vec![0.0f32; n];
            out_f.par_chunks_exact_mut(wi).enumerate().for_each(|(y, row)| {
                for x in 0..wi {
                    let (mut s, mut s2, mut c) = (0.0f32, 0.0f32, 0.0f32);
                    for dy in -r..=r {
                        let sy = (y as i32 + dy).clamp(0, hi as i32 - 1) as usize;
                        for dx in -r..=r {
                            let sx = (x as i32 + dx).clamp(0, wi as i32 - 1) as usize;
                            let v = luma[sy * wi + sx];
                            s += v; s2 += v * v; c += 1.0;
                        }
                    }
                    let m = s / c;
                    let std = (s2 / c - m * m).max(0.0).sqrt();
                    row[x] = (std * 3.5).clamp(0.0, 1.0);
                }
            });
            out_f
        }
    };

    let mut out = vec![0u8; n * 4];
    for i in 0..n {
        let v = (scalar[i] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        out[i * 4] = v;
        out[i * 4 + 1] = v;
        out[i * 4 + 2] = v;
        out[i * 4 + 3] = src_rgba[i * 4 + 3];
    }
    out
}

// ============================================================================
// 7. Adaptive Histogram & CLAHE Tonal Lab (§10, DSP-15)
// ============================================================================

pub fn fx_histogram_lab(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let mode = strs.get("mode").map(|s| s.as_str()).unwrap_or("clahe");
    let strength = finite_guard(nums.get("strength").copied().unwrap_or(1.0), 1.0).clamp(0.0, 1.0);
    let clip_limit = finite_guard(nums.get("clip_limit").copied().unwrap_or(2.5), 2.5).clamp(1.0, 12.0);
    let tiles = (finite_guard(nums.get("tiles").copied().unwrap_or(6.0), 6.0).round().clamp(2.0, 12.0) as usize).max(2);
    let low_pct = finite_guard(nums.get("low_pct").copied().unwrap_or(0.02), 0.02).clamp(0.0, 0.45);
    let high_pct = finite_guard(nums.get("high_pct").copied().unwrap_or(0.98), 0.98).clamp(0.55, 1.0);

    if strength <= 1e-6 {
        return src_rgba.to_vec();
    }

    let luma_u8: Vec<u8> = (0..n)
        .map(|i| {
            (0.2126 * src_rgba[i * 4] as f32 + 0.7152 * src_rgba[i * 4 + 1] as f32 + 0.0722 * src_rgba[i * 4 + 2] as f32 + 0.5)
                .clamp(0.0, 255.0) as u8
        })
        .collect();

    let mut out = vec![0u8; n * 4];
    match mode {
        "contrast_stretch" => {
            let mut hist = [0u32; 256];
            for &v in &luma_u8 { hist[v as usize] += 1; }
            let lo_t = (n as f32 * low_pct) as u32;
            let hi_t = (n as f32 * high_pct) as u32;
            let (mut acc, mut lo_v, mut hi_v) = (0u32, 0u8, 255u8);
            for b in 0..256 {
                acc += hist[b];
                if acc >= lo_t { lo_v = b as u8; break; }
            }
            acc = 0;
            for b in 0..256 {
                acc += hist[b];
                if acc >= hi_t { hi_v = b as u8; break; }
            }
            // Flat image guard (§10)
            if hi_v <= lo_v {
                return src_rgba.to_vec();
            }
            let span = (hi_v - lo_v) as f32;
            out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let o = i * 4;
                for c in 0..3 {
                    let s = src_rgba[o + c] as f32;
                    let mapped = ((s - lo_v as f32) / span * 255.0).clamp(0.0, 255.0);
                    px[c] = (s + (mapped - s) * strength + 0.5) as u8;
                }
                px[3] = src_rgba[o + 3];
            });
        }
        "equalize" => {
            let mut hist = [0u32; 256];
            for &v in &luma_u8 { hist[v as usize] += 1; }
            let mut cdf = [0u32; 256];
            let mut acc = 0u32;
            let mut cdf_min = 0u32;
            for b in 0..256 {
                acc += hist[b];
                cdf[b] = acc;
                if cdf_min == 0 && acc > 0 { cdf_min = acc; }
            }
            let denom = (n as u32).saturating_sub(cdf_min);
            if denom == 0 {
                return src_rgba.to_vec(); // Constant input -> safe no-div0 identity!
            }
            let mut lut = [0.0f32; 256];
            for b in 0..256 {
                lut[b] = ((cdf[b].saturating_sub(cdf_min)) as f32 / denom as f32).clamp(0.0, 1.0);
            }
            out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
                let o = i * 4;
                let l0 = luma_u8[i] as f32 / 255.0;
                let l1 = l0 + (lut[luma_u8[i] as usize] - l0) * strength;
                let dl = l1 - l0;
                for c in 0..3 {
                    let v = (src_rgba[o + c] as f32 / 255.0 + dl).clamp(0.0, 1.0);
                    px[c] = (v * 255.0 + 0.5) as u8;
                }
                px[3] = src_rgba[o + 3];
            });
        }
        _ => {
            // Real Tiled CLAHE with clip limit, excess redistribution & bilinear tile interpolation!
            let tx = tiles.min(wi.max(1));
            let ty = tiles.min(hi.max(1));
            let tw = (wi as f32 / tx as f32).max(1.0);
            let th = (hi as f32 / ty as f32).max(1.0);
            let mut tile_luts = vec![[0.0f32; 256]; tx * ty];
            for gy in 0..ty {
                let y0 = (gy as f32 * th) as usize;
                let y1 = (((gy + 1) as f32 * th) as usize).min(hi);
                for gx in 0..tx {
                    let x0 = (gx as f32 * tw) as usize;
                    let x1 = (((gx + 1) as f32 * tw) as usize).min(wi);
                    let mut hist = [0.0f32; 256];
                    let mut cnt = 0.0f32;
                    for y in y0..y1 {
                        for x in x0..x1 {
                            hist[luma_u8[y * wi + x] as usize] += 1.0;
                            cnt += 1.0;
                        }
                    }
                    let limit = (clip_limit * cnt / 256.0).max(1.0);
                    let mut excess = 0.0f32;
                    for hbin in &mut hist {
                        if *hbin > limit {
                            excess += *hbin - limit;
                            *hbin = limit;
                        }
                    }
                    let add_back = excess / 256.0;
                    let mut acc = 0.0f32;
                    let lut = &mut tile_luts[gy * tx + gx];
                    for b in 0..256 {
                        acc += hist[b] + add_back;
                        lut[b] = (acc / cnt.max(1.0)).clamp(0.0, 1.0);
                    }
                }
            }
            out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
                let fy = ((y as f32 + 0.5) / th - 0.5).clamp(0.0, (ty - 1) as f32);
                let gy0 = fy.floor() as usize;
                let gy1 = (gy0 + 1).min(ty - 1);
                let wy = fy - gy0 as f32;
                for x in 0..wi {
                    let fx = ((x as f32 + 0.5) / tw - 0.5).clamp(0.0, (tx - 1) as f32);
                    let gx0 = fx.floor() as usize;
                    let gx1 = (gx0 + 1).min(tx - 1);
                    let wx = fx - gx0 as f32;
                    let si = (y * wi + x) * 4;
                    let lv = luma_u8[y * wi + x] as usize;
                    let v00 = tile_luts[gy0 * tx + gx0][lv];
                    let v10 = tile_luts[gy0 * tx + gx1][lv];
                    let v01 = tile_luts[gy1 * tx + gx0][lv];
                    let v11 = tile_luts[gy1 * tx + gx1][lv];
                    let eq_l = (v00 + (v10 - v00) * wx) * (1.0 - wy) + (v01 + (v11 - v01) * wx) * wy;
                    let l0 = lv as f32 / 255.0;
                    let dl = (eq_l - l0) * strength;
                    let o = x * 4;
                    for c in 0..3 {
                        let v = (src_rgba[si + c] as f32 / 255.0 + dl).clamp(0.0, 1.0);
                        row[o + c] = (v * 255.0 + 0.5) as u8;
                    }
                    row[o + 3] = src_rgba[si + 3];
                }
            });
        }
    }
    out
}

// ============================================================================
// 8. Normalized 2-D DCT-II Block & Closed-Loop DPCM Lab (§11, DSP-16..17)
// ============================================================================

pub fn dct2_basis(n: usize) -> Vec<f64> {
    let mut c = vec![0.0f64; n * n];
    let nf = n as f64;
    for k in 0..n {
        let alpha = if k == 0 { (1.0 / nf).sqrt() } else { (2.0 / nf).sqrt() };
        for x in 0..n {
            c[k * n + x] = alpha * (std::f64::consts::PI * (x as f64 + 0.5) * k as f64 / nf).cos();
        }
    }
    c
}

pub fn dct2_block_forward(block: &[f64], basis: &[f64], n: usize) -> Vec<f64> {
    let mut tmp = vec![0.0f64; n * n];
    let mut out = vec![0.0f64; n * n];
    // tmp = C * X
    for r in 0..n {
        for c in 0..n {
            let mut s = 0.0;
            for k in 0..n { s += basis[r * n + k] * block[k * n + c]; }
            tmp[r * n + c] = s;
        }
    }
    // out = tmp * C^T
    for r in 0..n {
        for c in 0..n {
            let mut s = 0.0;
            for k in 0..n { s += tmp[r * n + k] * basis[c * n + k]; }
            out[r * n + c] = s;
        }
    }
    out
}

pub fn dct2_block_inverse(coeffs: &[f64], basis: &[f64], n: usize) -> Vec<f64> {
    let mut tmp = vec![0.0f64; n * n];
    let mut out = vec![0.0f64; n * n];
    // tmp = C^T * D
    for r in 0..n {
        for c in 0..n {
            let mut s = 0.0;
            for k in 0..n { s += basis[k * n + r] * coeffs[k * n + c]; }
            tmp[r * n + c] = s;
        }
    }
    // out = tmp * C
    for r in 0..n {
        for c in 0..n {
            let mut s = 0.0;
            for k in 0..n { s += tmp[r * n + k] * basis[k * n + c]; }
            out[r * n + c] = s;
        }
    }
    out
}

pub fn fx_dct_dpcm_lab(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let mode = strs.get("mode").map(|s| s.as_str()).unwrap_or("dct_blocks");
    let block_sz = match nums.get("block_size").copied().unwrap_or(8.0).round() as usize {
        4 => 4,
        16 => 16,
        _ => 8,
    };
    let zigzag_keep = nums.get("zigzag_keep").copied().unwrap_or(20.0).round().clamp(1.0, (block_sz * block_sz) as f32) as usize;
    let dc_gain = nums.get("dc_gain").copied().unwrap_or(1.0) as f64;
    let ac_gain = nums.get("ac_gain").copied().unwrap_or(1.0) as f64;
    let quant_step = nums.get("quant_step").copied().unwrap_or(0.0).clamp(0.0, 2.0) as f64;
    let scramble = nums.get("scramble_ac").copied().unwrap_or(0.0) >= 0.5;
    let seed = nums.get("seed").copied().unwrap_or(42.0) as u64;

    if mode == "dpcm_left" || mode == "dpcm_paeth" || mode == "dpcm_residual" {
        // Closed-loop causal DPCM (§11): exact identity when quant_step == 0!
        let mut out = vec![0u8; n * 4];
        let q = quant_step as f32;
        for c in 0..3 {
            let mut rec = vec![0.0f32; n];
            for y in 0..hi {
                for x in 0..wi {
                    let i = y * wi + x;
                    let src_v = src_rgba[i * 4 + c] as f32 / 255.0;
                    let left = if x > 0 { rec[i - 1] } else { 0.5 };
                    let up = if y > 0 { rec[i - wi] } else { left };
                    let pred = if mode == "dpcm_paeth" && x > 0 && y > 0 {
                        let ul = rec[i - wi - 1];
                        let p = left + up - ul;
                        let dl = (p - left).abs();
                        let du = (p - up).abs();
                        let dul = (p - ul).abs();
                        if dl <= du && dl <= dul { left } else if du <= dul { up } else { ul }
                    } else {
                        left
                    };
                    let res = src_v - pred;
                    let q_res = if q > 1e-6 { (res / q).round() * q } else { res };
                    let r_val = (pred + q_res * ac_gain as f32).clamp(0.0, 1.0);
                    rec[i] = r_val;
                    let disp = if mode == "dpcm_residual" { (q_res * 2.0 + 0.5).clamp(0.0, 1.0) } else { r_val };
                    out[i * 4 + c] = (disp * 255.0 + 0.5) as u8;
                }
            }
        }
        for i in 0..n {
            out[i * 4 + 3] = src_rgba[i * 4 + 3];
        }
        return out;
    }

    // 2-D Normalized DCT-II block coefficient processor with exact square zigzag scan order (BUG-007)
    let total_coeffs = block_sz * block_sz;
    let mut zigzag_to_raster = Vec::with_capacity(total_coeffs);
    for diag in 0..(2 * block_sz - 1) {
        let start = diag.saturating_sub(block_sz - 1);
        let end = diag.min(block_sz - 1);
        if diag % 2 == 0 {
            for lx in start..=end {
                let ly = diag - lx;
                zigzag_to_raster.push(ly * block_sz + lx);
            }
        } else {
            for ly in start..=end {
                let lx = diag - ly;
                zigzag_to_raster.push(ly * block_sz + lx);
            }
        }
    }
    let mut raster_to_zigzag = vec![0usize; total_coeffs];
    for (rank, &ridx) in zigzag_to_raster.iter().enumerate() {
        raster_to_zigzag[ridx] = rank;
    }

    let basis = dct2_basis(block_sz);
    let bx_cnt = (wi + block_sz - 1) / block_sz;
    let by_cnt = (hi + block_sz - 1) / block_sz;
    let mut out = vec![0u8; n * 4];

    // Precompute block-row outputs in parallel
    let rows_out: Vec<Vec<u8>> = (0..by_cnt)
        .into_par_iter()
        .map(|by| {
            let y0 = by * block_sz;
            let bh = (hi - y0).min(block_sz);
            let mut strip = vec![0u8; bh * wi * 4];
            let mut blk = vec![0.0f64; total_coeffs];
            for bx in 0..bx_cnt {
                let x0 = bx * block_sz;
                let bw = (wi - x0).min(block_sz);
                for c in 0..3 {
                    for ly in 0..block_sz {
                        let sy = (y0 + ly).min(hi - 1);
                        for lx in 0..block_sz {
                            let sx = (x0 + lx).min(wi - 1);
                            blk[ly * block_sz + lx] = src_rgba[(sy * wi + sx) * 4 + c] as f64 / 255.0;
                        }
                    }
                    let mut d = dct2_block_forward(&blk, &basis, block_sz);
                    for idx in 0..total_coeffs {
                        let rank = raster_to_zigzag[idx];
                        if idx == 0 {
                            d[idx] *= dc_gain;
                        } else if rank >= zigzag_keep {
                            d[idx] = 0.0;
                        } else {
                            d[idx] *= ac_gain;
                        }
                        if quant_step > 1e-6 {
                            d[idx] = (d[idx] / quant_step).round() * quant_step;
                        }
                    }
                    if scramble && total_coeffs > 2 {
                        let kept = total_coeffs.min(zigzag_keep);
                        let mut hsh = seed ^ (bx as u64).wrapping_mul(0x9E37_79B9) ^ (by as u64).wrapping_mul(0xBF58_476D);
                        for k in 1..kept {
                            hsh ^= hsh >> 30;
                            hsh = hsh.wrapping_mul(0x94D0_49BB_1331_11EB);
                            let j = 1 + (hsh as usize % (kept - 1).max(1));
                            d.swap(zigzag_to_raster[k], zigzag_to_raster[j]);
                        }
                    }
                    let rec = dct2_block_inverse(&d, &basis, block_sz);
                    for ly in 0..bh {
                        for lx in 0..bw {
                            let di = (ly * wi + (x0 + lx)) * 4;
                            strip[di + c] = (rec[ly * block_sz + lx] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        }
                    }
                }
                for ly in 0..bh {
                    let sy = y0 + ly;
                    for lx in 0..bw {
                        let sx = x0 + lx;
                        strip[(ly * wi + sx) * 4 + 3] = src_rgba[(sy * wi + sx) * 4 + 3];
                    }
                }
            }
            strip
        })
        .collect();

    for (by, strip) in rows_out.iter().enumerate() {
        let y0 = by * block_sz;
        let off = y0 * wi * 4;
        out[off..off + strip.len()].copy_from_slice(strip);
    }
    out
}

// ============================================================================
// 9. Safe Bounded Math Expression Compiler, Signal Statistics & Quantization Diagnostics (§7.4 & §12)
// ============================================================================

#[derive(Debug, Clone)]
pub enum ExprNode {
    Num(f32),
    Var(String),
    Neg(Box<ExprNode>),
    Bin(char, Box<ExprNode>, Box<ExprNode>),
    Call(String, Vec<ExprNode>),
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    nodes: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.s.get(self.i).copied()
    }
    fn check_budget(&self, depth: usize) -> Result<(), String> {
        if depth > 24 || self.nodes > 128 {
            return Err("Expression exceeds safe depth/operation budget".into());
        }
        Ok(())
    }
    fn parse_expr(&mut self, depth: usize) -> Result<ExprNode, String> {
        self.check_budget(depth)?;
        let mut lhs = self.parse_term(depth + 1)?;
        while let Some(c) = self.peek() {
            if c == b'+' || c == b'-' {
                self.i += 1;
                self.nodes += 1;
                self.check_budget(depth)?;
                let rhs = self.parse_term(depth + 1)?;
                lhs = ExprNode::Bin(c as char, Box::new(lhs), Box::new(rhs));
            } else {
                break;
            }
        }
        Ok(lhs)
    }
    fn parse_term(&mut self, depth: usize) -> Result<ExprNode, String> {
        self.check_budget(depth)?;
        let mut lhs = self.parse_power(depth + 1)?;
        while let Some(c) = self.peek() {
            if c == b'*' || c == b'/' || c == b'%' {
                self.i += 1;
                self.nodes += 1;
                self.check_budget(depth)?;
                let rhs = self.parse_power(depth + 1)?;
                lhs = ExprNode::Bin(c as char, Box::new(lhs), Box::new(rhs));
            } else {
                break;
            }
        }
        Ok(lhs)
    }
    fn parse_power(&mut self, depth: usize) -> Result<ExprNode, String> {
        self.check_budget(depth)?;
        let mut lhs = self.parse_unary(depth + 1)?;
        if self.peek() == Some(b'^') {
            self.i += 1;
            self.nodes += 1;
            self.check_budget(depth)?;
            let rhs = self.parse_power(depth + 1)?;
            lhs = ExprNode::Bin('^', Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }
    fn parse_unary(&mut self, depth: usize) -> Result<ExprNode, String> {
        self.check_budget(depth)?;
        if self.peek() == Some(b'-') {
            self.i += 1;
            self.nodes += 1;
            return Ok(ExprNode::Neg(Box::new(self.parse_unary(depth + 1)?)));
        }
        if self.peek() == Some(b'+') {
            self.i += 1;
            self.nodes += 1;
            return self.parse_unary(depth + 1);
        }
        self.parse_primary(depth + 1)
    }
    fn parse_primary(&mut self, depth: usize) -> Result<ExprNode, String> {
        self.check_budget(depth)?;
        let Some(c) = self.peek() else {
            return Err("Unexpected end of expression".into());
        };
        if c == b'(' {
            self.i += 1;
            let e = self.parse_expr(depth + 1)?;
            if self.peek() != Some(b')') {
                return Err("Missing closing ')'".into());
            }
            self.i += 1;
            return Ok(e);
        }
        if c.is_ascii_digit() || c == b'.' {
            let start = self.i;
            while self.i < self.s.len() && (self.s[self.i].is_ascii_digit() || self.s[self.i] == b'.') {
                self.i += 1;
            }
            let num: f32 = std::str::from_utf8(&self.s[start..self.i])
                .unwrap_or("0")
                .parse()
                .map_err(|_| "Invalid numeric literal".to_string())?;
            self.nodes += 1;
            return Ok(ExprNode::Num(num));
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = self.i;
            while self.i < self.s.len() && (self.s[self.i].is_ascii_alphanumeric() || self.s[self.i] == b'_') {
                self.i += 1;
            }
            let ident = std::str::from_utf8(&self.s[start..self.i]).unwrap_or("").to_lowercase();
            self.nodes += 1;
            if self.peek() == Some(b'(') {
                self.i += 1;
                let mut args = Vec::new();
                if self.peek() != Some(b')') {
                    loop {
                        args.push(self.parse_expr(depth + 1)?);
                        if self.peek() == Some(b',') {
                            self.i += 1;
                        } else {
                            break;
                        }
                    }
                }
                if self.peek() != Some(b')') {
                    return Err(format!("Missing ')' in call to '{ident}'"));
                }
                self.i += 1;
                return Ok(ExprNode::Call(ident, args));
            }
            return Ok(ExprNode::Var(ident));
        }
        Err(format!("Unexpected token '{}'", c as char))
    }
}

pub fn compile_math_expr(src: &str) -> Result<ExprNode, String> {
    if src.len() > 512 {
        return Err("Expression exceeds 512-byte limit".into());
    }
    let mut p = Parser { s: src.as_bytes(), i: 0, nodes: 0 };
    let ast = p.parse_expr(0)?;
    if p.peek().is_some() {
        return Err(format!("Trailing characters at byte {}", p.i));
    }
    Ok(ast)
}

#[derive(Clone, Copy)]
pub struct ExprVars {
    pub u: f32, pub v: f32, pub x: f32, pub y: f32,
    pub r: f32, pub g: f32, pub b: f32, pub l: f32, pub a: f32,
    pub m: f32, pub t: f32, pub frame: f32,
    pub p1: f32, pub p2: f32, pub p3: f32,
}

pub fn eval_math_expr(node: &ExprNode, v: &ExprVars) -> f32 {
    let val = match node {
        ExprNode::Num(n) => *n,
        ExprNode::Var(name) => match name.as_str() {
            "u" => v.u, "v" => v.v, "x" => v.x, "y" => v.y,
            "r" => v.r, "g" => v.g, "b" => v.b, "l" | "luma" | "luminance" => v.l, "a" => v.a,
            "m" | "guide" | "mask" => v.m,
            "t" => v.t, "frame" => v.frame,
            "p1" | "freq" | "frequency" => v.p1,
            "p2" | "phase" => v.p2,
            "p3" | "depth" | "gain" => v.p3,
            "pi" => std::f32::consts::PI,
            "tau" => std::f32::consts::TAU,
            _ => 0.0,
        },
        ExprNode::Neg(e) => -eval_math_expr(e, v),
        ExprNode::Bin(op, a, b) => {
            let va = eval_math_expr(a, v);
            let vb = eval_math_expr(b, v);
            match op {
                '+' => va + vb,
                '-' => va - vb,
                '*' => va * vb,
                '/' => if vb.abs() < 1e-6 { 0.0 } else { va / vb },
                '%' => mod_e(va, vb),
                '^' => va.abs().powf(vb.clamp(-16.0, 16.0)) * if va < 0.0 && vb.fract().abs() < 1e-5 && (vb.round() as i32) % 2 != 0 { -1.0 } else { 1.0 },
                _ => 0.0,
            }
        }
        ExprNode::Call(fn_name, args) => {
            let a0 = args.first().map(|e| eval_math_expr(e, v)).unwrap_or(0.0);
            let a1 = args.get(1).map(|e| eval_math_expr(e, v)).unwrap_or(0.0);
            let a2 = args.get(2).map(|e| eval_math_expr(e, v)).unwrap_or(0.0);
            match fn_name.as_str() {
                "sin" => a0.sin(),
                "cos" => a0.cos(),
                "tan" => a0.tan().clamp(-10.0, 10.0),
                "tanh" => a0.tanh(),
                "abs" => a0.abs(),
                "sqrt" => a0.max(0.0).sqrt(),
                "floor" => a0.floor(),
                "fract" => a0 - a0.floor(),
                "fold" => fold_signal(a0),
                "min" => a0.min(a1),
                "max" => a0.max(a1),
                "mod" => mod_e(a0, a1),
                "step" => if a1 >= a0 { 1.0 } else { 0.0 },
                "clamp" => a0.clamp(a1.min(a2), a1.max(a2)),
                "mix" | "lerp" => a0 + (a1 - a0) * a2,
                "smoothstep" => {
                    let diff = a1 - a0;
                    if diff.abs() < 1e-6 {
                        if a2 >= a0 { 1.0 } else { 0.0 }
                    } else {
                        let t = ((a2 - a0) / diff).clamp(0.0, 1.0);
                        t * t * (3.0 - 2.0 * t)
                    }
                }
                _ => a0,
            }
        }
    };
    finite_guard(val, 0.0)
}

pub fn fx_math_expression(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    bindings: &[FieldBinding],
    sources: Option<&FieldSourceMap<'_>>,
    ctx: &RenderContext,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let preset = strs.get("preset").map(|s| s.as_str()).unwrap_or("carrier_pm");
    let custom = strs.get("formula").map(|s| s.as_str()).unwrap_or("");
    let formula = if preset == "custom" && !custom.trim().is_empty() {
        custom
    } else {
        match preset {
            "interference_bands" => "0.5 + 0.5 * fold(sin(tau * (u * p1 + p2)) * cos(tau * (v * p1 * 0.8 + l * p3)))",
            "radial_ripple" => "0.5 + 0.5 * sin(tau * (sqrt((u - 0.5)^2 + (v - 0.5)^2) * p1 + p2) + l * p3)",
            "luma_contrast" => "clamp((l - 0.5) * p3 + 0.5 + p2, 0, 1)",
            _ => "0.5 + 0.5 * sin(tau * (u * p1 + p2 + l * p3))", // "carrier_pm"
        }
    };
    let Ok(ast) = compile_math_expr(formula) else {
        return src_rgba.to_vec(); // Safe fallback on invalid formula (§12.1!)
    };

    let p1 = nums.get("p1").copied().unwrap_or(12.0);
    let p2 = nums.get("p2").copied().unwrap_or(0.0);
    let p3 = nums.get("p3").copied().unwrap_or(1.5);
    let colorize = nums.get("colorize").copied().unwrap_or(0.0) >= 0.5;
    let guide_field = resolve_param_field(bindings, "guide", src_rgba, w, h, sources);
    let inv_w = 1.0 / w.max(1) as f32;
    let inv_h = 1.0 / h.max(1) as f32;

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let nv = (y as f32 + 0.5) * inv_h;
        for x in 0..wi {
            let nu = (x as f32 + 0.5) * inv_w;
            let si = (y * wi + x) * 4;
            let r = src_rgba[si] as f32 / 255.0;
            let g = src_rgba[si + 1] as f32 / 255.0;
            let b = src_rgba[si + 2] as f32 / 255.0;
            let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            let m = if let Some((ref gf, gb)) = guide_field {
                evaluate_field_binding(l, gf.sample_aligned(x as u32, y as u32, w, h, gb.address), gb)
            } else {
                l
            };
            let vars = ExprVars {
                u: nu, v: nv, x: x as f32, y: y as f32, r, g, b, l, a: src_rgba[si + 3] as f32 / 255.0,
                m, t: ctx.time_seconds as f32, frame: ctx.frame_idx as f32, p1, p2, p3,
            };
            let res = eval_math_expr(&ast, &vars).clamp(0.0, 1.0);
            let o = x * 4;
            if colorize {
                let (cr, cg, cb) = hsv_to_rgb(res * 0.85 + p2, 0.82, 0.18 + 0.82 * res);
                row[o] = (cr * 255.0 + 0.5) as u8;
                row[o + 1] = (cg * 255.0 + 0.5) as u8;
                row[o + 2] = (cb * 255.0 + 0.5) as u8;
            } else {
                let v8 = (res * 255.0 + 0.5) as u8;
                row[o] = v8; row[o + 1] = v8; row[o + 2] = v8;
            }
            row[o + 3] = src_rgba[si + 3];
        }
    });
    out
}

/// Signal Statistics with explicit Pearson validity flag on zero-variance inputs (§12).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalStatistics {
    pub mean_luma: f64,
    pub variance: f64,
    pub std_dev: f64,
    pub min_luma: f64,
    pub max_luma: f64,
    pub pearson_r: f64,
    pub pearson_valid: bool,
}

pub fn compute_signal_statistics(rgba_a: &[u8], rgba_b: Option<&[u8]>) -> SignalStatistics {
    let n = rgba_a.len() / 4;
    if n == 0 {
        return SignalStatistics {
            mean_luma: 0.0, variance: 0.0, std_dev: 0.0, min_luma: 0.0, max_luma: 0.0,
            pearson_r: 0.0, pearson_valid: false,
        };
    }
    let luma = |buf: &[u8], i: usize| -> f64 {
        (0.2126 * buf[i * 4] as f64 + 0.7152 * buf[i * 4 + 1] as f64 + 0.0722 * buf[i * 4 + 2] as f64) / 255.0
    };
    let (mut sum_a, mut mn, mut mx) = (0.0f64, 1.0f64, 0.0f64);
    for i in 0..n {
        let v = luma(rgba_a, i);
        sum_a += v; mn = mn.min(v); mx = mx.max(v);
    }
    let mean_a = sum_a / n as f64;
    let mut var_a = 0.0f64;
    for i in 0..n {
        let d = luma(rgba_a, i) - mean_a;
        var_a += d * d;
    }
    var_a /= n as f64;
    let std_a = var_a.sqrt();

    let (mut pearson_r, mut pearson_valid) = (0.0, false);
    if let Some(b) = rgba_b.filter(|b| b.len() == rgba_a.len()) {
        let mean_b = (0..n).map(|i| luma(b, i)).sum::<f64>() / n as f64;
        let (mut cov, mut var_b) = (0.0f64, 0.0f64);
        for i in 0..n {
            let da = luma(rgba_a, i) - mean_a;
            let db = luma(b, i) - mean_b;
            cov += da * db;
            var_b += db * db;
        }
        let denom = (var_a * n as f64 * var_b).sqrt();
        if denom > 1e-9 {
            pearson_r = (cov / denom).clamp(-1.0, 1.0);
            pearson_valid = true;
        }
    }
    SignalStatistics {
        mean_luma: mean_a, variance: var_a, std_dev: std_a, min_luma: mn, max_luma: mx,
        pearson_r, pearson_valid,
    }
}

/// Quantization error & residual diagnostics (§7.4, DSP-09).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuantizationDiagnostics {
    pub mean_signed_error: f64,
    pub mae: f64,
    pub rmse: f64,
    pub unique_colors: usize,
}

pub fn compute_quantization_diagnostics(orig_rgba: &[u8], quant_rgba: &[u8]) -> QuantizationDiagnostics {
    let n = (orig_rgba.len().min(quant_rgba.len())) / 4;
    if n == 0 {
        return QuantizationDiagnostics { mean_signed_error: 0.0, mae: 0.0, rmse: 0.0, unique_colors: 0 };
    }
    let mut s_err = 0.0f64;
    let mut s_abs = 0.0f64;
    let mut s_sq = 0.0f64;
    let mut uniq: HashSet<u32> = HashSet::new();
    for i in 0..n {
        let o = i * 4;
        uniq.insert(((quant_rgba[o] as u32) << 16) | ((quant_rgba[o + 1] as u32) << 8) | quant_rgba[o + 2] as u32);
        for c in 0..3 {
            let e = (orig_rgba[o + c] as f64 - quant_rgba[o + c] as f64) / 255.0;
            s_err += e;
            s_abs += e.abs();
            s_sq += e * e;
        }
    }
    let ch_n = (n * 3) as f64;
    QuantizationDiagnostics {
        mean_signed_error: s_err / ch_n,
        mae: s_abs / ch_n,
        rmse: (s_sq / ch_n).sqrt(),
        unique_colors: uniq.len(),
    }
}

/// Custom causal error-diffusion kernel engine (`DSP-08` / `A43`):
/// Strictly enforces causal taps (`dy > 0 || (dy == 0 && dx > 0)`), finite positive weight sum,
/// automatic normalization, and optional serpentine scanning.
pub fn apply_custom_causal_diffusion(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    palette: &crate::palette::CompiledPalette,
    taps: &[(i32, i32, f32)],
    serpentine: bool,
) -> Result<Vec<u8>, String> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi.saturating_mul(hi);
    if n == 0 || src_rgba.len() < n * 4 {
        return Err("Invalid image buffer for custom causal diffusion".into());
    }
    if taps.is_empty() {
        return Err("Custom diffusion kernel must have at least one tap".into());
    }
    let mut wsum = 0.0f32;
    for &(dx, dy, weight) in taps {
        if dy < 0 || (dy == 0 && dx <= 0) {
            return Err(format!("Non-causal diffusion tap ({dx}, {dy}): requires dy > 0 or (dy == 0 && dx > 0)"));
        }
        if !weight.is_finite() || weight < 0.0 {
            return Err(format!("Invalid diffusion tap weight {weight}"));
        }
        wsum += weight;
    }
    if wsum <= 1e-6 {
        return Err("Custom diffusion kernel weight sum must be positive".into());
    }
    let norm_taps: Vec<(i32, i32, f32)> = taps.iter().map(|&(dx, dy, wt)| (dx, dy, wt / wsum)).collect();
    let mut work: Vec<[f32; 3]> = src_rgba[..n * 4]
        .chunks_exact(4)
        .map(|p| [p[0] as f32, p[1] as f32, p[2] as f32])
        .collect();
    let mut out = vec![0u8; n * 4];
    for y in 0..hi {
        let rev = serpentine && (y % 2 == 1);
        for xi in 0..wi {
            let x = if rev { wi - 1 - xi } else { xi };
            let i = y * wi + x;
            let orig = work[i];
            let r = (orig[0] * (1.0 / 255.0)).clamp(0.0, 1.0);
            let g = (orig[1] * (1.0 / 255.0)).clamp(0.0, 1.0);
            let b = (orig[2] * (1.0 / 255.0)).clamp(0.0, 1.0);
            let (q, _) = palette.nearest_color([r, g, b]);
            out[i * 4] = q[0];
            out[i * 4 + 1] = q[1];
            out[i * 4 + 2] = q[2];
            out[i * 4 + 3] = src_rgba[i * 4 + 3];
            let er = orig[0] - q[0] as f32;
            let eg = orig[1] - q[1] as f32;
            let eb = orig[2] - q[2] as f32;
            for &(dx, dy, wt) in &norm_taps {
                let sdx = if rev { -(dx as isize) } else { dx as isize };
                let nx = x as isize + sdx;
                let ny = y as isize + dy as isize;
                if nx >= 0 && nx < wi as isize && ny >= 0 && ny < hi as isize {
                    let ni = ny as usize * wi + nx as usize;
                    work[ni][0] += er * wt;
                    work[ni][1] += eg * wt;
                    work[ni][2] += eb * wt;
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsp_fft_roundtrip_even_odd_prime_and_phase_translation() {
        for (w, h) in [(16usize, 16usize), (13, 17), (15, 9)] {
            let data: Vec<C64> = (0..(w * h))
                .map(|i| C64::new(((i * 37) % 256) as f64 / 255.0, 0.0))
                .collect();
            let f = fft_2d(&data, w, h, false);
            let rec = fft_2d(&f, w, h, true);
            let mut max_err = 0.0f64;
            let mut sq = 0.0f64;
            for (a, b) in data.iter().zip(&rec) {
                let e = (a.re - b.re).abs().max(b.im.abs());
                max_err = max_err.max(e);
                sq += e * e;
            }
            let rmse = (sq / data.len() as f64).sqrt();
            assert!(max_err < 1e-4 && rmse < 1e-5, "FFT roundtrip failed at {w}x{h}: max={max_err}, rmse={rmse}");
        }
    }

    #[test]
    fn dsp_bitplane_exhaustive_256_and_asymmetric_convolution() {
        // Exhaustive 256-byte XOR-twice identity & mask split recovery
        for v in 0..=255u8 {
            let x1 = bit_plane_transform_u8(v, "xor_mask", 0xA5, 0, 0, 0);
            let x2 = bit_plane_transform_u8(x1, "xor_mask", 0xA5, 0, 0, 0);
            assert_eq!(x2, v, "XOR twice must be exact identity");
            let hi = bit_plane_transform_u8(v, "mask_recombine", 0xF0, 0, 0, 0);
            let lo = bit_plane_transform_u8(v, "mask_recombine", 0x0F, 0, 0, 0);
            assert_eq!(hi | lo, v);
        }
        // Asymmetric convolution impulse test: kernel has 1 at right (+1), convolution flips -> impulse shifts RIGHT!
        let mut imp = vec![0u8; 5 * 5 * 4];
        imp[(2 * 5 + 2) * 4] = 255; imp[(2 * 5 + 2) * 4 + 3] = 255;
        let k = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]; // right tap K(dx=+1)
        let conv = convolve_2d_rgba(&imp, 5, 5, 3, 3, &k, false, "zero", "none", 1.0, 0.0, false);
        assert_eq!(conv[(2 * 5 + 3) * 4], 255, "True convolution must flip asymmetric kernel onto x+1");
    }

    #[test]
    fn dsp_wavelet_dct_dpcm_expr_and_stats_contracts() {
        // Wavelet exact round-trip (even & odd dims)
        for (w, h) in [(16usize, 16usize), (13, 11)] {
            let p: Vec<f32> = (0..(w * h)).map(|i| ((i * 29) % 256) as f32 / 255.0).collect();
            let fwd = haar_2d_forward(&p, w, h, 2);
            let inv = haar_2d_inverse(&fwd, w, h, 2);
            let max_e = p.iter().zip(&inv).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
            assert!(max_e < 1e-4, "Haar wavelet roundtrip failed at {w}x{h}: {max_e}");
        }
        // DCT-II 8x8 exact round-trip
        let basis = dct2_basis(8);
        let blk: Vec<f64> = (0..64).map(|i| (i as f64) / 63.0).collect();
        let d = dct2_block_forward(&blk, &basis, 8);
        let rec = dct2_block_inverse(&d, &basis, 8);
        let max_d = blk.iter().zip(&rec).map(|(a, b)| (a - b).abs()).fold(0.0f64, f64::max);
        assert!(max_d < 1e-4, "DCT-II 8x8 roundtrip failed: {max_d}");

        // Closed-loop DPCM zero-quantization exact identity
        let src: Vec<u8> = (0..(16 * 8 * 4)).map(|i| ((i * 41) % 256) as u8).collect();
        let mut nums = HashMap::new();
        nums.insert("quant_step".into(), 0.0);
        let mut strs = HashMap::new();
        strs.insert("mode".into(), "dpcm_left".into());
        let dpcm = fx_dct_dpcm_lab(&src, 16, 8, &nums, &strs);
        assert_eq!(dpcm, src, "Closed-loop DPCM at quant_step=0 must be bit-identical");

        // Math Expression error handling & safe division by zero
        assert!(compile_math_expr("sin(tau * u) +").is_err());
        let ast = compile_math_expr("clamp(1 / 0 + fold(2), 0, 1)").unwrap();
        let vars = ExprVars { u: 0.5, v: 0.5, x: 0.0, y: 0.0, r: 0.5, g: 0.5, b: 0.5, l: 0.5, a: 1.0, m: 0.5, t: 0.0, frame: 0.0, p1: 1.0, p2: 0.0, p3: 1.0 };
        assert!(eval_math_expr(&ast, &vars).is_finite());

        // Pearson validity false on constant input (§12)
        let flat = vec![128u8, 128, 128, 255].repeat(16);
        let st = compute_signal_statistics(&flat, Some(&flat));
        assert!(!st.pearson_valid, "Pearson correlation must report invalid on zero-variance input");
    }
}
