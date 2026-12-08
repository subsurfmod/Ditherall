//! Pure mathematical operators for Procedural Electronic Material Synthesis (§§4–14).
//!
//! All color operations operate in scene-linear floating point (`[f32; 3]`) with OKLab
//! interpolation and smooth chroma gamut compression; single output tone-transform happens
//! once at display export.

use std::f32::consts::{PI, TAU};
use rayon::prelude::*;

use super::noise::{
    blue_noise_01, domain_warp_vec, evolving_value_noise, hash32, random01, smoothstep,
    value_noise_2d, SALT_COL, SALT_LINE,
};
use super::settings::{
    AliasMode, AnalogNetworkSettings, CollapseSettings, CoordFieldKind, NoiseTimeMode,
    PaletteInterpSpace, PaletteStop, RasterDeflectionSettings, RasterWeaveSettings, RepeatMode,
    RescanSettings, ShapeKind, ShapeSettings, ShaperKind, WeaveInterference,
};

// ---------------------------------------------------------------------------
// 1. Color space & Palette evaluation (§6)
// ---------------------------------------------------------------------------

#[inline]
pub fn srgb_u8_to_linear(v: u8) -> f32 {
    let x = v as f32 / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
pub fn srgb_rgb_to_linear(rgb: [u8; 3]) -> [f32; 3] {
    [
        srgb_u8_to_linear(rgb[0]),
        srgb_u8_to_linear(rgb[1]),
        srgb_u8_to_linear(rgb[2]),
    ]
}

#[inline]
pub fn linear_to_srgb_f32(x: f32) -> f32 {
    let v = if x.is_finite() { x.clamp(0.0, 1.0) } else { 0.0 };
    if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
pub fn linear_to_srgb_u8(x: f32) -> u8 {
    (linear_to_srgb_f32(x) * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

#[inline]
pub fn linear_luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// Convert linear sRGB to OKLab (Björn Ottosson).
#[inline]
pub fn linear_rgb_to_oklab(c: [f32; 3]) -> [f32; 3] {
    let r = c[0].max(0.0);
    let g = c[1].max(0.0);
    let b = c[2].max(0.0);

    let l = 0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b;
    let m = 0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b;
    let s = 0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b;

    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();

    [
        0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
        1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
        0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_,
    ]
}

#[inline]
fn oklab_to_linear_rgb_raw(lab: [f32; 3]) -> [f32; 3] {
    let l_ = lab[0] + 0.3963377774 * lab[1] + 0.2158037573 * lab[2];
    let m_ = lab[0] - 0.1055613458 * lab[1] - 0.0638541728 * lab[2];
    let s_ = lab[0] - 0.0894841775 * lab[1] - 1.2914855480 * lab[2];

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    [
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    ]
}

/// Convert OKLab to linear sRGB with smooth chroma gamut compression (no hard negative clipping).
#[inline]
pub fn oklab_to_linear_rgb(lab: [f32; 3]) -> [f32; 3] {
    let raw = oklab_to_linear_rgb_raw(lab);
    if raw[0] >= 0.0 && raw[1] >= 0.0 && raw[2] >= 0.0 {
        return raw;
    }
    // Binary search chroma scale factor s in [0, 1] preserving L and hue until min(rgb) >= 0.
    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    for _ in 0..8 {
        let mid = 0.5 * (lo + hi);
        let probe = oklab_to_linear_rgb_raw([lab[0], lab[1] * mid, lab[2] * mid]);
        if probe[0] >= -1e-5 && probe[1] >= -1e-5 && probe[2] >= -1e-5 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let out = oklab_to_linear_rgb_raw([lab[0], lab[1] * lo, lab[2] * lo]);
    [out[0].max(0.0), out[1].max(0.0), out[2].max(0.0)]
}

#[derive(Debug, Clone)]
pub struct CompiledPalette {
    pub stops: Vec<(f32, [f32; 3], [f32; 3], [f32; 3])>, // (pos, linear, oklab, srgb01)
}

impl CompiledPalette {
    pub fn from_stops(stops: &[PaletteStop]) -> Self {
        let mut out: Vec<(f32, [f32; 3], [f32; 3], [f32; 3])> = stops
            .iter()
            .map(|st| {
                let srgb01 = [
                    st.rgb_srgb[0] as f32 / 255.0,
                    st.rgb_srgb[1] as f32 / 255.0,
                    st.rgb_srgb[2] as f32 / 255.0,
                ];
                let lin = srgb_rgb_to_linear(st.rgb_srgb);
                let lab = linear_rgb_to_oklab(lin);
                (st.pos.clamp(0.0, 1.0), lin, lab, srgb01)
            })
            .collect();
        if out.is_empty() {
            let lin = [0.5, 0.5, 0.5];
            let lab = linear_rgb_to_oklab(lin);
            out.push((0.0, lin, lab, [0.73, 0.73, 0.73]));
            out.push((1.0, lin, lab, [0.73, 0.73, 0.73]));
        } else {
            out.sort_by(|a, b| a.0.total_cmp(&b.0));
            if out.first().unwrap().0 > 0.0 {
                let mut first = out[0];
                first.0 = 0.0;
                out.insert(0, first);
            }
            if out.last().unwrap().0 < 1.0 {
                // Close seamlessly back to stop[0]
                let mut close = out[0];
                close.0 = 1.0;
                out.push(close);
            }
        }
        Self { stops: out }
    }

    #[inline]
    pub fn sample_linear(&self, phase: f32, space: PaletteInterpSpace, saturation: f32) -> [f32; 3] {
        let p = phase.rem_euclid(1.0);
        let stops = &self.stops;
        if stops.len() == 1 {
            return stops[0].1;
        }
        let mut idx = 0usize;
        while idx + 2 < stops.len() && p > stops[idx + 1].0 {
            idx += 1;
        }
        let a = &stops[idx];
        let b = &stops[idx + 1];
        let span = (b.0 - a.0).max(1e-6);
        let t = ((p - a.0) / span).clamp(0.0, 1.0);

        let mut lin = match space {
            PaletteInterpSpace::OkLab => {
                let lab = [
                    a.2[0] + (b.2[0] - a.2[0]) * t,
                    a.2[1] + (b.2[1] - a.2[1]) * t,
                    a.2[2] + (b.2[2] - a.2[2]) * t,
                ];
                if (saturation - 1.0).abs() > 1e-4 {
                    oklab_to_linear_rgb([lab[0], lab[1] * saturation, lab[2] * saturation])
                } else {
                    oklab_to_linear_rgb(lab)
                }
            }
            PaletteInterpSpace::LinearRgb => [
                a.1[0] + (b.1[0] - a.1[0]) * t,
                a.1[1] + (b.1[1] - a.1[1]) * t,
                a.1[2] + (b.1[2] - a.1[2]) * t,
            ],
            PaletteInterpSpace::Srgb => {
                let s0 = a.3[0] + (b.3[0] - a.3[0]) * t;
                let s1 = a.3[1] + (b.3[1] - a.3[1]) * t;
                let s2 = a.3[2] + (b.3[2] - a.3[2]) * t;
                let to_lin = |x: f32| {
                    if x <= 0.04045 {
                        x / 12.92
                    } else {
                        ((x + 0.055) / 1.055).powf(2.4)
                    }
                };
                [to_lin(s0), to_lin(s1), to_lin(s2)]
            }
            other => {
                use crate::color_systems::{interpolate_srgb_in_system, ColorSystemId};
                let sys = match other {
                    PaletteInterpSpace::Ncs => ColorSystemId::Ncs,
                    PaletteInterpSpace::Munsell => ColorSystemId::Munsell,
                    PaletteInterpSpace::Ostwald => ColorSystemId::Ostwald,
                    PaletteInterpSpace::Pccs => ColorSystemId::Pccs,
                    PaletteInterpSpace::Din6164 => ColorSystemId::Din6164,
                    PaletteInterpSpace::CieLab => ColorSystemId::CieLab,
                    PaletteInterpSpace::CieLuv => ColorSystemId::CieLuv,
                    PaletteInterpSpace::JzAzBz => ColorSystemId::JzAzBz,
                    PaletteInterpSpace::Hsluv => ColorSystemId::Hsluv,
                    PaletteInterpSpace::Ryb => ColorSystemId::Ryb,
                    _ => ColorSystemId::OkLab,
                };
                let srgb = interpolate_srgb_in_system(a.3, b.3, t, sys);
                [
                    crate::color::srgb_to_linear(srgb[0]),
                    crate::color::srgb_to_linear(srgb[1]),
                    crate::color::srgb_to_linear(srgb[2]),
                ]
            }
        };

        if !matches!(space, PaletteInterpSpace::OkLab) && (saturation - 1.0).abs() > 1e-4 {
            let y = linear_luma(lin);
            lin = [
                (y + (lin[0] - y) * saturation).max(0.0),
                (y + (lin[1] - y) * saturation).max(0.0),
                (y + (lin[2] - y) * saturation).max(0.0),
            ];
        }
        lin
    }
}

// ---------------------------------------------------------------------------
// 2. Geometry, Aspect-Correct SDF & 2D Euclidean Distance Transform (§4)
// ---------------------------------------------------------------------------

/// Evaluate analytical SDF in active-screen aspect-corrected units where width = 1.0, height = H/W.
/// Negative inside, zero on boundary, positive outside.
#[inline]
pub fn eval_analytic_sdf(
    u: f32,
    v: f32,
    aspect_h_over_w: f32,
    shape: &ShapeSettings,
    offset_u: f32,
    offset_v: f32,
    scale_mult: f32,
) -> (f32, [f32; 2]) {
    let mut dx = u - (shape.center_u + offset_u);
    let mut dy = (v - (shape.center_v + offset_v)) * aspect_h_over_w;
    if shape.rotation_deg.abs() > 1e-4 {
        let r = shape.rotation_deg.to_radians();
        let (s, c) = r.sin_cos();
        let rx = dx * c + dy * s;
        let ry = -dx * s + dy * c;
        dx = rx;
        dy = ry;
    }
    let rad = (shape.radius_width * scale_mult).max(1e-4);
    match shape.kind {
        ShapeKind::CircleSdf => {
            let len = (dx * dx + dy * dy).sqrt();
            let d = len - rad;
            let n = if len > 1e-6 { [dx / len, dy / len] } else { [1.0, 0.0] };
            (d, n)
        }
        ShapeKind::EllipseSdf => {
            let a = rad;
            let b = (rad * shape.aspect).max(1e-4);
            let nx = dx / a;
            let ny = dy / b;
            let k0 = (nx * nx + ny * ny).sqrt();
            let k1 = ((dx / (a * a)).powi(2) + (dy / (b * b)).powi(2)).sqrt().max(1e-6);
            let d = if k0 > 1e-6 { k0 * (k0 - 1.0) / k1 } else { -a.min(b) };
            let gx = dx / (a * a);
            let gy = dy / (b * b);
            let gl = (gx * gx + gy * gy).sqrt().max(1e-6);
            (d, [gx / gl, gy / gl])
        }
        ShapeKind::RoundedRectSdf => {
            let bx = rad;
            let by = (rad * shape.aspect).max(1e-4);
            let cr = (bx.min(by) * 0.22).max(1e-4);
            let qx = dx.abs() - (bx - cr);
            let qy = dy.abs() - (by - cr);
            let out_len = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            let d = out_len + qx.max(qy).min(0.0) - cr;
            let (gx, gy) = if qx > 0.0 || qy > 0.0 {
                (qx.max(0.0) * dx.signum(), qy.max(0.0) * dy.signum())
            } else if qx > qy {
                (dx.signum(), 0.0)
            } else {
                (0.0, dy.signum())
            };
            let gl = (gx * gx + gy * gy).sqrt().max(1e-6);
            (d, [gx / gl, gy / gl])
        }
        ShapeKind::RingSdf => {
            let len = (dx * dx + dy * dy).sqrt();
            let r_outer = rad;
            let r_inner = rad * shape.ring_inner_ratio.clamp(0.05, 0.95);
            let r_mid = 0.5 * (r_outer + r_inner);
            let half_thick = 0.5 * (r_outer - r_inner);
            let d = (len - r_mid).abs() - half_thick;
            let sign = if len >= r_mid { 1.0 } else { -1.0 };
            let n = if len > 1e-6 {
                [sign * dx / len, sign * dy / len]
            } else {
                [1.0, 0.0]
            };
            (d, n)
        }
        ShapeKind::SourceAlpha | ShapeKind::SourceLuma => {
            let len = (dx * dx + dy * dy).sqrt();
            (len - rad, [1.0, 0.0])
        }
    }
}

/// 1D squared Euclidean distance transform via Felzenszwalb & Huttenlocher parabolic lower envelope.
fn edt_1d(f: &[f32], out: &mut [f32], v: &mut [usize], z: &mut [f32]) {
    let n = f.len();
    if n == 0 {
        return;
    }
    let mut k = 0usize;
    v[0] = 0;
    z[0] = f32::NEG_INFINITY;
    z[1] = f32::INFINITY;
    for q in 1..n {
        let fq = f[q];
        loop {
            let vk = v[k];
            let s = ((fq + (q * q) as f32) - (f[vk] + (vk * vk) as f32))
                / (2.0 * (q as f32 - vk as f32));
            if s <= z[k] {
                if k == 0 {
                    v[0] = q;
                    z[0] = f32::NEG_INFINITY;
                    z[1] = f32::INFINITY;
                    break;
                }
                k -= 1;
            } else {
                k += 1;
                v[k] = q;
                z[k] = s;
                z[k + 1] = f32::INFINITY;
                break;
            }
        }
    }
    k = 0;
    for q in 0..n {
        while z[k + 1] < q as f32 {
            k += 1;
        }
        let d = q as f32 - v[k] as f32;
        out[q] = d * d + f[v[k]];
    }
}

/// Exact O(W*H) signed Euclidean Distance Field from a scalar mask `m in [0, 1]` (threshold 0.5).
/// Returns distance in width-normalized units (`pixels / w`), negative inside (`m >= 0.5`), positive outside.
pub fn compute_mask_edt_sdf(mask: &[f32], w: usize, h: usize) -> Vec<f32> {
    let n = w * h;
    if n == 0 {
        return Vec::new();
    }
    const INF: f32 = 1e20;
    let mut dist_out = vec![INF; n];
    let mut dist_in = vec![INF; n];
    let mut any_in = false;
    let mut any_out = false;
    for i in 0..n {
        if mask[i] >= 0.5 {
            dist_out[i] = 0.0;
            any_in = true;
        } else {
            dist_in[i] = 0.0;
            any_out = true;
        }
    }
    if !any_in {
        return vec![1.0; n];
    }
    if !any_out {
        return vec![-1.0; n];
    }

    let edt_2d = |grid: &mut [f32]| {
        let m = w.max(h);
        let mut f = vec![0.0f32; m];
        let mut d = vec![0.0f32; m];
        let mut v = vec![0usize; m];
        let mut z = vec![0.0f32; m + 1];
        // Columns
        for x in 0..w {
            for y in 0..h {
                f[y] = grid[y * w + x];
            }
            edt_1d(&f[..h], &mut d[..h], &mut v[..h], &mut z[..=h]);
            for y in 0..h {
                grid[y * w + x] = d[y];
            }
        }
        // Rows
        for y in 0..h {
            let row = &mut grid[y * w..(y + 1) * w];
            f[..w].copy_from_slice(row);
            edt_1d(&f[..w], &mut d[..w], &mut v[..w], &mut z[..=w]);
            row.copy_from_slice(&d[..w]);
        }
    };

    edt_2d(&mut dist_out);
    edt_2d(&mut dist_in);

    let inv_w = 1.0 / (w as f32).max(1.0);
    let mut sdf = vec![0.0f32; n];
    for i in 0..n {
        let d_pos = dist_out[i].sqrt();
        let d_neg = dist_in[i].sqrt();
        // Sub-pixel edge shift (-0.5 px) so zero sits cleanly between inside/outside pixels.
        let px_d = if d_pos > 0.0 {
            d_pos - 0.5
        } else {
            -(d_neg - 0.5)
        };
        sdf[i] = px_d * inv_w;
    }
    sdf
}

// ---------------------------------------------------------------------------
// 3. Coordinate Fields, Repeat Modes, Carriers & Shapers (§5 & §6)
// ---------------------------------------------------------------------------

#[inline]
pub fn eval_coord_field(
    kind: CoordFieldKind,
    u: f32,
    v: f32,
    aspect_h_over_w: f32,
    center_u: f32,
    center_v: f32,
    angle_deg: f32,
    sdf_w: f32,
    source_luma: f32,
) -> (f32, f32) {
    let rad = angle_deg.to_radians();
    let (sa, ca) = rad.sin_cos();
    let dx = u - center_u;
    let dy = (v - center_v) * aspect_h_over_w;
    match kind {
        CoordFieldKind::Linear => {
            let primary = u * ca + v * sa;
            let secondary = -u * sa + v * ca;
            (primary, secondary)
        }
        CoordFieldKind::Radial => {
            let r = (dx * dx + dy * dy).sqrt();
            let ang = dy.atan2(dx) / TAU + 0.5;
            (r * 2.0, ang)
        }
        CoordFieldKind::Angular => {
            let ang = (dy.atan2(dx) + rad) / TAU + 0.5;
            let r = (dx * dx + dy * dy).sqrt();
            (ang, r * 2.0)
        }
        CoordFieldKind::Diamond => {
            let rx = dx * ca + dy * sa;
            let ry = -dx * sa + dy * ca;
            (rx.abs() + ry.abs(), rx - ry)
        }
        CoordFieldKind::Spiral => {
            let r = (dx * dx + dy * dy).sqrt();
            let ang = (dy.atan2(dx) + rad) / TAU;
            (r * 2.5 + ang, r * 2.5 - ang)
        }
        CoordFieldKind::DistanceDriven => (sdf_w * 2.5, dx * ca + dy * sa),
        CoordFieldKind::SourceDriven => (source_luma, u * ca + v * sa),
    }
}

#[inline]
pub fn apply_repeat_mode(mode: RepeatMode, phase: f32) -> f32 {
    match mode {
        RepeatMode::Repeat => phase.rem_euclid(1.0),
        RepeatMode::Mirror => {
            let p = phase.rem_euclid(2.0);
            if p <= 1.0 { p } else { 2.0 - p }
        }
        RepeatMode::Clamp => phase.clamp(0.0, 1.0),
        RepeatMode::Extend => {
            // Smooth saturation at [0, 1] ends
            let c = phase.clamp(0.0, 1.0);
            c * c * (3.0 - 2.0 * c)
        }
    }
}

/// Evaluate signed waveform shaper on normalized phase `z in [0, 1]` (§5.3).
#[inline]
pub fn apply_phase_shaper(shaper: ShaperKind, z: f32, fold_gain: f32, fold_mix: f32) -> f32 {
    if matches!(shaper, ShaperKind::None) || fold_mix <= 1e-5 {
        return z.rem_euclid(1.0);
    }
    let x = (z.rem_euclid(1.0) * 2.0 - 1.0) * fold_gain.max(0.01);
    let shaped = match shaper {
        ShaperKind::None => x,
        ShaperKind::Soft => x.tanh(),
        ShaperKind::Clip => x.clamp(-1.0, 1.0),
        ShaperKind::Fold => {
            // Triangle fold into [-1, 1]
            let t = (x + 1.0).rem_euclid(4.0);
            if t <= 2.0 { t - 1.0 } else { 3.0 - t }
        }
        ShaperKind::Wrap => (x + 1.0).rem_euclid(2.0) - 1.0,
        ShaperKind::Rectify => x.abs().min(1.0) * 2.0 - 1.0,
    };
    let z_shaped = (shaped * 0.5 + 0.5).clamp(0.0, 1.0);
    let z0 = z.rem_euclid(1.0);
    // Seam-safe circular interpolation
    let delta = (z_shaped - z0 + 0.5).rem_euclid(1.0) - 0.5;
    (z0 + fold_mix.clamp(0.0, 1.0) * delta).rem_euclid(1.0)
}

// ---------------------------------------------------------------------------
// 4. Stochastic Quantization (§8, M18–M20)
// ---------------------------------------------------------------------------

/// Adaptive local quantization levels resolver (M19):
/// At `depth == 0.0`, returns `base_levels` exactly (neutral identity).
/// For `depth > 0.0`, blends smoothly toward `lerp(min_l, max_l, map_01)`.
#[inline]
pub fn resolve_adaptive_levels(
    base_levels: u32,
    map_01: f32,
    depth: f32,
    min_l: u32,
    max_l: u32,
) -> u32 {
    let base = base_levels.clamp(2, 256);
    if depth <= 1e-6 {
        return base;
    }
    let lo = min_l.clamp(2, 256) as f32;
    let hi = max_l.clamp(lo as u32, 256) as f32;
    let mapped = lo + (hi - lo) * map_01.clamp(0.0, 1.0);
    let blended = base as f32 + (mapped - base as f32) * depth.clamp(0.0, 1.0);
    (blended.round() as u32).clamp(2, 256)
}

/// Cyclic stochastic phase quantizer with seam-safe circular mix (M14, M15).
/// Returns `(s_out, quant_error)`.
#[inline]
pub fn quantize_cyclic(
    s: f32,
    levels: u32,
    threshold_noise: f32,
    mix: f32,
) -> (f32, f32) {
    let l = (levels.max(2)) as f32;
    let s0 = s.rem_euclid(1.0);
    let q = ((s0 * l + threshold_noise).floor() / l).rem_euclid(1.0);
    let delta = (q - s0 + 0.5).rem_euclid(1.0) - 0.5;
    let s_out = (s0 + mix.clamp(0.0, 1.0) * delta).rem_euclid(1.0);
    (s_out, delta)
}

/// Linear channel stochastic quantizer (used when `QuantStage::AfterPalette`).
#[inline]
pub fn quantize_linear_rgb(
    rgb: [f32; 3],
    levels: u32,
    threshold_noise: f32,
    mix: f32,
) -> ([f32; 3], f32) {
    let l = (levels.max(2) - 1) as f32;
    let m = mix.clamp(0.0, 1.0);
    let mut out = [0.0f32; 3];
    let mut err_sum = 0.0f32;
    for c in 0..3 {
        let v = rgb[c].clamp(0.0, 4.0);
        let q = ((v * l + 0.5 + threshold_noise).floor() / l).max(0.0);
        let d = q - v;
        out[c] = (v + m * d).max(0.0);
        err_sum += d;
    }
    (out, err_sum / 3.0)
}

// ---------------------------------------------------------------------------
// 5. Bandlimited Raster Weave & Dynamic Moiré (§10)
// ---------------------------------------------------------------------------

#[inline]
fn sinc(x: f32) -> f32 {
    if x.abs() < 1e-4 {
        1.0
    } else {
        let px = PI * x;
        px.sin() / px
    }
}

/// Evaluate a bandlimited periodic grid wave `[-1, 1]` using analytic `sinc` attenuation.
#[inline]
pub fn eval_grid_wave(
    x_ref: f32,
    y_ref: f32,
    pitch_px: f32,
    angle_deg: f32,
    phase_turns: f32,
    duty: f32,
    softness: f32,
    scale_ref_per_out: f32,
    alias_mode: AliasMode,
) -> (f32, f32) {
    let pitch = pitch_px.max(1.0);
    let (s, c) = angle_deg.to_radians().sin_cos();
    let coord = x_ref * c + y_ref * s;
    let u = coord / pitch + phase_turns;
    let cyc = u.rem_euclid(1.0);

    // Filter width in cycles per output pixel
    let cycles_per_px = (scale_ref_per_out / pitch).max(0.0);
    let fw = match alias_mode {
        AliasMode::Clean => cycles_per_px * 1.35,
        AliasMode::Optical => cycles_per_px * 0.70,
        AliasMode::RawAlias => 0.0,
    };

    // Fundamental + 2nd harmonic bandlimited pulse approximation (or crisp smoothed pulse)
    let soft = (softness.clamp(0.02, 0.49) + fw * 0.5).clamp(0.02, 0.49);
    let d = duty.clamp(0.10, 0.90);
    let edge_rise = smoothstep(0.0, soft, cyc) - smoothstep(d, (d + soft).min(1.0), cyc);
    let raw = edge_rise * 2.0 - 1.0;

    let atten = if matches!(alias_mode, AliasMode::RawAlias) {
        1.0
    } else {
        sinc(fw * 1.15).max(0.0)
    };
    (raw * atten, u)
}

/// Evaluate composite Raster Weave field in `[-1, 1]` (§10.2).
pub fn eval_raster_weave(
    x_ref: f32,
    y_ref: f32,
    t_sec: f32,
    scale_ref_per_out: f32,
    weave: &RasterWeaveSettings,
    time_mode: NoiseTimeMode,
    loop_period_sec: f32,
) -> f32 {
    if !weave.enabled {
        return 0.0;
    }
    let mut wx = x_ref;
    let mut wy = y_ref;
    if weave.domain_warp_px > 1e-4 {
        let (dx, dy) = domain_warp_vec(
            x_ref,
            y_ref,
            26.0,
            weave.domain_warp_px,
            t_sec,
            0.35,
            time_mode,
            loop_period_sec,
            weave.seed.wrapping_add(19),
        );
        wx += dx;
        wy += dy;
    }

    let (ga, ua) = eval_grid_wave(
        wx,
        wy,
        weave.grid_a_pitch_px,
        weave.grid_a_angle_deg,
        t_sec * weave.grid_a_rate_tps,
        weave.duty,
        weave.softness,
        scale_ref_per_out,
        weave.alias_mode,
    );
    let (gb, ub) = eval_grid_wave(
        wx,
        wy,
        weave.grid_b_pitch_px,
        weave.grid_b_angle_deg,
        t_sec * weave.grid_b_rate_tps,
        weave.duty,
        weave.softness,
        scale_ref_per_out,
        weave.alias_mode,
    );
    let (gc, uc) = eval_grid_wave(
        wx,
        wy,
        weave.cross_pitch_px,
        weave.cross_angle_deg,
        t_sec * weave.cross_rate_tps,
        weave.duty,
        weave.softness,
        scale_ref_per_out,
        weave.alias_mode,
    );

    match weave.interference {
        WeaveInterference::Add => (0.45 * ga + 0.35 * gb + 0.20 * gc).clamp(-1.0, 1.0),
        WeaveInterference::Multiply => ((ga * gb) * 0.72 + gc * 0.28).clamp(-1.0, 1.0),
        WeaveInterference::Difference => ((ga - gb) * 0.55 + gc * 0.20).clamp(-1.0, 1.0),
        WeaveInterference::CrossPm => {
            let (pm, _) = eval_grid_wave(
                wx,
                wy,
                weave.grid_a_pitch_px,
                weave.grid_a_angle_deg,
                t_sec * weave.grid_a_rate_tps + 0.22 * gb,
                weave.duty,
                weave.softness,
                scale_ref_per_out,
                weave.alias_mode,
            );
            (pm * 0.75 + gc * 0.25).clamp(-1.0, 1.0)
        }
        WeaveInterference::Weave => {
            // Over/under strand parity (M23)
            let ia = ua.floor() as i32;
            let ic = uc.floor() as i32;
            let parity = (ia + ic) & 1;
            let strand_a = 0.5 + 0.5 * ga;
            let strand_c = 0.5 + 0.5 * gc;
            let over = if parity == 0 {
                strand_a.max(strand_c * 0.55)
            } else {
                strand_c.max(strand_a * 0.55)
            };
            (over * 2.0 - 1.0).clamp(-1.0, 1.0)
        }
        WeaveInterference::Beat => {
            // True low-frequency interference envelope from close grid frequencies
            let beat_phase = (ua - ub) * TAU;
            let carrier = 0.5 * (ga + gb);
            (carrier * (0.55 + 0.45 * beat_phase.cos()) + 0.20 * gc).clamp(-1.0, 1.0)
        }
    }
}

// ---------------------------------------------------------------------------
// 6. Emissive Raster Deflection — Inverse Phase-Field & Forward Geometry (§11)
// ---------------------------------------------------------------------------

/// Compute signed perpendicular deflection `D(x_ref, y_ref)` in reference pixels.
#[inline]
pub fn eval_deflection_px(
    x_ref: f32,
    y_ref: f32,
    guide_luma: f32,
    sdf_px: f32,
    t_sec: f32,
    frame_idx: u32,
    def: &RasterDeflectionSettings,
    time_mode: NoiseTimeMode,
    loop_period_sec: f32,
) -> f32 {
    let mut g = guide_luma.clamp(0.0, 1.0);
    if def.invert_guide {
        g = 1.0 - g;
    }
    if def.guide_steps >= 2 && def.step_mix > 1e-4 {
        let st = def.guide_steps as f32;
        let q = (g * st).floor() / (st - 1.0).max(1.0);
        g = g + (q.clamp(0.0, 1.0) - g) * def.step_mix.clamp(0.0, 1.0);
    }

    // Center guide around 0 so bright foreground bends one way and dark background opposite
    let d_guide = def.guide_px * (g - 0.35);

    // Sharp localized bend right across the SDF boundary
    let ew = def.edge_width_px.max(1.0);
    let edge_bell = (-0.5 * (sdf_px / ew).powi(2)).exp();
    let d_edge = def.edge_px * edge_bell * (if sdf_px >= 0.0 { 1.0 } else { -1.0 });

    // Vertical column modulation (jagged stair-steps along flanks in f09..f21)
    let col_noise = evolving_value_noise(
        x_ref / def.column_scale_px.max(2.0),
        y_ref / (def.column_scale_px.max(2.0) * 2.2),
        t_sec,
        1.8,
        time_mode,
        loop_period_sec,
        def.seed.wrapping_add(101),
        SALT_COL,
    );
    // Stronger vertical column spikes along outer flanks (matches f09..f21 reference!)
    let flank_weight = 0.45 + 0.85 * smoothstep(0.0, 1.0, (sdf_px / 95.0).clamp(0.0, 1.0));
    let d_column = def.column_px * col_noise * flank_weight;

    // Fine high-frequency sawtooth/sinusoidal waveform ripple (stronger on outer flanks!)
    let r_pitch = def.ripple_pitch_px.max(2.0);
    let r_phase = (x_ref / r_pitch + t_sec * 1.4) * TAU;
    let saw = (x_ref / r_pitch + t_sec * 1.4).rem_euclid(1.0) * 2.0 - 1.0;
    let ripple_flank = 0.25 + 1.15 * smoothstep(0.0, 1.0, (sdf_px / 95.0).clamp(0.0, 1.0));
    let d_ripple = def.ripple_px * (0.65 * r_phase.sin() + 0.35 * saw) * ripple_flank;

    // Line-wise horizontal/vertical analog jitter
    let line_id = (y_ref / def.pitch_px.max(2.0)).floor() as i32;
    let hold_id = (line_id.div_euclid(def.sync_line_hold.max(1) as i32)) as u32;
    let jit = random01(hash32(
        hold_id ^ frame_idx.wrapping_mul(0x9E37_79B1) ^ def.seed.wrapping_add(307),
    )) * 2.0
        - 1.0;
    let d_jitter = def.jitter_px * jit;

    d_guide + d_edge + d_column + d_ripple + d_jitter
}

/// Inverse phase-field emissive raster beam intensity `[0, +inf)` (§11.2).
/// Supports both `constant_source_width` and `constant_output_width` (M26).
#[inline]
pub fn eval_raster_deflection_inverse(
    x_ref: f32,
    y_ref: f32,
    guide_luma: f32,
    sdf_px: f32,
    t_sec: f32,
    frame_idx: u32,
    def: &RasterDeflectionSettings,
    time_mode: NoiseTimeMode,
    loop_period_sec: f32,
) -> f32 {
    if !def.enabled || def.beam_mix <= 1e-5 || def.beam_gain <= 1e-5 {
        return 0.0;
    }
    let pitch = def.pitch_px.max(2.0);
    let (sa, ca) = def.angle_deg.to_radians().sin_cos();
    let s_coord = x_ref * ca + y_ref * sa;

    let d0 = eval_deflection_px(
        x_ref,
        y_ref,
        guide_luma,
        sdf_px,
        t_sec,
        frame_idx,
        def,
        time_mode,
        loop_period_sec,
    );

    let phase = (s_coord - d0) / pitch + def.phase_turns + def.sync_roll_turns + t_sec * def.rate_tps;
    let dist_cycles = (phase - phase.round()).abs();

    let dist_px = if def.constant_output_width {
        // Divide by |grad(phase)| via finite difference so thickness stays constant in output px
        let eps = 1.0f32;
        let dx = eval_deflection_px(
            x_ref + eps,
            y_ref,
            guide_luma,
            sdf_px,
            t_sec,
            frame_idx,
            def,
            time_mode,
            loop_period_sec,
        );
        let dy = eval_deflection_px(
            x_ref,
            y_ref + eps,
            guide_luma,
            sdf_px,
            t_sec,
            frame_idx,
            def,
            time_mode,
            loop_period_sec,
        );
        let gpx = (ca - (dx - d0) / eps) / pitch;
        let gpy = (sa - (dy - d0) / eps) / pitch;
        let grad_mag = (gpx * gpx + gpy * gpy).sqrt().max(1e-4);
        dist_cycles / grad_mag
    } else {
        dist_cycles * pitch
    };

    let half_w = (def.width_px * 0.5).max(0.45);
    let core = 1.0 - smoothstep(half_w * 0.35, half_w * 1.45, dist_px);
    let halo = 0.22 * (-0.5 * (dist_px / (half_w * 2.2)).powi(2)).exp();
    (core + halo).max(0.0) * def.beam_gain
}

/// Forward swept-segment Raster Geometry renderer (§11.3, M27):
/// Sweeps actual polylines along the scan axis, deflects each vertex orthogonally,
/// and splats analytic anti-aliased segments with crossing energy accumulation.
pub fn render_raster_deflection_forward(
    w: usize,
    h: usize,
    ref_w: f32,
    ref_h: f32,
    guide_luma: &[f32],
    sdf_px_buf: &[f32],
    t_sec: f32,
    frame_idx: u32,
    def: &RasterDeflectionSettings,
    time_mode: NoiseTimeMode,
    loop_period_sec: f32,
) -> Vec<f32> {
    let mut out = vec![0.0f32; w * h];
    if !def.enabled || def.beam_mix <= 1e-5 || def.beam_gain <= 1e-5 || w == 0 || h == 0 {
        return out;
    }

    let sx = ref_w / w as f32;
    let sy = ref_h / h as f32;
    let pitch_ref = def.pitch_px.max(2.0);
    let half_w_px = ((def.width_px * 0.5) / sy).max(0.65);
    let (sa, ca) = def.angle_deg.to_radians().sin_cos();
    // Tangent along scan line is perpendicular to `angle_deg` (which is the spacing normal).
    let tx = -sa;
    let ty = ca;
    let nx = ca;
    let ny = sa;

    let diag = (ref_w * ref_w + ref_h * ref_h).sqrt();
    let cx = ref_w * 0.5;
    let cy = ref_h * 0.5;
    let phase_shift = (def.phase_turns + def.sync_roll_turns + t_sec * def.rate_tps).rem_euclid(1.0);
    let num_lines = ((diag / pitch_ref).ceil() as i32) + 2;
    let step_ref = 3.0f32.max(sx * 2.0);
    let num_steps = ((diag / step_ref).ceil() as usize).clamp(8, 2048);

    let sample_guide = |xr: f32, yr: f32| -> (f32, f32) {
        let px = ((xr / sx).round() as isize).clamp(0, w as isize - 1) as usize;
        let py = ((yr / sy).round() as isize).clamp(0, h as isize - 1) as usize;
        let idx = py * w + px;
        (guide_luma[idx], sdf_px_buf[idx])
    };

    for li in -num_lines..=num_lines {
        let n_offset = (li as f32 - phase_shift) * pitch_ref;
        let mut prev_pt: Option<(f32, f32)> = None;
        for si in 0..=num_steps {
            let t_offset = (si as f32 / num_steps as f32 - 0.5) * diag * 1.1;
            let bx = cx + tx * t_offset + nx * n_offset;
            let by = cy + ty * t_offset + ny * n_offset;
            let (gl, sdf_p) = sample_guide(bx, by);
            let defl = eval_deflection_px(
                bx,
                by,
                gl,
                sdf_p,
                t_sec,
                frame_idx,
                def,
                time_mode,
                loop_period_sec,
            );
            let px = (bx + nx * defl) / sx;
            let py = (by + ny * defl) / sy;

            if let Some((x0, y0)) = prev_pt {
                let x1 = px;
                let y1 = py;
                let pad = half_w_px * 2.2 + 1.0;
                let min_x = (x0.min(x1) - pad).floor().max(0.0) as isize;
                let max_x = (x0.max(x1) + pad).ceil().min((w - 1) as f32) as isize;
                let min_y = (y0.min(y1) - pad).floor().max(0.0) as isize;
                let max_y = (y0.max(y1) + pad).ceil().min((h - 1) as f32) as isize;
                if min_x <= max_x && min_y <= max_y {
                    let vx = x1 - x0;
                    let vy = y1 - y0;
                    let v2 = (vx * vx + vy * vy).max(1e-6);
                    for py_i in min_y..=max_y {
                        let row = py_i as usize * w;
                        let yf = py_i as f32 + 0.5;
                        for px_i in min_x..=max_x {
                            let xf = px_i as f32 + 0.5;
                            let proj = (((xf - x0) * vx + (yf - y0) * vy) / v2).clamp(0.0, 1.0);
                            let dx = xf - (x0 + proj * vx);
                            let dy = yf - (y0 + proj * vy);
                            let d = (dx * dx + dy * dy).sqrt();
                            let cov = 1.0 - smoothstep(half_w_px * 0.35, half_w_px * 1.45, d);
                            if cov > 1e-4 {
                                // Crossing beams accumulate emissive energy smoothly
                                let dst = &mut out[row + px_i as usize];
                                *dst = (*dst + cov * def.beam_gain * 0.85).min(def.beam_gain * 2.5);
                            }
                        }
                    }
                }
            }
            prev_pt = Some((px, py));
        }
    }

    out
}

// ---------------------------------------------------------------------------
// 7. Distributed Analog Circuit Network (§12)
// ---------------------------------------------------------------------------

/// Apply distributed analog circuit stages in scene-linear RGB (`[f32; 3]` per pixel):
/// 1. Overdrive gain + soft shoulder (preserves HDR headroom > 1.0!)
/// 2. Causal horizontal slew limiter (if `slew_limit_per_px > 0`)
/// 3. Damped oscillatory directional ringing (zero DC shift!)
/// 4. Horizontal bandwidth low-pass
/// 5. Channel cross-talk
pub fn apply_analog_network(
    buf: &mut [[f32; 3]],
    w: usize,
    h: usize,
    scale_out_per_ref: f32,
    analog: &AnalogNetworkSettings,
    overdrive_mix_eff: f32,
) {
    if !analog.enabled || w == 0 || h == 0 {
        return;
    }
    let od_mix = overdrive_mix_eff.clamp(0.0, 1.0);
    if od_mix <= 1e-5
        && analog.slew_limit_per_px <= 1e-5
        && analog.ringing_gain <= 1e-5
        && analog.bandwidth_radius_px <= 1e-4
        && analog.crosstalk <= 1e-5
    {
        return;
    }

    // 1. Overdrive + smooth rational soft shoulder (preserves HDR headroom above 1.0)
    if od_mix > 1e-5 {
        let gain = 1.0 + (analog.overdrive_gain.max(1.0) - 1.0) * od_mix;
        let k = analog.shoulder_k.clamp(0.0, 2.0) * od_mix;
        for px in buf.iter_mut() {
            for c in 0..3 {
                let x = px[c].max(0.0) * gain;
                // Smooth shoulder: linear for small x, gently compresses extreme peaks while keeping > 1.0 HDR!
                px[c] = if k > 1e-5 {
                    x / (1.0 + k * (x - 1.0).max(0.0))
                } else {
                    x
                };
            }
        }
    }

    // 2. Causal horizontal slew-rate limiter (M29)
    if analog.slew_limit_per_px > 1e-5 {
        let max_step = (analog.slew_limit_per_px / scale_out_per_ref.max(0.1)).max(1e-4);
        for y in 0..h {
            let row = &mut buf[y * w..(y + 1) * w];
            let mut prev = row[0];
            for x in 1..w {
                for c in 0..3 {
                    let delta = (row[x][c] - prev[c]).clamp(-max_step, max_step);
                    let next = (prev[c] + delta).max(0.0);
                    row[x][c] = next;
                    prev[c] = next;
                }
            }
        }
    }

    // 3. Damped oscillatory directional ringing (M30: strictly zero-mean on constant input!)
    let ring_amp = analog.ringing_gain * od_mix;
    if ring_amp > 1e-4 {
        let wl = (analog.ringing_wavelength_px * scale_out_per_ref).max(2.0);
        let decay = (analog.ringing_decay_px * scale_out_per_ref).max(1.0);
        let taps = ((decay * 3.0).ceil() as usize).clamp(3, 18);
        let mut weights = vec![0.0f32; taps];
        let mut sum_w = 0.0f32;
        for k in 1..=taps {
            let kf = k as f32;
            let w_k = (-kf / decay).exp() * (TAU * kf / wl).sin();
            weights[k - 1] = w_k;
            sum_w += w_k;
        }
        // Subtract mean so constant field produces EXACTLY zero DC shift!
        let mean = sum_w / taps as f32;
        for wk in &mut weights {
            *wk -= mean;
        }

        buf.par_chunks_mut(w).for_each(|row| {
            let row_copy = row.to_vec();
            for x in 0..w {
                let mut acc = [0.0f32; 3];
                for (ti, &wk) in weights.iter().enumerate() {
                    let sx = x.saturating_sub(ti + 1);
                    acc[0] += row_copy[sx][0] * wk;
                    acc[1] += row_copy[sx][1] * wk;
                    acc[2] += row_copy[sx][2] * wk;
                }
                for c in 0..3 {
                    row[x][c] = (row_copy[x][c] + ring_amp * acc[c]).max(0.0);
                }
            }
        });
    }

    // 4. Horizontal bandwidth low-pass
    let bw_px = analog.bandwidth_radius_px * scale_out_per_ref;
    if bw_px > 0.15 {
        let r = (bw_px.ceil() as usize).clamp(1, 6);
        let mut k = vec![0.0f32; r * 2 + 1];
        let sigma = bw_px.max(0.35);
        let mut ksum = 0.0f32;
        for i in 0..=r * 2 {
            let d = i as f32 - r as f32;
            let v = (-0.5 * (d / sigma).powi(2)).exp();
            k[i] = v;
            ksum += v;
        }
        for v in &mut k {
            *v /= ksum;
        }
        buf.par_chunks_mut(w).for_each(|row| {
            let row_copy = row.to_vec();
            for x in 0..w {
                let mut acc = [0.0f32; 3];
                for (ki, &kv) in k.iter().enumerate() {
                    let sx = (x as isize + ki as isize - r as isize).clamp(0, w as isize - 1) as usize;
                    acc[0] += row_copy[sx][0] * kv;
                    acc[1] += row_copy[sx][1] * kv;
                    acc[2] += row_copy[sx][2] * kv;
                }
                row[x] = acc;
            }
        });
    }

    // 5. RGB channel cross-talk (energy-preserving symmetric mixing)
    let xt = (analog.crosstalk * od_mix).clamp(0.0, 0.45);
    if xt > 1e-4 {
        let self_w = 1.0 - xt;
        let cross_w = xt * 0.5;
        for px in buf.iter_mut() {
            let r = px[0];
            let g = px[1];
            let b = px[2];
            px[0] = (self_w * r + cross_w * (g + b)).max(0.0);
            px[1] = (self_w * g + cross_w * (r + b)).max(0.0);
            px[2] = (self_w * b + cross_w * (r + g)).max(0.0);
        }
    }
}

// ---------------------------------------------------------------------------
// 8. Projective Homography, Virtual Display & Optical Rescan (§13)
// ---------------------------------------------------------------------------

/// Solve 3×3 projective homography mapping `dst_corners[0..4]` (output canvas UV)
/// back to unit square `[(0,0), (1,0), (1,1), (0,1)]` (active screen UV) via Gaussian elimination.
pub fn solve_quad_to_unit_homography(corners: &[[f32; 2]; 4]) -> [f64; 9] {
    let unit = [[0.0f64, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    let mut a = [[0.0f64; 9]; 8];
    for i in 0..4 {
        let x = corners[i][0] as f64;
        let y = corners[i][1] as f64;
        let u = unit[i][0];
        let v = unit[i][1];
        let r0 = i * 2;
        let r1 = r0 + 1;
        a[r0] = [x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y, u];
        a[r1] = [0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y, v];
    }

    // Partial pivoting Gaussian elimination
    for col in 0..8 {
        let mut pivot = col;
        let mut best = a[col][col].abs();
        for row in (col + 1)..8 {
            if a[row][col].abs() > best {
                best = a[row][col].abs();
                pivot = row;
            }
        }
        if best < 1e-12 {
            // Degenerate quad -> identity fallback
            return [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        }
        if pivot != col {
            a.swap(col, pivot);
        }
        let diag = a[col][col];
        for c in col..9 {
            a[col][c] /= diag;
        }
        for row in 0..8 {
            if row == col {
                continue;
            }
            let f = a[row][col];
            if f.abs() > 1e-15 {
                for c in col..9 {
                    a[row][c] -= f * a[col][c];
                }
            }
        }
    }
    [
        a[0][8], a[1][8], a[2][8],
        a[3][8], a[4][8], a[5][8],
        a[6][8], a[7][8], 1.0,
    ]
}

#[inline]
pub fn apply_homography(h: &[f64; 9], x: f32, y: f32) -> Option<(f32, f32)> {
    let xf = x as f64;
    let yf = y as f64;
    let qz = h[6] * xf + h[7] * yf + h[8];
    if qz.abs() < 1e-6 {
        return None;
    }
    let u = (h[0] * xf + h[1] * yf + h[2]) / qz;
    let v = (h[3] * xf + h[4] * yf + h[5]) / qz;
    Some((u as f32, v as f32))
}

#[inline]
pub fn sample_linear_rgb_bilinear(buf: &[[f32; 3]], w: usize, h: usize, u: f32, v: f32) -> [f32; 3] {
    let fx = (u * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
    let fy = (v * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
    let x0 = fx.floor() as usize;
    let y0 = fy.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;

    let c00 = buf[y0 * w + x0];
    let c10 = buf[y0 * w + x1];
    let c01 = buf[y1 * w + x0];
    let c11 = buf[y1 * w + x1];

    let mut out = [0.0f32; 3];
    for c in 0..3 {
        let top = c00[c] + (c10[c] - c00[c]) * tx;
        let bot = c01[c] + (c11[c] - c01[c]) * tx;
        out[c] = top + (bot - top) * ty;
    }
    out
}

/// Apply virtual display RGB triad mask + horizontal scanlines, projective homography rescan,
/// sensor optical blur + micro-noise, and skewed dark border (§13).
pub fn apply_virtual_display_rescan(
    src: &[[f32; 3]],
    w: usize,
    h: usize,
    ref_w: f32,
    ref_h: f32,
    frame_idx: u32,
    rescan: &RescanSettings,
    rescan_amount: f32,
    display_mask_amount_eff: f32,
) -> Vec<[f32; 3]> {
    if !rescan.enabled || rescan_amount <= 1e-5 || w == 0 || h == 0 {
        return src.to_vec();
    }

    let amount = rescan_amount.clamp(0.0, 1.0);
    // Blend corners toward identity [0..1] by `amount` when rescan_amount < 1
    let id_corners = [[0.0f32, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    let mut corners = [[0.0f32; 2]; 4];
    for i in 0..4 {
        if rescan.border_enabled {
            corners[i][0] = id_corners[i][0] + (rescan.corners_uv[i][0] - id_corners[i][0]) * amount;
            corners[i][1] = id_corners[i][1] + (rescan.corners_uv[i][1] - id_corners[i][1]) * amount;
        } else {
            corners[i] = id_corners[i];
        }
    }
    let hom = solve_quad_to_unit_homography(&corners);
    let border_lin = srgb_rgb_to_linear(rescan.border_color_srgb);

    let triad_pitch = rescan.triad_pitch_px.max(1.5);
    let mask_amt = (display_mask_amount_eff * amount).clamp(0.0, 1.0);
    let scan_amt = (rescan.scan_strength * amount).clamp(0.0, 1.0);
    let (sa, ca) = (rescan.sensor_angle_deg * amount).to_radians().sin_cos();
    let exposure = (2.0f32).powf(rescan.camera_exposure_ev * amount) * (1.0 + (rescan.camera_gain - 1.0) * amount);
    let noise_amt = rescan.sensor_noise * amount;
    let disp_w = (rescan.display_width.max(64)) as f32;
    let disp_h = (rescan.display_height.max(64)) as f32;
    let sens_w = (rescan.sensor_width.max(64)) as f32;
    let sens_h = (rescan.sensor_height.max(64)) as f32;
    let _ = (ref_w, ref_h);
    let duty_exp = (0.75 / rescan.beam_duty.clamp(0.15, 0.98)).clamp(0.35, 4.0);
    let diff_w = (disp_w - sens_w).abs();
    let diff_h = (disp_h - sens_h).abs();
    let blur_uv_x = (rescan.optical_blur_px * amount) / sens_w;
    let blur_uv_y = (rescan.optical_blur_px * amount) / sens_h;

    let mut out = vec![border_lin; w * h];
    let inv_w = 1.0 / w as f32;
    let inv_h = 1.0 / h as f32;

    out.par_chunks_mut(w).enumerate().for_each(|(y, out_row)| {
        let v_out = (y as f32 + 0.5) * inv_h;
        for x in 0..w {
            let u_out = (x as f32 + 0.5) * inv_w;
            // Apply tiny sensor rotation around center
            let du = u_out - 0.5;
            let dv = v_out - 0.5;
            let u_rot = 0.5 + du * ca - dv * sa;
            let v_rot = 0.5 + du * sa + dv * ca;

            let Some((su, sv)) = apply_homography(&hom, u_rot, v_rot) else {
                out_row[x] = border_lin;
                continue;
            };

            if su < 0.0 || su > 1.0 || sv < 0.0 || sv > 1.0 {
                let dx = if su < 0.0 { -su } else if su > 1.0 { su - 1.0 } else { 0.0 };
                let dy = if sv < 0.0 { -sv } else if sv > 1.0 { sv - 1.0 } else { 0.0 };
                let edge_px = (dx * w as f32).max(dy * h as f32);
                if edge_px > 1.5 {
                    out_row[x] = border_lin;
                    continue;
                }
            }

            let edge_in = (su.min(1.0 - su) * w as f32)
                .min(sv.min(1.0 - sv) * h as f32);
            let inside_cov = smoothstep(-0.75, 0.75, edge_in);

            let su_c = su.clamp(0.0, 1.0);
            let sv_c = sv.clamp(0.0, 1.0);

            let mut col = if blur_uv_x > 1e-4 || blur_uv_y > 1e-4 {
                let c0 = sample_linear_rgb_bilinear(src, w, h, su_c, sv_c);
                let c1 = sample_linear_rgb_bilinear(src, w, h, (su_c + blur_uv_x).clamp(0.0, 1.0), sv_c);
                let c2 = sample_linear_rgb_bilinear(src, w, h, (su_c - blur_uv_x).clamp(0.0, 1.0), sv_c);
                let c3 = sample_linear_rgb_bilinear(src, w, h, su_c, (sv_c + blur_uv_y).clamp(0.0, 1.0));
                let c4 = sample_linear_rgb_bilinear(src, w, h, su_c, (sv_c - blur_uv_y).clamp(0.0, 1.0));
                [
                    0.44 * c0[0] + 0.14 * (c1[0] + c2[0] + c3[0] + c4[0]),
                    0.44 * c0[1] + 0.14 * (c1[1] + c2[1] + c3[1] + c4[1]),
                    0.44 * c0[2] + 0.14 * (c1[2] + c2[2] + c3[2] + c4[2]),
                ]
            } else {
                sample_linear_rgb_bilinear(src, w, h, su_c, sv_c)
            };

            if mask_amt > 1e-4 {
                let x_disp = su_c * disp_w + rescan.sensor_phase_x;
                let phase = (x_disp / triad_pitch).rem_euclid(1.0);
                let triad_fn = |center: f32| -> f32 {
                    let mut d = (phase - center).abs();
                    if d > 0.5 { d = 1.0 - d; }
                    let g = (-0.5 * (d / 0.22).powi(2)).exp();
                    0.65 + 0.60 * g
                };
                let mr = triad_fn(1.0 / 6.0);
                let mg = triad_fn(0.5);
                let mb = triad_fn(5.0 / 6.0);
                let beat_x = if diff_w > 0.5 {
                    let b = 0.5 + 0.5 * ((su_c * diff_w / triad_pitch + rescan.sensor_phase_x) * TAU).cos();
                    1.0 - (mask_amt * 0.12) * (1.0 - b)
                } else {
                    1.0
                };
                col[0] *= (1.0 + mask_amt * (mr - 1.0)) * beat_x;
                col[1] *= (1.0 + mask_amt * (mg - 1.0)) * beat_x;
                col[2] *= (1.0 + mask_amt * (mb - 1.0)) * beat_x;
            }

            if scan_amt > 1e-4 {
                let y_disp = sv_c * disp_h + rescan.sensor_phase_y;
                let scan_raw = (0.5 + 0.5 * ((y_disp / 3.0) * TAU).cos()).max(0.0);
                let scan = scan_raw.powf(duty_exp);
                let beat_y = if diff_h > 0.5 {
                    let b = 0.5 + 0.5 * ((sv_c * diff_h / 3.0 + rescan.sensor_phase_y) * TAU).cos();
                    1.0 - (scan_amt * 0.25) * (1.0 - b)
                } else {
                    1.0
                };
                let sc_gain = (1.0 - scan_amt * (1.0 - scan)) * beat_y;
                col[0] *= sc_gain;
                col[1] *= sc_gain;
                col[2] *= sc_gain;
            }

            if noise_amt > 1e-5 {
                let n0 = (blue_noise_01(x as i32, y as i32, rescan.seed ^ frame_idx.wrapping_mul(2654435761)) - 0.5)
                    * 2.0
                    * noise_amt;
                col[0] = (col[0] * exposure + n0).max(0.0);
                col[1] = (col[1] * exposure + n0 * 0.95).max(0.0);
                col[2] = (col[2] * exposure + n0 * 1.05).max(0.0);
            } else {
                col[0] = (col[0] * exposure).max(0.0);
                col[1] = (col[1] * exposure).max(0.0);
                col[2] = (col[2] * exposure).max(0.0);
            }

            out_row[x] = [
                border_lin[0] + (col[0] - border_lin[0]) * inside_cov,
                border_lin[1] + (col[1] - border_lin[1]) * inside_cov,
                border_lin[2] + (col[2] - border_lin[2]) * inside_cov,
            ];
        }
    });
    out
}

// ---------------------------------------------------------------------------
// 9. Terminal Vertical Scan Collapse (§14)
// ---------------------------------------------------------------------------

/// Compress vertical deflection cleanly around `center_y` with safe limit as `scale_y -> 0` (M34).
pub fn apply_terminal_collapse(
    src: &[[f32; 3]],
    w: usize,
    h: usize,
    ref_h: f32,
    frame_idx: u32,
    collapse: &CollapseSettings,
    scale_y_eff: f32,
    source_vis_eff: f32,
    residual_gain_eff: f32,
    residual_width_px_eff: f32,
    horiz_jitter_px_eff: f32,
    seed: u32,
) -> Vec<[f32; 3]> {
    let sy = scale_y_eff.clamp(0.0, 1.0);
    if !collapse.enabled || (sy >= 0.999 && source_vis_eff >= 0.999 && residual_gain_eff <= 1e-5) {
        return src.to_vec();
    }

    let mut out = vec![[0.0f32; 3]; w * h];
    let cy = collapse.center_y.clamp(0.0, 1.0);
    let res_col = srgb_rgb_to_linear(collapse.residual_color_srgb);
    let res_half_v = (residual_width_px_eff.max(0.8) * 0.5) / ref_h.max(1.0);
    let inv_w = 1.0 / w as f32;
    let inv_h = 1.0 / h as f32;

    // Precompute vertical column average for safe thin-band limit when `scale_y -> 0`
    let mut col_avg = vec![[0.0f32; 3]; w];
    if sy < 0.08 {
        let inv_h_f = 1.0 / h as f32;
        for y in 0..h {
            let row = &src[y * w..(y + 1) * w];
            for x in 0..w {
                col_avg[x][0] += row[x][0] * inv_h_f;
                col_avg[x][1] += row[x][1] * inv_h_f;
                col_avg[x][2] += row[x][2] * inv_h_f;
            }
        }
    }

    for y in 0..h {
        let v = (y as f32 + 0.5) * inv_h;
        let dv = v - cy;
        let line_jit = if horiz_jitter_px_eff > 1e-4 {
            let r = random01(hash32(
                (y as u32) ^ frame_idx.wrapping_mul(0x85EB_CA6B) ^ seed.wrapping_add(911),
            )) * 2.0
                - 1.0;
            r * (horiz_jitter_px_eff / (w as f32).max(1.0))
        } else {
            0.0
        };

        // Residual horizontal beam intensity around center_y
        let res_env = if residual_gain_eff > 1e-5 {
            (-0.5 * (dv / res_half_v.max(1e-4)).powi(2)).exp()
        } else {
            0.0
        };

        // Collapsed source band
        let half_band = 0.5 * sy.max(0.002);
        let in_band = dv.abs() <= half_band + 1.5 * inv_h;

        for x in 0..w {
            let mut acc = [0.0f32; 3];
            if in_band && source_vis_eff > 1e-5 {
                let u = ((x as f32 + 0.5) * inv_w + line_jit).clamp(0.0, 1.0);
                // Anti-aliased top/bottom collapse edge
                let edge_cov = 1.0 - smoothstep(half_band - inv_h, half_band + inv_h, dv.abs());
                let sample = if sy >= 0.03 {
                    let v_src = (0.5 + dv / sy).clamp(0.0, 1.0);
                    // Multi-tap vertical integration as band compresses to prevent aliasing
                    if sy < 0.35 {
                        let step = (0.5 * inv_h / sy).min(0.25);
                        let c0 = sample_linear_rgb_bilinear(src, w, h, u, v_src);
                        let c1 = sample_linear_rgb_bilinear(src, w, h, u, (v_src - step).clamp(0.0, 1.0));
                        let c2 = sample_linear_rgb_bilinear(src, w, h, u, (v_src + step).clamp(0.0, 1.0));
                        [
                            (c0[0] + c1[0] + c2[0]) / 3.0,
                            (c0[1] + c1[1] + c2[1]) / 3.0,
                            (c0[2] + c1[2] + c2[2]) / 3.0,
                        ]
                    } else {
                        sample_linear_rgb_bilinear(src, w, h, u, v_src)
                    }
                } else {
                    // Safe thin-band limit: use horizontal column average directly (no division blowup!)
                    let sx = (u * (w - 1) as f32).round() as usize;
                    col_avg[sx.min(w - 1)]
                };
                // Beam intensity concentrates slightly as deflection narrows
                let concentration = (1.0 / sy.max(0.22).sqrt()).min(1.65);
                let g = source_vis_eff * edge_cov * concentration;
                acc[0] += sample[0] * g;
                acc[1] += sample[1] * g;
                acc[2] += sample[2] * g;
            }

            if res_env > 1e-4 && residual_gain_eff > 1e-5 {
                // Horizontal partial-beam modulation (matches f573 uneven bright line segments)
                let u_norm = (x as f32 + 0.5) * inv_w;
                let seg_mod = 0.55
                    + 0.45 * (0.5 + 0.5 * value_noise_2d(u_norm * 14.0 + frame_idx as f32 * 0.37, 1.7, seed.wrapping_add(977), SALT_LINE));
                let edge_fade = smoothstep(0.01, 0.14, u_norm) * smoothstep(0.01, 0.14, 1.0 - u_norm);
                let cn = collapse.residual_chroma_noise;
                let nr = 1.0 + cn * (random01(hash32((x as u32 ^ frame_idx) ^ seed.wrapping_add(1))) - 0.5);
                let ng = 1.0 + cn * (random01(hash32((x as u32 ^ frame_idx) ^ seed.wrapping_add(2))) - 0.5);
                let nb = 1.0 + cn * (random01(hash32((x as u32 ^ frame_idx) ^ seed.wrapping_add(3))) - 0.5);
                let rg = residual_gain_eff * res_env * seg_mod * edge_fade;
                acc[0] += res_col[0] * rg * nr;
                acc[1] += res_col[1] * rg * ng;
                acc[2] += res_col[2] * rg * nb;
            }
            out[y * w + x] = acc;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 10. Scene-Level Tone Transform (§3.4)
// ---------------------------------------------------------------------------

/// Single scene-linear HDR -> display-referred [0, 1] tone transform.
/// Preserves chromatic purity below 0.85 linear (1:1 identity shoulder) and smoothly
/// compresses HDR overdrive peaks (`> 1.0`) toward luminous white without hue shifts.
#[inline]
pub fn tone_transform_linear_to_display(rgb: [f32; 3]) -> [f32; 3] {
    let r = if rgb[0].is_finite() { rgb[0].max(0.0) } else { 0.0 };
    let g = if rgb[1].is_finite() { rgb[1].max(0.0) } else { 0.0 };
    let b = if rgb[2].is_finite() { rgb[2].max(0.0) } else { 0.0 };

    let peak = r.max(g).max(b);
    if peak <= 0.80 {
        return [r, g, b];
    }
    // Smooth Khronos PBR Neutral-inspired highlight roll-off with gentle HDR desaturation
    let start = 0.80f32;
    let d = 1.0 - start;
    let new_peak = 1.0 - d * d / (peak + d - start);
    let scale = new_peak / peak.max(1e-6);
    let mut out = [r * scale, g * scale, b * scale];

    // Gentle luminous white bloom above 1.25 linear (matches f18..f21 blown-out orb!)
    let desat = 1.0 - 1.0 / (1.0 + 0.35 * (peak - 1.0).max(0.0));
    for c in 0..3 {
        out[c] = (out[c] + (new_peak - out[c]) * desat).clamp(0.0, 1.0);
    }
    out
}

#[inline]
pub fn tone_transform_to_srgb_rgba8(rgb: [f32; 3], alpha: f32) -> [u8; 4] {
    let disp = tone_transform_linear_to_display(rgb);
    [
        linear_to_srgb_u8(disp[0]),
        linear_to_srgb_u8(disp[1]),
        linear_to_srgb_u8(disp[2]),
        (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
    ]
}
