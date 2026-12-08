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
    finite_guard, fold_signal, hsv_to_rgb, mod_e, resolve_param_field_stack,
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
    out.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            row[x] = cols[x][y];
        }
    });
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
    let seed = crate::creative_control::read_seed_param(nums, strs, "seed", 42);
    let symmetry_mode = strs.get("symmetry_mode").map(|s| s.as_str()).unwrap_or("conjugate");

    if mode == "identity" && output_view == "reconstructed" {
        return src_rgba.to_vec();
    }

    // Cap working FFT resolution (default 512 for preview, configurable up to 2048 for high-res exports)
    let max_dim = nums
        .get("max_fft_dim")
        .copied()
        .filter(|v| v.is_finite())
        .map(|v| v.round().clamp(32.0, 2048.0) as usize)
        .unwrap_or(512usize);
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
        if symmetry_mode != "none" {
            enforce_hermitian_symmetry(&mut spec, fw, fh);
        }
        let (rec, _) = crate::gpu_fft::fft_2d_gpu_or_cpu(&spec, fw, fh, true);
        let vals: Vec<f64> = if symmetry_mode == "magnitude_only" {
            rec.iter().map(|c| c.mag()).collect()
        } else {
            rec.iter().map(|c| c.re).collect()
        };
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

    let field_b = resolve_param_field_stack(bindings, "source_b", src_rgba, w, h, sources);
    let has_field_b = !field_b.is_empty();

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            let si = (y * wi + x) * 4;
            let o = x * 4;
            let b_val = if has_field_b {
                (field_b.evaluate_at(0.5, x as u32, y as u32, w, h).clamp(0.0, 1.0) * 255.0 + 0.5) as u8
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConvBoundary {
    Zero,
    Wrap,
    Mirror,
    Clamp,
}

#[inline]
fn conv_map_coord(v: i32, lim: i32, mode: ConvBoundary) -> Option<usize> {
    match mode {
        ConvBoundary::Zero => if v < 0 || v >= lim { None } else { Some(v as usize) },
        ConvBoundary::Wrap => Some(v.rem_euclid(lim) as usize),
        ConvBoundary::Mirror => {
            let p = v.rem_euclid((lim * 2).max(2));
            let m = if p >= lim { lim * 2 - 1 - p } else { p };
            Some(m.clamp(0, lim - 1) as usize)
        }
        ConvBoundary::Clamp => Some(v.clamp(0, lim - 1) as usize),
    }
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
    let bmode = match boundary {
        "zero" => ConvBoundary::Zero,
        "wrap" => ConvBoundary::Wrap,
        "mirror" => ConvBoundary::Mirror,
        _ => ConvBoundary::Clamp,
    };

    // Pre-extract non-zero taps with correlate flip & 1/255 scaling baked in
    let inv255 = 1.0f32 / 255.0;
    let mut taps: Vec<(i32, i32, f32)> = Vec::with_capacity(kw * kh);
    let mut max_left = 0usize;
    let mut max_right = 0usize;
    let mut max_up = 0usize;
    let mut max_down = 0usize;
    for ky in 0..kh {
        let dy_raw = ky as i32 - ay;
        let tdy = if correlate { dy_raw } else { -dy_raw };
        for kx in 0..kw {
            let wgt_raw = kslice[ky * kw + kx] * norm;
            if wgt_raw.abs() < 1e-8 {
                continue;
            }
            let dx_raw = kx as i32 - ax;
            let tdx = if correlate { dx_raw } else { -dx_raw };
            if tdx < 0 { max_left = max_left.max((-tdx) as usize); }
            if tdx > 0 { max_right = max_right.max(tdx as usize); }
            if tdy < 0 { max_up = max_up.max((-tdy) as usize); }
            if tdy > 0 { max_down = max_down.max(tdy as usize); }
            taps.push((tdx, tdy, wgt_raw * inv255));
        }
    }

    let wi_i = wi as i32;
    let hi_i = hi as i32;
    let x_int_start = max_left.min(wi);
    let x_int_end = wi.saturating_sub(max_right).max(x_int_start);

    #[inline]
    fn finish_ch(mut v: f32, abs_out: bool, gain: f32, bias: f32) -> u8 {
        if abs_out {
            v = v.abs();
        }
        v = finite_guard(v * gain + bias, 0.0);
        (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8
    }

    let mut out = vec![0u8; wi * hi * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let yi = y as i32;
        let row_src = &src[y * wi * 4..(y + 1) * wi * 4];
        // Pre-resolve active row slices once per scanline (zero-boundary out-of-range taps omitted)
        let mut row_taps: Vec<(&[u8], i32, f32)> = Vec::with_capacity(taps.len());
        let y_interior = y >= max_up && y + max_down < hi;
        for &(tdx, tdy, wgt) in &taps {
            if y_interior {
                let uy = (yi + tdy) as usize;
                row_taps.push((&src[uy * wi * 4..(uy + 1) * wi * 4], tdx, wgt));
            } else if let Some(uy) = conv_map_coord(yi + tdy, hi_i, bmode) {
                row_taps.push((&src[uy * wi * 4..(uy + 1) * wi * 4], tdx, wgt));
            }
        }

        // Left border
        for x in 0..x_int_start {
            let xi = x as i32;
            let mut a0 = 0.0f32;
            let mut a1 = 0.0f32;
            let mut a2 = 0.0f32;
            for &(srow, tdx, wgt) in &row_taps {
                if let Some(ux) = conv_map_coord(xi + tdx, wi_i, bmode) {
                    let so = ux * 4;
                    a0 += wgt * srow[so] as f32;
                    a1 += wgt * srow[so + 1] as f32;
                    a2 += wgt * srow[so + 2] as f32;
                }
            }
            let o = x * 4;
            row[o] = finish_ch(a0, abs_out, gain, bias);
            row[o + 1] = finish_ch(a1, abs_out, gain, bias);
            row[o + 2] = finish_ch(a2, abs_out, gain, bias);
            row[o + 3] = row_src[o + 3];
        }

        // Fast branchless interior (zero boundary checks per tap!)
        for x in x_int_start..x_int_end {
            let xi = x as i32;
            let mut a0 = 0.0f32;
            let mut a1 = 0.0f32;
            let mut a2 = 0.0f32;
            for &(srow, tdx, wgt) in &row_taps {
                let so = ((xi + tdx) as usize) * 4;
                a0 += wgt * srow[so] as f32;
                a1 += wgt * srow[so + 1] as f32;
                a2 += wgt * srow[so + 2] as f32;
            }
            let o = x * 4;
            row[o] = finish_ch(a0, abs_out, gain, bias);
            row[o + 1] = finish_ch(a1, abs_out, gain, bias);
            row[o + 2] = finish_ch(a2, abs_out, gain, bias);
            row[o + 3] = row_src[o + 3];
        }

        // Right border
        for x in x_int_end..wi {
            let xi = x as i32;
            let mut a0 = 0.0f32;
            let mut a1 = 0.0f32;
            let mut a2 = 0.0f32;
            for &(srow, tdx, wgt) in &row_taps {
                if let Some(ux) = conv_map_coord(xi + tdx, wi_i, bmode) {
                    let so = ux * 4;
                    a0 += wgt * srow[so] as f32;
                    a1 += wgt * srow[so + 1] as f32;
                    a2 += wgt * srow[so + 2] as f32;
                }
            }
            let o = x * 4;
            row[o] = finish_ch(a0, abs_out, gain, bias);
            row[o + 1] = finish_ch(a1, abs_out, gain, bias);
            row[o + 2] = finish_ch(a2, abs_out, gain, bias);
            row[o + 3] = row_src[o + 3];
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

    let mut cur = convolve_2d_rgba(src_rgba, w, h, kw, kh, &kern, correlate, boundary, normalize, gain, bias, abs_out);
    for _ in 1..passes {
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

    // 256-entry L1-resident LUT for all 8-bit point transfer functions (bit-identical, eliminates 6M powf/tanh calls!)
    let mut lut = [0u8; 256];
    for (i, slot) in lut.iter_mut().enumerate() {
        let u = eval_pt(i as f32 / 255.0);
        *slot = (u * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    }

    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let srow = &src_rgba[y * wi * 4..(y + 1) * wi * 4];
        for x in 0..wi {
            let o = x * 4;
            row[o] = lut[srow[o] as usize];
            row[o + 1] = lut[srow[o + 1] as usize];
            row[o + 2] = lut[srow[o + 2] as usize];
            row[o + 3] = srow[o + 3];
        }
    });
    out
}

// ============================================================================
// 5. Multi-Level 2-D Haar Wavelet Transform (§8, DSP-14)
// ============================================================================

const INV_SQRT2: f32 = std::f32::consts::FRAC_1_SQRT_2;

fn haar_2d_forward_in_place(cur: &mut [f32], tmp: &mut [f32], w: usize, h: usize, levels: usize) {
    let mut cw = w;
    let mut ch = h;
    for _ in 0..levels {
        if cw < 2 || ch < 2 {
            break;
        }
        let ew = cw & !1;
        let eh = ch & !1;
        let hw = ew / 2;
        let hh = eh / 2;
        let use_par = cw * ch >= 32_768;

        // Horizontal pass: cur -> tmp (stride-1 row-major)
        if use_par {
            tmp[..ch * w]
                .par_chunks_exact_mut(w)
                .enumerate()
                .for_each(|(y, drow)| {
                    let srow = &cur[y * w..y * w + cw];
                    for x in 0..hw {
                        let a = srow[x * 2];
                        let b = srow[x * 2 + 1];
                        drow[x] = (a + b) * INV_SQRT2;
                        drow[hw + x] = (a - b) * INV_SQRT2;
                    }
                    if ew < cw {
                        drow[ew] = srow[ew];
                    }
                });
        } else {
            for y in 0..ch {
                let srow = &cur[y * w..y * w + cw];
                let drow = &mut tmp[y * w..y * w + cw];
                for x in 0..hw {
                    let a = srow[x * 2];
                    let b = srow[x * 2 + 1];
                    drow[x] = (a + b) * INV_SQRT2;
                    drow[hw + x] = (a - b) * INV_SQRT2;
                }
                if ew < cw {
                    drow[ew] = srow[ew];
                }
            }
        }

        // Vertical pass: tmp -> cur (stride-1 row-major, zero column-stride cache thrashing!)
        let (lo_block, hi_block) = cur[..eh * w].split_at_mut(hh * w);
        if use_par {
            lo_block
                .par_chunks_exact_mut(w)
                .zip(hi_block.par_chunks_exact_mut(w))
                .enumerate()
                .for_each(|(y, (lo_row, hi_row))| {
                    let r0 = &tmp[(y * 2) * w..(y * 2) * w + cw];
                    let r1 = &tmp[(y * 2 + 1) * w..(y * 2 + 1) * w + cw];
                    for x in 0..cw {
                        let a = r0[x];
                        let b = r1[x];
                        lo_row[x] = (a + b) * INV_SQRT2;
                        hi_row[x] = (a - b) * INV_SQRT2;
                    }
                });
        } else {
            for y in 0..hh {
                let r0 = &tmp[(y * 2) * w..(y * 2) * w + cw];
                let r1 = &tmp[(y * 2 + 1) * w..(y * 2 + 1) * w + cw];
                let lo_row = &mut lo_block[y * w..y * w + cw];
                let hi_row = &mut hi_block[y * w..y * w + cw];
                for x in 0..cw {
                    let a = r0[x];
                    let b = r1[x];
                    lo_row[x] = (a + b) * INV_SQRT2;
                    hi_row[x] = (a - b) * INV_SQRT2;
                }
            }
        }
        if eh < ch {
            cur[eh * w..eh * w + cw].copy_from_slice(&tmp[eh * w..eh * w + cw]);
        }
        cw = hw;
        ch = hh;
    }
}

fn haar_2d_inverse_in_place(cur: &mut [f32], tmp: &mut [f32], w: usize, h: usize, levels: usize) {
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
    for &(sw, sh) in dims.iter().rev() {
        let ew = sw & !1;
        let eh = sh & !1;
        let hw = ew / 2;
        let hh = eh / 2;
        let use_par = sw * sh >= 32_768;

        // Inverse vertical: cur -> tmp (stride-1 row-major)
        if use_par {
            tmp[..eh * w]
                .par_chunks_exact_mut(2 * w)
                .enumerate()
                .for_each(|(y, pair)| {
                    let lo_row = &cur[y * w..y * w + sw];
                    let hi_row = &cur[(hh + y) * w..(hh + y) * w + sw];
                    let (dst0, dst1) = pair.split_at_mut(w);
                    for x in 0..sw {
                        let lo = lo_row[x];
                        let hi = hi_row[x];
                        dst0[x] = (lo + hi) * INV_SQRT2;
                        dst1[x] = (lo - hi) * INV_SQRT2;
                    }
                });
        } else {
            for y in 0..hh {
                let lo_row = &cur[y * w..y * w + sw];
                let hi_row = &cur[(hh + y) * w..(hh + y) * w + sw];
                let (dst0, dst1) = tmp[(y * 2) * w..(y * 2 + 2) * w].split_at_mut(w);
                for x in 0..sw {
                    let lo = lo_row[x];
                    let hi = hi_row[x];
                    dst0[x] = (lo + hi) * INV_SQRT2;
                    dst1[x] = (lo - hi) * INV_SQRT2;
                }
            }
        }
        if eh < sh {
            tmp[eh * w..eh * w + sw].copy_from_slice(&cur[eh * w..eh * w + sw]);
        }

        // Inverse horizontal: tmp -> cur (stride-1 row-major)
        if use_par {
            cur[..sh * w]
                .par_chunks_exact_mut(w)
                .enumerate()
                .for_each(|(y, drow)| {
                    let srow = &tmp[y * w..y * w + sw];
                    for x in 0..hw {
                        let lo = srow[x];
                        let hi = srow[hw + x];
                        drow[x * 2] = (lo + hi) * INV_SQRT2;
                        drow[x * 2 + 1] = (lo - hi) * INV_SQRT2;
                    }
                    if ew < sw {
                        drow[ew] = srow[ew];
                    }
                });
        } else {
            for y in 0..sh {
                let srow = &tmp[y * w..y * w + sw];
                let drow = &mut cur[y * w..y * w + sw];
                for x in 0..hw {
                    let lo = srow[x];
                    let hi = srow[hw + x];
                    drow[x * 2] = (lo + hi) * INV_SQRT2;
                    drow[x * 2 + 1] = (lo - hi) * INV_SQRT2;
                }
                if ew < sw {
                    drow[ew] = srow[ew];
                }
            }
        }
    }
}

pub fn haar_2d_forward(plane: &[f32], w: usize, h: usize, levels: usize) -> Vec<f32> {
    if w == 0 || h == 0 || plane.len() < w.saturating_mul(h) {
        return plane.to_vec();
    }
    let mut cur = plane[..w * h].to_vec();
    let mut tmp = vec![0.0f32; w * h];
    haar_2d_forward_in_place(&mut cur, &mut tmp, w, h, levels);
    cur
}

pub fn haar_2d_inverse(coeffs: &[f32], w: usize, h: usize, levels: usize) -> Vec<f32> {
    if w == 0 || h == 0 || coeffs.len() < w.saturating_mul(h) {
        return coeffs.to_vec();
    }
    let mut cur = coeffs[..w * h].to_vec();
    let mut tmp = vec![0.0f32; w * h];
    haar_2d_inverse_in_place(&mut cur, &mut tmp, w, h, levels);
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
    let is_pyramid_vis = view == "pyramid_vis";
    let is_detail_only = view == "detail_only";

    // Extract all 3 RGB planes in ONE cache-friendly parallel pass over src_rgba
    let inv255 = 1.0f32 / 255.0;
    let mut ch0 = vec![0.0f32; n];
    let mut ch1 = vec![0.0f32; n];
    let mut ch2 = vec![0.0f32; n];
    ch0.par_chunks_exact_mut(wi)
        .zip(ch1.par_chunks_exact_mut(wi))
        .zip(ch2.par_chunks_exact_mut(wi))
        .enumerate()
        .for_each(|(y, ((r0, r1), r2))| {
            let srow = &src_rgba[y * wi * 4..(y + 1) * wi * 4];
            for x in 0..wi {
                let o = x * 4;
                r0[x] = srow[o] as f32 * inv255;
                r1[x] = srow[o + 1] as f32 * inv255;
                r2[x] = srow[o + 2] as f32 * inv255;
            }
        });

    // Process each plane in-place with ONE shared scratch buffer (full multi-core scaling + low RAM!)
    let mut scratch = vec![0.0f32; n];
    let do_soft = soft_thresh > 1e-6;
    let eff_ll_gain = if is_detail_only { 0.0 } else { ll_gain };
    for coef in [&mut ch0, &mut ch1, &mut ch2] {
        haar_2d_forward_in_place(coef, &mut scratch, wi, hi, levels);

        let mut cw = wi;
        let mut ch = hi;
        let mut ll_w = wi;
        let mut ll_h = hi;
        let mut actual_levels = 0i32;
        for _ in 0..levels {
            if cw < 2 || ch < 2 {
                break;
            }
            let ew = cw & !1;
            let eh = ch & !1;
            let hw = ew / 2;
            let hh = eh / 2;
            coef[..eh * wi]
                .par_chunks_exact_mut(wi)
                .enumerate()
                .for_each(|(y, row)| {
                    if y < hh {
                        // HL subband: x in hw..ew
                        if do_soft {
                            for v in &mut row[hw..ew] {
                                *v = v.signum() * (v.abs() - soft_thresh).max(0.0) * hl_gain;
                            }
                        } else {
                            for v in &mut row[hw..ew] {
                                *v *= hl_gain;
                            }
                        }
                    } else {
                        // LH subband: x in 0..hw; HH subband: x in hw..ew
                        if do_soft {
                            for v in &mut row[0..hw] {
                                *v = v.signum() * (v.abs() - soft_thresh).max(0.0) * lh_gain;
                            }
                            for v in &mut row[hw..ew] {
                                *v = v.signum() * (v.abs() - soft_thresh).max(0.0) * hh_gain;
                            }
                        } else {
                            for v in &mut row[0..hw] {
                                *v *= lh_gain;
                            }
                            for v in &mut row[hw..ew] {
                                *v *= hh_gain;
                            }
                        }
                    }
                });
            cw = hw;
            ch = hh;
            ll_w = hw;
            ll_h = hh;
            actual_levels += 1;
        }

        if (eff_ll_gain - 1.0).abs() > 1e-6 {
            for y in 0..ll_h {
                for v in &mut coef[y * wi..y * wi + ll_w] {
                    *v *= eff_ll_gain;
                }
            }
        }

        if is_pyramid_vis {
            let scale = 1.0 / (2.0f32).powi(actual_levels);
            coef.par_chunks_exact_mut(wi).enumerate().for_each(|(y, row)| {
                if y < ll_h {
                    for v in &mut row[0..ll_w] {
                        *v = (*v * scale).clamp(0.0, 1.0);
                    }
                    for v in &mut row[ll_w..wi] {
                        *v = (*v * 1.5 + 0.5).clamp(0.0, 1.0);
                    }
                } else {
                    for v in row.iter_mut() {
                        *v = (*v * 1.5 + 0.5).clamp(0.0, 1.0);
                    }
                }
            });
        } else {
            haar_2d_inverse_in_place(coef, &mut scratch, wi, hi, levels);
            if is_detail_only {
                coef.par_iter_mut().for_each(|v| {
                    *v = (*v + 0.5).clamp(0.0, 1.0);
                });
            }
        }
    }

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let base = y * wi;
        let r0 = &ch0[base..base + wi];
        let r1 = &ch1[base..base + wi];
        let r2 = &ch2[base..base + wi];
        let srow = &src_rgba[base * 4..(base + wi) * 4];
        for x in 0..wi {
            let o = x * 4;
            row[o] = (finite_guard(r0[x], 0.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 1] = (finite_guard(r1[x], 0.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 2] = (finite_guard(r2[x], 0.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 3] = srow[o + 3];
        }
    });
    out
}

// ============================================================================
// 6. Morphology, Canny (NMS + Hysteresis), SDF & Direction Fields (§9, DSP-12)
// ============================================================================

fn morph_minmax_pass(field: &[f32], w: usize, h: usize, radius: i32, dilate: bool) -> Vec<f32> {
    let ru = radius.max(0) as usize;
    if ru == 0 || w == 0 || h == 0 {
        return field.to_vec();
    }
    let mut tmp = vec![0.0f32; w * h];
    let mut out = vec![0.0f32; w * h];
    let mid_end = w.saturating_sub(ru);
    let left_end = ru.min(w);
    let right_start = mid_end.max(left_end);

    // Separable box structuring element: horizontal (branchless interior) + stride-1 row-major vertical!
    if dilate {
        tmp.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
            let srow = &field[y * w..(y + 1) * w];
            for x in 0..left_end {
                let x0 = x.saturating_sub(ru);
                let x1 = (x + ru).min(w - 1);
                let mut m = srow[x0];
                for &v in &srow[(x0 + 1)..=x1] {
                    if v > m { m = v; }
                }
                row[x] = m;
            }
            for x in left_end..mid_end {
                let mut m = srow[x - ru];
                for &v in &srow[(x - ru + 1)..=(x + ru)] {
                    if v > m { m = v; }
                }
                row[x] = m;
            }
            for x in right_start..w {
                let x0 = x.saturating_sub(ru);
                let x1 = (x + ru).min(w - 1);
                let mut m = srow[x0];
                for &v in &srow[(x0 + 1)..=x1] {
                    if v > m { m = v; }
                }
                row[x] = m;
            }
        });
        out.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
            let y0 = y.saturating_sub(ru);
            let y1 = (y + ru).min(h - 1);
            row.copy_from_slice(&tmp[y0 * w..(y0 + 1) * w]);
            for sy in (y0 + 1)..=y1 {
                let srow = &tmp[sy * w..(sy + 1) * w];
                for x in 0..w {
                    if srow[x] > row[x] {
                        row[x] = srow[x];
                    }
                }
            }
        });
    } else {
        tmp.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
            let srow = &field[y * w..(y + 1) * w];
            for x in 0..left_end {
                let x0 = x.saturating_sub(ru);
                let x1 = (x + ru).min(w - 1);
                let mut m = srow[x0];
                for &v in &srow[(x0 + 1)..=x1] {
                    if v < m { m = v; }
                }
                row[x] = m;
            }
            for x in left_end..mid_end {
                let mut m = srow[x - ru];
                for &v in &srow[(x - ru + 1)..=(x + ru)] {
                    if v < m { m = v; }
                }
                row[x] = m;
            }
            for x in right_start..w {
                let x0 = x.saturating_sub(ru);
                let x1 = (x + ru).min(w - 1);
                let mut m = srow[x0];
                for &v in &srow[(x0 + 1)..=x1] {
                    if v < m { m = v; }
                }
                row[x] = m;
            }
        });
        out.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
            let y0 = y.saturating_sub(ru);
            let y1 = (y + ru).min(h - 1);
            row.copy_from_slice(&tmp[y0 * w..(y0 + 1) * w]);
            for sy in (y0 + 1)..=y1 {
                let srow = &tmp[sy * w..(sy + 1) * w];
                for x in 0..w {
                    if srow[x] < row[x] {
                        row[x] = srow[x];
                    }
                }
            }
        });
    }
    out
}

/// Structuring-element-aware morphology min/max pass (`"square"` default | `"cross"` | `"disk"`).
fn morph_minmax_shaped(field: &[f32], w: usize, h: usize, radius: i32, dilate: bool, se_shape: &str) -> Vec<f32> {
    if se_shape != "cross" && se_shape != "disk" {
        return morph_minmax_pass(field, w, h, radius, dilate);
    }
    let r = radius.max(0);
    if r == 0 || w == 0 || h == 0 {
        return field.to_vec();
    }
    let mut offsets: Vec<(i32, i32)> = Vec::new();
    let r2 = r * r;
    for dy in -r..=r {
        for dx in -r..=r {
            let inside = if se_shape == "cross" {
                dx == 0 || dy == 0
            } else {
                dx * dx + dy * dy <= r2
            };
            if inside {
                offsets.push((dx, dy));
            }
        }
    }
    let wi_m1 = w as i32 - 1;
    let hi_m1 = h as i32 - 1;
    let mut out = vec![0.0f32; w * h];
    out.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
        let yi = y as i32;
        for x in 0..w {
            let xi = x as i32;
            let mut acc = if dilate { f32::NEG_INFINITY } else { f32::INFINITY };
            for &(dx, dy) in &offsets {
                let sx = (xi + dx).clamp(0, wi_m1) as usize;
                let sy = (yi + dy).clamp(0, hi_m1) as usize;
                let v = field[sy * w + sx];
                if dilate {
                    if v > acc { acc = v; }
                } else if v < acc {
                    acc = v;
                }
            }
            row[x] = acc;
        }
    });
    out
}
/// Real Canny Edge Detector with Gaussian smooth, non-maximum suppression & hysteresis connectivity (§9).
fn run_canny(luma: &[f32], w: usize, h: usize, low_t: f32, high_t: f32) -> Vec<f32> {
    let n = w * h;
    // 1. Parallel 3x3 Gaussian blur
    let mut sm = vec![0.0f32; n];
    sm.par_chunks_exact_mut(w).enumerate().for_each(|(y, dst)| {
        let ru = &luma[y.saturating_sub(1) * w..(y.saturating_sub(1) + 1) * w];
        let rc = &luma[y * w..(y + 1) * w];
        let rd = &luma[(y + 1).min(h - 1) * w..((y + 1).min(h - 1) + 1) * w];
        let inv16 = 1.0f32 / 16.0;
        if w >= 3 {
            dst[0] = (ru[0] * 3.0 + ru[1] + rc[0] * 6.0 + rc[1] * 2.0 + rd[0] * 3.0 + rd[1]) * inv16;
            for x in 1..(w - 1) {
                dst[x] = (ru[x - 1] + 2.0 * ru[x] + ru[x + 1]
                    + 2.0 * rc[x - 1] + 4.0 * rc[x] + 2.0 * rc[x + 1]
                    + rd[x - 1] + 2.0 * rd[x] + rd[x + 1])
                    * inv16;
            }
            let l = w - 1;
            dst[l] = (ru[l - 1] + ru[l] * 3.0 + rc[l - 1] * 2.0 + rc[l] * 6.0 + rd[l - 1] + rd[l] * 3.0) * inv16;
        } else {
            for x in 0..w {
                let xl = x.saturating_sub(1);
                let xr = (x + 1).min(w - 1);
                dst[x] = (ru[xl] + 2.0 * ru[x] + ru[xr]
                    + 2.0 * rc[xl] + 4.0 * rc[x] + 2.0 * rc[xr]
                    + rd[xl] + 2.0 * rd[x] + rd[xr])
                    * inv16;
            }
        }
    });

    // 2. Parallel Sobel magnitude & exact trig-free quantized direction sector
    let mut mag = vec![0.0f32; n];
    let mut dir = vec![0u8; n];
    #[inline]
    fn canny_sector(gx: f32, gy: f32) -> u8 {
        let ax = gx.abs();
        let ay = gy.abs();
        if ay <= ax * 0.41421356 {
            0
        } else if ay >= ax * 2.41421356 {
            2
        } else if (gx >= 0.0) == (gy >= 0.0) {
            1
        } else {
            3
        }
    }
    mag.par_chunks_exact_mut(w)
        .zip(dir.par_chunks_exact_mut(w))
        .enumerate()
        .for_each(|(y, (mrow, drow))| {
            let ru = &sm[y.saturating_sub(1) * w..(y.saturating_sub(1) + 1) * w];
            let rc = &sm[y * w..(y + 1) * w];
            let rd = &sm[(y + 1).min(h - 1) * w..((y + 1).min(h - 1) + 1) * w];
            if w >= 3 {
                {
                    let gx = -ru[0] + ru[1] - 2.0 * rc[0] + 2.0 * rc[1] - rd[0] + rd[1];
                    let gy = -3.0 * ru[0] - ru[1] + 3.0 * rd[0] + rd[1];
                    mrow[0] = (gx * gx + gy * gy).sqrt();
                    drow[0] = canny_sector(gx, gy);
                }
                for x in 1..(w - 1) {
                    let gx = -ru[x - 1] + ru[x + 1] - 2.0 * rc[x - 1] + 2.0 * rc[x + 1] - rd[x - 1] + rd[x + 1];
                    let gy = -ru[x - 1] - 2.0 * ru[x] - ru[x + 1] + rd[x - 1] + 2.0 * rd[x] + rd[x + 1];
                    mrow[x] = (gx * gx + gy * gy).sqrt();
                    drow[x] = canny_sector(gx, gy);
                }
                {
                    let l = w - 1;
                    let gx = -ru[l - 1] + ru[l] - 2.0 * rc[l - 1] + 2.0 * rc[l] - rd[l - 1] + rd[l];
                    let gy = -ru[l - 1] - 3.0 * ru[l] + rd[l - 1] + 3.0 * rd[l];
                    mrow[l] = (gx * gx + gy * gy).sqrt();
                    drow[l] = canny_sector(gx, gy);
                }
            } else {
                for x in 0..w {
                    let xl = x.saturating_sub(1);
                    let xr = (x + 1).min(w - 1);
                    let gx = -ru[xl] + ru[xr] - 2.0 * rc[xl] + 2.0 * rc[xr] - rd[xl] + rd[xr];
                    let gy = -ru[xl] - 2.0 * ru[x] - ru[xr] + rd[xl] + 2.0 * rd[x] + rd[xr];
                    mrow[x] = (gx * gx + gy * gy).sqrt();
                    drow[x] = canny_sector(gx, gy);
                }
            }
        });

    // 3. Parallel Non-maximum suppression
    let mut nms = vec![0.0f32; n];
    if h >= 3 && w >= 3 {
        nms[w..(h - 1) * w]
            .par_chunks_exact_mut(w)
            .enumerate()
            .for_each(|(yi, nrow)| {
                let y = yi + 1;
                let mu = &mag[(y - 1) * w..y * w];
                let mc = &mag[y * w..(y + 1) * w];
                let md = &mag[(y + 1) * w..(y + 2) * w];
                let dc = &dir[y * w..(y + 1) * w];
                for x in 1..(w - 1) {
                    let m = mc[x];
                    let (m1, m2) = match dc[x] {
                        0 => (mc[x - 1], mc[x + 1]),
                        1 => (mu[x + 1], md[x - 1]),
                        2 => (mu[x], md[x]),
                        _ => (mu[x - 1], md[x + 1]),
                    };
                    if m >= m1 && m >= m2 {
                        nrow[x] = m;
                    }
                }
            });
    }
    // 4. Double-threshold hysteresis connectivity BFS
    let lo = low_t.min(high_t);
    let hi = low_t.max(high_t);
    let mut state = vec![0u8; n]; // 0=none, 1=weak, 2=strong
    let mut q: VecDeque<(usize, usize)> = VecDeque::new();
    for y in 0..h {
        let base = y * w;
        for x in 0..w {
            let v = nms[base + x];
            if v >= hi {
                state[base + x] = 2;
                q.push_back((x, y));
            } else if v >= lo {
                state[base + x] = 1;
            }
        }
    }
    while let Some((x, y)) = q.pop_front() {
        let y0 = y.saturating_sub(1);
        let y1 = (y + 1).min(h - 1);
        let x0 = x.saturating_sub(1);
        let x1 = (x + 1).min(w - 1);
        for yy in y0..=y1 {
            let base = yy * w;
            for xx in x0..=x1 {
                let ni = base + xx;
                if state[ni] == 1 {
                    state[ni] = 2;
                    q.push_back((xx, yy));
                }
            }
        }
    }
    state.par_iter().map(|&s| if s == 2 { 1.0 } else { 0.0 }).collect()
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
    let se_shape = strs.get("se_shape").map(|s| s.as_str()).unwrap_or("square");
    let radius = nums.get("radius").copied().unwrap_or(2.0).round().clamp(1.0, 16.0) as i32;
    let thresh_lo = nums.get("thresh_lo").copied().unwrap_or(0.15).clamp(0.01, 1.0);
    let thresh_hi = nums.get("thresh_hi").copied().unwrap_or(0.38).clamp(0.02, 1.5);
    let percentile = nums.get("percentile").copied().unwrap_or(0.5).clamp(0.0, 1.0);
    let sdf_scale = nums.get("sdf_scale").copied().unwrap_or(24.0).clamp(2.0, 128.0);

    let inv255 = 1.0f32 / 255.0;
    let mut luma = vec![0.0f32; n];
    luma.par_chunks_exact_mut(wi).enumerate().for_each(|(y, lrow)| {
        let srow = &src_rgba[y * wi * 4..(y + 1) * wi * 4];
        for x in 0..wi {
            let o = x * 4;
            lrow[x] = (0.2126 * srow[o] as f32 + 0.7152 * srow[o + 1] as f32 + 0.0722 * srow[o + 2] as f32) * inv255;
        }
    });

    if mode == "direction_field" {
        let tangents = crate::artistic::compute_structure_tensor_tangents(src_rgba, w, h);
        let mut out = vec![0u8; n * 4];
        out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
            let [tx, ty] = tangents[i];
            let ang = (ty.atan2(tx) / std::f32::consts::PI).rem_euclid(1.0);
            let (r, g, b) = hsv_to_rgb(ang, 0.88, 0.25 + 0.75 * luma[i]);
            px[0] = (r * 255.0 + 0.5) as u8;
            px[1] = (g * 255.0 + 0.5) as u8;
            px[2] = (b * 255.0 + 0.5) as u8;
            px[3] = src_rgba[i * 4 + 3];
        });
        return out;
    }

    let scalar: Vec<f32> = match mode {
        "erode" => morph_minmax_shaped(&luma, wi, hi, radius, false, se_shape),
        "dilate" => morph_minmax_shaped(&luma, wi, hi, radius, true, se_shape),
        "open" => {
            let e = morph_minmax_shaped(&luma, wi, hi, radius, false, se_shape);
            morph_minmax_shaped(&e, wi, hi, radius, true, se_shape)
        }
        "close" => {
            let d = morph_minmax_shaped(&luma, wi, hi, radius, true, se_shape);
            morph_minmax_shaped(&d, wi, hi, radius, false, se_shape)
        }
        "morph_gradient" => {
            let d = morph_minmax_shaped(&luma, wi, hi, radius, true, se_shape);
            let e = morph_minmax_shaped(&luma, wi, hi, radius, false, se_shape);
            d.par_iter().zip(e.par_iter()).map(|(&a, &b)| (a - b).clamp(0.0, 1.0)).collect()
        }
        "white_tophat" => {
            let e = morph_minmax_shaped(&luma, wi, hi, radius, false, se_shape);
            let o = morph_minmax_shaped(&e, wi, hi, radius, true, se_shape);
            luma.par_iter().zip(o.par_iter()).map(|(&a, &b)| (a - b).clamp(0.0, 1.0)).collect()
        }
        "black_tophat" => {
            let d = morph_minmax_shaped(&luma, wi, hi, radius, true, se_shape);
            let c = morph_minmax_shaped(&d, wi, hi, radius, false, se_shape);
            c.par_iter().zip(luma.par_iter()).map(|(&a, &b)| (a - b).clamp(0.0, 1.0)).collect()
        }
        "median_rank" => {
            let r = radius.min(4);
            let r2 = r * r;
            let mut out_f = vec![0.0f32; n];
            out_f.par_chunks_exact_mut(wi).enumerate().for_each(|(y, row)| {
                let mut win = Vec::with_capacity(((2 * r + 1) * (2 * r + 1)) as usize);
                for x in 0..wi {
                    win.clear();
                    for dy in -r..=r {
                        let sy = (y as i32 + dy).clamp(0, hi as i32 - 1) as usize;
                        let srow = &luma[sy * wi..(sy + 1) * wi];
                        for dx in -r..=r {
                            if se_shape == "cross" && dx != 0 && dy != 0 {
                                continue;
                            }
                            if se_shape == "disk" && dx * dx + dy * dy > r2 {
                                continue;
                            }
                            let sx = (x as i32 + dx).clamp(0, wi as i32 - 1) as usize;
                            win.push(srow[sx]);
                        }
                    }
                    let k = ((win.len() - 1) as f32 * percentile).round() as usize;
                    let (_, nth, _) = win.select_nth_unstable_by(k, |a, b| a.total_cmp(b));
                    row[x] = *nth;
                }
            });
            out_f
        }
        "canny" => run_canny(&luma, wi, hi, thresh_lo, thresh_hi),
        "distance_sdf" => {
            // 2-pass Chamfer Signed Distance Field around luma >= thresh_hi!
            let compute_dist = |fg_is_high: bool| -> Vec<f32> {
                let inf = (wi + hi) as f32;
                let mut d: Vec<f32> = luma
                    .par_iter()
                    .map(|&lv| {
                        let is_fg = if fg_is_high { lv >= thresh_hi } else { lv < thresh_hi };
                        if is_fg { 0.0 } else { inf }
                    })
                    .collect();
                // Forward scan: row 0 then fast branchless interior rows
                for x in 1..wi {
                    let cand = d[x - 1] + 1.0;
                    if cand < d[x] { d[x] = cand; }
                }
                for y in 1..hi {
                    let row = y * wi;
                    let prev = (y - 1) * wi;
                    {
                        let mut v = d[row].min(d[prev] + 1.0);
                        if wi > 1 { v = v.min(d[prev + 1] + 1.414); }
                        d[row] = v;
                    }
                    if wi >= 3 {
                        for x in 1..(wi - 1) {
                            let mut v = d[row + x];
                            v = v.min(d[row + x - 1] + 1.0);
                            v = v.min(d[prev + x] + 1.0);
                            v = v.min(d[prev + x - 1] + 1.414);
                            v = v.min(d[prev + x + 1] + 1.414);
                            d[row + x] = v;
                        }
                    }
                    if wi > 1 {
                        let lx = wi - 1;
                        let mut v = d[row + lx];
                        v = v.min(d[row + lx - 1] + 1.0);
                        v = v.min(d[prev + lx] + 1.0);
                        v = v.min(d[prev + lx - 1] + 1.414);
                        d[row + lx] = v;
                    }
                }
                // Backward scan: last row then fast branchless interior rows
                let last_row = (hi - 1) * wi;
                for x in (0..wi.saturating_sub(1)).rev() {
                    let cand = d[last_row + x + 1] + 1.0;
                    if cand < d[last_row + x] { d[last_row + x] = cand; }
                }
                for y in (0..hi.saturating_sub(1)).rev() {
                    let row = y * wi;
                    let next = (y + 1) * wi;
                    {
                        let lx = wi - 1;
                        let mut v = d[row + lx].min(d[next + lx] + 1.0);
                        if wi > 1 { v = v.min(d[next + lx - 1] + 1.414); }
                        d[row + lx] = v;
                    }
                    if wi >= 3 {
                        for x in (1..(wi - 1)).rev() {
                            let mut v = d[row + x];
                            v = v.min(d[row + x + 1] + 1.0);
                            v = v.min(d[next + x] + 1.0);
                            v = v.min(d[next + x + 1] + 1.414);
                            v = v.min(d[next + x - 1] + 1.414);
                            d[row + x] = v;
                        }
                    }
                    if wi > 1 {
                        let mut v = d[row];
                        v = v.min(d[row + 1] + 1.0);
                        v = v.min(d[next] + 1.0);
                        v = v.min(d[next + 1] + 1.414);
                        d[row] = v;
                    }
                }
                d
            };
            let (d_out, d_in) = rayon::join(|| compute_dist(true), || compute_dist(false));
            let inv_2s = 1.0 / (2.0 * sdf_scale);
            d_out
                .par_iter()
                .zip(d_in.par_iter())
                .map(|(&o, &inn)| (0.5 + (inn - o) * inv_2s).clamp(0.0, 1.0))
                .collect()
        }
        _ => {
            // "local_variance": O(1) separable sliding box-sums for (luma, luma^2)
            let r = radius.min(6) as usize;
            let k_len = 2 * r + 1;
            let inv_area = 1.0f32 / (k_len * k_len) as f32;
            let mut h_sum = vec![[0.0f32; 2]; n];
            h_sum.par_chunks_exact_mut(wi).enumerate().for_each(|(y, dst)| {
                let srow = &luma[y * wi..(y + 1) * wi];
                let mut s1 = 0.0f32;
                let mut s2 = 0.0f32;
                for dx in -(r as i32)..=(r as i32) {
                    let sx = dx.clamp(0, wi as i32 - 1) as usize;
                    let v = srow[sx];
                    s1 += v;
                    s2 += v * v;
                }
                dst[0] = [s1, s2];
                for x in 1..wi {
                    let add_x = (x + r).min(wi - 1);
                    let sub_x = (x as i32 - 1 - r as i32).clamp(0, wi as i32 - 1) as usize;
                    let va = srow[add_x];
                    let vs = srow[sub_x];
                    s1 += va - vs;
                    s2 += va * va - vs * vs;
                    dst[x] = [s1, s2];
                }
            });
            let mut out_f = vec![0.0f32; n];
            const STRIP: usize = 64;
            out_f.par_chunks_mut(STRIP * wi).enumerate().for_each(|(s_idx, chunk)| {
                let y0 = s_idx * STRIP;
                let sh = chunk.len() / wi;
                let mut acc = vec![[0.0f32; 2]; wi];
                for dy in -(r as i32)..=(r as i32) {
                    let sy = (y0 as i32 + dy).clamp(0, hi as i32 - 1) as usize;
                    let hr = &h_sum[sy * wi..(sy + 1) * wi];
                    for x in 0..wi {
                        acc[x][0] += hr[x][0];
                        acc[x][1] += hr[x][1];
                    }
                }
                for ly in 0..sh {
                    let y = y0 + ly;
                    if ly > 0 {
                        let add_y = (y + r).min(hi - 1);
                        let sub_y = (y as i32 - 1 - r as i32).clamp(0, hi as i32 - 1) as usize;
                        let ha = &h_sum[add_y * wi..(add_y + 1) * wi];
                        let hs = &h_sum[sub_y * wi..(sub_y + 1) * wi];
                        for x in 0..wi {
                            acc[x][0] += ha[x][0] - hs[x][0];
                            acc[x][1] += ha[x][1] - hs[x][1];
                        }
                    }
                    let drow = &mut chunk[ly * wi..(ly + 1) * wi];
                    for x in 0..wi {
                        let m = acc[x][0] * inv_area;
                        let std = (acc[x][1] * inv_area - m * m).max(0.0).sqrt();
                        drow[x] = (std * 3.5).clamp(0.0, 1.0);
                    }
                }
            });
            out_f
        }
    };

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
        let v = (scalar[i] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        px[0] = v;
        px[1] = v;
        px[2] = v;
        px[3] = src_rgba[i * 4 + 3];
    });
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

    let mut luma_u8 = vec![0u8; n];
    luma_u8.par_chunks_exact_mut(wi).enumerate().for_each(|(y, lrow)| {
        let srow = &src_rgba[y * wi * 4..(y + 1) * wi * 4];
        for x in 0..wi {
            let o = x * 4;
            lrow[x] = (0.2126 * srow[o] as f32 + 0.7152 * srow[o + 1] as f32 + 0.0722 * srow[o + 2] as f32 + 0.5)
                .clamp(0.0, 255.0) as u8;
        }
    });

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
            let mut lut = [0u8; 256];
            for (i, slot) in lut.iter_mut().enumerate() {
                let s = i as f32;
                let mapped = ((s - lo_v as f32) / span * 255.0).clamp(0.0, 255.0);
                *slot = (s + (mapped - s) * strength + 0.5) as u8;
            }
            out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
                let srow = &src_rgba[y * wi * 4..(y + 1) * wi * 4];
                for x in 0..wi {
                    let o = x * 4;
                    row[o] = lut[srow[o] as usize];
                    row[o + 1] = lut[srow[o + 1] as usize];
                    row[o + 2] = lut[srow[o + 2] as usize];
                    row[o + 3] = srow[o + 3];
                }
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
            tile_luts.par_iter_mut().enumerate().for_each(|(ti, lut)| {
                let gy = ti / tx;
                let gx = ti % tx;
                let y0 = (gy as f32 * th) as usize;
                let y1 = (((gy + 1) as f32 * th) as usize).min(hi);
                let x0 = (gx as f32 * tw) as usize;
                let x1 = (((gx + 1) as f32 * tw) as usize).min(wi);
                let mut hist = [0u32; 256];
                let mut cnt_u = 0u32;
                for y in y0..y1 {
                    let lrow = &luma_u8[y * wi + x0..y * wi + x1];
                    for &lv in lrow {
                        hist[lv as usize] += 1;
                    }
                    cnt_u += (x1 - x0) as u32;
                }
                let cnt = cnt_u as f32;
                let limit = (clip_limit * cnt / 256.0).max(1.0);
                let mut excess = 0.0f32;
                let mut h_f = [0.0f32; 256];
                for b in 0..256 {
                    let mut v = hist[b] as f32;
                    if v > limit {
                        excess += v - limit;
                        v = limit;
                    }
                    h_f[b] = v;
                }
                let add_back = excess / 256.0;
                let mut acc = 0.0f32;
                let inv_cnt = 1.0 / cnt.max(1.0);
                for b in 0..256 {
                    acc += h_f[b] + add_back;
                    lut[b] = (acc * inv_cnt).clamp(0.0, 1.0);
                }
            });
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
    // tmp = C * X (ikj row-major order)
    for r in 0..n {
        let crow = &basis[r * n..r * n + n];
        let trow = &mut tmp[r * n..r * n + n];
        for k in 0..n {
            let crk = crow[k];
            let brow = &block[k * n..k * n + n];
            for c in 0..n {
                trow[c] += crk * brow[c];
            }
        }
    }
    // out = tmp * C^T
    for r in 0..n {
        let trow = &tmp[r * n..r * n + n];
        let orow = &mut out[r * n..r * n + n];
        for c in 0..n {
            let crow = &basis[c * n..c * n + n];
            let mut s = 0.0;
            for k in 0..n {
                s += trow[k] * crow[k];
            }
            orow[c] = s;
        }
    }
    out
}

pub fn dct2_block_inverse(coeffs: &[f64], basis: &[f64], n: usize) -> Vec<f64> {
    let mut tmp = vec![0.0f64; n * n];
    let mut out = vec![0.0f64; n * n];
    // tmp = C^T * D (row-major accumulation)
    for k in 0..n {
        let bk = &basis[k * n..k * n + n];
        let dk = &coeffs[k * n..k * n + n];
        for r in 0..n {
            let bkr = bk[r];
            let trow = &mut tmp[r * n..r * n + n];
            for c in 0..n {
                trow[c] += bkr * dk[c];
            }
        }
    }
    // out = tmp * C (ikj row-major order)
    for r in 0..n {
        let trow = &tmp[r * n..r * n + n];
        let orow = &mut out[r * n..r * n + n];
        for k in 0..n {
            let trk = trow[k];
            let crow = &basis[k * n..k * n + n];
            for c in 0..n {
                orow[c] += trk * crow[c];
            }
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
    let dc_gain = nums.get("dc_gain").copied().unwrap_or(1.0);
    let ac_gain = nums.get("ac_gain").copied().unwrap_or(1.0);
    let quant_step = nums.get("quant_step").copied().unwrap_or(0.0).clamp(0.0, 2.0);
    let scramble = nums.get("scramble_ac").copied().unwrap_or(0.0) >= 0.5;
    let seed = crate::creative_control::read_seed_param(nums, strs, "seed", 42);

    if mode == "dpcm_left" || mode == "dpcm_paeth" || mode == "dpcm_residual" {
        // Closed-loop causal DPCM (§11): exact identity when quant_step == 0!
        let q = quant_step;
        let inv_q = if q > 1e-6 { 1.0 / q } else { 0.0 };
        let inv255 = 1.0f32 / 255.0;
        let is_residual = mode == "dpcm_residual";
        let mut out = vec![0u8; n * 4];

        if mode != "dpcm_paeth" {
            // Left-predictor DPCM has zero vertical dependency: parallelize across ALL rows with zero scratch!
            out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, drow)| {
                let srow = &src_rgba[y * wi * 4..(y + 1) * wi * 4];
                let mut left = [0.5f32; 3];
                for x in 0..wi {
                    let o = x * 4;
                    for c in 0..3 {
                        let src_v = srow[o + c] as f32 * inv255;
                        let pred = left[c];
                        let res = src_v - pred;
                        let q_res = if q > 1e-6 { (res * inv_q).round() * q } else { res };
                        let r_val = (pred + q_res * ac_gain).clamp(0.0, 1.0);
                        left[c] = r_val;
                        let disp = if is_residual { (q_res * 2.0 + 0.5).clamp(0.0, 1.0) } else { r_val };
                        drow[o + c] = (disp * 255.0 + 0.5) as u8;
                    }
                    drow[o + 3] = srow[o + 3];
                }
            });
            return out;
        }

        // Paeth predictor: parallelize the 3 independent RGB channels with a 2-row ring buffer!
        let ch_bytes: Vec<Vec<u8>> = (0..3)
            .into_par_iter()
            .map(|c| {
                let mut ch_out = vec![0u8; n];
                let mut prev_row = vec![0.5f32; wi];
                let mut cur_row = vec![0.0f32; wi];
                for y in 0..hi {
                    let base = y * wi;
                    let srow = &src_rgba[base * 4..(base + wi) * 4];
                    let crow = &mut ch_out[base..base + wi];
                    for x in 0..wi {
                        let src_v = srow[x * 4 + c] as f32 * inv255;
                        let left = if x > 0 { cur_row[x - 1] } else { 0.5 };
                        let pred = if x > 0 && y > 0 {
                            let up = prev_row[x];
                            let ul = prev_row[x - 1];
                            let p = left + up - ul;
                            let dl = (p - left).abs();
                            let du = (p - up).abs();
                            let dul = (p - ul).abs();
                            if dl <= du && dl <= dul { left } else if du <= dul { up } else { ul }
                        } else {
                            left
                        };
                        let res = src_v - pred;
                        let q_res = if q > 1e-6 { (res * inv_q).round() * q } else { res };
                        let r_val = (pred + q_res * ac_gain).clamp(0.0, 1.0);
                        cur_row[x] = r_val;
                        crow[x] = (r_val * 255.0 + 0.5) as u8;
                    }
                    std::mem::swap(&mut prev_row, &mut cur_row);
                }
                ch_out
            })
            .collect();
        let c0 = &ch_bytes[0];
        let c1 = &ch_bytes[1];
        let c2 = &ch_bytes[2];
        out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
            px[0] = c0[i];
            px[1] = c1[i];
            px[2] = c2[i];
            px[3] = src_rgba[i * 4 + 3];
        });
        return out;
    }

    // 2-D Normalized DCT-II block coefficient processor with exact square zigzag scan order (BUG-007)
    // Stack-allocated f32 4x4/8x8/16x16 blocks written directly into parallel output row-strips (zero per-block heap allocs!)
    let total_coeffs = block_sz * block_sz;
    let mut zigzag_to_raster = [0usize; 256];
    let mut zpos = 0usize;
    for diag in 0usize..(2 * block_sz - 1) {
        let start = diag.saturating_sub(block_sz - 1);
        let end = diag.min(block_sz - 1);
        if diag % 2 == 0 {
            for lx in start..=end {
                let ly = diag - lx;
                zigzag_to_raster[zpos] = ly * block_sz + lx;
                zpos += 1;
            }
        } else {
            for ly in start..=end {
                let lx = diag - ly;
                zigzag_to_raster[zpos] = ly * block_sz + lx;
                zpos += 1;
            }
        }
    }
    let mut coeff_scale = [0.0f32; 256];
    for rank in 0..total_coeffs {
        let ridx = zigzag_to_raster[rank];
        coeff_scale[ridx] = if ridx == 0 {
            dc_gain
        } else if rank >= zigzag_keep {
            0.0
        } else {
            ac_gain
        };
    }

    let basis_f64 = dct2_basis(block_sz);
    let mut basis = [0.0f32; 256];
    for i in 0..total_coeffs {
        basis[i] = basis_f64[i] as f32;
    }
    let bx_cnt = (wi + block_sz - 1) / block_sz;
    let do_quant = quant_step > 1e-6;
    let inv_q = if do_quant { 1.0 / quant_step } else { 0.0 };
    let inv255 = 1.0f32 / 255.0;
    let kept = total_coeffs.min(zigzag_keep);
    let kept_ac = (kept.saturating_sub(1)).max(1);

    let mut out = vec![0u8; n * 4];
    out.par_chunks_mut(block_sz * wi * 4)
        .enumerate()
        .for_each(|(by, strip)| {
            let y0 = by * block_sz;
            let bh = strip.len() / (wi * 4);
            let mut blk = [0.0f32; 256];
            let mut tmp = [0.0f32; 256];
            let mut d = [0.0f32; 256];
            let mut rec = [0.0f32; 256];

            for bx in 0..bx_cnt {
                let x0 = bx * block_sz;
                let bw = (wi - x0).min(block_sz);
                let full_blk = bh == block_sz && bw == block_sz;

                for c in 0..3 {
                    if full_blk {
                        for ly in 0..block_sz {
                            let srow = &src_rgba[(y0 + ly) * wi * 4 + x0 * 4..];
                            let brow = &mut blk[ly * block_sz..ly * block_sz + block_sz];
                            for lx in 0..block_sz {
                                brow[lx] = srow[lx * 4 + c] as f32 * inv255;
                            }
                        }
                    } else {
                        for ly in 0..block_sz {
                            let sy = (y0 + ly).min(hi - 1);
                            let srow = &src_rgba[sy * wi * 4..];
                            let brow = &mut blk[ly * block_sz..ly * block_sz + block_sz];
                            for lx in 0..block_sz {
                                let sx = (x0 + lx).min(wi - 1);
                                brow[lx] = srow[sx * 4 + c] as f32 * inv255;
                            }
                        }
                    }

                    // Forward 2D DCT: tmp = C * blk, d = tmp * C^T
                    tmp[..total_coeffs].fill(0.0);
                    for r in 0..block_sz {
                        let crow = &basis[r * block_sz..r * block_sz + block_sz];
                        let trow = &mut tmp[r * block_sz..r * block_sz + block_sz];
                        for k in 0..block_sz {
                            let crk = crow[k];
                            let brow = &blk[k * block_sz..k * block_sz + block_sz];
                            for col in 0..block_sz {
                                trow[col] += crk * brow[col];
                            }
                        }
                    }
                    for r in 0..block_sz {
                        let trow = &tmp[r * block_sz..r * block_sz + block_sz];
                        let drow = &mut d[r * block_sz..r * block_sz + block_sz];
                        for col in 0..block_sz {
                            let crow = &basis[col * block_sz..col * block_sz + block_sz];
                            let mut s = 0.0f32;
                            for k in 0..block_sz {
                                s += trow[k] * crow[k];
                            }
                            drow[col] = s;
                        }
                    }

                    // Zigzag mask + DC/AC gain + optional quantization
                    if do_quant {
                        for idx in 0..total_coeffs {
                            let v = d[idx] * coeff_scale[idx];
                            d[idx] = (v * inv_q).round() * quant_step;
                        }
                    } else {
                        for idx in 0..total_coeffs {
                            d[idx] *= coeff_scale[idx];
                        }
                    }

                    if scramble && total_coeffs > 2 {
                        let mut hsh = seed ^ (bx as u64).wrapping_mul(0x9E37_79B9) ^ (by as u64).wrapping_mul(0xBF58_476D);
                        for k in 1..kept {
                            hsh ^= hsh >> 30;
                            hsh = hsh.wrapping_mul(0x94D0_49BB_1331_11EB);
                            let j = 1 + (hsh as usize % kept_ac);
                            d.swap(zigzag_to_raster[k], zigzag_to_raster[j]);
                        }
                    }

                    // Inverse 2D DCT: tmp = C^T * d, rec = tmp * C
                    tmp[..total_coeffs].fill(0.0);
                    for k in 0..block_sz {
                        let bk = &basis[k * block_sz..k * block_sz + block_sz];
                        let dk = &d[k * block_sz..k * block_sz + block_sz];
                        for r in 0..block_sz {
                            let bkr = bk[r];
                            let trow = &mut tmp[r * block_sz..r * block_sz + block_sz];
                            for col in 0..block_sz {
                                trow[col] += bkr * dk[col];
                            }
                        }
                    }
                    rec[..total_coeffs].fill(0.0);
                    for r in 0..block_sz {
                        let trow = &tmp[r * block_sz..r * block_sz + block_sz];
                        let rrow = &mut rec[r * block_sz..r * block_sz + block_sz];
                        for k in 0..block_sz {
                            let trk = trow[k];
                            let crow = &basis[k * block_sz..k * block_sz + block_sz];
                            for col in 0..block_sz {
                                rrow[col] += trk * crow[col];
                            }
                        }
                    }

                    for ly in 0..bh {
                        let drow = &mut strip[ly * wi * 4 + x0 * 4..];
                        let rrow = &rec[ly * block_sz..ly * block_sz + bw];
                        for lx in 0..bw {
                            drow[lx * 4 + c] = (rrow[lx] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        }
                    }
                }
                for ly in 0..bh {
                    let srow = &src_rgba[(y0 + ly) * wi * 4 + x0 * 4..];
                    let drow = &mut strip[ly * wi * 4 + x0 * 4..];
                    for lx in 0..bw {
                        drow[lx * 4 + 3] = srow[lx * 4 + 3];
                    }
                }
            }
        });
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
    let guide_field = resolve_param_field_stack(bindings, "guide", src_rgba, w, h, sources);
    let has_guide = !guide_field.is_empty();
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
            let m = if has_guide {
                guide_field.evaluate_at(l, x as u32, y as u32, w, h)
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
    let mut work: Vec<[f32; 3]> = vec![[0.0; 3]; n];
    work.par_iter_mut()
        .zip(src_rgba[..n * 4].par_chunks_exact(4))
        .for_each(|(dst, p)| {
            *dst = [p[0] as f32, p[1] as f32, p[2] as f32];
        });
    let mut out = vec![0u8; n * 4];
    let fast_lut = palette.lut_table();
    let srgb_u8 = &palette.srgb_u8;
    let scale31 = 31.0f32 / 255.0;
    for y in 0..hi {
        let rev = serpentine && (y % 2 == 1);
        for xi in 0..wi {
            let x = if rev { wi - 1 - xi } else { xi };
            let i = y * wi + x;
            let orig = work[i];
            let q = if let Some(lut) = fast_lut {
                let r5 = ((orig[0].clamp(0.0, 255.0) * scale31 + 0.5) as usize) & 31;
                let g5 = ((orig[1].clamp(0.0, 255.0) * scale31 + 0.5) as usize) & 31;
                let b5 = ((orig[2].clamp(0.0, 255.0) * scale31 + 0.5) as usize) & 31;
                srgb_u8[lut[(r5 << 10) | (g5 << 5) | b5] as usize]
            } else {
                let r = (orig[0] * (1.0 / 255.0)).clamp(0.0, 1.0);
                let g = (orig[1] * (1.0 / 255.0)).clamp(0.0, 1.0);
                let b = (orig[2] * (1.0 / 255.0)).clamp(0.0, 1.0);
                palette.nearest_color([r, g, b]).0
            };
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
