//! Deterministic Structured Noise Engine (§7):
//! Shared CPU/WGSL bit-exact integer hash, value noise, fBm, Worley cellular noise,
//! blue-noise tile lookup (reusing `crate::krita::dither_factor_blue_noise_64`),
//! bounded sparse-convolution Gabor noise, smooth/periodic quadrature temporal evolution,
//! and domain-warp vector fields.

use std::f32::consts::TAU;
use rayon::prelude::*;

use super::settings::{NoiseTimeMode, QualityTier};

// Distinct domain salts so adding a pass or probing never reseeds another branch (§7.2)
pub const SALT_COARSE: u32 = 0x1A2B_3C4D;
pub const SALT_MID: u32 = 0x2B3C_4D5E;
pub const SALT_GABOR: u32 = 0x3C4D_5E6F;
pub const SALT_FINE: u32 = 0x4D5E_6F70;
pub const SALT_WARP_X: u32 = 0x5E6F_7081;
pub const SALT_WARP_Y: u32 = 0x6F70_8192;
pub const SALT_SPARK: u32 = 0x7081_92A3;
pub const SALT_PIT: u32 = 0x8192_A3B4;
pub const SALT_QUANT: u32 = 0x92A3_B4C5;
pub const SALT_CHROMA_R: u32 = 0xA3B4_C5D6;
pub const SALT_CHROMA_G: u32 = 0xB4C5_D6E7;
pub const SALT_CHROMA_B: u32 = 0xC5D6_E7F8;
pub const SALT_COL: u32 = 0xD6E7_F809;
pub const SALT_LINE: u32 = 0xE7F8_091A;
pub const SALT_SENSOR: u32 = 0xF809_1A2B;

/// Exact WGSL-mirrored 32-bit integer hash (§7.2).
#[inline]
pub fn hash32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// Bit-exact signed lattice hash (§7.2): negative `i32` coordinates reinterpret bit patterns (`as u32`).
#[inline]
pub fn lattice_hash(ix: i32, iy: i32, seed: u32, salt: u32) -> u32 {
    let a = (ix as u32).wrapping_mul(0x9e37_79b9);
    let b = (iy as u32).wrapping_mul(0x85eb_ca6b);
    hash32(a ^ b ^ hash32(seed ^ salt))
}

#[inline]
pub fn lattice_hash3(ix: i32, iy: i32, iz: i32, seed: u32, salt: u32) -> u32 {
    let a = (ix as u32).wrapping_mul(0x9e37_79b9);
    let b = (iy as u32).wrapping_mul(0x85eb_ca6b);
    let c = (iz as u32).wrapping_mul(0xc2b2_ae35);
    hash32(a ^ b ^ c ^ hash32(seed ^ salt))
}

/// Exact `[0, 1)` uniform float using top 24 bits × 2^-24 (never rounds to 1.0 in f32).
#[inline]
pub fn random01(h: u32) -> f32 {
    ((h >> 8) as f32) * (1.0 / 16_777_216.0)
}

#[inline]
pub fn fade5(x: f32) -> f32 {
    x * x * x * (x * (x * 6.0 - 15.0) + 10.0)
}

#[inline]
pub fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let d = e1 - e0;
    if d.abs() < 1e-7 {
        return if x >= e1 { 1.0 } else { 0.0 };
    }
    let t = ((x - e0) / d).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Signed smooth value noise in `[-1, +1]` (§7.2).
#[inline]
pub fn value_noise_2d(px: f32, py: f32, seed: u32, salt: u32) -> f32 {
    let fx = px.floor();
    let fy = py.floor();
    let ix = fx as i32;
    let iy = fy as i32;
    let ux = fade5(px - fx);
    let uy = fade5(py - fy);
    let a = random01(lattice_hash(ix, iy, seed, salt));
    let b = random01(lattice_hash(ix + 1, iy, seed, salt));
    let c = random01(lattice_hash(ix, iy + 1, seed, salt));
    let d = random01(lattice_hash(ix + 1, iy + 1, seed, salt));
    let m0 = a + (b - a) * ux;
    let m1 = c + (d - c) * ux;
    2.0 * (m0 + (m1 - m0) * uy) - 1.0
}

/// Variance-preserving smooth temporal value noise (or exact quadrature periodic noise for loops, §7.4).
#[inline]
pub fn evolving_value_noise(
    px: f32,
    py: f32,
    t_sec: f32,
    rate_hz: f32,
    mode: NoiseTimeMode,
    loop_period_sec: f32,
    seed: u32,
    salt: u32,
) -> f32 {
    match mode {
        NoiseTimeMode::Locked => value_noise_2d(px, py, seed, salt),
        NoiseTimeMode::Drift => {
            let d = t_sec * rate_hz;
            value_noise_2d(px + d * 0.73, py - d * 0.51, seed, salt)
        }
        NoiseTimeMode::FrameStatic => {
            let fi = (t_sec * 30.0).round() as i32;
            let s = hash32(seed ^ (fi as u32).wrapping_mul(0x9e37_79b9));
            value_noise_2d(px, py, s, salt)
        }
        NoiseTimeMode::PeriodicQuadrature => {
            let period = loop_period_sec.max(0.05);
            let cycles = (rate_hz * period).round().max(1.0);
            let ang = TAU * cycles * (t_sec / period);
            let n0 = value_noise_2d(px, py, seed, salt);
            let n1 = value_noise_2d(px, py, seed.wrapping_add(0x51f1_5e7d), salt ^ 0xA5A5_5A5A);
            ang.cos() * n0 + ang.sin() * n1
        }
        NoiseTimeMode::Evolve => {
            let u = t_sec * rate_hz;
            let k = u.floor() as i32;
            let a = fade5(u - u.floor());
            let s0 = hash32(seed ^ (k as u32).wrapping_mul(0x9e37_79b9));
            let s1 = hash32(seed ^ (k.wrapping_add(1) as u32).wrapping_mul(0x9e37_79b9));
            let n0 = value_noise_2d(px, py, s0, salt);
            let n1 = value_noise_2d(px, py, s1, salt);
            let norm = ((1.0 - a) * (1.0 - a) + a * a).sqrt().max(1e-4);
            ((1.0 - a) * n0 + a * n1) / norm
        }
    }
}

/// Multi-octave fractal Brownian motion (signed, normalized RMS, §7.5).
pub fn fbm_2d(
    px: f32,
    py: f32,
    octaves: u32,
    t_sec: f32,
    rate_hz: f32,
    mode: NoiseTimeMode,
    loop_period_sec: f32,
    seed: u32,
    salt: u32,
) -> f32 {
    let oct = octaves.clamp(1, 8);
    let mut sum = 0.0f32;
    let mut amp = 1.0f32;
    let mut freq = 1.0f32;
    let mut w2 = 0.0f32;
    for o in 0..oct {
        let n = evolving_value_noise(
            px * freq,
            py * freq,
            t_sec,
            rate_hz * (1.0 + 0.25 * o as f32),
            mode,
            loop_period_sec,
            seed.wrapping_add(o.wrapping_mul(977)),
            salt,
        );
        sum += amp * n;
        w2 += amp * amp;
        freq *= 2.0;
        amp *= 0.5;
    }
    if w2 > 1e-6 { sum / w2.sqrt() } else { 0.0 }
}

/// Worley cellular distance noise (F1 nearest feature distance mapped to signed `[-1, +1]`, §7.1).
pub fn worley_f1_2d(px: f32, py: f32, seed: u32, salt: u32) -> f32 {
    let ix = px.floor() as i32;
    let iy = py.floor() as i32;
    let mut min_d2 = 1e9f32;
    for dy in -1..=1 {
        for dx in -1..=1 {
            let cx = ix + dx;
            let cy = iy + dy;
            let h = lattice_hash(cx, cy, seed, salt);
            let jx = random01(h);
            let jy = random01(hash32(h ^ 0x517c_c1b7));
            let ddx = (cx as f32 + jx) - px;
            let ddy = (cy as f32 + jy) - py;
            let d2 = ddx * ddx + ddy * ddy;
            if d2 < min_d2 {
                min_d2 = d2;
            }
        }
    }
    (1.0 - 2.0 * min_d2.sqrt().min(1.0)).clamp(-1.0, 1.0)
}

/// Blue-noise uniform `[0, 1)` sample reusing Krita's 64×64 blue noise tile with seed offset (§7.1).
#[inline]
pub fn blue_noise_01(ix: i32, iy: i32, seed: u32) -> f32 {
    let ox = (hash32(seed) & 63) as i32;
    let oy = (hash32(seed ^ 0x632b_e59b) & 63) as i32;
    crate::krita::dither_factor_blue_noise_64(ix.wrapping_add(ox), iy.wrapping_add(oy))
}

/// Two decorrelated smooth domain-warp offsets in reference pixels (§7.5).
#[inline]
pub fn domain_warp_vec(
    px: f32,
    py: f32,
    scale_px: f32,
    amp_px: f32,
    t_sec: f32,
    rate_hz: f32,
    mode: NoiseTimeMode,
    loop_period_sec: f32,
    seed: u32,
) -> (f32, f32) {
    if amp_px.abs() < 1e-5 {
        return (0.0, 0.0);
    }
    let inv = 1.0 / scale_px.max(1.0);
    let wx = evolving_value_noise(px * inv, py * inv, t_sec, rate_hz, mode, loop_period_sec, seed, SALT_WARP_X);
    let wy = evolving_value_noise(px * inv + 13.7, py * inv - 7.3, t_sec, rate_hz, mode, loop_period_sec, seed, SALT_WARP_Y);
    (wx * amp_px, wy * amp_px)
}

/// Exact single Gabor impulse kernel (§7.3) exposed for M12 analytical unit testing.
#[inline]
pub fn gabor_single_kernel(
    dx: f32,
    dy: f32,
    theta_rad: f32,
    wavelength_px: f32,
    sigma_x: f32,
    sigma_y: f32,
    phase_rad: f32,
) -> f32 {
    let c = theta_rad.cos();
    let s = theta_rad.sin();
    let xi = dx * c + dy * s;
    let yi = -dx * s + dy * c;
    let sx = sigma_x.max(0.25);
    let sy = sigma_y.max(0.25);
    let env = (-0.5 * ((xi / sx) * (xi / sx) + (yi / sy) * (yi / sy))).exp();
    let freq = 1.0 / wavelength_px.max(0.5);
    env * (TAU * freq * xi + phase_rad).cos()
}

/// Bounded sparse-convolution Gabor noise (§7.3) with smooth finite support, bandlimiting,
/// and deterministic CPU/GPU-matched cell hashing.
pub fn gabor_noise_2d(
    px: f32,
    py: f32,
    wavelength_px: f32,
    sigma_x: f32,
    sigma_y: f32,
    angle_deg: f32,
    angle_spread_deg: f32,
    impulses_per_cell: u32,
    t_sec: f32,
    rate_tps: f32,
    sample_footprint_px: f32,
    quality: QualityTier,
    seed: u32,
    salt: u32,
) -> f32 {
    let wl = wavelength_px.max(1.0);
    let sx = sigma_x.max(0.5);
    let sy = sigma_y.max(0.5);
    let base_theta = angle_deg.to_radians();

    // Bandlimit carrier attenuation when carrier frequency approaches Nyquist (§7.3 #5)
    let nyq_ratio = sample_footprint_px / wl;
    let aa_atten = (-0.5 * (std::f32::consts::PI * nyq_ratio * 0.85).powi(2)).exp();
    if aa_atten < 1e-4 {
        return 0.0;
    }

    // Draft approximation (§7.3): oriented sinusoidal carrier modulated by smooth directional value noise
    if quality == QualityTier::Draft {
        let c = base_theta.cos();
        let s = base_theta.sin();
        let rx = (px * c + py * s) / sx.max(1.0);
        let ry = (-px * s + py * c) / sy.max(1.0);
        let env = value_noise_2d(rx * 0.65, ry * 0.65, seed, salt);
        let ph = TAU * ((px * c + py * s) / wl + rate_tps * t_sec + 0.35 * env);
        return (env * ph.cos() * 1.45 * aa_atten).clamp(-2.5, 2.5);
    }

    let sigma_max = sx.max(sy);
    let cutoff_r = 3.0 * sigma_max;
    // Dense sparse-convolution cell spacing so Gabor impulses cover the full surface richly
    let cell_l = (1.65 * sigma_max).max(1.0);
    let inv_l = 1.0 / cell_l;
    let gx = px * inv_l;
    let gy = py * inv_l;
    let cx0 = gx.floor() as i32;
    let cy0 = gy.floor() as i32;
    let imp_n = impulses_per_cell.clamp(1, 4);
    let spread_rad = angle_spread_deg.to_radians();
    let cutoff_r2 = cutoff_r * cutoff_r;

    let mut sum = 0.0f32;
    for dy_c in -1..=1 {
        for dx_c in -1..=1 {
            let cx = cx0 + dx_c;
            let cy = cy0 + dy_c;
            for k in 0..imp_n {
                let h0 = lattice_hash3(cx, cy, k as i32, seed, salt);
                let h1 = hash32(h0 ^ 0x27d4_eb2d);
                let h2 = hash32(h1 ^ 0x1656_67b1);
                let h3 = hash32(h2 ^ 0x85eb_ca6b);

                let rx = (cx as f32 + random01(h0)) * cell_l;
                let ry = (cy as f32 + random01(h1)) * cell_l;
                let dx = px - rx;
                let dy = py - ry;
                let d2 = dx * dx + dy * dy;
                if d2 >= cutoff_r2 {
                    continue;
                }
                let dist = d2.sqrt();
                let taper = 1.0 - smoothstep(0.85 * cutoff_r, cutoff_r, dist);
                let theta = base_theta + (random01(h2) - 0.5) * spread_rad;
                let phi = TAU * (random01(h3) + rate_tps * t_sec);
                let weight = 0.2 + 0.8 * random01(hash32(h3 ^ 0x9e37_79b9));
                sum += weight * taper * gabor_single_kernel(dx, dy, theta, wl, sx, sy, phi);
            }
        }
    }

    // Calibrated analytical RMS normalization for bounded cell density (~unit RMS output)
    let area_ratio = (std::f32::consts::PI * sx * sy) / (cell_l * cell_l).max(1.0);
    let expected_rms = (0.36 * (imp_n as f32) * area_ratio).sqrt().max(0.08);
    (sum / expected_rms) * aa_atten
}

#[derive(Clone, Copy, Default)]
struct GaborImpulse {
    x: f32,
    y: f32,
    cos_theta: f32,
    sin_theta: f32,
    phase: f32,
    weight: f32,
}

/// Frame-local sparse impulse table. A pixel neighborhood reuses the same hashed impulses,
/// avoiding repeated integer hashes and angle trig for every output pixel.
pub struct GaborNoiseField {
    min_cx: i32,
    min_cy: i32,
    width: usize,
    height: usize,
    impulses_per_cell: usize,
    cells: Vec<[GaborImpulse; 4]>,
    sigma_x: f32,
    sigma_y: f32,
    cutoff_r: f32,
    cutoff_r2: f32,
    cell_l: f32,
    wavelength: f32,
    expected_rms: f32,
    aa_atten: f32,
}

impl GaborNoiseField {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        min_x: f32,
        min_y: f32,
        max_x: f32,
        max_y: f32,
        wavelength_px: f32,
        sigma_x: f32,
        sigma_y: f32,
        angle_deg: f32,
        angle_spread_deg: f32,
        impulses_per_cell: u32,
        t_sec: f32,
        rate_tps: f32,
        sample_footprint_px: f32,
        quality: QualityTier,
        seed: u32,
        salt: u32,
    ) -> Option<Self> {
        if quality == QualityTier::Draft {
            return None;
        }
        let wavelength = wavelength_px.max(1.0);
        let sigma_x = sigma_x.max(0.5);
        let sigma_y = sigma_y.max(0.5);
        let sigma_max = sigma_x.max(sigma_y);
        let cutoff_r = 3.0 * sigma_max;
        let cell_l = (1.65 * sigma_max).max(1.0);
        let impulses_per_cell = impulses_per_cell.clamp(1, 4) as usize;
        let min_cx = (min_x / cell_l).floor() as i32 - 1;
        let min_cy = (min_y / cell_l).floor() as i32 - 1;
        let max_cx = (max_x / cell_l).floor() as i32 + 1;
        let max_cy = (max_y / cell_l).floor() as i32 + 1;
        let width = (max_cx - min_cx + 1) as usize;
        let height = (max_cy - min_cy + 1) as usize;
        let count = width.checked_mul(height)?;
        // Keep the accelerator bounded for unusually large project canvases.
        if count > 300_000 {
            return None;
        }

        let base_theta = angle_deg.to_radians();
        let spread_rad = angle_spread_deg.to_radians();
        let mut cells = vec![[GaborImpulse::default(); 4]; count];
        cells.par_iter_mut().enumerate().for_each(|(idx, cell)| {
            let cx = min_cx + (idx % width) as i32;
            let cy = min_cy + (idx / width) as i32;
            for (k, impulse) in cell.iter_mut().take(impulses_per_cell).enumerate() {
                let h0 = lattice_hash3(cx, cy, k as i32, seed, salt);
                let h1 = hash32(h0 ^ 0x27d4_eb2d);
                let h2 = hash32(h1 ^ 0x1656_67b1);
                let h3 = hash32(h2 ^ 0x85eb_ca6b);
                let theta = base_theta + (random01(h2) - 0.5) * spread_rad;
                *impulse = GaborImpulse {
                    x: (cx as f32 + random01(h0)) * cell_l,
                    y: (cy as f32 + random01(h1)) * cell_l,
                    cos_theta: theta.cos(),
                    sin_theta: theta.sin(),
                    phase: TAU * (random01(h3) + rate_tps * t_sec),
                    weight: 0.2 + 0.8 * random01(hash32(h3 ^ 0x9e37_79b9)),
                };
            }
        });

        let nyq_ratio = sample_footprint_px / wavelength;
        let aa_atten = (-0.5 * (std::f32::consts::PI * nyq_ratio * 0.85).powi(2)).exp();
        let area_ratio = (std::f32::consts::PI * sigma_x * sigma_y) / (cell_l * cell_l).max(1.0);
        let expected_rms = (0.36 * (impulses_per_cell as f32) * area_ratio).sqrt().max(0.08);
        Some(Self {
            min_cx,
            min_cy,
            width,
            height,
            impulses_per_cell,
            cells,
            sigma_x,
            sigma_y,
            cutoff_r,
            cutoff_r2: cutoff_r * cutoff_r,
            cell_l,
            wavelength,
            expected_rms,
            aa_atten,
        })
    }

    #[inline]
    pub fn sample(&self, px: f32, py: f32) -> f32 {
        if self.aa_atten < 1e-4 {
            return 0.0;
        }
        let cx0 = (px / self.cell_l).floor() as i32;
        let cy0 = (py / self.cell_l).floor() as i32;
        let mut sum = 0.0f32;
        for dy_c in -1..=1 {
            for dx_c in -1..=1 {
                let cx = cx0 + dx_c;
                let cy = cy0 + dy_c;
                let gx = cx - self.min_cx;
                let gy = cy - self.min_cy;
                if gx < 0 || gy < 0 || gx as usize >= self.width || gy as usize >= self.height {
                    continue;
                }
                let cell = &self.cells[gy as usize * self.width + gx as usize];
                for impulse in cell.iter().take(self.impulses_per_cell) {
                    let dx = px - impulse.x;
                    let dy = py - impulse.y;
                    let d2 = dx * dx + dy * dy;
                    if d2 >= self.cutoff_r2 {
                        continue;
                    }
                    let dist = d2.sqrt();
                    let taper = 1.0 - smoothstep(0.85 * self.cutoff_r, self.cutoff_r, dist);
                    let xi = dx * impulse.cos_theta + dy * impulse.sin_theta;
                    let yi = -dx * impulse.sin_theta + dy * impulse.cos_theta;
                    let env = (-0.5
                        * ((xi / self.sigma_x) * (xi / self.sigma_x)
                            + (yi / self.sigma_y) * (yi / self.sigma_y)))
                        .exp();
                    let wave = (TAU * (1.0 / self.wavelength) * xi + impulse.phase).cos();
                    sum += impulse.weight * taper * (env * wave);
                }
            }
        }
        (sum / self.expected_rms) * self.aa_atten
    }
}

#[cfg(test)]
mod tests {
    use super::{gabor_noise_2d, GaborNoiseField, SALT_GABOR};
    use crate::electronic_material::settings::QualityTier;

    #[test]
    fn cached_gabor_field_matches_direct_sparse_convolution() {
        let args = (4.0, 2.8, 5.0, 12.0, 60.0, 2, 0.73, 0.17, 1.0, QualityTier::Normal, 31080, SALT_GABOR);
        let field = GaborNoiseField::new(-8.0, -8.0, 120.0, 76.0, args.0, args.1, args.2, args.3, args.4, args.5, args.6, args.7, args.8, args.9, args.10, args.11)
            .expect("small test field should fit the cache bound");
        for y in -7..=74 {
            for x in -7..=118 {
                let px = x as f32 * 0.91 + 0.13;
                let py = y as f32 * 0.87 + 0.29;
                let expected = gabor_noise_2d(px, py, args.0, args.1, args.2, args.3, args.4, args.5, args.6, args.7, args.8, args.9, args.10, args.11);
                let actual = field.sample(px, py);
                assert!((actual - expected).abs() <= 1e-6, "at ({px}, {py}): cached {actual}, direct {expected}");
            }
        }
    }
}
